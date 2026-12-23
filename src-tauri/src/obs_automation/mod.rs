//! OBS Automation layer: capability probe, Advanced Scene Switcher plugin presence
//! detection, and fire-and-forget vendor actions.
//!
//! The stateless diagnostic probe checks OBS reachability, versions, scenes, and whether
//! obs-websocket recognizes the Advanced Scene Switcher vendor without executing any macro.
//! `obs_automation_execute` is the sole entry point in this module that mutates OBS state.
//!
//! Because `src-tauri/Cargo.toml` enables the `obws` `events` feature, `Client::connect`
//! omits `event_subscriptions` from `Identify`, which obs-websocket interprets as subscribing
//! to all non-high-volume event categories. The probe therefore uses `connect_with_config`
//! with `EventSubscription::NONE`.
//!
//! Uses connect-per-call via the shared `ObsSessionHub` (which also owns credentials and the
//! mutation gate serializing state-changing OBS calls). Note that `connect_with_config` runs
//! `GetVersion` internally inside `verify_versions()` without exposing the result, so the
//! probe runs `GetVersion` and `GetSceneList` on the connected client before dropping it.
//!
//! ## Plugin presence detection
//!
//! Observed against OBS 32.2.1 with obs-websocket 5.7.4:
//!
//! - The vendor name is `AdvancedSceneSwitcher`.
//! - A `CallVendorRequest` for an absent vendor returns
//!   `requestStatus { result: false, code: 600, comment: "No vendor was found by that name." }`.
//! - An invalid request type for a present vendor returns the same code 600 with
//!   `comment: "No request was found by that name."`.
//! - Real ASS requests (`RunMacro`, `SetVariables`, `Message`) return `code: 100, result: true`
//!   with empty `responseData` even when the named target does not exist.
//!
//! Presence is therefore detected without executing any macro by sending an invalid request
//! type and classifying the error comment (case-insensitive substring on `Error::Api.message`,
//! because `Error::Api`'s `Display` omits the comment). Any unrecognized comment classifies
//! as `Unknown`.
//!
//! ## Three honesty rules this module enforces
//!
//! 1. **`ass_status` is derived strictly from evidence.** `installed` requires the
//!    request-not-found comment, `not-installed` requires the vendor-not-found comment, and
//!    everything else is `unknown`. `verified` stays reserved for a future nonce-echo
//!    diagnostic macro. `GetVersion.availableRequests` lists OBS RPC requests, not vendors.
//! 2. **An unreachable OBS is not a command error.** The probe returns `Ok(probe)` with
//!    `reachable: false` and a normalized `error` string, reserving `Err` for internal faults.
//!    `obs_automation_execute` uses `Err` when RetakeForge refused to send (recording guard or
//!    blank target) and `Ok(accepted: false)` when OBS rejected or could not be reached.
//! 3. **`accepted` never means "it worked".** Because the vendor API gives no per-target
//!    feedback, `AutomationOutcome::detail` states explicitly that acceptance only confirms
//!    the request was received.
//!
//! When `verify_versions()` rejects an unsupported OBS/WebSocket/RPC version after a
//! successful handshake, `ConnectFailure::Unsupported` preserves `reachable: true` along
//! with the version OBS reported. User-facing connect errors are normalized by `ObsSessionHub`;
//! full `source()` chains go only to backend logs.

pub mod kwin_sensor;
pub mod monitor_follow;

use obws::requests::general::CallVendorRequest;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use crate::obs_session::{ConnectFailure, ObsSessionHub};

/// How long to wait for one request on an already-connected client. obws puts NO deadline on a
/// request: `send_message` awaits a bare oneshot (obws-0.12.0/src/client/mod.rs:391). A clean
/// close does resolve pending requests (the read loop calls `receivers.reset()`, :306-309), but
/// a half-open socket would otherwise hang the Automation page with no way out.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Exact case-sensitive Advanced Scene Switcher vendor name registered in obs-websocket.
const ASS_VENDOR: &str = "AdvancedSceneSwitcher";

/// A vendor request type that must never exist, sent on purpose to detect the vendor itself.
///
/// Deliberately RetakeForge-branded so it cannot collide with a real ASS request name now or
/// after a plugin update. Sending it is harmless: obs-websocket rejects it before ASS sees it.
const PRESENCE_PROBE_REQUEST: &str = "RetakeForgePresenceProbe";

/// obs-websocket's comment when the VENDOR is not registered. Lowercased for matching.
const COMMENT_NO_VENDOR: &str = "no vendor was found";

/// obs-websocket's comment when the vendor IS registered but the request type is not.
/// Disjoint from `COMMENT_NO_VENDOR`, so match order is irrelevant. Lowercased for matching.
const COMMENT_NO_REQUEST: &str = "no request was found";

/// `requestStatus.code` for "resource not found". Both presence comments arrive under it, so it
/// is a gate, not a discriminator. Any other code classifies as `Unknown`.
const STATUS_RESOURCE_NOT_FOUND: u16 = 600;

/// Longest OBS-authored comment echoed into user-facing copy. OBS writes these, RetakeForge
/// does not, so the length is bounded before it reaches a settings row.
const MAX_ECHOED_COMMENT: usize = 160;

/// Shared "the plugin is not there" sentence. One definition so the probe and an execute
/// refusal cannot drift apart.
const NOT_INSTALLED_MESSAGE: &str =
    "OBS WebSocket does not know a vendor named AdvancedSceneSwitcher. \
     Install the Advanced Scene Switcher plugin and restart OBS.";

/// Shown when an automation action is attempted while capture assignment is armed.
const RECORDING_GUARD_MESSAGE: &str =
    "Automation actions are paused while recording. Stop recording to run them.";

/// Advanced Scene Switcher detection state.
///
/// A closed enum rather than a `String` because the frontend declares the same closed union
/// (`src/ipc/obsAutomation.ts`): a typo in one producer would silently make the TypeScript type
/// a lie with no compile error on either side.
///
/// The ladder is `unknown` -> `installed` / `not-installed` (the harmless bogus-request probe)
/// -> `verified` (the nonce-echo diagnostic macro, not built; see the module docs).
///
/// Wire format: `src/ipc/obsAutomation.ts` declares the matching union and must be updated
/// alongside any variant changes here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AssStatus {
    /// No evidence either way: the check did not run, did not complete, or answered something
    /// this build does not recognize. The default on every boot; never persisted.
    #[default]
    Unknown,
    /// obs-websocket knows the vendor: it rejected our request TYPE, not the vendor name.
    /// Says nothing about which macros exist.
    Installed,
    /// obs-websocket does not know the vendor name at all.
    NotInstalled,
    /// Reserved for a future diagnostic macro that echoes a nonce back; kept for wire stability.
    #[allow(dead_code)]
    Verified,
}

/// Flatten an error plus its `source()` chain into one detail string, **for logs only**.
///
/// Deliberately joins with `" | "` rather than the em-dash `obs_control::err_chain` uses, so
/// the string stays safe even if it ever leaks into a surface. It is still never assigned to
/// `ObsAutomationProbe::error`; the user-facing text comes from the `normalize_*` functions.
fn err_detail(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        s.push_str(" | ");
        s.push_str(&inner.to_string());
        src = inner.source();
    }
    s
}

/// Build the probe for a failed connect. A version mismatch is reported as `reachable: true`
/// (the handshake DID succeed) carrying the version OBS reported, so the diagnostic page shows
/// the one fact the user needs instead of throwing it away.
fn probe_from_connect_failure(hub: &ObsSessionHub, kind: ConnectFailure) -> ObsAutomationProbe {
    let error = hub.normalize_connect_error(&kind);
    match kind {
        ConnectFailure::Unsupported {
            obs_version,
            websocket_version,
            ..
        } => ObsAutomationProbe {
            reachable: true,
            obs_version,
            websocket_version,
            error: Some(error),
            ..Default::default()
        },
        _ => ObsAutomationProbe::unreachable(error),
    }
}

/// User-facing text for a request that failed on an already-connected client. `op` is a short
/// human phrase, e.g. `"version"` or `"scene list"`, so the sentence reads naturally.
fn normalize_request_error(hub: &ObsSessionHub, op: &str, detail: &str) -> String {
    if detail.to_lowercase().contains("auth") {
        return hub.normalize_connect_error(&ConnectFailure::Auth);
    }
    format!(
        "OBS answered, but the {op} request did not succeed. \
         The RetakeForge log has the OBS error detail."
    )
}

/// User-facing text for a request that never came back inside `REQUEST_TIMEOUT`.
fn request_timeout_error(op: &str) -> String {
    format!(
        "OBS accepted the connection but did not answer the {op} request in time. \
         Try again, or restart the OBS WebSocket server."
    )
}

/// Run one OBS request under `REQUEST_TIMEOUT`, logging the detail and returning
/// already-normalized, user-safe text on failure. See `REQUEST_TIMEOUT` for why the deadline
/// has to live here.
async fn bounded_request<T, F>(hub: &ObsSessionHub, op: &str, fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, obws::Error>>,
{
    bounded_request_within(hub, REQUEST_TIMEOUT, op, fut).await
}

/// The body of `bounded_request`, with the deadline as a parameter so a test can drive the
/// timeout branch in milliseconds instead of sitting on the real five seconds. Tokio's
/// `start_paused` would need the `test-util` feature, which `full` does not include.
async fn bounded_request_within<T, F>(
    hub: &ObsSessionHub,
    limit: Duration,
    op: &str,
    fut: F,
) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, obws::Error>>,
{
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            let detail = err_detail(&e);
            tracing::warn!(
                target: "retakeforge::obs",
                "automation_probe: {} request failed: {}", op, detail
            );
            Err(normalize_request_error(hub, op, &detail))
        }
        Err(_) => {
            tracing::warn!(
                target: "retakeforge::obs",
                "automation_probe: {} request timed out after {:?}", op, limit
            );
            Err(request_timeout_error(op))
        }
    }
}

// --- vendor calls: outcome shape, classification, bounded execution ------------------------

/// One vendor call reduced to exactly what classification needs, so every branch is testable
/// without a socket. Built from `obws::Error` by `vendor_outcome_from_error`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum VendorCallOutcome {
    /// `requestStatus.result` was true (code 100). For the presence probe this should be
    /// impossible, which is itself informative; see `classify_vendor_presence`.
    Accepted,
    /// obs-websocket returned a non-success `requestStatus`. `comment` is its optional
    /// free-text explanation, which is the only presence discriminator that exists.
    Api { code: u16, comment: Option<String> },
    /// No `requestStatus` came back at all: connect drop, serialization fault, or our deadline.
    Transport,
}

/// Numeric wire code for an obws `StatusCode`.
///
/// `StatusCode` is `#[repr(u16)]`, unit-only, `#[non_exhaustive]`, and derives `Serialize_repr`
/// (obws-0.12.0/src/responses/mod.rs:172-179), so serializing it yields exactly the number
/// obs-websocket sent. Going through serde rather than an `as` cast keeps this working if obws
/// ever gives the enum data-carrying variants. `0` is `StatusCode::Unknown`, documented there as
/// "should never be used", so it is a safe stand-in for an unserializable value.
fn status_code_number(code: obws::responses::StatusCode) -> u16 {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_u64())
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(0)
}

/// Reduce an `obws::Error` to a `VendorCallOutcome`.
///
/// `Error::Api` is matched by VARIANT, never by text: its `Display` is `"API error: {code:?}"`
/// and it has no `#[source]` (obws-0.12.0/src/lib.rs:86-93), so the comment never appears in
/// `err_detail`. Everything else, including a version or connect fault surfacing mid-session,
/// is `Transport`: we learned nothing about the plugin.
fn vendor_outcome_from_error(e: &obws::Error) -> VendorCallOutcome {
    match e {
        obws::Error::Api { code, message } => VendorCallOutcome::Api {
            code: status_code_number(*code),
            comment: message.clone(),
        },
        _ => VendorCallOutcome::Transport,
    }
}

/// Unicode bidirectional formatting characters: the embedding/override pair, the isolates, and
/// the three standalone marks.
///
/// `char::is_control` does NOT cover these (they are `Cf`, format, not `Cc`), but a single
/// U+202E reverses the rendering of everything after it, so a comment carrying one would flip
/// the rest of the settings row it lands in. OBS-authored text is low risk; the point is that
/// `sanitize_comment`'s contract is "safe to render verbatim", and that has to be true.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Make an OBS-authored comment safe to show: single line, bounded length, no em-dash, no
/// control or bidi characters, and nothing that can close the quoted span it is rendered in.
///
/// RetakeForge does not write these strings, so they get the same treatment as any foreign text
/// before it reaches a settings row. Returns `None` for a comment that is empty after trimming.
fn sanitize_comment(comment: &str) -> Option<String> {
    let mut s: String = comment
        .chars()
        .map(|ch| match ch {
            // Banned in user copy (UI convention).
            '\u{2014}' | '\u{2013}' => '-',
            // The comment is echoed INSIDE a quoted span, so an embedded quote would close it
            // early and the rest would read as RetakeForge's own words.
            '"' => '\'',
            // Newline, tab, and every other C0/C1 control, plus the bidi formatters.
            c if c.is_control() || is_bidi_control(c) => ' ',
            other => other,
        })
        .collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return None;
    }
    if s.chars().count() > MAX_ECHOED_COMMENT {
        s = s.chars().take(MAX_ECHOED_COMMENT).collect::<String>();
        s.push_str("...");
    }
    Some(s)
}

/// Classify the presence probe. Pure, so the whole table is unit-tested.
///
/// Returns the status plus a short reason for the Automation page. Only two exact evidence
/// shapes license a claim; everything else is `Unknown` with a reason that says so plainly.
fn classify_vendor_presence(outcome: &VendorCallOutcome) -> (AssStatus, String) {
    match outcome {
        // A request type that cannot exist was accepted. Nothing sane produces this, so it is
        // evidence of nothing; claiming "installed" from it would be a guess.
        VendorCallOutcome::Accepted => (
            AssStatus::Unknown,
            "OBS accepted a plugin request that should not exist, so RetakeForge cannot tell \
             whether Advanced Scene Switcher is installed."
                .to_string(),
        ),
        VendorCallOutcome::Api { code, comment } if *code == STATUS_RESOURCE_NOT_FOUND => {
            let lowered = comment.as_deref().unwrap_or("").to_lowercase();
            if lowered.contains(COMMENT_NO_VENDOR) {
                (AssStatus::NotInstalled, NOT_INSTALLED_MESSAGE.to_string())
            } else if lowered.contains(COMMENT_NO_REQUEST) {
                (
                    AssStatus::Installed,
                    "OBS WebSocket knows the Advanced Scene Switcher plugin. This does not say \
                     which macros exist inside it."
                        .to_string(),
                )
            } else {
                (
                    AssStatus::Unknown,
                    unrecognized_comment_detail_for(UNRECOGNIZED_PROBE_LEAD, comment),
                )
            }
        }
        VendorCallOutcome::Api { code, .. } => (
            AssStatus::Unknown,
            format!(
                "OBS answered the plugin check with status {code}, which RetakeForge cannot \
                 interpret. The plugin state is unknown."
            ),
        ),
        VendorCallOutcome::Transport => (
            AssStatus::Unknown,
            "The plugin check did not complete, so the plugin state is unknown. \
             The RetakeForge log has the detail."
                .to_string(),
        ),
    }
}

/// Consequence sentence for an unrecognized code-600 comment on the PROBE path.
const UNRECOGNIZED_PROBE_LEAD: &str =
    "RetakeForge does not recognize what OBS answered for the plugin check, so the plugin state \
     is unknown.";

/// Consequence sentence for the same evidence on the EXECUTE path.
///
/// Deliberately different from the probe's. Same rejection, different thing at stake: someone
/// who pressed Run macro needs to be told their action did not run, not told about a "plugin
/// check" they never asked for and a "plugin state" they were not looking at.
const UNRECOGNIZED_EXECUTE_LEAD: &str =
    "RetakeForge does not recognize what OBS answered, so the action did not run.";

/// Detail text for a code 600 whose comment this build does not recognize.
///
/// `lead` is the caller's own consequence sentence, because the same evidence means different
/// things on the two paths (see the two `UNRECOGNIZED_*_LEAD` constants). The comment is echoed
/// (sanitized) after it, because it is the only clue the user has.
fn unrecognized_comment_detail_for(lead: &str, comment: &Option<String>) -> String {
    match comment.as_deref().and_then(sanitize_comment) {
        Some(c) => format!("{lead} OBS said: \"{c}\""),
        None => format!("{lead} OBS sent no explanation."),
    }
}

/// Detail text used when the probe never got to run the plugin check.
fn presence_check_skipped_detail() -> String {
    "The plugin check did not run because an earlier OBS request failed. \
     The plugin state is unknown."
        .to_string()
}

/// Run one vendor call under a deadline and reduce it to a `VendorCallOutcome`.
///
/// Never returns an error: transport failures and timeouts map to `Transport`/`Deadline`, and
/// the response payload is discarded because ASS requests return empty `responseData`.
///
/// `expected_rejection` indicates whether a code-600 API rejection is the normal path (true
/// for the presence probe, logged at debug so opening Settings does not emit spurious WARNs;
/// false for execute calls, logged at warn). Deadlines always warn.
async fn bounded_vendor_call<T, F>(
    limit: Duration,
    op: &str,
    expected_rejection: bool,
    fut: F,
) -> VendorCallOutcome
where
    F: std::future::Future<Output = Result<T, obws::Error>>,
{
    match tokio::time::timeout(limit, fut).await {
        Ok(Ok(_)) => VendorCallOutcome::Accepted,
        Ok(Err(e)) => {
            // Log the reduced outcome alongside the obws error because `Error::Api`'s Display
            // omits the comment text needed to diagnose unrecognized vendor responses.
            let outcome = vendor_outcome_from_error(&e);
            if expected_rejection {
                tracing::debug!(
                    target: "retakeforge::obs",
                    "automation: {} vendor call rejected (expected, this is how detection works): \
                     {:?} (obws: {})",
                    op, outcome, err_detail(&e)
                );
            } else {
                tracing::warn!(
                    target: "retakeforge::obs",
                    "automation: {} vendor call rejected: {:?} (obws: {})",
                    op, outcome, err_detail(&e)
                );
            }
            outcome
        }
        Err(_) => {
            tracing::warn!(
                target: "retakeforge::obs",
                "automation: {} vendor call timed out after {:?}", op, limit
            );
            VendorCallOutcome::Transport
        }
    }
}

/// What the Automation settings page reads. Every version field is optional because a probe
/// that could not reach OBS knows none of them, and the UI must not invent values.
///
/// `reachable` means the WebSocket handshake succeeded. A probe can be `reachable: true` and
/// still carry an `error` if a request failed after connecting, or if obws refused the version
/// OBS reported; in those cases the fields that step would have filled stay empty.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ObsAutomationProbe {
    /// The WebSocket handshake succeeded.
    pub reachable: bool,
    /// OBS Studio version, e.g. `"30.1.2"`. From `GetVersion.obsVersion`.
    pub obs_version: Option<String>,
    /// obs-websocket plugin version. From `GetVersion.obsWebSocketVersion`.
    pub websocket_version: Option<String>,
    /// Negotiated obs-websocket RPC version. From `GetVersion.rpcVersion`.
    pub rpc_version: Option<u32>,
    /// Platform string OBS reports, usually `windows` / `macos` / a Linux flavor. OBS does not
    /// guarantee any of those, so treat it as a label, never as a branch key.
    pub platform: Option<String>,
    /// Scene names in the order OBS listed them. Empty when unreachable or when the scene-list
    /// request failed; an empty list is not evidence that OBS has no scenes.
    pub scene_names: Vec<String>,
    /// Current program scene name, if OBS reported one. `GetSceneList` omits it on internal
    /// state desync, so `None` here is "OBS did not say", not "no scene is live".
    pub current_scene: Option<String>,
    /// Advanced Scene Switcher detection state. See the module docs for what licenses each value.
    pub ass_status: AssStatus,
    /// One short sentence explaining WHY `ass_status` says what it says, for the Automation page.
    /// `None` when the probe never got far enough to check at all (no socket, or a version obws
    /// refused); the `error` field carries the reason in those cases, so this would only repeat
    /// it. Always already sanitized: no raw error chain, no em-dash, bounded length.
    pub ass_status_detail: Option<String>,
    /// Normalized, user-safe failure text. `None` when everything succeeded.
    pub error: Option<String>,
}

impl ObsAutomationProbe {
    /// A probe that never got a socket. Claims nothing except the failure.
    fn unreachable(error: String) -> Self {
        Self {
            reachable: false,
            error: Some(error),
            ..Default::default()
        }
    }
}

/// Copy `GetVersion` into the probe. Split out so it is testable without a live OBS.
fn apply_version(probe: &mut ObsAutomationProbe, v: &obws::responses::general::Version) {
    probe.obs_version = Some(v.obs_version.to_string());
    probe.websocket_version = Some(v.obs_web_socket_version.to_string());
    probe.rpc_version = Some(v.rpc_version);
    probe.platform = Some(v.platform.clone());
}

/// Copy `GetSceneList` into the probe.
///
/// Scene order is preserved exactly as OBS returned it without re-sorting by `sceneIndex`,
/// so the probe faithfully mirrors the obs-websocket response without claiming OBS UI ordering.
fn apply_scene_list(probe: &mut ObsAutomationProbe, list: &obws::responses::scenes::Scenes) {
    probe.scene_names = list.scenes.iter().map(|s| s.name.clone()).collect();
    probe.current_scene = list.current_program_scene.as_ref().map(|s| s.name.clone());
}

/// Read-only OBS capability probe. Never changes OBS state.
///
/// The plugin check is read-only as well: it sends an invalid vendor request type that
/// obs-websocket rejects before Advanced Scene Switcher ever executes anything.
/// sees it. No macro runs, no variable is set, no message is sent.
///
/// Returns `Ok` even when OBS is unreachable; see the module docs for why. `Err` is reserved
/// for internal faults, of which this command currently has none.
#[tauri::command]
pub async fn obs_automation_probe(
    state: tauri::State<'_, crate::AppState>,
    password: Option<String>,
) -> Result<ObsAutomationProbe, String> {
    let t0 = std::time::Instant::now();
    if let Err(error) = state
        .obs_automation
        .remember_password(password.clone())
        .await
    {
        tracing::warn!(target: "retakeforge::obs", "automation probe could not update persistent OBS session: {error}");
    }

    let client = match state
        .obs_session
        .connect_once("automation_probe", password)
        .await
    {
        Ok(client) => client,
        Err(kind) => return Ok(probe_from_connect_failure(&state.obs_session, kind)),
    };

    // Handshake succeeded, so OBS is reachable regardless of what the two requests do next.
    let mut probe = ObsAutomationProbe {
        reachable: true,
        ..Default::default()
    };
    let mut failures: Vec<String> = Vec::new();

    match bounded_request(&state.obs_session, "version", client.general().version()).await {
        Ok(v) => apply_version(&mut probe, &v),
        Err(msg) => failures.push(msg),
    }

    match bounded_request(&state.obs_session, "scene list", client.scenes().list()).await {
        Ok(list) => apply_scene_list(&mut probe, &list),
        Err(msg) => failures.push(msg),
    }

    // The plugin check runs only on a session that has already answered twice. A session that
    // just failed a request cannot license a claim about a plugin: a code-600 comment we never
    // received is indistinguishable from one we could not read.
    let (ass_status, ass_detail) = if failures.is_empty() {
        // Bound the borrow: `request_data` is `&'a T`, so the value has to outlive the call.
        let empty = serde_json::Value::Object(serde_json::Map::new());
        let outcome = bounded_vendor_call(
            REQUEST_TIMEOUT,
            "plugin check",
            // A rejection here is the SUCCESS path: see `bounded_vendor_call`.
            true,
            client
                .general()
                .call_vendor_request::<serde_json::Value, Option<serde_json::Value>>(
                    CallVendorRequest {
                        vendor_name: ASS_VENDOR,
                        request_type: PRESENCE_PROBE_REQUEST,
                        request_data: &empty,
                    },
                ),
        )
        .await;
        classify_vendor_presence(&outcome)
    } else {
        (AssStatus::Unknown, presence_check_skipped_detail())
    };
    probe.ass_status = ass_status;
    probe.ass_status_detail = Some(ass_detail);

    // Both requests can fail the same way (an expired session, say), and repeating one
    // sentence twice reads like a bug. At most two entries, so a plain dedup is enough.
    failures.dedup();
    if !failures.is_empty() {
        probe.error = Some(failures.join(" "));
    }

    // Same target + shape as obs_control's `log_obs!`, so the existing `retakeforge::obs`
    // log-filter preset picks automation up without a new directive.
    tracing::info!(
        target: "retakeforge::obs",
        "automation_probe: total {}ms -> reachable, {} scene(s), ass={:?}, {} request error(s)",
        t0.elapsed().as_millis(),
        probe.scene_names.len(),
        probe.ass_status,
        failures.len()
    );

    Ok(probe)
}

// Controlled Advanced Scene Switcher actions

/// Closed set of Advanced Scene Switcher actions RetakeForge can dispatch.
///
/// Kept as a concrete internally tagged enum (`{"kind":"run-macro","name":"Zoom In"}`)
/// matched in `vendor_request_for` using the request shapes accepted by obs-websocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ObsAutomationAction {
    /// `AdvancedSceneSwitcherRunMacro` with `{ "name": name }`.
    RunMacro { name: String },
    /// `AdvancedSceneSwitcherSetVariables` with `{ "variables": [{ "name", "value" }] }`.
    /// Singular on this side: one variable per call keeps the outcome one-to-one with the action.
    SetVariable { name: String, value: String },
    /// `AdvancedSceneSwitcherMessage` with `{ "message": message }`.
    SendMessage { message: String },
}

/// Result of asking OBS to perform one automation action.
///
/// `accepted` means only that obs-websocket returned success for the request. Because the ASS
/// vendor API gives no per-target confirmation (a missing macro still returns code 100),
/// `detail` states explicitly that execution is not confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationOutcome {
    /// obs-websocket returned success. Not evidence that anything happened in OBS.
    pub accepted: bool,
    /// User-safe sentence describing exactly what is and is not known. Never empty.
    pub detail: String,
}

/// The vendor request type and MEASURED data payload for one action.
fn vendor_request_for(action: &ObsAutomationAction) -> (&'static str, serde_json::Value) {
    match action {
        ObsAutomationAction::RunMacro { name } => (
            "AdvancedSceneSwitcherRunMacro",
            serde_json::json!({ "name": name }),
        ),
        ObsAutomationAction::SetVariable { name, value } => (
            "AdvancedSceneSwitcherSetVariables",
            serde_json::json!({ "variables": [{ "name": name, "value": value }] }),
        ),
        ObsAutomationAction::SendMessage { message } => (
            "AdvancedSceneSwitcherMessage",
            serde_json::json!({ "message": message }),
        ),
    }
}

/// Short label used in logs. Never carries the user's macro name or message text.
fn action_log_label(action: &ObsAutomationAction) -> &'static str {
    match action {
        ObsAutomationAction::RunMacro { .. } => "run-macro",
        ObsAutomationAction::SetVariable { .. } => "set-variable",
        ObsAutomationAction::SendMessage { .. } => "send-message",
    }
}

/// The "and here is what acceptance does not tell you" half of a success sentence.
fn action_uncertainty_note(action: &ObsAutomationAction) -> &'static str {
    match action {
        ObsAutomationAction::RunMacro { .. } => {
            "The plugin does not report whether the macro exists, so watch OBS for the effect."
        }
        ObsAutomationAction::SetVariable { .. } => {
            "The plugin does not report whether the variable exists, so watch OBS for the effect."
        }
        ObsAutomationAction::SendMessage { .. } => {
            "The plugin does not report whether any macro is listening, so watch OBS for the effect."
        }
    }
}

/// Reject an action whose target is blank before it reaches OBS.
///
/// Worth doing precisely BECAUSE the vendor API is fire-and-forget: an empty macro name would
/// come back as code 100 and look like it worked. Pure, so it is tested without Tauri state.
fn validate_action(action: &ObsAutomationAction) -> Result<(), String> {
    let blank = |s: &str| s.trim().is_empty();
    match action {
        ObsAutomationAction::RunMacro { name } if blank(name) => {
            Err("Enter a macro name before running it.".to_string())
        }
        ObsAutomationAction::SetVariable { name, .. } if blank(name) => {
            Err("Enter a variable name before setting it.".to_string())
        }
        ObsAutomationAction::SendMessage { message } if blank(message) => {
            Err("Enter a message before sending it.".to_string())
        }
        _ => Ok(()),
    }
}

/// Recording guard factored as a pure function for unit testing.
///
/// `armed` is `AppState::assignment_started`. All three action variants are blocked while
/// recording because macros or triggered messages can switch scenes and alter live takes.
fn guard_not_recording(armed: bool) -> Result<(), String> {
    if armed {
        return Err(RECORDING_GUARD_MESSAGE.to_string());
    }
    Ok(())
}

/// Turn a vendor call outcome into the outcome the UI renders. Pure and fully table-tested.
fn outcome_from_vendor_call(
    action: &ObsAutomationAction,
    outcome: &VendorCallOutcome,
) -> AutomationOutcome {
    match outcome {
        VendorCallOutcome::Accepted => AutomationOutcome {
            accepted: true,
            detail: format!(
                "OBS accepted the request. {}",
                action_uncertainty_note(action)
            ),
        },
        VendorCallOutcome::Api { code, comment } if *code == STATUS_RESOURCE_NOT_FOUND => {
            let lowered = comment.as_deref().unwrap_or("").to_lowercase();
            let detail = if lowered.contains(COMMENT_NO_VENDOR) {
                NOT_INSTALLED_MESSAGE.to_string()
            } else if lowered.contains(COMMENT_NO_REQUEST) {
                "OBS knows the Advanced Scene Switcher plugin but not this request. \
                 The installed plugin may be older than RetakeForge expects."
                    .to_string()
            } else {
                unrecognized_comment_detail_for(UNRECOGNIZED_EXECUTE_LEAD, comment)
            };
            AutomationOutcome {
                accepted: false,
                detail,
            }
        }
        VendorCallOutcome::Api { code, .. } => AutomationOutcome {
            accepted: false,
            detail: format!(
                "OBS refused the request with status {code}. The RetakeForge log has the detail."
            ),
        },
        VendorCallOutcome::Transport => AutomationOutcome {
            accepted: false,
            detail: "The request did not complete. OBS may have stopped answering. \
                     The RetakeForge log has the detail."
                .to_string(),
        },
    }
}

/// Ask Advanced Scene Switcher to perform one action. The only OBS-state-changing entry point
/// in this module.
///
/// `Err` means RetakeForge refused to try: the recording guard, or a blank target. `Ok` with
/// `accepted: false` means the attempt was made and OBS did not take it, including the case
/// where OBS is unreachable, so the page has ONE shape to render for "it did not happen".
#[tauri::command]
pub async fn obs_automation_execute(
    state: tauri::State<'_, crate::AppState>,
    action: ObsAutomationAction,
    password: Option<String>,
) -> Result<AutomationOutcome, String> {
    // Read the flag and drop the borrow before any await: `assignment_started` is an atomic, so
    // this holds no lock across the connect. Re-read once more just before the request fires;
    // see the second `guard_not_recording` below.
    guard_not_recording(state.assignment_started.load(SeqCst))?;
    validate_action(&action)?;

    let label = action_log_label(&action);
    let t0 = std::time::Instant::now();

    // One gate serializes every direct RetakeForge OBS mutation. Monitor follow also holds this
    // from final safety preflight through effect verification, so assignment and vendor actions
    // cannot begin inside that window.
    let mutation_gate = state.obs_session.mutation_gate();
    let _serialize = mutation_gate.lock().await;
    state.obs_automation.external_mutation_started().await?;
    state
        .obs_automation
        .remember_password(password.clone())
        .await?;

    let client = match state
        .obs_session
        .connect_once("automation_execute", password)
        .await
    {
        Ok(client) => client,
        Err(kind) => {
            return Ok(AutomationOutcome {
                accepted: false,
                detail: state.obs_session.normalize_connect_error(&kind),
            })
        }
    };

    let (request_type, request_data) = vendor_request_for(&action);

    // Re-check immediately before firing because connecting or waiting on the mutex can take
    // several seconds during which Start Recording may have armed. Returning `Err` reflects
    // that RetakeForge refused to send the request.
    guard_not_recording(state.assignment_started.load(SeqCst))?;

    let outcome = bounded_vendor_call(
        REQUEST_TIMEOUT,
        label,
        // A rejection here means the user's action did not happen: warn-worthy.
        false,
        client
            .general()
            .call_vendor_request::<serde_json::Value, Option<serde_json::Value>>(
                CallVendorRequest {
                    vendor_name: ASS_VENDOR,
                    request_type,
                    request_data: &request_data,
                },
            ),
    )
    .await;

    let result = outcome_from_vendor_call(&action, &outcome);
    // The macro name / message text is user content, so it stays out of the log line.
    tracing::info!(
        target: "retakeforge::obs",
        "automation_execute: {} ({}) total {}ms -> accepted={}",
        label, request_type, t0.elapsed().as_millis(), result.accepted
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use obws::responses::general::Version as ObsVersion;
    use obws::responses::scenes::{CurrentProgramSceneId, Scene, Scenes};

    /// Minimal `std::error::Error` with a `source()` chain, for `err_detail` tests.
    #[derive(Debug)]
    struct ChainErr(&'static str, Option<Box<ChainErr>>);

    impl std::fmt::Display for ChainErr {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for ChainErr {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1
                .as_deref()
                .map(|e| e as &(dyn std::error::Error + 'static))
        }
    }

    fn sample_version() -> ObsVersion {
        ObsVersion {
            obs_version: obws::Version::parse("30.1.2").unwrap(),
            obs_web_socket_version: obws::Version::parse("5.4.2").unwrap(),
            rpc_version: 1,
            available_requests: vec!["GetVersion".to_string()],
            supported_image_formats: vec!["png".to_string()],
            platform: "windows".to_string(),
            platform_description: "Windows 11".to_string(),
        }
    }

    fn sample_scene_list() -> Scenes {
        Scenes {
            current_program_scene: Some(CurrentProgramSceneId {
                name: "Talking Head".to_string(),
                ..Default::default()
            }),
            current_preview_scene: None,
            scenes: vec![
                Scene {
                    name: "Talking Head".to_string(),
                    index: 1,
                },
                Scene {
                    name: "Screen Share".to_string(),
                    index: 0,
                },
            ],
        }
    }

    // --- DTO serialization -------------------------------------------------

    #[test]
    fn probe_serializes_camel_case_keys() {
        let mut probe = ObsAutomationProbe {
            reachable: true,
            ..Default::default()
        };
        apply_version(&mut probe, &sample_version());
        apply_scene_list(&mut probe, &sample_scene_list());

        let v = serde_json::to_value(&probe).unwrap();
        let obj = v.as_object().unwrap();

        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "assStatus",
                "assStatusDetail",
                "currentScene",
                "error",
                "obsVersion",
                "platform",
                "reachable",
                "rpcVersion",
                "sceneNames",
                "websocketVersion",
            ]
        );

        assert_eq!(obj["obsVersion"], "30.1.2");
        assert_eq!(obj["websocketVersion"], "5.4.2");
        assert_eq!(obj["rpcVersion"], 1);
        assert_eq!(obj["platform"], "windows");
        assert_eq!(obj["currentScene"], "Talking Head");
        assert_eq!(obj["reachable"], true);
        assert!(obj["error"].is_null());
    }

    /// A probe that reached nothing must not claim a plugin state, and must not invent a reason
    /// for one either: the `error` field already carries why nothing is known.
    #[test]
    fn ass_status_defaults_to_unknown_with_no_detail() {
        assert_eq!(ObsAutomationProbe::default().ass_status, AssStatus::Unknown);
        assert_eq!(ObsAutomationProbe::default().ass_status_detail, None);

        let p = ObsAutomationProbe::unreachable("boom".to_string());
        assert_eq!(p.ass_status, AssStatus::Unknown);
        assert_eq!(p.ass_status_detail, None);

        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["assStatus"], "unknown");
        assert!(v["assStatusDetail"].is_null());
    }

    /// The closed enum must serialize to exactly the strings the TS union declares.
    /// `not-installed` is kebab-case; a `lowercase` rename would silently emit `notinstalled`.
    #[test]
    fn ass_status_serializes_to_the_typescript_union() {
        assert_eq!(serde_json::to_value(AssStatus::Unknown).unwrap(), "unknown");
        assert_eq!(
            serde_json::to_value(AssStatus::Installed).unwrap(),
            "installed"
        );
        assert_eq!(
            serde_json::to_value(AssStatus::NotInstalled).unwrap(),
            "not-installed"
        );
        assert_eq!(
            serde_json::to_value(AssStatus::Verified).unwrap(),
            "verified"
        );
    }

    // --- plugin presence classification ------------------------------------

    fn api(code: u16, comment: &str) -> VendorCallOutcome {
        VendorCallOutcome::Api {
            code,
            comment: Some(comment.to_string()),
        }
    }

    /// Reference error strings returned by OBS 32.2.1 with obs-websocket 5.7.4.
    const MEASURED_NO_VENDOR: &str = "No vendor was found by that name.";
    const MEASURED_NO_REQUEST: &str = "No request was found by that name.";

    #[test]
    fn measured_comments_classify_installed_and_not_installed() {
        let (status, detail) = classify_vendor_presence(&api(600, MEASURED_NO_REQUEST));
        assert_eq!(status, AssStatus::Installed);
        assert!(detail.contains("Advanced Scene Switcher"), "{detail}");

        let (status, detail) = classify_vendor_presence(&api(600, MEASURED_NO_VENDOR));
        assert_eq!(status, AssStatus::NotInstalled);
        assert_eq!(detail, NOT_INSTALLED_MESSAGE);
    }

    /// Both comments come from obs-websocket, not from us, so casing is not a contract.
    #[test]
    fn comment_matching_is_case_insensitive() {
        for c in [
            "NO REQUEST WAS FOUND BY THAT NAME.",
            "no request was found by that name",
            "No Request Was Found By That Name.",
        ] {
            assert_eq!(
                classify_vendor_presence(&api(600, c)).0,
                AssStatus::Installed,
                "{c}"
            );
        }
        for c in [
            "NO VENDOR WAS FOUND BY THAT NAME.",
            "no vendor was found by that name",
        ] {
            assert_eq!(
                classify_vendor_presence(&api(600, c)).0,
                AssStatus::NotInstalled,
                "{c}"
            );
        }
    }

    /// The discriminator is a string obs-websocket owns. Anything unrecognized is UNKNOWN,
    /// never a guess in either direction, and the raw wording is echoed so the user has a clue.
    #[test]
    fn unrecognized_600_comment_is_unknown_and_echoes_the_wording() {
        let (status, detail) = classify_vendor_presence(&api(600, "Kein Anbieter gefunden."));
        assert_eq!(status, AssStatus::Unknown);
        assert!(detail.contains("Kein Anbieter gefunden."), "{detail}");
        assert!(detail.contains("unknown"), "{detail}");

        // No comment at all is still unknown, and must not echo an empty quote.
        let (status, detail) = classify_vendor_presence(&VendorCallOutcome::Api {
            code: 600,
            comment: None,
        });
        assert_eq!(status, AssStatus::Unknown);
        assert!(!detail.contains("\"\""), "{detail}");
    }

    /// Per the plan the discriminator is only trusted under code 600. A different code, even
    /// carrying familiar wording, is not evidence.
    #[test]
    fn non_600_codes_are_unknown_even_with_a_familiar_comment() {
        for code in [100u16, 204, 205, 601, 702] {
            let (status, detail) = classify_vendor_presence(&api(code, MEASURED_NO_VENDOR));
            assert_eq!(status, AssStatus::Unknown, "code {code}");
            assert!(detail.contains(&code.to_string()), "{detail}");
        }
    }

    #[test]
    fn transport_failure_and_impossible_success_are_both_unknown() {
        let (status, detail) = classify_vendor_presence(&VendorCallOutcome::Transport);
        assert_eq!(status, AssStatus::Unknown);
        assert!(detail.contains("did not complete"), "{detail}");

        // A request type that cannot exist came back accepted: evidence of nothing.
        let (status, detail) = classify_vendor_presence(&VendorCallOutcome::Accepted);
        assert_eq!(status, AssStatus::Unknown);
        assert!(detail.contains("cannot tell"), "{detail}");
    }

    #[test]
    fn skipped_presence_check_says_so_instead_of_claiming_absence() {
        let detail = presence_check_skipped_detail();
        assert!(detail.contains("did not run"), "{detail}");
        assert!(!detail.contains("Install"), "{detail}");
    }

    // --- obws error surface -------------------------------------------------

    /// The comment lives ONLY in `Error::Api { message }`; the Display is `"API error: {code:?}"`
    /// and there is no `#[source]`. If this ever changes, classification silently breaks, so the
    /// assumption is pinned here.
    #[test]
    fn api_error_carries_the_comment_only_in_its_typed_field() {
        let e = obws::Error::Api {
            code: obws::responses::StatusCode::ResourceNotFound,
            message: Some(MEASURED_NO_VENDOR.to_string()),
        };
        let detail = err_detail(&e);
        assert!(
            !detail.contains("No vendor"),
            "the comment leaked into Display, revisit the classifier: {detail}"
        );
        assert_eq!(
            vendor_outcome_from_error(&e),
            api(600, MEASURED_NO_VENDOR),
            "code must reduce to the numeric wire value 600"
        );
    }

    #[test]
    fn non_api_errors_reduce_to_transport() {
        assert_eq!(
            vendor_outcome_from_error(&obws::Error::Timeout),
            VendorCallOutcome::Transport
        );
        assert_eq!(
            vendor_outcome_from_error(&obws::Error::Disconnected),
            VendorCallOutcome::Transport
        );
    }

    #[test]
    fn status_code_numbers_match_the_obs_websocket_wire_values() {
        use obws::responses::StatusCode;
        assert_eq!(status_code_number(StatusCode::Success), 100);
        assert_eq!(status_code_number(StatusCode::UnknownRequestType), 204);
        assert_eq!(
            status_code_number(StatusCode::ResourceNotFound),
            STATUS_RESOURCE_NOT_FOUND
        );
    }

    #[test]
    fn comments_are_sanitized_before_they_reach_user_copy() {
        assert_eq!(
            sanitize_comment("  hello   world \n"),
            Some("hello world".to_string())
        );
        assert_eq!(sanitize_comment("   "), None);
        assert_eq!(sanitize_comment(""), None);
        // Em-dashes are banned in UI copy and OBS text is not ours to trust.
        let cleaned = sanitize_comment("a \u{2014} b").unwrap();
        assert!(!cleaned.contains('\u{2014}'), "{cleaned}");
        // Long foreign text is bounded, not pasted whole into a settings row.
        let long = "x".repeat(500);
        let cleaned = sanitize_comment(&long).unwrap();
        assert!(
            cleaned.chars().count() <= MAX_ECHOED_COMMENT + 3,
            "{}",
            cleaned.len()
        );
    }

    /// The contract is "safe to render verbatim" (`src/ipc/obsAutomation.ts` says so in as many
    /// words), so it has to hold for the characters that change how the REST of a row renders,
    /// not just for the ones that are ugly.
    #[test]
    fn sanitizing_strips_bidi_overrides_controls_and_quotes() {
        let dirty = "safe \u{202E}txetdab\u{202C} \u{2066}iso\u{2069} \u{200F}rtl\u{061C}alm tail";
        let cleaned = sanitize_comment(dirty).unwrap();
        for c in cleaned.chars() {
            assert!(!is_bidi_control(c), "bidi char survived: {cleaned:?}");
            assert!(!c.is_control(), "control char survived: {cleaned:?}");
        }
        assert!(cleaned.starts_with("safe "), "{cleaned}");
        assert!(cleaned.ends_with("tail"), "{cleaned}");

        // The comment is echoed inside a quoted span, so it must not be able to close it.
        let quoted = sanitize_comment("he said \"stop\" loudly").unwrap();
        assert!(!quoted.contains('"'), "{quoted}");
        assert_eq!(quoted, "he said 'stop' loudly");

        // A vertical-tab / form-feed / NUL run collapses to whitespace like any other break.
        assert_eq!(
            sanitize_comment("a\u{0}b\u{b}c\u{c}d"),
            Some("a b c d".to_string())
        );
    }

    /// Why both vendor calls pass `R = Option<serde_json::Value>` rather than `Value`.
    ///
    /// `VendorResponse<R>` requires `responseData` (obws-0.12.0/src/responses/general.rs:70-82)
    /// and ASS answers with it EMPTY. `scripts/obs-vendor-probe.mjs` reads it as
    /// `responseData ?? null`, so absent is a real possibility. Serde's `missing_field` helper
    /// resolves a missing field to `None` for an `Option` and errors for anything else, so the
    /// strict form would turn a successful macro run into `Error::DeserializeResponse`, which
    /// this module would then report as `Transport` (accepted: false) on a request that WORKED.
    #[test]
    fn absent_response_data_must_not_turn_a_success_into_a_failure() {
        type Lenient = obws::responses::general::VendorResponse<Option<serde_json::Value>>;
        type Strict = obws::responses::general::VendorResponse<serde_json::Value>;
        let without = serde_json::json!({
            "vendorName": ASS_VENDOR,
            "requestType": "AdvancedSceneSwitcherRunMacro",
        });
        let parsed: Lenient = serde_json::from_value(without.clone())
            .expect("a missing responseData must not fail the call we made");
        assert!(parsed.response_data.is_none());
        assert!(
            serde_json::from_value::<Strict>(without).is_err(),
            "if this ever passes, the Option is no longer load-bearing"
        );

        let with_empty = serde_json::json!({
            "vendorName": ASS_VENDOR,
            "requestType": "AdvancedSceneSwitcherRunMacro",
            "responseData": {},
        });
        let parsed: Lenient = serde_json::from_value(with_empty).unwrap();
        assert_eq!(parsed.response_data, Some(serde_json::json!({})));
    }

    #[tokio::test]
    async fn a_hung_vendor_call_reduces_to_transport_instead_of_hanging() {
        let never = std::future::pending::<Result<u32, obws::Error>>();
        let out = bounded_vendor_call(Duration::from_millis(5), "plugin check", true, never).await;
        assert_eq!(out, VendorCallOutcome::Transport);
    }

    #[tokio::test]
    async fn a_successful_vendor_call_is_accepted() {
        let ok = std::future::ready(Ok::<u32, obws::Error>(0));
        let out = bounded_vendor_call(REQUEST_TIMEOUT, "run-macro", false, ok).await;
        assert_eq!(out, VendorCallOutcome::Accepted);
    }

    /// The log LEVEL differs between the probe and an execute, but the classification must not:
    /// the presence probe's healthy path is a rejection, and reducing it has to be identical.
    #[tokio::test]
    async fn the_expected_rejection_flag_changes_only_the_log_level() {
        let mk = || {
            std::future::ready(Err::<u32, obws::Error>(obws::Error::Api {
                code: obws::responses::StatusCode::ResourceNotFound,
                message: Some(MEASURED_NO_REQUEST.to_string()),
            }))
        };
        let quiet = bounded_vendor_call(REQUEST_TIMEOUT, "plugin check", true, mk()).await;
        let loud = bounded_vendor_call(REQUEST_TIMEOUT, "run-macro", false, mk()).await;
        assert_eq!(quiet, api(600, MEASURED_NO_REQUEST));
        assert_eq!(quiet, loud);
    }

    // --- action enum wire shape --------------------------------------------

    #[test]
    fn actions_serialize_with_kebab_case_kind_tags() {
        let run = ObsAutomationAction::RunMacro {
            name: "Zoom In".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&run).unwrap(),
            serde_json::json!({ "kind": "run-macro", "name": "Zoom In" })
        );

        let set = ObsAutomationAction::SetVariable {
            name: "rf_state".to_string(),
            value: "recording".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&set).unwrap(),
            serde_json::json!({ "kind": "set-variable", "name": "rf_state", "value": "recording" })
        );

        let msg = ObsAutomationAction::SendMessage {
            message: "rf-ping".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&msg).unwrap(),
            serde_json::json!({ "kind": "send-message", "message": "rf-ping" })
        );
    }

    /// The frontend sends this shape; a rename on either side must fail loudly here.
    #[test]
    fn actions_deserialize_from_the_frontend_shape() {
        let run: ObsAutomationAction =
            serde_json::from_value(serde_json::json!({ "kind": "run-macro", "name": "A" }))
                .unwrap();
        assert_eq!(
            run,
            ObsAutomationAction::RunMacro {
                name: "A".to_string()
            }
        );

        // The enum is closed: an unknown kind is a hard error, not a silent default.
        assert!(serde_json::from_value::<ObsAutomationAction>(
            serde_json::json!({ "kind": "run-script", "name": "A" })
        )
        .is_err());
        assert!(serde_json::from_value::<ObsAutomationAction>(
            serde_json::json!({ "kind": "run-macro" })
        )
        .is_err());
    }

    /// Payload shapes are MEASURED (scripts/obs-vendor-probe.mjs); they are not guessable.
    #[test]
    fn vendor_requests_use_the_measured_types_and_payloads() {
        let (ty, data) = vendor_request_for(&ObsAutomationAction::RunMacro {
            name: "Privacy".to_string(),
        });
        assert_eq!(ty, "AdvancedSceneSwitcherRunMacro");
        assert_eq!(data, serde_json::json!({ "name": "Privacy" }));

        let (ty, data) = vendor_request_for(&ObsAutomationAction::SetVariable {
            name: "rf".to_string(),
            value: "1".to_string(),
        });
        assert_eq!(ty, "AdvancedSceneSwitcherSetVariables");
        assert_eq!(
            data,
            serde_json::json!({ "variables": [{ "name": "rf", "value": "1" }] })
        );

        let (ty, data) = vendor_request_for(&ObsAutomationAction::SendMessage {
            message: "hi".to_string(),
        });
        assert_eq!(ty, "AdvancedSceneSwitcherMessage");
        assert_eq!(data, serde_json::json!({ "message": "hi" }));
    }

    // --- guard + validation --------------------------------------------------

    #[test]
    fn the_recording_guard_refuses_while_armed_and_allows_otherwise() {
        assert_eq!(guard_not_recording(false), Ok(()));
        assert_eq!(
            guard_not_recording(true),
            Err(RECORDING_GUARD_MESSAGE.to_string())
        );
        let msg = guard_not_recording(true).unwrap_err();
        assert!(msg.contains("Stop recording"), "{msg}");
        assert!(!msg.contains('\u{2014}'), "{msg}");
    }

    /// Every variant is guarded in v1, including messages: a listening macro can switch scenes.
    #[test]
    fn the_guard_is_not_per_variant() {
        // The guard takes only the armed flag, so no variant can route around it. This test
        // exists to pin that: if the signature ever grows an action parameter, it fails to build.
        let g: fn(bool) -> Result<(), String> = guard_not_recording;
        assert!(g(true).is_err());
    }

    #[test]
    fn blank_targets_are_refused_before_reaching_obs() {
        assert!(validate_action(&ObsAutomationAction::RunMacro { name: "  ".into() }).is_err());
        assert!(validate_action(&ObsAutomationAction::RunMacro { name: "M".into() }).is_ok());
        assert!(validate_action(&ObsAutomationAction::SetVariable {
            name: "".into(),
            value: "v".into()
        })
        .is_err());
        // An empty VALUE is legitimate: clearing a variable is a real thing to want.
        assert!(validate_action(&ObsAutomationAction::SetVariable {
            name: "n".into(),
            value: "".into()
        })
        .is_ok());
        assert!(validate_action(&ObsAutomationAction::SendMessage {
            message: "\t".into()
        })
        .is_err());
    }

    // --- outcome mapping + serialization -------------------------------------

    fn run_macro() -> ObsAutomationAction {
        ObsAutomationAction::RunMacro {
            name: "Zoom In".to_string(),
        }
    }

    /// Acceptance must never read as "it worked": the vendor API has no per-target feedback.
    #[test]
    fn an_accepted_call_says_what_it_does_not_prove() {
        let out = outcome_from_vendor_call(&run_macro(), &VendorCallOutcome::Accepted);
        assert!(out.accepted);
        assert!(
            out.detail.starts_with("OBS accepted the request."),
            "{}",
            out.detail
        );
        assert!(
            out.detail
                .contains("does not report whether the macro exists"),
            "{}",
            out.detail
        );
        assert!(out.detail.contains("watch OBS"), "{}", out.detail);
        assert!(
            !out.detail.to_lowercase().contains("succeeded"),
            "{}",
            out.detail
        );
    }

    /// Each variant names the right unknown: a message has no macro of its own.
    #[test]
    fn the_uncertainty_note_matches_the_action() {
        let set = ObsAutomationAction::SetVariable {
            name: "n".into(),
            value: "v".into(),
        };
        let msg = ObsAutomationAction::SendMessage {
            message: "m".into(),
        };
        let a = outcome_from_vendor_call(&set, &VendorCallOutcome::Accepted).detail;
        let b = outcome_from_vendor_call(&msg, &VendorCallOutcome::Accepted).detail;
        assert!(a.contains("variable"), "{a}");
        assert!(b.contains("listening"), "{b}");
        assert_ne!(a, b);
    }

    #[test]
    fn a_missing_vendor_is_not_accepted_and_reuses_the_probe_copy() {
        let out = outcome_from_vendor_call(&run_macro(), &api(600, MEASURED_NO_VENDOR));
        assert!(!out.accepted);
        assert_eq!(out.detail, NOT_INSTALLED_MESSAGE);
        // Exactly the sentence the probe shows for the same evidence.
        assert_eq!(
            out.detail,
            classify_vendor_presence(&api(600, MEASURED_NO_VENDOR)).1
        );
    }

    #[test]
    fn other_rejections_are_reported_without_guessing() {
        let unknown_request =
            outcome_from_vendor_call(&run_macro(), &api(600, MEASURED_NO_REQUEST));
        assert!(!unknown_request.accepted);
        assert!(
            unknown_request.detail.contains("older"),
            "{}",
            unknown_request.detail
        );

        let odd = outcome_from_vendor_call(&run_macro(), &api(702, "boom"));
        assert!(!odd.accepted);
        assert!(odd.detail.contains("702"), "{}", odd.detail);

        let gone = outcome_from_vendor_call(&run_macro(), &VendorCallOutcome::Transport);
        assert!(!gone.accepted);
        assert!(gone.detail.contains("did not complete"), "{}", gone.detail);
        assert!(!gone.detail.is_empty());
    }

    /// An unrecognized code-600 comment on the EXECUTE path must talk about the ACTION.
    ///
    /// The user pressed Run macro. Telling them about a "plugin check" they never ran, about
    /// "the plugin state", and never once saying their macro did not run, is the same honesty
    /// failure this module exists to prevent, just pointed the other way.
    #[test]
    fn an_unrecognized_rejection_on_execute_says_the_action_did_not_run() {
        let odd = api(600, "Macro is disabled.");
        let out = outcome_from_vendor_call(&run_macro(), &odd);
        assert!(!out.accepted);
        let exec = out.detail;
        assert!(exec.contains("the action did not run"), "{exec}");
        assert!(!exec.contains("plugin check"), "{exec}");
        assert!(!exec.contains("plugin state"), "{exec}");
        // The one clue the user has is still echoed.
        assert!(exec.contains("Macro is disabled."), "{exec}");

        // The probe keeps its own wording for the identical evidence.
        let probed = classify_vendor_presence(&odd);
        assert_eq!(probed.0, AssStatus::Unknown);
        assert!(probed.1.contains("plugin state is unknown"), "{}", probed.1);
        assert_ne!(probed.1, exec, "the two paths must not share one sentence");

        // No comment at all: still says the action did not run, and echoes no empty quote.
        let silent = outcome_from_vendor_call(
            &run_macro(),
            &VendorCallOutcome::Api {
                code: 600,
                comment: None,
            },
        );
        assert!(!silent.accepted);
        assert!(
            silent.detail.contains("the action did not run"),
            "{}",
            silent.detail
        );
        assert!(!silent.detail.contains("\"\""), "{}", silent.detail);
    }

    #[test]
    fn outcome_serializes_to_the_frontend_shape() {
        let out = AutomationOutcome {
            accepted: true,
            detail: "OBS accepted the request.".to_string(),
        };
        let v = serde_json::to_value(&out).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["accepted", "detail"]);
        assert_eq!(v["accepted"], true);
        assert_eq!(v["detail"], "OBS accepted the request.");
    }

    #[test]
    fn unreachable_probe_claims_nothing_it_cannot_know() {
        let probe = ObsAutomationProbe::unreachable("nope".to_string());
        assert!(!probe.reachable);
        assert_eq!(probe.obs_version, None);
        assert_eq!(probe.websocket_version, None);
        assert_eq!(probe.rpc_version, None);
        assert_eq!(probe.platform, None);
        assert_eq!(probe.current_scene, None);
        assert!(probe.scene_names.is_empty());
        assert_eq!(probe.error.as_deref(), Some("nope"));
    }

    // --- response mapping --------------------------------------------------

    #[test]
    fn scene_list_maps_names_in_obs_order_and_current_scene() {
        let mut probe = ObsAutomationProbe::default();
        apply_scene_list(&mut probe, &sample_scene_list());
        // OBS order preserved; sceneIndex is NOT used to re-sort. See apply_scene_list.
        assert_eq!(probe.scene_names, vec!["Talking Head", "Screen Share"]);
        assert_eq!(probe.current_scene.as_deref(), Some("Talking Head"));
    }

    #[test]
    fn missing_current_program_scene_stays_none() {
        let list = Scenes {
            current_program_scene: None,
            current_preview_scene: None,
            scenes: vec![Scene {
                name: "Only".to_string(),
                index: 0,
            }],
        };
        let mut probe = ObsAutomationProbe::default();
        apply_scene_list(&mut probe, &list);
        assert_eq!(probe.current_scene, None);
        assert_eq!(probe.scene_names, vec!["Only"]);
    }

    // --- error chain + normalization ---------------------------------------

    #[test]
    fn err_detail_flattens_the_chain_without_an_em_dash() {
        let e = ChainErr(
            "failed to connect to the obs-websocket plugin",
            Some(Box::new(ChainErr("connection refused", None))),
        );
        let detail = err_detail(&e);
        assert_eq!(
            detail,
            "failed to connect to the obs-websocket plugin | connection refused"
        );
        assert!(!detail.contains('\u{2014}'));
    }

    #[test]
    fn connect_errors_normalize_to_distinct_user_text() {
        let hub = ObsSessionHub::new();
        let auth = hub.normalize_connect_error(&ConnectFailure::Auth);
        let timeout = hub.normalize_connect_error(&ConnectFailure::Timeout);
        let unreachable = hub.normalize_connect_error(&ConnectFailure::Unreachable);

        assert!(auth.contains("password"));
        assert!(timeout.contains("did not answer"));
        assert!(unreachable.contains("Could not reach OBS WebSocket"));
        assert_ne!(auth, timeout);
        assert_ne!(timeout, unreachable);
        // The endpoint the copy names must be the endpoint we actually dial.
        assert!(unreachable.contains("localhost:4455"));
    }

    #[test]
    fn request_errors_name_the_operation_and_reroute_auth() {
        let hub = ObsSessionHub::new();
        let scenes = normalize_request_error(&hub, "scene list", "unknown api error");
        assert!(scenes.contains("scene list"));
        assert!(scenes.contains("RetakeForge log"));

        let version = normalize_request_error(&hub, "version", "unknown api error");
        assert!(version.contains("version"));
        assert_ne!(scenes, version);

        // An auth failure surfacing on a request gets the actionable auth copy, not the
        // generic "check the log" copy.
        assert_eq!(
            normalize_request_error(&hub, "scene list", "Authentication failed"),
            hub.normalize_connect_error(&ConnectFailure::Auth)
        );
    }

    // --- version mismatch: OBS answered, so we must not say we could not reach it ----------

    #[test]
    fn version_mismatch_is_reachable_and_keeps_the_version_obs_reported() {
        let hub = ObsSessionHub::new();
        let p = probe_from_connect_failure(
            &hub,
            ConnectFailure::Unsupported {
                obs_version: Some("29.1.3".to_string()),
                websocket_version: None,
                message: "OBS answered, but RetakeForge cannot talk to OBS Studio 29.1.3. It needs OBS Studio >=30.".to_string(),
            },
        );
        assert!(p.reachable, "OBS answered; the handshake succeeded");
        assert_eq!(p.obs_version.as_deref(), Some("29.1.3"));
        let msg = p.error.unwrap();
        assert!(msg.contains("29.1.3"), "{msg}");
        assert!(!msg.contains("Could not reach"), "{msg}");
        assert!(!msg.contains("Enable (port"), "{msg}");
        assert!(!msg.contains('\u{2014}'));
    }

    #[test]
    fn plugin_and_protocol_version_mismatches_are_also_reachable() {
        let hub = ObsSessionHub::new();
        let p = probe_from_connect_failure(
            &hub,
            ConnectFailure::Unsupported {
                obs_version: None,
                websocket_version: Some("4.9.1".to_string()),
                message: "OBS answered, but its obs-websocket plugin is version 4.9.1. RetakeForge needs obs-websocket ^5.".to_string(),
            },
        );
        assert!(p.reachable);
        assert_eq!(p.websocket_version.as_deref(), Some("4.9.1"));
        assert!(p.error.as_deref().unwrap().contains("4.9.1"));

        let p = probe_from_connect_failure(
            &hub,
            ConnectFailure::Unsupported {
                obs_version: None,
                websocket_version: None,
                message: "OBS answered, but it negotiated obs-websocket protocol version 2. RetakeForge speaks version 1.".to_string(),
            },
        );
        assert!(p.reachable);
        let msg = p.error.unwrap();
        assert!(msg.contains('2') && msg.contains('1'), "{msg}");
        assert!(!msg.contains("Could not reach"), "{msg}");
    }

    #[test]
    fn a_plain_connect_failure_is_still_unreachable() {
        let hub = ObsSessionHub::new();
        let p = probe_from_connect_failure(&hub, ConnectFailure::Unreachable);
        assert!(!p.reachable);
        assert_eq!(p.obs_version, None);
        assert!(p.error.as_deref().unwrap().contains("Could not reach"));
    }

    // --- request deadline ---------------------------------------------------

    #[tokio::test]
    async fn a_hung_request_times_out_instead_of_hanging() {
        let never = std::future::pending::<Result<u32, obws::Error>>();
        let hub = ObsSessionHub::new();
        let out = bounded_request_within(&hub, Duration::from_millis(5), "scene list", never).await;
        let msg = out.unwrap_err();
        assert!(msg.contains("scene list"), "{msg}");
        assert!(msg.contains("did not answer"), "{msg}");
        assert!(!msg.contains('\u{2014}'));
    }

    #[tokio::test]
    async fn a_prompt_request_passes_its_value_through() {
        let ok = std::future::ready(Ok::<u32, obws::Error>(7));
        let hub = ObsSessionHub::new();
        assert_eq!(bounded_request(&hub, "version", ok).await.unwrap(), 7);
    }

    #[test]
    fn no_user_facing_string_contains_an_em_dash_or_the_raw_chain() {
        let raw = "failed to connect to the obs-websocket plugin | os error 111";
        let hub = ObsSessionHub::new();
        let mismatch = ConnectFailure::Unsupported {
            obs_version: Some("29.1.3".to_string()),
            websocket_version: None,
            message: "OBS answered, but RetakeForge cannot talk to OBS Studio 29.1.3. It needs OBS Studio >=30.".to_string(),
        };
        let actions = [
            run_macro(),
            ObsAutomationAction::SetVariable {
                name: "n".into(),
                value: "v".into(),
            },
            ObsAutomationAction::SendMessage {
                message: "m".into(),
            },
        ];
        // Every vendor outcome shape, including the ones only a future OBS could produce.
        let outcomes = [
            VendorCallOutcome::Accepted,
            VendorCallOutcome::Transport,
            api(600, MEASURED_NO_VENDOR),
            api(600, MEASURED_NO_REQUEST),
            api(600, "something \u{2014} unrecognized"),
            VendorCallOutcome::Api {
                code: 600,
                comment: None,
            },
            api(702, raw),
        ];

        let mut strings = vec![
            hub.normalize_connect_error(&ConnectFailure::Auth),
            hub.normalize_connect_error(&ConnectFailure::Timeout),
            hub.normalize_connect_error(&ConnectFailure::Unreachable),
            hub.normalize_connect_error(&mismatch),
            normalize_request_error(&hub, "version", raw),
            normalize_request_error(&hub, "scene list", raw),
            request_timeout_error("version"),
            request_timeout_error("scene list"),
            presence_check_skipped_detail(),
            RECORDING_GUARD_MESSAGE.to_string(),
            NOT_INSTALLED_MESSAGE.to_string(),
        ];
        for o in &outcomes {
            strings.push(classify_vendor_presence(o).1);
            for a in &actions {
                strings.push(outcome_from_vendor_call(a, o).detail);
            }
        }
        // Every blank-target refusal.
        for blank in [
            ObsAutomationAction::RunMacro { name: "".into() },
            ObsAutomationAction::SetVariable {
                name: "".into(),
                value: "".into(),
            },
            ObsAutomationAction::SendMessage { message: "".into() },
        ] {
            strings.push(validate_action(&blank).unwrap_err());
        }
        strings.push(guard_not_recording(true).unwrap_err());

        for s in strings {
            assert!(!s.contains('\u{2014}'), "em-dash in user copy: {s}");
            assert!(!s.contains('\u{2013}'), "en-dash in user copy: {s}");
            assert!(
                !s.contains("os error 111"),
                "raw chain leaked into copy: {s}"
            );
            assert!(!s.trim().is_empty(), "empty user copy");
        }
    }
}
