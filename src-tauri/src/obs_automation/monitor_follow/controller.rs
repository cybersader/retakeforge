use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use crate::obs_session::{ConnectionGeneration, SceneCollectionIdentity, SceneIdentity};

pub const INTERIOR_MARGIN_LOGICAL_PX: i32 = 12;
pub const CANDIDATE_DWELL_MS: u64 = 180;
pub const MIN_CONSISTENT_OBSERVATIONS: u8 = 3;
pub const POST_SWITCH_COOLDOWN_MS: u64 = 250;
pub const OBSERVATION_FRESHNESS_MS: u64 = 500;
pub const SENSOR_LEASE_TTL_MS: u64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MonotonicTime(pub u64);

impl MonotonicTime {
    pub fn add_ms(self, ms: u64) -> Self {
        Self(self.0.saturating_add(ms))
    }
}

macro_rules! numeric_runtime_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);
    };
}

numeric_runtime_id!(SensorSessionNonce);
numeric_runtime_id!(SensorNonce);
numeric_runtime_id!(ObservationSequence);
numeric_runtime_id!(TopologyRevision);
numeric_runtime_id!(ControllerGeneration);
numeric_runtime_id!(ActuationSequence);

impl ControllerGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl ActuationSequence {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SensorIdentity {
    pub session_nonce: SensorSessionNonce,
    pub sensor_nonce: SensorNonce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogicalPoint {
    pub x: i32,
    pub y: i32,
}

impl LogicalPoint {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LogicalRect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Result<Self, &'static str> {
        let rect = Self {
            x,
            y,
            width,
            height,
        };
        rect.validate()?;
        Ok(rect)
    }

    fn validate(self) -> Result<(), &'static str> {
        if self.width <= 0 || self.height <= 0 {
            return Err("Authorized output bounds require positive width and height.");
        }
        Ok(())
    }

    fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    fn contains_half_open(self, point: LogicalPoint) -> bool {
        let x = i64::from(point.x);
        let y = i64::from(point.y);
        x >= i64::from(self.x) && x < self.right() && y >= i64::from(self.y) && y < self.bottom()
    }

    fn overlaps(self, other: Self) -> bool {
        i64::from(self.x) < other.right()
            && i64::from(other.x) < self.right()
            && i64::from(self.y) < other.bottom()
            && i64::from(other.y) < self.bottom()
    }

    fn has_interior_point(self, point: LogicalPoint) -> bool {
        if !self.contains_half_open(point) {
            return false;
        }
        let margin = i64::from(INTERIOR_MARGIN_LOGICAL_PX);
        let x = i64::from(point.x);
        let y = i64::from(point.y);
        x - i64::from(self.x) >= margin
            && self.right() - x >= margin
            && y - i64::from(self.y) >= margin
            && self.bottom() - y >= margin
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TopologyFingerprint(pub String);

impl TopologyFingerprint {
    pub fn new(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.trim().is_empty() {
            return Err("Topology authorization requires a fingerprint.");
        }
        Ok(Self(value))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SensorCapability {
    Qualified,
    Held,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StreamSafety {
    Inactive,
    VerifiedLocal,
    External,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedOutput {
    pub scene_name: String,
    pub logical_bounds: LogicalRect,
}

impl AuthorizedOutput {
    pub fn new(
        scene_name: impl Into<String>,
        logical_bounds: LogicalRect,
    ) -> Result<Self, &'static str> {
        let scene_name = scene_name.into();
        if scene_name.trim().is_empty() {
            return Err("Authorized outputs require a non-empty OBS scene name.");
        }
        logical_bounds.validate()?;
        Ok(Self {
            scene_name,
            logical_bounds,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyAuthorization {
    pub fingerprint: TopologyFingerprint,
    pub revision: TopologyRevision,
    pub scene_collection_identity: SceneCollectionIdentity,
    pub outputs: BTreeMap<String, AuthorizedOutput>,
}

impl TopologyAuthorization {
    pub fn new(
        fingerprint: impl Into<String>,
        revision: TopologyRevision,
        scene_collection_identity: impl Into<String>,
        outputs: impl IntoIterator<Item = (String, AuthorizedOutput)>,
    ) -> Result<Self, &'static str> {
        let fingerprint = TopologyFingerprint::new(fingerprint)?;
        let scene_collection_identity = SceneCollectionIdentity::new(scene_collection_identity)?;
        let mut output_ids = BTreeSet::new();
        let mut mapped = BTreeMap::new();
        for (output_id, output) in outputs {
            if output_id.trim().is_empty() {
                return Err("Authorized outputs require non-empty output ids.");
            }
            if !output_ids.insert(output_id.clone()) {
                return Err("Authorized outputs require unique output ids.");
            }
            if output.scene_name.trim().is_empty() {
                return Err("Authorized outputs require non-empty OBS scene names.");
            }
            output.logical_bounds.validate()?;
            mapped.insert(output_id, output);
        }
        if mapped.is_empty() {
            return Err("Topology authorization requires at least one authorized output.");
        }
        let outputs: Vec<_> = mapped.values().collect();
        for (index, output) in outputs.iter().enumerate() {
            if outputs
                .iter()
                .skip(index + 1)
                .any(|other| output.logical_bounds.overlaps(other.logical_bounds))
            {
                return Err("Authorized output bounds must not overlap or mirror each other.");
            }
        }
        Ok(Self {
            fingerprint,
            revision,
            scene_collection_identity,
            outputs: mapped,
        })
    }

    pub(crate) fn classify_point(&self, position: LogicalPoint) -> PointClassification {
        let Some((output_id, output)) = self
            .outputs
            .iter()
            .find(|(_, output)| output.logical_bounds.contains_half_open(position))
        else {
            return PointClassification::Gap;
        };
        if output.logical_bounds.has_interior_point(position) {
            PointClassification::Interior {
                output_id: output_id.clone(),
                scene_name: output.scene_name.clone(),
            }
        } else {
            PointClassification::Boundary
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorSession {
    pub identity: SensorIdentity,
    pub capability: SensorCapability,
    pub topology_fingerprint: TopologyFingerprint,
    pub topology_revision: TopologyRevision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorHeartbeat {
    pub identity: SensorIdentity,
    pub capability: SensorCapability,
    pub topology_fingerprint: TopologyFingerprint,
    pub topology_revision: TopologyRevision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SensorObservation {
    pub identity: SensorIdentity,
    pub sequence: ObservationSequence,
    pub topology_fingerprint: TopologyFingerprint,
    pub topology_revision: TopologyRevision,
    pub position: LogicalPoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceiptStampedObservation {
    pub observation: SensorObservation,
    pub received_at: MonotonicTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControllerPhase {
    Off,
    Arming,
    FollowingStable,
    Candidate,
    SwitchPending,
    ManualHold,
    HealthHold,
    SafetyHold,
    FaultLatched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockReason {
    PermitOff,
    NoSensorSession,
    SensorHeld,
    SensorUnavailable,
    LeaseExpired,
    SensorStale,
    InvalidGeneration,
    TopologyUnknown,
    TopologyMismatch,
    MonitorUnmapped,
    ObsDisconnected,
    ObsReconciling,
    AssignmentActive,
    ObsFileRecording,
    StreamExternal,
    StreamUnknown,
    ManualOverride,
    ActuationIndeterminate,
    TargetUnavailable,
    PointerBoundary,
    PointerGap,
    SceneBindingInvalidated,
    SceneCollectionChanged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyState {
    pub assignment_active: bool,
    pub obs_file_recording: bool,
    pub stream: StreamSafety,
}

impl Default for SafetyState {
    fn default() -> Self {
        Self {
            assignment_active: false,
            obs_file_recording: false,
            stream: StreamSafety::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActuationToken {
    pub session_nonce: SensorSessionNonce,
    pub sensor_nonce: SensorNonce,
    pub sensor_sequence: ObservationSequence,
    pub topology_revision: TopologyRevision,
    pub connection_generation: ConnectionGeneration,
    pub authority_generation: ControllerGeneration,
    pub actuation_sequence: ActuationSequence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActuationOutcome {
    Verified {
        scene: SceneIdentity,
        event_observed: bool,
    },
    NotSent,
    Indeterminate,
    ObservedDifferent(SceneIdentity),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerInput {
    PermitChanged(bool),
    SensorSessionStarted(SensorSession),
    SensorCapabilityChanged(SensorHeartbeat),
    SensorObserved(ReceiptStampedObservation),
    SensorUnavailable {
        identity: SensorIdentity,
    },
    TopologyVerified(TopologyAuthorization),
    TopologyInvalidated,
    ObsConnected {
        connection_generation: ConnectionGeneration,
    },
    ObsEvidenceInvalidated,
    ObsReconciled {
        connection_generation: ConnectionGeneration,
        scene_collection_identity: SceneCollectionIdentity,
        current_scene: SceneIdentity,
        available_scenes: BTreeSet<String>,
        safety: SafetyState,
    },
    ObsDisconnected {
        connection_generation: ConnectionGeneration,
    },
    SceneObserved {
        connection_generation: ConnectionGeneration,
        scene: SceneIdentity,
    },
    SceneBindingInvalidated,
    SceneCollectionChanged {
        scene_collection_identity: SceneCollectionIdentity,
    },
    SafetyChanged(SafetyState),
    ActuationCompleted {
        token: ActuationToken,
        outcome: ActuationOutcome,
    },
    ExternalMutationStarted,
    ResumeRequested,
    Tick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerEffect {
    RequestSceneSwitch {
        token: ActuationToken,
        target_scene_name: String,
    },
    CancelDesired {
        through_authority_generation: ControllerGeneration,
    },
    ScheduleWake {
        at: MonotonicTime,
    },
    PublishSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControllerSnapshot {
    pub phase: ControllerPhase,
    pub permit_allowed: bool,
    pub block_reason: Option<BlockReason>,
    pub stable_output_id: Option<String>,
    pub candidate_output_id: Option<String>,
    pub desired_scene_name: Option<String>,
    pub observed_scene: Option<SceneIdentity>,
    pub sensor_capability: Option<SensorCapability>,
    pub topology_revision: Option<TopologyRevision>,
    pub topology_authorized: bool,
    pub connection_generation: Option<ConnectionGeneration>,
    pub pending_actuation_sequence: Option<ActuationSequence>,
    pub resume_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveSensorSession {
    session: SensorSession,
    lease_expires_at: MonotonicTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateState {
    output_id: String,
    scene_name: String,
    first_received_at: MonotonicTime,
    consistent_observations: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DesiredSwitch {
    output_id: String,
    scene_name: String,
    sensor_sequence: ObservationSequence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InFlightSwitch {
    token: ActuationToken,
    output_id: String,
    scene_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PointClassification {
    Interior {
        output_id: String,
        scene_name: String,
    },
    Boundary,
    Gap,
}

pub struct Controller {
    phase: ControllerPhase,
    permit_allowed: bool,
    block_reason: Option<BlockReason>,
    sensor_session: Option<ActiveSensorSession>,
    topology: Option<TopologyAuthorization>,
    last_sensor_sequence: ObservationSequence,
    last_observation: Option<ReceiptStampedObservation>,
    stable_output_id: Option<String>,
    candidate: Option<CandidateState>,
    current_scene: Option<SceneIdentity>,
    available_scenes: BTreeSet<String>,
    observed_scene_collection: Option<SceneCollectionIdentity>,
    connection_generation: Option<ConnectionGeneration>,
    obs_reconciled: bool,
    safety: SafetyState,
    in_flight: Option<InFlightSwitch>,
    latest_desired: Option<DesiredSwitch>,
    manual_hold: bool,
    indeterminate_hold: bool,
    topology_fault_latched: bool,
    scene_binding_invalidated: bool,
    scene_collection_changed: bool,
    lease_expired_latched: bool,
    pointer_stale_latched: bool,
    cooldown_until: Option<MonotonicTime>,
    authority_generation: ControllerGeneration,
    next_actuation_sequence: ActuationSequence,
}

impl Default for Controller {
    fn default() -> Self {
        Self::new()
    }
}

impl Controller {
    pub fn new() -> Self {
        Self {
            phase: ControllerPhase::Off,
            permit_allowed: false,
            block_reason: Some(BlockReason::PermitOff),
            sensor_session: None,
            topology: None,
            last_sensor_sequence: ObservationSequence(0),
            last_observation: None,
            stable_output_id: None,
            candidate: None,
            current_scene: None,
            available_scenes: BTreeSet::new(),
            observed_scene_collection: None,
            connection_generation: None,
            obs_reconciled: false,
            safety: SafetyState::default(),
            in_flight: None,
            latest_desired: None,
            manual_hold: false,
            indeterminate_hold: false,
            topology_fault_latched: false,
            scene_binding_invalidated: false,
            scene_collection_changed: false,
            lease_expired_latched: false,
            pointer_stale_latched: false,
            cooldown_until: None,
            authority_generation: ControllerGeneration(1),
            next_actuation_sequence: ActuationSequence(1),
        }
    }

    pub fn snapshot(&self) -> ControllerSnapshot {
        ControllerSnapshot {
            phase: self.phase,
            permit_allowed: self.permit_allowed,
            block_reason: self.block_reason,
            stable_output_id: self.stable_output_id.clone(),
            candidate_output_id: self.candidate.as_ref().map(|c| c.output_id.clone()),
            desired_scene_name: self
                .latest_desired
                .as_ref()
                .map(|d| d.scene_name.clone())
                .or_else(|| self.in_flight.as_ref().map(|f| f.scene_name.clone())),
            observed_scene: self.current_scene.clone(),
            sensor_capability: self.sensor_session.as_ref().map(|s| s.session.capability),
            topology_revision: self.topology.as_ref().map(|t| t.revision),
            topology_authorized: self.topology.is_some()
                && !self.topology_fault_latched
                && !self.scene_binding_invalidated
                && !self.scene_collection_changed,
            connection_generation: self.connection_generation,
            pending_actuation_sequence: self.in_flight.as_ref().map(|f| f.token.actuation_sequence),
            resume_required: self.manual_hold || self.indeterminate_hold,
        }
    }

    pub(crate) fn scene_name_is_authorized(&self, scene_name: &str) -> bool {
        self.topology.as_ref().is_some_and(|topology| {
            topology
                .outputs
                .values()
                .any(|output| output.scene_name == scene_name)
        })
    }

    pub(crate) fn authorized_scene_missing_from(&self, scenes: &BTreeSet<String>) -> bool {
        self.topology.as_ref().is_some_and(|topology| {
            topology
                .outputs
                .values()
                .any(|output| !scenes.contains(&output.scene_name))
        })
    }

    pub fn transition(
        &mut self,
        now: MonotonicTime,
        input: ControllerInput,
    ) -> Vec<ControllerEffect> {
        let mut effects = Vec::new();
        match input {
            ControllerInput::PermitChanged(allowed) => {
                if self.permit_allowed != allowed {
                    self.permit_allowed = allowed;
                    self.bump_authority(&mut effects);
                    if !allowed {
                        self.phase = ControllerPhase::Off;
                        self.block_reason = Some(BlockReason::PermitOff);
                    } else {
                        self.refresh_phase(now);
                    }
                }
            }
            ControllerInput::SensorSessionStarted(session) => {
                let lease_expires_at = now.add_ms(SENSOR_LEASE_TTL_MS);
                self.sensor_session = Some(ActiveSensorSession {
                    session,
                    lease_expires_at,
                });
                self.last_sensor_sequence = ObservationSequence(0);
                self.last_observation = None;
                self.stable_output_id = None;
                self.candidate = None;
                self.lease_expired_latched = false;
                self.pointer_stale_latched = false;
                effects.push(ControllerEffect::ScheduleWake {
                    at: lease_expires_at,
                });
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
            }
            ControllerInput::SensorCapabilityChanged(heartbeat) => {
                self.handle_sensor_heartbeat(now, heartbeat, &mut effects);
            }
            ControllerInput::SensorObserved(observation) => {
                self.handle_sensor_observation(now, observation, &mut effects);
            }
            ControllerInput::SensorUnavailable { identity } => {
                if self.current_sensor_identity() == Some(identity) {
                    self.sensor_session = None;
                    self.last_observation = None;
                    self.stable_output_id = None;
                    self.bump_authority(&mut effects);
                    self.refresh_phase(now);
                }
            }
            ControllerInput::TopologyVerified(topology) => {
                let changed = self.topology.as_ref() != Some(&topology);
                let had_fault = self.topology_fault_latched;
                let had_resource_latch =
                    self.scene_binding_invalidated || self.scene_collection_changed;
                self.topology = Some(topology);
                self.topology_fault_latched = false;
                if self.obs_reconciled && self.obs_evidence_matches_topology() {
                    self.scene_binding_invalidated = false;
                    self.scene_collection_changed = false;
                }
                if changed
                    || had_fault
                    || (had_resource_latch
                        && !self.scene_binding_invalidated
                        && !self.scene_collection_changed)
                {
                    self.stable_output_id = None;
                    self.bump_authority(&mut effects);
                }
                self.refresh_phase(now);
            }
            ControllerInput::TopologyInvalidated => {
                self.topology_fault_latched = true;
                self.bump_authority(&mut effects);
                self.phase = ControllerPhase::FaultLatched;
                self.block_reason = Some(BlockReason::TopologyMismatch);
            }
            ControllerInput::ObsConnected {
                connection_generation,
            } => {
                self.connection_generation = Some(connection_generation);
                self.current_scene = None;
                self.obs_reconciled = false;
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
            }
            ControllerInput::ObsEvidenceInvalidated => {
                self.obs_reconciled = false;
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
            }
            ControllerInput::ObsReconciled {
                connection_generation,
                scene_collection_identity,
                current_scene,
                available_scenes,
                safety,
            } => {
                let authority_changed = self.connection_generation != Some(connection_generation)
                    || self.observed_scene_collection.as_ref() != Some(&scene_collection_identity)
                    || self.available_scenes != available_scenes
                    || self.safety != safety
                    || !self.obs_reconciled;
                self.connection_generation = Some(connection_generation);
                self.observed_scene_collection = Some(scene_collection_identity);
                self.current_scene = Some(current_scene);
                self.available_scenes = available_scenes;
                self.safety = safety;
                self.obs_reconciled = true;
                let resource_latch_added = self.latch_invalid_obs_resources();
                if authority_changed || resource_latch_added {
                    self.bump_authority(&mut effects);
                }
                self.refresh_phase(now);
            }
            ControllerInput::ObsDisconnected {
                connection_generation,
            } => {
                if self.connection_generation == Some(connection_generation) {
                    self.connection_generation = None;
                    self.obs_reconciled = false;
                    self.bump_authority(&mut effects);
                    self.refresh_phase(now);
                }
            }
            ControllerInput::SceneObserved {
                connection_generation,
                scene,
            } => {
                if self.connection_generation == Some(connection_generation) {
                    self.handle_scene_observed(now, scene, &mut effects);
                }
            }
            ControllerInput::SceneBindingInvalidated => {
                self.scene_binding_invalidated = true;
                self.obs_reconciled = false;
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
            }
            ControllerInput::SceneCollectionChanged {
                scene_collection_identity,
            } => {
                self.observed_scene_collection = Some(scene_collection_identity);
                self.scene_collection_changed = true;
                self.obs_reconciled = false;
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
            }
            ControllerInput::SafetyChanged(safety) => {
                if self.safety != safety {
                    self.safety = safety;
                    self.bump_authority(&mut effects);
                }
                self.refresh_phase(now);
            }
            ControllerInput::ActuationCompleted { token, outcome } => {
                self.handle_actuation_completed(now, token, outcome, &mut effects);
            }
            ControllerInput::ExternalMutationStarted => {
                self.manual_hold = true;
                self.bump_authority(&mut effects);
                self.phase = ControllerPhase::ManualHold;
                self.block_reason = Some(BlockReason::ManualOverride);
            }
            ControllerInput::ResumeRequested => {
                self.manual_hold = false;
                self.indeterminate_hold = false;
                self.bump_authority(&mut effects);
                self.refresh_phase(now);
                self.resume_current_observation(now, &mut effects);
            }
            ControllerInput::Tick => {
                self.handle_tick(now, &mut effects);
            }
        }
        effects.push(ControllerEffect::PublishSnapshot);
        effects
    }

    fn handle_sensor_heartbeat(
        &mut self,
        now: MonotonicTime,
        heartbeat: SensorHeartbeat,
        effects: &mut Vec<ControllerEffect>,
    ) {
        let Some(session) = self.sensor_session.as_ref() else {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::NoSensorSession);
            return;
        };
        if heartbeat.identity != session.session.identity {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::InvalidGeneration);
            return;
        }
        let Some(topology) = self.topology.as_ref() else {
            self.phase = ControllerPhase::Arming;
            self.block_reason = Some(BlockReason::TopologyUnknown);
            return;
        };
        if heartbeat.topology_fingerprint != session.session.topology_fingerprint
            || heartbeat.topology_revision != session.session.topology_revision
            || heartbeat.topology_fingerprint != topology.fingerprint
            || heartbeat.topology_revision != topology.revision
        {
            self.latch_topology_mismatch(effects);
            return;
        }

        let capability_changed = self
            .sensor_session
            .as_ref()
            .is_some_and(|current| current.session.capability != heartbeat.capability);
        let lease_expires_at = now.add_ms(SENSOR_LEASE_TTL_MS);
        if let Some(session) = self.sensor_session.as_mut() {
            session.session.capability = heartbeat.capability;
            session.lease_expires_at = lease_expires_at;
        }
        self.lease_expired_latched = false;
        effects.push(ControllerEffect::ScheduleWake {
            at: lease_expires_at,
        });
        if capability_changed {
            self.bump_authority(effects);
        }
        self.refresh_phase(now);
    }

    fn handle_sensor_observation(
        &mut self,
        now: MonotonicTime,
        received: ReceiptStampedObservation,
        effects: &mut Vec<ControllerEffect>,
    ) {
        let observation = &received.observation;
        let Some(session) = self.sensor_session.as_ref() else {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::NoSensorSession);
            return;
        };
        if observation.identity != session.session.identity {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::InvalidGeneration);
            return;
        }
        if observation.sequence <= self.last_sensor_sequence {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::SensorStale);
            return;
        }
        if received.received_at > now
            || received.received_at.add_ms(OBSERVATION_FRESHNESS_MS) <= now
        {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::SensorStale);
            return;
        }
        let Some(topology) = self.topology.as_ref() else {
            self.phase = ControllerPhase::Arming;
            self.block_reason = Some(BlockReason::TopologyUnknown);
            return;
        };
        if observation.topology_fingerprint != session.session.topology_fingerprint
            || observation.topology_revision != session.session.topology_revision
            || observation.topology_fingerprint != topology.fingerprint
            || observation.topology_revision != topology.revision
        {
            self.latch_topology_mismatch(effects);
            return;
        }
        let classification = topology.classify_point(observation.position);

        self.last_sensor_sequence = observation.sequence;
        self.last_observation = Some(received.clone());
        self.lease_expired_latched = false;
        self.pointer_stale_latched = false;
        let freshness_expires_at = received.received_at.add_ms(OBSERVATION_FRESHNESS_MS);
        let lease_expires_at = received.received_at.add_ms(SENSOR_LEASE_TTL_MS);
        if let Some(session) = self.sensor_session.as_mut() {
            session.lease_expires_at = lease_expires_at;
        }
        effects.push(ControllerEffect::ScheduleWake {
            at: freshness_expires_at,
        });
        effects.push(ControllerEffect::ScheduleWake {
            at: lease_expires_at,
        });

        let (output_id, scene_name) = match classification {
            PointClassification::Boundary => {
                self.candidate = None;
                self.phase = ControllerPhase::HealthHold;
                self.block_reason = Some(BlockReason::PointerBoundary);
                return;
            }
            PointClassification::Gap => {
                self.candidate = None;
                self.phase = ControllerPhase::HealthHold;
                self.block_reason = Some(BlockReason::PointerGap);
                return;
            }
            PointClassification::Interior {
                output_id,
                scene_name,
            } => (output_id, scene_name),
        };

        let observed_scene_matches = self
            .current_scene
            .as_ref()
            .is_some_and(|scene| scene.name == scene_name);
        if self.stable_output_id.as_deref() == Some(output_id.as_str()) || observed_scene_matches {
            self.candidate = None;
            if observed_scene_matches {
                self.stable_output_id = Some(output_id.clone());
            }
            if self.manual_hold {
                self.phase = ControllerPhase::ManualHold;
                self.block_reason = Some(BlockReason::ManualOverride);
            } else {
                self.refresh_phase(now);
            }
            return;
        }

        if !self.permit_allowed {
            self.refresh_phase(now);
            return;
        }

        match self.candidate.as_mut() {
            Some(candidate) if candidate.output_id == output_id => {
                candidate.consistent_observations =
                    candidate.consistent_observations.saturating_add(1);
            }
            _ => {
                self.candidate = Some(CandidateState {
                    output_id,
                    scene_name,
                    first_received_at: received.received_at,
                    consistent_observations: 1,
                });
            }
        }
        self.phase = ControllerPhase::Candidate;
        self.block_reason = self.automatic_block_reason(now);
        self.maybe_complete_candidate(now, effects);
    }

    fn handle_tick(&mut self, now: MonotonicTime, effects: &mut Vec<ControllerEffect>) {
        let lease_expired = self
            .sensor_session
            .as_ref()
            .is_some_and(|session| session.lease_expires_at <= now);
        let pointer_stale = self.last_observation.as_ref().is_some_and(|observation| {
            observation.received_at.add_ms(OBSERVATION_FRESHNESS_MS) <= now
        });
        if lease_expired && !self.lease_expired_latched {
            self.lease_expired_latched = true;
            self.bump_authority(effects);
        }
        if pointer_stale && !self.pointer_stale_latched {
            self.pointer_stale_latched = true;
            self.bump_authority(effects);
        }
        if let Some(session) = self
            .sensor_session
            .as_ref()
            .filter(|session| session.lease_expires_at > now)
        {
            effects.push(ControllerEffect::ScheduleWake {
                at: session.lease_expires_at,
            });
        }
        if let Some(observation) = self
            .last_observation
            .as_ref()
            .filter(|observation| observation.received_at.add_ms(OBSERVATION_FRESHNESS_MS) > now)
        {
            effects.push(ControllerEffect::ScheduleWake {
                at: observation.received_at.add_ms(OBSERVATION_FRESHNESS_MS),
            });
        }
        self.refresh_phase(now);
        self.maybe_complete_candidate(now, effects);
    }

    fn maybe_complete_candidate(
        &mut self,
        now: MonotonicTime,
        effects: &mut Vec<ControllerEffect>,
    ) {
        let Some(candidate) = self.candidate.clone() else {
            return;
        };
        let dwell_until = candidate.first_received_at.add_ms(CANDIDATE_DWELL_MS);
        if candidate.consistent_observations < MIN_CONSISTENT_OBSERVATIONS || now < dwell_until {
            effects.push(ControllerEffect::ScheduleWake { at: dwell_until });
            return;
        }
        if !self.last_observation_is_fresh(now) {
            self.pointer_stale_latched = true;
            self.bump_authority(effects);
            self.refresh_phase(now);
            return;
        }
        if let Some(cooldown_until) = self.cooldown_until {
            if now < cooldown_until {
                effects.push(ControllerEffect::ScheduleWake { at: cooldown_until });
                return;
            }
        }
        let sensor_sequence = self.last_sensor_sequence;
        self.candidate = None;
        if self.manual_hold {
            self.manual_hold = false;
            self.bump_authority(effects);
        }
        self.request_or_queue(
            now,
            DesiredSwitch {
                output_id: candidate.output_id,
                scene_name: candidate.scene_name,
                sensor_sequence,
            },
            effects,
        );
    }

    fn request_or_queue(
        &mut self,
        now: MonotonicTime,
        desired: DesiredSwitch,
        effects: &mut Vec<ControllerEffect>,
    ) {
        if !self.last_observation_is_fresh(now) {
            self.latest_desired = None;
            self.pointer_stale_latched = true;
            self.apply_block_reason(BlockReason::SensorStale);
            return;
        }
        if let Some(reason) = self.automatic_block_reason(now) {
            self.latest_desired = Some(desired);
            self.apply_block_reason(reason);
            return;
        }
        if let Some(current) = self.current_scene.as_ref() {
            if current.name == desired.scene_name {
                self.stable_output_id = Some(desired.output_id);
                self.latest_desired = None;
                self.phase = ControllerPhase::FollowingStable;
                self.block_reason = None;
                return;
            }
        }
        if self.in_flight.is_some() {
            self.latest_desired = Some(desired);
            self.phase = ControllerPhase::SwitchPending;
            self.block_reason = None;
            return;
        }
        if !self.available_scenes.contains(&desired.scene_name) {
            self.latest_desired = Some(desired);
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::TargetUnavailable);
            return;
        }
        let Some(session) = self.sensor_session.as_ref() else {
            return;
        };
        let Some(topology) = self.topology.as_ref() else {
            return;
        };
        let Some(connection_generation) = self.connection_generation else {
            return;
        };
        let token = ActuationToken {
            session_nonce: session.session.identity.session_nonce,
            sensor_nonce: session.session.identity.sensor_nonce,
            sensor_sequence: desired.sensor_sequence,
            topology_revision: topology.revision,
            connection_generation,
            authority_generation: self.authority_generation,
            actuation_sequence: self.next_actuation_sequence,
        };
        self.next_actuation_sequence = self.next_actuation_sequence.next();
        self.in_flight = Some(InFlightSwitch {
            token: token.clone(),
            output_id: desired.output_id,
            scene_name: desired.scene_name.clone(),
        });
        self.latest_desired = None;
        self.phase = ControllerPhase::SwitchPending;
        self.block_reason = None;
        effects.push(ControllerEffect::RequestSceneSwitch {
            token,
            target_scene_name: desired.scene_name,
        });
    }

    fn handle_scene_observed(
        &mut self,
        now: MonotonicTime,
        scene: SceneIdentity,
        effects: &mut Vec<ControllerEffect>,
    ) {
        let previous_name = self.current_scene.as_ref().map(|s| s.name.as_str());
        let expected = self
            .in_flight
            .as_ref()
            .map(|f| f.scene_name.as_str() == scene.name.as_str())
            .unwrap_or(false);
        let changed = previous_name != Some(scene.name.as_str());
        self.current_scene = Some(scene);
        if changed && !expected {
            self.manual_hold = true;
            self.bump_authority(effects);
            self.phase = ControllerPhase::ManualHold;
            self.block_reason = Some(BlockReason::ManualOverride);
        } else {
            self.refresh_phase(now);
        }
    }

    fn handle_actuation_completed(
        &mut self,
        now: MonotonicTime,
        token: ActuationToken,
        outcome: ActuationOutcome,
        effects: &mut Vec<ControllerEffect>,
    ) {
        let Some(in_flight) = self.in_flight.take() else {
            return;
        };
        if in_flight.token != token {
            self.in_flight = Some(in_flight);
            return;
        }
        let authority_current = token.authority_generation == self.authority_generation
            && token.connection_generation == self.connection_generation.unwrap_or_default();
        match outcome {
            ActuationOutcome::Verified { scene, .. } => {
                self.current_scene = Some(scene.clone());
                if authority_current && scene.name == in_flight.scene_name {
                    self.stable_output_id = Some(in_flight.output_id);
                    self.cooldown_until = Some(now.add_ms(POST_SWITCH_COOLDOWN_MS));
                    self.phase = ControllerPhase::FollowingStable;
                    self.block_reason = None;
                }
            }
            ActuationOutcome::NotSent => {}
            ActuationOutcome::Indeterminate => {
                if authority_current {
                    self.indeterminate_hold = true;
                    self.bump_authority(effects);
                    self.phase = ControllerPhase::HealthHold;
                    self.block_reason = Some(BlockReason::ActuationIndeterminate);
                }
            }
            ActuationOutcome::ObservedDifferent(scene) => {
                self.current_scene = Some(scene);
                self.manual_hold = true;
                self.bump_authority(effects);
                self.phase = ControllerPhase::ManualHold;
                self.block_reason = Some(BlockReason::ManualOverride);
            }
        }
        if authority_current && !self.manual_hold && !self.indeterminate_hold {
            if let Some(desired) = self.latest_desired.take() {
                self.request_or_queue(now, desired, effects);
            } else {
                self.refresh_phase(now);
            }
        } else {
            self.refresh_phase(now);
        }
    }

    fn resume_current_observation(
        &mut self,
        now: MonotonicTime,
        effects: &mut Vec<ControllerEffect>,
    ) {
        if !self.last_observation_is_fresh(now) {
            self.refresh_phase(now);
            return;
        }
        let Some(received) = self.last_observation.clone() else {
            return;
        };
        let observation = received.observation;
        let (Some(session), Some(topology)) =
            (self.sensor_session.as_ref(), self.topology.as_ref())
        else {
            return;
        };
        if observation.identity != session.session.identity
            || observation.topology_fingerprint != topology.fingerprint
            || observation.topology_revision != topology.revision
        {
            return;
        }
        let PointClassification::Interior {
            output_id,
            scene_name,
        } = topology.classify_point(observation.position)
        else {
            return;
        };
        self.request_or_queue(
            now,
            DesiredSwitch {
                output_id,
                scene_name,
                sensor_sequence: observation.sequence,
            },
            effects,
        );
    }

    fn automatic_block_reason(&self, now: MonotonicTime) -> Option<BlockReason> {
        if !self.permit_allowed {
            return Some(BlockReason::PermitOff);
        }
        if self.topology_fault_latched {
            return Some(BlockReason::TopologyMismatch);
        }
        if self.scene_collection_changed {
            return Some(BlockReason::SceneCollectionChanged);
        }
        if self.scene_binding_invalidated {
            return Some(BlockReason::SceneBindingInvalidated);
        }
        let Some(session) = self.sensor_session.as_ref() else {
            return Some(BlockReason::NoSensorSession);
        };
        match session.session.capability {
            SensorCapability::Qualified => {}
            SensorCapability::Held => return Some(BlockReason::SensorHeld),
            SensorCapability::Unavailable => return Some(BlockReason::SensorUnavailable),
        }
        if session.lease_expires_at <= now {
            return Some(BlockReason::LeaseExpired);
        }
        let Some(topology) = self.topology.as_ref() else {
            return Some(BlockReason::TopologyUnknown);
        };
        if session.session.topology_fingerprint != topology.fingerprint
            || session.session.topology_revision != topology.revision
        {
            return Some(BlockReason::TopologyMismatch);
        }
        if self.last_observation.is_some() && !self.last_observation_is_fresh(now) {
            return Some(BlockReason::SensorStale);
        }
        if self.connection_generation.is_none() {
            return Some(BlockReason::ObsDisconnected);
        }
        if !self.obs_reconciled {
            return Some(BlockReason::ObsReconciling);
        }
        if self.safety.assignment_active {
            return Some(BlockReason::AssignmentActive);
        }
        if self.safety.obs_file_recording {
            return Some(BlockReason::ObsFileRecording);
        }
        match self.safety.stream {
            StreamSafety::Inactive | StreamSafety::VerifiedLocal => {}
            StreamSafety::External => return Some(BlockReason::StreamExternal),
            StreamSafety::Unknown => return Some(BlockReason::StreamUnknown),
        }
        if self.manual_hold {
            return Some(BlockReason::ManualOverride);
        }
        if self.indeterminate_hold {
            return Some(BlockReason::ActuationIndeterminate);
        }
        None
    }

    fn refresh_phase(&mut self, now: MonotonicTime) {
        if !self.permit_allowed {
            self.phase = ControllerPhase::Off;
            self.block_reason = Some(BlockReason::PermitOff);
            return;
        }
        if self.topology_fault_latched {
            self.phase = ControllerPhase::FaultLatched;
            self.block_reason = Some(BlockReason::TopologyMismatch);
            return;
        }
        if self.scene_collection_changed {
            self.phase = ControllerPhase::FaultLatched;
            self.block_reason = Some(BlockReason::SceneCollectionChanged);
            return;
        }
        if self.scene_binding_invalidated {
            self.phase = ControllerPhase::FaultLatched;
            self.block_reason = Some(BlockReason::SceneBindingInvalidated);
            return;
        }
        if self.manual_hold {
            self.phase = ControllerPhase::ManualHold;
            self.block_reason = Some(BlockReason::ManualOverride);
            return;
        }
        if self.indeterminate_hold {
            self.phase = ControllerPhase::HealthHold;
            self.block_reason = Some(BlockReason::ActuationIndeterminate);
            return;
        }
        if let Some(reason) = self.automatic_block_reason(now) {
            self.apply_block_reason(reason);
            return;
        }
        if self.in_flight.is_some() {
            self.phase = ControllerPhase::SwitchPending;
            self.block_reason = None;
        } else if self.candidate.is_some() {
            self.phase = ControllerPhase::Candidate;
            self.block_reason = None;
        } else if self.stable_output_id.is_some() {
            self.phase = ControllerPhase::FollowingStable;
            self.block_reason = None;
        } else {
            self.phase = ControllerPhase::Arming;
            self.block_reason = None;
        }
    }

    fn apply_block_reason(&mut self, reason: BlockReason) {
        self.block_reason = Some(reason);
        self.phase = match reason {
            BlockReason::PermitOff => ControllerPhase::Off,
            BlockReason::TopologyMismatch
            | BlockReason::SceneBindingInvalidated
            | BlockReason::SceneCollectionChanged => ControllerPhase::FaultLatched,
            BlockReason::AssignmentActive
            | BlockReason::ObsFileRecording
            | BlockReason::StreamExternal
            | BlockReason::StreamUnknown => ControllerPhase::SafetyHold,
            BlockReason::ManualOverride => ControllerPhase::ManualHold,
            BlockReason::ObsReconciling
            | BlockReason::NoSensorSession
            | BlockReason::TopologyUnknown => ControllerPhase::Arming,
            _ => ControllerPhase::HealthHold,
        };
    }

    fn current_sensor_identity(&self) -> Option<SensorIdentity> {
        self.sensor_session
            .as_ref()
            .map(|session| session.session.identity)
    }

    fn last_observation_is_fresh(&self, now: MonotonicTime) -> bool {
        self.last_observation.as_ref().is_some_and(|observation| {
            observation.received_at <= now
                && observation.received_at.add_ms(OBSERVATION_FRESHNESS_MS) > now
        })
    }

    fn latch_topology_mismatch(&mut self, effects: &mut Vec<ControllerEffect>) {
        self.topology_fault_latched = true;
        self.bump_authority(effects);
        self.phase = ControllerPhase::FaultLatched;
        self.block_reason = Some(BlockReason::TopologyMismatch);
    }

    fn obs_evidence_matches_topology(&self) -> bool {
        let Some(topology) = self.topology.as_ref() else {
            return false;
        };
        self.observed_scene_collection.as_ref() == Some(&topology.scene_collection_identity)
            && topology
                .outputs
                .values()
                .all(|output| self.available_scenes.contains(&output.scene_name))
    }

    fn latch_invalid_obs_resources(&mut self) -> bool {
        let Some(topology) = self.topology.as_ref() else {
            return false;
        };
        let collection_invalid =
            self.observed_scene_collection.as_ref() != Some(&topology.scene_collection_identity);
        let binding_invalid = topology
            .outputs
            .values()
            .any(|output| !self.available_scenes.contains(&output.scene_name));
        let changed = (collection_invalid && !self.scene_collection_changed)
            || (binding_invalid && !self.scene_binding_invalidated);
        self.scene_collection_changed |= collection_invalid;
        self.scene_binding_invalidated |= binding_invalid;
        changed
    }

    fn bump_authority(&mut self, effects: &mut Vec<ControllerEffect>) {
        self.authority_generation = self.authority_generation.next();
        self.candidate = None;
        self.latest_desired = None;
        effects.push(ControllerEffect::CancelDesired {
            through_authority_generation: self.authority_generation,
        });
    }
}
