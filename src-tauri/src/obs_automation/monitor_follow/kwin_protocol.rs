use super::controller::{
    LogicalPoint, ObservationSequence, SensorCapability, SensorHeartbeat, SensorIdentity,
    SensorObservation, SensorSession, TopologyFingerprint, TopologyRevision,
};
use super::topology::VersionedTopology;

pub(crate) const KWIN_SENSOR_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ProtocolError {
    #[error("The KWin sensor protocol version is not supported.")]
    UnsupportedVersion,
    #[error("The KWin sensor sender is not the active compositor.")]
    WrongSender,
    #[error("The KWin sensor session is no longer active.")]
    InactiveSession,
    #[error("The KWin sensor session identity does not match.")]
    WrongIdentity,
    #[error("The KWin sensor topology revision is stale.")]
    StaleTopology,
    #[error("The KWin sensor observation sequence was replayed or reordered.")]
    ReplayedObservation,
}

pub(crate) struct KwinProtocolSession {
    sender_unique_name: String,
    identity: SensorIdentity,
    topology_fingerprint: TopologyFingerprint,
    topology_revision: TopologyRevision,
    last_observation_sequence: Option<ObservationSequence>,
    active: bool,
}

impl KwinProtocolSession {
    pub(crate) fn begin(
        protocol_version: u32,
        sender_unique_name: impl Into<String>,
        identity: SensorIdentity,
        topology: &VersionedTopology,
    ) -> Result<Self, ProtocolError> {
        if protocol_version != KWIN_SENSOR_PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion);
        }
        let sender_unique_name = sender_unique_name.into();
        if !sender_unique_name.starts_with(':')
            || sender_unique_name.chars().any(char::is_whitespace)
        {
            return Err(ProtocolError::WrongSender);
        }
        Ok(Self {
            sender_unique_name,
            identity,
            topology_fingerprint: topology.topology.fingerprint.clone(),
            topology_revision: topology.revision,
            last_observation_sequence: None,
            active: true,
        })
    }

    pub(crate) fn sensor_session(&self) -> SensorSession {
        SensorSession {
            identity: self.identity,
            capability: SensorCapability::Qualified,
            topology_fingerprint: self.topology_fingerprint.clone(),
            topology_revision: self.topology_revision,
        }
    }

    pub(crate) fn heartbeat(
        &self,
        sender_unique_name: &str,
        identity: SensorIdentity,
        topology_revision: TopologyRevision,
    ) -> Result<SensorHeartbeat, ProtocolError> {
        self.verify(sender_unique_name, identity, topology_revision)?;
        Ok(SensorHeartbeat {
            identity: self.identity,
            capability: SensorCapability::Qualified,
            topology_fingerprint: self.topology_fingerprint.clone(),
            topology_revision: self.topology_revision,
        })
    }

    pub(crate) fn observe(
        &mut self,
        sender_unique_name: &str,
        identity: SensorIdentity,
        topology_revision: TopologyRevision,
        sequence: ObservationSequence,
        position: LogicalPoint,
    ) -> Result<SensorObservation, ProtocolError> {
        self.verify(sender_unique_name, identity, topology_revision)?;
        if self
            .last_observation_sequence
            .is_some_and(|previous| sequence <= previous)
        {
            return Err(ProtocolError::ReplayedObservation);
        }
        self.last_observation_sequence = Some(sequence);
        Ok(SensorObservation {
            identity: self.identity,
            sequence,
            topology_fingerprint: self.topology_fingerprint.clone(),
            topology_revision: self.topology_revision,
            position,
        })
    }

    pub(crate) fn invalidate(&mut self) -> SensorIdentity {
        self.active = false;
        self.identity
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    fn verify(
        &self,
        sender_unique_name: &str,
        identity: SensorIdentity,
        topology_revision: TopologyRevision,
    ) -> Result<(), ProtocolError> {
        if !self.active {
            return Err(ProtocolError::InactiveSession);
        }
        if sender_unique_name != self.sender_unique_name {
            return Err(ProtocolError::WrongSender);
        }
        if identity != self.identity {
            return Err(ProtocolError::WrongIdentity);
        }
        if topology_revision != self.topology_revision {
            return Err(ProtocolError::StaleTopology);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obs_automation::monitor_follow::controller::{
        LogicalRect, SensorNonce, SensorSessionNonce,
    };
    use crate::obs_automation::monitor_follow::topology::{
        PlatformOutputFact, PlatformTopologyReport, TopologyTracker,
        PLATFORM_TOPOLOGY_PROTOCOL_VERSION,
    };

    const SENDER: &str = ":1.42";

    fn identity(session: u64, sensor: u64) -> SensorIdentity {
        SensorIdentity {
            session_nonce: SensorSessionNonce(session),
            sensor_nonce: SensorNonce(sensor),
        }
    }

    fn topology(width: i32) -> VersionedTopology {
        let mut tracker = TopologyTracker::default();
        tracker
            .apply(PlatformTopologyReport {
                protocol_version: PLATFORM_TOPOLOGY_PROTOCOL_VERSION,
                outputs: vec![PlatformOutputFact {
                    output_id: "SYNTHETIC-1".to_string(),
                    manufacturer: Some("Synthetic Vendor".to_string()),
                    model: Some("Synthetic Panel".to_string()),
                    serial_number: Some("synthetic-serial".to_string()),
                    logical_bounds: LogicalRect {
                        x: -width,
                        y: 0,
                        width,
                        height: 1080,
                    },
                    device_pixel_ratio: 1.0,
                }],
            })
            .unwrap()
    }

    fn session() -> KwinProtocolSession {
        KwinProtocolSession::begin(
            KWIN_SENSOR_PROTOCOL_VERSION,
            SENDER,
            identity(10, 20),
            &topology(1920),
        )
        .unwrap()
    }

    #[test]
    fn begin_rejects_protocol_mismatch_and_blank_sender() {
        assert_eq!(
            KwinProtocolSession::begin(99, SENDER, identity(1, 2), &topology(1920))
                .err()
                .unwrap(),
            ProtocolError::UnsupportedVersion
        );
        for sender in [" ", "org.kde.KWin", ":1.42 bad"] {
            assert_eq!(
                KwinProtocolSession::begin(
                    KWIN_SENSOR_PROTOCOL_VERSION,
                    sender,
                    identity(1, 2),
                    &topology(1920),
                )
                .err()
                .unwrap(),
                ProtocolError::WrongSender
            );
        }
    }

    #[test]
    fn session_builds_controller_facts_from_trusted_state() {
        let mut protocol = session();
        let started = protocol.sensor_session();
        assert_eq!(started.identity, identity(10, 20));
        assert_eq!(started.capability, SensorCapability::Qualified);
        assert_eq!(started.topology_revision, TopologyRevision(1));

        let heartbeat = protocol
            .heartbeat(SENDER, identity(10, 20), TopologyRevision(1))
            .unwrap();
        assert_eq!(heartbeat.topology_fingerprint, started.topology_fingerprint);

        let observation = protocol
            .observe(
                SENDER,
                identity(10, 20),
                TopologyRevision(1),
                ObservationSequence(1),
                LogicalPoint::new(-100, 200),
            )
            .unwrap();
        assert_eq!(observation.position, LogicalPoint::new(-100, 200));
        assert_eq!(
            observation.topology_fingerprint,
            started.topology_fingerprint
        );
    }

    #[test]
    fn wrong_sender_identity_and_revision_fail_closed() {
        let mut protocol = session();
        assert_eq!(
            protocol
                .observe(
                    ":1.99",
                    identity(10, 20),
                    TopologyRevision(1),
                    ObservationSequence(1),
                    LogicalPoint::new(0, 0),
                )
                .unwrap_err(),
            ProtocolError::WrongSender
        );
        assert_eq!(
            protocol
                .heartbeat(SENDER, identity(10, 21), TopologyRevision(1))
                .unwrap_err(),
            ProtocolError::WrongIdentity
        );
        assert_eq!(
            protocol
                .heartbeat(SENDER, identity(10, 20), TopologyRevision(2))
                .unwrap_err(),
            ProtocolError::StaleTopology
        );
    }

    #[test]
    fn repeated_and_out_of_order_observations_are_rejected() {
        let mut protocol = session();
        for sequence in [2, 3] {
            protocol
                .observe(
                    SENDER,
                    identity(10, 20),
                    TopologyRevision(1),
                    ObservationSequence(sequence),
                    LogicalPoint::new(0, 0),
                )
                .unwrap();
        }
        for sequence in [3, 2, 1] {
            assert_eq!(
                protocol
                    .observe(
                        SENDER,
                        identity(10, 20),
                        TopologyRevision(1),
                        ObservationSequence(sequence),
                        LogicalPoint::new(0, 0),
                    )
                    .unwrap_err(),
                ProtocolError::ReplayedObservation
            );
        }
    }

    #[test]
    fn invalidation_blocks_heartbeat_and_observation_before_replacement() {
        let mut protocol = session();
        assert_eq!(protocol.invalidate(), identity(10, 20));
        assert!(!protocol.is_active());
        assert_eq!(
            protocol
                .heartbeat(SENDER, identity(10, 20), TopologyRevision(1))
                .unwrap_err(),
            ProtocolError::InactiveSession
        );
        assert_eq!(
            protocol
                .observe(
                    SENDER,
                    identity(10, 20),
                    TopologyRevision(1),
                    ObservationSequence(1),
                    LogicalPoint::new(0, 0),
                )
                .unwrap_err(),
            ProtocolError::InactiveSession
        );
    }

    #[test]
    fn a_new_app_session_rejects_replayed_old_nonces() {
        let old_identity = identity(10, 20);
        let mut restarted = KwinProtocolSession::begin(
            KWIN_SENSOR_PROTOCOL_VERSION,
            SENDER,
            identity(11, 21),
            &topology(1920),
        )
        .unwrap();
        assert_eq!(
            restarted
                .observe(
                    SENDER,
                    old_identity,
                    TopologyRevision(1),
                    ObservationSequence(50),
                    LogicalPoint::new(0, 0),
                )
                .unwrap_err(),
            ProtocolError::WrongIdentity
        );
    }
}
