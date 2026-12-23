//! One authenticated pull per QUIC connection. Only explicitly supplied IPs
//! and the operator's relay are dialled; no public discovery or bearer tickets.

use super::adapter::RelayConfig;
use super::authority::{denied, Challenge, Grant, Pending, Proof, PullRequest, ReleaseAuthority};
use super::governor::{BackgroundGovernor, BackgroundJobPermit, GovernorRejection};
use super::handoff::select_addresses;
use super::identity::RecipientDeviceKeypair;
use super::seal::{SealedCiphertext, SignedSealedManifest, SEALED_FRAME_BYTES};
use super::RemoteShareError;
use crate::updater::{interlock::InterlockSnapshot, manifest::validate_endpoint_url};
use iroh::endpoint::{
    presets, Connection, ConnectionError, Incoming, QuicTransportConfig, RecvStream, SendStream,
};
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, SecretKey};
use serde::{de::DeserializeOwned, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::timeout;

#[cfg(test)]
#[path = "iroh_tests.rs"]
mod tests;

pub const ALPN: &[u8] = b"retakeforge/rfshare/1";
const HANDSHAKE: Duration = Duration::from_secs(10);
// Covers relay setup and a short wait for a free slot on a busy sender.
const CONNECT: Duration = Duration::from_secs(15);
const TRANSFER: Duration = Duration::from_secs(300);
const CONTROL_LIMIT: usize = 4096;
const MANIFEST_LIMIT: usize = 256 * 1024;
// Whole sealed objects are buffered in memory today. Bound allocations until a
// disk-backed slicer replaces it (17 MiB media plus frame headers and authentication tags).
const PAYLOAD_LIMIT: usize = 18 * 1024 * 1024;
type Result<T> = std::result::Result<T, RemoteShareError>;

const DENIED_CODE: u32 = 1;

/// Why a pull failed, in words the recipient can act on. `Denied` stays flat on
/// purpose: the reason for a refusal belongs to the sender.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum PullError {
    #[error("Access denied")]
    Denied,
    #[error("Practice is active on this computer, so receiving clips is paused.")]
    PausedForPractice,
    #[error(
        "Another background transfer is running on this computer. Wait a moment and try again."
    )]
    Busy,
    #[error("Could not connect to the sender. Check that both computers are online and that sharing is on, then ask for a new handoff code.")]
    Unreachable,
    #[error("The connection to the sender was lost before the clip arrived. Try again.")]
    Interrupted,
    #[error("The clip that arrived could not be verified, so it was discarded.")]
    Unverified,
}

fn io(e: impl std::fmt::Display) -> RemoteShareError {
    RemoteShareError::Io(e.to_string())
}

fn relay(config: &RelayConfig) -> Result<Option<RelayUrl>> {
    let Some(raw) = config.iroh_relay_url.as_deref() else {
        return Ok(None);
    };
    let url = validate_endpoint_url(raw).map_err(RemoteShareError::InvalidInput)?;
    if url.scheme() != "https" {
        return Err(RemoteShareError::InvalidInput(
            "Expected an HTTPS relay origin".into(),
        ));
    }
    Ok(Some(url.into()))
}

pub struct ShareEndpoint {
    endpoint: Endpoint,
    relay: Option<RelayUrl>,
    governor: BackgroundGovernor,
    practice: watch::Receiver<InterlockSnapshot>,
}

impl ShareEndpoint {
    /// Bind with a throwaway identity, for clients that nobody needs to dial.
    pub async fn bind(
        config: &RelayConfig,
        bind: SocketAddr,
        governor: BackgroundGovernor,
        practice: watch::Receiver<InterlockSnapshot>,
    ) -> Result<Self> {
        Self::bind_with_secret_key(config, bind, SecretKey::generate(), governor, practice).await
    }

    /// The caller owns the interlock sender. Losing that live signal fails closed.
    pub async fn bind_with_secret_key(
        config: &RelayConfig,
        bind: SocketAddr,
        secret_key: SecretKey,
        governor: BackgroundGovernor,
        practice: watch::Receiver<InterlockSnapshot>,
    ) -> Result<Self> {
        let relay = relay(config)?;
        let mode = relay
            .clone()
            .map(|url| RelayMode::custom([url]))
            .unwrap_or(RelayMode::Disabled);
        let transport = QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(1u32.into())
            .max_concurrent_uni_streams(0u32.into())
            .send_window(2 * SEALED_FRAME_BYTES as u64)
            .stream_receive_window((2 * SEALED_FRAME_BYTES as u32).into())
            .build();
        // Minimal alone still installs a system resolver with public fallbacks.
        let dns =
            iroh::dns::DnsResolver::builder().with_fallback_mode(iroh::dns::FallbackMode::Never);
        let dns = if relay.is_some() {
            dns.with_system_defaults()
        } else {
            dns
        };
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .dns_resolver(dns.build())
            .clear_address_lookup()
            .relay_mode(mode)
            .clear_ip_transports()
            .bind_addr(bind)
            .map_err(io)?
            .transport_config(transport)
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .map_err(io)?;
        Ok(Self {
            endpoint,
            relay,
            governor,
            practice,
        })
    }

    pub fn addr(&self) -> EndpointAddr {
        // An explicit LAN or loopback bind is usable before network discovery.
        let mut addr = self.endpoint.addr();
        for socket in self.endpoint.bound_sockets() {
            if !socket.ip().is_unspecified() {
                addr = addr.with_ip_addr(socket);
            }
        }
        addr
    }

    /// True only when this endpoint cannot be reached from another computer.
    fn is_loopback_only(&self) -> bool {
        self.endpoint
            .bound_sockets()
            .iter()
            .all(|s| s.ip().is_loopback())
    }

    /// The addresses worth giving to a recipient, and whether they are loopback
    /// addresses that only another process on this computer could use.
    pub(super) fn dial_addresses(&self) -> (Vec<SocketAddr>, bool) {
        let loopback = self.is_loopback_only();
        let addrs = select_addresses(self.addr().ip_addrs().copied(), loopback);
        (addrs, loopback)
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }

    fn destination(&self, peer: &EndpointAddr) -> EndpointAddr {
        // Ignore relay URLs in forwarded addresses, including in offline mode.
        let mut dest = EndpointAddr::new(peer.id);
        for addr in peer.ip_addrs() {
            dest = dest.with_ip_addr(*addr);
        }
        if let Some(url) = &self.relay {
            dest = dest.with_relay_url(url.clone());
        }
        dest
    }

    /// Wait for a connection attempt. Returns `None` once the endpoint is closed.
    /// Dropping this future does not lose a queued attempt.
    pub(super) async fn accept(&self) -> Option<Incoming> {
        self.endpoint.accept().await
    }

    /// Serve one already sealed release. No path or object name from the wire
    /// reaches storage. The caller can stop accepting by dropping this future.
    pub async fn serve_one(
        &self,
        authority: &ReleaseAuthority,
        sealed: Arc<SealedCiphertext>,
    ) -> Result<()> {
        let incoming = self.accept().await.ok_or_else(denied)?;
        self.serve_connection(incoming, authority, move |authority, pending, proof| {
            if sealed.ciphertext_bytes().len() > PAYLOAD_LIMIT {
                return Err(denied());
            }
            let (grant, manifest) = authority.authorize(pending, proof, &sealed)?;
            Ok((grant, manifest, sealed))
        })
        .await
    }

    /// Serve any authorized staged release directly from `<library_root>/remote_releases/staged/`
    /// after authenticating the peer and checking the journal record.
    pub async fn serve_staged_one(&self, authority: &ReleaseAuthority) -> Result<()> {
        let incoming = self.accept().await.ok_or_else(denied)?;
        self.serve_staged(incoming, authority).await
    }

    /// Serve an accepted connection, so a slow peer need not hold up the accept loop.
    pub(super) async fn serve_staged(
        &self,
        incoming: Incoming,
        authority: &ReleaseAuthority,
    ) -> Result<()> {
        self.serve_connection(incoming, authority, |authority, pending, proof| {
            authority.authorize_staged(pending, proof, PAYLOAD_LIMIT)
        })
        .await
    }

    async fn serve_connection<F>(
        &self,
        incoming: Incoming,
        authority: &ReleaseAuthority,
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce(
                &ReleaseAuthority,
                Pending,
                Proof,
            ) -> Result<(Grant, SignedSealedManifest, Arc<SealedCiphertext>)>
            + Send
            + 'static,
    {
        let conn = timeout(HANDSHAKE, incoming)
            .await
            .map_err(io)?
            .map_err(io)?;
        let binding = binding(&conn)?;
        let (mut tx, mut rx) = timeout(HANDSHAKE, conn.accept_bi())
            .await
            .map_err(io)?
            .map_err(io)?;
        let authenticate = async {
            expect_next(&mut rx).await?;
            let pending = authority.challenge(binding, conn.remote_id())?;
            write_json(&mut tx, &pending.challenge, CONTROL_LIMIT).await?;
            let proof: Proof = read_json(&mut rx, CONTROL_LIMIT).await?;
            let mut practice_rx = self.practice.clone();
            let permit = self
                .governor
                .admit_with_wait(&mut practice_rx, Duration::from_secs(5))
                .await
                .map_err(|_| denied())?;
            let authority = authority.clone();
            // Blocking work outlives a dropped future. Keep its permit until it ends.
            tokio::task::spawn_blocking(move || {
                let (grant, manifest, object) = authorize(&authority, pending, proof)?;
                Result::Ok((grant, manifest, object, permit))
            })
            .await
            .map_err(io)?
        };
        let Ok(Ok((mut grant, manifest, sealed, _permit))) = timeout(HANDSHAKE, authenticate).await
        else {
            // A zero-length manifest and FIN is the entire denial response.
            timeout(HANDSHAKE, async {
                tx.write_all(&[0; 4]).await.map_err(io)?;
                finish(&mut tx).await
            })
            .await
            .map_err(io)??;
            return Err(denied());
        };
        let send = async {
            write_json(&mut tx, &manifest, MANIFEST_LIMIT).await?;
            for frame in sealed.ciphertext_bytes().chunks(SEALED_FRAME_BYTES) {
                // Do not let QUIC buffer the rest of a clip ahead of revocation.
                expect_next(&mut rx).await?;
                tx.write_all(frame).await.map_err(io)?;
                tokio::task::yield_now().await;
            }
            finish(&mut tx).await
        };
        let result = tokio::select! {
            biased;
            _ = grant.cancelled() => Err(denied()),
            _ = unsafe_for_practice(self.practice.clone()) => Err(denied()),
            result = timeout(TRANSFER, send) => result.map_err(io)?,
        };
        if result.is_err() {
            conn.close(DENIED_CODE.into(), b"Access denied");
        }
        result
    }

    /// Pull and verify one release, then give up the background permit.
    pub async fn pull(
        &self,
        peer: &EndpointAddr,
        expected_node_id: &str,
        device: &RecipientDeviceKeypair,
        request: PullRequest,
    ) -> std::result::Result<SealedCiphertext, PullError> {
        self.pull_with_permit(peer, expected_node_id, device, request)
            .await
            .map(|(sealed, _permit)| sealed)
    }

    /// Acquires a governor permit and returns it with the verified ciphertext, so that no
    /// other job can take its place before the clip is opened. Callers must not already
    /// hold a permit.
    pub async fn pull_with_permit(
        &self,
        peer: &EndpointAddr,
        expected_node_id: &str,
        device: &RecipientDeviceKeypair,
        request: PullRequest,
    ) -> std::result::Result<(SealedCiphertext, BackgroundJobPermit), PullError> {
        let permit = self
            .governor
            .try_admit(&self.practice.borrow())
            .map_err(|rejection| match rejection {
                GovernorRejection::PausedForPractice(_) => PullError::PausedForPractice,
                GovernorRejection::Busy => PullError::Busy,
            })?;
        let receive = async {
            let connect = self.endpoint.connect(self.destination(peer), ALPN);
            let Ok(Ok(conn)) = timeout(CONNECT, connect).await else {
                return Err(PullError::Unreachable);
            };
            self.receive(&conn, expected_node_id, device, request, permit)
                .await
                .map_err(|e| match e {
                    RemoteShareError::Io(_) if !refused(&conn) => PullError::Interrupted,
                    RemoteShareError::Crypto(_) | RemoteShareError::CorruptState(_) => {
                        PullError::Unverified
                    }
                    _ => PullError::Denied,
                })
        };
        tokio::select! {
            biased;
            _ = unsafe_for_practice(self.practice.clone()) => Err(PullError::PausedForPractice),
            result = timeout(TRANSFER, receive) => result.unwrap_or(Err(PullError::Interrupted)),
        }
    }

    async fn receive(
        &self,
        conn: &Connection,
        expected_node_id: &str,
        device: &RecipientDeviceKeypair,
        request: PullRequest,
        permit: BackgroundJobPermit,
    ) -> Result<(SealedCiphertext, BackgroundJobPermit)> {
        let (mut tx, mut rx) = conn.open_bi().await.map_err(io)?;
        tx.write_all(&[1]).await.map_err(io)?;
        let challenge: Challenge = read_json(&mut rx, CONTROL_LIMIT).await?;
        let proof = challenge.answer(
            &binding(conn)?,
            expected_node_id,
            self.endpoint.secret_key(),
            device,
            request,
        )?;
        write_json(&mut tx, &proof, CONTROL_LIMIT).await?;
        let manifest: SignedSealedManifest = read_json(&mut rx, MANIFEST_LIMIT).await?;
        let body = &manifest.body;
        if body.node_id != expected_node_id
            || body.release_id != proof.request.release_id
            || body.revocation_epoch != proof.request.revocation_epoch
            || body.ciphertext_bytes == 0
            || body.ciphertext_bytes > PAYLOAD_LIMIT as u64
        {
            return Err(denied());
        }
        let mut payload = vec![0; body.ciphertext_bytes as usize];
        for frame in payload.chunks_mut(SEALED_FRAME_BYTES) {
            tx.write_all(&[1]).await.map_err(io)?;
            rx.read_exact(frame).await.map_err(io)?;
        }
        tx.finish().map_err(io)?;
        rx.read_to_end(0).await.map_err(io)?;
        let pin = expected_node_id.to_owned();
        tokio::task::spawn_blocking(move || {
            // Moved here so that the permit outlives a cancelled pull until this ends.
            SealedCiphertext::from_verified_storage(manifest, payload, &pin)
                .map(|sealed| (sealed, permit))
        })
        .await
        .map_err(io)?
    }
}

/// The sender ended the transfer on purpose, for example after a revocation.
fn refused(conn: &Connection) -> bool {
    matches!(
        conn.close_reason(),
        Some(ConnectionError::ApplicationClosed(close)) if close.error_code == DENIED_CODE.into()
    )
}

async fn unsafe_for_practice(mut practice: watch::Receiver<InterlockSnapshot>) {
    while practice
        .borrow_and_update()
        .check_maintenance_safe()
        .is_ok()
    {
        if practice.changed().await.is_err() {
            break;
        }
    }
}

fn binding(conn: &Connection) -> Result<[u8; 32]> {
    if conn.alpn() != ALPN {
        return Err(denied());
    }
    let mut bytes = [0; 32];
    conn.export_keying_material(&mut bytes, b"EXPORTER-retakeforge-rfshare-1", ALPN)
        .map_err(|_| denied())?;
    Ok(bytes)
}

async fn expect_next(rx: &mut RecvStream) -> Result<()> {
    let mut next = [0];
    rx.read_exact(&mut next).await.map_err(io)?;
    if next != [1] {
        return Err(denied());
    }
    Ok(())
}

async fn finish(tx: &mut SendStream) -> Result<()> {
    tx.finish().map_err(io)?;
    if tx.stopped().await.map_err(io)?.is_some() {
        return Err(denied());
    }
    Ok(())
}

async fn write_json(tx: &mut SendStream, value: &impl Serialize, limit: usize) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io)?;
    if bytes.len() > limit {
        return Err(denied());
    }
    tx.write_all(&(bytes.len() as u32).to_be_bytes())
        .await
        .map_err(io)?;
    tx.write_all(&bytes).await.map_err(io)
}

async fn read_json<T: DeserializeOwned>(rx: &mut RecvStream, limit: usize) -> Result<T> {
    let mut size = [0; 4];
    rx.read_exact(&mut size).await.map_err(io)?;
    let len = u32::from_be_bytes(size) as usize;
    if len == 0 || len > limit {
        return Err(denied());
    }
    let mut bytes = vec![0; len];
    rx.read_exact(&mut bytes).await.map_err(io)?;
    serde_json::from_slice(&bytes).map_err(|_| denied())
}
