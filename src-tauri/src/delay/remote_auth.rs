use super::remote_wire::{RemoteAction, RemoteSaveStatus};
use base64::Engine;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const QR_TOKEN_TTL: Duration = Duration::from_secs(15 * 60);
pub const MANUAL_CODE_TTL: Duration = Duration::from_secs(10 * 60);
pub const SESSION_TTL: Duration = Duration::from_secs(4 * 60 * 60);
pub const MAX_SESSIONS: usize = 32;
pub const MAX_SSE_PER_SESSION: usize = 2;
pub const CODE_LOCKOUT_WINDOW: Duration = Duration::from_secs(60);
pub const CODE_MAX_FAILURES_PER_IP: usize = 5;
pub const CODE_GLOBAL_ROTATE_FAILURES: u32 = 15;
pub const MAX_TRACKED_IPS: usize = 128;
pub const SAVE_LEDGER_CAPACITY: usize = 64;

const MANUAL_CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const MANUAL_CODE_LEN: usize = 6;

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(input);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| format!("OS entropy unavailable: {e}"))?;
    Ok(buf)
}

pub fn mint_csp_nonce() -> Result<String, String> {
    let bytes = random_bytes::<16>()?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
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

pub fn normalize_manual_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

#[derive(Clone, Debug)]
struct TokenBucket {
    tokens: f64,
    capacity: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(capacity: f64, refill_per_sec: f64, now: Instant) -> Self {
        Self {
            tokens: capacity,
            capacity,
            refill_per_sec,
            last_refill: now,
        }
    }

    fn try_take(&mut self, cost: f64, now: Instant) -> bool {
        let elapsed = now
            .saturating_duration_since(self.last_refill)
            .as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        self.last_refill = now;
        if self.tokens + 1e-9 >= cost {
            self.tokens = (self.tokens - cost).max(0.0);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionRecord {
    pub id_hash: [u8; 32],
    pub csrf_token: String,
    pub revocation_epoch: u64,
    pub expires_at: Instant,
    /// The open event streams of this phone, oldest first.
    streams: VecDeque<Arc<Notify>>,
    transport_bucket: TokenBucket,
    new_save_bucket: TokenBucket,
    retry_save_bucket: TokenBucket,
    seen_save_ops: VecDeque<String>,
}

#[derive(Clone, Debug)]
pub struct PairingCredentials {
    pub qr_token: String,
    qr_token_hash: [u8; 32],
    pub qr_expires_at: Instant,
    pub manual_code: String,
    pub code_expires_at: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingSnapshot {
    pub qr_token: String,
    pub manual_code: String,
    pub token_expires_in_secs: u64,
    pub code_expires_in_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairError {
    Invalid,
    Expired,
    RateLimited,
    EntropyError,
}

#[derive(Clone, Debug)]
pub struct PairedSession {
    pub cookie_token: String,
    pub csrf_token: String,
    pub revocation_epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionAuthError {
    Unauthorized,
    InvalidCsrf,
    RateLimited,
}

#[derive(Clone, Debug, Default)]
pub struct RemoteSaveLedger {
    order: VecDeque<String>,
    entries: HashMap<String, RemoteSaveStatus>,
}

impl RemoteSaveLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert(&mut self, status: RemoteSaveStatus) {
        let key = status.operation_id().to_string();
        if let Some(existing) = self.entries.get(&key) {
            // A finished clip is the only news that may replace a final answer.
            if existing.is_terminal() && !matches!(status, RemoteSaveStatus::Saved { .. }) {
                return;
            }
        } else {
            if self.order.len() >= SAVE_LEDGER_CAPACITY {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, status);
    }

    pub fn get(&self, op_id: &str) -> Option<&RemoteSaveStatus> {
        self.entries.get(op_id)
    }

    pub fn snapshot(&self) -> Vec<RemoteSaveStatus> {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id).cloned())
            .collect()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub struct RemoteAuthState {
    revocation_epoch: u64,
    pairing: Option<PairingCredentials>,
    sessions: Vec<SessionRecord>,
    code_failures_by_ip: HashMap<IpAddr, VecDeque<Instant>>,
    global_code_failures: u32,
    code_auto_rotations: u64,
    pub ledger: RemoteSaveLedger,
}

impl RemoteAuthState {
    pub fn new() -> Self {
        Self {
            revocation_epoch: 1,
            pairing: None,
            sessions: Vec::new(),
            code_failures_by_ip: HashMap::new(),
            global_code_failures: 0,
            code_auto_rotations: 0,
            ledger: RemoteSaveLedger::new(),
        }
    }

    pub fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[cfg(test)]
    pub fn code_auto_rotations(&self) -> u64 {
        self.code_auto_rotations
    }

    pub fn rotate_pairing(&mut self, now: Instant) -> Result<PairingSnapshot, String> {
        let qr_token = mint_qr_token()?;
        let qr_token_hash = sha256_bytes(qr_token.as_bytes());
        let manual_code = mint_manual_code()?;
        self.global_code_failures = 0;
        let creds = PairingCredentials {
            qr_token,
            qr_token_hash,
            qr_expires_at: now + QR_TOKEN_TTL,
            manual_code,
            code_expires_at: now + MANUAL_CODE_TTL,
        };
        let snap = Self::snapshot_from(&creds, now);
        self.pairing = Some(creds);
        Ok(snap)
    }

    pub fn ensure_pairing(&mut self, now: Instant) -> Result<PairingSnapshot, String> {
        let needs_rotate = match &self.pairing {
            None => true,
            Some(c) => now >= c.qr_expires_at || now >= c.code_expires_at,
        };
        if needs_rotate {
            self.rotate_pairing(now)
        } else {
            Ok(Self::snapshot_from(self.pairing.as_ref().unwrap(), now))
        }
    }

    #[cfg(test)]
    pub fn pairing_snapshot(&self, now: Instant) -> Option<PairingSnapshot> {
        self.pairing
            .as_ref()
            .filter(|c| now < c.qr_expires_at && now < c.code_expires_at)
            .map(|c| Self::snapshot_from(c, now))
    }

    fn snapshot_from(c: &PairingCredentials, now: Instant) -> PairingSnapshot {
        PairingSnapshot {
            qr_token: c.qr_token.clone(),
            manual_code: c.manual_code.clone(),
            token_expires_in_secs: c.qr_expires_at.saturating_duration_since(now).as_secs(),
            code_expires_in_secs: c.code_expires_at.saturating_duration_since(now).as_secs(),
        }
    }

    pub fn prune_expired(&mut self, now: Instant) {
        let before = self.sessions.len();
        self.sessions
            .retain(|s| s.expires_at > now && s.revocation_epoch == self.revocation_epoch);
        if before != self.sessions.len() {
            tracing::info!(name: "rf.phone_removed", count=self.sessions.len());
        }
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

    pub fn connected_count(&mut self, now: Instant) -> u32 {
        self.prune_expired(now);
        self.sessions.len() as u32
    }

    pub fn revoke_all(&mut self, now: Instant, keep_pairing: bool) -> Result<u64, String> {
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        if !self.sessions.is_empty() {
            tracing::info!(name: "rf.phone_removed", count=0);
        }
        self.sessions.clear();
        self.code_failures_by_ip.clear();
        self.global_code_failures = 0;
        if keep_pairing {
            self.rotate_pairing(now)?;
        } else {
            self.pairing = None;
        }
        Ok(self.revocation_epoch)
    }

    pub fn pair_with_token(
        &mut self,
        token: &str,
        now: Instant,
    ) -> Result<PairedSession, PairError> {
        self.prune_expired(now);
        let creds = self.pairing.as_ref().ok_or(PairError::Invalid)?;
        if now >= creds.qr_expires_at {
            return Err(PairError::Expired);
        }
        let candidate_hash = sha256_bytes(token.as_bytes());
        if !ct_eq(&candidate_hash, &creds.qr_token_hash) {
            return Err(PairError::Invalid);
        }
        self.create_session(now)
    }

    pub fn pair_with_code(
        &mut self,
        code: &str,
        peer_ip: IpAddr,
        now: Instant,
    ) -> Result<PairedSession, PairError> {
        self.prune_expired(now);
        let recent_ip_failures = self
            .code_failures_by_ip
            .get(&peer_ip)
            .map(|q| q.len())
            .unwrap_or(0);
        if recent_ip_failures >= CODE_MAX_FAILURES_PER_IP {
            return Err(PairError::RateLimited);
        }
        let Some(creds) = self.pairing.as_ref() else {
            return Err(PairError::Invalid);
        };
        if now >= creds.code_expires_at {
            return Err(PairError::Expired);
        }
        let normalized = normalize_manual_code(code);
        if normalized.len() == MANUAL_CODE_LEN
            && ct_eq(normalized.as_bytes(), creds.manual_code.as_bytes())
        {
            self.code_failures_by_ip.remove(&peer_ip);
            self.global_code_failures = 0;
            return self.create_session(now);
        }

        if self.code_failures_by_ip.len() >= MAX_TRACKED_IPS
            && !self.code_failures_by_ip.contains_key(&peer_ip)
        {
            if let Some(oldest_key) = self.code_failures_by_ip.keys().next().copied() {
                self.code_failures_by_ip.remove(&oldest_key);
            }
        }
        let entry = self.code_failures_by_ip.entry(peer_ip).or_default();
        entry.push_back(now);
        self.global_code_failures = self.global_code_failures.saturating_add(1);
        if self.global_code_failures >= CODE_GLOBAL_ROTATE_FAILURES {
            if let Some(c) = self.pairing.as_mut() {
                if let Ok(next_code) = mint_manual_code() {
                    c.manual_code = next_code;
                    c.code_expires_at = now + MANUAL_CODE_TTL;
                    self.global_code_failures = 0;
                    self.code_auto_rotations = self.code_auto_rotations.saturating_add(1);
                }
            }
        }
        Err(PairError::Invalid)
    }

    fn create_session(&mut self, now: Instant) -> Result<PairedSession, PairError> {
        let token_bytes = random_bytes::<32>().map_err(|_| PairError::EntropyError)?;
        let csrf_bytes = random_bytes::<16>().map_err(|_| PairError::EntropyError)?;
        let cookie_token = hex_encode(&token_bytes);
        let session_hash = sha256_bytes(cookie_token.as_bytes());
        let csrf_token = hex_encode(&csrf_bytes);

        if self.sessions.len() >= MAX_SESSIONS {
            self.sessions.remove(0);
            tracing::info!(name: "rf.phone_removed", count=self.sessions.len());
        }
        let record = SessionRecord {
            id_hash: session_hash,
            csrf_token: csrf_token.clone(),
            revocation_epoch: self.revocation_epoch,
            expires_at: now + SESSION_TTL,
            streams: VecDeque::new(),
            transport_bucket: TokenBucket::new(8.0, 4.0, now),
            new_save_bucket: TokenBucket::new(1.0, 0.5, now),
            retry_save_bucket: TokenBucket::new(2.0, 2.0, now),
            seen_save_ops: VecDeque::new(),
        };
        self.sessions.push(record);
        tracing::info!(name: "rf.phone_paired", count=self.sessions.len());
        Ok(PairedSession {
            cookie_token,
            csrf_token,
            revocation_epoch: self.revocation_epoch,
        })
    }

    fn find_session_idx(&self, cookie_token: &str, now: Instant) -> Option<usize> {
        if cookie_token.len() != 64 || !cookie_token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let hash = sha256_bytes(cookie_token.as_bytes());
        let mut found: Option<usize> = None;
        for (i, s) in self.sessions.iter().enumerate() {
            if ct_eq(&s.id_hash, &hash)
                && s.expires_at > now
                && s.revocation_epoch == self.revocation_epoch
            {
                found = Some(i);
            }
        }
        found
    }

    pub fn verify_session(
        &mut self,
        cookie_token: &str,
        now: Instant,
    ) -> Option<([u8; 32], String, u64)> {
        self.prune_expired(now);
        let idx = self.find_session_idx(cookie_token, now)?;
        let s = &self.sessions[idx];
        Some((s.id_hash, s.csrf_token.clone(), s.revocation_epoch))
    }

    /// The newest stream always gets in and ends the oldest one at once. A phone that changed its network
    /// leaves connections behind that look open for minutes, and they must not lock it out.
    /// The caller drops everything of its stream as soon as it is notified.
    pub fn acquire_sse(
        &mut self,
        cookie_token: &str,
        now: Instant,
    ) -> Option<([u8; 32], Arc<Notify>)> {
        self.prune_expired(now);
        let idx = self.find_session_idx(cookie_token, now)?;
        let s = &mut self.sessions[idx];
        if s.streams.len() >= MAX_SSE_PER_SESSION {
            if let Some(oldest) = s.streams.pop_front() {
                oldest.notify_one();
            }
        }
        let replaced = Arc::new(Notify::new());
        s.streams.push_back(Arc::clone(&replaced));
        Some((s.id_hash, replaced))
    }

    /// False once the phone was removed or its pairing has expired.
    pub fn is_paired(&self, session_hash: &[u8; 32], now: Instant) -> bool {
        self.sessions
            .iter()
            .any(|s| ct_eq(&s.id_hash, session_hash) && s.expires_at > now)
    }

    pub fn release_sse(&mut self, session_hash: &[u8; 32], stream: &Arc<Notify>) {
        for s in &mut self.sessions {
            if ct_eq(&s.id_hash, session_hash) {
                s.streams.retain(|open| !Arc::ptr_eq(open, stream));
            }
        }
    }

    pub fn authorize_action(
        &mut self,
        cookie_token: &str,
        csrf_header: &str,
        action: &RemoteAction,
        now: Instant,
    ) -> Result<u64, ActionAuthError> {
        self.prune_expired(now);
        let idx = self
            .find_session_idx(cookie_token, now)
            .ok_or(ActionAuthError::Unauthorized)?;
        let ledger_has_op = action
            .save_operation_id()
            .is_some_and(|op| self.ledger.get(op).is_some());
        let s = &mut self.sessions[idx];
        if !ct_eq(csrf_header.as_bytes(), s.csrf_token.as_bytes()) {
            return Err(ActionAuthError::InvalidCsrf);
        }
        let allowed = match action {
            RemoteAction::Save6s { operation_id, .. } => {
                let is_retry =
                    ledger_has_op || s.seen_save_ops.iter().any(|seen| seen == operation_id);
                if is_retry {
                    s.retry_save_bucket.try_take(1.0, now)
                } else if s.new_save_bucket.try_take(1.0, now) {
                    if s.seen_save_ops.len() >= SAVE_LEDGER_CAPACITY {
                        s.seen_save_ops.pop_front();
                    }
                    s.seen_save_ops.push_back(operation_id.clone());
                    true
                } else {
                    false
                }
            }
            _ => s.transport_bucket.try_take(1.0, now),
        };
        if !allowed {
            return Err(ActionAuthError::RateLimited);
        }
        Ok(s.revocation_epoch)
    }
}
