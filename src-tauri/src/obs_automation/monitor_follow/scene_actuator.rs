use super::{
    controller::*,
    obs_adapter::{ObsTransport, ReconciliationSnapshot},
    sensor_ingress::{SensorIngress, SensorIngressEvent},
};
use crate::obs_session::{
    ConnectFuture, ConnectedObsSession, CreateAttempt, CreateRejection, EventStream, ObsConnector,
    ObsSessionEvent, ObsSessionHub, ProductionObsConnector, SceneInventoryMutation, SetAttempt,
};
#[cfg(test)]
use crate::obs_session::{ObsMutationTransport, ObsReadTransport, TransportFuture};
use futures_util::{future::pending, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::Emitter;
use tokio::sync::{mpsc, oneshot, watch};

const MAILBOX_CAPACITY: usize = 64;
const SENSOR_LIFECYCLE_CAPACITY: usize = 32;
const EVENT_DEADLINE: Duration = Duration::from_secs(2);
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const RECONCILE_RETRY_BASE: Duration = Duration::from_millis(250);
const RECONCILE_RETRY_MAX: Duration = Duration::from_secs(3);
const MAX_SCENE_CREATION_BATCH: usize = 32;
const STATE_EVENT: &str = "obs-automation-state-changed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorFollowSnapshot {
    #[serde(flatten)]
    pub controller: ControllerSnapshot,
    pub obs_connected: bool,
    pub obs_detail: Option<String>,
    pub assignment_active: bool,
    pub obs_file_recording: bool,
    pub stream_safety: StreamSafety,
    pub platform_sensor_available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObsSetupEvidence {
    pub scene_collection_identity: String,
    pub scene_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MonitorSceneCreationItemStatus {
    Created,
    Collision,
    Failed,
    Indeterminate,
    NotAttempted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSceneCreationItemResult {
    pub scene_name: String,
    pub status: MonitorSceneCreationItemStatus,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProgramScenePreservation {
    Preserved,
    ChangedExternally,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSceneCreationResult {
    pub scene_collection_identity: String,
    pub items: Vec<MonitorSceneCreationItemResult>,
    pub final_evidence: Option<ObsSetupEvidence>,
    pub program_scene_preservation: ProgramScenePreservation,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopologyVerificationOutput {
    pub output_id: String,
    pub scene_name: String,
    pub logical_bounds: LogicalRect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopologyVerificationRequest {
    pub fingerprint: String,
    pub revision: TopologyRevision,
    pub outputs: Vec<TopologyVerificationOutput>,
}

impl MonitorFollowSnapshot {
    fn initial() -> Self {
        Self {
            controller: Controller::new().snapshot(),
            obs_connected: false,
            obs_detail: Some("Monitor follow is off for this session.".to_string()),
            assignment_active: false,
            obs_file_recording: false,
            stream_safety: StreamSafety::Unknown,
            platform_sensor_available: false,
        }
    }
}

pub struct ObsAutomationService {
    runtime: Mutex<Option<ServiceRuntime>>,
    sensor_ingress: Mutex<Option<SensorIngress>>,
    snapshot_tx: watch::Sender<MonitorFollowSnapshot>,
    snapshot_rx: Mutex<watch::Receiver<MonitorFollowSnapshot>>,
    session_hub: Arc<ObsSessionHub>,
    assignment_started: Arc<AtomicBool>,
    rtmp_port: u16,
}

struct ServiceRuntime {
    commands: mpsc::Sender<ServiceCommand>,
    join: tauri::async_runtime::JoinHandle<()>,
}

impl ObsAutomationService {
    pub fn new(
        session_hub: Arc<ObsSessionHub>,
        assignment_started: Arc<AtomicBool>,
        rtmp_port: u16,
    ) -> Self {
        let (snapshot_tx, snapshot_rx) = watch::channel(MonitorFollowSnapshot::initial());
        Self {
            runtime: Mutex::new(None),
            sensor_ingress: Mutex::new(None),
            snapshot_tx,
            snapshot_rx: Mutex::new(snapshot_rx),
            session_hub,
            assignment_started,
            rtmp_port,
        }
    }

    pub fn start(&self, app: tauri::AppHandle) {
        let Ok(mut runtime) = self.runtime.lock() else {
            tracing::error!(target: "retakeforge::obs", "monitor-follow runtime lock poisoned");
            return;
        };
        if runtime.is_some() {
            return;
        }

        let started_at = tokio::time::Instant::now();
        let (commands, receiver) = mpsc::channel(MAILBOX_CAPACITY);
        let (sensor_ingress, sensor_lifecycle, sensor_observations) =
            SensorIngress::channel(started_at, SENSOR_LIFECYCLE_CAPACITY);
        let actor = MonitorFollowActor::new(
            receiver,
            sensor_lifecycle,
            sensor_observations,
            self.snapshot_tx.clone(),
            app,
            Arc::clone(&self.session_hub),
            Arc::clone(&self.assignment_started),
            self.rtmp_port,
            started_at,
        );
        let join = tauri::async_runtime::spawn(actor.run());
        if let Ok(mut ingress_slot) = self.sensor_ingress.lock() {
            *ingress_slot = Some(sensor_ingress);
        }
        *runtime = Some(ServiceRuntime { commands, join });
    }

    pub fn snapshot(&self) -> MonitorFollowSnapshot {
        self.snapshot_rx
            .lock()
            .map(|receiver| receiver.borrow().clone())
            .unwrap_or_else(|_| MonitorFollowSnapshot::initial())
    }

    pub fn subscribe(&self) -> watch::Receiver<MonitorFollowSnapshot> {
        self.snapshot_tx.subscribe()
    }

    pub fn mutation_gate(&self) -> Arc<tokio::sync::Mutex<()>> {
        self.session_hub.mutation_gate()
    }

    pub(crate) fn sensor_ingress(&self) -> Result<SensorIngress, String> {
        self.sensor_ingress
            .lock()
            .map_err(|_| "Monitor-follow sensor ingress lock is unavailable.".to_string())?
            .clone()
            .ok_or_else(|| "Monitor-follow service has not started.".to_string())
    }

    pub async fn set_monitor_switching_allowed(
        &self,
        allowed: bool,
        password: Option<String>,
    ) -> Result<MonitorFollowSnapshot, String> {
        let (reply, response) = oneshot::channel();
        self.send(ServiceCommand::SetPermit {
            allowed,
            password: normalize_password(password),
            reply,
        })
        .await?;
        response
            .await
            .map_err(|_| "Monitor-follow service stopped before it answered.".to_string())?
    }

    pub async fn remember_password(&self, password: Option<String>) -> Result<(), String> {
        self.send(ServiceCommand::RememberPassword(normalize_password(
            password,
        )))
        .await
    }

    pub async fn resume(&self) -> Result<MonitorFollowSnapshot, String> {
        let (reply, response) = oneshot::channel();
        self.send(ServiceCommand::Resume { reply }).await?;
        response
            .await
            .map_err(|_| "Monitor-follow service stopped before it answered.".to_string())?
    }

    pub async fn external_mutation_started(&self) -> Result<(), String> {
        self.send(ServiceCommand::ExternalMutationStarted).await
    }

    /// Recording began or ended. The message carries no value: it can arrive late, and only the flag
    /// says what is true by then.
    pub async fn assignment_changed(&self) -> Result<(), String> {
        self.send(ServiceCommand::AssignmentChanged).await
    }

    pub async fn obs_recording_changed(&self, active: bool) -> Result<(), String> {
        self.send(ServiceCommand::ObsRecordingChanged(active)).await
    }

    pub async fn obs_state_invalidated(&self) -> Result<(), String> {
        self.send(ServiceCommand::ObsStateInvalidated).await
    }

    pub async fn set_platform_sensor_available(&self, available: bool) -> Result<(), String> {
        self.send(ServiceCommand::PlatformSensorAvailable(available))
            .await
    }

    pub async fn invalidate_topology(&self) -> Result<(), String> {
        self.send(ServiceCommand::InvalidateTopology).await
    }

    pub async fn setup_evidence(&self) -> Result<Option<ObsSetupEvidence>, String> {
        let (reply, response) = oneshot::channel();
        self.send(ServiceCommand::GetSetupEvidence { reply })
            .await?;
        response
            .await
            .map_err(|_| "Monitor-follow service stopped before it answered.".to_string())
    }

    pub(crate) async fn create_monitor_scenes(
        &self,
        scene_collection_identity: String,
        scene_names: Vec<String>,
    ) -> Result<MonitorSceneCreationResult, String> {
        let (reply, response) = oneshot::channel();
        self.send(ServiceCommand::CreateMonitorScenes {
            scene_collection_identity,
            scene_names,
            reply,
        })
        .await?;
        response.await.map_err(|_| {
            "Monitor-follow service stopped before scene creation completed.".to_string()
        })?
    }

    pub(crate) async fn verify_topology(
        &self,
        request: TopologyVerificationRequest,
    ) -> Result<MonitorFollowSnapshot, String> {
        let (reply, response) = oneshot::channel();
        self.send(ServiceCommand::VerifyTopology { request, reply })
            .await?;
        response
            .await
            .map_err(|_| "Monitor-follow service stopped before it answered.".to_string())?
    }

    pub async fn shutdown(&self) {
        if let Ok(mut ingress) = self.sensor_ingress.lock() {
            *ingress = None;
        }
        let runtime = self.runtime.lock().ok().and_then(|mut slot| slot.take());
        if let Some(runtime) = runtime {
            drop(runtime.commands);
            let _ = runtime.join.await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn submit_controller_input(
        &self,
        input: ControllerInput,
    ) -> Result<(), String> {
        self.send(ServiceCommand::ControllerInput(input)).await
    }

    async fn send(&self, command: ServiceCommand) -> Result<(), String> {
        let sender = self
            .runtime
            .lock()
            .map_err(|_| "Monitor-follow service lock is unavailable.".to_string())?
            .as_ref()
            .map(|runtime| runtime.commands.clone())
            .ok_or_else(|| "Monitor-follow service has not started.".to_string())?;
        send_service_command(&sender, command).await
    }
}

async fn send_service_command(
    sender: &mpsc::Sender<ServiceCommand>,
    command: ServiceCommand,
) -> Result<(), String> {
    sender
        .send(command)
        .await
        .map_err(|_| "Monitor-follow service is not running.".to_string())
}

impl Drop for ObsAutomationService {
    fn drop(&mut self) {
        if let Ok(mut ingress) = self.sensor_ingress.lock() {
            *ingress = None;
        }
        if let Ok(mut runtime) = self.runtime.lock() {
            if let Some(runtime) = runtime.take() {
                runtime.join.abort();
            }
        }
    }
}

#[tauri::command]
pub fn obs_automation_state(state: tauri::State<'_, crate::AppState>) -> MonitorFollowSnapshot {
    state.obs_automation.snapshot()
}

#[tauri::command]
pub async fn obs_automation_set_monitor_switching_allowed(
    state: tauri::State<'_, crate::AppState>,
    allowed: bool,
    password: Option<String>,
) -> Result<MonitorFollowSnapshot, String> {
    state
        .obs_automation
        .set_monitor_switching_allowed(allowed, password)
        .await
}

#[tauri::command]
pub async fn obs_automation_resume_follow(
    state: tauri::State<'_, crate::AppState>,
) -> Result<MonitorFollowSnapshot, String> {
    state.obs_automation.resume().await
}

fn normalize_password(password: Option<String>) -> Option<String> {
    // The hub authenticates the exact supplied bytes, including whitespace.
    password.filter(|value| !value.is_empty())
}

enum ServiceCommand {
    SetPermit {
        allowed: bool,
        password: Option<String>,
        reply: oneshot::Sender<Result<MonitorFollowSnapshot, String>>,
    },
    RememberPassword(Option<String>),
    Resume {
        reply: oneshot::Sender<Result<MonitorFollowSnapshot, String>>,
    },
    ExternalMutationStarted,
    AssignmentChanged,
    ObsRecordingChanged(bool),
    ObsStateInvalidated,
    PlatformSensorAvailable(bool),
    InvalidateTopology,
    GetSetupEvidence {
        reply: oneshot::Sender<Option<ObsSetupEvidence>>,
    },
    CreateMonitorScenes {
        scene_collection_identity: String,
        scene_names: Vec<String>,
        reply: oneshot::Sender<Result<MonitorSceneCreationResult, String>>,
    },
    VerifyTopology {
        request: TopologyVerificationRequest,
        reply: oneshot::Sender<Result<MonitorFollowSnapshot, String>>,
    },
    ControllerInput(ControllerInput),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConnectionAttemptGeneration(u64);

impl ConnectionAttemptGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    fn as_connection(self) -> ConnectionGeneration {
        ConnectionGeneration(self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReconciliationGeneration(u64);

impl ReconciliationGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SafetyRefreshGeneration(u64);

impl SafetyRefreshGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SceneMutationGeneration(u64);

impl SceneMutationGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

struct ConnectionCompletion {
    attempt_generation: ConnectionAttemptGeneration,
    result: Result<ConnectedObsSession<dyn ObsTransport>, String>,
}

struct ReconciliationCompletion {
    connection_generation: ConnectionGeneration,
    reconciliation_generation: ReconciliationGeneration,
    result: Result<ReconciliationSnapshot, String>,
}

struct SafetyRefreshCompletion {
    connection_generation: ConnectionGeneration,
    refresh_generation: SafetyRefreshGeneration,
    stream_safety: StreamSafety,
}

struct ActuationResult {
    token: ActuationToken,
    outcome: ActuationOutcome,
    safety: Option<SafetyState>,
}

struct SceneCreationCompletion {
    connection_generation: ConnectionGeneration,
    mutation_generation: SceneMutationGeneration,
    final_reconciliation: Option<ReconciliationSnapshot>,
    accepted_or_indeterminate: bool,
    result: MonitorSceneCreationResult,
    reply: oneshot::Sender<Result<MonitorSceneCreationResult, String>>,
}

#[derive(Debug)]
struct TaggedObsEvent {
    connection_generation: ConnectionGeneration,
    event: ObsSessionEvent,
}

type TaggedEventStream = Pin<Box<dyn Stream<Item = TaggedObsEvent> + Send>>;
type ConnectionAttemptFuture = Pin<Box<dyn Future<Output = ConnectionCompletion> + Send>>;
type ReconciliationFuture = Pin<Box<dyn Future<Output = ReconciliationCompletion> + Send>>;
type SafetyRefreshFuture = Pin<Box<dyn Future<Output = SafetyRefreshCompletion> + Send>>;
type ActuationFuture = Pin<Box<dyn Future<Output = ActuationResult> + Send>>;
type SceneCreationFuture = Pin<Box<dyn Future<Output = SceneCreationCompletion> + Send>>;

struct OwnedActuation {
    token: ActuationToken,
    future: ActuationFuture,
}

struct MonitorFollowActor {
    commands: mpsc::Receiver<ServiceCommand>,
    sensor_lifecycle: mpsc::Receiver<SensorIngressEvent>,
    sensor_lifecycle_open: bool,
    sensor_observations: watch::Receiver<Option<ReceiptStampedObservation>>,
    observation_lane_open: bool,
    snapshot_tx: watch::Sender<MonitorFollowSnapshot>,
    app: Option<tauri::AppHandle>,
    connector: Arc<dyn ObsConnector<dyn ObsTransport>>,
    session_hub: Arc<ObsSessionHub>,
    assignment_started: Arc<AtomicBool>,
    permit_allowed: Arc<AtomicBool>,
    authority_generation: Arc<AtomicU64>,
    scene_mutation_generation_shared: Arc<AtomicU64>,
    controller: Controller,
    safety: SafetyState,
    platform_sensor_available: bool,
    reconciled_evidence: Option<ObsSetupEvidence>,
    scene_creation_final_inventory: Option<BTreeSet<String>>,
    transport: Option<Arc<dyn ObsTransport>>,
    events: Option<TaggedEventStream>,
    connection_attempt: Option<ConnectionAttemptFuture>,
    reconciliation: Option<ReconciliationFuture>,
    safety_refresh: Option<SafetyRefreshFuture>,
    actuation: Option<OwnedActuation>,
    scene_creation: Option<SceneCreationFuture>,
    connection_requested: bool,
    connection_attempt_generation: ConnectionAttemptGeneration,
    active_connection_generation: Option<ConnectionGeneration>,
    reconciliation_generation: ReconciliationGeneration,
    safety_refresh_generation: SafetyRefreshGeneration,
    scene_mutation_generation: SceneMutationGeneration,
    collection_changing: bool,
    reconnect_at: Option<tokio::time::Instant>,
    reconcile_retry_at: Option<tokio::time::Instant>,
    reconcile_retry_count: u32,
    wake_at: Option<tokio::time::Instant>,
    started_at: tokio::time::Instant,
    obs_detail: Option<String>,
}

impl MonitorFollowActor {
    #[allow(clippy::too_many_arguments)]
    fn new(
        commands: mpsc::Receiver<ServiceCommand>,
        sensor_lifecycle: mpsc::Receiver<SensorIngressEvent>,
        sensor_observations: watch::Receiver<Option<ReceiptStampedObservation>>,
        snapshot_tx: watch::Sender<MonitorFollowSnapshot>,
        app: tauri::AppHandle,
        session_hub: Arc<ObsSessionHub>,
        assignment_started: Arc<AtomicBool>,
        rtmp_port: u16,
        started_at: tokio::time::Instant,
    ) -> Self {
        Self::with_connector(
            commands,
            sensor_lifecycle,
            sensor_observations,
            snapshot_tx,
            Some(app),
            Arc::new(ProductionObsConnector::new(
                Arc::clone(&session_hub),
                rtmp_port,
            )),
            session_hub,
            assignment_started,
            started_at,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_connector(
        commands: mpsc::Receiver<ServiceCommand>,
        sensor_lifecycle: mpsc::Receiver<SensorIngressEvent>,
        sensor_observations: watch::Receiver<Option<ReceiptStampedObservation>>,
        snapshot_tx: watch::Sender<MonitorFollowSnapshot>,
        app: Option<tauri::AppHandle>,
        connector: Arc<dyn ObsConnector<dyn ObsTransport>>,
        session_hub: Arc<ObsSessionHub>,
        assignment_started: Arc<AtomicBool>,
        started_at: tokio::time::Instant,
    ) -> Self {
        Self {
            commands,
            sensor_lifecycle,
            sensor_lifecycle_open: true,
            sensor_observations,
            observation_lane_open: true,
            snapshot_tx,
            app,
            connector,
            session_hub,
            assignment_started,
            permit_allowed: Arc::new(AtomicBool::new(false)),
            authority_generation: Arc::new(AtomicU64::new(1)),
            scene_mutation_generation_shared: Arc::new(AtomicU64::new(0)),
            controller: Controller::new(),
            safety: SafetyState::default(),
            platform_sensor_available: false,
            reconciled_evidence: None,
            scene_creation_final_inventory: None,
            transport: None,
            events: None,
            connection_attempt: None,
            reconciliation: None,
            safety_refresh: None,
            actuation: None,
            scene_creation: None,
            connection_requested: false,
            connection_attempt_generation: ConnectionAttemptGeneration(0),
            active_connection_generation: None,
            reconciliation_generation: ReconciliationGeneration(0),
            safety_refresh_generation: SafetyRefreshGeneration(0),
            scene_mutation_generation: SceneMutationGeneration(0),
            collection_changing: false,
            reconnect_at: None,
            reconcile_retry_at: None,
            reconcile_retry_count: 0,
            wake_at: None,
            started_at,
            obs_detail: Some("Monitor follow is off for this session.".to_string()),
        }
    }

    async fn run(mut self) {
        self.publish_snapshot();
        loop {
            let lifecycle_future =
                next_sensor_lifecycle(&mut self.sensor_lifecycle, self.sensor_lifecycle_open);
            let observation_future =
                next_observation(&mut self.sensor_observations, self.observation_lane_open);
            let connection_future = next_connection(&mut self.connection_attempt);
            let reconciliation_future = next_reconciliation(&mut self.reconciliation);
            let safety_future = next_safety_refresh(&mut self.safety_refresh);
            let event_future = next_event(&mut self.events);
            let actuation_future = next_actuation(&mut self.actuation);
            let scene_creation_future = next_scene_creation(&mut self.scene_creation);
            let reconnect_future = wait_until(self.reconnect_at);
            let reconcile_retry_future = wait_until(self.reconcile_retry_at);
            let wake_future = wait_until(self.wake_at);

            tokio::select! {
                biased;
                command = self.commands.recv() => {
                    let Some(command) = command else { break; };
                    self.handle_command(command);
                }
                lifecycle = lifecycle_future => {
                    match lifecycle {
                        Some(lifecycle) => self.handle_sensor_lifecycle(lifecycle),
                        None => self.sensor_lifecycle_open = false,
                    }
                }
                event = event_future => {
                    match event {
                        Some(event) => self.handle_event(event),
                        None => {
                            if let Some(generation) = self.active_connection_generation {
                                self.connection_lost(generation, "OBS event stream ended.");
                            }
                        }
                    }
                }
                result = actuation_future => {
                    self.actuation = None;
                    self.handle_actuation_result(result);
                }
                completion = scene_creation_future => {
                    self.scene_creation = None;
                    self.handle_scene_creation_completion(completion);
                }
                completion = connection_future => {
                    self.connection_attempt = None;
                    self.handle_connection_completion(completion);
                }
                completion = reconciliation_future => {
                    self.reconciliation = None;
                    self.handle_reconciliation_completion(completion);
                }
                completion = safety_future => {
                    self.safety_refresh = None;
                    self.handle_safety_refresh_completion(completion);
                }
                observation = observation_future => {
                    match observation {
                        Some(observation) => self.handle_sensor_observation(observation),
                        None => self.observation_lane_open = false,
                    }
                }
                _ = reconnect_future => {
                    self.reconnect_at = None;
                    self.schedule_connection_attempt();
                }
                _ = reconcile_retry_future => {
                    self.reconcile_retry_at = None;
                    self.start_reconciliation();
                }
                _ = wake_future => {
                    self.wake_at = None;
                    let effects = self.controller.transition(self.now(), ControllerInput::Tick);
                    self.apply_effects(effects);
                }
            }
        }

        self.transport = None;
        self.events = None;
        self.connection_attempt = None;
        self.reconciliation = None;
        self.safety_refresh = None;
        self.actuation = None;
        self.invalidate_scene_creation_generation();
        self.scene_creation = None;
        tracing::info!(target: "retakeforge::obs", "monitor-follow service stopped");
    }

    fn handle_command(&mut self, command: ServiceCommand) {
        match command {
            ServiceCommand::SetPermit {
                allowed,
                password,
                reply,
            } => {
                if allowed && reply.is_closed() {
                    tracing::debug!(target: "retakeforge::obs", "discarded canceled monitor-follow permit-on request");
                    return;
                }
                if self.permit_allowed.load(SeqCst) != allowed {
                    self.invalidate_scene_creation_generation();
                }
                self.permit_allowed.store(allowed, SeqCst);
                let password_changed = self.update_password(password);
                self.connection_requested |= allowed;
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::PermitChanged(allowed));
                self.apply_effects(effects);
                if allowed
                    && (password_changed
                        || (self.transport.is_none() && self.connection_attempt.is_none()))
                {
                    self.schedule_connection_attempt();
                }
                let _ = reply.send(Ok(self.current_snapshot()));
            }
            ServiceCommand::RememberPassword(password) => {
                let password_changed = self.update_password(password);
                if password_changed {
                    self.invalidate_scene_creation_generation();
                }
                self.connection_requested = true;
                if password_changed
                    || (self.transport.is_none() && self.connection_attempt.is_none())
                {
                    self.schedule_connection_attempt();
                }
            }
            ServiceCommand::Resume { reply } => {
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::ResumeRequested);
                self.apply_effects(effects);
                let _ = reply.send(Ok(self.current_snapshot()));
            }
            ServiceCommand::ExternalMutationStarted => {
                self.invalidate_scene_creation_generation();
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::ExternalMutationStarted);
                self.apply_effects(effects);
                self.invalidate_and_reconcile(ControllerInput::ObsEvidenceInvalidated);
            }
            ServiceCommand::AssignmentChanged => {
                self.invalidate_scene_creation_generation();
                self.safety.assignment_active = self.assignment_started.load(SeqCst);
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::SafetyChanged(self.safety.clone()),
                );
                self.apply_effects(effects);
                self.restart_reconciliation_if_pending();
            }
            ServiceCommand::ObsRecordingChanged(active) => {
                if self.safety.obs_file_recording != active {
                    self.invalidate_scene_creation_generation();
                }
                self.safety.obs_file_recording = active;
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::SafetyChanged(self.safety.clone()),
                );
                self.apply_effects(effects);
                self.restart_reconciliation_if_pending();
            }
            ServiceCommand::ObsStateInvalidated => {
                self.invalidate_scene_creation_generation();
                self.invalidate_and_reconcile(ControllerInput::ObsEvidenceInvalidated);
            }
            ServiceCommand::PlatformSensorAvailable(available) => {
                self.platform_sensor_available = available;
                self.publish_snapshot();
            }
            ServiceCommand::InvalidateTopology => {
                self.invalidate_scene_creation_generation();
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::TopologyInvalidated);
                self.apply_effects(effects);
            }
            ServiceCommand::GetSetupEvidence { reply } => {
                let evidence = self
                    .scene_creation
                    .is_none()
                    .then(|| self.reconciled_evidence.clone())
                    .flatten();
                let _ = reply.send(evidence);
            }
            ServiceCommand::CreateMonitorScenes {
                scene_collection_identity,
                scene_names,
                reply,
            } => {
                self.start_scene_creation(scene_collection_identity, scene_names, reply);
            }
            ServiceCommand::VerifyTopology { request, reply } => {
                let _ = reply.send(self.verify_topology_request(request));
            }
            ServiceCommand::ControllerInput(input) => {
                let effects = self.controller.transition(self.now(), input);
                self.apply_effects(effects);
            }
        }
    }

    fn verify_topology_request(
        &mut self,
        request: TopologyVerificationRequest,
    ) -> Result<MonitorFollowSnapshot, String> {
        if self.scene_creation.is_some() {
            return Err("OBS monitor scenes are still being created. Wait for completion before verifying mappings.".to_string());
        }
        let evidence = self.reconciled_evidence.clone().ok_or_else(|| {
            "OBS scene evidence is not current. Wait for OBS to reconnect and try again."
                .to_string()
        })?;
        if request.outputs.is_empty() {
            return Err("Map every detected output before verifying.".to_string());
        }
        let available: std::collections::BTreeSet<_> =
            evidence.scene_names.iter().cloned().collect();
        let mut outputs = Vec::with_capacity(request.outputs.len());
        for output in request.outputs {
            if !available.contains(&output.scene_name) {
                return Err("A mapped OBS scene is no longer available.".to_string());
            }
            outputs.push((
                output.output_id,
                AuthorizedOutput::new(output.scene_name, output.logical_bounds)
                    .map_err(str::to_string)?,
            ));
        }
        let authorization = TopologyAuthorization::new(
            request.fingerprint,
            request.revision,
            evidence.scene_collection_identity,
            outputs,
        )
        .map_err(str::to_string)?;
        let effects = self
            .controller
            .transition(self.now(), ControllerInput::TopologyVerified(authorization));
        self.apply_effects(effects);
        Ok(self.current_snapshot())
    }

    fn start_scene_creation(
        &mut self,
        scene_collection_identity: String,
        scene_names: Vec<String>,
        reply: oneshot::Sender<Result<MonitorSceneCreationResult, String>>,
    ) {
        if reply.is_closed() {
            tracing::debug!(target: "retakeforge::obs", "discarded canceled monitor-scene creation request");
            return;
        }
        let reject = |reply: oneshot::Sender<Result<MonitorSceneCreationResult, String>>,
                      detail: &str| {
            let _ = reply.send(Err(detail.to_string()));
        };
        if scene_names.is_empty() || scene_names.len() > MAX_SCENE_CREATION_BATCH {
            reject(
                reply,
                "The monitor-scene creation batch has an invalid size.",
            );
            return;
        }
        let mut unique = std::collections::BTreeSet::new();
        if scene_names
            .iter()
            .any(|name| name.is_empty() || name.trim() != name || !unique.insert(name.clone()))
        {
            reject(
                reply,
                "The monitor-scene creation request contains an invalid or duplicate exact name.",
            );
            return;
        }
        if self.scene_creation.is_some() {
            reject(reply, "OBS monitor scenes are already being created.");
            return;
        }
        if self.actuation.is_some() {
            reject(
                reply,
                "Wait for the current OBS scene operation to finish before creating scenes.",
            );
            return;
        }
        if self.permit_allowed.load(SeqCst) {
            reject(
                reply,
                "Turn off Allow monitor switching before creating OBS scenes.",
            );
            return;
        }
        if self.assignment_started.load(SeqCst) || self.safety.assignment_active {
            reject(
                reply,
                "Stop the current RetakeForge assignment before creating OBS scenes.",
            );
            return;
        }
        if self.safety.obs_file_recording {
            reject(reply, "Stop OBS recording before creating OBS scenes.");
            return;
        }
        if self.collection_changing {
            reject(
                reply,
                "Wait for OBS to finish changing scene collections, then refresh.",
            );
            return;
        }
        let Some(evidence) = self.reconciled_evidence.as_ref() else {
            reject(
                reply,
                "OBS scene evidence is not current. Refresh setup and try again.",
            );
            return;
        };
        if evidence.scene_collection_identity != scene_collection_identity {
            reject(
                reply,
                "The OBS scene collection changed. Refresh the preview and try again.",
            );
            return;
        }
        let (Some(connection_generation), Some(transport)) = (
            self.active_connection_generation,
            self.transport.as_ref().cloned(),
        ) else {
            reject(reply, "OBS is not connected.");
            return;
        };

        self.scene_mutation_generation = self.scene_mutation_generation.next();
        let mutation_generation = self.scene_mutation_generation;
        self.scene_mutation_generation_shared
            .store(mutation_generation.0, SeqCst);
        self.reconciliation_generation = self.reconciliation_generation.next();
        self.reconciliation = None;
        self.reconcile_retry_at = None;
        self.scene_creation_final_inventory = None;
        self.obs_detail = Some("Creating empty OBS monitor scenes.".to_string());
        self.scene_creation = Some(Box::pin(create_monitor_scenes_batch(
            transport,
            self.session_hub.mutation_gate(),
            Arc::clone(&self.assignment_started),
            Arc::clone(&self.permit_allowed),
            Arc::clone(&self.scene_mutation_generation_shared),
            connection_generation,
            mutation_generation,
            scene_collection_identity,
            scene_names,
            reply,
        )));
        self.publish_snapshot();
    }

    fn handle_sensor_lifecycle(&mut self, event: SensorIngressEvent) {
        if matches!(
            &event,
            SensorIngressEvent::SessionStarted { .. }
                | SensorIngressEvent::Unavailable { .. }
                | SensorIngressEvent::TopologyInvalidated
        ) {
            self.invalidate_scene_creation_generation();
        }
        let now = self.now();
        let (received_at, input) = event.into_controller_input();
        let effects = self
            .controller
            .transition(received_at.unwrap_or(now), input);
        self.apply_effects(effects);
        if received_at.is_some_and(|received_at| received_at < now) {
            let effects = self.controller.transition(now, ControllerInput::Tick);
            self.apply_effects(effects);
        }
    }

    fn handle_sensor_observation(&mut self, observation: ReceiptStampedObservation) {
        let effects = self
            .controller
            .transition(self.now(), ControllerInput::SensorObserved(observation));
        self.apply_effects(effects);
    }

    fn handle_event(&mut self, tagged: TaggedObsEvent) {
        if self.active_connection_generation != Some(tagged.connection_generation) {
            return;
        }
        match tagged.event {
            ObsSessionEvent::CurrentProgramSceneChanged(scene) => {
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::SceneObserved {
                        connection_generation: tagged.connection_generation,
                        scene,
                    },
                );
                self.apply_effects(effects);
            }
            ObsSessionEvent::SceneInventoryChanged(mutation) => {
                if let Some(final_inventory) = self.scene_creation_final_inventory.as_ref() {
                    let expected = match &mutation {
                        SceneInventoryMutation::Created { name } => final_inventory.contains(name),
                        SceneInventoryMutation::ListChanged { available_scenes } => {
                            available_scenes == final_inventory
                        }
                        SceneInventoryMutation::Removed { .. }
                        | SceneInventoryMutation::Renamed { .. } => false,
                    };
                    if expected {
                        return;
                    }
                    self.scene_creation_final_inventory = None;
                }
                if self.scene_creation.is_some()
                    && matches!(
                        &mutation,
                        SceneInventoryMutation::Created { .. }
                            | SceneInventoryMutation::ListChanged { .. }
                    )
                {
                    return;
                }
                if self.scene_creation.is_some() {
                    self.invalidate_scene_creation_generation();
                }
                let bound_resource_lost = match &mutation {
                    SceneInventoryMutation::Created { .. } => false,
                    SceneInventoryMutation::Removed { name } => {
                        self.controller.scene_name_is_authorized(name)
                    }
                    SceneInventoryMutation::Renamed { old_name, .. } => {
                        self.controller.scene_name_is_authorized(old_name)
                    }
                    SceneInventoryMutation::ListChanged { available_scenes } => self
                        .controller
                        .authorized_scene_missing_from(available_scenes),
                };
                let input = if bound_resource_lost {
                    ControllerInput::SceneBindingInvalidated
                } else {
                    ControllerInput::ObsEvidenceInvalidated
                };
                self.invalidate_and_reconcile(input);
            }
            ObsSessionEvent::SceneCollectionChanging { name: _ } => {
                self.invalidate_scene_creation_generation();
                tracing::info!(target: "retakeforge::obs", "OBS scene collection is changing; monitor follow reads are paused");
                self.collection_changing = true;
                self.reconciled_evidence = None;
                self.scene_creation_final_inventory = None;
                self.reconciliation_generation = self.reconciliation_generation.next();
                self.reconciliation = None;
                self.reconcile_retry_at = None;
                self.safety_refresh_generation = self.safety_refresh_generation.next();
                self.safety_refresh = None;
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::ObsEvidenceInvalidated);
                self.apply_effects(effects);
                self.cancel_actuation();
                self.obs_detail = Some("OBS is changing scene collections.".to_string());
                self.publish_snapshot();
            }
            ObsSessionEvent::SceneCollectionChanged(scene_collection_identity) => {
                self.invalidate_scene_creation_generation();
                self.collection_changing = false;
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::SceneCollectionChanged {
                        scene_collection_identity,
                    },
                );
                self.apply_effects(effects);
                self.start_reconciliation();
            }
            ObsSessionEvent::RecordStateChanged { active, .. } => {
                if self.safety.obs_file_recording != active {
                    self.invalidate_scene_creation_generation();
                }
                self.safety.obs_file_recording = active;
                self.safety.assignment_active = self.assignment_started.load(SeqCst);
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::SafetyChanged(self.safety.clone()),
                );
                self.apply_effects(effects);
                self.restart_reconciliation_if_pending();
            }
            ObsSessionEvent::StreamStateChanged { active, .. } => {
                self.safety.assignment_active = self.assignment_started.load(SeqCst);
                self.restart_reconciliation_if_pending();
                if active {
                    self.start_stream_safety_refresh();
                } else {
                    self.safety_refresh_generation = self.safety_refresh_generation.next();
                    self.safety_refresh = None;
                    self.safety.stream = StreamSafety::Inactive;
                    let effects = self.controller.transition(
                        self.now(),
                        ControllerInput::SafetyChanged(self.safety.clone()),
                    );
                    self.apply_effects(effects);
                }
            }
            ObsSessionEvent::ProfileChanging { name: _ } => {
                tracing::info!(target: "retakeforge::obs", "OBS profile is changing; monitor-follow evidence is invalidated");
                self.invalidate_and_reconcile(ControllerInput::ObsEvidenceInvalidated);
            }
            ObsSessionEvent::ProfileChanged { .. } => {
                self.invalidate_and_reconcile(ControllerInput::ObsEvidenceInvalidated);
            }
            ObsSessionEvent::ProfileListChanged { .. }
            | ObsSessionEvent::SceneCollectionListChanged { .. } => {}
            ObsSessionEvent::Disconnected => {
                self.connection_lost(tagged.connection_generation, "OBS disconnected.");
            }
            ObsSessionEvent::Other => {}
        }
    }

    fn schedule_connection_attempt(&mut self) {
        if !self.connection_requested {
            return;
        }
        self.connection_attempt_generation = self.connection_attempt_generation.next();
        let attempt_generation = self.connection_attempt_generation;
        let future: ConnectFuture<dyn ObsTransport> = self.connector.connect();
        self.connection_attempt = Some(Box::pin(async move {
            ConnectionCompletion {
                attempt_generation,
                result: future.await,
            }
        }));
        self.reconnect_at = None;
        if self.transport.is_none() {
            self.obs_detail = Some("Connecting to OBS.".to_string());
        } else {
            self.obs_detail = Some("Refreshing the OBS connection.".to_string());
        }
        self.publish_snapshot();
    }

    fn handle_connection_completion(&mut self, completion: ConnectionCompletion) {
        if completion.attempt_generation != self.connection_attempt_generation {
            return;
        }
        match completion.result {
            Ok(connected) => {
                self.invalidate_scene_creation_generation();
                if let Some(previous) = self.active_connection_generation {
                    let effects = self.controller.transition(
                        self.now(),
                        ControllerInput::ObsDisconnected {
                            connection_generation: previous,
                        },
                    );
                    self.apply_effects(effects);
                    self.cancel_actuation();
                }
                let connection_generation = completion.attempt_generation.as_connection();
                self.active_connection_generation = Some(connection_generation);
                self.transport = Some(connected.transport);
                self.events = Some(tag_event_stream(connected.events, connection_generation));
                self.collection_changing = false;
                self.reconnect_at = None;
                self.reconcile_retry_at = None;
                self.reconcile_retry_count = 0;
                self.obs_detail = Some("Reconciling OBS scenes and safety.".to_string());
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::ObsConnected {
                        connection_generation,
                    },
                );
                self.apply_effects(effects);
                self.start_reconciliation();
            }
            Err(detail) => {
                self.obs_detail = Some(detail);
                if self.transport.is_none() {
                    self.active_connection_generation = None;
                    self.events = None;
                    self.schedule_reconnect();
                }
                self.publish_snapshot();
            }
        }
    }

    fn restart_reconciliation_if_pending(&mut self) {
        if self.reconciliation.is_some() {
            self.reconciliation_generation = self.reconciliation_generation.next();
            self.reconciliation = None;
            self.start_reconciliation();
        }
    }

    fn invalidate_and_reconcile(&mut self, input: ControllerInput) {
        self.reconciled_evidence = None;
        self.scene_creation_final_inventory = None;
        let effects = self.controller.transition(self.now(), input);
        self.apply_effects(effects);
        self.start_reconciliation();
    }

    fn start_reconciliation(&mut self) {
        if self.scene_creation.is_some() {
            return;
        }
        self.reconciled_evidence = None;
        self.reconciliation_generation = self.reconciliation_generation.next();
        self.reconciliation = None;
        self.reconcile_retry_at = None;
        if self.collection_changing {
            return;
        }
        let (Some(connection_generation), Some(transport)) = (
            self.active_connection_generation,
            self.transport.as_ref().cloned(),
        ) else {
            return;
        };
        let reconciliation_generation = self.reconciliation_generation;
        let assignment_active = self.assignment_started.load(SeqCst);
        self.obs_detail = Some("Reconciling OBS scenes and safety.".to_string());
        self.reconciliation = Some(Box::pin(async move {
            ReconciliationCompletion {
                connection_generation,
                reconciliation_generation,
                result: transport.reconcile(assignment_active).await,
            }
        }));
        self.publish_snapshot();
    }

    fn handle_reconciliation_completion(&mut self, completion: ReconciliationCompletion) {
        if self.active_connection_generation != Some(completion.connection_generation)
            || self.reconciliation_generation != completion.reconciliation_generation
            || self.collection_changing
        {
            return;
        }
        match completion.result {
            Ok(mut reconciled) => {
                reconciled.safety.assignment_active = self.assignment_started.load(SeqCst);
                self.safety = reconciled.safety.clone();
                self.reconcile_retry_count = 0;
                self.reconcile_retry_at = None;
                self.obs_detail = None;
                self.reconciled_evidence = Some(ObsSetupEvidence {
                    scene_collection_identity: reconciled.scene_collection_identity.0.clone(),
                    scene_names: reconciled.available_scenes.iter().cloned().collect(),
                });
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::ObsReconciled {
                        connection_generation: completion.connection_generation,
                        scene_collection_identity: reconciled.scene_collection_identity,
                        current_scene: reconciled.current_scene,
                        available_scenes: reconciled.available_scenes,
                        safety: reconciled.safety,
                    },
                );
                self.apply_effects(effects);
                tracing::info!(target: "retakeforge::obs", generation = completion.connection_generation.0, "monitor-follow OBS session reconciled");
            }
            Err(detail) => {
                self.reconciled_evidence = None;
                self.obs_detail = Some(detail);
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::ObsEvidenceInvalidated);
                self.apply_effects(effects);
                self.schedule_reconcile_retry();
            }
        }
    }

    fn start_stream_safety_refresh(&mut self) {
        self.safety_refresh_generation = self.safety_refresh_generation.next();
        self.safety_refresh = None;
        let (Some(connection_generation), Some(transport)) = (
            self.active_connection_generation,
            self.transport.as_ref().cloned(),
        ) else {
            self.safety.stream = StreamSafety::Unknown;
            return;
        };
        let refresh_generation = self.safety_refresh_generation;
        self.safety.stream = StreamSafety::Unknown;
        let effects = self.controller.transition(
            self.now(),
            ControllerInput::SafetyChanged(self.safety.clone()),
        );
        self.apply_effects(effects);
        self.safety_refresh = Some(Box::pin(async move {
            SafetyRefreshCompletion {
                connection_generation,
                refresh_generation,
                stream_safety: transport.stream_safety().await,
            }
        }));
    }

    fn handle_safety_refresh_completion(&mut self, completion: SafetyRefreshCompletion) {
        if self.active_connection_generation != Some(completion.connection_generation)
            || self.safety_refresh_generation != completion.refresh_generation
        {
            return;
        }
        self.safety.assignment_active = self.assignment_started.load(SeqCst);
        self.safety.stream = completion.stream_safety;
        let effects = self.controller.transition(
            self.now(),
            ControllerInput::SafetyChanged(self.safety.clone()),
        );
        self.apply_effects(effects);
    }

    fn connection_lost(&mut self, generation: ConnectionGeneration, detail: &str) {
        if self.active_connection_generation != Some(generation) {
            return;
        }
        self.invalidate_scene_creation_generation();
        self.transport = None;
        self.events = None;
        self.active_connection_generation = None;
        self.reconciled_evidence = None;
        self.scene_creation_final_inventory = None;
        self.collection_changing = false;
        self.reconciliation_generation = self.reconciliation_generation.next();
        self.reconciliation = None;
        self.safety_refresh_generation = self.safety_refresh_generation.next();
        self.safety_refresh = None;
        self.reconcile_retry_at = None;
        self.obs_detail = Some(detail.to_string());
        let effects = self.controller.transition(
            self.now(),
            ControllerInput::ObsDisconnected {
                connection_generation: generation,
            },
        );
        self.apply_effects(effects);
        self.cancel_actuation();
        self.schedule_reconnect();
    }

    fn cancel_actuation(&mut self) {
        let Some(actuation) = self.actuation.take() else {
            return;
        };
        let effects = self.controller.transition(
            self.now(),
            ControllerInput::ActuationCompleted {
                token: actuation.token,
                outcome: ActuationOutcome::Indeterminate,
            },
        );
        self.apply_effects(effects);
    }

    fn invalidate_scene_creation_generation(&mut self) {
        self.scene_mutation_generation = self.scene_mutation_generation.next();
        self.scene_mutation_generation_shared
            .store(self.scene_mutation_generation.0, SeqCst);
    }

    fn handle_scene_creation_completion(&mut self, mut completion: SceneCreationCompletion) {
        if completion.accepted_or_indeterminate {
            let effects = self
                .controller
                .transition(self.now(), ControllerInput::TopologyInvalidated);
            self.apply_effects(effects);
        }

        let completion_is_current = self.active_connection_generation
            == Some(completion.connection_generation)
            && self.scene_mutation_generation == completion.mutation_generation
            && self.scene_mutation_generation_shared.load(SeqCst)
                == completion.mutation_generation.0
            && !self.collection_changing;
        let expected_collection = completion.result.scene_collection_identity.clone();
        let final_reconciliation = completion.final_reconciliation.take();
        if completion_is_current {
            if let Some(mut reconciled) = final_reconciliation
                .filter(|reconciled| reconciled.scene_collection_identity.0 == expected_collection)
            {
                reconciled.safety.assignment_active = self.assignment_started.load(SeqCst);
                self.safety = reconciled.safety.clone();
                self.reconcile_retry_count = 0;
                self.reconcile_retry_at = None;
                self.obs_detail = None;
                self.reconciled_evidence = Some(ObsSetupEvidence {
                    scene_collection_identity: reconciled.scene_collection_identity.0.clone(),
                    scene_names: reconciled.available_scenes.iter().cloned().collect(),
                });
                self.scene_creation_final_inventory = Some(reconciled.available_scenes.clone());
                let effects = self.controller.transition(
                    self.now(),
                    ControllerInput::ObsReconciled {
                        connection_generation: completion.connection_generation,
                        scene_collection_identity: reconciled.scene_collection_identity,
                        current_scene: reconciled.current_scene,
                        available_scenes: reconciled.available_scenes,
                        safety: reconciled.safety,
                    },
                );
                self.apply_effects(effects);
            } else {
                self.reconciled_evidence = None;
                self.scene_creation_final_inventory = None;
                self.obs_detail =
                    completion.result.detail.clone().or_else(|| {
                        Some("Refreshing OBS after monitor-scene creation.".to_string())
                    });
                let effects = self
                    .controller
                    .transition(self.now(), ControllerInput::ObsEvidenceInvalidated);
                self.apply_effects(effects);
                self.start_reconciliation();
            }
        } else {
            self.reconciled_evidence = None;
            self.scene_creation_final_inventory = None;
            self.obs_detail = completion
                .result
                .detail
                .clone()
                .or_else(|| Some("Refreshing OBS after monitor-scene creation.".to_string()));
            self.start_reconciliation();
        }
        self.publish_snapshot();
        let _ = completion.reply.send(Ok(completion.result));
    }

    fn schedule_reconnect(&mut self) {
        if self.connection_requested {
            self.reconnect_at = Some(tokio::time::Instant::now() + RECONNECT_DELAY);
        }
    }

    fn schedule_reconcile_retry(&mut self) {
        if self.transport.is_none() || self.collection_changing {
            return;
        }
        self.reconcile_retry_count = self.reconcile_retry_count.saturating_add(1);
        let shift = self.reconcile_retry_count.saturating_sub(1).min(4);
        let multiplier = 1u32 << shift;
        let delay = RECONCILE_RETRY_BASE
            .checked_mul(multiplier)
            .unwrap_or(RECONCILE_RETRY_MAX)
            .min(RECONCILE_RETRY_MAX);
        self.reconcile_retry_at = Some(tokio::time::Instant::now() + delay);
        self.publish_snapshot();
    }

    fn handle_actuation_result(&mut self, result: ActuationResult) {
        if let Some(safety) = result.safety {
            self.safety = safety.clone();
            let effects = self
                .controller
                .transition(self.now(), ControllerInput::SafetyChanged(safety));
            self.apply_effects(effects);
        }
        let effects = self.controller.transition(
            self.now(),
            ControllerInput::ActuationCompleted {
                token: result.token,
                outcome: result.outcome,
            },
        );
        self.apply_effects(effects);
    }

    fn apply_effects(&mut self, effects: Vec<ControllerEffect>) {
        for effect in effects {
            match effect {
                ControllerEffect::RequestSceneSwitch {
                    token,
                    target_scene_name,
                } => {
                    if self.actuation.is_some() {
                        tracing::error!(target: "retakeforge::obs", "controller emitted a second in-flight scene request");
                        continue;
                    }
                    if self.scene_creation.is_some()
                        || self.collection_changing
                        || self.active_connection_generation != Some(token.connection_generation)
                    {
                        let completion = self.controller.transition(
                            self.now(),
                            ControllerInput::ActuationCompleted {
                                token,
                                outcome: ActuationOutcome::NotSent,
                            },
                        );
                        self.apply_effects(completion);
                        continue;
                    }
                    let Some(transport) = self.transport.as_ref().cloned() else {
                        let completion = self.controller.transition(
                            self.now(),
                            ControllerInput::ActuationCompleted {
                                token,
                                outcome: ActuationOutcome::NotSent,
                            },
                        );
                        self.apply_effects(completion);
                        continue;
                    };
                    let future_token = token.clone();
                    self.actuation = Some(OwnedActuation {
                        token,
                        future: Box::pin(actuate_scene(
                            transport,
                            self.session_hub.mutation_gate(),
                            Arc::clone(&self.assignment_started),
                            Arc::clone(&self.authority_generation),
                            future_token,
                            target_scene_name,
                        )),
                    });
                }
                ControllerEffect::ScheduleWake { at } => {
                    let deadline = self.started_at + Duration::from_millis(at.0);
                    self.wake_at = Some(match self.wake_at {
                        Some(current) => current.min(deadline),
                        None => deadline,
                    });
                }
                ControllerEffect::CancelDesired {
                    through_authority_generation,
                } => {
                    self.authority_generation
                        .store(through_authority_generation.0, SeqCst);
                }
                ControllerEffect::PublishSnapshot => self.publish_snapshot(),
            }
        }
    }

    fn update_password(&mut self, password: Option<String>) -> bool {
        self.session_hub.remember_supplied(password)
    }

    fn now(&self) -> MonotonicTime {
        MonotonicTime(
            self.started_at
                .elapsed()
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
        )
    }

    fn current_snapshot(&self) -> MonitorFollowSnapshot {
        MonitorFollowSnapshot {
            controller: self.controller.snapshot(),
            obs_connected: self.transport.is_some(),
            obs_detail: self.obs_detail.clone(),
            assignment_active: self.safety.assignment_active,
            obs_file_recording: self.safety.obs_file_recording,
            stream_safety: self.safety.stream,
            platform_sensor_available: self.platform_sensor_available,
        }
    }

    fn publish_snapshot(&self) {
        let snapshot = self.current_snapshot();
        // Log named state transitions at debug level (`retakeforge::obs=debug`) so phase
        // and block reasons are inspectable when troubleshooting monitor follow.
        let changed = {
            let prev = self.snapshot_tx.borrow();
            if *prev == snapshot {
                false
            } else {
                tracing::debug!(
                    target: "retakeforge::obs",
                    phase = ?snapshot.controller.phase,
                    block_reason = ?snapshot.controller.block_reason,
                    "monitor-follow state changed"
                );
                true
            }
        };
        if !changed {
            return;
        }
        self.snapshot_tx.send_replace(snapshot.clone());
        if let Some(app) = self.app.as_ref() {
            if let Err(error) = app.emit(STATE_EVENT, &snapshot) {
                tracing::warn!(target: "retakeforge::obs", "monitor-follow state event failed: {error}");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn create_monitor_scenes_batch(
    transport: Arc<dyn ObsTransport>,
    mutation_gate: Arc<tokio::sync::Mutex<()>>,
    assignment_started: Arc<AtomicBool>,
    permit_allowed: Arc<AtomicBool>,
    mutation_generation_shared: Arc<AtomicU64>,
    connection_generation: ConnectionGeneration,
    mutation_generation: SceneMutationGeneration,
    scene_collection_identity: String,
    scene_names: Vec<String>,
    reply: oneshot::Sender<Result<MonitorSceneCreationResult, String>>,
) -> SceneCreationCompletion {
    let mut items = scene_names
        .iter()
        .map(|scene_name| MonitorSceneCreationItemResult {
            scene_name: scene_name.clone(),
            status: MonitorSceneCreationItemStatus::NotAttempted,
            detail: None,
        })
        .collect::<Vec<_>>();
    let mut initial_program_scene = None;
    let mut detail = None;

    let generation_is_current = || {
        mutation_generation_shared.load(SeqCst) == mutation_generation.0
            && !permit_allowed.load(SeqCst)
            && !assignment_started.load(SeqCst)
    };

    let _gate = mutation_gate.lock().await;
    let mut can_create = generation_is_current();
    if !can_create {
        detail = Some(
            "Monitor-scene creation stopped because runtime authority or assignment state changed."
                .to_string(),
        );
    }

    if can_create {
        match transport.reconcile(assignment_started.load(SeqCst)).await {
            Ok(preflight) => {
                initial_program_scene = Some(preflight.current_scene.clone());
                if !generation_is_current() {
                    can_create = false;
                    detail = Some(
                        "Monitor-scene creation stopped because runtime authority or assignment state changed."
                            .to_string(),
                    );
                } else if preflight.scene_collection_identity.0 != scene_collection_identity {
                    can_create = false;
                    detail = Some(
                        "The OBS scene collection changed before creation began. Refresh the preview."
                            .to_string(),
                    );
                } else if preflight.safety.assignment_active || preflight.safety.obs_file_recording
                {
                    can_create = false;
                    detail = Some(
                        "Stop the RetakeForge assignment and OBS recording before creating scenes."
                            .to_string(),
                    );
                } else {
                    let mut collision_found = false;
                    for (item, scene_name) in items.iter_mut().zip(scene_names.iter()) {
                        if preflight.available_scenes.contains(scene_name) {
                            collision_found = true;
                            item.status = MonitorSceneCreationItemStatus::Collision;
                            item.detail = Some(
                                "This exact name became occupied before creation began."
                                    .to_string(),
                            );
                        }
                    }
                    if collision_found {
                        can_create = false;
                        detail = Some(
                            "At least one confirmed exact name is now occupied. No scenes were created."
                                .to_string(),
                        );
                    }
                }
            }
            Err(_) => {
                can_create = false;
                detail =
                    Some("OBS preflight read-back failed. No scenes were created.".to_string());
            }
        }
    }

    if can_create {
        for index in 0..scene_names.len() {
            if !generation_is_current() {
                detail = Some(
                    "Monitor-scene creation stopped because runtime authority or assignment state changed."
                        .to_string(),
                );
                break;
            }

            let fresh = match transport.reconcile(assignment_started.load(SeqCst)).await {
                Ok(fresh) => fresh,
                Err(_) => {
                    items[index].status = MonitorSceneCreationItemStatus::Failed;
                    items[index].detail =
                        Some("OBS safety and inventory read-back failed.".to_string());
                    detail = Some(
                        "The batch stopped before the next scene creation request.".to_string(),
                    );
                    break;
                }
            };
            if !generation_is_current() {
                detail = Some(
                    "Monitor-scene creation stopped because runtime authority or assignment state changed."
                        .to_string(),
                );
                break;
            }
            if fresh.scene_collection_identity.0 != scene_collection_identity {
                items[index].status = MonitorSceneCreationItemStatus::Failed;
                items[index].detail = Some("The OBS scene collection changed.".to_string());
                detail = Some("The batch stopped after the OBS collection changed.".to_string());
                break;
            }
            if fresh.safety.assignment_active || fresh.safety.obs_file_recording {
                items[index].status = MonitorSceneCreationItemStatus::Failed;
                items[index].detail =
                    Some("A RetakeForge assignment or OBS recording became active.".to_string());
                detail = Some("The batch stopped after recording state changed.".to_string());
                break;
            }
            let collision = scene_names[index..]
                .iter()
                .position(|scene_name| fresh.available_scenes.contains(scene_name));
            if let Some(relative_index) = collision {
                let collision_index = index + relative_index;
                items[collision_index].status = MonitorSceneCreationItemStatus::Collision;
                items[collision_index].detail =
                    Some("This exact name became occupied before its request.".to_string());
                detail = Some(
                    "The batch stopped because a confirmed exact name became occupied.".to_string(),
                );
                break;
            }

            match transport.create_scene(&scene_names[index]).await {
                CreateAttempt::Accepted => {
                    items[index].status = MonitorSceneCreationItemStatus::Created;
                    if !generation_is_current() {
                        detail = Some(
                            "The scene was created, then runtime or OBS state changed. Remaining scenes were not attempted."
                                .to_string(),
                        );
                        break;
                    }
                }
                CreateAttempt::Rejected(CreateRejection::Collision) => {
                    items[index].status = MonitorSceneCreationItemStatus::Collision;
                    items[index].detail =
                        Some("OBS reported that this exact name is already in use.".to_string());
                    detail = Some("The batch stopped on an OBS name collision.".to_string());
                    break;
                }
                CreateAttempt::Rejected(CreateRejection::Other) => {
                    items[index].status = MonitorSceneCreationItemStatus::Failed;
                    items[index].detail =
                        Some("OBS rejected the scene creation request.".to_string());
                    detail = Some("The batch stopped after an OBS rejection.".to_string());
                    break;
                }
                CreateAttempt::Indeterminate => {
                    items[index].status = MonitorSceneCreationItemStatus::Indeterminate;
                    items[index].detail = Some(
                        "OBS may have created this scene. Refresh before trying again.".to_string(),
                    );
                    detail =
                        Some("The batch stopped after an indeterminate OBS response.".to_string());
                    break;
                }
            }
        }
    }

    if detail.is_some() {
        for item in &mut items {
            if item.status == MonitorSceneCreationItemStatus::NotAttempted && item.detail.is_none()
            {
                item.detail = Some("Not attempted after the batch stopped.".to_string());
            }
        }
    }

    let final_reconciliation = transport
        .reconcile(assignment_started.load(SeqCst))
        .await
        .ok();
    let program_scene_preservation = match (
        initial_program_scene.as_ref(),
        final_reconciliation.as_ref(),
    ) {
        (Some(before), Some(after)) if before == &after.current_scene => {
            ProgramScenePreservation::Preserved
        }
        (Some(_), Some(_)) => ProgramScenePreservation::ChangedExternally,
        _ => ProgramScenePreservation::Unknown,
    };
    let final_evidence = final_reconciliation.as_ref().and_then(|reconciled| {
        (reconciled.scene_collection_identity.0 == scene_collection_identity).then(|| {
            ObsSetupEvidence {
                scene_collection_identity: reconciled.scene_collection_identity.0.clone(),
                scene_names: reconciled.available_scenes.iter().cloned().collect(),
            }
        })
    });
    if final_reconciliation.is_none() {
        detail = Some(match detail {
            Some(existing) => format!("{existing} Final OBS read-back also failed."),
            None => {
                "Final OBS read-back failed. Refresh before making another request.".to_string()
            }
        });
    }

    let accepted_or_indeterminate = items.iter().any(|item| {
        matches!(
            item.status,
            MonitorSceneCreationItemStatus::Created | MonitorSceneCreationItemStatus::Indeterminate
        )
    });
    let result = MonitorSceneCreationResult {
        scene_collection_identity,
        items,
        final_evidence,
        program_scene_preservation,
        detail,
    };
    SceneCreationCompletion {
        connection_generation,
        mutation_generation,
        final_reconciliation,
        accepted_or_indeterminate,
        result,
        reply,
    }
}

async fn actuate_scene(
    transport: Arc<dyn ObsTransport>,
    mutation_gate: Arc<tokio::sync::Mutex<()>>,
    assignment_started: Arc<AtomicBool>,
    authority_generation: Arc<AtomicU64>,
    token: ActuationToken,
    target_scene_name: String,
) -> ActuationResult {
    let _gate = mutation_gate.lock().await;
    if authority_generation.load(SeqCst) != token.authority_generation.0 {
        return ActuationResult {
            token,
            outcome: ActuationOutcome::NotSent,
            safety: None,
        };
    }
    let safety = match transport.safety(assignment_started.load(SeqCst)).await {
        Ok(safety) => safety,
        Err(_) => SafetyState {
            assignment_active: assignment_started.load(SeqCst),
            obs_file_recording: false,
            stream: StreamSafety::Unknown,
        },
    };
    if safety.assignment_active
        || safety.obs_file_recording
        || matches!(
            safety.stream,
            StreamSafety::External | StreamSafety::Unknown
        )
    {
        return ActuationResult {
            token,
            outcome: ActuationOutcome::NotSent,
            safety: Some(safety),
        };
    }

    let scenes = match transport.available_scenes().await {
        Ok(scenes) => scenes,
        Err(_) => {
            return ActuationResult {
                token,
                outcome: ActuationOutcome::NotSent,
                safety: Some(safety),
            };
        }
    };
    if !scenes.contains(&target_scene_name) {
        return ActuationResult {
            token,
            outcome: ActuationOutcome::NotSent,
            safety: Some(safety),
        };
    }

    let current = match transport.current_scene().await {
        Ok(current) => current,
        Err(_) => {
            return ActuationResult {
                token,
                outcome: ActuationOutcome::NotSent,
                safety: Some(safety),
            };
        }
    };
    if current.name == target_scene_name {
        return ActuationResult {
            token,
            outcome: ActuationOutcome::Verified {
                scene: current,
                event_observed: false,
            },
            safety: Some(safety),
        };
    }

    let mut verification_events = transport.events().ok();
    if authority_generation.load(SeqCst) != token.authority_generation.0 {
        return ActuationResult {
            token,
            outcome: ActuationOutcome::NotSent,
            safety: Some(safety),
        };
    }
    let set_attempt = transport.set_current_scene(&target_scene_name).await;

    let event_observed = match verification_events.as_mut() {
        Some(events) => tokio::time::timeout(EVENT_DEADLINE, async {
            while let Some(event) = events.next().await {
                match event {
                    ObsSessionEvent::CurrentProgramSceneChanged(scene)
                        if scene.name == target_scene_name =>
                    {
                        return true;
                    }
                    ObsSessionEvent::Disconnected => return false,
                    _ => {}
                }
            }
            false
        })
        .await
        .unwrap_or(false),
        None => false,
    };

    let readback = transport.current_scene().await;
    let outcome = match readback {
        Ok(readback) if readback.name == target_scene_name => match set_attempt {
            SetAttempt::Accepted => ActuationOutcome::Verified {
                scene: readback,
                event_observed,
            },
            SetAttempt::Indeterminate if event_observed => ActuationOutcome::Verified {
                scene: readback,
                event_observed: true,
            },
            SetAttempt::NotSent | SetAttempt::Indeterminate => ActuationOutcome::Indeterminate,
        },
        Ok(readback) => match set_attempt {
            SetAttempt::Accepted => ActuationOutcome::ObservedDifferent(readback),
            SetAttempt::NotSent => ActuationOutcome::NotSent,
            SetAttempt::Indeterminate => ActuationOutcome::Indeterminate,
        },
        Err(_) => match set_attempt {
            SetAttempt::NotSent => ActuationOutcome::NotSent,
            SetAttempt::Accepted | SetAttempt::Indeterminate => ActuationOutcome::Indeterminate,
        },
    };
    ActuationResult {
        token,
        outcome,
        safety: Some(safety),
    }
}

fn tag_event_stream(
    events: EventStream,
    connection_generation: ConnectionGeneration,
) -> TaggedEventStream {
    Box::pin(events.map(move |event| TaggedObsEvent {
        connection_generation,
        event,
    }))
}

async fn next_sensor_lifecycle(
    lifecycle: &mut mpsc::Receiver<SensorIngressEvent>,
    open: bool,
) -> Option<SensorIngressEvent> {
    if open {
        lifecycle.recv().await
    } else {
        pending().await
    }
}

async fn next_observation(
    observations: &mut watch::Receiver<Option<ReceiptStampedObservation>>,
    open: bool,
) -> Option<ReceiptStampedObservation> {
    if !open {
        return pending().await;
    }
    if observations.changed().await.is_err() {
        return None;
    }
    observations.borrow_and_update().clone()
}

async fn next_connection(connection: &mut Option<ConnectionAttemptFuture>) -> ConnectionCompletion {
    match connection.as_mut() {
        Some(connection) => connection.await,
        None => pending().await,
    }
}

async fn next_reconciliation(
    reconciliation: &mut Option<ReconciliationFuture>,
) -> ReconciliationCompletion {
    match reconciliation.as_mut() {
        Some(reconciliation) => reconciliation.await,
        None => pending().await,
    }
}

async fn next_safety_refresh(refresh: &mut Option<SafetyRefreshFuture>) -> SafetyRefreshCompletion {
    match refresh.as_mut() {
        Some(refresh) => refresh.await,
        None => pending().await,
    }
}

async fn next_event(events: &mut Option<TaggedEventStream>) -> Option<TaggedObsEvent> {
    match events.as_mut() {
        Some(events) => events.next().await,
        None => pending().await,
    }
}

async fn next_actuation(actuation: &mut Option<OwnedActuation>) -> ActuationResult {
    match actuation.as_mut() {
        Some(actuation) => actuation.future.as_mut().await,
        None => pending().await,
    }
}

async fn next_scene_creation(
    scene_creation: &mut Option<SceneCreationFuture>,
) -> SceneCreationCompletion {
    match scene_creation.as_mut() {
        Some(scene_creation) => scene_creation.as_mut().await,
        None => pending().await,
    }
}

async fn wait_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, VecDeque};
    use tokio::sync::{broadcast, Notify};

    #[test]
    fn snapshot_wire_shape_is_flat_camel_case() {
        let value = serde_json::to_value(MonitorFollowSnapshot::initial()).unwrap();
        assert_eq!(value["phase"], "off");
        assert_eq!(value["permitAllowed"], false);
        assert_eq!(value["topologyAuthorized"], false);
        assert_eq!(value["obsConnected"], false);
        assert_eq!(value["platformSensorAvailable"], false);
        assert!(value.get("controller").is_none());
    }

    #[test]
    fn monitor_follow_preserves_exact_password_like_other_obs_clients() {
        let hub = ObsSessionHub::new();
        for password in [
            None,
            Some(""),
            Some("   "),
            Some(" secret "),
            Some("secret"),
        ] {
            let input = password.map(str::to_owned);
            let supplied = hub.supplied_credentials(input.clone());
            let normalized = normalize_password(input);
            assert_eq!(normalized.as_deref(), password.filter(|s| !s.is_empty()));
            assert_eq!(normalized.as_deref(), supplied.as_deref());
        }
    }

    #[tokio::test]
    async fn reliable_send_waits_for_capacity_and_reports_closed_service() {
        let (sender, mut receiver) = mpsc::channel(1);
        let (first_reply, _) = oneshot::channel();
        sender
            .send(ServiceCommand::Resume { reply: first_reply })
            .await
            .unwrap();

        let (second_reply, _) = oneshot::channel();
        let sender_clone = sender.clone();
        let blocked = tokio::spawn(async move {
            send_service_command(
                &sender_clone,
                ServiceCommand::Resume {
                    reply: second_reply,
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        assert!(!blocked.is_finished());
        receiver.recv().await.unwrap();
        assert!(blocked.await.unwrap().is_ok());
        drop(receiver);
        let (closed_reply, _) = oneshot::channel();
        let error = send_service_command(
            &sender,
            ServiceCommand::Resume {
                reply: closed_reply,
            },
        )
        .await
        .unwrap_err();
        assert!(error.contains("not running"));
    }

    #[tokio::test(start_paused = true)]
    async fn setup_evidence_requires_current_reconciliation() {
        let harness = ActorHarness::new([], [None]).await;
        assert_eq!(harness.setup_evidence().await, None);

        harness.connect_and_reconcile().await;
        let evidence = harness.setup_evidence().await.unwrap();
        assert_eq!(evidence.scene_collection_identity, "Collection A");
        assert_eq!(evidence.scene_names, vec!["Scene A", "Scene B", "Scene C"]);

        let reconciliation_block = Arc::new(Notify::new());
        harness
            .transport
            .set_reconcile_release(Some(Arc::clone(&reconciliation_block)));
        harness
            .transport
            .emit(ObsSessionEvent::SceneInventoryChanged(
                SceneInventoryMutation::Removed {
                    name: "Scene B".to_string(),
                },
            ));
        let mut invalidated = false;
        for _ in 0..10 {
            if harness.setup_evidence().await.is_none() {
                invalidated = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(invalidated);
    }

    #[tokio::test(start_paused = true)]
    async fn topology_verification_uses_current_obs_collection_and_inventory() {
        let harness = ActorHarness::new([], [None]).await;
        let error = harness
            .verify_topology(fake_verification_request("Scene B"))
            .await
            .unwrap_err();
        assert!(error.contains("not current"));

        harness.connect_and_reconcile().await;
        let snapshot = harness
            .verify_topology(fake_verification_request("Scene B"))
            .await
            .unwrap();
        assert_eq!(
            snapshot.controller.topology_revision,
            Some(TopologyRevision(1))
        );

        let error = harness
            .verify_topology(fake_verification_request("Missing Scene"))
            .await
            .unwrap_err();
        assert!(error.contains("no longer available"));
    }

    #[tokio::test(start_paused = true)]
    async fn platform_sensor_availability_is_service_owned() {
        let harness = ActorHarness::new([], [None]).await;
        assert!(!harness.snapshots.borrow().platform_sensor_available);
        harness
            .send(ServiceCommand::PlatformSensorAvailable(true))
            .await;
        assert!(harness.snapshots.borrow().platform_sensor_available);
        harness
            .send(ServiceCommand::PlatformSensorAvailable(false))
            .await;
        assert!(!harness.snapshots.borrow().platform_sensor_available);
    }

    #[tokio::test(start_paused = true)]
    async fn canceled_permit_on_request_never_applies_later() {
        let harness = ActorHarness::new([], [None]).await;
        let (reply, response) = oneshot::channel();
        drop(response);
        harness
            .send(ServiceCommand::SetPermit {
                allowed: true,
                password: Some("secret".to_string()),
                reply,
            })
            .await;
        assert!(!harness.snapshots.borrow().controller.permit_allowed);
        assert_eq!(harness.connector.calls.load(SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn monitor_scene_creation_is_sequential_read_back_and_program_scene_preserving() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let verified = harness
            .verify_topology(fake_verification_request("Scene B"))
            .await
            .unwrap();
        assert!(verified.controller.topology_authorized);
        harness.transport.set_create_scripts([
            FakeCreateScript::accepted("RetakeForge Monitor 1"),
            FakeCreateScript::accepted("RetakeForge Monitor 2"),
        ]);

        let result = harness
            .create_scenes(&["RetakeForge Monitor 1", "RetakeForge Monitor 2"])
            .await
            .unwrap();
        assert_eq!(
            result
                .items
                .iter()
                .map(|item| item.status)
                .collect::<Vec<_>>(),
            vec![
                MonitorSceneCreationItemStatus::Created,
                MonitorSceneCreationItemStatus::Created,
            ]
        );
        assert_eq!(
            result.program_scene_preservation,
            ProgramScenePreservation::Preserved
        );
        let evidence = result.final_evidence.unwrap();
        assert!(evidence
            .scene_names
            .contains(&"RetakeForge Monitor 1".to_string()));
        assert!(evidence
            .scene_names
            .contains(&"RetakeForge Monitor 2".to_string()));
        assert!(!harness.snapshots.borrow().controller.topology_authorized);
        assert!(harness.setup_evidence().await.is_some());
        let calls = harness.transport.calls();
        let creates = calls
            .iter()
            .filter(|call| call.starts_with("Create:"))
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            creates,
            vec![
                "Create:RetakeForge Monitor 1",
                "Create:RetakeForge Monitor 2"
            ]
        );
        assert!(calls.iter().all(|call| !call.starts_with("Set:")));
    }

    #[tokio::test(start_paused = true)]
    async fn monitor_scene_creation_refuses_permit_assignment_and_recording_before_mutation() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;

        let _ = harness.permit(true).await;
        assert!(harness
            .create_scenes(&["RetakeForge Monitor 1"])
            .await
            .unwrap_err()
            .contains("Allow monitor switching"));
        let _ = harness.permit(false).await;

        harness.assign(true).await;
        assert!(harness
            .create_scenes(&["RetakeForge Monitor 1"])
            .await
            .unwrap_err()
            .contains("assignment"));
        harness.assign(false).await;

        harness
            .send(ServiceCommand::ObsRecordingChanged(true))
            .await;
        assert!(harness
            .create_scenes(&["RetakeForge Monitor 1"])
            .await
            .unwrap_err()
            .contains("OBS recording"));
        assert!(harness
            .transport
            .calls()
            .iter()
            .all(|call| !call.starts_with("Create:")));
    }

    #[tokio::test(start_paused = true)]
    async fn preflight_name_collision_rejects_the_whole_batch_with_zero_creates() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        harness
            .transport
            .state
            .lock()
            .unwrap()
            .available_scenes
            .insert("RetakeForge Monitor 2".to_string());

        let result = harness
            .create_scenes(&["RetakeForge Monitor 1", "RetakeForge Monitor 2"])
            .await
            .unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::NotAttempted
        );
        assert_eq!(
            result.items[1].status,
            MonitorSceneCreationItemStatus::Collision
        );
        assert!(result.detail.unwrap().contains("No scenes were created"));
        assert!(harness
            .transport
            .calls()
            .iter()
            .all(|call| !call.starts_with("Create:")));
    }

    #[tokio::test(start_paused = true)]
    async fn partial_collision_stops_remaining_scene_requests_without_rollback() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        harness.transport.set_create_scripts([
            FakeCreateScript::accepted("RetakeForge Monitor 1"),
            FakeCreateScript::collision("RetakeForge Monitor 2"),
            FakeCreateScript::accepted("RetakeForge Monitor 3"),
        ]);

        let result = harness
            .create_scenes(&[
                "RetakeForge Monitor 1",
                "RetakeForge Monitor 2",
                "RetakeForge Monitor 3",
            ])
            .await
            .unwrap();
        assert_eq!(
            result
                .items
                .iter()
                .map(|item| item.status)
                .collect::<Vec<_>>(),
            vec![
                MonitorSceneCreationItemStatus::Created,
                MonitorSceneCreationItemStatus::Collision,
                MonitorSceneCreationItemStatus::NotAttempted,
            ]
        );
        let calls = harness.transport.calls();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("Create:"))
                .count(),
            2
        );
        assert!(calls.iter().all(|call| !call.starts_with("Set:")));
        assert!(result
            .final_evidence
            .unwrap()
            .scene_names
            .contains(&"RetakeForge Monitor 1".to_string()));
    }

    #[tokio::test(start_paused = true)]
    async fn indeterminate_create_is_never_retried_and_invalidates_topology() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        harness
            .verify_topology(fake_verification_request("Scene B"))
            .await
            .unwrap();
        harness.transport.set_create_scripts([
            FakeCreateScript::indeterminate("RetakeForge Monitor 1", true),
            FakeCreateScript::accepted("RetakeForge Monitor 2"),
        ]);

        let result = harness
            .create_scenes(&["RetakeForge Monitor 1", "RetakeForge Monitor 2"])
            .await
            .unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Indeterminate
        );
        assert_eq!(
            result.items[1].status,
            MonitorSceneCreationItemStatus::NotAttempted
        );
        assert_eq!(
            harness
                .transport
                .calls()
                .iter()
                .filter(|call| *call == "Create:RetakeForge Monitor 1")
                .count(),
            1
        );
        assert!(!harness.snapshots.borrow().controller.topology_authorized);
    }

    #[tokio::test(start_paused = true)]
    async fn definite_create_rejection_stops_the_batch_without_retry() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        harness.transport.set_create_scripts([
            FakeCreateScript::failed("RetakeForge Monitor 1"),
            FakeCreateScript::accepted("RetakeForge Monitor 2"),
        ]);

        let result = harness
            .create_scenes(&["RetakeForge Monitor 1", "RetakeForge Monitor 2"])
            .await
            .unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Failed
        );
        assert_eq!(
            result.items[1].status,
            MonitorSceneCreationItemStatus::NotAttempted
        );
        assert_eq!(
            harness
                .transport
                .calls()
                .iter()
                .filter(|call| call.starts_with("Create:"))
                .count(),
            1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn final_readback_failure_keeps_created_outcome_but_reports_unknown_evidence() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        harness
            .transport
            .set_create_scripts([FakeCreateScript::accepted("RetakeForge Monitor 1")]);
        harness.transport.fail_reconciliation_after(2);

        let result = harness
            .create_scenes(&["RetakeForge Monitor 1"])
            .await
            .unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Created
        );
        assert!(result.final_evidence.is_none());
        assert_eq!(
            result.program_scene_preservation,
            ProgramScenePreservation::Unknown
        );
        assert!(result.detail.unwrap().contains("Final OBS read-back"));
    }

    #[tokio::test(start_paused = true)]
    async fn recording_change_mid_batch_stops_later_requests_while_actor_stays_responsive() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let release = Arc::new(Notify::new());
        let mut first = FakeCreateScript::accepted("RetakeForge Monitor 1");
        first.release = Some(Arc::clone(&release));
        harness
            .transport
            .set_create_scripts([first, FakeCreateScript::accepted("RetakeForge Monitor 2")]);
        let (reply, response) = oneshot::channel();
        harness
            .send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: vec![
                    "RetakeForge Monitor 1".to_string(),
                    "RetakeForge Monitor 2".to_string(),
                ],
                reply,
            })
            .await;
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .any(|call| call == "Create:RetakeForge Monitor 1")
        })
        .await;
        assert!(harness.setup_evidence().await.is_none());

        let mut unsafe_state = fake_safe();
        unsafe_state.obs_file_recording = true;
        harness.transport.set_safety(unsafe_state);
        harness.transport.emit(ObsSessionEvent::RecordStateChanged {
            active: true,
            state: crate::obs_session::ObsOutputState::Started,
            path: None,
        });
        spin_until(|| harness.snapshots.borrow().obs_file_recording).await;
        release.notify_waiters();

        let result = response.await.unwrap().unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Created
        );
        assert_eq!(
            result.items[1].status,
            MonitorSceneCreationItemStatus::NotAttempted
        );
        assert_eq!(
            harness
                .transport
                .calls()
                .iter()
                .filter(|call| call.starts_with("Create:"))
                .count(),
            1
        );
    }

    #[tokio::test(start_paused = true)]
    async fn shared_mutation_gate_serializes_creation_without_blocking_the_actor_mailbox() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let gate = harness.gate.lock().await;
        let (reply, response) = oneshot::channel();
        harness
            .send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: vec!["RetakeForge Monitor 1".to_string()],
                reply,
            })
            .await;
        assert!(harness.setup_evidence().await.is_none());
        assert!(harness
            .transport
            .calls()
            .iter()
            .all(|call| !call.starts_with("Create:")));

        harness
            .send(ServiceCommand::PlatformSensorAvailable(true))
            .await;
        assert!(harness.snapshots.borrow().platform_sensor_available);
        drop(gate);
        let result = response.await.unwrap().unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Created
        );
    }

    #[tokio::test(start_paused = true)]
    async fn program_scene_change_is_reported_but_never_restored() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let release = Arc::new(Notify::new());
        let mut script = FakeCreateScript::accepted("RetakeForge Monitor 1");
        script.release = Some(Arc::clone(&release));
        harness.transport.set_create_scripts([script]);
        let (reply, response) = oneshot::channel();
        harness
            .send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: vec!["RetakeForge Monitor 1".to_string()],
                reply,
            })
            .await;
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .any(|call| call == "Create:RetakeForge Monitor 1")
        })
        .await;
        let changed = fake_scene("Scene B");
        harness.transport.state.lock().unwrap().current_scene = changed.clone();
        harness
            .transport
            .emit(ObsSessionEvent::CurrentProgramSceneChanged(changed));
        release.notify_waiters();

        let result = response.await.unwrap().unwrap();
        assert_eq!(
            result.program_scene_preservation,
            ProgramScenePreservation::ChangedExternally
        );
        assert!(harness
            .transport
            .calls()
            .iter()
            .all(|call| !call.starts_with("Set:")));
    }

    #[tokio::test(start_paused = true)]
    async fn collection_change_mid_batch_discards_stale_completion_and_refreshes_new_collection() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let release = Arc::new(Notify::new());
        let mut first = FakeCreateScript::accepted("RetakeForge Monitor 1");
        first.release = Some(Arc::clone(&release));
        harness
            .transport
            .set_create_scripts([first, FakeCreateScript::accepted("RetakeForge Monitor 2")]);
        let (reply, response) = oneshot::channel();
        harness
            .send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: vec![
                    "RetakeForge Monitor 1".to_string(),
                    "RetakeForge Monitor 2".to_string(),
                ],
                reply,
            })
            .await;
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .any(|call| call == "Create:RetakeForge Monitor 1")
        })
        .await;
        harness.transport.set_collection("Collection B");
        harness
            .transport
            .emit(ObsSessionEvent::SceneCollectionChanging {
                name: "Collection B".to_string(),
            });
        harness
            .transport
            .emit(ObsSessionEvent::SceneCollectionChanged(
                SceneCollectionIdentity::new("Collection B").unwrap(),
            ));
        release.notify_waiters();

        let result = response.await.unwrap().unwrap();
        assert_eq!(
            result.items[0].status,
            MonitorSceneCreationItemStatus::Created
        );
        assert_eq!(
            result.items[1].status,
            MonitorSceneCreationItemStatus::NotAttempted
        );
        assert!(result.final_evidence.is_none());
        spin_until(|| harness.snapshots.borrow().obs_detail.is_none()).await;
        assert_eq!(
            harness
                .setup_evidence()
                .await
                .unwrap()
                .scene_collection_identity,
            "Collection B"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drops_gate_blocked_scene_creation_without_late_request() {
        let harness = ActorHarness::new([], [None]).await;
        harness.connect_for_setup().await;
        let held = harness.gate.lock().await;
        let (reply, response) = oneshot::channel();
        harness
            .send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: vec!["RetakeForge Monitor 1".to_string()],
                reply,
            })
            .await;
        let ActorHarness {
            commands,
            task,
            transport,
            ..
        } = harness;
        drop(commands);
        task.await.unwrap();
        assert!(response.await.is_err());
        drop(held);
        tokio::task::yield_now().await;
        assert!(transport
            .calls()
            .iter()
            .all(|call| !call.starts_with("Create:")));
    }

    #[derive(Clone)]
    struct FakeSetScript {
        attempt: SetAttempt,
        final_scene: Option<String>,
        emit_scene: bool,
        release: Option<Arc<Notify>>,
    }

    impl FakeSetScript {
        fn accepted(scene: &str, emit_scene: bool) -> Self {
            Self {
                attempt: SetAttempt::Accepted,
                final_scene: Some(scene.to_string()),
                emit_scene,
                release: None,
            }
        }

        fn indeterminate(final_scene: Option<&str>, emit_scene: bool) -> Self {
            Self {
                attempt: SetAttempt::Indeterminate,
                final_scene: final_scene.map(str::to_string),
                emit_scene,
                release: None,
            }
        }
    }

    #[derive(Clone)]
    struct FakeCreateScript {
        expected_name: String,
        attempt: CreateAttempt,
        appears_after_request: bool,
        release: Option<Arc<Notify>>,
    }

    impl FakeCreateScript {
        fn accepted(name: &str) -> Self {
            Self {
                expected_name: name.to_string(),
                attempt: CreateAttempt::Accepted,
                appears_after_request: true,
                release: None,
            }
        }

        fn collision(name: &str) -> Self {
            Self {
                expected_name: name.to_string(),
                attempt: CreateAttempt::Rejected(CreateRejection::Collision),
                appears_after_request: false,
                release: None,
            }
        }

        fn failed(name: &str) -> Self {
            Self {
                expected_name: name.to_string(),
                attempt: CreateAttempt::Rejected(CreateRejection::Other),
                appears_after_request: false,
                release: None,
            }
        }

        fn indeterminate(name: &str, appears_after_request: bool) -> Self {
            Self {
                expected_name: name.to_string(),
                attempt: CreateAttempt::Indeterminate,
                appears_after_request,
                release: None,
            }
        }
    }

    struct FakeObsState {
        current_scene: SceneIdentity,
        collection: SceneCollectionIdentity,
        available_scenes: BTreeSet<String>,
        safety: SafetyState,
        scripts: VecDeque<FakeSetScript>,
        create_scripts: VecDeque<FakeCreateScript>,
        calls: Vec<String>,
        reconcile_release: Option<Arc<Notify>>,
        stream_release: Option<Arc<Notify>>,
        reconcile_failures: usize,
        reconcile_successes_before_failure: Option<usize>,
    }

    struct FakeObsTransport {
        state: Mutex<FakeObsState>,
        events: broadcast::Sender<ObsSessionEvent>,
    }

    impl FakeObsTransport {
        fn new(scripts: impl IntoIterator<Item = FakeSetScript>) -> Arc<Self> {
            let (events, _) = broadcast::channel(128);
            Arc::new(Self {
                state: Mutex::new(FakeObsState {
                    current_scene: fake_scene("Scene A"),
                    collection: SceneCollectionIdentity::new("Collection A").unwrap(),
                    available_scenes: ["Scene A", "Scene B", "Scene C"]
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    safety: fake_safe(),
                    scripts: scripts.into_iter().collect(),
                    create_scripts: VecDeque::new(),
                    calls: Vec::new(),
                    reconcile_release: None,
                    stream_release: None,
                    reconcile_failures: 0,
                    reconcile_successes_before_failure: None,
                }),
                events,
            })
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        fn emit(&self, event: ObsSessionEvent) {
            let _ = self.events.send(event);
        }

        fn set_reconcile_release(&self, release: Option<Arc<Notify>>) {
            self.state.lock().unwrap().reconcile_release = release;
        }

        fn set_stream_release(&self, release: Option<Arc<Notify>>) {
            self.state.lock().unwrap().stream_release = release;
        }

        fn set_create_scripts(&self, scripts: impl IntoIterator<Item = FakeCreateScript>) {
            self.state.lock().unwrap().create_scripts = scripts.into_iter().collect();
        }

        fn fail_reconciliations(&self, count: usize) {
            self.state.lock().unwrap().reconcile_failures = count;
        }

        fn fail_reconciliation_after(&self, successful_calls: usize) {
            self.state
                .lock()
                .unwrap()
                .reconcile_successes_before_failure = Some(successful_calls);
        }

        fn remove_scene(&self, name: &str) {
            self.state.lock().unwrap().available_scenes.remove(name);
        }

        fn set_collection(&self, name: &str) {
            self.state.lock().unwrap().collection = SceneCollectionIdentity::new(name).unwrap();
        }

        fn set_safety(&self, safety: SafetyState) {
            self.state.lock().unwrap().safety = safety;
        }
    }

    impl ObsReadTransport for FakeObsTransport {
        fn events(&self) -> Result<EventStream, String> {
            self.state.lock().unwrap().calls.push("Events".to_string());
            let receiver = self.events.subscribe();
            let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
                loop {
                    match receiver.recv().await {
                        Ok(event) => return Some((event, receiver)),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            });
            Ok(Box::pin(stream))
        }

        fn current_scene(&self) -> TransportFuture<'_, Result<SceneIdentity, String>> {
            Box::pin(async move {
                let mut state = self.state.lock().unwrap();
                state.calls.push("CurrentScene".to_string());
                Ok(state.current_scene.clone())
            })
        }

        fn available_scenes(&self) -> TransportFuture<'_, Result<BTreeSet<String>, String>> {
            Box::pin(async move {
                let mut state = self.state.lock().unwrap();
                state.calls.push("SceneList".to_string());
                Ok(state.available_scenes.clone())
            })
        }

        fn current_scene_collection(
            &self,
        ) -> TransportFuture<'_, Result<SceneCollectionIdentity, String>> {
            Box::pin(async move {
                let mut state = self.state.lock().unwrap();
                state.calls.push("SceneCollection".to_string());
                Ok(state.collection.clone())
            })
        }
    }

    impl ObsMutationTransport for FakeObsTransport {
        fn create_scene<'a>(&'a self, name: &'a str) -> TransportFuture<'a, CreateAttempt> {
            let name = name.to_string();
            Box::pin(async move {
                let script = {
                    let mut state = self.state.lock().unwrap();
                    state.calls.push(format!("Create:{name}"));
                    state
                        .create_scripts
                        .pop_front()
                        .unwrap_or_else(|| FakeCreateScript::accepted(&name))
                };
                assert_eq!(script.expected_name, name);
                if let Some(release) = script.release.as_ref() {
                    release.notified().await;
                }
                if script.appears_after_request {
                    self.state
                        .lock()
                        .unwrap()
                        .available_scenes
                        .insert(name.clone());
                    self.emit(ObsSessionEvent::SceneInventoryChanged(
                        SceneInventoryMutation::Created { name },
                    ));
                }
                script.attempt
            })
        }

        fn set_current_scene<'a>(&'a self, target: &'a str) -> TransportFuture<'a, SetAttempt> {
            let target = target.to_string();
            Box::pin(async move {
                let script = {
                    let mut state = self.state.lock().unwrap();
                    state.calls.push(format!("Set:{target}"));
                    state.scripts.pop_front().unwrap_or(FakeSetScript {
                        attempt: SetAttempt::NotSent,
                        final_scene: None,
                        emit_scene: false,
                        release: None,
                    })
                };
                if let Some(release) = script.release.as_ref() {
                    release.notified().await;
                }
                if let Some(scene_name) = script.final_scene.as_deref() {
                    let scene = fake_scene(scene_name);
                    self.state.lock().unwrap().current_scene = scene.clone();
                    if script.emit_scene {
                        self.emit(ObsSessionEvent::CurrentProgramSceneChanged(scene));
                    }
                }
                script.attempt
            })
        }
    }

    impl ObsTransport for FakeObsTransport {
        fn reconcile(
            &self,
            assignment_active: bool,
        ) -> TransportFuture<'_, Result<ReconciliationSnapshot, String>> {
            Box::pin(async move {
                let release = {
                    let mut state = self.state.lock().unwrap();
                    state.calls.push("Reconcile".to_string());
                    state.reconcile_release.clone()
                };
                if let Some(release) = release {
                    release.notified().await;
                }
                let mut state = self.state.lock().unwrap();
                if state.reconcile_failures > 0 {
                    state.reconcile_failures -= 1;
                    return Err("OBS reconciliation failed.".to_string());
                }
                if let Some(remaining) = state.reconcile_successes_before_failure.as_mut() {
                    if *remaining == 0 {
                        state.reconcile_successes_before_failure = None;
                        return Err("OBS reconciliation failed.".to_string());
                    }
                    *remaining -= 1;
                }
                let mut safety = state.safety.clone();
                safety.assignment_active = assignment_active;
                Ok(ReconciliationSnapshot {
                    scene_collection_identity: state.collection.clone(),
                    current_scene: state.current_scene.clone(),
                    available_scenes: state.available_scenes.clone(),
                    safety,
                })
            })
        }

        fn safety(
            &self,
            assignment_active: bool,
        ) -> TransportFuture<'_, Result<SafetyState, String>> {
            Box::pin(async move {
                let mut state = self.state.lock().unwrap();
                state.calls.push("Safety".to_string());
                let mut safety = state.safety.clone();
                safety.assignment_active = assignment_active;
                Ok(safety)
            })
        }

        fn stream_safety(&self) -> TransportFuture<'_, StreamSafety> {
            Box::pin(async move {
                let release = {
                    let mut state = self.state.lock().unwrap();
                    state.calls.push("StreamSafety".to_string());
                    state.stream_release.clone()
                };
                if let Some(release) = release {
                    release.notified().await;
                }
                self.state.lock().unwrap().safety.stream
            })
        }
    }

    struct FakeObsConnector {
        transport: Arc<FakeObsTransport>,
        releases: Mutex<VecDeque<Option<Arc<Notify>>>>,
        calls: AtomicU64,
    }

    impl FakeObsConnector {
        fn new(
            transport: Arc<FakeObsTransport>,
            releases: impl IntoIterator<Item = Option<Arc<Notify>>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                transport,
                releases: Mutex::new(releases.into_iter().collect()),
                calls: AtomicU64::new(0),
            })
        }
    }

    impl ObsConnector<dyn ObsTransport> for FakeObsConnector {
        fn connect(&self) -> ConnectFuture<dyn ObsTransport> {
            let transport = Arc::clone(&self.transport);
            let release = self.releases.lock().unwrap().pop_front().flatten();
            self.calls.fetch_add(1, SeqCst);
            Box::pin(async move {
                if let Some(release) = release {
                    release.notified().await;
                }
                let events = transport.events()?;
                let transport: Arc<dyn ObsTransport> = transport;
                Ok(ConnectedObsSession { transport, events })
            })
        }
    }

    struct ActorHarness {
        commands: Option<mpsc::Sender<ServiceCommand>>,
        ingress: SensorIngress,
        snapshots: watch::Receiver<MonitorFollowSnapshot>,
        task: tokio::task::JoinHandle<()>,
        transport: Arc<FakeObsTransport>,
        connector: Arc<FakeObsConnector>,
        gate: Arc<tokio::sync::Mutex<()>>,
        assignment: Arc<AtomicBool>,
    }

    impl ActorHarness {
        async fn new(
            scripts: impl IntoIterator<Item = FakeSetScript>,
            connect_releases: impl IntoIterator<Item = Option<Arc<Notify>>>,
        ) -> Self {
            let started_at = tokio::time::Instant::now();
            let transport = FakeObsTransport::new(scripts);
            let connector = FakeObsConnector::new(Arc::clone(&transport), connect_releases);
            let (commands, receiver) = mpsc::channel(MAILBOX_CAPACITY);
            let (ingress, sensor_lifecycle, sensor_observations) =
                SensorIngress::channel(started_at, SENSOR_LIFECYCLE_CAPACITY);
            let (snapshot_tx, snapshots) = watch::channel(MonitorFollowSnapshot::initial());
            let session_hub = Arc::new(ObsSessionHub::new());
            let gate = session_hub.mutation_gate();
            let assignment = Arc::new(AtomicBool::new(false));
            let actor = MonitorFollowActor::with_connector(
                receiver,
                sensor_lifecycle,
                sensor_observations,
                snapshot_tx,
                None,
                connector.clone(),
                session_hub,
                Arc::clone(&assignment),
                started_at,
            );
            let task = tokio::spawn(actor.run());
            Self {
                commands: Some(commands),
                ingress,
                snapshots,
                task,
                transport,
                connector,
                gate,
                assignment,
            }
        }

        async fn assign(&self, active: bool) {
            self.assignment.store(active, SeqCst);
            self.send(ServiceCommand::AssignmentChanged).await;
        }

        async fn ready(scripts: impl IntoIterator<Item = FakeSetScript>) -> Self {
            let harness = Self::new(scripts, [None]).await;
            harness
                .input(ControllerInput::TopologyVerified(fake_topology()))
                .await;
            harness.ingress.start_session(fake_session()).await.unwrap();
            harness
                .ingress
                .observe(fake_observation(1, "output-a"))
                .unwrap();
            let snapshot = harness.permit(true).await;
            assert!(snapshot.controller.permit_allowed);
            spin_until(|| {
                let snapshot = harness.snapshots.borrow();
                snapshot.obs_connected
                    && snapshot.controller.block_reason != Some(BlockReason::ObsReconciling)
            })
            .await;
            harness
                .ingress
                .observe(fake_observation(2, "output-a"))
                .unwrap();
            spin_until(|| {
                harness.snapshots.borrow().controller.phase == ControllerPhase::FollowingStable
            })
            .await;
            harness
        }

        async fn send(&self, command: ServiceCommand) {
            self.commands.as_ref().unwrap().send(command).await.unwrap();
            tokio::task::yield_now().await;
        }

        async fn permit(&self, allowed: bool) -> MonitorFollowSnapshot {
            let (reply, response) = oneshot::channel();
            self.send(ServiceCommand::SetPermit {
                allowed,
                password: None,
                reply,
            })
            .await;
            response.await.unwrap().unwrap()
        }

        async fn input(&self, input: ControllerInput) {
            self.send(ServiceCommand::ControllerInput(input)).await;
        }

        async fn connect_and_reconcile(&self) {
            let _ = self.permit(true).await;
            spin_until(|| {
                let snapshot = self.snapshots.borrow();
                snapshot.obs_connected
                    && snapshot.controller.block_reason != Some(BlockReason::ObsReconciling)
            })
            .await;
        }

        async fn connect_for_setup(&self) {
            self.send(ServiceCommand::RememberPassword(None)).await;
            spin_until(|| {
                let snapshot = self.snapshots.borrow();
                snapshot.obs_connected && snapshot.obs_detail.is_none()
            })
            .await;
            assert!(!self.snapshots.borrow().controller.permit_allowed);
        }

        async fn create_scenes(
            &self,
            scene_names: &[&str],
        ) -> Result<MonitorSceneCreationResult, String> {
            let (reply, response) = oneshot::channel();
            self.send(ServiceCommand::CreateMonitorScenes {
                scene_collection_identity: "Collection A".to_string(),
                scene_names: scene_names.iter().map(|name| (*name).to_string()).collect(),
                reply,
            })
            .await;
            response.await.unwrap()
        }

        async fn setup_evidence(&self) -> Option<ObsSetupEvidence> {
            let (reply, response) = oneshot::channel();
            self.send(ServiceCommand::GetSetupEvidence { reply }).await;
            response.await.unwrap()
        }

        async fn verify_topology(
            &self,
            request: TopologyVerificationRequest,
        ) -> Result<MonitorFollowSnapshot, String> {
            let (reply, response) = oneshot::channel();
            self.send(ServiceCommand::VerifyTopology { request, reply })
                .await;
            response.await.unwrap()
        }

        async fn qualify(&self, sequence: u64, output_id: &str) {
            self.ingress
                .observe(fake_observation(sequence, output_id))
                .unwrap();
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_millis(90)).await;
            self.ingress
                .observe(fake_observation(sequence + 1, output_id))
                .unwrap();
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_millis(90)).await;
            self.ingress
                .observe(fake_observation(sequence + 2, output_id))
                .unwrap();
            tokio::task::yield_now().await;
        }
    }

    fn fake_scene(name: &str) -> SceneIdentity {
        SceneIdentity {
            name: name.to_string(),
            uuid: Some(format!("uuid-{name}")),
        }
    }

    fn fake_safe() -> SafetyState {
        SafetyState {
            assignment_active: false,
            obs_file_recording: false,
            stream: StreamSafety::Inactive,
        }
    }

    fn fake_topology() -> TopologyAuthorization {
        TopologyAuthorization::new(
            "fake-topology",
            TopologyRevision(1),
            "Collection A",
            [
                (
                    "output-a".to_string(),
                    AuthorizedOutput::new("Scene A", LogicalRect::new(0, 0, 1000, 1000).unwrap())
                        .unwrap(),
                ),
                (
                    "output-b".to_string(),
                    AuthorizedOutput::new(
                        "Scene B",
                        LogicalRect::new(1000, 0, 1000, 1000).unwrap(),
                    )
                    .unwrap(),
                ),
                (
                    "output-c".to_string(),
                    AuthorizedOutput::new(
                        "Scene C",
                        LogicalRect::new(2000, 0, 1000, 1000).unwrap(),
                    )
                    .unwrap(),
                ),
            ],
        )
        .unwrap()
    }

    fn fake_verification_request(scene_b: &str) -> TopologyVerificationRequest {
        TopologyVerificationRequest {
            fingerprint: "fake-topology".to_string(),
            revision: TopologyRevision(1),
            outputs: vec![
                TopologyVerificationOutput {
                    output_id: "output-a".to_string(),
                    scene_name: "Scene A".to_string(),
                    logical_bounds: LogicalRect::new(0, 0, 1000, 1000).unwrap(),
                },
                TopologyVerificationOutput {
                    output_id: "output-b".to_string(),
                    scene_name: scene_b.to_string(),
                    logical_bounds: LogicalRect::new(1000, 0, 1000, 1000).unwrap(),
                },
            ],
        }
    }

    fn fake_identity() -> SensorIdentity {
        SensorIdentity {
            session_nonce: SensorSessionNonce(10),
            sensor_nonce: SensorNonce(20),
        }
    }

    fn fake_session() -> SensorSession {
        SensorSession {
            identity: fake_identity(),
            capability: SensorCapability::Qualified,
            topology_fingerprint: TopologyFingerprint("fake-topology".to_string()),
            topology_revision: TopologyRevision(1),
        }
    }

    fn fake_observation(sequence: u64, output_id: &str) -> SensorObservation {
        let position = match output_id {
            "output-a" => LogicalPoint::new(500, 500),
            "output-b" => LogicalPoint::new(1500, 500),
            "output-c" => LogicalPoint::new(2500, 500),
            _ => LogicalPoint::new(3500, 500),
        };
        SensorObservation {
            identity: fake_identity(),
            sequence: ObservationSequence(sequence),
            topology_fingerprint: TopologyFingerprint("fake-topology".to_string()),
            topology_revision: TopologyRevision(1),
            position,
        }
    }

    fn fake_token() -> ActuationToken {
        ActuationToken {
            session_nonce: SensorSessionNonce(10),
            sensor_nonce: SensorNonce(20),
            sensor_sequence: ObservationSequence(3),
            topology_revision: TopologyRevision(1),
            connection_generation: ConnectionGeneration(1),
            authority_generation: ControllerGeneration(1),
            actuation_sequence: ActuationSequence(1),
        }
    }

    async fn spin_until(mut ready: impl FnMut() -> bool) {
        for _ in 0..200 {
            if ready() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("condition did not become true");
    }

    fn set_calls(transport: &FakeObsTransport) -> Vec<String> {
        transport
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("Set:"))
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn permit_on_replies_immediately_while_connection_is_blocked() {
        let release = Arc::new(Notify::new());
        let harness = ActorHarness::new([], [Some(Arc::clone(&release))]).await;
        harness
            .input(ControllerInput::TopologyVerified(fake_topology()))
            .await;
        harness.ingress.start_session(fake_session()).await.unwrap();
        harness
            .ingress
            .observe(fake_observation(1, "output-a"))
            .unwrap();

        let snapshot = harness.permit(true).await;
        assert!(snapshot.controller.permit_allowed);
        assert!(!snapshot.obs_connected);
        assert!(matches!(
            snapshot.controller.block_reason,
            Some(BlockReason::NoSensorSession) | Some(BlockReason::ObsDisconnected)
        ));
        assert_eq!(harness.connector.calls.load(SeqCst), 1);
        release.notify_waiters();
        spin_until(|| harness.snapshots.borrow().obs_connected).await;
    }

    #[tokio::test(start_paused = true)]
    async fn permit_off_and_safety_controls_remain_responsive_during_pending_io() {
        let connect_release = Arc::new(Notify::new());
        let harness = ActorHarness::new([], [Some(Arc::clone(&connect_release))]).await;
        let on = harness.permit(true).await;
        assert!(on.controller.permit_allowed);
        harness.assign(true).await;
        let off = harness.permit(false).await;
        assert!(!off.controller.permit_allowed);
        assert!(off.assignment_active);
        connect_release.notify_waiters();

        let reconcile_release = Arc::new(Notify::new());
        harness
            .transport
            .set_reconcile_release(Some(Arc::clone(&reconcile_release)));
        harness.permit(true).await;
        spin_until(|| harness.snapshots.borrow().obs_connected).await;
        harness.transport.set_safety(SafetyState {
            obs_file_recording: true,
            ..fake_safe()
        });
        harness
            .send(ServiceCommand::ObsRecordingChanged(true))
            .await;
        let off = harness.permit(false).await;
        assert!(!off.controller.permit_allowed);
        assert!(off.obs_file_recording);
        reconcile_release.notify_waiters();
        spin_until(|| harness.snapshots.borrow().obs_detail.is_none()).await;
        assert!(harness.snapshots.borrow().assignment_active);
        assert!(harness.snapshots.borrow().obs_file_recording);
    }

    /// A recording ended and the next one began before the actor looked at its mail.
    #[tokio::test(start_paused = true)]
    async fn a_late_message_about_the_last_recording_does_not_end_this_one() {
        let harness = ActorHarness::new([], [None]).await;
        harness.assignment.store(false, SeqCst);
        harness.send(ServiceCommand::AssignmentChanged).await;
        harness.assignment.store(true, SeqCst);
        harness.send(ServiceCommand::AssignmentChanged).await;
        let snapshot = harness.permit(false).await;
        assert!(harness.assignment.load(SeqCst));
        assert!(snapshot.assignment_active);
    }

    #[tokio::test(start_paused = true)]
    async fn observation_flood_coalesces_and_reliable_control_wins() {
        let harness = ActorHarness::ready([]).await;
        for sequence in 3..10_000 {
            harness
                .ingress
                .observe(fake_observation(sequence, "output-b"))
                .unwrap();
        }
        let off = harness.permit(false).await;
        assert!(!off.controller.permit_allowed);
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert!(set_calls(&harness.transport).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn receipt_stamped_before_actor_delay_becomes_stale() {
        let started_at = tokio::time::Instant::now();
        let transport = FakeObsTransport::new([]);
        let connector = FakeObsConnector::new(Arc::clone(&transport), [None]);
        let (commands, receiver) = mpsc::channel(MAILBOX_CAPACITY);
        let (ingress, lifecycle, observations) =
            SensorIngress::channel(started_at, SENSOR_LIFECYCLE_CAPACITY);
        let (snapshot_tx, snapshots) = watch::channel(MonitorFollowSnapshot::initial());
        let (permit_reply, _permit_response) = oneshot::channel();
        commands
            .send(ServiceCommand::ControllerInput(
                ControllerInput::TopologyVerified(fake_topology()),
            ))
            .await
            .unwrap();
        commands
            .send(ServiceCommand::SetPermit {
                allowed: true,
                password: None,
                reply: permit_reply,
            })
            .await
            .unwrap();
        ingress.start_session(fake_session()).await.unwrap();
        ingress.observe(fake_observation(1, "output-b")).unwrap();

        tokio::time::advance(Duration::from_millis(OBSERVATION_FRESHNESS_MS + 1)).await;
        let actor = MonitorFollowActor::with_connector(
            receiver,
            lifecycle,
            observations,
            snapshot_tx,
            None,
            connector,
            Arc::new(ObsSessionHub::new()),
            Arc::new(AtomicBool::new(false)),
            started_at,
        );
        let task = tokio::spawn(actor.run());
        spin_until(|| snapshots.borrow().obs_connected).await;
        tokio::task::yield_now().await;
        assert!(set_calls(&transport).is_empty());
        drop(commands);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn stale_connection_reconcile_safety_and_event_generations_are_ignored() {
        let started_at = tokio::time::Instant::now();
        let transport = FakeObsTransport::new([]);
        let connector = FakeObsConnector::new(Arc::clone(&transport), []);
        let (_commands, receiver) = mpsc::channel(1);
        let (_ingress, lifecycle, observations) = SensorIngress::channel(started_at, 1);
        let (snapshot_tx, _snapshots) = watch::channel(MonitorFollowSnapshot::initial());
        let mut actor = MonitorFollowActor::with_connector(
            receiver,
            lifecycle,
            observations,
            snapshot_tx,
            None,
            connector,
            Arc::new(ObsSessionHub::new()),
            Arc::new(AtomicBool::new(false)),
            started_at,
        );
        actor.connection_attempt_generation = ConnectionAttemptGeneration(2);
        actor.handle_connection_completion(ConnectionCompletion {
            attempt_generation: ConnectionAttemptGeneration(1),
            result: Ok(ConnectedObsSession {
                events: transport.events().unwrap(),
                transport: transport.clone(),
            }),
        });
        assert!(actor.transport.is_none());

        actor.active_connection_generation = Some(ConnectionGeneration(2));
        actor.transport = Some(transport.clone());
        actor.reconciliation_generation = ReconciliationGeneration(3);
        actor.handle_reconciliation_completion(ReconciliationCompletion {
            connection_generation: ConnectionGeneration(2),
            reconciliation_generation: ReconciliationGeneration(2),
            result: Ok(ReconciliationSnapshot {
                scene_collection_identity: SceneCollectionIdentity::new("Collection A").unwrap(),
                current_scene: fake_scene("Stale Scene"),
                available_scenes: ["Stale Scene"].into_iter().map(str::to_string).collect(),
                safety: fake_safe(),
            }),
        });
        assert_ne!(
            actor
                .controller
                .snapshot()
                .observed_scene
                .as_ref()
                .map(|s| s.name.as_str()),
            Some("Stale Scene")
        );

        actor.safety_refresh_generation = SafetyRefreshGeneration(4);
        actor.handle_safety_refresh_completion(SafetyRefreshCompletion {
            connection_generation: ConnectionGeneration(2),
            refresh_generation: SafetyRefreshGeneration(3),
            stream_safety: StreamSafety::External,
        });
        assert_ne!(actor.safety.stream, StreamSafety::External);

        actor.handle_event(TaggedObsEvent {
            connection_generation: ConnectionGeneration(1),
            event: ObsSessionEvent::CurrentProgramSceneChanged(fake_scene("Old Session")),
        });
        assert_ne!(
            actor
                .controller
                .snapshot()
                .observed_scene
                .as_ref()
                .map(|s| s.name.as_str()),
            Some("Old Session")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn collection_changing_cancels_pending_actuation_before_dispatch() {
        let harness = ActorHarness::ready([FakeSetScript::accepted("Scene B", true)]).await;
        let held = harness.gate.lock().await;
        harness.qualify(3, "output-b").await;
        harness
            .transport
            .emit(ObsSessionEvent::SceneCollectionChanging {
                name: "Collection A".to_string(),
            });
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason == Some(BlockReason::ObsReconciling)
        })
        .await;
        drop(held);
        tokio::task::yield_now().await;
        assert!(set_calls(&harness.transport).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn scene_rename_delete_and_collection_change_invalidate_before_dispatch() {
        let harness = ActorHarness::ready([]).await;
        harness
            .transport
            .emit(ObsSessionEvent::SceneInventoryChanged(
                SceneInventoryMutation::Renamed {
                    old_name: "Scene B".to_string(),
                    new_name: "Renamed".to_string(),
                },
            ));
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason
                == Some(BlockReason::SceneBindingInvalidated)
        })
        .await;
        harness.qualify(3, "output-b").await;
        assert!(set_calls(&harness.transport).is_empty());
        spin_until(|| harness.snapshots.borrow().obs_detail.is_none()).await;
        harness
            .input(ControllerInput::TopologyVerified(fake_topology()))
            .await;
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason
                != Some(BlockReason::SceneBindingInvalidated)
        })
        .await;

        harness
            .transport
            .emit(ObsSessionEvent::SceneInventoryChanged(
                SceneInventoryMutation::Removed {
                    name: "Scene C".to_string(),
                },
            ));
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason
                == Some(BlockReason::SceneBindingInvalidated)
        })
        .await;
        spin_until(|| harness.snapshots.borrow().obs_detail.is_none()).await;
        harness
            .input(ControllerInput::TopologyVerified(fake_topology()))
            .await;
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason
                != Some(BlockReason::SceneBindingInvalidated)
        })
        .await;

        harness
            .transport
            .emit(ObsSessionEvent::SceneCollectionChanging {
                name: "Collection A".to_string(),
            });
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason == Some(BlockReason::ObsReconciling)
        })
        .await;
        harness.transport.set_collection("Collection B");
        harness
            .transport
            .emit(ObsSessionEvent::SceneCollectionChanged(
                SceneCollectionIdentity::new("Collection B").unwrap(),
            ));
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason
                == Some(BlockReason::SceneCollectionChanged)
        })
        .await;
        assert!(set_calls(&harness.transport).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_obs_state_invalidation_schedules_fresh_reconciliation() {
        let harness = ActorHarness::ready([]).await;
        let before = harness
            .transport
            .calls()
            .iter()
            .filter(|call| call.as_str() == "Reconcile")
            .count();
        harness.send(ServiceCommand::ObsStateInvalidated).await;
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .filter(|call| call.as_str() == "Reconcile")
                .count()
                > before
        })
        .await;
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason != Some(BlockReason::ObsReconciling)
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn unrelated_scene_creation_reconciles_without_resource_latch() {
        let harness = ActorHarness::ready([]).await;
        let before = harness
            .transport
            .calls()
            .iter()
            .filter(|call| call.as_str() == "Reconcile")
            .count();
        harness
            .transport
            .emit(ObsSessionEvent::SceneInventoryChanged(
                SceneInventoryMutation::Created {
                    name: "Unrelated".to_string(),
                },
            ));
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .filter(|call| call.as_str() == "Reconcile")
                .count()
                > before
        })
        .await;
        spin_until(|| {
            !matches!(
                harness.snapshots.borrow().controller.block_reason,
                Some(BlockReason::ObsReconciling)
                    | Some(BlockReason::SceneBindingInvalidated)
                    | Some(BlockReason::SceneCollectionChanged)
            )
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn reconciliation_failure_keeps_old_evidence_unauthorized_and_retries() {
        let harness = ActorHarness::ready([]).await;
        harness.transport.fail_reconciliations(1);
        harness
            .transport
            .emit(ObsSessionEvent::SceneInventoryChanged(
                SceneInventoryMutation::Created {
                    name: "Unrelated".to_string(),
                },
            ));
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason == Some(BlockReason::ObsReconciling)
        })
        .await;
        spin_until(|| {
            harness.snapshots.borrow().obs_detail.as_deref() == Some("OBS reconciliation failed.")
        })
        .await;
        tokio::time::advance(RECONCILE_RETRY_BASE).await;
        spin_until(|| {
            harness.snapshots.borrow().controller.block_reason != Some(BlockReason::ObsReconciling)
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn stale_stream_refresh_cannot_override_new_inactive_event() {
        let harness = ActorHarness::ready([]).await;
        let release = Arc::new(Notify::new());
        harness
            .transport
            .set_stream_release(Some(Arc::clone(&release)));
        harness.transport.set_safety(SafetyState {
            stream: StreamSafety::External,
            ..fake_safe()
        });
        harness.transport.emit(ObsSessionEvent::StreamStateChanged {
            active: true,
            state: crate::obs_session::ObsOutputState::Started,
        });
        spin_until(|| {
            harness
                .transport
                .calls()
                .iter()
                .any(|call| call == "StreamSafety")
        })
        .await;
        harness.transport.emit(ObsSessionEvent::StreamStateChanged {
            active: false,
            state: crate::obs_session::ObsOutputState::Stopped,
        });
        spin_until(|| harness.snapshots.borrow().stream_safety == StreamSafety::Inactive).await;
        release.notify_waiters();
        tokio::task::yield_now().await;
        assert_eq!(
            harness.snapshots.borrow().stream_safety,
            StreamSafety::Inactive
        );
    }

    #[tokio::test(start_paused = true)]
    async fn shared_gate_serializes_stream_mutation_and_scene_actuation() {
        let transport = FakeObsTransport::new([FakeSetScript::accepted("Scene B", true)]);
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let held = gate.lock().await;
        let task = tokio::spawn(actuate_scene(
            transport.clone(),
            Arc::clone(&gate),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(1)),
            fake_token(),
            "Scene B".to_string(),
        ));
        tokio::task::yield_now().await;
        assert!(set_calls(&transport).is_empty());

        drop(held);
        tokio::task::yield_now().await;
        tokio::time::advance(EVENT_DEADLINE).await;
        let result = task.await.unwrap();
        assert!(matches!(result.outcome, ActuationOutcome::Verified { .. }));
        assert_eq!(set_calls(&transport), ["Set:Scene B"]);
    }

    #[tokio::test(start_paused = true)]
    async fn direct_actuation_verifies_event_and_readback_without_blind_retry() {
        async fn run(script: FakeSetScript) -> (ActuationResult, Arc<FakeObsTransport>) {
            let transport = FakeObsTransport::new([script]);
            let task = tokio::spawn(actuate_scene(
                transport.clone(),
                Arc::new(tokio::sync::Mutex::new(())),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicU64::new(1)),
                fake_token(),
                "Scene B".to_string(),
            ));
            tokio::task::yield_now().await;
            tokio::time::advance(EVENT_DEADLINE).await;
            (task.await.unwrap(), transport)
        }

        let (verified, transport) = run(FakeSetScript::accepted("Scene B", true)).await;
        assert!(matches!(
            verified.outcome,
            ActuationOutcome::Verified {
                event_observed: true,
                ..
            }
        ));
        assert_eq!(set_calls(&transport), ["Set:Scene B"]);

        let (indeterminate, transport) = run(FakeSetScript::indeterminate(None, false)).await;
        assert_eq!(indeterminate.outcome, ActuationOutcome::Indeterminate);
        assert_eq!(set_calls(&transport), ["Set:Scene B"]);
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_drops_pending_actuation_without_late_scene_request() {
        let harness = ActorHarness::ready([FakeSetScript::accepted("Scene B", true)]).await;
        let held = harness.gate.lock().await;
        harness.qualify(3, "output-b").await;
        let ActorHarness {
            commands,
            task,
            transport,
            ..
        } = harness;
        drop(commands);
        task.await.unwrap();
        drop(held);
        tokio::task::yield_now().await;
        assert!(set_calls(&transport).is_empty());
    }

    #[test]
    fn fake_transport_only_exposes_monitor_follow_operations() {
        let transport = FakeObsTransport::new([]);
        let allowed_prefixes = [
            "Events",
            "Reconcile",
            "Safety",
            "StreamSafety",
            "SceneList",
            "CurrentScene",
            "Create:",
            "Set:",
        ];
        assert!(transport.calls().iter().all(|call| allowed_prefixes
            .iter()
            .any(|prefix| call.starts_with(prefix))));
    }
}
