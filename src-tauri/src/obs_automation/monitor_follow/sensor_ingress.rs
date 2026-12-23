use super::controller::{
    ControllerInput, MonotonicTime, ReceiptStampedObservation, SensorHeartbeat, SensorIdentity,
    SensorObservation, SensorSession,
};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SensorIngressEvent {
    SessionStarted {
        session: SensorSession,
        received_at: MonotonicTime,
    },
    Heartbeat {
        heartbeat: SensorHeartbeat,
        received_at: MonotonicTime,
    },
    Unavailable {
        identity: SensorIdentity,
    },
    TopologyInvalidated,
}

impl SensorIngressEvent {
    pub(crate) fn into_controller_input(self) -> (Option<MonotonicTime>, ControllerInput) {
        match self {
            Self::SessionStarted {
                session,
                received_at,
            } => (
                Some(received_at),
                ControllerInput::SensorSessionStarted(session),
            ),
            Self::Heartbeat {
                heartbeat,
                received_at,
            } => (
                Some(received_at),
                ControllerInput::SensorCapabilityChanged(heartbeat),
            ),
            Self::Unavailable { identity } => {
                (None, ControllerInput::SensorUnavailable { identity })
            }
            Self::TopologyInvalidated => (None, ControllerInput::TopologyInvalidated),
        }
    }
}

/// The only handle exposed to future platform sensor adapters.
///
/// It accepts sensor facts, stamps pointer observations with the actor's monotonic clock before
/// queueing, and keeps reliable lifecycle events separate from the coalesced latest-position lane.
#[derive(Clone)]
pub(crate) struct SensorIngress {
    reliable_tx: mpsc::Sender<SensorIngressEvent>,
    observation_tx: watch::Sender<Option<ReceiptStampedObservation>>,
    started_at: tokio::time::Instant,
}

impl SensorIngress {
    pub(crate) fn channel(
        started_at: tokio::time::Instant,
        reliable_capacity: usize,
    ) -> (
        Self,
        mpsc::Receiver<SensorIngressEvent>,
        watch::Receiver<Option<ReceiptStampedObservation>>,
    ) {
        let (reliable_tx, reliable_rx) = mpsc::channel(reliable_capacity);
        let (observation_tx, observation_rx) = watch::channel(None);
        (
            Self {
                reliable_tx,
                observation_tx,
                started_at,
            },
            reliable_rx,
            observation_rx,
        )
    }

    pub(crate) async fn start_session(&self, session: SensorSession) -> Result<(), String> {
        let received_at = self.now();
        self.send_reliable(SensorIngressEvent::SessionStarted {
            session,
            received_at,
        })
        .await
    }

    pub(crate) async fn heartbeat(&self, heartbeat: SensorHeartbeat) -> Result<(), String> {
        let received_at = self.now();
        self.send_reliable(SensorIngressEvent::Heartbeat {
            heartbeat,
            received_at,
        })
        .await
    }

    pub(crate) fn observe(&self, observation: SensorObservation) -> Result<(), String> {
        if self.observation_tx.receiver_count() == 0 {
            return Err("Monitor-follow sensor observation lane is closed.".to_string());
        }
        let received = ReceiptStampedObservation {
            observation,
            received_at: self.now(),
        };
        self.observation_tx.send_if_modified(|current| {
            let should_replace = match current.as_ref() {
                Some(previous)
                    if previous.observation.identity == received.observation.identity =>
                {
                    received.observation.sequence > previous.observation.sequence
                }
                _ => true,
            };
            if should_replace {
                *current = Some(received.clone());
            }
            should_replace
        });
        Ok(())
    }

    pub(crate) async fn unavailable(&self, identity: SensorIdentity) -> Result<(), String> {
        self.send_reliable(SensorIngressEvent::Unavailable { identity })
            .await
    }

    pub(crate) async fn stopped(&self, identity: SensorIdentity) -> Result<(), String> {
        self.unavailable(identity).await
    }

    pub(crate) async fn topology_invalidated(&self) -> Result<(), String> {
        self.send_reliable(SensorIngressEvent::TopologyInvalidated)
            .await
    }

    async fn send_reliable(&self, event: SensorIngressEvent) -> Result<(), String> {
        self.reliable_tx
            .send(event)
            .await
            .map_err(|_| "Monitor-follow sensor control lane is closed.".to_string())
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::obs_automation::monitor_follow::controller::{
        LogicalPoint, ObservationSequence, SensorCapability, SensorNonce, SensorSessionNonce,
        TopologyFingerprint, TopologyRevision,
    };
    use std::time::Duration;

    fn identity(session: u64, sensor: u64) -> SensorIdentity {
        SensorIdentity {
            session_nonce: SensorSessionNonce(session),
            sensor_nonce: SensorNonce(sensor),
        }
    }

    fn session(identity: SensorIdentity) -> SensorSession {
        SensorSession {
            identity,
            capability: SensorCapability::Qualified,
            topology_fingerprint: TopologyFingerprint("topology".to_string()),
            topology_revision: TopologyRevision(1),
        }
    }

    fn heartbeat(identity: SensorIdentity) -> SensorHeartbeat {
        SensorHeartbeat {
            identity,
            capability: SensorCapability::Qualified,
            topology_fingerprint: TopologyFingerprint("topology".to_string()),
            topology_revision: TopologyRevision(1),
        }
    }

    fn observation(identity: SensorIdentity, sequence: u64) -> SensorObservation {
        SensorObservation {
            identity,
            sequence: ObservationSequence(sequence),
            topology_fingerprint: TopologyFingerprint("topology".to_string()),
            topology_revision: TopologyRevision(1),
            position: LogicalPoint::new(20, 20),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn lifecycle_receipt_times_are_stamped_before_queue_delay() {
        let started_at = tokio::time::Instant::now();
        let (ingress, mut reliable, _observations) = SensorIngress::channel(started_at, 4);
        let sensor_identity = identity(1, 1);
        ingress
            .start_session(session(sensor_identity))
            .await
            .unwrap();
        tokio::time::advance(Duration::from_millis(25)).await;
        ingress.heartbeat(heartbeat(sensor_identity)).await.unwrap();
        tokio::time::advance(Duration::from_millis(25)).await;

        assert!(matches!(
            reliable.recv().await.unwrap(),
            SensorIngressEvent::SessionStarted {
                received_at: MonotonicTime(0),
                ..
            }
        ));
        assert!(matches!(
            reliable.recv().await.unwrap(),
            SensorIngressEvent::Heartbeat {
                received_at: MonotonicTime(25),
                ..
            }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn observations_are_receipt_stamped_and_coalesced_by_identity_and_sequence() {
        let started_at = tokio::time::Instant::now();
        let (ingress, _reliable, mut observations) = SensorIngress::channel(started_at, 4);
        let first_identity = identity(1, 1);
        ingress.observe(observation(first_identity, 2)).unwrap();
        tokio::time::advance(Duration::from_millis(25)).await;
        ingress.observe(observation(first_identity, 1)).unwrap();
        let current = observations.borrow_and_update().clone().unwrap();
        assert_eq!(current.observation.sequence, ObservationSequence(2));
        assert_eq!(current.received_at, MonotonicTime(0));

        let replacement_identity = identity(2, 1);
        ingress
            .observe(observation(replacement_identity, 1))
            .unwrap();
        observations.changed().await.unwrap();
        let replacement = observations.borrow_and_update().clone().unwrap();
        assert_eq!(replacement.observation.identity, replacement_identity);
        assert_eq!(replacement.received_at, MonotonicTime(25));
    }
}
