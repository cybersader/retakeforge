use obws::{client::ConnectConfig, requests::EventSubscription, Client};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObsEndpoint {
    host: String,
    port: u16,
}

impl Default for ObsEndpoint {
    fn default() -> Self {
        Self {
            host: "localhost".to_string(),
            port: 4455,
        }
    }
}

impl ObsEndpoint {
    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    pub(crate) fn port(&self) -> u16 {
        self.port
    }
}

impl fmt::Display for ObsEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct ObsCredentials(Option<String>);

impl ObsCredentials {
    // OBS authenticates the exact bytes, including leading and trailing spaces.
    fn from_supplied(value: Option<String>) -> Self {
        Self(value.filter(|value| !value.is_empty()))
    }

    pub(crate) fn as_deref(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl fmt::Debug for ObsCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ObsCredentials")
            .field(&self.0.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ObsConnectionOptions {
    pub event_subscriptions: EventSubscription,
    pub broadcast_capacity: Option<usize>,
    pub connect_timeout: Duration,
}

impl Default for ObsConnectionOptions {
    fn default() -> Self {
        Self {
            event_subscriptions: EventSubscription::NONE,
            broadcast_capacity: Some(1),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConnectFailure {
    Auth,
    Timeout,
    Unsupported {
        obs_version: Option<String>,
        websocket_version: Option<String>,
        message: String,
    },
    Unreachable,
}

#[derive(Clone)]
struct RememberedCredentials {
    value: ObsCredentials,
    generation: u64,
}

impl Default for RememberedCredentials {
    fn default() -> Self {
        Self {
            value: ObsCredentials::default(),
            generation: 0,
        }
    }
}

/// Shared authority for OBS connection configuration and mutation serialization.
///
/// This is not a persistent socket. Consumers continue to own their session lifetimes.
pub struct ObsSessionHub {
    endpoint: ObsEndpoint,
    remembered: Mutex<RememberedCredentials>,
    mutation_gate: Arc<tokio::sync::Mutex<()>>,
}

impl Default for ObsSessionHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ObsSessionHub {
    pub(crate) fn new() -> Self {
        Self {
            endpoint: ObsEndpoint::default(),
            remembered: Mutex::new(RememberedCredentials::default()),
            mutation_gate: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub(crate) fn endpoint(&self) -> &ObsEndpoint {
        &self.endpoint
    }

    pub(crate) fn mutation_gate(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.mutation_gate)
    }

    /// Bound the whole control operation once admitted, including handshake, any
    /// stop/poll/restart loop, and notifications. No retry gets a fresh budget.
    pub(crate) async fn run_control_mutation(
        &self,
        operation: &str,
        work: impl std::future::Future<Output = Result<(), String>>,
        invalidate: impl std::future::Future<Output = Result<(), String>>,
    ) -> Result<(), String> {
        let started = std::time::Instant::now();
        let outcome = {
            let _gate = self.mutation_gate.lock().await;
            let budget = DEFAULT_CONNECT_TIMEOUT + super::transport::REQUEST_DEADLINE;
            tokio::time::timeout(budget, work).await
        };
        let result = match outcome {
            Ok(result) => result,
            Err(_) => {
                // OBS may have applied the change before the reply (or our normal
                // notification) stalled. Invalidate after releasing the gate, with
                // a separate deadline for enqueueing the actor's reconciliation.
                match tokio::time::timeout(Duration::from_secs(1), invalidate).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(target: "retakeforge::obs",
                        "{operation}: OBS reconciliation request failed: {error}"),
                    Err(_) => tracing::warn!(target: "retakeforge::obs",
                        "{operation}: OBS reconciliation request timed out"),
                }
                Err(format!(
                    "OBS {operation} timed out. Check the output state in OBS before retrying."
                ))
            }
        };
        tracing::info!(
            target: "retakeforge::obs",
            "{operation}: total {}ms -> {}", started.elapsed().as_millis(),
            if result.is_ok() { "ok" } else { "err" }
        );
        result
    }

    pub(crate) fn supplied_credentials(&self, value: Option<String>) -> ObsCredentials {
        ObsCredentials::from_supplied(value)
    }

    /// Omitted or empty input deliberately does not clear an already remembered password.
    pub(crate) fn remember_supplied(&self, value: Option<String>) -> bool {
        let supplied = ObsCredentials::from_supplied(value);
        let Some(password) = supplied.as_deref() else {
            return false;
        };
        let Ok(mut remembered) = self.remembered.lock() else {
            return false;
        };
        if remembered.value.as_deref() == Some(password) {
            return false;
        }
        remembered.value = supplied;
        remembered.generation = remembered.generation.saturating_add(1);
        true
    }

    pub(crate) fn remembered_credentials(&self) -> ObsCredentials {
        self.remembered
            .lock()
            .map(|remembered| remembered.value.clone())
            .unwrap_or_default()
    }

    pub(crate) fn credential_generation(&self) -> u64 {
        self.remembered
            .lock()
            .map(|remembered| remembered.generation)
            .unwrap_or(0)
    }

    pub(crate) async fn connect_with_options(
        &self,
        op: &str,
        credentials: &ObsCredentials,
        options: ObsConnectionOptions,
    ) -> Result<Client, ConnectFailure> {
        let started = std::time::Instant::now();
        let connect = Client::connect_with_config(ConnectConfig {
            host: self.endpoint.host(),
            port: self.endpoint.port(),
            password: credentials.as_deref(),
            event_subscriptions: Some(options.event_subscriptions),
            broadcast_capacity: options.broadcast_capacity,
            connect_timeout: options.connect_timeout,
        });

        match connect.await {
            Ok(client) => {
                note_connect_recovered(op);
                Ok(client)
            }
            Err(error) => {
                let detail = err_detail(&error);
                let elapsed_ms = started.elapsed().as_millis();
                if op == "obs_integration_report" {
                    // OBS error chains are not a safe report diagnostic surface.
                    return Err(classify_connect_failure(&error, &detail));
                }
                if note_connect_failure(op, &detail) {
                    tracing::warn!(
                        target: "retakeforge::obs",
                        "{}: connect failed after {}ms: {}", op, elapsed_ms, detail
                    );
                } else {
                    tracing::debug!(
                        target: "retakeforge::obs",
                        "{}: connect failed after {}ms (repeat): {}", op, elapsed_ms, detail
                    );
                }
                Err(classify_connect_failure(&error, &detail))
            }
        }
    }

    pub(crate) async fn connect_once(
        &self,
        op: &str,
        supplied: Option<String>,
    ) -> Result<Client, ConnectFailure> {
        let credentials = self.supplied_credentials(supplied);
        self.connect_with_options(op, &credentials, ObsConnectionOptions::default())
            .await
    }

    pub(crate) fn normalize_connect_error(&self, failure: &ConnectFailure) -> String {
        match failure {
            ConnectFailure::Auth => "OBS WebSocket needs a password, or the saved one is wrong. In OBS: Tools -> WebSocket Server Settings -> Show Connect Info.".to_string(),
            ConnectFailure::Timeout => format!(
                "OBS did not answer on {} in time. Check that OBS is running and that its WebSocket server is enabled.",
                self.endpoint
            ),
            ConnectFailure::Unsupported { message, .. } => message.clone(),
            ConnectFailure::Unreachable => format!(
                "Could not reach OBS WebSocket on {}. In OBS: Tools -> WebSocket Server Settings -> Enable (port {}).",
                self.endpoint,
                self.endpoint.port()
            ),
        }
    }
}

fn err_detail(error: &dyn std::error::Error) -> String {
    let mut detail = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        detail.push_str(" | ");
        detail.push_str(&inner.to_string());
        source = inner.source();
    }
    detail
}

fn classify_connect_failure(error: &obws::Error, detail: &str) -> ConnectFailure {
    match error {
        obws::Error::ObsStudioVersion(found, required) => ConnectFailure::Unsupported {
            obs_version: Some(found.to_string()),
            websocket_version: None,
            message: format!(
                "OBS answered, but RetakeForge cannot talk to OBS Studio {found}. It needs OBS Studio {required}."
            ),
        },
        obws::Error::ObsWebsocketVersion(found, required) => ConnectFailure::Unsupported {
            obs_version: None,
            websocket_version: Some(found.to_string()),
            message: format!(
                "OBS answered, but its obs-websocket plugin is version {found}. RetakeForge needs obs-websocket {required}."
            ),
        },
        obws::Error::RpcVersion {
            requested,
            negotiated,
        } => ConnectFailure::Unsupported {
            obs_version: None,
            websocket_version: None,
            message: format!(
                "OBS answered, but it negotiated obs-websocket protocol version {negotiated}. RetakeForge speaks version {requested}."
            ),
        },
        obws::Error::Timeout => ConnectFailure::Timeout,
        _ => {
            let detail = detail.to_lowercase();
            if detail.contains("auth") {
                ConnectFailure::Auth
            } else if detail.contains("timeout") || detail.contains("timed out") {
                ConnectFailure::Timeout
            } else {
                ConnectFailure::Unreachable
            }
        }
    }
}

static CONNECT_FAILURES: Mutex<Option<HashMap<String, (String, u64)>>> = Mutex::new(None);

fn note_connect_failure(op: &str, detail: &str) -> bool {
    let Ok(mut guard) = CONNECT_FAILURES.lock() else {
        return true;
    };
    let failures = guard.get_or_insert_with(HashMap::new);
    match failures.get_mut(op) {
        Some((last, repeats)) if last == detail => {
            *repeats = repeats.saturating_add(1);
            false
        }
        _ => {
            failures.insert(op.to_string(), (detail.to_string(), 0));
            true
        }
    }
}

fn note_connect_recovered(op: &str) {
    let removed = CONNECT_FAILURES
        .lock()
        .ok()
        .and_then(|mut guard| guard.as_mut().and_then(|failures| failures.remove(op)));
    if let Some((detail, repeats)) = removed {
        tracing::info!(
            target: "retakeforge::obs",
            "{}: connected again after {} suppressed repeat(s) of: {}", op, repeats, detail
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct ChainErr(&'static str, Option<Box<ChainErr>>);

    impl fmt::Display for ChainErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for ChainErr {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1
                .as_deref()
                .map(|error| error as &(dyn std::error::Error + 'static))
        }
    }

    fn classify(detail: &str) -> ConnectFailure {
        classify_connect_failure(&obws::Error::InvalidCustomData, detail)
    }

    #[test]
    fn endpoint_and_credentials_are_stable_and_redacted() {
        let endpoint = ObsEndpoint::default();
        assert_eq!(endpoint.host(), "localhost");
        assert_eq!(endpoint.port(), 4455);
        assert_eq!(endpoint.to_string(), "localhost:4455");

        let credentials = ObsCredentials::from_supplied(Some(" secret ".to_string()));
        assert_eq!(credentials.as_deref(), Some(" secret "));
        assert!(!format!("{credentials:?}").contains("secret"));
    }

    #[test]
    fn report_control_and_meter_share_exact_supplied_credentials() {
        let hub = ObsSessionHub::new();
        // All three per-call clients use this same hub entry point. A remembered
        // password must neither override a supplied value nor fill in an empty one.
        assert!(hub.remember_supplied(Some("other".into())));
        for password in ["  secret ", "secret", "   "] {
            let supplied = hub.supplied_credentials(Some(password.into()));
            assert_eq!(supplied.as_deref(), Some(password));
            assert!(hub.remember_supplied(Some(password.into())));
            assert_eq!(supplied, hub.remembered_credentials());
        }
        assert_eq!(
            hub.supplied_credentials(Some(String::new())).as_deref(),
            None
        );
    }

    #[test]
    fn supplied_credentials_do_not_silently_inherit_remembered_credentials() {
        let hub = ObsSessionHub::new();
        assert!(hub.remember_supplied(Some("remembered".to_string())));
        assert_eq!(hub.remembered_credentials().as_deref(), Some("remembered"));
        assert_eq!(hub.supplied_credentials(None).as_deref(), None);
        assert_eq!(
            hub.supplied_credentials(Some(" exact ".to_string()))
                .as_deref(),
            Some(" exact ")
        );
    }

    #[test]
    fn empty_input_does_not_clear_remembered_credentials_or_advance_generation() {
        let hub = ObsSessionHub::new();
        assert!(hub.remember_supplied(Some("secret".to_string())));
        assert_eq!(hub.credential_generation(), 1);
        assert!(!hub.remember_supplied(Some("secret".to_string())));
        assert!(!hub.remember_supplied(Some(String::new())));
        assert!(!hub.remember_supplied(None));
        assert_eq!(hub.remembered_credentials().as_deref(), Some("secret"));
        assert_eq!(hub.credential_generation(), 1);
        assert!(hub.remember_supplied(Some("replacement".to_string())));
        assert_eq!(hub.credential_generation(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn stalled_virtual_camera_releases_gate_for_stop_recording() {
        let hub = ObsSessionHub::new();
        let gate = hub.mutation_gate();
        let result = tokio::time::timeout(
            Duration::from_secs(11),
            hub.run_control_mutation(
                "start_virtual_cam",
                async {
                    assert!(gate.try_lock().is_err(), "mutation must own the gate");
                    std::future::pending().await
                },
                async { Ok(()) },
            ),
        )
        .await
        .expect("stalled control exceeded the connection plus request budget");
        assert!(result.unwrap_err().contains("timed out"));
        assert!(gate.try_lock().is_ok(), "timeout leaked the mutation guard");
        hub.run_control_mutation("stop_record", async { Ok(()) }, async {
            panic!("a successful operation must not request timeout recovery")
        })
        .await
        .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_after_side_effect_releases_gate_before_bounded_reconciliation() {
        let hub = ObsSessionHub::new();
        let gate = hub.mutation_gate();
        let applied = std::cell::Cell::new(false);
        let mut reconciled = false;
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            hub.run_control_mutation(
                "point_stream_to_local",
                async {
                    applied.set(true); // OBS accepted StopStream; the next read hangs.
                    std::future::pending().await
                },
                async {
                    assert!(applied.get());
                    assert!(gate.try_lock().is_ok(), "recovery must not block Stop");
                    reconciled = true;
                    Ok(())
                },
            ),
        )
        .await
        .expect("timeout recovery must finish");
        assert!(result.unwrap_err().contains("timed out"));
        assert!(reconciled, "a side effect cannot leave stale OBS evidence");
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_reconciliation_mailbox_cannot_hold_gate_or_hide_timeout() {
        let hub = ObsSessionHub::new();
        let gate = hub.mutation_gate();
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            hub.run_control_mutation("stop_stream", std::future::pending(), async {
                assert!(gate.try_lock().is_ok());
                std::future::pending().await
            }),
        )
        .await
        .expect("reconciliation enqueue must have its own deadline");
        assert!(result.unwrap_err().contains("stop_stream timed out"));
    }

    #[test]
    fn mutation_gate_accessors_share_one_gate() {
        let hub = ObsSessionHub::new();
        let first = hub.mutation_gate();
        let second = hub.mutation_gate();
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn error_detail_flattens_the_chain_without_user_copy_punctuation() {
        let error = ChainErr(
            "failed to connect to the obs-websocket plugin",
            Some(Box::new(ChainErr("connection refused", None))),
        );
        let detail = err_detail(&error);
        assert_eq!(
            detail,
            "failed to connect to the obs-websocket plugin | connection refused"
        );
        assert!(!detail.contains('\u{2014}'));
    }

    #[test]
    fn classifier_prefers_auth_then_timeout_then_unreachable() {
        assert_eq!(
            classify("handshake failed | Authentication failed"),
            ConnectFailure::Auth
        );
        assert_eq!(classify("timeout | auth failed"), ConnectFailure::Auth);
        assert_eq!(
            classify("timeout happened before the connection could be established"),
            ConnectFailure::Timeout
        );
        assert_eq!(classify("connection timed out"), ConnectFailure::Timeout);
        assert_eq!(
            classify("failed to connect | connection refused (os error 111)"),
            ConnectFailure::Unreachable
        );
    }

    #[test]
    fn typed_connect_failures_preserve_timeout_and_version_evidence() {
        assert_eq!(
            classify_connect_failure(&obws::Error::Timeout, "nothing useful here"),
            ConnectFailure::Timeout
        );

        let studio = obws::Error::ObsStudioVersion(
            obws::Version::parse("29.1.3").unwrap(),
            ">=30".parse::<obws::Comparator>().unwrap(),
        );
        let studio = classify_connect_failure(&studio, "irrelevant");
        assert!(matches!(
            studio,
            ConnectFailure::Unsupported {
                obs_version: Some(ref version),
                websocket_version: None,
                ..
            } if version == "29.1.3"
        ));

        let websocket = obws::Error::ObsWebsocketVersion(
            obws::Version::parse("4.9.1").unwrap(),
            "^5".parse::<obws::Comparator>().unwrap(),
        );
        let websocket = classify_connect_failure(&websocket, "irrelevant");
        assert!(matches!(
            websocket,
            ConnectFailure::Unsupported {
                obs_version: None,
                websocket_version: Some(ref version),
                ..
            } if version == "4.9.1"
        ));

        let rpc = classify_connect_failure(
            &obws::Error::RpcVersion {
                requested: 1,
                negotiated: 2,
            },
            "irrelevant",
        );
        assert!(matches!(
            rpc,
            ConnectFailure::Unsupported { ref message, .. }
                if message.contains('1') && message.contains('2')
        ));
    }

    #[test]
    fn normalized_connect_copy_is_distinct_safe_and_names_the_endpoint() {
        let hub = ObsSessionHub::new();
        let auth = hub.normalize_connect_error(&ConnectFailure::Auth);
        let timeout = hub.normalize_connect_error(&ConnectFailure::Timeout);
        let unreachable = hub.normalize_connect_error(&ConnectFailure::Unreachable);

        assert!(auth.contains("password"));
        assert!(timeout.contains("did not answer"));
        assert!(unreachable.contains("Could not reach OBS WebSocket"));
        assert!(unreachable.contains("localhost:4455"));
        assert_ne!(auth, timeout);
        assert_ne!(timeout, unreachable);
        for copy in [auth, timeout, unreachable] {
            assert!(!copy.contains('\u{2014}'));
            assert!(!copy.contains("os error"));
        }
    }

    #[test]
    fn repeated_identical_failures_are_folded_until_reason_changes_or_recovers() {
        let op = "obs_session_connection_test_fold";
        note_connect_recovered(op);
        assert!(note_connect_failure(op, "refused"));
        assert!(!note_connect_failure(op, "refused"));
        assert!(!note_connect_failure(op, "refused"));
        assert!(note_connect_failure(op, "auth"));
        assert!(!note_connect_failure(op, "auth"));
        note_connect_recovered(op);
        assert!(note_connect_failure(op, "auth"));
        note_connect_recovered(op);
    }
}
