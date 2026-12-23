//! The direct peer listener exists only while the operator has opted in.

use super::authority::ReleaseAuthority;
use super::config::{PersistedTransportConfig, RemoteShareTransportMode};
use super::governor::BackgroundGovernor;
use super::handoff::is_local_network;
use super::identity::{verify_private_file_permissions, write_private_atomic, NodeIdentity};
use super::iroh_transport::ShareEndpoint;
use super::RemoteShareError;
use crate::updater::interlock::InterlockSnapshot;
use chrono::Utc;
use iroh::SecretKey;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{watch, Mutex as AsyncMutex, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;
use zeroize::Zeroizing;

const LISTENER_PORT_FILENAME: &str = "iroh_listener.port";
const LOOPBACK_PORT_FILENAME: &str = "iroh_loopback.port";
const ENDPOINT_KEY_FILENAME: &str = "iroh_endpoint.key";
const ENDPOINT_KEY_MAGIC: [u8; 4] = *b"RFK1";
const ENDPOINT_KEY_DOMAIN: &[u8] = b"retakeforge.iroh.endpoint_key.v1\0";
const ENDPOINT_KEY_RECORD_LEN: usize = 4 + 32 + 32;

/// Connections handled at once. This only keeps a slow peer from blocking the
/// others: disk reads and media sends still need a `BackgroundGovernor` permit.
pub const MAX_CONCURRENT_PEER_PULLS: usize = 4;

fn endpoint_key_checksum(seed: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(ENDPOINT_KEY_DOMAIN);
    hasher.update(seed);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn encode_endpoint_key_record(seed: &[u8; 32]) -> Zeroizing<[u8; ENDPOINT_KEY_RECORD_LEN]> {
    let mut record = Zeroizing::new([0u8; ENDPOINT_KEY_RECORD_LEN]);
    record[..4].copy_from_slice(&ENDPOINT_KEY_MAGIC);
    record[4..36].copy_from_slice(seed);
    record[36..68].copy_from_slice(&endpoint_key_checksum(seed));
    record
}

/// Load the stable transport key, creating it on first use. Only call this once
/// the operator has opted in to direct sharing. A damaged key is never replaced
/// silently, because that would change the address recipients already hold.
fn load_or_create_endpoint_key(data_dir: &Path) -> Result<SecretKey, RemoteShareError> {
    let dir = data_dir.join("remote_share");
    let unreadable =
        |_| RemoteShareError::Io("The saved peer endpoint key could not be read.".into());
    let corrupt =
        || RemoteShareError::CorruptState("The saved peer endpoint key is invalid.".into());
    let mut seed = Zeroizing::new([0u8; 32]);
    match File::open(dir.join(ENDPOINT_KEY_FILENAME)) {
        Ok(mut file) => {
            verify_private_file_permissions(&file).map_err(|_| corrupt())?;
            let mut record = Zeroizing::new([0u8; ENDPOINT_KEY_RECORD_LEN]);
            file.read_exact(&mut *record).map_err(|e| match e.kind() {
                ErrorKind::UnexpectedEof => corrupt(),
                _ => unreadable(e),
            })?;
            let mut extra = Zeroizing::new([0u8; 1]);
            let oversized = file.read(&mut *extra).map_err(unreadable)? != 0;
            if oversized || record[..4] != ENDPOINT_KEY_MAGIC {
                return Err(corrupt());
            }
            seed.copy_from_slice(&record[4..36]);
            let expected = endpoint_key_checksum(&seed);
            let checksum_diff = record[36..68]
                .iter()
                .zip(expected.iter())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b));
            if checksum_diff != 0 || seed.iter().all(|&b| b == 0) {
                return Err(corrupt());
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            getrandom::fill(&mut *seed).map_err(|e| RemoteShareError::Crypto(e.to_string()))?;
            let record = encode_endpoint_key_record(&seed);
            write_private_atomic(&dir, ENDPOINT_KEY_FILENAME, &*record).map_err(|_| {
                RemoteShareError::Io("The peer endpoint key could not be saved.".into())
            })?;
        }
        Err(e) => return Err(unreadable(e)),
    }
    Ok(SecretKey::from_bytes(&seed))
}

/// Only a hint. Accept exactly the decimal spelling we write, without whitespace.
fn read_listener_port(dir: &Path, filename: &str) -> Option<u16> {
    let path = dir.join(filename);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut text = String::new();
    // Five digits and one extra byte to catch trailing data.
    options
        .open(path)
        .ok()?
        .take(6)
        .read_to_string(&mut text)
        .ok()?;
    let port = text.parse::<u16>().ok()?;
    (port >= 1024 && text == port.to_string()).then_some(port)
}

/// Ask the OS for a local candidate. The transport's advertised addresses can
/// be empty on a wildcard bind or contain a port mapped by the network.
fn automatic_address(bind: SocketAddr) -> Result<SocketAddr, RemoteShareError> {
    UdpSocket::bind(bind)
        .and_then(|socket| socket.local_addr())
        .map_err(|_| RemoteShareError::Io("Could not choose a peer listener port.".into()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IrohListenerStatus {
    pub active: bool,
    pub endpoint_id: Option<String>,
}

/// How a recipient can reach the running listener right now. The network address
/// can change, and the previous port might be unavailable after a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialHint {
    pub endpoint_id: iroh::EndpointId,
    pub addresses: Vec<SocketAddr>,
    /// The listener accepts connections only from this computer.
    pub loopback_only: bool,
    pub relay_configured: bool,
}

struct Running {
    requested_bind: SocketAddr,
    relay_url: Option<String>,
    data_dir: PathBuf,
    library_root: PathBuf,
    shutdown: watch::Sender<()>,
    task: JoinHandle<()>,
    // Weak, so the accept task stays the only owner that keeps the socket open.
    endpoint: Weak<ShareEndpoint>,
    #[cfg(test)]
    addr: iroh::EndpointAddr,
}

// Clear the snapshot even on task panic or cancellation. A restarted endpoint
// keeps the same ID, so `stop` must wait for the old task to end. Otherwise a
// late exit would clear the replacement's status.
struct LiveEndpoint {
    id: String,
    status: Arc<Mutex<IrohListenerStatus>>,
}

impl Drop for LiveEndpoint {
    fn drop(&mut self) {
        let mut status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if status.endpoint_id.as_ref() == Some(&self.id) {
            *status = IrohListenerStatus::default();
        }
    }
}

#[derive(Default)]
pub struct IrohShareServer {
    running: AsyncMutex<Option<Running>>,
    status: Arc<Mutex<IrohListenerStatus>>,
}

impl IrohShareServer {
    pub fn status(&self) -> IrohListenerStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns `None` unless the listener is accepting connections. Without a relay it
    /// offers local network addresses only, as sharing settings promise.
    pub async fn dial_hint(&self) -> Option<DialHint> {
        let mut running = self.running.lock().await;
        let original = running.as_ref()?.endpoint.clone();
        // Local addresses can appear a moment after bind. Never retain a strong
        // endpoint reference across a wait: it would keep the old UDP port busy
        // while a settings change stops the task and rebinds under this lock.
        for attempt in 0..=20 {
            let current = running.as_ref()?;
            if current.task.is_finished()
                || !self.status().active
                || !current.endpoint.ptr_eq(&original)
            {
                return None;
            }
            let endpoint = original.upgrade()?;
            let relay_configured = current.relay_url.is_some();
            let (mut addresses, loopback_only) = endpoint.dial_addresses();
            addresses.retain(|addr| relay_configured || is_local_network(addr));
            if !addresses.is_empty() || attempt == 20 {
                return Some(DialHint {
                    endpoint_id: endpoint.addr().id,
                    addresses,
                    loopback_only,
                    relay_configured,
                });
            }
            drop(endpoint);
            drop(running);
            tokio::time::sleep(Duration::from_millis(100)).await;
            running = self.running.lock().await;
        }
        None
    }

    #[cfg(test)]
    pub async fn addr(&self) -> Option<iroh::EndpointAddr> {
        self.running.lock().await.as_ref().map(|r| r.addr.clone())
    }

    pub async fn sync_config(
        &self,
        data_dir: PathBuf,
        library_root: PathBuf,
        config: &PersistedTransportConfig,
        bind_addr: SocketAddr,
        governor: BackgroundGovernor,
        practice: watch::Receiver<InterlockSnapshot>,
    ) -> Result<IrohListenerStatus, RemoteShareError> {
        let mut running = self.running.lock().await;
        if config.mode != RemoteShareTransportMode::Iroh {
            self.stop(&mut running).await;
            return Ok(IrohListenerStatus::default());
        }
        if let Some(current) = running.as_ref() {
            let status = self.status();
            if status.active
                && !current.task.is_finished()
                && current.requested_bind == bind_addr
                && current.relay_url == config.relay.iroh_relay_url
                && current.data_dir == data_dir
                && current.library_root == library_root
            {
                return Ok(status);
            }
        }
        self.stop(&mut running).await;
        let port_file = match bind_addr {
            a if a.port() != 0 => None,
            a if a.ip().is_loopback() => Some(LOOPBACK_PORT_FILENAME),
            _ => Some(LISTENER_PORT_FILENAME),
        };
        let identity_dir = data_dir.clone();
        let (node, secret_key, saved_port) = tokio::task::spawn_blocking(move || {
            let node = NodeIdentity::load_or_create(&identity_dir)?;
            let key = load_or_create_endpoint_key(&identity_dir)?;
            let port = port_file
                .and_then(|file| read_listener_port(&identity_dir.join("remote_share"), file));
            Ok::<_, RemoteShareError>((node, key, port))
        })
        .await
        .map_err(|_| RemoteShareError::Io("Could not load the peer identity.".into()))??;

        let bind = |addr| {
            ShareEndpoint::bind_with_secret_key(
                &config.relay,
                addr,
                secret_key.clone(),
                governor.clone(),
                practice.clone(),
            )
        };
        let mut target = bind_addr;
        if let Some(port) = saved_port {
            target.set_port(port);
        }
        // Even after close, cancelled iroh tasks can briefly own the socket.
        // Give them time to release it before abandoning a handoff address.
        let mut delays = [5, 15, 30, 50].into_iter();
        let mut fresh_attempts = 0;
        let endpoint = loop {
            if target.port() == 0 {
                target = automatic_address(bind_addr)?;
                fresh_attempts += 1;
            }
            match bind(target).await {
                Ok(endpoint) => break Arc::new(endpoint),
                Err(RemoteShareError::Io(_)) if port_file.is_some() && fresh_attempts < 3 => {
                    if fresh_attempts == 0 {
                        if let Some(ms) = delays.next() {
                            tokio::time::sleep(Duration::from_millis(ms)).await;
                            continue;
                        }
                    }
                    // Another process can also claim a candidate between probe and bind.
                    target = bind_addr;
                }
                Err(err) => return Err(err),
            }
        };
        if let Some(file) = port_file.filter(|_| saved_port != Some(target.port())) {
            let dir = data_dir.join("remote_share");
            // Persistence is best effort. An unsaved port still serves this session.
            let _ = tokio::task::spawn_blocking(move || {
                write_private_atomic(&dir, file, target.port().to_string().as_bytes())
            })
            .await;
        }
        let authority =
            ReleaseAuthority::new(node, data_dir.clone(), library_root.clone(), Utc::now());
        let addr = endpoint.addr();
        let live = LiveEndpoint {
            id: addr.id.to_string(),
            status: self.status.clone(),
        };
        let weak_endpoint = Arc::downgrade(&endpoint);
        let (shutdown, mut shutdown_rx) = watch::channel(());
        let (ready, started) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            // A successful bind alone does not mean the accept task started.
            *live.status.lock().unwrap_or_else(|e| e.into_inner()) = IrohListenerStatus {
                active: true,
                endpoint_id: Some(live.id.clone()),
            };
            let _ = ready.send(());
            // This task owns every pull and is the only one that closes the
            // endpoint. A denied, broken or panicked pull must not end the loop.
            let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_PEER_PULLS));
            let mut pulls = JoinSet::new();
            loop {
                // Take a slot first, so excess peers wait unaccepted in the queue.
                let next = async {
                    let slot = slots.clone().acquire_owned().await.ok()?;
                    Some((slot, endpoint.accept().await?))
                };
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    Some(_) = pulls.join_next() => {}
                    next = next => {
                        let Some((slot, incoming)) = next else { break };
                        let endpoint = endpoint.clone();
                        let authority = authority.clone();
                        pulls.spawn(async move {
                            let _slot = slot;
                            let _ = endpoint.serve_staged(incoming, &authority).await;
                        });
                    }
                }
            }
            drop(live);
            pulls.shutdown().await;
            endpoint.close().await;
        });
        *running = Some(Running {
            requested_bind: bind_addr,
            relay_url: config.relay.iroh_relay_url.clone(),
            data_dir,
            library_root,
            shutdown,
            task,
            endpoint: weak_endpoint,
            #[cfg(test)]
            addr,
        });
        started
            .await
            .map_err(|_| RemoteShareError::Io("The peer listener failed to start.".into()))?;
        Ok(self.status())
    }

    async fn stop(&self, running: &mut Option<Running>) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = IrohListenerStatus::default();
        if let Some(current) = running.as_mut() {
            let _ = current.shutdown.send(());
            if timeout(Duration::from_secs(2), &mut current.task)
                .await
                .is_err()
            {
                // Aborting also drops the JoinSet, which aborts every pull. Wait for
                // it, so the old task cannot clear a replacement's status.
                current.task.abort();
                let _ = (&mut current.task).await;
            }
            *running = None;
            // Let iroh's cancelled socket owners run their destructors.
            tokio::task::yield_now().await;
        }
    }

    pub async fn shutdown(&self) {
        let mut running = self.running.lock().await;
        self.stop(&mut running).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_share::{
        adapter::RelayConfig,
        authority::{Action, PullRequest},
        identity::{RecipientDeviceKeypair, RecipientRegistry},
        iroh_transport::ALPN,
        journal::{ConsentBasis, ReleaseApprover, RemoteReleaseRecord, RemoteReleaseState},
        publish::{
            confirm_and_stage_release, mark_iroh_release_published, PendingRemoteShareStore,
            PrepareRemoteReleaseRequest, RecipientGrantRequest, ShareClipSummary,
        },
        seal::open_sealed_release,
    };
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    /// The system can free a closed socket slightly after shutdown returns.
    async fn expect_port_released(socket: SocketAddr) {
        timeout(Duration::from_secs(2), async {
            while UdpSocket::bind(socket).is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("listener released its UDP port");
    }

    const MEDIA: &[u8] = b"reviewed clip bytes";

    fn stage_clip(
        data: &Path,
        library: &Path,
    ) -> (RecipientDeviceKeypair, RemoteReleaseRecord, PullRequest) {
        let device = RecipientDeviceKeypair::generate().unwrap();
        let mut registry = RecipientRegistry::default();
        let enrolled = registry
            .enroll_device(
                "person".into(),
                "phone".into(),
                device.public_key_b64(),
                false,
            )
            .unwrap();
        registry.save(data).unwrap();
        let mut pending = PendingRemoteShareStore::default();
        let preview = pending
            .prepare(
                data,
                PrepareRemoteReleaseRequest {
                    clip: ShareClipSummary {
                        take_id: "take-1".into(),
                        object_sha256: "a".repeat(64),
                        trim_revision: 1,
                        trim_start_ms: 0,
                        trim_end_ms: 1000,
                        exported_duration_ms: 1000,
                        exported_bytes: MEDIA.len() as u64,
                        exported_sha256: format!("{:x}", Sha256::digest(MEDIA)),
                        stem: "clip".into(),
                        pack_attachment: None,
                    },
                    approver: ReleaseApprover {
                        actor_id: "owner".into(),
                        device_id: "desk".into(),
                    },
                    consent_basis: ConsentBasis::SelfSubject,
                    subject_ids: vec!["person".into()],
                    pack_consent_confirmed: false,
                    recipients: vec![RecipientGrantRequest {
                        device_id: enrolled.device_id.clone(),
                        allow_download: Some(false),
                        not_after_utc: (Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
                    }],
                },
            )
            .unwrap();
        let (record, _) = confirm_and_stage_release(
            &mut pending,
            data,
            library,
            &preview.intent_id,
            &preview.consent_snapshot_sha256,
            MEDIA,
        )
        .unwrap();
        let request = PullRequest {
            release_id: record.release_id.clone(),
            device_id: enrolled.device_id,
            revocation_epoch: record.revocation_epoch,
            action: Action::View,
        };
        (device, record, request)
    }

    fn config(mode: RemoteShareTransportMode) -> PersistedTransportConfig {
        PersistedTransportConfig {
            mode,
            relay: RelayConfig::default(),
        }
    }

    async fn sync(
        server: &IrohShareServer,
        data: &Path,
        mode: RemoteShareTransportMode,
        practice: &watch::Sender<InterlockSnapshot>,
    ) -> Result<IrohListenerStatus, RemoteShareError> {
        server
            .sync_config(
                data.into(),
                data.join("library"),
                &config(mode),
                SocketAddr::from(([127, 0, 0, 1], 0)),
                BackgroundGovernor::new(),
                practice.subscribe(),
            )
            .await
    }

    #[tokio::test]
    async fn endpoint_key_is_opt_in_private_and_stable_across_restarts() {
        use RemoteShareTransportMode::{HttpMailbox, Iroh, LocalOnly};
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let server = IrohShareServer::default();
        for mode in [LocalOnly, HttpMailbox] {
            let status = sync(&server, data, mode, &practice).await.unwrap();
            assert_eq!(status, IrohListenerStatus::default());
            assert!(server.addr().await.is_none());
            assert!(!data.join("remote_share").exists());
        }

        let first = sync(&server, data, Iroh, &practice).await.unwrap();
        assert!(first.active && first.endpoint_id.is_some());
        let key = data.join("remote_share").join(ENDPOINT_KEY_FILENAME);
        assert_eq!(std::fs::read(&key).unwrap().len(), ENDPOINT_KEY_RECORD_LEN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let addr = server.addr().await.unwrap();
        let share = data.join("remote_share");
        assert_eq!(
            read_listener_port(&share, LOOPBACK_PORT_FILENAME),
            Some(addr.ip_addrs().next().unwrap().port())
        );
        assert!(!share.join(LISTENER_PORT_FILENAME).exists());
        sync(&server, data, LocalOnly, &practice).await.unwrap();
        assert_eq!(sync(&server, data, Iroh, &practice).await.unwrap(), first);
        assert_eq!(server.addr().await.unwrap(), addr);

        // Publish, restart a fresh server against the same data directory, pull via
        // the original address, revoke, and confirm the follow-up pull fails.
        let library = data.join("library");
        config(Iroh).save(data).unwrap();
        let (device, record, request) = stage_clip(data, &library);
        mark_iroh_release_published(data, &library, &record.release_id).unwrap();
        server.shutdown().await;

        let relaunched = IrohShareServer::default();
        let status = sync(&relaunched, data, Iroh, &practice).await.unwrap();
        assert_eq!(status, first);
        assert_eq!(relaunched.addr().await.unwrap(), addr);
        let client = ShareEndpoint::bind(
            &RelayConfig::default(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            BackgroundGovernor::new(),
            practice.subscribe(),
        )
        .await
        .unwrap();
        let sealed = timeout(
            Duration::from_secs(5),
            client.pull(&addr, &record.node_id, &device, request.clone()),
        )
        .await
        .unwrap()
        .unwrap();
        let opened = open_sealed_release(&sealed, &device, &record.node_id, Utc::now()).unwrap();
        assert_eq!(opened.media_bytes, MEDIA);

        let journal = crate::remote_share::journal::RemoteReleaseJournal::open(&library).unwrap();
        journal
            .revoke_release(&record.release_id, &record.node_id, 1, "revoked")
            .unwrap();
        assert!(timeout(
            Duration::from_secs(5),
            client.pull(&addr, &record.node_id, &device, request),
        )
        .await
        .unwrap()
        .is_err());

        client.close().await;
        relaunched.shutdown().await;
    }

    #[tokio::test]
    async fn changing_library_while_gathering_addresses_keeps_the_app_port() {
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let share = data.join("remote_share");
        let server = IrohShareServer::default();
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let bind = SocketAddr::from(([0, 0, 0, 0], 0));
        let restart = async |library: &str| {
            server
                .sync_config(
                    data.into(),
                    data.join(library),
                    &config(RemoteShareTransportMode::Iroh),
                    bind,
                    BackgroundGovernor::new(),
                    practice.subscribe(),
                )
                .await
                .unwrap()
        };
        restart("library").await;
        let port = read_listener_port(&share, LISTENER_PORT_FILENAME).unwrap();
        assert!(!share.join(LOOPBACK_PORT_FILENAME).exists());
        let old = server
            .running
            .lock()
            .await
            .as_ref()
            .unwrap()
            .endpoint
            .clone();
        // Poll the hint once. If addresses are not ready yet, leave the lookup
        // suspended through the restart so it cannot hide a leaked socket.
        let mut hint = std::pin::pin!(server.dial_hint());
        let pending = tokio::select! {
            biased;
            _ = &mut hint => false,
            _ = std::future::ready(()) => true,
        };
        restart("other-library").await;
        assert!(old.upgrade().is_none());
        assert_eq!(
            read_listener_port(&share, LISTENER_PORT_FILENAME),
            Some(port)
        );
        assert_eq!(
            UdpSocket::bind((bind.ip(), port)).unwrap_err().kind(),
            ErrorKind::AddrInUse
        );
        if pending {
            assert!(hint.await.is_none());
        }
        server.shutdown().await;
        expect_port_released(SocketAddr::new(bind.ip(), port)).await;
    }

    #[tokio::test]
    async fn explicit_port_is_required_and_never_saved() {
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let server = IrohShareServer::default();
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let busy = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let bind = busy.local_addr().unwrap();
        let start = async || {
            server
                .sync_config(
                    data.into(),
                    data.join("library"),
                    &config(RemoteShareTransportMode::Iroh),
                    bind,
                    BackgroundGovernor::new(),
                    practice.subscribe(),
                )
                .await
        };
        assert!(start().await.is_err());
        drop(busy);
        assert!(start().await.unwrap().active);
        assert_eq!(server.dial_hint().await.unwrap().addresses, [bind]);
        for file in [LOOPBACK_PORT_FILENAME, LISTENER_PORT_FILENAME] {
            assert!(!data.join("remote_share").join(file).exists());
        }
        server.shutdown().await;
    }

    #[tokio::test]
    async fn bad_port_files_and_failed_saves_do_not_block_sharing() {
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let share = data.join("remote_share");
        let file = LOOPBACK_PORT_FILENAME;
        let server = IrohShareServer::default();
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let start = async || {
            assert!(
                sync(&server, data, RemoteShareTransportMode::Iroh, &practice)
                    .await
                    .unwrap()
                    .active
            );
            server.dial_hint().await.unwrap().addresses[0].port()
        };
        for bad in [
            "",
            "0",
            "1023",
            "65536",
            "+1234",
            "01234",
            "1234\n",
            "garbage",
            &"1".repeat(1024 * 1024),
        ] {
            write_private_atomic(&share, file, bad.as_bytes()).unwrap();
            assert_eq!(read_listener_port(&share, file), None);
            let port = start().await;
            assert!(port >= 1024);
            assert_eq!(read_listener_port(&share, file), Some(port));
            server.shutdown().await;
        }
        std::fs::remove_file(share.join(file)).unwrap();
        std::fs::create_dir(share.join(file)).unwrap();
        assert!(start().await >= 1024);
        assert!(share.join(file).is_dir());
        server.shutdown().await;
    }

    #[tokio::test]
    async fn damaged_endpoint_key_fails_closed_without_leaking_or_being_replaced() {
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let share = data.join("remote_share");
        std::fs::create_dir_all(&share).unwrap();
        let key = share.join(ENDPOINT_KEY_FILENAME);
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let server = IrohShareServer::default();
        let assert_rejected = async || {
            let error = sync(&server, data, RemoteShareTransportMode::Iroh, &practice)
                .await
                .unwrap_err();
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains("KKKK") && !text.contains("75, 75"));
                assert!(!text.contains(data.to_str().unwrap()));
                assert!(!text.contains(ENDPOINT_KEY_FILENAME));
            }
            assert_eq!(server.status(), IrohListenerStatus::default());
            assert!(server.addr().await.is_none());
        };
        let valid = encode_endpoint_key_record(&[0x42; 32]);
        let mut flipped_seed = valid.to_vec();
        flipped_seed[10] ^= 0x01;
        let mut flipped_checksum = valid.to_vec();
        flipped_checksum[60] ^= 0x01;
        let zero_record = encode_endpoint_key_record(&[0u8; 32]).to_vec();
        for bytes in [
            vec![],
            vec![b'K'; 31],
            vec![b'K'; 32],
            vec![b'K'; ENDPOINT_KEY_RECORD_LEN - 1],
            vec![b'K'; ENDPOINT_KEY_RECORD_LEN + 1],
            zero_record,
            flipped_seed,
            flipped_checksum,
        ] {
            write_private_atomic(&share, ENDPOINT_KEY_FILENAME, &bytes).unwrap();
            assert_rejected().await;
            assert_eq!(std::fs::read(&key).unwrap(), bytes);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            write_private_atomic(&share, ENDPOINT_KEY_FILENAME, &*valid).unwrap();
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_rejected().await;
            assert_eq!(std::fs::read(&key).unwrap(), &*valid);
        }
        std::fs::remove_file(&key).unwrap();
        std::fs::create_dir(&key).unwrap();
        assert_rejected().await;
    }

    #[tokio::test]
    async fn stalled_peers_do_not_block_an_enrolled_pull_and_stop_with_the_listener() {
        use iroh::endpoint::presets;
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let library = data.join("library");
        // Staging records the transport that is configured at that moment.
        config(RemoteShareTransportMode::Iroh).save(data).unwrap();
        let (device, record, request) = stage_clip(data, &library);
        mark_iroh_release_published(data, &library, &record.release_id).unwrap();
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let server = IrohShareServer::default();
        sync(&server, data, RemoteShareTransportMode::Iroh, &practice)
            .await
            .unwrap();
        let addr = server.addr().await.unwrap();

        // Each stalled peer receives its challenge, which proves that a handler
        // is running, and then never answers.
        let stalled = iroh::Endpoint::builder(presets::Minimal)
            .relay_mode(iroh::RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let stall = async || {
            let conn = stalled.connect(addr.clone(), ALPN).await.unwrap();
            let (mut tx, mut rx) = conn.open_bi().await.unwrap();
            tx.write_all(&[1]).await.unwrap();
            rx.read_exact(&mut [0; 4]).await.unwrap();
            (conn, tx, rx)
        };
        let mut peers = Vec::new();
        for _ in 2..MAX_CONCURRENT_PEER_PULLS {
            peers.push(stall().await);
        }

        let (_client_practice, client_signal) = watch::channel(InterlockSnapshot::default());
        let client = ShareEndpoint::bind(
            &RelayConfig::default(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            BackgroundGovernor::new(),
            client_signal.clone(),
        )
        .await
        .unwrap();
        let client_b = ShareEndpoint::bind(
            &RelayConfig::default(),
            SocketAddr::from(([127, 0, 0, 1], 0)),
            BackgroundGovernor::new(),
            client_signal,
        )
        .await
        .unwrap();
        let pull = || client.pull(&addr, &record.node_id, &device, request.clone());
        let pull_b = || client_b.pull(&addr, &record.node_id, &device, request.clone());
        let limit = Duration::from_secs(5);
        // Two authorized recipients pull in parallel while two silent peers hold the
        // other two connection slots; both must succeed under the single media permit.
        let (sealed_a, sealed_b) = timeout(limit, async { tokio::join!(pull(), pull_b()) })
            .await
            .unwrap();
        let opened_a =
            open_sealed_release(&sealed_a.unwrap(), &device, &record.node_id, Utc::now()).unwrap();
        let opened_b =
            open_sealed_release(&sealed_b.unwrap(), &device, &record.node_id, Utc::now()).unwrap();
        assert_eq!(opened_a.media_bytes, MEDIA);
        assert_eq!(opened_b.media_bytes, MEDIA);
        client_b.close().await;

        // Fill the remaining two slots so every slot is taken, then verify the next peer waits.
        peers.push(timeout(limit, stall()).await.unwrap());
        peers.push(timeout(limit, stall()).await.unwrap());
        let mut waiting = std::pin::pin!(pull());
        assert!(timeout(Duration::from_millis(300), &mut waiting)
            .await
            .is_err());
        peers.pop().unwrap().0.close(0u32.into(), b"done");
        timeout(limit, waiting).await.unwrap().unwrap();

        // Practice still blocks pulls that arrive on the concurrent path.
        practice.send_modify(|s| s.live_delay_playback_active = true);
        assert!(timeout(limit, pull()).await.unwrap().is_err());

        // Stopping must end the stalled handlers instead of waiting for them.
        timeout(limit, server.shutdown()).await.unwrap();
        for (conn, _, _) in &peers {
            timeout(limit, conn.closed()).await.unwrap();
        }
        let socket = *addr.ip_addrs().next().unwrap();
        expect_port_released(socket).await;
        client.close().await;
        stalled.close().await;
    }

    #[tokio::test]
    async fn opt_in_replaces_a_busy_port_and_serves_published_clips_until_local_only() {
        let dir = TempDir::new().unwrap();
        let data = dir.path();
        let library = data.join("library");
        let server = IrohShareServer::default();
        let bind = SocketAddr::from(([127, 0, 0, 1], 0));
        let (practice, _) = watch::channel(InterlockSnapshot::default());
        let sync = async |config: &PersistedTransportConfig| {
            server
                .sync_config(
                    data.into(),
                    library.clone(),
                    config,
                    bind,
                    BackgroundGovernor::new(),
                    practice.subscribe(),
                )
                .await
        };
        let local = PersistedTransportConfig::default();
        assert_eq!(sync(&local).await.unwrap(), IrohListenerStatus::default());
        assert!(!data.join("remote_share").exists());
        assert!(server.addr().await.is_none());

        let direct = PersistedTransportConfig {
            mode: RemoteShareTransportMode::Iroh,
            relay: RelayConfig::default(),
        };
        direct.save(data).unwrap();
        let share = data.join("remote_share");
        let busy = UdpSocket::bind(bind).unwrap();
        let taken = busy.local_addr().unwrap().port();
        write_private_atomic(&share, LOOPBACK_PORT_FILENAME, taken.to_string().as_bytes()).unwrap();
        let status = sync(&direct).await.unwrap();
        let addr = server.addr().await.unwrap();
        let replacement = addr.ip_addrs().next().unwrap().port();
        assert_ne!(replacement, taken);
        assert_eq!(
            read_listener_port(&share, LOOPBACK_PORT_FILENAME),
            Some(replacement)
        );
        assert!(status.active);
        assert_eq!(status.endpoint_id, Some(addr.id.to_string()));
        assert_eq!(sync(&direct).await.unwrap(), status);
        assert_eq!(server.status(), status);

        let (device, record, request) = stage_clip(data, &library);
        assert_eq!(record.state, RemoteReleaseState::StagedEncrypted);
        let client = ShareEndpoint::bind(
            &direct.relay,
            bind,
            BackgroundGovernor::new(),
            practice.subscribe(),
        )
        .await
        .unwrap();
        let pull = || {
            timeout(
                Duration::from_secs(5),
                client.pull(&addr, &record.node_id, &device, request.clone()),
            )
        };
        assert!(pull().await.unwrap().is_err());
        let published = mark_iroh_release_published(data, &library, &record.release_id).unwrap();
        assert_eq!(published.state, RemoteReleaseState::Published);
        let sealed = pull().await.unwrap().unwrap();
        let opened = open_sealed_release(&sealed, &device, &record.node_id, Utc::now()).unwrap();
        assert_eq!(opened.media_bytes, MEDIA);
        assert!(!opened.allow_download);
        client.close().await;

        local.save(data).unwrap();
        assert_eq!(sync(&local).await.unwrap(), IrohListenerStatus::default());
        assert_eq!(server.status(), IrohListenerStatus::default());
        assert!(server.addr().await.is_none());
        let socket = *addr.ip_addrs().next().unwrap();
        expect_port_released(socket).await;
        server.shutdown().await;
    }
}
