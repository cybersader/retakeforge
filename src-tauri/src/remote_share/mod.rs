//! E2EE, capability-gated Remote Data and Clip Sharing foundation.
//!
//! Security and isolation invariants enforced mechanically:
//! - Separate `remote_releases/` journal + `min_reader_schema` floor (local `releases/` untouched).
//! - Fresh 256-bit key per Release, 64 KiB streaming AEAD chunks, X25519 per-device key wraps.
//! - Zero bearer links or `#key=` fragments; random 128-bit remote object names.
//! - Type-level fail-closed `TransferAdapter::put_sealed(&SealedCiphertext)`.
//! - Shared `BackgroundGovernor` yielding to capture, Live Delay, and Save.
//! - `SuspendedByRestore` fence so replacement-node restores never auto-resume sharing.

pub mod adapter;
#[cfg(feature = "remote-share-iroh")]
pub mod authority;
pub mod config;
pub mod governor;
#[cfg(feature = "remote-share-iroh")]
pub mod handoff;
pub mod identity;
#[cfg(feature = "remote-share-iroh")]
pub mod iroh_service;
#[cfg(feature = "remote-share-iroh")]
pub mod iroh_transport;
pub mod journal;
pub mod mailbox_adapter;
pub mod publish;
pub mod seal;

#[cfg(test)]
mod tests;

use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RemoteShareError {
    #[error("Invalid input: {0}")]
    InvalidInput(String),
    #[error("Unauthorized: {0}")]
    Unauthorized(String),
    #[error("Release grant expired at {0}.")]
    Expired(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Object already exists: {0}")]
    AlreadyExists(String),
    #[error("Unsupported remote_releases schema: library requires {required}, binary supports up to {supported}.")]
    UnsupportedSchema { required: u32, supported: u32 },
    #[error("Cryptographic error: {0}")]
    Crypto(String),
    #[error("Corrupt remote share state: {0}")]
    CorruptState(String),
    #[error("I/O error: {0}")]
    Io(String),
}
