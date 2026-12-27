use super::remote_auth::{mint_csp_nonce, ActionAuthError, PairError, RemoteAuthState};
use super::remote_wire::{
    PairRequest, PublicRemoteState, RemoteAck, RemoteAckReject, RemoteAction,
    RemoteCommandEnvelope, RemoteSaveStatus, SessionPayload,
};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, oneshot, watch, Semaphore};

pub const MAX_CONCURRENT_CONNECTIONS: usize = 48;
pub const MAX_SSE_STREAMS: usize = 40;
pub const MAX_HEAD_BYTES: usize = 4096;
pub const MAX_BODY_BYTES: usize = 2048;
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(3);
pub const BODY_TIMEOUT: Duration = Duration::from_secs(2);
pub const SSE_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// The page looks for a new connection when it hears nothing for 10 seconds.
pub const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(4);
pub const ACTION_ACK_TIMEOUT: Duration = Duration::from_millis(2500);
pub const EMBEDDED_UI_HTML: &str = include_str!("remote_ui.html");
#[cfg(test)]
pub const EMBEDDED_UI_MAX_BYTES: usize = 18 * 1024;

pub const REMOTE_CAPABILITIES: [&str; 2] = ["Control this TV", "Save clips"];

#[derive(Clone, Debug)]
pub enum BroadcastEvent {
    State(PublicRemoteState),
    SaveStatus(RemoteSaveStatus),
    Revoked { revocation_epoch: u64 },
}

pub type CommandSink = Arc<dyn Fn(RemoteCommandEnvelope) + Send + Sync>;

pub fn is_allowed_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // 127.0.0.0/8 loopback
    o[0] == 127
        // 10.0.0.0/8 RFC1918
        || o[0] == 10
        // 172.16.0.0/12 RFC1918
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        // 192.168.0.0/16 RFC1918
        || (o[0] == 192 && o[1] == 168)
        // 169.254.0.0/16 link-local
        || (o[0] == 169 && o[1] == 254)
        // 100.64.0.0/10 CGNAT / Tailscale
        || (o[0] == 100 && (64..=127).contains(&o[1]))
}

pub fn is_allowed_peer_ip(ip: IpAddr, allow_override: bool) -> bool {
    if allow_override {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => is_allowed_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                is_allowed_ipv4(v4)
            } else {
                v6.is_loopback()
            }
        }
    }
}

pub fn validate_host_header(
    host: &str,
    bound_port: u16,
    allow_override: bool,
    override_host: Option<&str>,
) -> bool {
    if host.is_empty()
        || host
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b == b'/' || b == b'\\')
    {
        return false;
    }
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) if !n.is_empty() => match p.parse::<u16>() {
            Ok(port) => (n, port),
            Err(_) => return false,
        },
        None => (host, 80),
        _ => return false,
    };
    if port != bound_port {
        return false;
    }
    if name.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(v4) = name.parse::<Ipv4Addr>() {
        return is_allowed_peer_ip(IpAddr::V4(v4), allow_override);
    }
    if allow_override && override_host.is_some_and(|h| name.eq_ignore_ascii_case(h)) {
        return true;
    }
    false
}

pub struct RemoteServerCore {
    pub auth: Mutex<RemoteAuthState>,
    pub state: Mutex<PublicRemoteState>,
    pending_acks: Mutex<HashMap<u64, oneshot::Sender<RemoteAck>>>,
    next_cmd_id: AtomicU64,
    pub events_tx: broadcast::Sender<BroadcastEvent>,
    conn_sem: Arc<Semaphore>,
    sse_sem: Arc<Semaphore>,
    dispatcher: Mutex<Option<CommandSink>>,
    bound_port: AtomicU64,
    allow_override: AtomicBool,
    override_host: Mutex<Option<String>>,
    tv_handler: Mutex<Option<Arc<super::tv_satellite::TvHttpHandler>>>,
}

impl RemoteServerCore {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(128);
        Self {
            auth: Mutex::new(RemoteAuthState::new()),
            state: Mutex::new(PublicRemoteState::initial(1)),
            pending_acks: Mutex::new(HashMap::new()),
            next_cmd_id: AtomicU64::new(1),
            events_tx,
            conn_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_CONNECTIONS)),
            sse_sem: Arc::new(Semaphore::new(MAX_SSE_STREAMS)),
            dispatcher: Mutex::new(None),
            bound_port: AtomicU64::new(0),
            allow_override: AtomicBool::new(false),
            override_host: Mutex::new(None),
            tv_handler: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub fn open_streams(&self) -> usize {
        MAX_SSE_STREAMS - self.sse_sem.available_permits()
    }

    pub fn attach_tv_satellite(&self, handler: Option<Arc<super::tv_satellite::TvHttpHandler>>) {
        if let Ok(mut slot) = self.tv_handler.lock() {
            *slot = handler;
        }
    }

    pub fn tv_satellite_handler(&self) -> Option<Arc<super::tv_satellite::TvHttpHandler>> {
        self.tv_handler.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_dispatcher(&self, sink: Option<CommandSink>) {
        if let Ok(mut slot) = self.dispatcher.lock() {
            *slot = sink;
        }
    }

    pub fn set_bind_meta(&self, port: u16, allow_override: bool, override_host: Option<String>) {
        self.bound_port.store(u64::from(port), Ordering::SeqCst);
        self.allow_override.store(allow_override, Ordering::SeqCst);
        if let Ok(mut h) = self.override_host.lock() {
            *h = override_host;
        }
    }

    pub fn publish_state(&self, mut next: PublicRemoteState) -> Result<(), String> {
        if !next.valid() {
            return Err("Invalid remote state".into());
        }
        let epoch = self
            .auth
            .lock()
            .map_err(|_| "Remote auth lock poisoned".to_string())?
            .revocation_epoch();
        next.revocation_epoch = epoch;
        if let Ok(mut slot) = self.state.lock() {
            *slot = next.clone();
        }
        let _ = self.events_tx.send(BroadcastEvent::State(next));
        Ok(())
    }

    /// Returns what the ledger holds now, because a final answer outlives later news.
    pub fn report_save_outcome(
        &self,
        status: RemoteSaveStatus,
    ) -> Result<RemoteSaveStatus, String> {
        let status = {
            let mut auth = self
                .auth
                .lock()
                .map_err(|_| "Remote auth lock poisoned".to_string())?;
            auth.ledger.upsert(status.clone());
            let kept = auth.ledger.get(status.operation_id()).cloned();
            kept.unwrap_or(status)
        };
        let _ = self
            .events_tx
            .send(BroadcastEvent::SaveStatus(status.clone()));
        Ok(status)
    }

    pub fn ack_command(&self, ack: RemoteAck) -> Result<(), String> {
        if let Some(ref st) = ack.save_status {
            let _ = self.report_save_outcome(st.clone());
        }
        if let Ok(mut map) = self.pending_acks.lock() {
            if let Some(tx) = map.remove(&ack.command_id) {
                let _ = tx.send(ack);
            }
        }
        Ok(())
    }

    pub fn revoke_all(&self, keep_pairing: bool) -> Result<u64, String> {
        let epoch = {
            let mut auth = self
                .auth
                .lock()
                .map_err(|_| "Remote auth lock poisoned".to_string())?;
            auth.revoke_all(Instant::now(), keep_pairing)?
        };
        if let Ok(mut st) = self.state.lock() {
            st.revocation_epoch = epoch;
        }
        if let Ok(mut pending) = self.pending_acks.lock() {
            for (command_id, tx) in pending.drain() {
                let _ = tx.send(RemoteAck {
                    command_id,
                    accepted: false,
                    reason: Some(RemoteAckReject::Revoked),
                    save_status: None,
                });
            }
        }
        let _ = self.events_tx.send(BroadcastEvent::Revoked {
            revocation_epoch: epoch,
        });
        Ok(epoch)
    }

    pub fn current_state(&self) -> PublicRemoteState {
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| PublicRemoteState::initial(1))
    }

    fn bound_port(&self) -> u16 {
        self.bound_port.load(Ordering::SeqCst) as u16
    }

    fn allow_override(&self) -> bool {
        self.allow_override.load(Ordering::SeqCst)
    }

    fn override_host(&self) -> Option<String> {
        self.override_host.lock().ok().and_then(|g| g.clone())
    }
}

pub struct RunningServer {
    pub local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningServer {
    pub fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        self.task.abort();
    }
}

pub async fn start_listener(
    bind_addr: SocketAddr,
    allow_override: bool,
    override_host: Option<String>,
    core: Arc<RemoteServerCore>,
) -> Result<RunningServer, String> {
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|e| format!("Could not bind remote listener on {bind_addr}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Could not read remote listener address: {e}"))?;
    core.set_bind_meta(local_addr.port(), allow_override, override_host);
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    };
                    if !is_allowed_peer_ip(peer.ip(), core.allow_override()) {
                        drop(stream);
                        continue;
                    }
                    let Ok(permit) = core.conn_sem.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let conn_core = Arc::clone(&core);
                    let conn_shutdown = shutdown_rx.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = stream.set_nodelay(true);
                        handle_connection(stream, peer, conn_core, conn_shutdown).await;
                    });
                }
            }
        }
    });

    Ok(RunningServer {
        local_addr,
        shutdown_tx,
        task,
    })
}

pub(super) struct ParsedRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

enum ParseError {
    BadRequest(&'static str),
    PayloadTooLarge,
    HeaderTooLarge,
    Timeout,
    Closed,
}

const SINGLETON_HEADERS: [&str; 9] = [
    "host",
    "origin",
    "cookie",
    "content-length",
    "content-type",
    "x-rf-csrf",
    "x-rf-tv-csrf",
    "authorization",
    "sec-fetch-site",
];

async fn read_request(stream: &mut TcpStream) -> Result<ParsedRequest, ParseError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let head_end = tokio::time::timeout(HEADER_TIMEOUT, async {
        loop {
            if let Some(pos) = find_header_end(&buf) {
                return Ok(pos);
            }
            if buf.len() >= MAX_HEAD_BYTES {
                return Err(ParseError::HeaderTooLarge);
            }
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|_| ParseError::Closed)?;
            if n == 0 {
                return Err(ParseError::Closed);
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_HEAD_BYTES && find_header_end(&buf).is_none() {
                return Err(ParseError::HeaderTooLarge);
            }
        }
    })
    .await
    .map_err(|_| ParseError::Timeout)??;

    let head_bytes = &buf[..head_end];
    let head_str =
        std::str::from_utf8(head_bytes).map_err(|_| ParseError::BadRequest("non-utf8 headers"))?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines
        .next()
        .ok_or(ParseError::BadRequest("missing request line"))?;
    let mut parts = req_line.split(' ');
    let method = parts
        .next()
        .ok_or(ParseError::BadRequest("missing method"))?;
    let raw_target = parts
        .next()
        .ok_or(ParseError::BadRequest("missing target"))?;
    let version = parts
        .next()
        .ok_or(ParseError::BadRequest("missing version"))?;
    if parts.next().is_some() || (version != "HTTP/1.1" && version != "HTTP/1.0") {
        return Err(ParseError::BadRequest("invalid request line"));
    }
    let lower_target = raw_target.to_ascii_lowercase();
    if !raw_target.starts_with('/')
        || raw_target.contains("..")
        || raw_target.contains('\\')
        || lower_target.contains("%2e")
        || lower_target.contains("%2f")
        || lower_target.contains("%5c")
    {
        return Err(ParseError::BadRequest("invalid path"));
    }
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (raw_target.to_string(), None),
    };

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name_raw, val_raw) = line
            .split_once(':')
            .ok_or(ParseError::BadRequest("malformed header"))?;
        if name_raw.is_empty() || name_raw.bytes().any(|b| b.is_ascii_whitespace()) {
            return Err(ParseError::BadRequest("invalid header name"));
        }
        let name = name_raw.to_ascii_lowercase();
        let val = val_raw.trim().to_string();
        if val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(ParseError::BadRequest("invalid header value"));
        }
        if name == "transfer-encoding" {
            return Err(ParseError::BadRequest("transfer-encoding rejected"));
        }
        if SINGLETON_HEADERS.contains(&name.as_str()) && headers.contains_key(&name) {
            return Err(ParseError::BadRequest("duplicate header"));
        }
        headers.insert(name, val);
    }

    let content_length = match headers.get("content-length") {
        None => 0usize,
        Some(raw) => {
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ParseError::BadRequest("invalid content-length"));
            }
            let n = raw
                .parse::<usize>()
                .map_err(|_| ParseError::PayloadTooLarge)?;
            if n > MAX_BODY_BYTES {
                return Err(ParseError::PayloadTooLarge);
            }
            n
        }
    };

    let body_start = head_end + 4;
    let mut body = Vec::with_capacity(content_length);
    if body_start < buf.len() {
        let available = &buf[body_start..];
        let take = available.len().min(content_length);
        body.extend_from_slice(&available[..take]);
    }
    if body.len() < content_length {
        tokio::time::timeout(BODY_TIMEOUT, async {
            while body.len() < content_length {
                let remaining = content_length - body.len();
                let to_read = remaining.min(tmp.len());
                let n = stream
                    .read(&mut tmp[..to_read])
                    .await
                    .map_err(|_| ParseError::Closed)?;
                if n == 0 {
                    return Err(ParseError::BadRequest("truncated body"));
                }
                body.extend_from_slice(&tmp[..n]);
            }
            Ok(())
        })
        .await
        .map_err(|_| ParseError::Timeout)??;
    }

    Ok(ParsedRequest {
        method: method.to_string(),
        path,
        query,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub(super) fn extract_cookie(headers: &HashMap<String, String>, name: &str) -> Option<String> {
    let raw = headers.get("cookie")?;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub(super) fn is_json_content_type(headers: &HashMap<String, String>) -> bool {
    let Some(ct) = headers.get("content-type") else {
        return false;
    };
    ct.split(';')
        .next()
        .map(str::trim)
        .is_some_and(|m| m.eq_ignore_ascii_case("application/json"))
}

fn check_same_origin_post(
    headers: &HashMap<String, String>,
    host: &str,
) -> Result<(), (u16, &'static str)> {
    let expected_origin = format!("http://{host}");
    match headers.get("origin") {
        Some(origin) if origin == &expected_origin => {}
        _ => return Err((403, "origin mismatch")),
    }
    if let Some(sfs) = headers.get("sec-fetch-site") {
        if !sfs.eq_ignore_ascii_case("same-origin") {
            return Err((403, "cross-site request rejected"));
        }
    }
    if !is_json_content_type(headers) {
        return Err((415, "application/json required"));
    }
    Ok(())
}

pub(super) async fn write_response_with_timeout(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
    timeout: Duration,
) {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    let _ = tokio::time::timeout(timeout, async {
        stream.write_all(head.as_bytes()).await?;
        if !body.is_empty() {
            stream.write_all(body).await?;
        }
        stream.flush().await
    })
    .await;
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
) {
    write_response_with_timeout(
        stream,
        status,
        reason,
        content_type,
        extra_headers,
        body,
        BODY_TIMEOUT,
    )
    .await;
}

pub(super) async fn write_json(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, String)],
    body: &str,
) {
    write_response(
        stream,
        status,
        reason,
        "application/json; charset=utf-8",
        extra_headers,
        body.as_bytes(),
    )
    .await;
}

pub(super) async fn write_error(stream: &mut TcpStream, status: u16, reason: &str, msg: &str) {
    let body = serde_json::json!({ "error": msg }).to_string();
    write_json(stream, status, reason, &[], &body).await;
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    core: Arc<RemoteServerCore>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let req = match read_request(&mut stream).await {
        Ok(r) => r,
        Err(ParseError::HeaderTooLarge) => {
            write_error(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "headers too large",
            )
            .await;
            return;
        }
        Err(ParseError::PayloadTooLarge) => {
            write_error(&mut stream, 413, "Payload Too Large", "body too large").await;
            return;
        }
        Err(ParseError::BadRequest(m)) => {
            write_error(&mut stream, 400, "Bad Request", m).await;
            return;
        }
        Err(ParseError::Timeout) => {
            write_error(&mut stream, 408, "Request Timeout", "timeout").await;
            return;
        }
        Err(ParseError::Closed) => return,
    };

    let Some(host) = req.headers.get("host").cloned() else {
        write_error(&mut stream, 400, "Bad Request", "missing host").await;
        return;
    };
    if !validate_host_header(
        &host,
        core.bound_port(),
        core.allow_override(),
        core.override_host().as_deref(),
    ) {
        write_error(&mut stream, 403, "Forbidden", "invalid host").await;
        return;
    }

    if req.method == "OPTIONS" {
        write_error(&mut stream, 405, "Method Not Allowed", "options disallowed").await;
        return;
    }

    if req.path.starts_with("/api/tv/v1/") {
        if let Some(tv_handler) = core.tv_satellite_handler() {
            super::tv_satellite::handle_http_request(&mut stream, peer, &host, &req, tv_handler)
                .await;
        } else {
            write_error(&mut stream, 404, "Not Found", "not found").await;
        }
        return;
    }

    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => {
            let Ok(nonce) = mint_csp_nonce() else {
                write_error(
                    &mut stream,
                    500,
                    "Internal Server Error",
                    "entropy unavailable",
                )
                .await;
                return;
            };
            let html = EMBEDDED_UI_HTML.replace("__RF_CSP_NONCE__", &nonce);
            let csp = format!(
                "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
            );
            write_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                &[
                    ("Content-Security-Policy", csp),
                    ("Pragma", "no-cache".into()),
                ],
                html.as_bytes(),
            )
            .await;
        }
        ("POST", "/api/remote/v1/pair") => {
            if let Err((code, msg)) = check_same_origin_post(&req.headers, &host) {
                let reason = if code == 415 {
                    "Unsupported Media Type"
                } else {
                    "Forbidden"
                };
                write_error(&mut stream, code, reason, msg).await;
                return;
            }
            let Ok(pair_req) = serde_json::from_slice::<PairRequest>(&req.body) else {
                write_error(&mut stream, 400, "Bad Request", "invalid pair request").await;
                return;
            };
            let now = Instant::now();
            let result = {
                let Ok(mut auth) = core.auth.lock() else {
                    write_error(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "auth unavailable",
                    )
                    .await;
                    return;
                };
                let paired = match pair_req {
                    PairRequest::Token { token } => auth.pair_with_token(&token, now),
                    PairRequest::Code { code } => auth.pair_with_code(&code, peer.ip(), now),
                };
                paired.map(|session| (session, auth.ledger.snapshot()))
            };
            match result {
                Ok((session, saves)) => {
                    let payload = SessionPayload {
                        csrf_token: session.csrf_token,
                        revocation_epoch: session.revocation_epoch,
                        capabilities: REMOTE_CAPABILITIES
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect(),
                        state: core.current_state(),
                        saves,
                    };
                    let cookie = format!(
                        "rf_remote={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
                        session.cookie_token,
                        super::remote_auth::SESSION_TTL.as_secs()
                    );
                    let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
                    write_json(&mut stream, 200, "OK", &[("Set-Cookie", cookie)], &body).await;
                }
                Err(PairError::RateLimited) => {
                    write_error(&mut stream, 429, "Too Many Requests", "too many attempts").await;
                }
                Err(PairError::Expired) => {
                    write_error(&mut stream, 401, "Unauthorized", "pairing expired").await;
                }
                Err(PairError::Invalid) => {
                    write_error(
                        &mut stream,
                        401,
                        "Unauthorized",
                        "invalid pairing credential",
                    )
                    .await;
                }
                Err(PairError::EntropyError) => {
                    write_error(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "entropy unavailable",
                    )
                    .await;
                }
            }
        }
        ("GET", "/api/remote/v1/session") => {
            let Some(cookie) = extract_cookie(&req.headers, "rf_remote") else {
                write_error(&mut stream, 401, "Unauthorized", "missing session").await;
                return;
            };
            let verified = {
                let Ok(mut auth) = core.auth.lock() else {
                    write_error(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "auth unavailable",
                    )
                    .await;
                    return;
                };
                auth.verify_session(&cookie, Instant::now())
                    .map(|(_, csrf, epoch)| (csrf, epoch, auth.ledger.snapshot()))
            };
            let Some((csrf_token, revocation_epoch, saves)) = verified else {
                write_error(&mut stream, 401, "Unauthorized", "invalid session").await;
                return;
            };
            let payload = SessionPayload {
                csrf_token,
                revocation_epoch,
                capabilities: REMOTE_CAPABILITIES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                state: core.current_state(),
                saves,
            };
            let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into());
            write_json(&mut stream, 200, "OK", &[], &body).await;
        }
        ("GET", "/api/remote/v1/events") => {
            let Some(cookie) = extract_cookie(&req.headers, "rf_remote") else {
                write_error(&mut stream, 401, "Unauthorized", "missing session").await;
                return;
            };
            let Ok(sse_permit) = core.sse_sem.clone().try_acquire_owned() else {
                write_error(&mut stream, 503, "Service Unavailable", "too many streams").await;
                return;
            };
            let acquired = {
                let Ok(mut auth) = core.auth.lock() else {
                    write_error(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "auth unavailable",
                    )
                    .await;
                    return;
                };
                auth.acquire_sse(&cookie, Instant::now())
                    .map(|(hash, id)| (hash, id, auth.ledger.snapshot()))
            };
            let Some((session_hash, stream_id, initial_saves)) = acquired else {
                drop(sse_permit);
                write_error(&mut stream, 401, "Unauthorized", "invalid session").await;
                return;
            };
            let mut rx = core.events_tx.subscribe();
            let initial_state = core.current_state();
            let sse_head = "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream; charset=utf-8\r\n\
                 Cache-Control: no-store\r\n\
                 X-Content-Type-Options: nosniff\r\n\
                 X-Frame-Options: DENY\r\n\
                 Referrer-Policy: no-referrer\r\n\
                 Connection: keep-alive\r\n\r\n";

            let write_ok = sse_write(&mut stream, sse_head.as_bytes()).await
                && sse_event(&mut stream, "state", &initial_state).await
                && sse_event(&mut stream, "saves", &initial_saves).await;

            if write_ok {
                let mut keepalive = tokio::time::interval(SSE_KEEPALIVE_INTERVAL);
                keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                keepalive.tick().await;
                loop {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = keepalive.tick() => {
                            let current = core.auth.lock().ok().and_then(|auth| {
                                auth.sse_current(&session_hash, stream_id, Instant::now())
                            });
                            match current {
                                Some(true) => {}
                                Some(false) => break,
                                None => {
                                    let _ = sse_raw_event(&mut stream, "revoked", "{}").await;
                                    break;
                                }
                            }
                            // An event and not a comment, because a page cannot see comments.
                            if !sse_event(&mut stream, "state", &core.current_state()).await {
                                break;
                            }
                        }
                        evt = rx.recv() => {
                            match evt {
                                Ok(BroadcastEvent::State(st)) => {
                                    if !sse_event(&mut stream, "state", &st).await {
                                        break;
                                    }
                                }
                                Ok(BroadcastEvent::SaveStatus(st)) => {
                                    if !sse_event(&mut stream, "save_status", &st).await {
                                        break;
                                    }
                                }
                                Ok(BroadcastEvent::Revoked { revocation_epoch }) => {
                                    let _ = sse_raw_event(
                                        &mut stream,
                                        "revoked",
                                        &serde_json::json!({ "revocation_epoch": revocation_epoch.to_string() }).to_string(),
                                    ).await;
                                    break;
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => {
                                    let latest = core.current_state();
                                    if !sse_event(&mut stream, "state", &latest).await {
                                        break;
                                    }
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }
            }

            if let Ok(mut auth) = core.auth.lock() {
                auth.release_sse(&session_hash, stream_id);
            }
            drop(sse_permit);
        }
        ("POST", "/api/remote/v1/action") => {
            if let Err((code, msg)) = check_same_origin_post(&req.headers, &host) {
                let reason = if code == 415 {
                    "Unsupported Media Type"
                } else {
                    "Forbidden"
                };
                write_error(&mut stream, code, reason, msg).await;
                return;
            }
            let Some(cookie) = extract_cookie(&req.headers, "rf_remote") else {
                write_error(&mut stream, 401, "Unauthorized", "missing session").await;
                return;
            };
            let Some(csrf) = req.headers.get("x-rf-csrf") else {
                write_error(&mut stream, 403, "Forbidden", "missing csrf").await;
                return;
            };
            let Ok(action) = serde_json::from_slice::<RemoteAction>(&req.body) else {
                write_error(&mut stream, 400, "Bad Request", "invalid action").await;
                return;
            };
            if !action.valid() {
                write_error(&mut stream, 400, "Bad Request", "invalid save intent").await;
                return;
            }

            let auth_result = {
                let Ok(mut auth) = core.auth.lock() else {
                    write_error(
                        &mut stream,
                        500,
                        "Internal Server Error",
                        "auth unavailable",
                    )
                    .await;
                    return;
                };
                let auth_res = auth.authorize_action(&cookie, csrf, &action, Instant::now());
                match auth_res {
                    Ok(epoch) => {
                        let existing_terminal = action
                            .save_operation_id()
                            .and_then(|op| auth.ledger.get(op))
                            .filter(|st| st.is_terminal())
                            .cloned();
                        Ok((epoch, existing_terminal))
                    }
                    Err(e) => Err(e),
                }
            };

            let (session_epoch, existing_terminal) = match auth_result {
                Ok(v) => v,
                Err(ActionAuthError::Unauthorized) => {
                    write_error(&mut stream, 401, "Unauthorized", "unauthorized").await;
                    return;
                }
                Err(ActionAuthError::InvalidCsrf) => {
                    write_error(&mut stream, 403, "Forbidden", "invalid csrf").await;
                    return;
                }
                Err(ActionAuthError::RateLimited) => {
                    write_error(&mut stream, 429, "Too Many Requests", "rate limited").await;
                    return;
                }
            };

            if let Some(terminal_status) = existing_terminal {
                let ack = RemoteAck {
                    command_id: 0,
                    accepted: true,
                    reason: None,
                    save_status: Some(terminal_status),
                };
                let body = serde_json::to_string(&ack).unwrap_or_else(|_| "{}".into());
                write_json(&mut stream, 200, "OK", &[], &body).await;
                return;
            }

            let sink = core.dispatcher.lock().ok().and_then(|g| g.clone());
            let Some(sink) = sink else {
                let ack = RemoteAck {
                    command_id: 0,
                    accepted: false,
                    reason: Some(RemoteAckReject::Unavailable),
                    save_status: None,
                };
                let body = serde_json::to_string(&ack).unwrap_or_else(|_| "{}".into());
                write_json(&mut stream, 200, "OK", &[], &body).await;
                return;
            };

            let command_id = core.next_cmd_id.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = oneshot::channel();
            if let Ok(mut pending) = core.pending_acks.lock() {
                pending.insert(command_id, tx);
            }
            if let Some(op_id) = action.save_operation_id() {
                let _ = core.report_save_outcome(RemoteSaveStatus::Saving {
                    operation_id: op_id.to_string(),
                });
            }
            sink(RemoteCommandEnvelope {
                command_id,
                session_epoch,
                action: action.clone(),
            });

            let ack = match tokio::time::timeout(ACTION_ACK_TIMEOUT, rx).await {
                Ok(Ok(ack)) => ack,
                _ => {
                    if let Ok(mut pending) = core.pending_acks.lock() {
                        pending.remove(&command_id);
                    }
                    let save_status = action.save_operation_id().map(|op_id| {
                        let st = RemoteSaveStatus::Unconfirmed {
                            operation_id: op_id.to_string(),
                        };
                        core.report_save_outcome(st.clone()).unwrap_or(st)
                    });
                    RemoteAck {
                        command_id,
                        accepted: false,
                        reason: Some(RemoteAckReject::Unavailable),
                        save_status,
                    }
                }
            };
            let body = serde_json::to_string(&ack).unwrap_or_else(|_| "{}".into());
            write_json(&mut stream, 200, "OK", &[], &body).await;
        }
        (
            _,
            "/"
            | "/api/remote/v1/pair"
            | "/api/remote/v1/session"
            | "/api/remote/v1/events"
            | "/api/remote/v1/action",
        ) => {
            write_error(&mut stream, 405, "Method Not Allowed", "method not allowed").await;
        }
        _ => {
            write_error(&mut stream, 404, "Not Found", "not found").await;
        }
    }
}

async fn sse_write(stream: &mut TcpStream, bytes: &[u8]) -> bool {
    tokio::time::timeout(SSE_WRITE_TIMEOUT, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    .is_ok_and(|res| res.is_ok())
}

async fn sse_event<T: serde::Serialize>(stream: &mut TcpStream, event: &str, payload: &T) -> bool {
    let Ok(json) = serde_json::to_string(payload) else {
        return false;
    };
    sse_raw_event(stream, event, &json).await
}

async fn sse_raw_event(stream: &mut TcpStream, event: &str, data: &str) -> bool {
    let frame = format!("event: {event}\ndata: {data}\n\n");
    sse_write(stream, frame.as_bytes()).await
}
