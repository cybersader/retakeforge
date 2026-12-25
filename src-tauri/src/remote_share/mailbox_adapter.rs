//! Optional storage for already authorized, sealed Releases. A mailbox credential
//! authenticates storage requests only. The caller still owns consent, recipient
//! authorization, expiry, revocation and the durable Release journal.
//! Plain LAN HTTP exposes traffic metadata. HTTP bearer tokens are restricted to
//! loopback and Tailscale address ranges; the operator must ensure routing is trusted.

#[cfg(feature = "remote-updates")]
use super::seal::SealedCiphertext;
use super::seal::SignedSealedManifest;
use super::RemoteShareError;
use crate::updater::manifest::validate_endpoint_url;
use url::Url;

// Match the peer transport's bounds for the current in-memory clip format.
pub const MAX_MAILBOX_MANIFEST_BYTES: usize = 256 * 1024;
pub const MAX_MAILBOX_CIPHERTEXT_BYTES: usize = 18 * 1024 * 1024;

type Result<T> = std::result::Result<T, RemoteShareError>;

pub fn validate_mailbox_base_url(raw: &str) -> Result<Url> {
    // Share the updater's exact LAN and Tailscale rules, but never echo input.
    validate_endpoint_url(raw).map_err(|_| {
        RemoteShareError::InvalidInput(
            "Use an HTTPS mailbox URL without credentials, query or fragment. HTTP is local only."
                .into(),
        )
    })
}

pub fn validate_object_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains("..")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(RemoteShareError::InvalidInput(
            "Unsafe mailbox object name.".into(),
        ));
    }
    Ok(())
}

pub fn validate_redirect(from: &Url, to: &Url) -> Result<()> {
    // Origin includes the scheme and effective port, so even a same-host downgrade fails.
    if from.origin() != to.origin() {
        return Err(RemoteShareError::InvalidInput(
            "Mailbox redirect changed origin.".into(),
        ));
    }
    validate_mailbox_base_url(to.as_str())?;
    Ok(())
}

fn invalid_size() -> RemoteShareError {
    RemoteShareError::CorruptState("Mailbox object is empty or exceeds its size limit.".into())
}

/// Check identity, object binding and allocation bounds before requesting any media.
/// This is a wire check only. The manifest remains untrusted until `SealedCiphertext::from_verified_storage`.
pub fn parse_mailbox_manifest(raw: &[u8], name: &str, pin: &str) -> Result<SignedSealedManifest> {
    validate_object_name(name)?;
    if raw.is_empty() || raw.len() > MAX_MAILBOX_MANIFEST_BYTES {
        return Err(invalid_size());
    }
    let manifest: SignedSealedManifest = serde_json::from_slice(raw)
        .map_err(|_| RemoteShareError::CorruptState("Invalid mailbox manifest.".into()))?;
    let body = &manifest.body;
    if body.object_name != name || body.node_id != pin {
        return Err(RemoteShareError::Unauthorized(
            "Unexpected mailbox object or node.".into(),
        ));
    }
    if body.ciphertext_bytes == 0 || body.ciphertext_bytes > MAX_MAILBOX_CIPHERTEXT_BYTES as u64 {
        return Err(invalid_size());
    }
    Ok(manifest)
}

#[cfg(feature = "remote-updates")]
pub use http::HttpMailboxAdapter;

#[cfg(feature = "remote-updates")]
mod http {
    use super::*;
    use crate::remote_share::adapter::{
        DeleteResult, PutSealedReceipt, RelayConfig, TransferAdapter,
    };
    use crate::remote_share::governor::{BackgroundGovernor, BackgroundJobPermit};
    use crate::updater::interlock::InterlockSnapshot;
    use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE, IF_NONE_MATCH, LOCATION};
    use reqwest::{Client, Method, Response, StatusCode};
    use std::{fmt, future::Future, net::Ipv4Addr, time::Duration};
    use tokio::sync::watch;
    use url::Host;

    enum Part {
        Payload,
        Manifest,
    }

    fn is_loopback_or_tailscale(base: &Url) -> bool {
        let allowed_v4 =
            |ip: Ipv4Addr| ip.is_loopback() || matches!(ip.octets(), [100, 64..=127, ..]);
        match base.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => allowed_v4(ip),
            Some(Host::Ipv6(ip)) => {
                ip.is_loopback()
                    || ip.segments().starts_with(&[0xfd7a, 0x115c, 0xa1e0])
                    || ip.to_ipv4_mapped().is_some_and(allowed_v4)
            }
            _ => false,
        }
    }

    pub(super) fn transfer_timeout(expected_bytes: usize) -> Duration {
        let seconds = 30 + expected_bytes / (64 * 1024);
        Duration::from_secs(seconds.min(600) as u64)
    }

    /// Use the node's shared governor and live practice feed. The caller must assert
    /// `capture_hold_active` for Save or other pressure not represented by the feed.
    /// Run on a background worker, never under an ingest, playback or Save lock.
    pub struct HttpMailboxAdapter {
        base: Url,
        client: Client,
        authorization: Option<HeaderValue>,
        governor: BackgroundGovernor,
        practice: watch::Receiver<InterlockSnapshot>,
    }

    impl fmt::Debug for HttpMailboxAdapter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("HttpMailboxAdapter")
                .field("authenticated", &self.authorization.is_some())
                .finish_non_exhaustive()
        }
    }

    fn transport_error(_: reqwest::Error) -> RemoteShareError {
        RemoteShareError::Io("Mailbox transfer failed.".into())
    }

    fn paused() -> RemoteShareError {
        RemoteShareError::Io(
            "Mailbox transfer paused for local work or unavailable practice state.".into(),
        )
    }

    fn status_error(status: StatusCode) -> RemoteShareError {
        match status {
            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                RemoteShareError::AlreadyExists("Mailbox object.".into())
            }
            StatusCode::NOT_FOUND => RemoteShareError::NotFound("Mailbox object.".into()),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                RemoteShareError::Unauthorized("Mailbox access denied.".into())
            }
            _ => RemoteShareError::Io(format!(
                "Unexpected mailbox HTTP status {}.",
                status.as_u16()
            )),
        }
    }

    impl HttpMailboxAdapter {
        pub fn new(
            config: &RelayConfig,
            bearer: Option<&str>,
            governor: BackgroundGovernor,
            practice: watch::Receiver<InterlockSnapshot>,
        ) -> Result<Self> {
            let base =
                validate_mailbox_base_url(config.mailbox_url.as_deref().unwrap_or_default())?;
            if bearer.is_some() && base.scheme() == "http" && !is_loopback_or_tailscale(&base) {
                return Err(RemoteShareError::InvalidInput(
                    "Mailbox bearer tokens require HTTPS outside loopback and Tailscale address ranges."
                        .into(),
                ));
            }
            let authorization = bearer
                .map(|token| {
                    let invalid =
                        || RemoteShareError::InvalidInput("Invalid mailbox bearer token.".into());
                    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
                        return Err(invalid());
                    }
                    let mut header =
                        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| invalid())?;
                    header.set_sensitive(true);
                    Ok(header)
                })
                .transpose()?;
            let client = Client::builder()
                // Without this, HTTPS servers can pick HTTP/2, which this build cannot speak.
                .http1_only()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .build()
                .map_err(transport_error)?;
            Ok(Self {
                base,
                client,
                authorization,
                governor,
                practice,
            })
        }

        async fn background<T, F: Future<Output = Result<T>>>(
            &self,
            job: impl FnOnce(BackgroundJobPermit) -> F,
        ) -> Result<T> {
            let mut practice = self.practice.clone();
            let permit = self
                .governor
                .try_admit(&practice.borrow())
                .map_err(|_| paused())?;
            tokio::select! {
                biased;
                _ = practice.wait_for(|s| s.check_maintenance_safe().is_err()) => Err(paused()),
                result = job(permit) => result,
            }
        }

        fn object_url(&self, name: &str, part: Option<&str>) -> Result<Url> {
            validate_object_name(name)?;
            let mut url = self.base.clone();
            url.path_segments_mut()
                .map_err(|_| RemoteShareError::InvalidInput("Invalid mailbox base.".into()))?
                .pop_if_empty()
                .extend(["v1", "objects", name])
                .extend(part);
            Ok(url)
        }

        fn request(&self, method: Method, url: Url) -> reqwest::RequestBuilder {
            let mut request = self.client.request(method, url);
            if let Some(value) = &self.authorization {
                request = request.header(AUTHORIZATION, value.clone());
            }
            request
        }

        async fn read(&self, mut url: Url, limit: usize) -> Result<Vec<u8>> {
            // Follow only validated reads. Never replay a mutation or let a 302
            // silently turn a PUT into a successful GET.
            for _ in 0..=4 {
                let response = self
                    .request(Method::GET, url.clone())
                    .timeout(transfer_timeout(limit))
                    .send()
                    .await
                    .map_err(transport_error)?;
                match response.status() {
                    StatusCode::OK => return bounded_body(response, limit).await,
                    StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT => {
                        let next = response
                            .headers()
                            .get(LOCATION)
                            .and_then(|h| h.to_str().ok())
                            .and_then(|location| url.join(location).ok())
                            .ok_or_else(|| {
                                RemoteShareError::Io("Invalid mailbox redirect.".into())
                            })?;
                        validate_redirect(&self.base, &next)?;
                        url = next;
                    }
                    status => return Err(status_error(status)),
                }
            }
            Err(RemoteShareError::Io("Too many mailbox redirects.".into()))
        }

        async fn put_verified(&self, name: &str, part: Part, bytes: &[u8]) -> Result<()> {
            let (filename, content_type) = match part {
                Part::Payload => ("payload.bin", "application/octet-stream"),
                Part::Manifest => ("manifest.json", "application/json"),
            };
            let url = self.object_url(name, Some(filename))?;
            let status = self
                .request(Method::PUT, url.clone())
                .timeout(transfer_timeout(bytes.len()))
                .header(IF_NONE_MATCH, "*")
                .header(CONTENT_TYPE, content_type)
                .body(bytes.to_vec())
                .send()
                .await
                .map_err(transport_error)?
                .status();
            let resuming = match status {
                StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => false,
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT
                    if matches!(part, Part::Payload) =>
                {
                    true
                }
                _ => return Err(status_error(status)),
            };
            match self.read(url, bytes.len()).await {
                Ok(remote) if remote == bytes => Ok(()),
                // An oversized object fails the read bound before we can compare bytes.
                Ok(_) | Err(RemoteShareError::CorruptState(_)) if resuming => {
                    Err(status_error(status))
                }
                Ok(_) => Err(RemoteShareError::Crypto(
                    "Mailbox readback differs from uploaded bytes.".into(),
                )),
                Err(error) => Err(error),
            }
        }

        /// A conditional payload write and exact readback precede the manifest
        /// commit marker. Interrupted uploads may leave orphaned ciphertext.
        pub async fn put_sealed(&self, sealed: &SealedCiphertext) -> Result<PutSealedReceipt> {
            self.put_sealed_if(sealed, || Ok(())).await
        }

        /// Nobody can open the payload without the manifest, which holds the recipient
        /// keys. `authorize` runs just before that commit, because uploading the payload
        /// can take minutes and access may have been withdrawn meanwhile.
        pub async fn put_sealed_if(
            &self,
            sealed: &SealedCiphertext,
            authorize: impl Fn() -> Result<()> + Send + Sync,
        ) -> Result<PutSealedReceipt> {
            self.background(|permit| async move {
                let _held = permit;
                let name = sealed.object_name();
                let payload = sealed.ciphertext_bytes();
                let manifest = serde_json::to_vec(sealed.manifest()).map_err(|_| {
                    RemoteShareError::CorruptState("Cannot encode mailbox manifest.".into())
                })?;
                if manifest.len() > MAX_MAILBOX_MANIFEST_BYTES
                    || payload.is_empty()
                    || payload.len() > MAX_MAILBOX_CIPHERTEXT_BYTES
                {
                    return Err(invalid_size());
                }
                self.put_verified(name, Part::Payload, payload).await?;
                authorize()?;
                self.put_verified(name, Part::Manifest, &manifest).await?;
                Ok(PutSealedReceipt {
                    adapter_id: self.adapter_id().into(),
                    object_name: name.into(),
                    verified_ciphertext_sha256: sealed.manifest().body.ciphertext_sha256.clone(),
                    bytes: payload.len() as u64,
                    location: self.object_url(name, None)?.into(),
                })
            })
            .await
        }

        pub async fn get_sealed(
            &self,
            object_name: &str,
            expected_node_id: &str,
        ) -> Result<SealedCiphertext> {
            self.background(|permit| async move {
                let raw = self
                    .read(
                        self.object_url(object_name, Some("manifest.json"))?,
                        MAX_MAILBOX_MANIFEST_BYTES,
                    )
                    .await?;
                let manifest = parse_mailbox_manifest(&raw, object_name, expected_node_id)?;
                let payload = self
                    .read(
                        self.object_url(object_name, Some("payload.bin"))?,
                        manifest.body.ciphertext_bytes as usize,
                    )
                    .await?;
                let pin = expected_node_id.to_owned();
                tokio::task::spawn_blocking(move || {
                    // Verification can outlive cancellation. Keep the permit until hashing ends.
                    let _held = permit;
                    SealedCiphertext::from_verified_storage(manifest, payload, &pin)
                })
                .await
                .map_err(|_| RemoteShareError::Io("Mailbox verification interrupted.".into()))?
            })
            .await
        }

        pub async fn delete_sealed(&self, object_name: &str) -> Result<DeleteResult> {
            let status = self
                .request(Method::DELETE, self.object_url(object_name, None)?)
                .timeout(transfer_timeout(0))
                .send()
                .await
                .map_err(transport_error)?
                .status();
            if !status.is_success() {
                return Err(status_error(status));
            }
            Ok(DeleteResult {
                deleted_guaranteed: false,
                summary: "The mailbox accepted the deletion request. Backups, replicas and downloaded copies may remain.".into(),
            })
        }
    }

    async fn bounded_body(mut response: Response, limit: usize) -> Result<Vec<u8>> {
        if response
            .content_length()
            .is_some_and(|size| size > limit as u64)
        {
            return Err(invalid_size());
        }
        // Reserve only the caller's bounded budget. Geometric Vec growth could
        // otherwise nearly double the payload allocation for a chunked response.
        let mut body = Vec::new();
        body.try_reserve_exact(limit).map_err(|_| {
            RemoteShareError::Io("Insufficient memory for mailbox transfer.".into())
        })?;
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if chunk.len() > limit - body.len() {
                return Err(invalid_size());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    // The sync contract is for ordinary background threads. Async callers must
    // await the inherent methods instead of nesting or blocking a Tokio runtime.
    fn run_sync<T>(job: impl Future<Output = Result<T>>) -> Result<T> {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(RemoteShareError::InvalidInput(
                "Use async mailbox methods inside Tokio.".into(),
            ));
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| RemoteShareError::Io("Cannot start mailbox worker.".into()))?
            .block_on(job)
    }

    impl TransferAdapter for HttpMailboxAdapter {
        fn adapter_id(&self) -> &'static str {
            "http_mailbox"
        }
        fn put_sealed(&self, sealed: &SealedCiphertext) -> Result<PutSealedReceipt> {
            run_sync(self.put_sealed(sealed))
        }
        fn get_sealed(&self, name: &str, pin: &str) -> Result<SealedCiphertext> {
            run_sync(self.get_sealed(name, pin))
        }
        fn delete_sealed(&self, name: &str) -> Result<DeleteResult> {
            run_sync(self.delete_sealed(name))
        }
    }
}

#[cfg(test)]
mod tests;
