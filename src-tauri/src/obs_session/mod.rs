//! Shared OBS connection, transport, and read-only evidence foundation.
//!
//! Session lifetimes remain owned by their consumers: monitor follow keeps its persistent
//! low-volume event session, audio metering keeps its high-volume session, and control commands
//! connect per call. This module owns the common endpoint, runtime credential memory, connection
//! construction, effect vocabulary, and the single mutation gate.

mod connection;
pub(crate) mod digest;
pub(crate) mod evidence;
pub(crate) mod integration_report;
#[cfg(test)]
pub(crate) mod test_support;
mod transport;

pub use connection::ObsSessionHub;
pub(crate) use connection::{ConnectFailure, ObsConnectionOptions, DEFAULT_CONNECT_TIMEOUT};
#[cfg(test)]
pub(crate) use transport::ObsOutputState;
pub(crate) use transport::{
    request_with_deadline, ConnectFuture, ConnectedObsSession, CreateAttempt, CreateRejection,
    EventStream, ObsConnector, ObsMutationTransport, ObsReadTransport, ObsSessionEvent,
    ProductionObsConnector, ProductionObsTransport, SceneInventoryMutation, SetAttempt,
    TransportFuture,
};
pub use transport::{SceneCollectionIdentity, SceneIdentity};

use serde::{Deserialize, Serialize};

/// Generation of the currently accepted persistent OBS connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct ConnectionGeneration(pub u64);
