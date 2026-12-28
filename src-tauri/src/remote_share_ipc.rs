//! Desk-gated Tauri IPC boundary for Remote Clip Sharing.
//!
//! Security boundaries:
//! - Room TV isolation (`VerifiedBinding::verify_review`) on Replay; main-window gate on Studio.
//! - Serialize local IPC work under `remote_share_lock`. Network phases use the journal's atomic updates.
//! - Strict layout split: node identity, enrollments, and transport config live under `<data_dir>/remote_share/`,
//!   while restorable `remote_releases/` live under the separate library root.
//! - Commit-then-reveal pairing: device commits X25519 key before node mints nonce & 6-digit code.
//! - Session-only zeroized mailbox bearer token: never persisted to disk, logged, audited, or returned via IPC.

use crate::delay::playhead::VerifiedBinding;
use crate::AppState;
use retakeforge::remote_share::adapter::{
    DeleteResult, LocalRfshareAdapter, RelayConfig, TransferAdapter,
};
use retakeforge::remote_share::config::{PersistedTransportConfig, RemoteShareTransportMode};
use retakeforge::remote_share::governor::{BackgroundGovernor, BackgroundJobPermit};
use retakeforge::remote_share::identity::{
    compute_pairing_safety_code, EnrolledRecipientDevice, NodeIdentity, PairingChallengeDto,
    RecipientDeviceKeypair, RecipientRegistry,
};
use retakeforge::remote_share::journal::{
    AuditLogEntry, ConsentBasis, ReleaseApprover, RemoteReleaseJournal, RemoteReleaseRecord,
    RemoteReleaseState,
};
#[cfg(feature = "remote-updates")]
use retakeforge::remote_share::mailbox_adapter::HttpMailboxAdapter;
use retakeforge::remote_share::mailbox_adapter::{
    validate_object_name, MAX_MAILBOX_CIPHERTEXT_BYTES, MAX_MAILBOX_MANIFEST_BYTES,
};
#[cfg(all(test, feature = "remote-updates"))]
use retakeforge::remote_share::publish::pull_and_open_mailbox_release;
#[cfg(feature = "remote-updates")]
use retakeforge::remote_share::publish::{cleanup_revoked_mailbox_release, publish_to_mailbox};
use retakeforge::remote_share::publish::{
    confirm_and_stage_release, delete_local_staged_ciphertext, save_received_clip,
    PendingRemoteShareStore, PrepareRemoteReleaseRequest, RecipientGrantRequest,
    RemoteReleasePreview, ShareClipSummary,
};
use retakeforge::remote_share::seal::{open_sealed_release, OpenedRelease};
use retakeforge::remote_share::RemoteShareError;
#[cfg(any(feature = "remote-updates", feature = "remote-share-iroh"))]
use retakeforge::updater::interlock::InterlockSnapshot;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;
#[cfg(any(feature = "remote-updates", feature = "remote-share-iroh"))]
use tokio::sync::watch;
use zeroize::Zeroizing;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteShareTransportStatusDto {
    pub mode: RemoteShareTransportMode,
    pub iroh_relay_url: Option<String>,
    pub mailbox_url: Option<String>,
    pub iroh_compiled: bool,
    pub iroh_listener_active: bool,
    pub iroh_endpoint_id: Option<String>,
    pub mailbox_compiled: bool,
    pub mailbox_token_configured: bool,
    pub config_warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteShareStatusDto {
    pub node_id: String,
    pub node_verifying_key_b64: String,
    pub revocation_epoch: u64,
    pub devices: Vec<EnrolledRecipientDevice>,
    pub releases: Vec<RemoteReleaseRecord>,
    pub audit_entries: usize,
    pub suspended_on_restore: usize,
    pub transport: RemoteShareTransportStatusDto,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTransportInput {
    pub mode: RemoteShareTransportMode,
    #[serde(default)]
    pub iroh_relay_url: Option<String>,
    #[serde(default)]
    pub mailbox_url: Option<String>,
    #[serde(default)]
    pub mailbox_bearer_token: Option<String>,
    #[serde(default)]
    pub clear_mailbox_token: bool,
}

impl fmt::Debug for UpdateTransportInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateTransportInput")
            .field("mode", &self.mode)
            .field("iroh_relay_url_set", &self.iroh_relay_url.is_some())
            .field("mailbox_url_set", &self.mailbox_url.is_some())
            .field(
                "mailbox_bearer_token_supplied",
                &self
                    .mailbox_bearer_token
                    .as_deref()
                    .is_some_and(|s| !s.is_empty()),
            )
            .field("clear_mailbox_token", &self.clear_mailbox_token)
            .finish()
    }
}

const CLOSED_ON_TV: &str = "The window \"Share clips\" shows people and clips, so it is closed while a TV is the only screen. You can allow it in the settings on the start screen, under \"Show saved clips when a TV is the only screen\".";

fn check_private_gate(window: &tauri::WebviewWindow, state: &AppState) -> Result<(), String> {
    if state.pilot.is_none() {
        if window.label() != "main" {
            return Err("Clips can only be shared from the main desktop window.".into());
        }
        return Ok(());
    }
    let screen = VerifiedBinding::verify_review(window);
    if state.clips_private(screen.as_ref()) {
        Ok(())
    } else if screen.is_some_and(|b| b.private_review_allowed()) {
        Err(CLOSED_ON_TV.into())
    } else {
        Err("Clips cannot be shared from a mirrored Room TV display.".into())
    }
}

/// The same folder Save uses, created privately if sharing gets there first. Keys and transport
/// settings stay in `<data_dir>/remote_share/`, so copying clips never copies them.
fn library_root(state: &AppState) -> Result<PathBuf, String> {
    state.clip_folders.shared_library()
}

fn transport_status_dto(
    config: &PersistedTransportConfig,
    mailbox_token_configured: bool,
    config_warning: Option<String>,
) -> RemoteShareTransportStatusDto {
    RemoteShareTransportStatusDto {
        mode: config.mode,
        iroh_relay_url: config.relay.iroh_relay_url.clone(),
        mailbox_url: config.relay.mailbox_url.clone(),
        iroh_compiled: cfg!(feature = "remote-share-iroh"),
        iroh_listener_active: false,
        iroh_endpoint_id: None,
        mailbox_compiled: cfg!(feature = "remote-updates"),
        mailbox_token_configured,
        config_warning,
    }
}

#[cfg(feature = "remote-share-iroh")]
impl RemoteShareTransportStatusDto {
    fn with_listener(mut self, state: &AppState) -> Self {
        let status = state.iroh_share_server.status();
        self.iroh_listener_active = status.active;
        self.iroh_endpoint_id = status.endpoint_id;
        self
    }
}

#[cfg(feature = "remote-share-iroh")]
fn listener_bind_addr() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([0, 0, 0, 0], 0))
}

#[cfg(feature = "remote-share-iroh")]
async fn sync_listener(
    state: &AppState,
    library_root: PathBuf,
    config: &PersistedTransportConfig,
    bind_addr: std::net::SocketAddr,
) -> Result<bool, String> {
    state
        .iroh_share_server
        .sync_config(
            state.data_dir.clone(),
            library_root,
            config,
            bind_addr,
            state.remote_share_governor.clone(),
            state.remote_share_interlock.subscribe(),
        )
        .await
        .map(|status| status.active)
        .map_err(|e| format!("The direct peer listener could not start: {e}"))
}

#[cfg(feature = "remote-share-iroh")]
pub(crate) fn start_configured_listener(handle: &tauri::AppHandle) {
    let state = handle.state::<AppState>();
    // Reserve the transition before reading the startup snapshot. An IPC update
    // cannot be overtaken later by a delayed startup task.
    let Ok(transition) = state.iroh_transition.clone().try_acquire_owned() else {
        return;
    };
    let Ok(config) = PersistedTransportConfig::load(&state.data_dir)
        .and_then(PersistedTransportConfig::validate_and_normalize)
    else {
        return;
    };
    if config.mode != RemoteShareTransportMode::Iroh {
        return;
    }
    // Replay must wait for the interlock watcher to positively verify a private display.
    state.refresh_interlock_watch(false);
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        let _transition = transition;
        let state = handle.state::<AppState>();
        let Ok(root) = library_root(&state) else {
            tracing::warn!("The direct peer listener needs a usable clip folder.");
            return;
        };
        if sync_listener(&state, root, &config, listener_bind_addr())
            .await
            .is_err()
        {
            tracing::warn!("The configured direct peer listener could not start.");
        }
    });
}

#[cfg(feature = "remote-updates")]
fn build_mailbox_adapter_for_config(
    relay: &RelayConfig,
    bearer: Option<&str>,
    governor: &BackgroundGovernor,
    practice: watch::Receiver<InterlockSnapshot>,
) -> Result<HttpMailboxAdapter, String> {
    HttpMailboxAdapter::new(relay, bearer, governor.clone(), practice).map_err(|e| e.to_string())
}

#[cfg(feature = "remote-updates")]
struct ConfiguredMailbox {
    adapter: HttpMailboxAdapter,
    destination_sha256: String,
}

#[cfg(feature = "remote-updates")]
impl ConfiguredMailbox {
    fn for_release(self, record: &RemoteReleaseRecord) -> Result<HttpMailboxAdapter, String> {
        if record.destination_sha256.as_ref() != Some(&self.destination_sha256) {
            return Err(
                "The configured mailbox differs from the one used for this release.".into(),
            );
        }
        Ok(self.adapter)
    }
}

#[cfg(feature = "remote-updates")]
fn build_configured_mailbox_adapter_core(
    data_dir: &Path,
    mailbox_token_slot: &Mutex<Option<Zeroizing<String>>>,
    governor: &BackgroundGovernor,
    practice: watch::Receiver<InterlockSnapshot>,
) -> Result<ConfiguredMailbox, String> {
    let config = PersistedTransportConfig::load(data_dir)
        .map_err(|e| e.to_string())?
        .validate_and_normalize()
        .map_err(|e| e.to_string())?;
    if config.mode != RemoteShareTransportMode::HttpMailbox {
        return Err("HTTPS mailbox transport is not active in the current configuration.".into());
    }
    let token = mailbox_token_slot
        .lock()
        .map_err(|_| "Remote share mailbox token lock poisoned.".to_string())?
        .clone();
    let adapter = build_mailbox_adapter_for_config(
        &config.relay,
        token.as_deref().map(String::as_str),
        governor,
        practice,
    )?;
    // Match publish::destination_sha256 against the exact URL used by this adapter.
    // In particular, never send DELETE to a replacement mailbox after reconfiguration.
    use sha2::{Digest, Sha256};
    let url = config
        .relay
        .mailbox_url
        .ok_or("The mailbox URL is missing.")?;
    let mut hash = Sha256::new();
    hash.update(b"retakeforge.remote_share.destination.v1\0");
    hash.update(url.as_bytes());
    Ok(ConfiguredMailbox {
        adapter,
        destination_sha256: format!("{:x}", hash.finalize()),
    })
}

#[cfg(feature = "remote-updates")]
fn build_configured_mailbox_adapter(
    state: &AppState,
    private_allowed: bool,
) -> Result<ConfiguredMailbox, String> {
    state.refresh_interlock_watch(private_allowed);
    build_configured_mailbox_adapter_core(
        &state.data_dir,
        &state.remote_share_mailbox_token,
        &state.remote_share_governor,
        state.remote_share_interlock.subscribe(),
    )
}

fn load_transport_status_safe(
    data_dir: &Path,
    mailbox_token_configured: bool,
) -> RemoteShareTransportStatusDto {
    match PersistedTransportConfig::load(data_dir) {
        Ok(cfg) => transport_status_dto(&cfg, mailbox_token_configured, None),
        Err(err) => transport_status_dto(
            &PersistedTransportConfig::default(),
            mailbox_token_configured,
            Some(format!(
                "Transport settings could not be loaded ({err}). Falling back to Local only until you save settings again."
            )),
        ),
    }
}

fn load_status_locked(state: &AppState) -> Result<RemoteShareStatusDto, String> {
    load_status_from(state, &library_root(state)?)
}

fn load_status_from(state: &AppState, library_root: &Path) -> Result<RemoteShareStatusDto, String> {
    let node = NodeIdentity::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
    let registry = RecipientRegistry::load(&state.data_dir).map_err(|e| e.to_string())?;
    let mailbox_token_configured = state
        .remote_share_mailbox_token
        .lock()
        .map_err(|_| "Remote share mailbox token lock poisoned.".to_string())?
        .is_some();
    let transport = load_transport_status_safe(&state.data_dir, mailbox_token_configured);
    #[cfg(feature = "remote-share-iroh")]
    let transport = transport.with_listener(state);
    let journal = RemoteReleaseJournal::open(library_root).map_err(|e| e.to_string())?;
    let suspended_on_restore = journal
        .suspend_foreign_node_releases(&node)
        .map_err(|e| e.to_string())?;
    let releases = journal.load_all().map_err(|e| e.to_string())?;
    let audit_entries = journal.verify_audit_chain().map_err(|e| e.to_string())?;
    Ok(RemoteShareStatusDto {
        node_id: node.node_id,
        node_verifying_key_b64: node.verifying_key_b64,
        revocation_epoch: registry.revocation_epoch,
        devices: registry.devices,
        releases,
        audit_entries,
        suspended_on_restore,
        transport,
    })
}

fn summarize_transport_audit_outcome(
    previous: Option<&PersistedTransportConfig>,
    candidate: &PersistedTransportConfig,
    token_supplied: bool,
    token_cleared: bool,
) -> String {
    let mut changes: Vec<&'static str> = Vec::new();
    match previous {
        Some(prev) => {
            if prev.mode != candidate.mode {
                changes.push("mode_changed");
            }
            if prev.relay != candidate.relay {
                changes.push("url_changed");
            }
        }
        None => {
            changes.push("config_reset");
        }
    }
    if token_cleared {
        changes.push("token_cleared");
    } else if token_supplied {
        changes.push("token_set");
    }
    if changes.is_empty() {
        changes.push("unchanged");
    }
    format!("{}:{}", candidate.mode.as_str(), changes.join(","))
}

fn update_transport_core(
    data_dir: &Path,
    library_root: &Path,
    mailbox_token_slot: &Mutex<Option<Zeroizing<String>>>,
    governor: &BackgroundGovernor,
    #[cfg(feature = "remote-updates")] practice: watch::Receiver<InterlockSnapshot>,
    input: UpdateTransportInput,
) -> Result<RemoteShareTransportStatusDto, String> {
    let previous = PersistedTransportConfig::load(data_dir).ok();
    let supplied_token = input
        .mailbox_bearer_token
        .filter(|raw| !raw.is_empty())
        .map(Zeroizing::new);
    let token_supplied = !input.clear_mailbox_token && supplied_token.is_some();

    let existing_token = mailbox_token_slot
        .lock()
        .map_err(|_| "Remote share mailbox token lock poisoned.".to_string())?
        .clone();
    let token_cleared = input.clear_mailbox_token && existing_token.is_some();

    let next_token = if input.clear_mailbox_token {
        None
    } else if supplied_token.is_some() {
        supplied_token
    } else {
        existing_token
    };

    let candidate = PersistedTransportConfig {
        mode: input.mode,
        relay: RelayConfig {
            iroh_relay_url: input.iroh_relay_url,
            mailbox_url: input.mailbox_url,
        },
    }
    .validate_and_normalize()
    .map_err(|e| e.to_string())?;

    if candidate.mode == RemoteShareTransportMode::HttpMailbox || token_supplied {
        #[cfg(feature = "remote-updates")]
        {
            let _ = build_mailbox_adapter_for_config(
                &candidate.relay,
                next_token.as_deref().map(String::as_str),
                governor,
                practice,
            )?;
        }
        #[cfg(not(feature = "remote-updates"))]
        {
            let _ = governor;
            return Err("HTTPS mailbox transport is not compiled into this build.".into());
        }
    }

    candidate.save(data_dir).map_err(|e| e.to_string())?;

    let token_configured = next_token.is_some();
    {
        let mut slot = mailbox_token_slot
            .lock()
            .map_err(|_| "Remote share mailbox token lock poisoned.".to_string())?;
        *slot = next_token;
    }

    let node = NodeIdentity::load_or_create(data_dir).map_err(|e| e.to_string())?;
    let journal = RemoteReleaseJournal::open(library_root).map_err(|e| e.to_string())?;
    let mode_name = candidate.mode.as_str();
    let audit_outcome = summarize_transport_audit_outcome(
        previous.as_ref(),
        &candidate,
        token_supplied,
        token_cleared,
    );
    journal
        .append_audit(&node.node_id, "update_transport", mode_name, &audit_outcome)
        .map_err(|e| e.to_string())?;

    Ok(transport_status_dto(&candidate, token_configured, None))
}

#[tauri::command]
pub async fn remote_share_status(
    window: tauri::WebviewWindow,
) -> Result<RemoteShareStatusDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        load_status_locked(&state)
    })
    .await
    .map_err(|e| format!("Remote share status task failed: {e}"))?
}

#[tauri::command]
pub async fn remote_share_update_transport(
    input: UpdateTransportInput,
    window: tauri::WebviewWindow,
) -> Result<RemoteShareTransportStatusDto, String> {
    #[cfg(feature = "remote-share-iroh")]
    let state = window.state::<AppState>();
    #[cfg(feature = "remote-share-iroh")]
    let _transition = state
        .iroh_transition
        .acquire()
        .await
        .map_err(|_| "Sharing is shutting down.")?;
    let updated = private_release_task(window.clone(), move |state, library_root, _| {
        state.refresh_interlock_watch(true);
        let result = update_transport_core(
            &state.data_dir,
            library_root,
            &state.remote_share_mailbox_token,
            &state.remote_share_governor,
            #[cfg(feature = "remote-updates")]
            state.remote_share_interlock.subscribe(),
            input,
        );
        #[cfg(not(feature = "remote-share-iroh"))]
        return result;
        #[cfg(feature = "remote-share-iroh")]
        {
            // The config write can succeed before a later audit write fails.
            // An opt-out must still close the old endpoint in that case.
            let config = PersistedTransportConfig::load(&state.data_dir)
                .and_then(PersistedTransportConfig::validate_and_normalize);
            Ok((result, config, library_root.to_owned()))
        }
    })
    .await?;
    #[cfg(not(feature = "remote-share-iroh"))]
    return Ok(updated);
    #[cfg(feature = "remote-share-iroh")]
    {
        let (result, config, root) = updated;
        let config = match config {
            Ok(config) => config,
            Err(err) => {
                state.iroh_share_server.shutdown().await;
                return Err(result.err().unwrap_or_else(|| err.to_string()));
            }
        };
        if result.is_ok() || state.iroh_share_server.status().active {
            let sync = sync_listener(&state, root, &config, listener_bind_addr()).await;
            return match (result, sync) {
                (Ok(status), Ok(_)) => Ok(status.with_listener(&state)),
                (Ok(_), Err(err)) => Err(err),
                (Err(err), _) => Err(err),
            };
        }
        Ok(result?.with_listener(&state))
    }
}

#[tauri::command]
pub async fn remote_share_begin_pairing(
    x25519_public_key_b64: String,
    window: tauri::WebviewWindow,
) -> Result<PairingChallengeDto, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        let node = NodeIdentity::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        let mut pairings = state
            .pending_pairings
            .lock()
            .map_err(|_| "Pending pairings lock poisoned.".to_string())?;
        pairings
            .begin(&node.node_id, &x25519_public_key_b64)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Begin pairing task failed: {e}"))?
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollDeviceInput {
    pub invite_id: String,
    pub confirmed_safety_code: String,
    pub recipient_id: String,
    pub display_label: String,
    pub default_allow_download: bool,
}

#[tauri::command]
pub async fn remote_share_enroll_device(
    input: EnrollDeviceInput,
    window: tauri::WebviewWindow,
) -> Result<EnrolledRecipientDevice, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        let committed_pubkey = {
            let mut pairings = state
                .pending_pairings
                .lock()
                .map_err(|_| "Pending pairings lock poisoned.".to_string())?;
            pairings
                .verify_and_consume(&input.invite_id, &input.confirmed_safety_code)
                .map_err(|e| e.to_string())?
        };
        let node = NodeIdentity::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        let mut reg = RecipientRegistry::load(&state.data_dir).map_err(|e| e.to_string())?;
        let dev = reg
            .enroll_device(
                input.recipient_id,
                input.display_label,
                committed_pubkey,
                input.default_allow_download,
            )
            .map_err(|e| e.to_string())?;
        reg.save(&state.data_dir).map_err(|e| e.to_string())?;
        let library_root = library_root(&state)?;
        let journal = RemoteReleaseJournal::open(&library_root).map_err(|e| e.to_string())?;
        journal
            .append_audit(&node.node_id, "enroll_device", &dev.device_id, "enrolled")
            .map_err(|e| e.to_string())?;
        Ok(dev)
    })
    .await
    .map_err(|e| format!("Enroll device task failed: {e}"))?
}

#[tauri::command]
pub async fn remote_share_revoke_device(
    device_id: String,
    window: tauri::WebviewWindow,
) -> Result<EnrolledRecipientDevice, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        let node = NodeIdentity::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        let mut reg = RecipientRegistry::load(&state.data_dir).map_err(|e| e.to_string())?;
        let dev = reg.revoke_device(&device_id).map_err(|e| e.to_string())?;
        reg.save(&state.data_dir).map_err(|e| e.to_string())?;
        let library_root = library_root(&state)?;
        let journal = RemoteReleaseJournal::open(&library_root).map_err(|e| e.to_string())?;
        journal
            .append_audit(&node.node_id, "revoke_device", &dev.device_id, "revoked")
            .map_err(|e| e.to_string())?;
        Ok(dev)
    })
    .await
    .map_err(|e| format!("Revoke device task failed: {e}"))?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareShareInput {
    pub take_id: String,
    #[serde(default)]
    pub expected_trim_revision: Option<u64>,
    pub consent_basis: ConsentBasis,
    #[serde(default)]
    pub subject_ids: Vec<String>,
    pub recipients: Vec<RecipientGrantRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmShareInput {
    pub intent_id: String,
    pub confirmed_consent_snapshot_sha256: String,
    pub take_id: String,
    #[serde(default)]
    pub expected_trim_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishReleaseResultDto {
    pub record: RemoteReleaseRecord,
    pub summary: String,
}

/// The closure cannot return a borrowed guard. Only owned work crosses into the network phase.
async fn private_task<T: Send + 'static>(
    window: tauri::WebviewWindow,
    run: impl FnOnce(&AppState, &str) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        check_private_gate(&window, &state)?;
        run(&state, window.label())
    })
    .await
    .map_err(|_| "The remote release task failed.".to_string())?
}

/// Receiving a clip never needs the library, so only sending goes through this.
async fn private_release_task<T: Send + 'static>(
    window: tauri::WebviewWindow,
    run: impl FnOnce(&AppState, &Path, &str) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    private_task(window, move |state, label| {
        run(state, &library_root(state)?, label)
    })
    .await
}

fn prepare_release_core(
    pending: &Mutex<PendingRemoteShareStore>,
    data_dir: &Path,
    label: &str,
    input: PrepareShareInput,
    clip: ShareClipSummary,
) -> Result<RemoteReleasePreview, String> {
    let req = PrepareRemoteReleaseRequest {
        clip,
        approver: ReleaseApprover {
            actor_id: "desk_operator".into(),
            device_id: label.to_string(),
        },
        consent_basis: input.consent_basis,
        subject_ids: input.subject_ids,
        pack_consent_confirmed: false,
        recipients: input.recipients,
    };
    pending
        .lock()
        .map_err(|_| "Pending releases lock poisoned.".to_string())?
        .prepare(data_dir, req)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn remote_share_prepare_release(
    input: PrepareShareInput,
    window: tauri::WebviewWindow,
) -> Result<RemoteReleasePreview, String> {
    private_release_task(window, move |state, library_root, label| {
        let slice = crate::delay::read_trimmed_take_slice_from_library(
            library_root,
            &input.take_id,
            input.expected_trim_revision,
            MAX_MAILBOX_CIPHERTEXT_BYTES,
        )?;
        let clip = ShareClipSummary {
            take_id: slice.take_id,
            object_sha256: slice.object_sha256,
            trim_revision: slice.trim_revision,
            trim_start_ms: slice.trim_start_ms,
            trim_end_ms: slice.trim_end_ms,
            exported_duration_ms: slice.exported_duration_ms,
            exported_bytes: slice.exported_bytes,
            exported_sha256: slice.exported_sha256,
            stem: slice.stem,
            pack_attachment: None,
        };
        prepare_release_core(
            &state.pending_remote_releases,
            &state.data_dir,
            label,
            input,
            clip,
        )
    })
    .await
}

fn confirm_release_core(
    pending: &Mutex<PendingRemoteShareStore>,
    data_dir: &Path,
    library_root: &Path,
    input: &ConfirmShareInput,
    bytes: &[u8],
) -> Result<RemoteReleaseRecord, String> {
    let mut pending = pending
        .lock()
        .map_err(|_| "Pending releases lock poisoned.".to_string())?;
    let (record, _) = confirm_and_stage_release(
        &mut pending,
        data_dir,
        library_root,
        &input.intent_id,
        &input.confirmed_consent_snapshot_sha256,
        bytes,
    )
    .map_err(|e| e.to_string())?;
    Ok(record)
}

fn load_release(library_root: &Path, release_id: &str) -> Result<RemoteReleaseRecord, String> {
    RemoteReleaseJournal::open(library_root)
        .and_then(|journal| journal.load_record(release_id))
        .map_err(|e| e.to_string())
}

fn validate_release_retry(record: &RemoteReleaseRecord) -> Result<(), String> {
    if (record.adapter_id == "http_mailbox"
        && matches!(
            record.state,
            RemoteReleaseState::StagedEncrypted
                | RemoteReleaseState::OutcomeUnknown
                | RemoteReleaseState::Uploading
        ))
        || (record.adapter_id == "iroh_direct"
            && record.state == RemoteReleaseState::StagedEncrypted)
    {
        Ok(())
    } else {
        Err("This release is not eligible for a retry.".into())
    }
}

struct ReleaseJob {
    data_dir: PathBuf,
    library_root: PathBuf,
    record: RemoteReleaseRecord,
    #[cfg(feature = "remote-updates")]
    adapter: Option<HttpMailboxAdapter>,
}

impl ReleaseJob {
    fn publication(
        state: &AppState,
        library_root: &Path,
        record: RemoteReleaseRecord,
    ) -> Result<Self, String> {
        #[cfg(feature = "remote-updates")]
        let adapter = if record.adapter_id == "http_mailbox"
            && record.state != RemoteReleaseState::ReceiptCommitted
        {
            Some(build_configured_mailbox_adapter(state, true)?.for_release(&record)?)
        } else {
            None
        };
        Ok(Self {
            data_dir: state.data_dir.clone(),
            library_root: library_root.to_owned(),
            record,
            #[cfg(feature = "remote-updates")]
            adapter,
        })
    }

    async fn publish(self) -> Result<PublishReleaseResultDto, String> {
        let record = self.record;
        if record.state == RemoteReleaseState::ReceiptCommitted {
            return Ok(PublishReleaseResultDto {
                record,
                summary: "Encrypted local release bundle committed.".into(),
            });
        }
        if record.adapter_id == "http_mailbox" {
            #[cfg(not(feature = "remote-updates"))]
            return Err("HTTPS mailbox transport is not compiled into this build.".into());
            #[cfg(feature = "remote-updates")]
            {
                let adapter = self.adapter.ok_or("The mailbox is unavailable.")?;
                // Uploading is retryable after a crash. Never let a second live attempt
                // race the first one's receipt before the adapter admits network I/O.
                static UPLOAD: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
                let _permit = UPLOAD
                    .try_acquire()
                    .map_err(|_| "A mailbox upload is already in progress.")?;
                let (updated, _) = publish_to_mailbox(
                    &self.data_dir,
                    &self.library_root,
                    &record.release_id,
                    &adapter,
                )
                .await
                .map_err(|e| e.to_string())?;
                return Ok(PublishReleaseResultDto {
                    record: updated,
                    summary: "Encrypted release uploaded and verified on the configured mailbox."
                        .into(),
                });
            }
        }
        #[cfg(not(feature = "remote-share-iroh"))]
        if record.adapter_id == "iroh_direct" {
            return Err("Direct peer transport is not compiled into this build.".into());
        }
        Err("No active transport is available to publish this release.".into())
    }

    #[cfg(feature = "remote-share-iroh")]
    async fn publish_direct(
        self,
        state: &AppState,
        transition: tokio::sync::OwnedSemaphorePermit,
        bind_addr: std::net::SocketAddr,
    ) -> Result<PublishReleaseResultDto, String> {
        use retakeforge::remote_share::publish::mark_iroh_release_published;
        let data_dir = self.data_dir.clone();
        let config = tokio::task::spawn_blocking(move || {
            PersistedTransportConfig::load(&data_dir)
                .and_then(PersistedTransportConfig::validate_and_normalize)
        })
        .await
        .map_err(|_| "Could not read direct sharing settings.")?
        .map_err(|e| e.to_string())?;
        if !sync_listener(state, self.library_root.clone(), &config, bind_addr).await? {
            return Err("The direct peer listener is inactive. The release remains staged.".into());
        }
        let server = state.iroh_share_server.clone();
        let published = tokio::task::spawn_blocking(move || {
            // Keep config changes and shutdown out until the journal write finishes,
            // even if the IPC caller disconnects while this task is queued.
            let _transition = transition;
            if !server.status().active {
                return Err("The direct peer listener stopped. The release remains staged.".into());
            }
            mark_iroh_release_published(&self.data_dir, &self.library_root, &self.record.release_id)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "The direct publication task failed.")??;
        Ok(PublishReleaseResultDto {
            record: published,
            summary: "Encrypted release published for enrolled direct peer pull.".into(),
        })
    }

    async fn cleanup(self) -> Result<DeleteResult, String> {
        #[cfg(feature = "remote-updates")]
        if self.record.adapter_id == "http_mailbox" {
            return cleanup_revoked_mailbox_release(
                &self.data_dir,
                &self.library_root,
                &self.record.release_id,
                self.adapter.as_ref(),
            )
            .await
            .map_err(|e| e.to_string());
        }
        tokio::task::spawn_blocking(move || {
            let local = delete_local_staged_ciphertext(
                &self.data_dir,
                &self.library_root,
                &self.record.release_id,
            )
            .map_err(|e| e.to_string())?;
            #[cfg(not(feature = "remote-updates"))]
            if self.record.adapter_id == "http_mailbox" {
                return Ok(DeleteResult {
                    deleted_guaranteed: false,
                    summary: "Local staging cleared. The mailbox was not contacted and copies may remain.".into(),
                });
            }
            Ok(local)
        })
        .await
        .map_err(|_| "The release cleanup task failed.".to_string())?
    }
}

#[tauri::command]
pub async fn remote_share_confirm_and_publish(
    input: ConfirmShareInput,
    window: tauri::WebviewWindow,
) -> Result<PublishReleaseResultDto, String> {
    #[cfg(feature = "remote-share-iroh")]
    let state = window.state::<AppState>();
    #[cfg(feature = "remote-share-iroh")]
    let transition = state
        .iroh_transition
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| "Sharing is shutting down.")?;
    let job = private_release_task(window.clone(), move |state, library_root, _| {
        let slice = crate::delay::read_trimmed_take_slice_from_library(
            library_root,
            &input.take_id,
            input.expected_trim_revision,
            MAX_MAILBOX_CIPHERTEXT_BYTES,
        )?;
        let record = confirm_release_core(
            &state.pending_remote_releases,
            &state.data_dir,
            library_root,
            &input,
            &slice.bytes,
        )?;
        #[cfg(feature = "remote-share-iroh")]
        if record.adapter_id == "iroh_direct" {
            state.refresh_interlock_watch(true);
        }
        ReleaseJob::publication(state, library_root, record)
    })
    .await?;
    #[cfg(feature = "remote-share-iroh")]
    {
        if job.record.adapter_id == "iroh_direct" {
            return job
                .publish_direct(&state, transition, listener_bind_addr())
                .await;
        }
        drop(transition);
    }
    job.publish().await
}

#[tauri::command]
pub async fn remote_share_retry_release(
    release_id: String,
    window: tauri::WebviewWindow,
) -> Result<PublishReleaseResultDto, String> {
    #[cfg(feature = "remote-share-iroh")]
    let state = window.state::<AppState>();
    #[cfg(feature = "remote-share-iroh")]
    let transition = state
        .iroh_transition
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| "Sharing is shutting down.")?;
    let job = private_release_task(window.clone(), move |state, library_root, _| {
        let record = load_release(library_root, &release_id)?;
        validate_release_retry(&record)?;
        #[cfg(feature = "remote-share-iroh")]
        if record.adapter_id == "iroh_direct" {
            state.refresh_interlock_watch(true);
        }
        ReleaseJob::publication(state, library_root, record)
    })
    .await?;
    #[cfg(feature = "remote-share-iroh")]
    {
        if job.record.adapter_id == "iroh_direct" {
            return job
                .publish_direct(&state, transition, listener_bind_addr())
                .await;
        }
        drop(transition);
    }
    job.publish().await
}

#[tauri::command]
pub async fn remote_share_cleanup_release(
    release_id: String,
    window: tauri::WebviewWindow,
) -> Result<DeleteResult, String> {
    let job = private_release_task(window, move |state, library_root, _| {
        let record = load_release(library_root, &release_id)?;
        Ok(ReleaseJob {
            data_dir: state.data_dir.clone(),
            library_root: library_root.to_owned(),
            #[cfg(feature = "remote-updates")]
            adapter: if record.adapter_id == "http_mailbox" {
                build_configured_mailbox_adapter(state, true)
                    .and_then(|mailbox| mailbox.for_release(&record))
                    .ok()
            } else {
                None
            },
            record,
        })
    })
    .await?;
    job.cleanup().await
}

#[tauri::command]
pub async fn remote_share_revoke_release(
    release_id: String,
    window: tauri::WebviewWindow,
) -> Result<RemoteReleaseRecord, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        let node = NodeIdentity::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        let library_root = library_root(&state)?;
        let journal = RemoteReleaseJournal::open(&library_root).map_err(|e| e.to_string())?;
        // Validate and confirm the record exists BEFORE bumping revocation_epoch.
        let _existing = journal
            .load_record(&release_id)
            .map_err(|e| e.to_string())?;
        let mut reg = RecipientRegistry::load(&state.data_dir).map_err(|e| e.to_string())?;
        reg.revocation_epoch = reg.revocation_epoch.saturating_add(1);
        reg.save(&state.data_dir).map_err(|e| e.to_string())?;
        journal
            .revoke_release(
                &release_id,
                &node.node_id,
                reg.revocation_epoch,
                "New access stopped. Copies already downloaded cannot be recalled.",
            )
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Revoke release task failed: {e}"))?
}

#[tauri::command]
pub async fn remote_share_audit_log(
    window: tauri::WebviewWindow,
) -> Result<Vec<AuditLogEntry>, String> {
    tokio::task::spawn_blocking(move || {
        let state = window.state::<AppState>();
        check_private_gate(&window, &state)?;
        let _guard = state
            .remote_share_lock
            .lock()
            .map_err(|_| "Remote share lock poisoned.".to_string())?;
        let library_root = library_root(&state)?;
        let journal = RemoteReleaseJournal::open(&library_root).map_err(|e| e.to_string())?;
        journal.verify_audit_chain().map_err(|e| e.to_string())?;
        journal.read_audit_log().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("Audit log task failed: {e}"))?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientIdentityDto {
    pub x25519_public_key_b64: String,
    pub device_key_fp: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullMailboxReleaseInput {
    pub mailbox_url: String,
    #[serde(default)]
    pub mailbox_bearer_token: Option<String>,
    pub object_name: String,
    pub expected_node_id: String,
    #[serde(default)]
    pub save_to_exports: bool,
}

impl fmt::Debug for PullMailboxReleaseInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullMailboxReleaseInput")
            .field("mailbox_url_set", &!self.mailbox_url.is_empty())
            .field(
                "mailbox_bearer_token_supplied",
                &self.mailbox_bearer_token.is_some(),
            )
            .field("object_name", &self.object_name)
            .field("expected_node_id", &self.expected_node_id)
            .field("save_to_exports", &self.save_to_exports)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLocalBundleInput {
    pub bundle_dir: String,
    pub object_name: String,
    pub expected_node_id: String,
    #[serde(default)]
    pub save_to_exports: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedReleaseDto {
    pub release_id: String,
    pub node_id: String,
    pub take_id: String,
    pub stem: String,
    pub exported_duration_ms: u64,
    pub exported_bytes: u64,
    pub allow_download: bool,
    pub not_after_utc: String,
    pub saved_path: Option<String>,
    pub summary: String,
}

fn recipient_identity_core(data_dir: &Path) -> Result<RecipientIdentityDto, String> {
    let key = RecipientDeviceKeypair::load_or_create(data_dir).map_err(|e| e.to_string())?;
    Ok(RecipientIdentityDto {
        x25519_public_key_b64: key.public_key_b64(),
        device_key_fp: key.device_key_fp(),
    })
}

/// Creates this device's receiving key on the first explicit request. Startup and the
/// status command never call this, so nobody gets a receiving identity by accident.
#[tauri::command]
pub async fn remote_share_recipient_identity(
    window: tauri::WebviewWindow,
) -> Result<RecipientIdentityDto, String> {
    private_task(window, |state, _| recipient_identity_core(&state.data_dir)).await
}

#[tauri::command]
pub async fn remote_share_compute_safety_code(
    sender_node_id: String,
    invite_nonce: String,
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    private_task(window, move |state, _| {
        recipient_safety_code_core(&state.data_dir, &sender_node_id, &invite_nonce)
    })
    .await
}

fn recipient_safety_code_core(
    data_dir: &Path,
    sender_node_id: &str,
    invite_nonce: &str,
) -> Result<String, String> {
    let sender = sender_node_id.trim();
    let nonce = invite_nonce.trim();
    if sender.is_empty() || nonce.is_empty() {
        return Err("Enter the sender Node ID and invite nonce to compute the safety code.".into());
    }
    let key = RecipientDeviceKeypair::load_or_create(data_dir).map_err(|e| e.to_string())?;
    Ok(compute_pairing_safety_code(
        sender,
        &key.public_key_b64(),
        nonce,
    ))
}

/// Both receive paths end here. A grant to view is not a grant to keep, so nothing is
/// written unless the operator asked to save and the signed grant permits it.
fn receive_release_core(
    data_dir: &Path,
    opened: OpenedRelease,
    node_id: String,
    save: bool,
) -> Result<ReceivedReleaseDto, String> {
    let not_after = chrono::DateTime::parse_from_rfc3339(&opened.not_after_utc)
        .map_err(|_| "The release expiry timestamp is invalid.".to_string())?;
    if not_after <= chrono::Utc::now() {
        return Err("This release expired before it could be opened.".into());
    }
    if save && !opened.allow_download {
        return Err("This release is view-only and does not permit saving a copy.".into());
    }
    let saved_path = if save {
        let path = save_received_clip(data_dir, &opened).map_err(|e| match e {
            RemoteShareError::AlreadyExists(message) => message,
            e => format!("The verified clip could not be saved. {e}"),
        })?;
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    };
    let summary = match (save, opened.allow_download) {
        (true, _) => "The clip was verified and a copy was saved on this computer.",
        (false, true) => "The clip was verified. No copy was saved, but this release permits one.",
        (false, false) => "The clip was verified. This release is view-only, so no copy was saved.",
    };
    let meta = opened.metadata;
    Ok(ReceivedReleaseDto {
        release_id: meta.release_id,
        node_id,
        take_id: meta.take_id,
        stem: meta.stem,
        exported_duration_ms: meta.exported_duration_ms,
        exported_bytes: meta.exported_bytes,
        allow_download: opened.allow_download,
        not_after_utc: opened.not_after_utc,
        saved_path,
        summary: summary.into(),
    })
}

/// The window can move to the Room TV while a transfer runs, so the private display
/// gate and practice interlock are checked again before any clip details or files are produced.
async fn finish_receive(
    window: tauri::WebviewWindow,
    opened: OpenedRelease,
    node_id: String,
    save: bool,
    permit: BackgroundJobPermit,
) -> Result<ReceivedReleaseDto, String> {
    private_task(window, move |state, _| {
        finish_receive_core(state, opened, node_id, save, permit)
    })
    .await
}

fn finish_receive_core(
    state: &AppState,
    opened: OpenedRelease,
    node_id: String,
    save: bool,
    _permit: BackgroundJobPermit,
) -> Result<ReceivedReleaseDto, String> {
    state.refresh_interlock_watch(true);
    state
        .remote_share_interlock
        .borrow()
        .check_maintenance_safe()
        .map_err(|_| {
            "Practice is active, so opening or saving received clips is paused.".to_string()
        })?;
    receive_release_core(&state.data_dir, opened, node_id, save)
}

/// Uses only the credential supplied for this pull. The saved mailbox token must never
/// be sent to an address that came with someone else's release.
#[cfg(feature = "remote-updates")]
fn build_pull_adapter(
    mailbox_url: String,
    bearer: Option<&str>,
    governor: &BackgroundGovernor,
    practice: watch::Receiver<InterlockSnapshot>,
) -> Result<HttpMailboxAdapter, String> {
    let relay = RelayConfig {
        mailbox_url: Some(mailbox_url),
        ..Default::default()
    };
    build_mailbox_adapter_for_config(&relay, bearer, governor, practice)
}

#[tauri::command]
pub async fn remote_share_pull_mailbox_release(
    mut input: PullMailboxReleaseInput,
    window: tauri::WebviewWindow,
) -> Result<ReceivedReleaseDto, String> {
    let bearer = input
        .mailbox_bearer_token
        .take()
        .map(Zeroizing::new)
        .filter(|token| !token.is_empty());
    #[cfg(not(feature = "remote-updates"))]
    {
        drop(bearer);
        private_task(window, |_, _| {
            Err("HTTPS mailbox transport is not compiled into this build.".into())
        })
        .await
    }
    #[cfg(feature = "remote-updates")]
    {
        let mailbox_url = input.mailbox_url;
        let (adapter, device_key) = private_task(window.clone(), move |state, _| {
            state.refresh_interlock_watch(true);
            let adapter = build_pull_adapter(
                mailbox_url,
                bearer.as_deref().map(String::as_str),
                &state.remote_share_governor,
                state.remote_share_interlock.subscribe(),
            )?;
            let key = RecipientDeviceKeypair::load_or_create(&state.data_dir)
                .map_err(|e| e.to_string())?;
            Ok((adapter, key))
        })
        .await?;
        let sealed = adapter
            .get_sealed(&input.object_name, &input.expected_node_id)
            .await
            .map_err(|e| e.to_string())?;
        let permit = private_task(window.clone(), |state, _| {
            state.refresh_interlock_watch(true);
            state
                .remote_share_governor
                .try_admit(&state.remote_share_interlock.borrow())
                .map_err(|_| {
                    "Practice or another background transfer is active. Wait a moment and try again."
                        .to_string()
                })
        })
        .await?;
        let expected_node_id = input.expected_node_id.clone();
        let (opened, permit) = tokio::task::spawn_blocking(move || {
            let opened =
                open_sealed_release(&sealed, &device_key, &expected_node_id, chrono::Utc::now())
                    .map_err(|e| e.to_string())?;
            Ok::<_, String>((opened, permit))
        })
        .await
        .map_err(|_| "The release decryption task failed.".to_string())??;
        finish_receive(
            window,
            opened,
            input.expected_node_id,
            input.save_to_exports,
            permit,
        )
        .await
    }
}

#[cfg(not(feature = "remote-share-iroh"))]
const DIRECT_NOT_COMPILED: &str = "Direct peer transfer is not compiled into this build.";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(feature = "remote-share-iroh"), allow(dead_code))]
pub struct DirectHandoffInput {
    pub release_id: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectHandoffDto {
    pub release_id: String,
    pub handoff_code: String,
    pub direct_address_count: usize,
    pub relay_configured: bool,
}

/// Only a release that a recipient could pull right now gets a code. The code grants
/// nothing, but handing out a dead one would leave the recipient waiting for nothing.
#[cfg(feature = "remote-share-iroh")]
fn direct_handoff_core(
    data_dir: &Path,
    library_root: &Path,
    release_id: &str,
    hint: Option<retakeforge::remote_share::iroh_service::DialHint>,
) -> Result<DirectHandoffDto, String> {
    use retakeforge::remote_share::handoff::DirectHandoff;
    let hint = hint.ok_or(
        "Direct peer sharing is not running on this computer. Turn it on before creating a handoff code.",
    )?;
    let record = load_release(library_root, release_id.trim())?;
    let node = NodeIdentity::load_or_create(data_dir).map_err(|e| e.to_string())?;
    if !matches!(record.adapter_id.as_str(), "iroh_direct" | "iroh")
        || !matches!(
            record.state,
            RemoteReleaseState::Published | RemoteReleaseState::ReceiptCommitted
        )
        || record.revoked_at_utc.is_some()
        || record.node_id != node.node_id
    {
        return Err("This release is not currently published for direct peer transfer.".into());
    }
    let now = chrono::Utc::now();
    let mut unexpired = record
        .recipients
        .iter()
        .filter(|entry| {
            chrono::DateTime::parse_from_rfc3339(&entry.not_after_utc).is_ok_and(|end| end > now)
        })
        .peekable();
    if unexpired.peek().is_none() {
        return Err("This release has expired. Share the clip again to create a new one.".into());
    }
    // Enrolling a revoked device again gives it a new ID, which this release never named.
    let registry = RecipientRegistry::load(data_dir).map_err(|e| e.to_string())?;
    if !unexpired.any(|entry| {
        registry
            .get_active_device(&entry.device_id)
            .is_ok_and(|device| {
                device.recipient_id == entry.recipient_id
                    && device.device_key_fp == entry.device_key_fp
            })
    }) {
        return Err("Every device this release was shared with has been revoked. Share the clip again with an enrolled device.".into());
    }
    if hint.addresses.is_empty() && !hint.relay_configured {
        return Err("This computer has no network address that a recipient could reach. Connect it to a network or configure a relay.".into());
    }
    let handoff = DirectHandoff {
        node_id: record.node_id,
        release_id: record.release_id,
        revocation_epoch: record.revocation_epoch,
        endpoint_id: hint.endpoint_id,
        addresses: hint.addresses,
    };
    Ok(DirectHandoffDto {
        handoff_code: handoff
            .encode(hint.loopback_only)
            .map_err(|_| "The handoff code could not be created for this release.")?,
        release_id: handoff.release_id,
        direct_address_count: handoff.addresses.len(),
        relay_configured: hint.relay_configured,
    })
}

#[tauri::command]
pub async fn remote_share_direct_handoff(
    input: DirectHandoffInput,
    window: tauri::WebviewWindow,
) -> Result<DirectHandoffDto, String> {
    #[cfg(not(feature = "remote-share-iroh"))]
    {
        drop(input);
        private_task(window, |_, _| Err(DIRECT_NOT_COMPILED.into())).await
    }
    #[cfg(feature = "remote-share-iroh")]
    {
        private_task(window.clone(), |_, _| Ok(())).await?;
        let server = window.state::<AppState>().iroh_share_server.clone();
        let hint = server.dial_hint().await;
        // Gathering addresses can take a moment. Check the display and release after it.
        private_release_task(window, move |state, library_root, _| {
            direct_handoff_core(&state.data_dir, library_root, &input.release_id, hint)
        })
        .await
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullDirectReleaseInput {
    pub handoff_code: String,
    pub expected_node_id: String,
    pub save_to_exports: bool,
}

// The code lists the sender's network addresses, so keep it out of logs.
impl fmt::Debug for PullDirectReleaseInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PullDirectReleaseInput")
            .field("handoff_code_bytes", &self.handoff_code.len())
            .field("expected_node_id", &self.expected_node_id)
            .field("save_to_exports", &self.save_to_exports)
            .finish()
    }
}

/// Everything one direct pull needs, owned so that no lock spans the network phase.
#[cfg(feature = "remote-share-iroh")]
struct DirectPull {
    handoff: retakeforge::remote_share::handoff::DirectHandoff,
    device: RecipientDeviceKeypair,
    relay: RelayConfig,
    save: bool,
    bind_addr: std::net::SocketAddr,
    governor: BackgroundGovernor,
    practice: watch::Receiver<InterlockSnapshot>,
}

#[cfg(feature = "remote-share-iroh")]
impl DirectPull {
    fn prepare(
        state: &AppState,
        input: &PullDirectReleaseInput,
        bind_addr: std::net::SocketAddr,
    ) -> Result<Self, String> {
        use retakeforge::remote_share::{
            handoff::{is_local_network, DirectHandoff},
            iroh_transport::PullError,
        };
        // An endpoint bound to loopback can only ever reach this computer, so only
        // then may the code contain loopback addresses. The app never binds that way.
        let mut handoff = DirectHandoff::decode(
            &input.handoff_code,
            &input.expected_node_id,
            bind_addr.ip().is_loopback(),
        )
        .map_err(|e| e.to_string())?;
        state.refresh_interlock_watch(true);
        let practice = state.remote_share_interlock.subscribe();
        if practice.borrow().check_maintenance_safe().is_err() {
            return Err(PullError::PausedForPractice.to_string());
        }
        // Pressing pull allows this one connection, not every saved setting. A relay kept
        // from an earlier choice stays unused until direct peer transfer is active again.
        let config = PersistedTransportConfig::load(&state.data_dir)
            .and_then(PersistedTransportConfig::validate_and_normalize)
            .map_err(|_| "The sharing settings on this computer could not be read. Save them again and retry.")?;
        let relay = if config.mode == RemoteShareTransportMode::Iroh {
            config.relay
        } else {
            RelayConfig::default()
        };
        // Without a relay in use, settings promise local network transfers only.
        if relay.iroh_relay_url.is_none() {
            handoff.addresses.retain(is_local_network);
            if handoff.addresses.is_empty() {
                return Err("This sender is not on your local network. To connect across networks, choose Direct peer transfer in sharing settings, enter the relay you both use, and try again.".into());
            }
        }
        let device =
            RecipientDeviceKeypair::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        Ok(Self {
            handoff,
            device,
            relay,
            save: input.save_to_exports,
            bind_addr,
            governor: state.remote_share_governor.clone(),
            practice,
        })
    }

    async fn run(self) -> Result<(OpenedRelease, BackgroundJobPermit), String> {
        use retakeforge::remote_share::{
            authority::{Action, PullRequest},
            iroh_transport::{PullError, ShareEndpoint},
        };
        let node_id = self.handoff.node_id;
        let mut peer = iroh::EndpointAddr::new(self.handoff.endpoint_id);
        for addr in self.handoff.addresses {
            peer = peer.with_ip_addr(addr);
        }
        let request = PullRequest {
            release_id: self.handoff.release_id,
            // The sender minted a random device ID that this computer never saw.
            device_id: self.device.device_key_fp(),
            revocation_epoch: self.handoff.revocation_epoch,
            action: if self.save {
                Action::Download
            } else {
                Action::View
            },
        };
        let endpoint = ShareEndpoint::bind(
            &self.relay,
            self.bind_addr,
            self.governor.clone(),
            self.practice.clone(),
        )
        .await
        .map_err(|_| "This computer could not open a network connection for the transfer.")?;
        let pulled = endpoint
            .pull_with_permit(&peer, &node_id, &self.device, request)
            .await;
        endpoint.close().await;
        // The permit stays held through decryption and saving, so another job cannot
        // force a clip that already arrived to be downloaded again.
        let (sealed, permit) = pulled.map_err(|e| e.to_string())?;
        if self.practice.borrow().check_maintenance_safe().is_err() {
            return Err(PullError::PausedForPractice.to_string());
        }
        let device = self.device;
        tokio::task::spawn_blocking(move || {
            open_sealed_release(&sealed, &device, &node_id, chrono::Utc::now())
                .map(|opened| (opened, permit))
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| "The release decryption task failed.".to_string())?
    }
}

/// Dials the sender directly. This computer's own listener does not need to be on.
#[tauri::command]
pub async fn remote_share_pull_direct_release(
    input: PullDirectReleaseInput,
    window: tauri::WebviewWindow,
) -> Result<ReceivedReleaseDto, String> {
    #[cfg(not(feature = "remote-share-iroh"))]
    {
        drop(input);
        private_task(window, |_, _| Err(DIRECT_NOT_COMPILED.into())).await
    }
    #[cfg(feature = "remote-share-iroh")]
    {
        let (pull, node_id, save) = private_task(window.clone(), move |state, _| {
            let pull = DirectPull::prepare(state, &input, listener_bind_addr())?;
            let node_id = pull.handoff.node_id.clone();
            Ok((pull, node_id, input.save_to_exports))
        })
        .await?;
        let (opened, permit) = pull.run().await?;
        finish_receive(window, opened, node_id, save, permit).await
    }
}

fn open_local_bundle_core(
    input: &OpenLocalBundleInput,
    device_key: &RecipientDeviceKeypair,
) -> Result<OpenedRelease, String> {
    if input.bundle_dir.trim().is_empty() {
        return Err("Choose the folder that contains the encrypted release.".into());
    }
    validate_object_name(&input.object_name)
        .map_err(|_| "The release object name is not valid.".to_string())?;
    let root = PathBuf::from(&input.bundle_dir);
    // The adapter reads whole files into memory. Bound them first so a stray or hostile
    // bundle cannot starve recording. Senders cap the clip itself at the mailbox limit,
    // so allow a little more here for the encryption framing.
    for (name, limit) in [
        ("manifest.json", 4 * MAX_MAILBOX_MANIFEST_BYTES),
        (
            "payload.enc",
            MAX_MAILBOX_CIPHERTEXT_BYTES + MAX_MAILBOX_CIPHERTEXT_BYTES / 1024,
        ),
    ] {
        let meta = std::fs::metadata(root.join(&input.object_name).join(name))
            .map_err(|_| "The encrypted release could not be read from that folder.".to_string())?;
        if !meta.is_file() || meta.len() > limit as u64 {
            return Err("The encrypted release is invalid or exceeds its size limit.".into());
        }
    }
    let sealed = LocalRfshareAdapter::new(root)
        .get_sealed(&input.object_name, &input.expected_node_id)
        .map_err(|e| e.to_string())?;
    // A renamed bundle is still validly signed, but it is not the release that was asked for.
    if sealed.object_name() != input.object_name {
        return Err("The folder contains a different release than the one requested.".into());
    }
    open_sealed_release(
        &sealed,
        device_key,
        &input.expected_node_id,
        chrono::Utc::now(),
    )
    .map_err(|e| e.to_string())
}

/// Opens an encrypted bundle from local storage. This works without any network feature.
#[tauri::command]
pub async fn remote_share_open_local_bundle(
    input: OpenLocalBundleInput,
    window: tauri::WebviewWindow,
) -> Result<ReceivedReleaseDto, String> {
    let (device_key, permit) = private_task(window.clone(), |state, _| {
        state.refresh_interlock_watch(true);
        let permit = state
            .remote_share_governor
            .try_admit(&state.remote_share_interlock.borrow())
            .map_err(|_| {
                "Practice or another background transfer is active. Wait a moment and try again."
                    .to_string()
            })?;
        let key =
            RecipientDeviceKeypair::load_or_create(&state.data_dir).map_err(|e| e.to_string())?;
        Ok((key, permit))
    })
    .await?;
    // Removable or network storage can be slow, so read it without the sharing lock
    // while keeping the background media permit held through save.
    let (opened, input, permit) = tokio::task::spawn_blocking(move || {
        open_local_bundle_core(&input, &device_key).map(|opened| (opened, input, permit))
    })
    .await
    .map_err(|_| "The local release task failed.".to_string())??;
    finish_receive(
        window,
        opened,
        input.expected_node_id,
        input.save_to_exports,
        permit,
    )
    .await
}

#[cfg(test)]
mod release_tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    const MEDIA: &[u8] = b"reviewed bytes";

    struct Fixture {
        data: TempDir,
        library: PathBuf,
        pending: Mutex<PendingRemoteShareStore>,
        confirm: ConfirmShareInput,
        release_id: String,
        key: RecipientDeviceKeypair,
    }

    impl Fixture {
        fn prepare() -> Self {
            Self::prepare_with_config(&PersistedTransportConfig::default())
        }

        fn prepare_with_config(config: &PersistedTransportConfig) -> Self {
            Self::prepare_with_grant(config, false)
        }

        fn prepare_with_grant(config: &PersistedTransportConfig, allow_download: bool) -> Self {
            let key = RecipientDeviceKeypair::generate().unwrap();
            Self::prepare_for_key(config, allow_download, key)
        }

        fn prepare_for_key(
            config: &PersistedTransportConfig,
            allow_download: bool,
            key: RecipientDeviceKeypair,
        ) -> Self {
            let data = TempDir::new().unwrap();
            config.save(data.path()).unwrap();
            let library = data.path().join("library");
            let pending = Mutex::default();
            let mut registry = RecipientRegistry::default();
            let device = registry
                .enroll_device("person".into(), "phone".into(), key.public_key_b64(), true)
                .unwrap();
            registry.save(data.path()).unwrap();
            let input: PrepareShareInput = serde_json::from_value(json!({
                "takeId": "take-1", "consentBasis": "self_subject",
                "recipients": [{"deviceId": device.device_id, "allowDownload": allow_download,
                    "notAfterUtc": (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339()}]
            }))
            .unwrap();
            assert!(input.expected_trim_revision.is_none());
            assert!(input.subject_ids.is_empty());
            let clip = ShareClipSummary {
                take_id: input.take_id.clone(),
                object_sha256: "a".repeat(64),
                trim_revision: 7,
                trim_start_ms: 1000,
                trim_end_ms: 4000,
                exported_duration_ms: 3000,
                exported_bytes: MEDIA.len() as u64,
                exported_sha256: format!("{:x}", Sha256::digest(MEDIA)),
                stem: "reviewed-clip".into(),
                pack_attachment: None,
            };
            let preview = prepare_release_core(&pending, data.path(), "main", input, clip).unwrap();
            assert_eq!(preview.recipients[0].download, allow_download);
            assert!(!library.exists());
            let confirm = serde_json::from_value(json!({
                "intentId": preview.intent_id, "confirmedConsentSnapshotSha256": preview.consent_snapshot_sha256,
                "takeId": "take-1", "expectedTrimRevision": 7
            })).unwrap();
            Self {
                data,
                library,
                pending,
                confirm,
                release_id: preview.release_id,
                key,
            }
        }

        fn stage(&self, bytes: &[u8]) -> Result<RemoteReleaseRecord, String> {
            confirm_release_core(
                &self.pending,
                self.data.path(),
                &self.library,
                &self.confirm,
                bytes,
            )
        }

        fn job(&self, record: RemoteReleaseRecord) -> ReleaseJob {
            ReleaseJob {
                data_dir: self.data.path().to_owned(),
                library_root: self.library.clone(),
                record,
                #[cfg(feature = "remote-updates")]
                adapter: None,
            }
        }
    }

    /// Stage a clip and describe the local bundle as the receiving UI would.
    fn staged_bundle(allow_download: bool) -> (Fixture, serde_json::Value) {
        let f = Fixture::prepare_with_grant(&PersistedTransportConfig::default(), allow_download);
        let record = f.stage(MEDIA).unwrap();
        let input = json!({
            "bundleDir": f.library.join("remote_releases/staged"),
            "objectName": record.seal.unwrap().object_name,
            "expectedNodeId": record.node_id,
        });
        (f, input)
    }

    fn open_bundle(f: &Fixture, input: &serde_json::Value) -> Result<OpenedRelease, String> {
        open_local_bundle_core(&serde_json::from_value(input.clone()).unwrap(), &f.key)
    }

    #[test]
    fn a_release_needs_a_known_reason() {
        let with = |basis: Option<serde_json::Value>| {
            let mut input = json!({ "takeId": "take-1", "recipients": [] });
            if let Some(basis) = basis {
                input["consentBasis"] = basis;
            }
            serde_json::from_value::<PrepareShareInput>(input)
        };
        for known in ["self_subject", "guardian", "adult_subject"] {
            assert!(with(Some(json!(known))).is_ok());
        }
        assert!(with(None).is_err());
        for refused in [
            json!(null),
            json!(""),
            json!("self"),
            json!("Guardian"),
            json!(0),
        ] {
            assert!(with(Some(refused)).is_err());
        }
    }

    #[test]
    fn view_only_bundle_opens_but_never_writes_a_copy() {
        let (f, input) = staged_bundle(false);
        let parsed: OpenLocalBundleInput = serde_json::from_value(input.clone()).unwrap();
        assert!(!parsed.save_to_exports);
        let node = parsed.expected_node_id;
        let opened = open_bundle(&f, &input).unwrap();
        assert_eq!(opened.media_bytes, MEDIA);
        assert!(save_received_clip(f.data.path(), &opened).is_err());
        assert_eq!(
            receive_release_core(f.data.path(), opened.clone(), node.clone(), true).unwrap_err(),
            "This release is view-only and does not permit saving a copy."
        );
        let dto = receive_release_core(f.data.path(), opened.clone(), node.clone(), false).unwrap();
        assert!(!f.data.path().join("received_clips").exists());
        assert!(!dto.summary.contains(['\u{b7}', '\u{2022}', '\u{2014}']));
        assert_eq!(
            serde_json::to_value(&dto).unwrap(),
            json!({
                "releaseId": f.release_id, "nodeId": node, "takeId": "take-1",
                "stem": "reviewed-clip", "exportedDurationMs": 3000,
                "exportedBytes": MEDIA.len(), "allowDownload": false,
                "notAfterUtc": opened.not_after_utc, "savedPath": null,
                "summary": dto.summary,
            })
        );
    }

    #[test]
    fn permitted_copy_is_private_and_never_replaces_an_existing_file() {
        let (f, input) = staged_bundle(true);
        let data = f.data.path();
        let opened = open_bundle(&f, &input).unwrap();
        let receive = |save| receive_release_core(data, opened.clone(), "node".into(), save);
        assert!(receive(false).unwrap().saved_path.is_none());
        let dir = data.join("received_clips");
        assert!(!dir.exists());

        let saved = PathBuf::from(receive(true).unwrap().saved_path.unwrap());
        let name = format!("reviewed-clip-{}.mp4", &f.release_id[..12]);
        assert_eq!(saved, dir.join(name));
        assert_eq!(std::fs::read(&saved).unwrap(), MEDIA);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&dir), mode(&saved)), (0o700, 0o600));
        }
        std::fs::write(&saved, b"edited by the owner").unwrap();
        let error = receive(true).unwrap_err();
        assert!(error.contains("already saved"), "{error}");
        assert!(!error.contains(data.to_str().unwrap()));
        assert_eq!(std::fs::read(&saved).unwrap(), b"edited by the owner");
        // The refused attempt must not leave a second plaintext file behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn hostile_clip_names_stay_inside_received_clips() {
        let (f, input) = staged_bundle(true);
        let data = f.data.path();
        let dir = data.join("received_clips");
        let mut opened = open_bundle(&f, &input).unwrap();
        for (i, (stem, expected)) in [
            ("../../etc/passwd", "etc-passwd"),
            ("..\\..\\C:\\evil", "C--evil"),
            ("/", "clip"),
            ("..", "clip"),
            ("nul\0\nname", "nul--name"),
            ("x".repeat(200).as_str(), "x".repeat(64).as_str()),
        ]
        .into_iter()
        .enumerate()
        {
            opened.metadata.stem = stem.into();
            opened.metadata.release_id = format!("../{i}/..\\abcdefghijklmnop");
            let saved = save_received_clip(data, &opened).unwrap();
            assert_eq!(saved.parent(), Some(dir.as_path()));
            assert_eq!(
                saved.file_name().unwrap().to_str().unwrap(),
                format!("{expected}-{i}abcdefghijk.mp4")
            );
        }
        #[cfg(unix)]
        {
            std::fs::remove_dir_all(&dir).unwrap();
            let outside = data.join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, &dir).unwrap();
            assert!(save_received_clip(data, &opened).is_err());
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        }
    }

    #[test]
    fn local_bundle_rejects_wrong_device_node_name_and_oversized_files() {
        let (f, input) = staged_bundle(true);
        let parsed: OpenLocalBundleInput = serde_json::from_value(input.clone()).unwrap();
        let stranger = RecipientDeviceKeypair::generate().unwrap();
        assert!(open_local_bundle_core(&parsed, &stranger).is_err());
        for (field, value) in [
            ("expectedNodeId", "0".repeat(32)),
            ("objectName", "../staged".into()),
            ("objectName", "missing.rfblob".into()),
            ("bundleDir", " ".into()),
        ] {
            let mut bad = input.clone();
            bad[field] = value.into();
            let error = open_bundle(&f, &bad).unwrap_err();
            assert!(!error.contains(f.data.path().to_str().unwrap()), "{error}");
        }
        let staged = Path::new(&parsed.bundle_dir);
        let bundle = staged.join(&parsed.object_name);
        let renamed = staged.join("renamed.rfblob");
        std::fs::rename(&bundle, &renamed).unwrap();
        let mut other = input.clone();
        other["objectName"] = "renamed.rfblob".into();
        assert!(open_bundle(&f, &other)
            .unwrap_err()
            .contains("different release"));
        std::fs::rename(&renamed, &bundle).unwrap();
        let payload = std::fs::OpenOptions::new()
            .write(true)
            .open(bundle.join("payload.enc"))
            .unwrap();
        payload.set_len(1 << 30).unwrap();
        assert!(open_bundle(&f, &input).unwrap_err().contains("size limit"));
    }

    #[test]
    fn status_never_creates_a_receiving_identity() {
        let data = TempDir::new().unwrap();
        let state = AppState::new(data.path().to_owned());
        assert!(load_status_locked(&state)
            .unwrap_err()
            .contains("clip folder"));
        load_status_from(&state, &data.path().join("library")).unwrap();
        let key = data.path().join("remote_share/recipient_device.key");
        assert!(!key.exists());
        let first = serde_json::to_value(recipient_identity_core(data.path()).unwrap()).unwrap();
        assert!(key.exists());
        let again = recipient_identity_core(data.path()).unwrap();
        assert_eq!(
            first,
            json!({"x25519PublicKeyB64": again.x25519_public_key_b64,
                "deviceKeyFp": again.device_key_fp})
        );
        state.diag.shutdown();
    }

    #[test]
    fn sender_and_recipient_compute_the_same_safety_code() {
        use retakeforge::remote_share::identity::PendingPairingStore;
        let (sender, recipient) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let node = NodeIdentity::load_or_create(sender.path()).unwrap();
        let public_key = recipient_identity_core(recipient.path())
            .unwrap()
            .x25519_public_key_b64;
        let mut pairings = PendingPairingStore::default();
        let invite = pairings.begin(&node.node_id, &public_key).unwrap();
        let code = recipient_safety_code_core(
            recipient.path(),
            &format!(" {} ", node.node_id),
            &invite.invite_nonce,
        )
        .unwrap();
        assert_eq!(code, invite.safety_code);
        assert_eq!(
            pairings
                .verify_and_consume(&invite.invite_id, &code)
                .unwrap(),
            public_key
        );
        assert!(recipient_safety_code_core(recipient.path(), " ", "nonce").is_err());
    }

    #[test]
    fn direct_transfer_uses_the_agreed_wire_names_and_redacts_the_code() {
        let input: DirectHandoffInput = serde_json::from_value(json!({"releaseId": "r"})).unwrap();
        assert_eq!(input.release_id, "r");
        let dto = DirectHandoffDto {
            release_id: "r".into(),
            handoff_code: "RFDP1:x".into(),
            direct_address_count: 2,
            relay_configured: false,
        };
        assert_eq!(
            serde_json::to_value(dto).unwrap(),
            json!({"releaseId": "r", "handoffCode": "RFDP1:x",
                "directAddressCount": 2, "relayConfigured": false})
        );
        let input: PullDirectReleaseInput = serde_json::from_value(json!({
            "handoffCode": "RFDP1:private", "expectedNodeId": "node", "saveToExports": true
        }))
        .unwrap();
        assert!(input.save_to_exports);
        assert!(!format!("{input:?}").contains("private"));
        #[cfg(not(feature = "remote-share-iroh"))]
        assert_eq!(
            DIRECT_NOT_COMPILED,
            "Direct peer transfer is not compiled into this build."
        );
    }

    #[test]
    fn pull_input_uses_the_agreed_wire_names_and_redacts_the_token() {
        let input: PullMailboxReleaseInput = serde_json::from_value(json!({
            "mailboxUrl": "https://mailbox.example.com", "objectName": "a.rfblob",
            "expectedNodeId": "node"
        }))
        .unwrap();
        assert!(input.mailbox_bearer_token.is_none() && !input.save_to_exports);
        let input: PullMailboxReleaseInput = serde_json::from_value(json!({
            "mailboxUrl": "https://mailbox.example.com", "mailboxBearerToken": "secret-token",
            "objectName": "a.rfblob", "expectedNodeId": "node", "saveToExports": true
        }))
        .unwrap();
        assert!(input.save_to_exports);
        let debug = format!("{input:?}");
        assert!(!debug.contains("secret-token") && !debug.contains("example.com"));
    }

    #[cfg(feature = "remote-updates")]
    #[tokio::test]
    async fn mailbox_pull_uses_the_supplied_token_and_saves_a_permitted_copy() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (f, input) = staged_bundle(true);
        let object = input["objectName"].as_str().unwrap().to_owned();
        let node = input["expectedNodeId"].as_str().unwrap().to_owned();
        let bundle = f.library.join("remote_releases/staged").join(&object);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let prefix = format!("GET /v1/objects/{object}/");
        let server = tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    assert_ne!(reader.read_line(&mut head).await.unwrap(), 0);
                }
                let part = head.strip_prefix(&prefix).unwrap();
                let file = match part.split(' ').next().unwrap() {
                    "manifest.json" => "manifest.json",
                    "payload.bin" => "payload.enc",
                    other => panic!("Unexpected mailbox request: {other}"),
                };
                let (status, body) = if head.contains("Bearer secret-token\r\n") {
                    ("200 OK", std::fs::read(bundle.join(file)).unwrap())
                } else {
                    ("401 Unauthorized", vec![])
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
                stream.write_all(&body).await.unwrap();
            }
        });
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let governor = BackgroundGovernor::new();
        let pull = async |token| {
            let adapter =
                build_pull_adapter(url.clone(), token, &governor, practice.subscribe()).unwrap();
            pull_and_open_mailbox_release(&adapter, &object, &node, &f.key, chrono::Utc::now())
                .await
                .map_err(|e| e.to_string())
        };
        let opened = pull(Some("secret-token")).await.unwrap();
        let dto = receive_release_core(f.data.path(), opened, node.clone(), true).unwrap();
        assert_eq!(dto.release_id, f.release_id);
        assert_eq!(std::fs::read(dto.saved_path.unwrap()).unwrap(), MEDIA);
        for token in [None, Some("wrong-token")] {
            let error = pull(token).await.unwrap_err();
            assert!(error.contains("access denied") && !error.contains("wrong-token"));
        }
        practice.send_modify(|s| s.live_delay_playback_active = true);
        let error = pull(Some("secret-token")).await.unwrap_err();
        assert!(error.contains("paused"), "{error}");
        server.abort();
    }

    #[test]
    fn substituted_bytes_consume_intent_without_staging() {
        let f = Fixture::prepare();
        assert!(f.stage(b"modified bytes").is_err());
        assert!(f.stage(MEDIA).is_err());
        assert!(!f.library.exists());
        let err = crate::delay::read_trimmed_take_slice_from_library(&f.library, "take-1", None, 1)
            .unwrap_err();
        assert!(!err.contains(&f.data.path().display().to_string()));
    }

    #[tokio::test]
    async fn local_commit_uses_desk_identity_and_cleanup_requires_revocation() {
        let f = Fixture::prepare();
        let record = f.stage(MEDIA).unwrap();
        assert_eq!(record, load_release(&f.library, &f.release_id).unwrap());
        assert_eq!(record.approver.actor_id, "desk_operator");
        assert_eq!(record.approver.device_id, "main");
        assert_eq!(record.trim_revision, 7);
        assert!(record.pack_attachment.is_none());
        let result = f.job(record.clone()).publish().await.unwrap();
        let wire = serde_json::to_value(result).unwrap();
        assert_eq!(wire["record"]["releaseId"], f.release_id);
        assert_eq!(wire["summary"], "Encrypted local release bundle committed.");
        assert!(f.job(record.clone()).cleanup().await.is_err());
        let journal = RemoteReleaseJournal::open(&f.library).unwrap();
        let revoked = journal
            .revoke_release(&f.release_id, &record.node_id, 1, "revoked")
            .unwrap();
        assert!(
            f.job(revoked.clone())
                .cleanup()
                .await
                .unwrap()
                .deleted_guaranteed
        );
        assert_eq!(load_release(&f.library, &f.release_id).unwrap(), revoked);
    }

    #[test]
    fn transport_status_defaults_to_no_listener_on_the_wire() {
        let dto = transport_status_dto(&PersistedTransportConfig::default(), false, None);
        let wire = serde_json::to_value(dto).unwrap();
        assert_eq!(wire["irohListenerActive"], false);
        assert_eq!(wire.get("irohEndpointId"), Some(&serde_json::Value::Null));
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn direct_publication_requires_a_successful_bind() {
        let config = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig::default(),
        };
        let f = Fixture::prepare_with_config(&config);
        let record = f.stage(MEDIA).unwrap();
        let state = AppState::new(f.data.path().to_owned());
        let loopback = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
        let occupied = std::net::UdpSocket::bind(loopback).unwrap();
        let publish = async |addr| {
            let transition = state.iroh_transition.clone().acquire_owned().await.unwrap();
            f.job(record.clone())
                .publish_direct(&state, transition, addr)
                .await
        };
        let error = publish(occupied.local_addr().unwrap()).await.unwrap_err();
        assert!(error.contains("listener could not start"), "{error}");
        assert!(!state.iroh_share_server.status().active);
        assert_eq!(
            load_release(&f.library, &f.release_id).unwrap().state,
            RemoteReleaseState::StagedEncrypted
        );

        let result = publish(loopback).await.unwrap();
        assert_eq!(result.record.state, RemoteReleaseState::Published);
        assert_eq!(result.record.release_id, f.release_id);
        assert_eq!(
            result.summary,
            "Encrypted release published for enrolled direct peer pull."
        );
        let status = transport_status_dto(&config, false, None).with_listener(&state);
        assert!(status.iroh_listener_active);
        assert!(status.iroh_endpoint_id.is_some());
        crate::shutdown_iroh(&state).await;
        assert!(!state.iroh_share_server.status().active);
        assert!(state.iroh_transition.is_closed());
        state.diag.shutdown();
    }

    /// A sender and a recipient with separate data directories, joined only by real
    /// loopback iroh endpoints and the handoff code.
    #[cfg(feature = "remote-share-iroh")]
    struct Peers {
        f: Fixture,
        sender: AppState,
        recipient: AppState,
        _recipient_dir: TempDir,
        node: String,
    }

    #[cfg(feature = "remote-share-iroh")]
    fn loopback() -> std::net::SocketAddr {
        std::net::SocketAddr::from(([127, 0, 0, 1], 0))
    }

    #[cfg(feature = "remote-share-iroh")]
    async fn receive(
        state: &AppState,
        code: &str,
        node: &str,
        save: bool,
    ) -> Result<ReceivedReleaseDto, String> {
        let input = serde_json::from_value(json!({
            "handoffCode": code, "expectedNodeId": node, "saveToExports": save
        }))
        .unwrap();
        let (opened, permit) = DirectPull::prepare(state, &input, loopback())?
            .run()
            .await?;
        let result = finish_receive_core(state, opened, node.into(), save, permit);
        assert_eq!(state.remote_share_governor.available_permits(), 1);
        result
    }

    #[cfg(feature = "remote-share-iroh")]
    impl Peers {
        fn config() -> PersistedTransportConfig {
            PersistedTransportConfig {
                mode: RemoteShareTransportMode::Iroh,
                relay: RelayConfig::default(),
            }
        }

        async fn published(allow_download: bool) -> Self {
            let recipient_dir = TempDir::new().unwrap();
            let recipient = AppState::new(recipient_dir.path().to_owned());
            let key = RecipientDeviceKeypair::load_or_create(recipient_dir.path()).unwrap();
            let f = Fixture::prepare_for_key(&Self::config(), allow_download, key);
            let sender = AppState::new(f.data.path().to_owned());
            let record = f.stage(MEDIA).unwrap();
            let node = record.node_id.clone();
            let peers = Self {
                f,
                sender,
                recipient,
                _recipient_dir: recipient_dir,
                node,
            };
            // Neither a stopped listener nor a staged release may produce a code.
            assert!(peers.handoff().await.err().unwrap().contains("not running"));
            sync_listener(
                &peers.sender,
                peers.f.library.clone(),
                &Self::config(),
                loopback(),
            )
            .await
            .unwrap();
            assert!(peers
                .handoff()
                .await
                .err()
                .unwrap()
                .contains("not currently published"));
            let transition = peers.sender.iroh_transition.clone();
            peers
                .f
                .job(record)
                .publish_direct(
                    &peers.sender,
                    transition.acquire_owned().await.unwrap(),
                    loopback(),
                )
                .await
                .unwrap();
            peers
        }

        async fn handoff(&self) -> Result<DirectHandoffDto, String> {
            direct_handoff_core(
                self.f.data.path(),
                &self.f.library,
                &self.f.release_id,
                self.sender.iroh_share_server.dial_hint().await,
            )
        }

        async fn receive(&self, code: &str, save: bool) -> Result<ReceivedReleaseDto, String> {
            receive(&self.recipient, code, &self.node, save).await
        }

        fn received_dir(&self) -> PathBuf {
            self.recipient.data_dir.join("received_clips")
        }

        async fn stop(self) {
            crate::shutdown_iroh(&self.sender).await;
            self.sender.diag.shutdown();
            self.recipient.diag.shutdown();
        }
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn direct_handoff_pulls_decrypts_and_saves_on_a_second_computer() {
        let p = Peers::published(true).await;
        let handoff = p.handoff().await.unwrap();
        assert_eq!(handoff.release_id, p.f.release_id);
        assert_eq!(handoff.direct_address_count, 1);
        assert!(!handoff.relay_configured);

        let viewed = p.receive(&handoff.handoff_code, false).await.unwrap();
        assert!(viewed.saved_path.is_none() && !p.received_dir().exists());
        let saved = p.receive(&handoff.handoff_code, true).await.unwrap();
        assert_eq!(saved.release_id, p.f.release_id);
        assert_eq!(saved.node_id, p.node);
        assert_eq!(saved.stem, "reviewed-clip");
        let path = PathBuf::from(saved.saved_path.unwrap());
        assert_eq!(path.parent(), Some(p.received_dir().as_path()));
        assert_eq!(std::fs::read(path).unwrap(), MEDIA);
        // Receiving never turned on a listener or created a sender identity.
        assert!(!p.recipient.iroh_share_server.status().active);
        let share = p.recipient.data_dir.join("remote_share");
        assert!(!share.join("iroh_endpoint.key").exists());
        assert!(!share.join("node_identity.json").exists());
        let actions: Vec<_> = RemoteReleaseJournal::open(&p.f.library)
            .unwrap()
            .read_audit_log()
            .unwrap()
            .into_iter()
            .map(|entry| entry.action)
            .filter(|action| action.starts_with("authorize_"))
            .collect();
        assert_eq!(actions, ["authorize_view", "authorize_download"]);
        p.stop().await;
    }

    /// The app binds to every interface. Codes made that way must work without loopback.
    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn app_listener_address_hands_out_only_reachable_addresses() {
        let p = Peers::published(true).await;
        p.sender.iroh_share_server.shutdown().await;
        let library = p.f.library.clone();
        sync_listener(&p.sender, library, &Peers::config(), listener_bind_addr())
            .await
            .unwrap();
        let hint = p.sender.iroh_share_server.dial_hint().await.unwrap();
        assert!(!hint.loopback_only);
        assert!(hint.addresses.iter().all(|a| !a.ip().is_loopback()));
        let handoff = p.handoff().await;
        if hint.addresses.is_empty() {
            // An isolated build machine may have no network interface at all.
            assert!(handoff.err().unwrap().contains("no network address"));
        } else {
            let input = serde_json::from_value(json!({
                "handoffCode": handoff.unwrap().handoff_code,
                "expectedNodeId": p.node, "saveToExports": false
            }))
            .unwrap();
            let pull = DirectPull::prepare(&p.recipient, &input, listener_bind_addr()).unwrap();
            assert_eq!(pull.run().await.unwrap().0.media_bytes, MEDIA);
        }
        p.stop().await;
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn direct_pull_denials_are_flat_and_write_nothing() {
        let p = Peers::published(false).await;
        let code = p.handoff().await.unwrap().handoff_code;
        // View-only: watching works, keeping a copy does not.
        assert!(!p.receive(&code, false).await.unwrap().allow_download);
        assert_eq!(p.receive(&code, true).await.unwrap_err(), "Access denied");

        // Anyone can hold the code. Without an enrolled key it is worth nothing.
        let stranger_dir = TempDir::new().unwrap();
        let stranger = AppState::new(stranger_dir.path().to_owned());
        assert_eq!(
            receive(&stranger, &code, &p.node, false).await.unwrap_err(),
            "Access denied"
        );
        assert!(!stranger_dir.path().join("received_clips").exists());
        stranger.diag.shutdown();

        let wrong_sender = receive(&p.recipient, &code, &"0".repeat(32), false).await;
        assert!(wrong_sender.unwrap_err().contains("different sender"));
        let damaged = p.receive(&code[..20], false).await.unwrap_err();
        assert!(damaged.contains("incomplete or damaged"), "{damaged}");
        // The app itself binds to every interface, which rules out loopback targets.
        let input = serde_json::from_value(json!({
            "handoffCode": code, "expectedNodeId": p.node, "saveToExports": false
        }))
        .unwrap();
        let error = DirectPull::prepare(&p.recipient, &input, listener_bind_addr())
            .err()
            .unwrap();
        assert!(error.contains("network address"), "{error}");

        RemoteReleaseJournal::open(&p.f.library)
            .unwrap()
            .revoke_release(&p.f.release_id, &p.node, 2, "revoked")
            .unwrap();
        assert_eq!(p.receive(&code, false).await.unwrap_err(), "Access denied");
        let refused = p.handoff().await.err().unwrap();
        assert!(refused.contains("not currently published"), "{refused}");
        assert!(!p.received_dir().exists());
        p.stop().await;
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn enrolling_a_revoked_device_again_does_not_restore_old_releases() {
        let p = Peers::published(true).await;
        let data = p.f.data.path();
        let code = p.handoff().await.unwrap().handoff_code;
        assert!(p.receive(&code, false).await.is_ok());

        let mut registry = RecipientRegistry::load(data).unwrap();
        let old = registry
            .devices
            .iter()
            .find(|d| d.device_key_fp == p.f.key.device_key_fp())
            .unwrap()
            .clone();
        registry.revoke_device(&old.device_id).unwrap();
        registry.save(data).unwrap();
        let refused = p.handoff().await.err().unwrap();
        assert!(refused.contains("has been revoked"), "{refused}");
        assert_eq!(p.receive(&code, false).await.unwrap_err(), "Access denied");

        let new = registry
            .enroll_device(
                old.recipient_id.clone(),
                old.display_label.clone(),
                old.x25519_public_key_b64.clone(),
                true,
            )
            .unwrap();
        registry.save(data).unwrap();
        assert_ne!(new.device_id, old.device_id);
        assert!(p.handoff().await.is_err());
        assert_eq!(p.receive(&code, false).await.unwrap_err(), "Access denied");
        p.stop().await;
    }

    #[cfg(feature = "remote-share-iroh")]
    #[test]
    fn a_pull_stays_on_the_local_network_unless_a_relay_is_in_use() {
        use retakeforge::remote_share::handoff::DirectHandoff;
        let dir = TempDir::new().unwrap();
        let state = AppState::new(dir.path().to_owned());
        let node = "0".repeat(32);
        let lan: std::net::SocketAddr = "192.168.50.20:5000".parse().unwrap();
        let public: std::net::SocketAddr = "1.1.1.1:5000".parse().unwrap();
        let prepare = |mode, relay: Option<&str>, addresses: &[std::net::SocketAddr]| {
            PersistedTransportConfig {
                mode,
                relay: RelayConfig {
                    iroh_relay_url: relay.map(str::to_owned),
                    ..Default::default()
                },
            }
            .save(dir.path())
            .unwrap();
            let code = DirectHandoff {
                node_id: node.clone(),
                release_id: "rel_1".into(),
                revocation_epoch: 1,
                endpoint_id: iroh::SecretKey::from_bytes(&[7; 32]).public(),
                addresses: addresses.to_vec(),
            }
            .encode(false)
            .unwrap();
            let input = serde_json::from_value(json!({
                "handoffCode": code, "expectedNodeId": node, "saveToExports": false
            }))
            .unwrap();
            DirectPull::prepare(&state, &input, listener_bind_addr())
                .map(|pull| (pull.handoff.addresses, pull.relay.iroh_relay_url))
        };
        let relay = Some("https://relay.example.com");
        // A relay saved earlier is ignored once sharing is set to Local only.
        for (mode, relay) in [
            (RemoteShareTransportMode::LocalOnly, relay),
            (RemoteShareTransportMode::Iroh, None),
        ] {
            assert_eq!(
                prepare(mode, relay, &[lan, public]).unwrap(),
                (vec![lan], None)
            );
            for unreachable in [&[public][..], &[]] {
                let error = prepare(mode, relay, unreachable).unwrap_err();
                assert!(error.contains("not on your local network"), "{error}");
            }
        }
        let (addresses, used) =
            prepare(RemoteShareTransportMode::Iroh, relay, &[lan, public]).unwrap();
        assert_eq!(addresses, [lan, public]);
        assert!(used.is_some());
        state.diag.shutdown();
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn practice_blocks_a_direct_pull_and_the_save_after_it() {
        use std::sync::atomic::Ordering;
        let p = Peers::published(true).await;
        let code = p.handoff().await.unwrap().handoff_code;
        let practice = |on| p.recipient.assignment_started.store(on, Ordering::SeqCst);
        practice(true);
        let error = p.receive(&code, true).await.unwrap_err();
        assert!(error.contains("Practice is active"), "{error}");

        // Practice starts after the clip has arrived but before it is saved.
        practice(false);
        let input = serde_json::from_value(json!({
            "handoffCode": code, "expectedNodeId": p.node, "saveToExports": true
        }))
        .unwrap();
        let (opened, permit) = DirectPull::prepare(&p.recipient, &input, loopback())
            .unwrap()
            .run()
            .await
            .unwrap();
        practice(true);
        let error =
            finish_receive_core(&p.recipient, opened, p.node.clone(), true, permit).unwrap_err();
        assert!(error.contains("Practice is active"), "{error}");
        assert!(!p.received_dir().exists());

        practice(false);
        assert!(p.receive(&code, true).await.unwrap().saved_path.is_some());
        p.stop().await;
    }

    #[cfg(feature = "remote-share-iroh")]
    #[tokio::test]
    async fn restarted_sender_needs_a_fresh_handoff() {
        let mut p = Peers::published(true).await;
        let stale = p.handoff().await.unwrap().handoff_code;
        let old = p.sender.iroh_share_server.dial_hint().await.unwrap();
        crate::shutdown_iroh(&p.sender).await;
        p.sender.diag.shutdown();
        // Keep the old port taken, so that the restart must choose another one.
        let _old_port = std::net::UdpSocket::bind(old.addresses[0]).unwrap();
        p.sender = AppState::new(p.f.data.path().to_owned());
        let library = p.f.library.clone();
        sync_listener(&p.sender, library, &Peers::config(), loopback())
            .await
            .unwrap();
        let error = p.receive(&stale, true).await.unwrap_err();
        assert!(error.contains("Could not connect"), "{error}");
        let new = p.sender.iroh_share_server.dial_hint().await.unwrap();
        assert_eq!(new.endpoint_id, old.endpoint_id);
        assert_ne!(new.addresses, old.addresses);
        let fresh = p.handoff().await.unwrap().handoff_code;
        assert!(p.receive(&fresh, true).await.unwrap().saved_path.is_some());
        p.stop().await;
    }

    #[tokio::test]
    async fn retry_accepts_incomplete_mailbox_and_staged_direct_releases() {
        let f = Fixture::prepare();
        let mut record = f.stage(MEDIA).unwrap();
        record.state = RemoteReleaseState::StagedEncrypted;
        record.adapter_id = "iroh_direct".into();
        validate_release_retry(&record).unwrap();
        let direct = f.job(record.clone()).publish().await.unwrap_err();
        #[cfg(not(feature = "remote-share-iroh"))]
        assert_eq!(
            direct,
            "Direct peer transport is not compiled into this build."
        );
        #[cfg(feature = "remote-share-iroh")]
        assert!(direct.contains("No active transport"));
        for state in [
            RemoteReleaseState::Uploading,
            RemoteReleaseState::OutcomeUnknown,
            RemoteReleaseState::Published,
            RemoteReleaseState::ReceiptCommitted,
            RemoteReleaseState::Revoked,
            RemoteReleaseState::Expired,
            RemoteReleaseState::SuspendedByRestore,
        ] {
            record.state = state;
            assert!(validate_release_retry(&record).is_err());
        }
        record.adapter_id = "http_mailbox".into();
        for state in [
            RemoteReleaseState::StagedEncrypted,
            RemoteReleaseState::Uploading,
            RemoteReleaseState::OutcomeUnknown,
        ] {
            record.state = state;
            validate_release_retry(&record).unwrap();
        }
        #[cfg(not(feature = "remote-updates"))]
        assert_eq!(
            f.job(record.clone()).publish().await.unwrap_err(),
            "HTTPS mailbox transport is not compiled into this build."
        );
        for state in [
            RemoteReleaseState::Published,
            RemoteReleaseState::ReceiptCommitted,
            RemoteReleaseState::Revoked,
            RemoteReleaseState::Expired,
            RemoteReleaseState::SuspendedByRestore,
        ] {
            record.state = state;
            assert!(validate_release_retry(&record).is_err());
        }
    }

    #[cfg(feature = "remote-updates")]
    #[tokio::test]
    async fn replacement_mailbox_cannot_receive_a_retry_or_delete() {
        let mut config = PersistedTransportConfig {
            mode: RemoteShareTransportMode::HttpMailbox,
            relay: RelayConfig {
                mailbox_url: Some("https://mailbox.example.com/original/".into()),
                ..Default::default()
            },
        };
        let f = Fixture::prepare_with_config(&config);
        let staged = f.stage(MEDIA).unwrap();
        let configured = || {
            build_configured_mailbox_adapter_core(
                f.data.path(),
                &Mutex::default(),
                &BackgroundGovernor::new(),
                watch::channel(InterlockSnapshot::default()).1,
            )
            .unwrap()
        };
        assert!(configured().for_release(&staged).is_ok());
        config.relay.mailbox_url = Some("https://mailbox.example.com/replacement".into());
        config.save(f.data.path()).unwrap();
        assert!(configured().for_release(&staged).is_err());
        let revoked = RemoteReleaseJournal::open(&f.library)
            .unwrap()
            .revoke_release(&f.release_id, &staged.node_id, 1, "revoked")
            .unwrap();
        let mut job = f.job(revoked);
        job.adapter = configured().for_release(&job.record).ok();
        assert!(job.adapter.is_none());
        assert!(!job.cleanup().await.unwrap().deleted_guaranteed);
    }

    #[tokio::test]
    async fn mailbox_cleanup_without_adapter_still_removes_local_bundle() {
        let f = Fixture::prepare();
        let record = f.stage(MEDIA).unwrap();
        let journal = RemoteReleaseJournal::open(&f.library).unwrap();
        let mut revoked = journal
            .revoke_release(&f.release_id, &record.node_id, 1, "revoked")
            .unwrap();
        revoked.adapter_id = "http_mailbox".into();
        journal.save_record(&revoked).unwrap();
        let result = f.job(revoked).cleanup().await.unwrap();
        assert!(!result.deleted_guaranteed);
        assert!(result.summary.contains("mailbox was not contacted"));
        assert_eq!(
            std::fs::read_dir(f.library.join("remote_releases/staged"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[cfg(all(test, feature = "remote-updates"))]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn mailbox_transport_update_validates_token_and_never_persists_or_audits_secrets() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().join("data");
        let library_root = tmp.path().join("library");
        let token_slot = Mutex::new(None);
        let governor = BackgroundGovernor::new();
        let (interlock_tx, _initial_rx) = watch::channel(InterlockSnapshot::default());

        // Invalid bearer token (contains space) fails closed BEFORE saving config or storing token.
        let bad = update_transport_core(
            &data_dir,
            &library_root,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
            UpdateTransportInput {
                mode: RemoteShareTransportMode::HttpMailbox,
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com/team/".into()),
                mailbox_bearer_token: Some("bad token with space".into()),
                clear_mailbox_token: false,
            },
        )
        .unwrap_err();
        assert!(bad.contains("bearer token"));
        assert!(!PersistedTransportConfig::path(&data_dir).exists());
        assert!(token_slot.lock().unwrap().is_none());

        // Valid mailbox URL + bearer token persists config without token and redacts audit entry.
        let secret = "rf_live_mailbox_secret_987654";
        let status = update_transport_core(
            &data_dir,
            &library_root,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
            UpdateTransportInput {
                mode: RemoteShareTransportMode::HttpMailbox,
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com/team/".into()),
                mailbox_bearer_token: Some(secret.into()),
                clear_mailbox_token: false,
            },
        )
        .unwrap();
        assert_eq!(status.mode, RemoteShareTransportMode::HttpMailbox);
        assert_eq!(
            status.mailbox_url.as_deref(),
            Some("https://mailbox.example.com/team")
        );
        assert!(status.mailbox_token_configured);
        assert!(status.config_warning.is_none());

        let disk_json = fs::read_to_string(PersistedTransportConfig::path(&data_dir)).unwrap();
        assert!(!disk_json.contains(secret));
        assert!(!library_root.join("remote_share").exists());

        let journal = RemoteReleaseJournal::open(&library_root).unwrap();
        let audit = journal.read_audit_log().unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "update_transport");
        assert_eq!(audit[0].target_id, "http_mailbox");
        assert_eq!(
            audit[0].outcome,
            "http_mailbox:mode_changed,url_changed,token_set"
        );
        let audit_text = serde_json::to_string(&audit).unwrap();
        assert!(!audit_text.contains(secret));
        assert!(!audit_text.contains("mailbox.example.com"));

        // Configured mailbox adapter builds cleanly with live interlock subscription.
        let _adapter = build_configured_mailbox_adapter_core(
            &data_dir,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
        )
        .unwrap();

        // Clearing token wipes memory while keeping mode/URL intact and records token_cleared.
        let cleared = update_transport_core(
            &data_dir,
            &library_root,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
            UpdateTransportInput {
                mode: RemoteShareTransportMode::HttpMailbox,
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com/team".into()),
                mailbox_bearer_token: None,
                clear_mailbox_token: true,
            },
        )
        .unwrap();
        assert!(!cleared.mailbox_token_configured);
        assert!(token_slot.lock().unwrap().is_none());
        let audit_after_clear = journal.read_audit_log().unwrap();
        assert_eq!(
            audit_after_clear.last().unwrap().outcome,
            "http_mailbox:token_cleared"
        );

        // Switching back to LocalOnly causes build_configured_mailbox_adapter to fail closed.
        let local = update_transport_core(
            &data_dir,
            &library_root,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
            UpdateTransportInput {
                mode: RemoteShareTransportMode::LocalOnly,
                iroh_relay_url: None,
                mailbox_url: Some("https://mailbox.example.com/team".into()),
                mailbox_bearer_token: None,
                clear_mailbox_token: false,
            },
        )
        .unwrap();
        assert_eq!(local.mode, RemoteShareTransportMode::LocalOnly);
        assert!(build_configured_mailbox_adapter_core(
            &data_dir,
            &token_slot,
            &governor,
            interlock_tx.subscribe(),
        )
        .is_err());
    }

    #[test]
    fn corrupt_transport_config_falls_back_to_local_only_with_warning() {
        let tmp = TempDir::new().unwrap();
        let data_dir = tmp.path().join("data");
        let cfg_path = PersistedTransportConfig::path(&data_dir);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        fs::write(&cfg_path, "{ not valid json").unwrap();

        let status = load_transport_status_safe(&data_dir, false);
        assert_eq!(status.mode, RemoteShareTransportMode::LocalOnly);
        assert!(status
            .config_warning
            .as_deref()
            .is_some_and(|w| w.contains("Local only")));
    }
}
