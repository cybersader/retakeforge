use super::fenced::{
    validate_row_frames, ContinuityFence, Coverage, Decoder, RowEvidence, StreamAxis,
};
use super::playhead::{PlayheadRegistry, VerifiedBinding};
use super::remote_auth::{
    ct_eq, normalize_manual_code, random_bytes, CODE_GLOBAL_ROTATE_FAILURES, CODE_LOCKOUT_WINDOW,
    CODE_MAX_FAILURES_PER_IP, MANUAL_CODE_TTL, MAX_TRACKED_IPS, QR_TOKEN_TTL, SESSION_TTL,
};
use super::remote_http::{
    extract_cookie, is_json_content_type, write_error, write_json, write_response_with_timeout,
    ParsedRequest,
};
use super::remote_wire::canonical_save_operation_id;
use super::save::{Pin, Service as SaveService};
use super::save_wire::{Code as SaveCode, Intent, Reply as SaveReply, SourceMode, MAX_DURATION_MS};
use super::wire::{self, Digest, Ms, ReadError, StageRow, Track};
use crate::buffer::CodecEpoch;
use crate::rtmp::dvr::{DvrFeed, MAX_PENDING};
use crate::stitcher::fmp4::stage;
use base64::Engine;
use serde::{de::Error as DeError, Deserialize, Deserializer, Serialize};
use sha2::{Digest as ShaDigest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

pub const TV_COOKIE_NAME: &str = "rf_tv_sat";
pub const TV_DISPLAY_LEASE_TTL: Duration = Duration::from_secs(2);
pub const TV_LEASE_RENEW_INTERVAL_MS: u64 = 500;
pub const TV_NOMINAL_HEADROOM_MS: u64 = 3_000;
pub const TV_PLAN_TTL_MS: u64 = 1_500;
pub const TV_MAX_PLAN_ROWS: usize = 12;
pub const TV_MAX_PLAN_SPAN_MS: u64 = 4_000;
pub const TV_MAX_PLAN_BYTES: usize = 8 << 20;
pub const TV_MAX_GLOBAL_INFLIGHT: usize = 2;
pub const TV_MAX_PER_DEVICE_INFLIGHT: usize = 1;
pub const TV_MAX_AGGREGATE_QUEUED_BYTES: usize = 16 << 20;
pub const TV_MAX_DEVICES: usize = 8;
pub const TV_MAX_STORED_PLANS_PER_DEVICE: usize = 6;
pub const TV_MAX_DEVICE_SAVE_LEDGER: usize = 32;
pub const TV_WRITE_DEADLINE: Duration = Duration::from_secs(1);

const TV_TOKEN_DOMAIN: &[u8] = b"retakeforge.tv_satellite.token.v1\0";
const TV_QR_DOMAIN: &[u8] = b"retakeforge.tv_satellite.qr.v1\0";
const MANUAL_CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const MANUAL_CODE_LEN: usize = 6;
const MAX_DEVICE_LABEL_BYTES: usize = 32;

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn domain_sha256(domain: &[u8], input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn mint_qr_token() -> Result<String, String> {
    let bytes = random_bytes::<24>()?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn mint_manual_code() -> Result<String, String> {
    let mut out = String::with_capacity(MANUAL_CODE_LEN);
    let alphabet_len = MANUAL_CODE_ALPHABET.len() as u16;
    let limit = (256u16 / alphabet_len) * alphabet_len;
    while out.len() < MANUAL_CODE_LEN {
        let bytes = random_bytes::<16>()?;
        for b in bytes {
            if (b as u16) < limit {
                out.push(MANUAL_CODE_ALPHABET[(b as usize) % MANUAL_CODE_ALPHABET.len()] as char);
                if out.len() == MANUAL_CODE_LEN {
                    break;
                }
            }
        }
    }
    Ok(out)
}

fn mint_default_cert_fingerprint() -> String {
    match random_bytes::<32>() {
        Ok(b) => hex_encode(&b),
        Err(_) => "0".repeat(64),
    }
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn device_label<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_DEVICE_LABEL_BYTES
        || !trimmed.bytes().all(|b| (0x20..=0x7e).contains(&b))
    {
        return Err(D::Error::custom("invalid device label"));
    }
    Ok(trimmed.to_string())
}

fn hex32<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if !is_lower_hex(&s, 32) {
        return Err(D::Error::custom("invalid hex32"));
    }
    Ok(s)
}

fn hex64<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    if !is_lower_hex(&s, 64) {
        return Err(D::Error::custom("invalid hex64"));
    }
    Ok(s)
}

fn parse_canonical_u64(s: &str) -> Option<u64> {
    let n = s.parse::<u64>().ok()?;
    if n.to_string() != s {
        return None;
    }
    Some(n)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvDeskError {
    Denied,
    MirroredDisplay,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvPairError {
    Invalid,
    Expired,
    RateLimited,
    TlsRequired,
    CertFingerprintMismatch,
    StreamLimitReached,
    EntropyError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvAuthError {
    Unauthorized,
    LeaseExpired,
    InvalidCsrf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvPairingSnapshot {
    pub qr_token: String,
    pub manual_code: String,
    pub tls_cert_fingerprint: String,
    pub allow_save: bool,
    pub token_expires_in_secs: u64,
    pub code_expires_in_secs: u64,
}
wire::object_only!(TvPairingSnapshot);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvPairingInfo {
    pub url: String,
    pub base_url: String,
    pub manual_code: String,
    pub tls_cert_fingerprint: String,
    pub allow_save: bool,
    pub token_expires_in_secs: u64,
    pub code_expires_in_secs: u64,
    pub capabilities: Vec<String>,
}
wire::object_only!(TvPairingInfo);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvDeviceSummary {
    pub device_id: String,
    pub device_label: String,
    pub allow_save: bool,
    pub lease_active: bool,
    #[serde(with = "wire::decimal")]
    pub reader_revision: u64,
}
wire::object_only!(TvDeviceSummary);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvDeskStatus {
    pub enabled: bool,
    pub max_admitted_streams: u32,
    pub connected_count: u32,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    pub tls_cert_fingerprint: String,
    pub devices: Vec<TvDeviceSummary>,
    #[serde(deserialize_with = "wire::nullable")]
    pub pairing: Option<TvPairingSnapshot>,
}
wire::object_only!(TvDeskStatus);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "method",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TvPairMethod {
    Token { token: String },
    Code { code: String },
}
wire::object_only!(TvPairMethod);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvPairRequest {
    pub credential: TvPairMethod,
    #[serde(deserialize_with = "device_label")]
    pub device_label: String,
    #[serde(deserialize_with = "hex64")]
    pub pinned_cert_fingerprint: String,
    pub tls_verified: bool,
    #[serde(default)]
    pub request_save: bool,
}
wire::object_only!(TvPairRequest);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvPairResponse {
    pub device_id: String,
    pub device_label: String,
    pub access_token: String,
    pub csrf_token: String,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    pub allow_save: bool,
    pub lease_ttl_ms: u64,
    pub renew_after_ms: u64,
    pub capabilities: Vec<String>,
}
wire::object_only!(TvPairResponse);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvLeaseResponse {
    pub device_id: String,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    pub allow_save: bool,
    pub lease_ttl_ms: u64,
    pub renew_after_ms: u64,
}
wire::object_only!(TvLeaseResponse);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvPlanDto {
    #[serde(with = "wire::decimal")]
    pub plan_id: u64,
    pub device_id: String,
    #[serde(with = "wire::decimal")]
    pub reader_revision: u64,
    pub axis: StreamAxis,
    pub mode: SourceMode,
    #[serde(deserialize_with = "wire::ms")]
    pub origin_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub node_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub expires_node_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub configured_delay_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub nominal_delay_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub wall_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub oldest_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub safe_end_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub target_ms: Ms,
    #[serde(with = "wire::decimal")]
    pub first_seq: u64,
    #[serde(with = "wire::decimal")]
    pub target_seq: u64,
    #[serde(with = "wire::decimal")]
    pub last_seq: u64,
    pub video_codec: String,
    pub audio_codec: String,
    #[serde(deserialize_with = "hex64")]
    pub avc_sha256: Digest,
    #[serde(deserialize_with = "hex64")]
    pub aac_sha256: Digest,
    #[serde(deserialize_with = "hex64")]
    pub pair_sha256: Digest,
    #[serde(with = "wire::decimal")]
    pub revocation_epoch: u64,
    pub rows: Vec<StageRow>,
}
wire::object_only!(TvPlanDto);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TvSaveRequest {
    #[serde(deserialize_with = "hex64")]
    pub operation_id: Digest,
    #[serde(deserialize_with = "hex32")]
    pub nonce: String,
    #[serde(deserialize_with = "wire::station")]
    pub station_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub session_id: String,
    #[serde(deserialize_with = "wire::session")]
    pub source_id: String,
    #[serde(deserialize_with = "wire::ms")]
    pub start_ms: Ms,
    #[serde(deserialize_with = "wire::ms")]
    pub end_ms: Ms,
    pub source_mode: SourceMode,
    #[serde(with = "wire::decimal")]
    pub plan_id: u64,
}
wire::object_only!(TvSaveRequest);

impl TvSaveRequest {
    pub fn valid(&self) -> bool {
        let span = self.end_ms.saturating_sub(self.start_ms);
        self.end_ms > self.start_ms
            && (1_000..=MAX_DURATION_MS).contains(&span)
            && canonical_save_operation_id(
                &self.nonce,
                &self.station_id,
                &self.session_id,
                &self.source_id,
                self.start_ms,
                self.end_ms,
            ) == self.operation_id
    }

    fn to_intent(&self, reader_revision: u64) -> Intent {
        Intent {
            operation_id: self.operation_id.clone(),
            nonce: self.nonce.clone(),
            station_id: self.station_id.clone(),
            session_id: self.session_id.clone(),
            source_id: self.source_id.clone(),
            run: None,
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            source_mode: self.source_mode,
            revision: reader_revision,
            plan_id: format!("{:032x}", self.plan_id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TvSaveRejectCode {
    Busy,
    NotReady,
    InvalidRange,
    StaleSession,
    Forbidden,
    StorageError,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "kind",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TvSaveReceipt {
    Saved {
        #[serde(deserialize_with = "hex64")]
        operation_id: Digest,
        #[serde(deserialize_with = "wire::ms")]
        requested_start_ms: Ms,
        #[serde(deserialize_with = "wire::ms")]
        requested_end_ms: Ms,
        #[serde(deserialize_with = "wire::ms")]
        actual_start_ms: Ms,
        #[serde(deserialize_with = "wire::ms")]
        actual_end_ms: Ms,
        #[serde(deserialize_with = "wire::ms")]
        duration_ms: Ms,
        reused: bool,
    },
    InProgress {
        #[serde(deserialize_with = "hex64")]
        operation_id: Digest,
    },
    Expired {
        #[serde(deserialize_with = "hex64")]
        operation_id: Digest,
        #[serde(deserialize_with = "wire::nullable_ms")]
        earliest_ms: Option<Ms>,
        #[serde(deserialize_with = "wire::nullable_ms")]
        wall_ms: Option<Ms>,
    },
    NotFound {
        #[serde(deserialize_with = "hex64")]
        operation_id: Digest,
    },
    Rejected {
        #[serde(deserialize_with = "hex64")]
        operation_id: Digest,
        code: TvSaveRejectCode,
        message: String,
        #[serde(deserialize_with = "wire::nullable_ms")]
        earliest_ms: Option<Ms>,
        #[serde(deserialize_with = "wire::nullable_ms")]
        wall_ms: Option<Ms>,
    },
}
wire::object_only!(TvSaveReceipt);

#[derive(Clone)]
struct TvPairingCredentials {
    qr_token: String,
    qr_token_hash: [u8; 32],
    qr_expires_at: Instant,
    manual_code: String,
    code_expires_at: Instant,
    allow_save: bool,
}

#[derive(Clone)]
pub(super) struct TvStoredPlan {
    pub plan_id: u64,
    pub reader_revision: u64,
    pub axis: StreamAxis,
    pub source_id_hex: String,
    pub configured_delay_ms: u64,
    pub floor_start_ms: Option<u64>,
    pub origin_ms: u64,
    pub expires_node_ms: u64,
    pub first_seq: u64,
    pub last_seq: u64,
    pub init: Arc<CodecEpoch>,
    pub rows: Vec<StageRow>,
    pub evidence: Vec<RowEvidence>,
}

impl TvStoredPlan {
    fn proof(&self, seq: u64) -> Option<(&StageRow, &RowEvidence)> {
        if !(self.first_seq..=self.last_seq).contains(&seq) {
            return None;
        }
        let idx = usize::try_from(seq.checked_sub(self.first_seq)?).ok()?;
        let row = self.rows.get(idx)?;
        let ev = self.evidence.get(idx)?;
        if row.seq != seq || ev.row.seq != seq {
            return None;
        }
        Some((row, ev))
    }
}

struct TvDeviceSession {
    device_id: String,
    device_label: String,
    token_hash: [u8; 32],
    csrf_token: String,
    allow_save: bool,
    revocation_epoch: u64,
    expires_at: Instant,
    lease_expires_at: Instant,
    reader_revision: u64,
    decoder_axis: Option<StreamAxis>,
    decoder_base: Option<Decoder>,
    plans: VecDeque<TvStoredPlan>,
    inflight_pull: Arc<Semaphore>,
    initiated_saves: HashSet<String>,
    save_ledger_order: VecDeque<String>,
    save_ledger: HashMap<String, TvSaveReceipt>,
}

impl TvDeviceSession {
    fn upsert_receipt(&mut self, op_id: &str, receipt: TvSaveReceipt) {
        self.initiated_saves.insert(op_id.to_string());
        if let Some(existing) = self.save_ledger.get(op_id) {
            if matches!(
                existing,
                TvSaveReceipt::Saved { .. } | TvSaveReceipt::Expired { .. }
            ) && !matches!(
                receipt,
                TvSaveReceipt::Saved { .. } | TvSaveReceipt::Expired { .. }
            ) {
                return;
            }
        } else {
            if self.save_ledger_order.len() >= TV_MAX_DEVICE_SAVE_LEDGER {
                if let Some(oldest) = self.save_ledger_order.pop_front() {
                    self.save_ledger.remove(&oldest);
                    self.initiated_saves.remove(&oldest);
                }
            }
            self.save_ledger_order.push_back(op_id.to_string());
        }
        self.save_ledger.insert(op_id.to_string(), receipt);
    }
}

#[derive(Clone)]
struct VerifiedTvDevice {
    device_id: String,
    allow_save: bool,
    revocation_epoch: u64,
    reader_revision: u64,
    inflight_pull: Arc<Semaphore>,
}

pub struct TvAuthState {
    revocation_epoch: u64,
    max_admitted_streams: usize,
    tls_cert_fingerprint: String,
    pairing: Option<TvPairingCredentials>,
    devices: Vec<TvDeviceSession>,
    code_failures_by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global_code_failures: u32,
    next_plan_id: u64,
}

impl TvAuthState {
    pub fn new() -> Self {
        Self {
            revocation_epoch: 1,
            max_admitted_streams: 2,
            tls_cert_fingerprint: mint_default_cert_fingerprint(),
            pairing: None,
            devices: Vec::new(),
            code_failures_by_ip: HashMap::new(),
            global_code_failures: 0,
            next_plan_id: 1,
        }
    }

    pub fn set_tls_cert_fingerprint(&mut self, fp: String) -> Result<(), String> {
        if !is_lower_hex(&fp, 64) {
            return Err("Invalid TLS certificate fingerprint".into());
        }
        self.tls_cert_fingerprint = fp;
        Ok(())
    }

    pub fn tls_cert_fingerprint(&self) -> &str {
        &self.tls_cert_fingerprint
    }

    pub fn set_max_admitted_streams(&mut self, max: usize) {
        self.max_admitted_streams = max.min(TV_MAX_DEVICES);
    }

    pub fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    pub fn clear_pairing(&mut self) {
        self.pairing = None;
        self.global_code_failures = 0;
    }

    pub fn rotate_pairing(
        &mut self,
        allow_save: bool,
        now: Instant,
    ) -> Result<TvPairingSnapshot, String> {
        let qr_token = mint_qr_token()?;
        let qr_token_hash = domain_sha256(TV_QR_DOMAIN, qr_token.as_bytes());
        let manual_code = mint_manual_code()?;
        self.global_code_failures = 0;
        let creds = TvPairingCredentials {
            qr_token,
            qr_token_hash,
            qr_expires_at: now + QR_TOKEN_TTL,
            manual_code,
            code_expires_at: now + MANUAL_CODE_TTL,
            allow_save,
        };
        let snap = self.snapshot_from(&creds, now);
        self.pairing = Some(creds);
        Ok(snap)
    }

    pub fn pairing_snapshot(&self, now: Instant) -> Option<TvPairingSnapshot> {
        self.pairing
            .as_ref()
            .filter(|c| now < c.qr_expires_at && now < c.code_expires_at)
            .map(|c| self.snapshot_from(c, now))
    }

    fn snapshot_from(&self, c: &TvPairingCredentials, now: Instant) -> TvPairingSnapshot {
        TvPairingSnapshot {
            qr_token: c.qr_token.clone(),
            manual_code: c.manual_code.clone(),
            tls_cert_fingerprint: self.tls_cert_fingerprint.clone(),
            allow_save: c.allow_save,
            token_expires_in_secs: c.qr_expires_at.saturating_duration_since(now).as_secs(),
            code_expires_in_secs: c.code_expires_at.saturating_duration_since(now).as_secs(),
        }
    }

    pub fn prune_expired(&mut self, now: Instant) {
        self.devices
            .retain(|d| d.expires_at > now && d.revocation_epoch == self.revocation_epoch);
        self.code_failures_by_ip.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= CODE_LOCKOUT_WINDOW)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
    }

    pub fn revoke_device(&mut self, device_id: &str) -> bool {
        let before = self.devices.len();
        self.devices
            .retain(|d| !ct_eq(d.device_id.as_bytes(), device_id.as_bytes()));
        self.devices.len() < before
    }

    pub fn revoke_all(&mut self, keep_pairing: bool, now: Instant) -> Result<u64, String> {
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        self.devices.clear();
        self.code_failures_by_ip.clear();
        self.global_code_failures = 0;
        let allow_save = self.pairing.as_ref().is_some_and(|p| p.allow_save);
        if keep_pairing {
            self.rotate_pairing(allow_save, now)?;
        } else {
            self.pairing = None;
        }
        Ok(self.revocation_epoch)
    }

    pub fn pair(
        &mut self,
        req: &TvPairRequest,
        peer_ip: IpAddr,
        now: Instant,
    ) -> Result<TvPairResponse, TvPairError> {
        self.prune_expired(now);
        // Contract placeholder: validates client-asserted TLS pin fields fail-closed.
        // Production wiring onto /api/tv/v1/* stays disabled until local TLS termination
        // uses the certificate whose SHA-256 fingerprint is bound here.
        if !req.tls_verified {
            return Err(TvPairError::TlsRequired);
        }
        if !ct_eq(
            req.pinned_cert_fingerprint.as_bytes(),
            self.tls_cert_fingerprint.as_bytes(),
        ) {
            return Err(TvPairError::CertFingerprintMismatch);
        }
        if self.devices.len() >= self.max_admitted_streams {
            return Err(TvPairError::StreamLimitReached);
        }
        let allow_save = match &req.credential {
            TvPairMethod::Token { token } => {
                let creds = self.pairing.as_ref().ok_or(TvPairError::Invalid)?;
                if now >= creds.qr_expires_at {
                    return Err(TvPairError::Expired);
                }
                let candidate_hash = domain_sha256(TV_QR_DOMAIN, token.as_bytes());
                if !ct_eq(&candidate_hash, &creds.qr_token_hash) {
                    return Err(TvPairError::Invalid);
                }
                creds.allow_save && req.request_save
            }
            TvPairMethod::Code { code } => {
                let recent_ip_failures = self
                    .code_failures_by_ip
                    .get(&peer_ip)
                    .map(|q| q.len())
                    .unwrap_or(0);
                if recent_ip_failures >= CODE_MAX_FAILURES_PER_IP {
                    return Err(TvPairError::RateLimited);
                }
                let creds = self.pairing.as_ref().ok_or(TvPairError::Invalid)?;
                if now >= creds.code_expires_at {
                    return Err(TvPairError::Expired);
                }
                let normalized = normalize_manual_code(code);
                if normalized.len() == MANUAL_CODE_LEN
                    && ct_eq(normalized.as_bytes(), creds.manual_code.as_bytes())
                {
                    let granted_save = creds.allow_save && req.request_save;
                    self.code_failures_by_ip.remove(&peer_ip);
                    self.global_code_failures = 0;
                    granted_save
                } else {
                    if self.code_failures_by_ip.len() >= MAX_TRACKED_IPS
                        && !self.code_failures_by_ip.contains_key(&peer_ip)
                    {
                        if let Some(oldest_key) = self.code_failures_by_ip.keys().next().copied() {
                            self.code_failures_by_ip.remove(&oldest_key);
                        }
                    }
                    self.code_failures_by_ip
                        .entry(peer_ip)
                        .or_default()
                        .push_back(now);
                    self.global_code_failures = self.global_code_failures.saturating_add(1);
                    if self.global_code_failures >= CODE_GLOBAL_ROTATE_FAILURES {
                        if let Some(c) = self.pairing.as_mut() {
                            if let Ok(next_code) = mint_manual_code() {
                                c.manual_code = next_code;
                                c.code_expires_at = now + MANUAL_CODE_TTL;
                                self.global_code_failures = 0;
                            }
                        }
                    }
                    return Err(TvPairError::Invalid);
                }
            }
        };

        // Consume both invitation forms atomically upon successful pairing.
        self.pairing = None;

        let device_id = hex_encode(&random_bytes::<16>().map_err(|_| TvPairError::EntropyError)?);
        let raw_token = hex_encode(&random_bytes::<32>().map_err(|_| TvPairError::EntropyError)?);
        let csrf_token = hex_encode(&random_bytes::<16>().map_err(|_| TvPairError::EntropyError)?);
        let token_hash = domain_sha256(TV_TOKEN_DOMAIN, raw_token.as_bytes());

        self.devices.push(TvDeviceSession {
            device_id: device_id.clone(),
            device_label: req.device_label.clone(),
            token_hash,
            csrf_token: csrf_token.clone(),
            allow_save,
            revocation_epoch: self.revocation_epoch,
            expires_at: now + SESSION_TTL,
            lease_expires_at: now + TV_DISPLAY_LEASE_TTL,
            reader_revision: 0,
            decoder_axis: None,
            decoder_base: None,
            plans: VecDeque::new(),
            inflight_pull: Arc::new(Semaphore::new(TV_MAX_PER_DEVICE_INFLIGHT)),
            initiated_saves: HashSet::new(),
            save_ledger_order: VecDeque::new(),
            save_ledger: HashMap::new(),
        });

        let mut capabilities = vec![
            "Delayed playback".to_string(),
            "Independent Look-Back".to_string(),
        ];
        if allow_save {
            capabilities.push("Save clips".to_string());
        }

        Ok(TvPairResponse {
            device_id,
            device_label: req.device_label.clone(),
            access_token: raw_token,
            csrf_token,
            revocation_epoch: self.revocation_epoch,
            allow_save,
            lease_ttl_ms: TV_DISPLAY_LEASE_TTL.as_millis() as u64,
            renew_after_ms: TV_LEASE_RENEW_INTERVAL_MS,
            capabilities,
        })
    }

    fn find_device_idx(&self, raw_token: &str, now: Instant) -> Option<usize> {
        if !is_lower_hex(raw_token, 64) {
            return None;
        }
        let hash = domain_sha256(TV_TOKEN_DOMAIN, raw_token.as_bytes());
        let mut found = None;
        for (idx, d) in self.devices.iter().enumerate() {
            if ct_eq(&d.token_hash, &hash)
                && d.expires_at > now
                && d.revocation_epoch == self.revocation_epoch
            {
                found = Some(idx);
            }
        }
        found
    }

    pub fn renew_lease(
        &mut self,
        raw_token: &str,
        csrf_opt: Option<&str>,
        now: Instant,
    ) -> Result<TvLeaseResponse, TvAuthError> {
        self.prune_expired(now);
        let idx = self
            .find_device_idx(raw_token, now)
            .ok_or(TvAuthError::Unauthorized)?;
        let dev = &mut self.devices[idx];
        if let Some(csrf) = csrf_opt {
            if !ct_eq(csrf.as_bytes(), dev.csrf_token.as_bytes()) {
                return Err(TvAuthError::InvalidCsrf);
            }
        }
        dev.lease_expires_at = now + TV_DISPLAY_LEASE_TTL;
        Ok(TvLeaseResponse {
            device_id: dev.device_id.clone(),
            revocation_epoch: dev.revocation_epoch,
            allow_save: dev.allow_save,
            lease_ttl_ms: TV_DISPLAY_LEASE_TTL.as_millis() as u64,
            renew_after_ms: TV_LEASE_RENEW_INTERVAL_MS,
        })
    }

    fn authorize_active(
        &mut self,
        raw_token: &str,
        csrf_opt: Option<&str>,
        now: Instant,
    ) -> Result<VerifiedTvDevice, TvAuthError> {
        self.prune_expired(now);
        let idx = self
            .find_device_idx(raw_token, now)
            .ok_or(TvAuthError::Unauthorized)?;
        let dev = &self.devices[idx];
        if let Some(csrf) = csrf_opt {
            if !ct_eq(csrf.as_bytes(), dev.csrf_token.as_bytes()) {
                return Err(TvAuthError::InvalidCsrf);
            }
        }
        if now > dev.lease_expires_at {
            return Err(TvAuthError::LeaseExpired);
        }
        Ok(VerifiedTvDevice {
            device_id: dev.device_id.clone(),
            allow_save: dev.allow_save,
            revocation_epoch: dev.revocation_epoch,
            reader_revision: dev.reader_revision,
            inflight_pull: Arc::clone(&dev.inflight_pull),
        })
    }

    fn is_device_still_authorized(&self, device_id: &str, now: Instant) -> bool {
        self.devices.iter().any(|d| {
            ct_eq(d.device_id.as_bytes(), device_id.as_bytes())
                && d.expires_at > now
                && d.lease_expires_at >= now
                && d.revocation_epoch == self.revocation_epoch
        })
    }

    #[cfg(test)]
    pub fn expire_device_lease_for_test(&mut self, device_id: &str) -> bool {
        if let Some(dev) = self
            .devices
            .iter_mut()
            .find(|d| ct_eq(d.device_id.as_bytes(), device_id.as_bytes()))
        {
            dev.lease_expires_at = Instant::now() - Duration::from_secs(1);
            return true;
        }
        false
    }

    pub fn desk_status(&mut self, enabled: bool, now: Instant) -> TvDeskStatus {
        self.prune_expired(now);
        let devices = self
            .devices
            .iter()
            .map(|d| TvDeviceSummary {
                device_id: d.device_id.clone(),
                device_label: d.device_label.clone(),
                allow_save: d.allow_save,
                lease_active: now <= d.lease_expires_at,
                reader_revision: d.reader_revision,
            })
            .collect::<Vec<_>>();
        TvDeskStatus {
            enabled,
            max_admitted_streams: self.max_admitted_streams as u32,
            connected_count: devices.len() as u32,
            revocation_epoch: self.revocation_epoch,
            tls_cert_fingerprint: self.tls_cert_fingerprint.clone(),
            devices,
            pairing: self.pairing_snapshot(now),
        }
    }
}

#[derive(Clone)]
pub(super) struct TvCoreContext {
    pub feed: Arc<DvrFeed>,
    pub registry: Arc<Mutex<PlayheadRegistry>>,
    pub saves: SaveService,
}

impl TvCoreContext {
    pub(super) fn new(
        feed: Arc<DvrFeed>,
        registry: Arc<Mutex<PlayheadRegistry>>,
        saves: SaveService,
    ) -> Self {
        Self {
            feed,
            registry,
            saves,
        }
    }
}

struct BytesGuard {
    counter: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for BytesGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

pub struct TvHttpHandler {
    pub auth: Arc<Mutex<TvAuthState>>,
    core: TvCoreContext,
    inflight_sem: Arc<Semaphore>,
    plan_sem: Arc<Semaphore>,
    queued_bytes: Arc<AtomicUsize>,
    shedding: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    next_plan_seq: AtomicU64,
}

impl TvHttpHandler {
    pub(super) fn new(
        auth: Arc<Mutex<TvAuthState>>,
        core: TvCoreContext,
        shedding: Arc<AtomicBool>,
        enabled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            auth,
            core,
            inflight_sem: Arc::new(Semaphore::new(TV_MAX_GLOBAL_INFLIGHT)),
            plan_sem: Arc::new(Semaphore::new(TV_MAX_GLOBAL_INFLIGHT)),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            shedding,
            enabled,
            next_plan_seq: AtomicU64::new(1),
        }
    }

    pub fn is_shedding(&self) -> bool {
        self.shedding.load(Ordering::SeqCst)
    }

    pub fn set_shedding(&self, shedding: bool) {
        self.shedding.store(shedding, Ordering::SeqCst);
    }

    pub fn inflight_semaphore(&self) -> Arc<Semaphore> {
        Arc::clone(&self.inflight_sem)
    }

    fn try_reserve_bytes(&self, bytes: usize) -> Option<BytesGuard> {
        let mut current = self.queued_bytes.load(Ordering::SeqCst);
        loop {
            let next = current.checked_add(bytes)?;
            if next > TV_MAX_AGGREGATE_QUEUED_BYTES {
                return None;
            }
            match self.queued_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    return Some(BytesGuard {
                        counter: Arc::clone(&self.queued_bytes),
                        bytes,
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}

pub struct Service {
    auth: Arc<Mutex<TvAuthState>>,
    shedding: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
}

impl Service {
    pub fn new() -> Self {
        Self {
            auth: Arc::new(Mutex::new(TvAuthState::new())),
            shedding: Arc::new(AtomicBool::new(false)),
            enabled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn auth(&self) -> Arc<Mutex<TvAuthState>> {
        Arc::clone(&self.auth)
    }

    pub(super) fn make_handler(&self, core: TvCoreContext) -> Arc<TvHttpHandler> {
        self.enabled.store(true, Ordering::SeqCst);
        Arc::new(TvHttpHandler::new(
            Arc::clone(&self.auth),
            core,
            Arc::clone(&self.shedding),
            Arc::clone(&self.enabled),
        ))
    }

    pub fn start_pairing(
        &self,
        binding: &VerifiedBinding,
        allow_save: bool,
    ) -> Result<TvPairingSnapshot, TvDeskError> {
        if !binding.trusted() {
            return Err(TvDeskError::Denied);
        }
        let mut auth = self.auth.lock().map_err(|_| TvDeskError::Unavailable)?;
        if !binding.private_review_allowed() {
            auth.clear_pairing();
            return Err(TvDeskError::MirroredDisplay);
        }
        self.enabled.store(true, Ordering::SeqCst);
        auth.rotate_pairing(allow_save, Instant::now())
            .map_err(|_| TvDeskError::Unavailable)
    }

    pub fn status_for_desk(&self, binding: &VerifiedBinding) -> Result<TvDeskStatus, TvDeskError> {
        if !binding.trusted() {
            return Err(TvDeskError::Denied);
        }
        let mut auth = self.auth.lock().map_err(|_| TvDeskError::Unavailable)?;
        if !binding.private_review_allowed() {
            auth.clear_pairing();
            return Err(TvDeskError::MirroredDisplay);
        }
        Ok(auth.desk_status(self.enabled.load(Ordering::SeqCst), Instant::now()))
    }

    pub fn revoke_device(
        &self,
        binding: &VerifiedBinding,
        device_id: &str,
    ) -> Result<bool, TvDeskError> {
        if !binding.trusted() {
            return Err(TvDeskError::Denied);
        }
        let mut auth = self.auth.lock().map_err(|_| TvDeskError::Unavailable)?;
        Ok(auth.revoke_device(device_id))
    }

    pub fn revoke_all(&self, binding: &VerifiedBinding) -> Result<u64, TvDeskError> {
        if !binding.trusted() {
            return Err(TvDeskError::Denied);
        }
        let mut auth = self.auth.lock().map_err(|_| TvDeskError::Unavailable)?;
        let keep_pairing = binding.private_review_allowed() && self.enabled.load(Ordering::SeqCst);
        auth.revoke_all(keep_pairing, Instant::now())
            .map_err(|_| TvDeskError::Unavailable)
    }

    pub fn set_shedding(&self, shedding: bool) {
        self.shedding.store(shedding, Ordering::SeqCst);
    }

    pub fn shutdown(&self) {
        self.enabled.store(false, Ordering::SeqCst);
        if let Ok(mut auth) = self.auth.lock() {
            let _ = auth.revoke_all(false, Instant::now());
        }
    }
}

fn extract_tv_token(headers: &HashMap<String, String>) -> Option<String> {
    if let Some(auth) = headers.get("authorization") {
        if let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    extract_cookie(headers, TV_COOKIE_NAME)
}

fn check_tv_post_headers(
    headers: &HashMap<String, String>,
    host: &str,
    require_csrf_on_origin: bool,
) -> Result<Option<String>, (u16, &'static str)> {
    if !is_json_content_type(headers) {
        return Err((415, "application/json required"));
    }
    if let Some(sfs) = headers.get("sec-fetch-site") {
        if !sfs.eq_ignore_ascii_case("same-origin") {
            return Err((403, "cross-site request rejected"));
        }
    }
    if let Some(origin) = headers.get("origin") {
        let ok_https = origin == &format!("https://{host}");
        let ok_http = origin == &format!("http://{host}");
        if !ok_https && !ok_http {
            return Err((403, "origin mismatch"));
        }
        if require_csrf_on_origin {
            let Some(csrf) = headers.get("x-rf-tv-csrf") else {
                return Err((403, "missing tv csrf"));
            };
            return Ok(Some(csrf.clone()));
        }
    } else if require_csrf_on_origin
        && headers.get("authorization").is_none()
        && extract_cookie(headers, TV_COOKIE_NAME).is_some()
    {
        let Some(csrf) = headers.get("x-rf-tv-csrf") else {
            return Err((403, "missing tv csrf"));
        };
        return Ok(Some(csrf.clone()));
    }
    Ok(None)
}

async fn write_503(stream: &mut TcpStream, msg: &str) {
    let body = serde_json::json!({ "error": msg }).to_string();
    write_json(
        stream,
        503,
        "Service Unavailable",
        &[("Retry-After", "1".to_string())],
        &body,
    )
    .await;
}

struct RegistryConfigSnapshot {
    station_id: String,
    session_id: String,
    configured_delay_ms: u64,
    floor_start_ms: Option<u64>,
}

fn read_registry_config(
    core: &TvCoreContext,
) -> Result<RegistryConfigSnapshot, (u16, &'static str)> {
    let reg = core
        .registry
        .try_lock()
        .map_err(|_| (503, "core_registry_busy"))?;
    let active = reg.active.as_ref().ok_or((409, "delay_not_active"))?;
    if active.floor.is_held() && active.floor.row().is_none() {
        return Err((409, "floor_not_anchored"));
    }
    Ok(RegistryConfigSnapshot {
        station_id: reg.target.station_id.clone(),
        session_id: reg.target.session_id.clone(),
        configured_delay_ms: active.delay.configured_delay_ms(),
        floor_start_ms: active.floor.row().map(|r| r.start_ms),
    })
}

fn parse_plan_query(query: Option<&str>) -> Result<(SourceMode, Option<u64>), &'static str> {
    let mut mode = SourceMode::LiveDelay;
    let mut cursor_ms = None;
    let Some(q) = query.filter(|s| !s.is_empty()) else {
        return Ok((mode, cursor_ms));
    };
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=').ok_or("invalid query")?;
        match k {
            "mode" => {
                mode = match v {
                    "live_delay" => SourceMode::LiveDelay,
                    "look_back" => SourceMode::LookBack,
                    _ => return Err("invalid mode"),
                };
            }
            "cursor_ms" => {
                let parsed = parse_canonical_u64(v).ok_or("invalid cursor_ms")?;
                if parsed >= (1u64 << 53) {
                    return Err("unsafe cursor_ms");
                }
                cursor_ms = Some(parsed);
            }
            _ => return Err("unknown query parameter"),
        }
    }
    Ok((mode, cursor_ms))
}

fn parse_codec_strings(init: &CodecEpoch) -> Result<(String, String), ReadError> {
    let prefix = |header: &Option<String>, len| {
        base64::engine::general_purpose::STANDARD
            .decode(
                header
                    .as_ref()
                    .and_then(|s| s.get(..len))
                    .ok_or(ReadError::MissingInit)?,
            )
            .map_err(|_| ReadError::InvalidMedia)
    };
    let avc = prefix(&init.avc_b64, 12)?;
    let aac = prefix(&init.aac_b64, 8)?;
    if avc.len() != 9 || !aac.starts_with(&[0xaf, 0, 0x11, 0x90]) {
        return Err(ReadError::InvalidMedia);
    }
    Ok((
        format!("avc1.{:02X}{:02X}{:02X}", avc[6], avc[7], avc[8]),
        "mp4a.40.2".to_string(),
    ))
}

enum TvMediaRoute {
    Init {
        plan_id: u64,
        track: Track,
    },
    Frag {
        plan_id: u64,
        track: Track,
        seq: u64,
    },
}

fn parse_tv_media_route(path: &str) -> Option<TvMediaRoute> {
    let rest = path.strip_prefix("/api/tv/v1/plan/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let plan_id = parse_canonical_u64(parts.first()?)?;
    match parts.as_slice() {
        [_, "init", track_s] => {
            let track = match *track_s {
                "v" => Track::V,
                "a" => Track::A,
                _ => return None,
            };
            Some(TvMediaRoute::Init { plan_id, track })
        }
        [_, "frag", track_s, seq_s] => {
            let track = match *track_s {
                "v" => Track::V,
                "a" => Track::A,
                _ => return None,
            };
            let seq = parse_canonical_u64(seq_s)?;
            Some(TvMediaRoute::Frag {
                plan_id,
                track,
                seq,
            })
        }
        _ => None,
    }
}

pub(super) async fn handle_http_request(
    stream: &mut TcpStream,
    peer: SocketAddr,
    host: &str,
    req: &ParsedRequest,
    handler: Arc<TvHttpHandler>,
) {
    if !handler.enabled.load(Ordering::SeqCst) {
        write_error(stream, 404, "Not Found", "not found").await;
        return;
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("POST", "/api/tv/v1/pair") => {
            if let Err((code, msg)) = check_tv_post_headers(&req.headers, host, false) {
                let reason = if code == 415 {
                    "Unsupported Media Type"
                } else {
                    "Forbidden"
                };
                write_error(stream, code, reason, msg).await;
                return;
            }
            let Ok(pair_req) = serde_json::from_slice::<TvPairRequest>(&req.body) else {
                write_error(stream, 400, "Bad Request", "invalid tv pair request").await;
                return;
            };
            let result = {
                let Ok(mut auth) = handler.auth.lock() else {
                    write_error(stream, 500, "Internal Server Error", "auth unavailable").await;
                    return;
                };
                auth.pair(&pair_req, peer.ip(), Instant::now())
            };
            match result {
                Ok(resp) => {
                    let cookie = format!(
                        "{TV_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Secure; Path=/api/tv/v1; Max-Age={}",
                        resp.access_token,
                        SESSION_TTL.as_secs()
                    );
                    let body = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".into());
                    write_json(stream, 200, "OK", &[("Set-Cookie", cookie)], &body).await;
                }
                Err(TvPairError::TlsRequired) => {
                    write_error(stream, 403, "Forbidden", "tls_required").await;
                }
                Err(TvPairError::CertFingerprintMismatch) => {
                    write_error(stream, 403, "Forbidden", "tls_cert_pin_mismatch").await;
                }
                Err(TvPairError::RateLimited) => {
                    write_error(stream, 429, "Too Many Requests", "too many attempts").await;
                }
                Err(TvPairError::StreamLimitReached) => {
                    write_503(stream, "tv_stream_limit_reached").await;
                }
                Err(TvPairError::Expired) => {
                    write_error(stream, 401, "Unauthorized", "pairing expired").await;
                }
                Err(TvPairError::Invalid) => {
                    write_error(stream, 401, "Unauthorized", "invalid pairing credential").await;
                }
                Err(TvPairError::EntropyError) => {
                    write_error(stream, 500, "Internal Server Error", "entropy unavailable").await;
                }
            }
        }
        ("POST", "/api/tv/v1/lease") => {
            let csrf = match check_tv_post_headers(&req.headers, host, true) {
                Ok(c) => c,
                Err((code, msg)) => {
                    let reason = if code == 415 {
                        "Unsupported Media Type"
                    } else {
                        "Forbidden"
                    };
                    write_error(stream, code, reason, msg).await;
                    return;
                }
            };
            let Some(token) = extract_tv_token(&req.headers) else {
                write_error(stream, 401, "Unauthorized", "missing tv credential").await;
                return;
            };
            let res = {
                let Ok(mut auth) = handler.auth.lock() else {
                    write_error(stream, 500, "Internal Server Error", "auth unavailable").await;
                    return;
                };
                auth.renew_lease(&token, csrf.as_deref(), Instant::now())
            };
            match res {
                Ok(lease) => {
                    let body = serde_json::to_string(&lease).unwrap_or_else(|_| "{}".into());
                    write_json(stream, 200, "OK", &[], &body).await;
                }
                Err(TvAuthError::InvalidCsrf) => {
                    write_error(stream, 403, "Forbidden", "invalid csrf").await;
                }
                Err(TvAuthError::Unauthorized | TvAuthError::LeaseExpired) => {
                    write_error(stream, 401, "Unauthorized", "unauthorized").await;
                }
            }
        }
        ("GET", "/api/tv/v1/plan") => {
            handle_plan_request(stream, req, &handler).await;
        }
        ("GET", path) if path.starts_with("/api/tv/v1/plan/") => {
            let Some(route) = parse_tv_media_route(path) else {
                write_error(stream, 404, "Not Found", "not found").await;
                return;
            };
            handle_media_request(stream, req, route, &handler).await;
        }
        ("POST", "/api/tv/v1/save") => {
            handle_save_post(stream, host, req, &handler).await;
        }
        ("GET", path) if path.starts_with("/api/tv/v1/save/") => {
            let Some(op_id) = path.strip_prefix("/api/tv/v1/save/") else {
                write_error(stream, 404, "Not Found", "not found").await;
                return;
            };
            handle_save_status(stream, req, op_id, &handler).await;
        }
        (_, "/api/tv/v1/pair" | "/api/tv/v1/lease" | "/api/tv/v1/plan" | "/api/tv/v1/save") => {
            write_error(stream, 405, "Method Not Allowed", "method not allowed").await;
        }
        _ => {
            write_error(stream, 404, "Not Found", "not found").await;
        }
    }
}

async fn handle_plan_request(stream: &mut TcpStream, req: &ParsedRequest, handler: &TvHttpHandler) {
    let Some(token) = extract_tv_token(&req.headers) else {
        write_error(stream, 401, "Unauthorized", "missing tv credential").await;
        return;
    };
    let (mode, requested_cursor) = match parse_plan_query(req.query.as_deref()) {
        Ok(v) => v,
        Err(msg) => {
            write_error(stream, 400, "Bad Request", msg).await;
            return;
        }
    };
    let device = {
        let auth_res: Result<VerifiedTvDevice, (u16, &'static str)> = match handler.auth.lock() {
            Err(_) => Err((500, "auth unavailable")),
            Ok(mut auth) => match auth.authorize_active(&token, None, Instant::now()) {
                Ok(d) => Ok(d),
                Err(TvAuthError::LeaseExpired) => Err((401, "lease_expired")),
                Err(_) => Err((401, "unauthorized")),
            },
        };
        match auth_res {
            Ok(d) => d,
            Err((500, msg)) => {
                write_error(stream, 500, "Internal Server Error", msg).await;
                return;
            }
            Err((code, msg)) => {
                write_error(stream, code, "Unauthorized", msg).await;
                return;
            }
        }
    };
    if handler.is_shedding() {
        write_503(stream, "core_overload_shedding").await;
        return;
    }
    let Ok(_plan_permit) = handler.plan_sem.clone().try_acquire_owned() else {
        write_503(stream, "tv_plan_budget_exhausted").await;
        return;
    };
    let cfg = match read_registry_config(&handler.core) {
        Ok(c) => c,
        Err((503, msg)) => {
            write_503(stream, msg).await;
            return;
        }
        Err((code, msg)) => {
            write_error(stream, code, "Conflict", msg).await;
            return;
        }
    };

    struct PlanSnapshot {
        axis: StreamAxis,
        init: Arc<CodecEpoch>,
        node_ms: u64,
        wall_ms: u64,
        oldest_ms: u64,
        safe_end_ms: u64,
        target_ms: u64,
        target_seq: u64,
        video_codec: String,
        audio_codec: String,
        avc_sha256: String,
        aac_sha256: String,
        pair_sha256: String,
        selected: Vec<RowEvidence>,
    }

    let snap_res: Result<PlanSnapshot, (u16, &'static str)> = (|| {
        let view = handler.core.feed.try_save_view().map_err(|e| match e {
            ReadError::Unavailable => (503, "core_feed_busy"),
            _ => (409, "feed_unavailable"),
        })?;
        let axis = StreamAxis {
            station_id: cfg.station_id.clone(),
            session_id: cfg.session_id.clone(),
            fence: ContinuityFence {
                source_id: view.source(),
                ring_generation: view.generation(),
                publisher_epoch: view.publisher_epoch(),
                codec_epoch: view.codec_epoch(),
            },
        };
        let (edge_ms, arrived_ms) = view.edge().ok_or((409, "signal_lost"))?;
        if view
            .now
            .checked_sub(arrived_ms)
            .ok_or((409, "signal_lost"))?
            > 250
        {
            return Err((409, "signal_lost"));
        }
        let wall_ms = edge_ms
            .checked_sub(cfg.configured_delay_ms)
            .ok_or((409, "warming_up"))?;
        let rows = view.snapshot().map_err(|_| (409, "ring_unavailable"))?;
        let coverage =
            Coverage::measure(&axis, rows, view.edge()).map_err(|_| (409, "ring_discontinuity"))?;
        if coverage.bytes != view.bytes() {
            return Err((409, "ring_discontinuity"));
        }
        if coverage.completed_start_ms.is_none_or(|t| t < wall_ms) {
            return Err((409, "warming_up"));
        }
        if coverage.rows.len() < 2 {
            return Err((409, "warming_up"));
        }
        // Strict look_back eligibility: exclude row zero (preroll), require both tracks
        // complete at or before fresh_edge - configured_delay, and respect held start floor.
        let eligible_after_preroll = &coverage.rows[1..];
        let count = eligible_after_preroll
            .partition_point(|r| r.next_video_ms <= wall_ms && r.next_audio_ms <= wall_ms);
        let safe_all = &eligible_after_preroll[..count];
        let floor_idx = match cfg.floor_start_ms {
            Some(floor) => {
                if floor > wall_ms {
                    return Err((409, "warming_up"));
                }
                safe_all.partition_point(|r| r.video_ms[0] < floor)
            }
            None => 0,
        };
        let safe_rows = &safe_all[floor_idx..];
        let first_safe = safe_rows.first().ok_or((409, "warming_up"))?;
        let last_safe = safe_rows.last().ok_or((409, "warming_up"))?;
        let oldest_ms = first_safe.video_ms[0];
        let safe_end_ms = last_safe.next_video_ms.min(last_safe.next_audio_ms);
        if safe_end_ms <= oldest_ms {
            return Err((409, "warming_up"));
        }
        let nominal_target_ms = wall_ms
            .saturating_sub(TV_NOMINAL_HEADROOM_MS)
            .clamp(oldest_ms, safe_end_ms.saturating_sub(1));

        let target_ms = match mode {
            SourceMode::LiveDelay => {
                if let Some(c) = requested_cursor {
                    if c > wall_ms || c > safe_end_ms {
                        return Err((403, "ahead_of_delay_wall"));
                    }
                }
                nominal_target_ms
            }
            SourceMode::LookBack => {
                let c = requested_cursor.unwrap_or(nominal_target_ms);
                if c < oldest_ms {
                    return Err((410, "evicted"));
                }
                if c >= safe_end_ms || c > wall_ms {
                    return Err((403, "ahead_of_delay_wall"));
                }
                c
            }
        };

        let target_idx = safe_rows
            .partition_point(|r| r.video_ms[0] <= target_ms)
            .saturating_sub(1);
        let target_seq = safe_rows[target_idx].row.seq;
        let span_limit = wall_ms.min(target_ms.saturating_add(TV_MAX_PLAN_SPAN_MS));
        let mut bytes = 0usize;
        let mut selected = Vec::new();
        for r in safe_rows[target_idx..].iter().take(TV_MAX_PLAN_ROWS) {
            if r.next_video_ms > wall_ms || r.next_audio_ms > wall_ms {
                break;
            }
            if !selected.is_empty()
                && (r.video_ms[0] > span_limit || bytes.saturating_add(r.size) > TV_MAX_PLAN_BYTES)
            {
                break;
            }
            if r.size > TV_MAX_PLAN_BYTES {
                return Err((422, "media_limit"));
            }
            stage::playable(r).map_err(|_| (422, "timing_unsupported"))?;
            bytes = bytes.saturating_add(r.size);
            selected.push(r.as_ref().clone());
        }
        if selected.is_empty() {
            return Err((409, "warming_up"));
        }
        let init = view.init_shared().ok_or((409, "missing_init"))?;
        let (video_codec, audio_codec) =
            parse_codec_strings(&init).map_err(|_| (422, "invalid_codec_headers"))?;
        let avc_sha256 = init.avc_sha256.clone().ok_or((409, "missing_init"))?;
        let aac_sha256 = init.aac_sha256.clone().ok_or((409, "missing_init"))?;
        let pair_sha256 = init.pair_sha256.clone();
        let node_ms = view.now;
        drop(view);

        Ok(PlanSnapshot {
            axis,
            init,
            node_ms,
            wall_ms,
            oldest_ms,
            safe_end_ms,
            target_ms,
            target_seq,
            video_codec,
            audio_codec,
            avc_sha256,
            aac_sha256,
            pair_sha256,
            selected,
        })
    })();

    let snap = match snap_res {
        Ok(s) => s,
        Err((503, msg)) => {
            write_503(stream, msg).await;
            return;
        }
        Err((403, msg)) => {
            write_error(stream, 403, "Forbidden", msg).await;
            return;
        }
        Err((410, msg)) => {
            write_error(stream, 410, "Gone", msg).await;
            return;
        }
        Err((422, msg)) => {
            write_error(stream, 422, "Unprocessable Entity", msg).await;
            return;
        }
        Err((code, msg)) => {
            write_error(stream, code, "Conflict", msg).await;
            return;
        }
    };

    let plan_id = handler.next_plan_seq.fetch_add(1, Ordering::SeqCst);
    let expires_node_ms = snap.node_ms.saturating_add(TV_PLAN_TTL_MS);

    let dto_res: Result<TvPlanDto, (u16, &'static str)> = (|| {
        let mut auth = handler.auth.lock().map_err(|_| (500, "auth unavailable"))?;
        let now = Instant::now();
        let rev_epoch = auth.revocation_epoch;
        let Some(dev) = auth.devices.iter_mut().find(|d| {
            ct_eq(d.device_id.as_bytes(), device.device_id.as_bytes())
                && d.expires_at > now
                && d.lease_expires_at >= now
                && d.revocation_epoch == rev_epoch
        }) else {
            return Err((401, "revoked"));
        };
        let first_seq = snap.selected[0].row.seq;
        let last_seq = snap.selected[snap.selected.len() - 1].row.seq;
        let first_origin_ms = snap.selected[0].video_ms[0].min(snap.selected[0].audio_ms[0]);
        if dev.decoder_axis.as_ref() != Some(&snap.axis)
            || dev.decoder_base.is_some_and(|b| first_seq < b.first_seq)
        {
            dev.decoder_axis = Some(snap.axis.clone());
            dev.decoder_base = Some(Decoder {
                first_seq,
                origin_ms: first_origin_ms,
            });
        }
        let base = dev.decoder_base.unwrap_or(Decoder {
            first_seq,
            origin_ms: first_origin_ms,
        });
        let mut stage_rows = Vec::with_capacity(snap.selected.len());
        for ev in &snap.selected {
            let Some(n) = ev
                .row
                .seq
                .checked_sub(base.first_seq)
                .and_then(|v| v.checked_add(1))
                .and_then(|v| u32::try_from(v).ok())
            else {
                return Err((422, "seq_overflow"));
            };
            stage_rows.push(StageRow {
                seq: ev.row.seq,
                n,
                v_start_ms: ev.video_ms[0],
                v_end_ms: ev.next_video_ms,
                a_start_ms: ev.audio_ms[0],
                a_end_ms: ev.next_audio_ms,
                video_pts_ms: ev.video_ms.clone(),
            });
        }
        dev.reader_revision = dev.reader_revision.saturating_add(1);
        let reader_revision = dev.reader_revision;
        let stored = TvStoredPlan {
            plan_id,
            reader_revision,
            axis: snap.axis.clone(),
            source_id_hex: snap.axis.fence.source_id.to_hex(),
            configured_delay_ms: cfg.configured_delay_ms,
            floor_start_ms: cfg.floor_start_ms,
            origin_ms: base.origin_ms,
            expires_node_ms,
            first_seq,
            last_seq,
            init: Arc::clone(&snap.init),
            rows: stage_rows.clone(),
            evidence: snap.selected,
        };
        if dev.plans.len() >= TV_MAX_STORED_PLANS_PER_DEVICE {
            dev.plans.pop_front();
        }
        dev.plans.push_back(stored);

        Ok(TvPlanDto {
            plan_id,
            device_id: dev.device_id.clone(),
            reader_revision,
            axis: snap.axis,
            mode,
            origin_ms: base.origin_ms,
            node_ms: snap.node_ms,
            expires_node_ms,
            configured_delay_ms: cfg.configured_delay_ms,
            nominal_delay_ms: cfg
                .configured_delay_ms
                .saturating_add(TV_NOMINAL_HEADROOM_MS),
            wall_ms: snap.wall_ms,
            oldest_ms: snap.oldest_ms,
            safe_end_ms: snap.safe_end_ms,
            target_ms: snap.target_ms,
            first_seq,
            target_seq: snap.target_seq,
            last_seq,
            video_codec: snap.video_codec,
            audio_codec: snap.audio_codec,
            avc_sha256: snap.avc_sha256,
            aac_sha256: snap.aac_sha256,
            pair_sha256: snap.pair_sha256,
            revocation_epoch: dev.revocation_epoch,
            rows: stage_rows,
        })
    })();

    match dto_res {
        Ok(dto) => {
            let body = serde_json::to_string(&dto).unwrap_or_else(|_| "{}".into());
            write_json(stream, 200, "OK", &[], &body).await;
        }
        Err((401, msg)) => {
            write_error(stream, 401, "Unauthorized", msg).await;
        }
        Err((422, msg)) => {
            write_error(stream, 422, "Unprocessable Entity", msg).await;
        }
        Err((500, msg)) => {
            write_error(stream, 500, "Internal Server Error", msg).await;
        }
        Err((code, msg)) => {
            write_error(stream, code, "Conflict", msg).await;
        }
    }
}

async fn handle_media_request(
    stream: &mut TcpStream,
    req: &ParsedRequest,
    route: TvMediaRoute,
    handler: &TvHttpHandler,
) {
    let Some(token) = extract_tv_token(&req.headers) else {
        write_error(stream, 401, "Unauthorized", "missing tv credential").await;
        return;
    };
    let (plan_id, track, seq_opt) = match route {
        TvMediaRoute::Init { plan_id, track } => (plan_id, track, None),
        TvMediaRoute::Frag {
            plan_id,
            track,
            seq,
        } => (plan_id, track, Some(seq)),
    };

    let auth_plan_res: Result<(VerifiedTvDevice, TvStoredPlan), (u16, &'static str)> = (|| {
        let mut auth = handler.auth.lock().map_err(|_| (500, "auth unavailable"))?;
        let now = Instant::now();
        let dev = match auth.authorize_active(&token, None, now) {
            Ok(d) => d,
            Err(TvAuthError::LeaseExpired) => return Err((401, "lease_expired")),
            Err(_) => return Err((401, "unauthorized")),
        };
        let stored_plan = auth
            .devices
            .iter()
            .find(|d| ct_eq(d.device_id.as_bytes(), dev.device_id.as_bytes()))
            .and_then(|d| d.plans.iter().find(|p| p.plan_id == plan_id))
            .cloned()
            .ok_or((403, "unknown_or_foreign_plan"))?;
        Ok((dev, stored_plan))
    })();
    let (device, plan) = match auth_plan_res {
        Ok(v) => v,
        Err((401, msg)) => {
            write_error(stream, 401, "Unauthorized", msg).await;
            return;
        }
        Err((403, msg)) => {
            write_error(stream, 403, "Forbidden", msg).await;
            return;
        }
        Err((_, msg)) => {
            write_error(stream, 500, "Internal Server Error", msg).await;
            return;
        }
    };

    if handler.is_shedding() {
        write_503(stream, "core_overload_shedding").await;
        return;
    }
    let Ok(_global_permit) = handler.inflight_sem.clone().try_acquire_owned() else {
        write_503(stream, "global_tv_media_budget_exhausted").await;
        return;
    };
    let Ok(_device_permit) = device.inflight_pull.clone().try_acquire_owned() else {
        write_503(stream, "device_inflight_limit").await;
        return;
    };

    let target_seq = seq_opt.unwrap_or(plan.first_seq);
    let Some((stage_row, proof)) = plan.proof(target_seq) else {
        write_error(stream, 403, "Forbidden", "seq_outside_delayed_plan").await;
        return;
    };
    if proof.size > MAX_PENDING {
        write_error(stream, 422, "Unprocessable Entity", "media_limit").await;
        return;
    }
    let Some(_bytes_guard) = handler.try_reserve_bytes(proof.size) else {
        write_503(stream, "aggregate_tv_bytes_budget_exhausted").await;
        return;
    };

    // Observe immutable Arc<SequencedGop> briefly and release all ring locks before mux/network I/O.
    let observed: Result<Arc<crate::buffer::SequencedGop>, (u16, &'static str)> = (|| {
        let view = handler.core.feed.try_save_view().map_err(|e| match e {
            ReadError::Unavailable => (503, "core_feed_busy"),
            _ => (409, "feed_unavailable"),
        })?;
        if view.now >= plan.expires_node_ms {
            return Err((410, "plan_expired"));
        }
        if view.source() != plan.axis.fence.source_id
            || view.generation() != plan.axis.fence.ring_generation
            || view.publisher_epoch() != plan.axis.fence.publisher_epoch
            || view.codec_epoch() != plan.axis.fence.codec_epoch
        {
            return Err((409, "continuity_broken"));
        }
        let (edge_ms, arrived_ms) = view.edge().ok_or((409, "signal_lost"))?;
        if view.now.saturating_sub(arrived_ms) > 250 {
            return Err((409, "signal_lost"));
        }
        let live_cfg = read_registry_config(&handler.core)?;
        let effective_delay_ms = plan.configured_delay_ms.max(live_cfg.configured_delay_ms);
        let effective_floor_ms = match (plan.floor_start_ms, live_cfg.floor_start_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let wall_ms = edge_ms
            .checked_sub(effective_delay_ms)
            .ok_or((403, "ahead_of_delay_wall"))?;
        if proof.next_video_ms > wall_ms || proof.next_audio_ms > wall_ms {
            return Err((403, "ahead_of_delay_wall"));
        }
        if effective_floor_ms.is_some_and(|floor| proof.video_ms[0] < floor) {
            return Err((403, "before_start_floor"));
        }
        view.observe(proof, &plan.init).map_err(|e| match e {
            ReadError::Evicted | ReadError::Expired => (410, "evicted"),
            ReadError::Unavailable => (503, "core_feed_busy"),
            _ => (409, "media_unavailable"),
        })
    })();

    let gop = match observed {
        Ok(g) => g,
        Err((503, msg)) => {
            write_503(stream, msg).await;
            return;
        }
        Err((403, msg)) => {
            write_error(stream, 403, "Forbidden", msg).await;
            return;
        }
        Err((410, msg)) => {
            write_error(stream, 410, "Gone", msg).await;
            return;
        }
        Err((code, msg)) => {
            write_error(stream, code, "Conflict", msg).await;
            return;
        }
    };

    // Off-lock validation and codec-copy fMP4 muxing (zero re-encoding).
    let stage_track = match track {
        Track::V => stage::Track::Video,
        Track::A => stage::Track::Audio,
    };
    let muxed = validate_row_frames(&gop, proof, &plan.init).and_then(|_| {
        if seq_opt.is_some() {
            stage::fragment(
                stage_track,
                stage_row.n,
                plan.origin_ms,
                proof,
                &gop.gop.frames,
            )
        } else {
            let (Some(avc), Some(aac)) = plan.init.header_bytes().ok_or(ReadError::MissingInit)?
            else {
                return Err(ReadError::MissingInit);
            };
            stage::init(stage_track, &avc, &aac)
        }
    });

    let bytes = match muxed {
        Ok(b) => b,
        Err(ReadError::InvalidMedia | ReadError::MissingInit | ReadError::Limit) => {
            write_error(stream, 422, "Unprocessable Entity", "invalid_media").await;
            return;
        }
        Err(_) => {
            write_error(stream, 409, "Conflict", "mux_failed").await;
            return;
        }
    };

    // Recheck revocation, lease, and shedding before delivering bytes over the wire.
    if handler.is_shedding() {
        write_503(stream, "core_overload_shedding").await;
        return;
    }
    let still_ok = handler
        .auth
        .lock()
        .ok()
        .is_some_and(|a| a.is_device_still_authorized(&device.device_id, Instant::now()));
    if !still_ok {
        write_error(stream, 401, "Unauthorized", "revoked_or_lease_expired").await;
        return;
    }

    let content_type = match track {
        Track::V => "video/mp4",
        Track::A => "audio/mp4",
    };
    write_response_with_timeout(
        stream,
        200,
        "OK",
        content_type,
        &[
            ("X-RF-Plan", plan_id.to_string()),
            ("X-RF-Seq", target_seq.to_string()),
        ],
        &bytes,
        TV_WRITE_DEADLINE,
    )
    .await;
}

fn sanitize_save_reply(op_id: &str, reply: SaveReply) -> (u16, TvSaveReceipt) {
    match reply {
        SaveReply::Saved {
            operation_id,
            requested_start_ms,
            requested_end_ms,
            actual_start_ms,
            actual_end_ms,
            duration_ms,
            reused,
            ..
        } => (
            200,
            TvSaveReceipt::Saved {
                operation_id,
                requested_start_ms,
                requested_end_ms,
                actual_start_ms,
                actual_end_ms,
                duration_ms,
                reused,
            },
        ),
        SaveReply::InProgress { operation_id } => (202, TvSaveReceipt::InProgress { operation_id }),
        SaveReply::NotFound { operation_id } => (404, TvSaveReceipt::NotFound { operation_id }),
        SaveReply::Disabled { .. } => (
            503,
            TvSaveReceipt::Rejected {
                operation_id: op_id.to_string(),
                code: TvSaveRejectCode::NotReady,
                message: "Save library is unavailable.".into(),
                earliest_ms: None,
                wall_ms: None,
            },
        ),
        SaveReply::Ready { .. } => (
            500,
            TvSaveReceipt::Rejected {
                operation_id: op_id.to_string(),
                code: TvSaveRejectCode::StorageError,
                message: "Unexpected save reply.".into(),
                earliest_ms: None,
                wall_ms: None,
            },
        ),
        SaveReply::Rejected {
            code,
            message,
            earliest_ms,
            wall_ms,
        } => match code {
            SaveCode::Expired => (
                410,
                TvSaveReceipt::Expired {
                    operation_id: op_id.to_string(),
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::Busy => (
                503,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::Busy,
                    message,
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::NotReady => (
                409,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::NotReady,
                    message,
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::InvalidRange => (
                400,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::InvalidRange,
                    // The request itself was checked before, so only its size is left to refuse.
                    message:
                        "Nothing was saved, because this part is too large. Choose a shorter part."
                            .into(),
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::StaleSession => (
                409,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::StaleSession,
                    message,
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::StorageError | SaveCode::DiskFull => (
                500,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::StorageError,
                    message,
                    earliest_ms,
                    wall_ms,
                },
            ),
            SaveCode::AudioUnsupported | SaveCode::TimingUnsupported => (
                422,
                TvSaveReceipt::Rejected {
                    operation_id: op_id.to_string(),
                    code: TvSaveRejectCode::Unsupported,
                    message,
                    earliest_ms,
                    wall_ms,
                },
            ),
        },
    }
}

async fn write_save_receipt(stream: &mut TcpStream, status: u16, receipt: &TvSaveReceipt) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        410 => "Gone",
        422 => "Unprocessable Entity",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let extra = if status == 503 {
        vec![("Retry-After", "1".to_string())]
    } else {
        Vec::new()
    };
    let body = serde_json::to_string(receipt).unwrap_or_else(|_| "{}".into());
    write_json(stream, status, reason, &extra, &body).await;
}

async fn handle_save_post(
    stream: &mut TcpStream,
    host: &str,
    req: &ParsedRequest,
    handler: &TvHttpHandler,
) {
    let csrf = match check_tv_post_headers(&req.headers, host, true) {
        Ok(c) => c,
        Err((code, msg)) => {
            let reason = if code == 415 {
                "Unsupported Media Type"
            } else {
                "Forbidden"
            };
            write_error(stream, code, reason, msg).await;
            return;
        }
    };
    let Some(token) = extract_tv_token(&req.headers) else {
        write_error(stream, 401, "Unauthorized", "missing tv credential").await;
        return;
    };
    let Ok(save_req) = serde_json::from_slice::<TvSaveRequest>(&req.body) else {
        write_error(stream, 400, "Bad Request", "invalid tv save request").await;
        return;
    };
    if !save_req.valid() {
        let receipt = TvSaveReceipt::Rejected {
            operation_id: save_req.operation_id.clone(),
            code: TvSaveRejectCode::InvalidRange,
            message: "The Save range or operation ID is invalid.".into(),
            earliest_ms: None,
            wall_ms: None,
        };
        write_save_receipt(stream, 400, &receipt).await;
        return;
    }

    let save_auth_res: Result<(VerifiedTvDevice, Option<TvStoredPlan>), (u16, &'static str)> =
        (|| {
            let mut auth = handler.auth.lock().map_err(|_| (500, "auth unavailable"))?;
            let now = Instant::now();
            let dev = match auth.authorize_active(&token, csrf.as_deref(), now) {
                Ok(d) => d,
                Err(TvAuthError::InvalidCsrf) => return Err((403, "invalid csrf")),
                Err(TvAuthError::LeaseExpired) => return Err((401, "lease_expired")),
                Err(TvAuthError::Unauthorized) => return Err((401, "unauthorized")),
            };
            if !dev.allow_save {
                return Err((403, "save_forbidden"));
            }
            let plan = auth
                .devices
                .iter_mut()
                .find(|d| ct_eq(d.device_id.as_bytes(), dev.device_id.as_bytes()))
                .map(|d| {
                    d.initiated_saves.insert(save_req.operation_id.clone());
                    d.plans
                        .iter()
                        .find(|p| p.plan_id == save_req.plan_id)
                        .cloned()
                })
                .flatten();
            Ok((dev, plan))
        })();
    let (device, stored_plan) = match save_auth_res {
        Ok(v) => v,
        Err((401, msg)) => {
            write_error(stream, 401, "Unauthorized", msg).await;
            return;
        }
        Err((403, "save_forbidden")) => {
            let receipt = TvSaveReceipt::Rejected {
                operation_id: save_req.operation_id.clone(),
                code: TvSaveRejectCode::Forbidden,
                message: "Save is not permitted for this TV.".into(),
                earliest_ms: None,
                wall_ms: None,
            };
            write_save_receipt(stream, 403, &receipt).await;
            return;
        }
        Err((403, msg)) => {
            write_error(stream, 403, "Forbidden", msg).await;
            return;
        }
        Err((_, msg)) => {
            write_error(stream, 500, "Internal Server Error", msg).await;
            return;
        }
    };

    if handler.is_shedding() {
        let receipt = TvSaveReceipt::Rejected {
            operation_id: save_req.operation_id.clone(),
            code: TvSaveRejectCode::Busy,
            message: "Core is busy. Retry the same request.".into(),
            earliest_ms: None,
            wall_ms: None,
        };
        write_save_receipt(stream, 503, &receipt).await;
        return;
    }

    let core = handler.core.clone();
    let auth_arc = Arc::clone(&handler.auth);
    let device_id = device.device_id.clone();
    let reader_rev = stored_plan
        .as_ref()
        .map_or(device.reader_revision, |p| p.reader_revision);
    let intent = save_req.to_intent(reader_rev);
    let op_id = save_req.operation_id.clone();

    let (status, receipt) = tokio::task::spawn_blocking(move || {
        let store = match core.saves.library() {
            Some(Ok(s)) => s,
            Some(Err(reason)) => {
                return sanitize_save_reply(&op_id, SaveReply::Disabled { reason: *reason })
            }
            None => {
                return sanitize_save_reply(
                    &op_id,
                    SaveReply::Rejected {
                        code: SaveCode::NotReady,
                        message: "Save library is starting up".into(),
                        earliest_ms: None,
                        wall_ms: None,
                    },
                )
            }
        };

        let job = match core.saves.admit_satellite(&intent.operation_id) {
            Ok(j) => j,
            Err(reply) => return sanitize_save_reply(&op_id, reply),
        };

        // Idempotent receipt lookup survives both ring eviction and plan expiry.
        match store.lookup(&intent.operation_id, Some(&intent)) {
            Ok(Some(saved)) => {
                let (st, receipt) = sanitize_save_reply(&op_id, saved);
                if let Ok(mut auth) = auth_arc.lock() {
                    if let Some(d) = auth
                        .devices
                        .iter_mut()
                        .find(|d| ct_eq(d.device_id.as_bytes(), device_id.as_bytes()))
                    {
                        d.upsert_receipt(&op_id, receipt.clone());
                    }
                }
                return (st, receipt);
            }
            Ok(None) => {}
            Err(_) => return sanitize_save_reply(&op_id, SaveCode::StorageError.reject()),
        }

        let Some(plan) = stored_plan else {
            return sanitize_save_reply(&op_id, SaveCode::StaleSession.reject());
        };
        if plan.axis.station_id != intent.station_id
            || plan.axis.session_id != intent.session_id
            || plan.source_id_hex != intent.source_id
        {
            return sanitize_save_reply(&op_id, SaveCode::StaleSession.reject());
        }

        // Pin exact satellite viewer range without consulting or mutating main HDMI cursor.
        let pin_res: Result<Pin, SaveReply> = (|| {
            let live_cfg = read_registry_config(&core).map_err(|(code, _)| {
                if code == 503 {
                    SaveCode::Busy.reject()
                } else {
                    SaveCode::StaleSession.reject()
                }
            })?;
            let view = core.feed.try_save_view().map_err(|e| match e {
                ReadError::Unavailable => SaveCode::Busy.reject(),
                _ => SaveCode::NotReady.reject(),
            })?;
            if view.source() != plan.axis.fence.source_id
                || view.generation() != plan.axis.fence.ring_generation
                || view.publisher_epoch() != plan.axis.fence.publisher_epoch
                || view.codec_epoch() != plan.axis.fence.codec_epoch
            {
                return Err(SaveCode::StaleSession.reject());
            }
            let Some((edge_ms, arrived_ms)) = view.edge() else {
                return Err(SaveCode::NotReady.reject());
            };
            if view.now.saturating_sub(arrived_ms) > 250 {
                return Err(SaveCode::NotReady.reject());
            }
            let effective_delay_ms = plan.configured_delay_ms.max(live_cfg.configured_delay_ms);
            let effective_floor_ms = match (plan.floor_start_ms, live_cfg.floor_start_ms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            let wall = edge_ms
                .checked_sub(effective_delay_ms)
                .ok_or_else(|| SaveCode::NotReady.reject())?;
            let rows = view.snapshot().map_err(|_| SaveCode::NotReady.reject())?;
            let coverage = Coverage::measure(&plan.axis, rows, view.edge())
                .map_err(|_| SaveCode::NotReady.reject())?;
            if coverage.bytes != view.bytes()
                || coverage.completed_start_ms.is_none_or(|t| t < wall)
            {
                return Err(SaveCode::NotReady.reject());
            }
            if coverage.rows.len() < 2 {
                return Err(SaveCode::NotReady.bounds(None, Some(wall)));
            }
            let eligible = &coverage.rows[1..];
            let safe =
                eligible.partition_point(|r| r.next_video_ms <= wall && r.next_audio_ms <= wall);
            let rows = &eligible[..safe];
            let Some(first) = rows.first() else {
                return Err(SaveCode::NotReady.bounds(None, Some(wall)));
            };
            let earliest =
                effective_floor_ms.map_or(first.video_ms[0], |start| first.video_ms[0].max(start));
            if earliest > wall {
                return Err(SaveCode::NotReady.bounds(Some(earliest), Some(wall)));
            }
            if intent.start_ms < earliest {
                return Err(SaveCode::Expired.bounds(Some(earliest), Some(wall)));
            }
            if view.now >= plan.expires_node_ms {
                return Err(SaveCode::StaleSession.reject());
            }
            if rows
                .last()
                .is_none_or(|r| r.next_video_ms.min(r.next_audio_ms) < intent.end_ms)
            {
                return Err(SaveCode::NotReady.bounds(Some(earliest), Some(wall)));
            }
            let start = rows.partition_point(|r| r.next_video_ms <= intent.start_ms);
            let end = rows.partition_point(|r| r.video_ms[0] < intent.end_ms);
            let selected = &rows[start..end];
            if selected.is_empty() {
                return Err(SaveCode::NotReady.bounds(Some(earliest), Some(wall)));
            }
            job.reserve_satellite(selected.iter().map(|r| r.size).sum())?;
            let init = view
                .init_shared()
                .ok_or_else(|| SaveCode::NotReady.reject())?;
            let mut pinned = Vec::with_capacity(selected.len());
            for proof in selected {
                let payload = view
                    .observe(proof, &init)
                    .map_err(|_| SaveCode::NotReady.reject())?;
                pinned.push((proof.clone(), payload));
            }
            let origin = view.audio_origin();
            drop(view);
            Ok(Pin {
                rows: pinned,
                init,
                origin,
            })
        })();

        let pin = match pin_res {
            Ok(p) => p,
            Err(reply) => {
                let (st, receipt) = sanitize_save_reply(&op_id, reply);
                if matches!(receipt, TvSaveReceipt::Expired { .. }) {
                    if let Ok(mut auth) = auth_arc.lock() {
                        if let Some(d) = auth
                            .devices
                            .iter_mut()
                            .find(|d| ct_eq(d.device_id.as_bytes(), device_id.as_bytes()))
                        {
                            d.upsert_receipt(&op_id, receipt.clone());
                        }
                    }
                }
                return (st, receipt);
            }
        };

        // Recheck revocation before durable commit admission.
        let still_authorized = auth_arc
            .lock()
            .ok()
            .is_some_and(|a| a.is_device_still_authorized(&device_id, Instant::now()));
        if !still_authorized {
            return (
                401,
                TvSaveReceipt::Rejected {
                    operation_id: op_id,
                    code: TvSaveRejectCode::Forbidden,
                    message: "Device access revoked.".into(),
                    earliest_ms: None,
                    wall_ms: None,
                },
            );
        }

        let commit_reply = store.commit(intent, pin).unwrap_or_else(SaveCode::reject);
        let (st, receipt) = sanitize_save_reply(&op_id, commit_reply);
        if let Ok(mut auth) = auth_arc.lock() {
            if let Some(d) = auth
                .devices
                .iter_mut()
                .find(|d| ct_eq(d.device_id.as_bytes(), device_id.as_bytes()))
            {
                d.upsert_receipt(&op_id, receipt.clone());
            }
        }
        (st, receipt)
    })
    .await
    .unwrap_or_else(|_| {
        sanitize_save_reply(&save_req.operation_id, SaveCode::StorageError.reject())
    });

    write_save_receipt(stream, status, &receipt).await;
}

async fn handle_save_status(
    stream: &mut TcpStream,
    req: &ParsedRequest,
    op_id: &str,
    handler: &TvHttpHandler,
) {
    if !is_lower_hex(op_id, 64) {
        write_error(stream, 400, "Bad Request", "invalid operation_id").await;
        return;
    }
    let Some(token) = extract_tv_token(&req.headers) else {
        write_error(stream, 401, "Unauthorized", "missing tv credential").await;
        return;
    };

    let status_auth_res: Result<(String, Option<TvSaveReceipt>, bool), (u16, &'static str)> =
        (|| {
            let mut auth = handler.auth.lock().map_err(|_| (500, "auth unavailable"))?;
            let now = Instant::now();
            let dev = match auth.authorize_active(&token, None, now) {
                Ok(d) => d,
                Err(TvAuthError::LeaseExpired) => return Err((401, "lease_expired")),
                Err(_) => return Err((401, "unauthorized")),
            };
            let entry = auth
                .devices
                .iter()
                .find(|d| ct_eq(d.device_id.as_bytes(), dev.device_id.as_bytes()))
                .map(|d| {
                    (
                        d.save_ledger.get(op_id).cloned(),
                        d.initiated_saves.contains(op_id),
                    )
                })
                .unwrap_or((None, false));
            Ok((dev.device_id, entry.0, entry.1))
        })();
    let (device_id, cached, initiated) = match status_auth_res {
        Ok(v) => v,
        Err((401, msg)) => {
            write_error(stream, 401, "Unauthorized", msg).await;
            return;
        }
        Err((_, msg)) => {
            write_error(stream, 500, "Internal Server Error", msg).await;
            return;
        }
    };

    if let Some(receipt) = cached {
        let status = match &receipt {
            TvSaveReceipt::Saved { .. } => 200,
            TvSaveReceipt::InProgress { .. } => 202,
            TvSaveReceipt::Expired { .. } => 410,
            TvSaveReceipt::NotFound { .. } => 404,
            TvSaveReceipt::Rejected { .. } => 409,
        };
        write_save_receipt(stream, status, &receipt).await;
        return;
    }

    if !initiated {
        let receipt = TvSaveReceipt::NotFound {
            operation_id: op_id.to_string(),
        };
        write_save_receipt(stream, 404, &receipt).await;
        return;
    }

    match handler.core.saves.is_in_progress(op_id) {
        Ok(true) => {
            let receipt = TvSaveReceipt::InProgress {
                operation_id: op_id.to_string(),
            };
            write_save_receipt(stream, 202, &receipt).await;
            return;
        }
        Err(_) => {
            let receipt = TvSaveReceipt::Rejected {
                operation_id: op_id.to_string(),
                code: TvSaveRejectCode::Busy,
                message: "Save is busy. Retry the same request.".into(),
                earliest_ms: None,
                wall_ms: None,
            };
            write_save_receipt(stream, 503, &receipt).await;
            return;
        }
        Ok(false) => {}
    }

    let core = handler.core.clone();
    let auth_arc = Arc::clone(&handler.auth);
    let op_owned = op_id.to_string();
    let (status, receipt) = tokio::task::spawn_blocking(move || {
        let Some(Ok(store)) = core.saves.library() else {
            return (
                404,
                TvSaveReceipt::NotFound {
                    operation_id: op_owned,
                },
            );
        };
        match store.lookup(&op_owned, None) {
            Ok(Some(saved)) => {
                let (st, receipt) = sanitize_save_reply(&op_owned, saved);
                if let Ok(mut auth) = auth_arc.lock() {
                    if let Some(d) = auth
                        .devices
                        .iter_mut()
                        .find(|d| ct_eq(d.device_id.as_bytes(), device_id.as_bytes()))
                    {
                        d.upsert_receipt(&op_owned, receipt.clone());
                    }
                }
                (st, receipt)
            }
            Ok(None) => (
                404,
                TvSaveReceipt::NotFound {
                    operation_id: op_owned,
                },
            ),
            Err(_) => sanitize_save_reply(&op_owned, SaveCode::StorageError.reject()),
        }
    })
    .await
    .unwrap_or_else(|_| sanitize_save_reply(op_id, SaveCode::StorageError.reject()));

    write_save_receipt(stream, status, &receipt).await;
}

#[cfg(test)]
#[test]
fn a_part_that_is_too_large_says_so() {
    let (status, receipt) = sanitize_save_reply("op", SaveCode::InvalidRange.reject());
    assert_eq!(status, 400);
    assert!(matches!(
        receipt,
        TvSaveReceipt::Rejected { message, .. } if message.contains("too large")
    ));
}
