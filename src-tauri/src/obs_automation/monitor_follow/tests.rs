use super::controller::*;
use std::collections::BTreeSet;

const SESSION_NONCE: u64 = 10;
const SENSOR_NONCE: u64 = 20;
const COLLECTION: &str = "Collection A";

fn time(ms: u64) -> MonotonicTime {
    MonotonicTime(ms)
}

fn identity(session_nonce: u64, sensor_nonce: u64) -> SensorIdentity {
    SensorIdentity {
        session_nonce: SensorSessionNonce(session_nonce),
        sensor_nonce: SensorNonce(sensor_nonce),
    }
}

fn safe() -> SafetyState {
    SafetyState {
        assignment_active: false,
        obs_file_recording: false,
        stream: StreamSafety::Inactive,
    }
}

fn output(scene: &str, bounds: LogicalRect) -> AuthorizedOutput {
    AuthorizedOutput::new(scene, bounds).unwrap()
}

fn topology() -> TopologyAuthorization {
    TopologyAuthorization::new(
        "topology-1",
        TopologyRevision(1),
        COLLECTION,
        [
            (
                "output-a".to_string(),
                output("Scene A", LogicalRect::new(-1920, 0, 1920, 1080).unwrap()),
            ),
            (
                "output-b".to_string(),
                output("Scene B", LogicalRect::new(0, 0, 1920, 1080).unwrap()),
            ),
            (
                "output-c".to_string(),
                output("Scene C", LogicalRect::new(1920, 0, 1920, 1080).unwrap()),
            ),
        ],
    )
    .unwrap()
}

fn topology_for_collection(collection: &str) -> TopologyAuthorization {
    let topology = topology();
    TopologyAuthorization::new(
        topology.fingerprint.0,
        topology.revision,
        collection,
        topology.outputs,
    )
    .unwrap()
}

fn session_with_identity(identity: SensorIdentity) -> SensorSession {
    SensorSession {
        identity,
        capability: SensorCapability::Qualified,
        topology_fingerprint: TopologyFingerprint("topology-1".to_string()),
        topology_revision: TopologyRevision(1),
    }
}

fn session() -> SensorSession {
    session_with_identity(identity(SESSION_NONCE, SENSOR_NONCE))
}

fn heartbeat(identity: SensorIdentity, capability: SensorCapability) -> SensorHeartbeat {
    SensorHeartbeat {
        identity,
        capability,
        topology_fingerprint: TopologyFingerprint("topology-1".to_string()),
        topology_revision: TopologyRevision(1),
    }
}

fn point(output_id: &str) -> LogicalPoint {
    match output_id {
        "output-a" => LogicalPoint::new(-960, 540),
        "output-b" => LogicalPoint::new(960, 540),
        "output-c" => LogicalPoint::new(2880, 540),
        _ => panic!("unknown output fixture"),
    }
}

fn observed(
    identity: SensorIdentity,
    sequence: u64,
    received_at: u64,
    position: LogicalPoint,
) -> ReceiptStampedObservation {
    ReceiptStampedObservation {
        observation: SensorObservation {
            identity,
            sequence: ObservationSequence(sequence),
            topology_fingerprint: TopologyFingerprint("topology-1".to_string()),
            topology_revision: TopologyRevision(1),
            position,
        },
        received_at: time(received_at),
    }
}

fn sample(sequence: u64, received_at: u64, output_id: &str) -> ReceiptStampedObservation {
    observed(
        identity(SESSION_NONCE, SENSOR_NONCE),
        sequence,
        received_at,
        point(output_id),
    )
}

fn available_scenes() -> BTreeSet<String> {
    ["Scene A", "Scene B", "Scene C"]
        .into_iter()
        .map(str::to_string)
        .collect()
}

fn reconcile(
    controller: &mut Controller,
    at: u64,
    collection: &str,
    scenes: BTreeSet<String>,
) -> Vec<ControllerEffect> {
    controller.transition(
        time(at),
        ControllerInput::ObsReconciled {
            connection_generation: ConnectionGeneration(30),
            scene_collection_identity: SceneCollectionIdentity::new(collection).unwrap(),
            current_scene: SceneIdentity::named("Scene A"),
            available_scenes: scenes,
            safety: safe(),
        },
    )
}

fn boot() -> Controller {
    let mut controller = Controller::new();
    controller.transition(time(0), ControllerInput::TopologyVerified(topology()));
    controller.transition(time(0), ControllerInput::SensorSessionStarted(session()));
    controller.transition(
        time(0),
        ControllerInput::ObsConnected {
            connection_generation: ConnectionGeneration(30),
        },
    );
    reconcile(&mut controller, 0, COLLECTION, available_scenes());
    controller.transition(time(0), ControllerInput::PermitChanged(true));
    controller.transition(
        time(1),
        ControllerInput::SensorObserved(sample(1, 1, "output-a")),
    );
    assert_eq!(
        controller.snapshot().phase,
        ControllerPhase::FollowingStable
    );
    controller
}

fn scene_request(effects: &[ControllerEffect]) -> Option<(ActuationToken, String)> {
    effects.iter().find_map(|effect| match effect {
        ControllerEffect::RequestSceneSwitch {
            token,
            target_scene_name,
        } => Some((token.clone(), target_scene_name.clone())),
        _ => None,
    })
}

fn has_cancel(effects: &[ControllerEffect]) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, ControllerEffect::CancelDesired { .. }))
}

fn has_wake_at(effects: &[ControllerEffect], expected: MonotonicTime) -> bool {
    effects
        .iter()
        .any(|effect| matches!(effect, ControllerEffect::ScheduleWake { at } if *at == expected))
}

fn qualify(
    controller: &mut Controller,
    start_sequence: u64,
    start_time: u64,
    output_id: &str,
) -> Vec<ControllerEffect> {
    controller.transition(
        time(start_time),
        ControllerInput::SensorObserved(sample(start_sequence, start_time, output_id)),
    );
    controller.transition(
        time(start_time + 90),
        ControllerInput::SensorObserved(sample(start_sequence + 1, start_time + 90, output_id)),
    );
    controller.transition(
        time(start_time + CANDIDATE_DWELL_MS),
        ControllerInput::SensorObserved(sample(
            start_sequence + 2,
            start_time + CANDIDATE_DWELL_MS,
            output_id,
        )),
    )
}

#[test]
fn permit_defaults_off_and_snapshot_shape_is_preserved() {
    let controller = Controller::new();
    let snapshot = controller.snapshot();
    assert_eq!(snapshot.phase, ControllerPhase::Off);
    assert_eq!(snapshot.block_reason, Some(BlockReason::PermitOff));
    assert_eq!(snapshot.stable_output_id, None);
    assert_eq!(snapshot.candidate_output_id, None);
    assert_eq!(snapshot.desired_scene_name, None);
    assert_eq!(snapshot.pending_actuation_sequence, None);
    assert!(!snapshot.resume_required);
}

#[test]
fn controller_authors_fixed_freshness_and_lease_deadlines() {
    let mut controller = Controller::new();
    let started = controller.transition(time(40), ControllerInput::SensorSessionStarted(session()));
    assert!(has_wake_at(&started, time(40 + SENSOR_LEASE_TTL_MS)));

    controller.transition(time(40), ControllerInput::TopologyVerified(topology()));
    let accepted = controller.transition(
        time(100),
        ControllerInput::SensorObserved(sample(1, 100, "output-a")),
    );
    assert!(has_wake_at(&accepted, time(100 + OBSERVATION_FRESHNESS_MS)));
    assert!(has_wake_at(&accepted, time(100 + SENSOR_LEASE_TTL_MS)));
}

#[test]
fn future_and_stale_receipts_are_rejected_and_renew_nothing() {
    let mut controller = Controller::new();
    controller.transition(time(0), ControllerInput::TopologyVerified(topology()));
    controller.transition(time(0), ControllerInput::SensorSessionStarted(session()));
    controller.transition(time(0), ControllerInput::PermitChanged(true));
    controller.transition(
        time(100),
        ControllerInput::SensorObserved(sample(1, 100, "output-a")),
    );

    let future = controller.transition(
        time(200),
        ControllerInput::SensorObserved(sample(2, 201, "output-b")),
    );
    assert!(scene_request(&future).is_none());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SensorStale)
    );

    let stale = controller.transition(
        time(600),
        ControllerInput::SensorObserved(sample(2, 100, "output-b")),
    );
    assert!(scene_request(&stale).is_none());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SensorStale)
    );

    controller.transition(time(1_100), ControllerInput::Tick);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::LeaseExpired)
    );
}

#[test]
fn heartbeat_renews_liveness_but_not_pointer_freshness() {
    let mut controller = boot();
    let heartbeat_effects = controller.transition(
        time(450),
        ControllerInput::SensorCapabilityChanged(heartbeat(
            identity(SESSION_NONCE, SENSOR_NONCE),
            SensorCapability::Qualified,
        )),
    );
    assert!(has_wake_at(
        &heartbeat_effects,
        time(450 + SENSOR_LEASE_TTL_MS)
    ));
    assert!(!has_cancel(&heartbeat_effects));

    controller.transition(time(501), ControllerInput::Tick);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SensorStale)
    );
    controller.transition(time(1_449), ControllerInput::Tick);
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::LeaseExpired)
    );
    controller.transition(time(1_450), ControllerInput::Tick);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::LeaseExpired)
    );
}

#[test]
fn wrong_identity_and_topology_samples_renew_nothing() {
    let mut controller = Controller::new();
    controller.transition(time(0), ControllerInput::TopologyVerified(topology()));
    controller.transition(time(0), ControllerInput::SensorSessionStarted(session()));
    controller.transition(time(0), ControllerInput::PermitChanged(true));
    let wrong_identity = observed(identity(99, SENSOR_NONCE), 1, 900, point("output-a"));
    controller.transition(time(900), ControllerInput::SensorObserved(wrong_identity));
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::InvalidGeneration)
    );
    controller.transition(time(1_000), ControllerInput::Tick);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::LeaseExpired)
    );

    let mut controller = Controller::new();
    controller.transition(time(0), ControllerInput::TopologyVerified(topology()));
    controller.transition(time(0), ControllerInput::SensorSessionStarted(session()));
    controller.transition(time(0), ControllerInput::PermitChanged(true));
    let mut drifted = sample(1, 900, "output-a");
    drifted.observation.topology_fingerprint = TopologyFingerprint("other".to_string());
    controller.transition(time(900), ControllerInput::SensorObserved(drifted));
    assert_eq!(controller.snapshot().phase, ControllerPhase::FaultLatched);
    controller.transition(time(1_000), ControllerInput::Tick);
    assert_eq!(controller.snapshot().phase, ControllerPhase::FaultLatched);
}

#[test]
fn both_session_and_sensor_nonces_prevent_reuse() {
    let mut controller = Controller::new();
    controller.transition(time(0), ControllerInput::TopologyVerified(topology()));
    let first_identity = identity(10, 20);
    controller.transition(
        time(0),
        ControllerInput::SensorSessionStarted(session_with_identity(first_identity)),
    );
    controller.transition(
        time(1),
        ControllerInput::SensorObserved(observed(first_identity, 1, 1, point("output-a"))),
    );

    let replacement_identity = identity(11, 20);
    controller.transition(
        time(10),
        ControllerInput::SensorSessionStarted(session_with_identity(replacement_identity)),
    );
    controller.transition(
        time(11),
        ControllerInput::SensorObserved(observed(first_identity, 2, 11, point("output-b"))),
    );
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::InvalidGeneration)
    );
    controller.transition(
        time(12),
        ControllerInput::SensorObserved(observed(replacement_identity, 1, 12, point("output-a"))),
    );
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::InvalidGeneration)
    );

    controller.transition(
        time(13),
        ControllerInput::SensorUnavailable {
            identity: first_identity,
        },
    );
    assert!(controller.snapshot().sensor_capability.is_some());
}

#[test]
fn candidate_requires_three_observations_and_uses_receipt_time_for_dwell() {
    let mut controller = boot();
    controller.transition(
        time(250),
        ControllerInput::SensorObserved(sample(2, 100, "output-b")),
    );
    controller.transition(
        time(250),
        ControllerInput::SensorObserved(sample(3, 190, "output-b")),
    );
    let effects = controller.transition(
        time(280),
        ControllerInput::SensorObserved(sample(4, 280, "output-b")),
    );
    let (_, target) = scene_request(&effects).expect("receipt dwell should qualify at 280ms");
    assert_eq!(target, "Scene B");
}

#[test]
fn candidate_completion_and_queued_dispatch_recheck_freshness() {
    let mut controller = boot();
    controller.transition(
        time(100),
        ControllerInput::SensorObserved(sample(2, 100, "output-b")),
    );
    controller.transition(
        time(190),
        ControllerInput::SensorObserved(sample(3, 190, "output-b")),
    );
    controller.transition(
        time(279),
        ControllerInput::SensorObserved(sample(4, 279, "output-b")),
    );
    let stale_wake = controller.transition(time(779), ControllerInput::Tick);
    assert!(scene_request(&stale_wake).is_none());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SensorStale)
    );
}

#[test]
fn resume_cannot_reuse_an_old_observation() {
    let mut controller = boot();
    controller.transition(time(100), ControllerInput::ExternalMutationStarted);
    controller.transition(
        time(110),
        ControllerInput::SceneObserved {
            connection_generation: ConnectionGeneration(30),
            scene: SceneIdentity::named("Manual Scene"),
        },
    );
    controller.transition(
        time(120),
        ControllerInput::SensorObserved(sample(2, 120, "output-a")),
    );
    let resumed = controller.transition(time(620), ControllerInput::ResumeRequested);
    assert!(scene_request(&resumed).is_none());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SensorStale)
    );
    assert!(!controller.snapshot().resume_required);
}

#[test]
fn fresh_resume_reconciles_the_latest_point() {
    let mut controller = boot();
    controller.transition(time(100), ControllerInput::ExternalMutationStarted);
    controller.transition(
        time(110),
        ControllerInput::SceneObserved {
            connection_generation: ConnectionGeneration(30),
            scene: SceneIdentity::named("Manual Scene"),
        },
    );
    controller.transition(
        time(120),
        ControllerInput::SensorObserved(sample(2, 120, "output-a")),
    );
    let resumed = controller.transition(time(130), ControllerInput::ResumeRequested);
    let (_, target) = scene_request(&resumed).expect("fresh point should be eligible on Resume");
    assert_eq!(target, "Scene A");
}

#[test]
fn negative_origins_half_open_edges_boundaries_gaps_and_tiny_outputs_fail_closed() {
    let topology = topology();
    assert!(matches!(
        topology.classify_point(LogicalPoint::new(-1908, 12)),
        PointClassification::Interior { ref output_id, .. } if output_id == "output-a"
    ));
    assert_eq!(
        topology.classify_point(LogicalPoint::new(-1920, 540)),
        PointClassification::Boundary
    );
    assert_eq!(
        topology.classify_point(LogicalPoint::new(-1, 540)),
        PointClassification::Boundary
    );
    assert_eq!(
        topology.classify_point(LogicalPoint::new(0, 540)),
        PointClassification::Boundary
    );
    assert!(matches!(
        topology.classify_point(LogicalPoint::new(12, 540)),
        PointClassification::Interior { ref output_id, .. } if output_id == "output-b"
    ));
    assert_eq!(
        topology.classify_point(LogicalPoint::new(5_000, 500)),
        PointClassification::Gap
    );

    let tiny = TopologyAuthorization::new(
        "tiny",
        TopologyRevision(1),
        COLLECTION,
        [(
            "tiny".to_string(),
            output("Tiny", LogicalRect::new(0, 0, 23, 23).unwrap()),
        )],
    )
    .unwrap();
    assert_eq!(
        tiny.classify_point(LogicalPoint::new(11, 11)),
        PointClassification::Boundary
    );
}

#[test]
fn topology_validation_rejects_blank_invalid_duplicate_and_overlapping_geometry() {
    assert!(TopologyAuthorization::new(
        "",
        TopologyRevision(1),
        COLLECTION,
        [(
            "a".to_string(),
            output("A", LogicalRect::new(0, 0, 10, 10).unwrap())
        )],
    )
    .is_err());
    assert!(TopologyAuthorization::new(
        "topology",
        TopologyRevision(1),
        "  ",
        [(
            "a".to_string(),
            output("A", LogicalRect::new(0, 0, 10, 10).unwrap())
        )],
    )
    .is_err());
    assert!(LogicalRect::new(0, 0, 0, 10).is_err());
    assert!(AuthorizedOutput::new(" ", LogicalRect::new(0, 0, 10, 10).unwrap()).is_err());

    let duplicate = TopologyAuthorization::new(
        "topology",
        TopologyRevision(1),
        COLLECTION,
        [
            (
                "same".to_string(),
                output("A", LogicalRect::new(0, 0, 10, 10).unwrap()),
            ),
            (
                "same".to_string(),
                output("B", LogicalRect::new(20, 0, 10, 10).unwrap()),
            ),
        ],
    );
    assert!(duplicate.is_err());

    let overlap = TopologyAuthorization::new(
        "topology",
        TopologyRevision(1),
        COLLECTION,
        [
            (
                "a".to_string(),
                output("A", LogicalRect::new(0, 0, 100, 100).unwrap()),
            ),
            (
                "b".to_string(),
                output("B", LogicalRect::new(99, 0, 100, 100).unwrap()),
            ),
        ],
    );
    assert!(overlap.is_err());

    let touching = TopologyAuthorization::new(
        "topology",
        TopologyRevision(1),
        COLLECTION,
        [
            (
                "a".to_string(),
                output("A", LogicalRect::new(0, 0, 100, 100).unwrap()),
            ),
            (
                "b".to_string(),
                output("B", LogicalRect::new(100, 0, 100, 100).unwrap()),
            ),
        ],
    );
    assert!(touching.is_ok());
}

#[test]
fn bound_scene_loss_latches_cancels_and_requires_explicit_reverification() {
    let mut controller = boot();
    let effects = qualify(&mut controller, 2, 100, "output-b");
    let (token, _) = scene_request(&effects).expect("switch should be in flight");

    let invalidated = controller.transition(time(281), ControllerInput::SceneBindingInvalidated);
    assert!(has_cancel(&invalidated));
    assert_eq!(controller.snapshot().phase, ControllerPhase::FaultLatched);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneBindingInvalidated)
    );

    let late = controller.transition(
        time(282),
        ControllerInput::ActuationCompleted {
            token,
            outcome: ActuationOutcome::Verified {
                scene: SceneIdentity::named("Scene B"),
                event_observed: true,
            },
        },
    );
    assert!(scene_request(&late).is_none());
    assert_ne!(
        controller.snapshot().stable_output_id.as_deref(),
        Some("output-b")
    );

    reconcile(&mut controller, 300, COLLECTION, available_scenes());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneBindingInvalidated)
    );
    controller.transition(time(301), ControllerInput::TopologyVerified(topology()));
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneBindingInvalidated)
    );
}

#[test]
fn reconciliation_detects_missing_bound_scene_and_latches() {
    let mut controller = boot();
    controller.transition(time(10), ControllerInput::ObsEvidenceInvalidated);
    let mut scenes = available_scenes();
    scenes.remove("Scene B");
    reconcile(&mut controller, 11, COLLECTION, scenes);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneBindingInvalidated)
    );
}

#[test]
fn scene_collection_change_latches_until_matching_authorization_is_reverified() {
    let mut controller = boot();
    let effects = qualify(&mut controller, 2, 100, "output-b");
    let (token, _) = scene_request(&effects).expect("switch should be in flight");
    let changed = controller.transition(
        time(281),
        ControllerInput::SceneCollectionChanged {
            scene_collection_identity: SceneCollectionIdentity::new("Collection B").unwrap(),
        },
    );
    assert!(has_cancel(&changed));
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneCollectionChanged)
    );
    controller.transition(
        time(282),
        ControllerInput::ActuationCompleted {
            token,
            outcome: ActuationOutcome::Verified {
                scene: SceneIdentity::named("Scene B"),
                event_observed: true,
            },
        },
    );
    assert_ne!(
        controller.snapshot().stable_output_id.as_deref(),
        Some("output-b")
    );

    reconcile(&mut controller, 300, "Collection B", available_scenes());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneCollectionChanged)
    );
    controller.transition(
        time(301),
        ControllerInput::TopologyVerified(topology_for_collection("Collection B")),
    );
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneCollectionChanged)
    );
}

#[test]
fn unrelated_scene_inventory_change_reconciles_without_resource_latch() {
    let mut controller = boot();
    controller.transition(time(100), ControllerInput::ObsEvidenceInvalidated);
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::ObsReconciling)
    );
    let mut scenes = available_scenes();
    scenes.insert("Unrelated Scene".to_string());
    reconcile(&mut controller, 101, COLLECTION, scenes);
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneBindingInvalidated)
    );
    assert_ne!(
        controller.snapshot().block_reason,
        Some(BlockReason::SceneCollectionChanged)
    );
}

#[test]
fn one_in_flight_latest_wins_and_manual_changes_do_not_snap_back() {
    let mut controller = boot();
    let effects = qualify(&mut controller, 2, 100, "output-b");
    let (token_b, target_b) = scene_request(&effects).expect("B should be requested");
    assert_eq!(target_b, "Scene B");

    let effects = qualify(&mut controller, 5, 300, "output-c");
    assert!(scene_request(&effects).is_none());
    assert_eq!(
        controller.snapshot().desired_scene_name.as_deref(),
        Some("Scene C")
    );

    let completion = controller.transition(
        time(481),
        ControllerInput::ActuationCompleted {
            token: token_b,
            outcome: ActuationOutcome::Verified {
                scene: SceneIdentity::named("Scene B"),
                event_observed: true,
            },
        },
    );
    let (_, target_c) = scene_request(&completion).expect("latest target should follow B");
    assert_eq!(target_c, "Scene C");

    let manual = controller.transition(
        time(482),
        ControllerInput::SceneObserved {
            connection_generation: ConnectionGeneration(30),
            scene: SceneIdentity::named("Manual Scene"),
        },
    );
    assert!(scene_request(&manual).is_none());
    assert_eq!(controller.snapshot().phase, ControllerPhase::ManualHold);
    assert!(controller.snapshot().resume_required);
}

#[test]
fn unsafe_recording_states_block_automatic_switching() {
    let cases = [
        (
            SafetyState {
                assignment_active: true,
                ..safe()
            },
            BlockReason::AssignmentActive,
        ),
        (
            SafetyState {
                obs_file_recording: true,
                ..safe()
            },
            BlockReason::ObsFileRecording,
        ),
        (
            SafetyState {
                stream: StreamSafety::Unknown,
                ..safe()
            },
            BlockReason::StreamUnknown,
        ),
        (
            SafetyState {
                stream: StreamSafety::External,
                ..safe()
            },
            BlockReason::StreamExternal,
        ),
    ];

    for (safety, reason) in cases {
        let mut controller = boot();
        controller.transition(time(50), ControllerInput::SafetyChanged(safety));
        let effects = qualify(&mut controller, 2, 100, "output-b");
        assert!(scene_request(&effects).is_none());
        assert_eq!(controller.snapshot().phase, ControllerPhase::SafetyHold);
        assert_eq!(controller.snapshot().block_reason, Some(reason));
    }
}

#[test]
fn indeterminate_completion_never_retries() {
    let mut controller = boot();
    let effects = qualify(&mut controller, 2, 100, "output-b");
    let (token, _) = scene_request(&effects).expect("switch should be requested");
    let completion = controller.transition(
        time(281),
        ControllerInput::ActuationCompleted {
            token,
            outcome: ActuationOutcome::Indeterminate,
        },
    );
    assert!(scene_request(&completion).is_none());
    assert_eq!(
        controller.snapshot().block_reason,
        Some(BlockReason::ActuationIndeterminate)
    );
    assert!(controller.snapshot().resume_required);
}
