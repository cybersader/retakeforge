use super::remote::Service;
use super::remote_auth::{
    PairError, RemoteAuthState, RemoteSaveLedger, CODE_GLOBAL_ROTATE_FAILURES,
    CODE_MAX_FAILURES_PER_IP, SAVE_LEDGER_CAPACITY, SESSION_TTL,
};
use super::remote_http::{
    is_allowed_peer_ip, validate_host_header, BroadcastEvent, EMBEDDED_UI_HTML,
    EMBEDDED_UI_MAX_BYTES, MAX_SSE_STREAMS,
};
use super::remote_wire::{
    canonical_save_operation_id, PublicRemoteState, RemoteAck, RemoteAction, RemotePlaybackMode,
    RemoteSaveRejectReason, RemoteSaveStatus, RemoteSpeed, SaveWindow,
};
use super::save_wire::{Intent, SourceMode};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

/// SHA-256 of the version 2 recipe with nonce ab.., session 22.., source 33.., run 2:5:1, 16000 to 22000.
const V2_ID: &str = "e9c807263de38918d624e7bb468f2473179590b588f03da29221b6883a23ed11";

async fn raw_http(addr: SocketAddr, req: &str) -> (u16, Vec<(String, String)>, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut buf)).await;
    parse_raw_response(&buf)
}

fn parse_raw_response(raw: &[u8]) -> (u16, Vec<(String, String)>, String) {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    (status, headers, body.to_string())
}

fn header_val<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

async fn pair_client(addr: SocketAddr, token: &str) -> (String, String) {
    let body = serde_json::json!({ "method": "token", "token": token }).to_string();
    let host = format!("127.0.0.1:{}", addr.port());
    let req = format!(
        "POST /api/remote/v1/pair HTTP/1.1\r\n\
         Host: {host}\r\n\
         Origin: http://{host}\r\n\
         Sec-Fetch-Site: same-origin\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, headers, resp_body) = raw_http(addr, &req).await;
    assert_eq!(status, 200, "pair failed: {resp_body}");
    let set_cookie = header_val(&headers, "set-cookie").expect("missing Set-Cookie");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();
    let parsed: serde_json::Value = serde_json::from_str(&resp_body).unwrap();
    let csrf = parsed["csrf_token"].as_str().unwrap().to_string();
    (cookie_pair, csrf)
}

#[test]
fn embedded_ui_under_18kib_and_zero_external_urls() {
    assert!(
        EMBEDDED_UI_HTML.len() < EMBEDDED_UI_MAX_BYTES,
        "remote_ui.html is {} bytes, exceeds {} limit",
        EMBEDDED_UI_HTML.len(),
        EMBEDDED_UI_MAX_BYTES
    );
    assert!(!EMBEDDED_UI_HTML.contains("http://"));
    assert!(!EMBEDDED_UI_HTML.contains("https://"));
    assert!(!EMBEDDED_UI_HTML.contains('\u{00b7}'));
    assert!(!EMBEDDED_UI_HTML.contains('\u{2022}'));
    assert!(!EMBEDDED_UI_HTML.contains('\u{2219}'));
    assert!(!EMBEDDED_UI_HTML.contains('\u{2014}'));
    assert!(EMBEDDED_UI_HTML.contains("__RF_CSP_NONCE__"));
    assert!(EMBEDDED_UI_HTML.contains("history.replaceState"));
    assert!(EMBEDDED_UI_HTML.contains("sessionStorage"));
}

#[test]
fn remote_service_defaults_off_until_started() {
    let svc = Service::new();
    assert!(!svc.is_running());
    let status = svc.status_reply(true);
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["kind"], "status");
    assert_eq!(json["enabled"], false);
    assert!(json["pairing"].is_null());
}

#[test]
fn public_state_never_serializes_private_or_undelayed_fields() {
    let state = PublicRemoteState {
        station_label: "Display 1".into(),
        mode: RemotePlaybackMode::LiveDelay,
        configured_delay_ms: 12_000,
        lookback_offset_ms: None,
        paused: false,
        speed: RemoteSpeed::One,
        can_control: true,
        can_save: true,
        save_window: Some(SaveWindow {
            station_id: "local-program".into(),
            session_id: "22".repeat(16),
            source_id: "33".repeat(16),
            run: "2:5:1".into(),
            source_mode: SourceMode::LiveDelay,
            start_ms: 16_000,
            end_ms: 22_000,
            available_ms: 6_000,
            revision: 7,
        }),
        active_save_op: None,
        signal_lost: false,
        revocation_epoch: 1,
        state_seq: 4,
    };
    let serialized = serde_json::to_string(&state).unwrap();
    for forbidden in ["saved_count", "take_id", "object_sha256", "edge_pts_ms"] {
        assert!(!serialized.contains(forbidden), "leaked {forbidden}");
    }
    let save_status = RemoteSaveStatus::Saved {
        operation_id: "a".repeat(64),
        duration_ms: 6_000,
        reused: false,
    };
    let save_json = serde_json::to_string(&save_status).unwrap();
    for forbidden in ["saved_count", "take_id", "object_sha256"] {
        assert!(
            !save_json.contains(forbidden),
            "save status leaked {forbidden}"
        );
    }
}

#[test]
fn a_final_refusal_stays_final_and_busy_can_still_end_as_saved() {
    use RemoteSaveRejectReason::*;
    let operation_id = "a".repeat(64);
    let saving = RemoteSaveStatus::Saving {
        operation_id: operation_id.clone(),
    };
    let saved = RemoteSaveStatus::Saved {
        operation_id: operation_id.clone(),
        duration_ms: 6_000,
        reused: false,
    };
    for (reason, terminal) in [
        (StaleSession, true),
        (InvalidRange, true),
        (Unsupported, true),
        (Failed, true),
        (Busy, false),
        (NotReady, false),
    ] {
        let refused = RemoteSaveStatus::Rejected {
            operation_id: operation_id.clone(),
            reason,
        };
        assert_eq!(refused.is_terminal(), terminal);
        let mut ledger = RemoteSaveLedger::new();
        ledger.upsert(refused.clone());
        ledger.upsert(saving.clone());
        let kept = if terminal { &refused } else { &saving };
        assert_eq!(ledger.get(&operation_id), Some(kept));
        // A late refusal never hides a clip that is on the disk.
        ledger.upsert(saved.clone());
        ledger.upsert(refused);
        assert_eq!(ledger.get(&operation_id), Some(&saved));
    }
}

#[test]
fn a_late_unconfirmed_answer_repeats_the_final_one() {
    let core = Service::new().core();
    let mut events = core.events_tx.subscribe();
    let operation_id = "a".repeat(64);
    let saved = RemoteSaveStatus::Saved {
        operation_id: operation_id.clone(),
        duration_ms: 6_000,
        reused: false,
    };
    for status in [
        saved.clone(),
        RemoteSaveStatus::Unconfirmed { operation_id },
    ] {
        assert_eq!(core.report_save_outcome(status), Ok(saved.clone()));
        assert!(matches!(
            events.try_recv(),
            Ok(BroadcastEvent::SaveStatus(st)) if st == saved
        ));
    }
}

#[test]
fn canonical_save_id_matches_save_wire_intent() {
    let nonce = "ab".repeat(16);
    let session_id = "22".repeat(16);
    let source_id = "33".repeat(16);
    let op_id = canonical_save_operation_id(
        &nonce,
        "local-program",
        &session_id,
        &source_id,
        16_000,
        22_000,
    );
    let save_intent = Intent {
        operation_id: op_id.clone(),
        nonce: nonce.clone(),
        station_id: "local-program".into(),
        session_id: session_id.clone(),
        source_id: source_id.clone(),
        run: None,
        start_ms: 16_000,
        end_ms: 22_000,
        source_mode: SourceMode::LiveDelay,
        revision: 1,
        plan_id: "0".repeat(31) + "1",
    };
    assert_eq!(save_intent.canonical_id(), op_id);
    assert!(save_intent.valid());

    let remote_action = RemoteAction::Save6s {
        operation_id: op_id,
        nonce,
        station_id: "local-program".into(),
        session_id,
        source_id,
        run: None,
        start_ms: 16_000,
        end_ms: 22_000,
        source_mode: SourceMode::LiveDelay,
        revision: None,
    };
    // A page that was open during an update still gets an answer.
    assert!(remote_action.valid());
    let mut wire = serde_json::to_value(&remote_action).unwrap();
    assert!(wire.get("run").is_none());
    wire["run"] = "2:5:1".into();
    assert!(!serde_json::from_value::<RemoteAction>(wire.clone())
        .unwrap()
        .valid());
    // The same digest is checked in scripts/remote-protocol.test.ts and for the page itself.
    wire["operation_id"] = V2_ID.into();
    let mut wire_v2 = wire.clone();
    assert!(serde_json::from_value::<RemoteAction>(wire)
        .unwrap()
        .valid());
    // Sent only when the phone could not ask what the TV shows.
    wire_v2["revision"] = "7".into();
    let assumed = serde_json::from_value::<RemoteAction>(wire_v2.clone()).unwrap();
    assert!(assumed.valid());
    assert_eq!(serde_json::to_value(&assumed).unwrap(), wire_v2);
    wire_v2["revision"] = 7.into();
    assert!(serde_json::from_value::<RemoteAction>(wire_v2).is_err());
    let hold = r#"{"op":"set_paused","paused":true}"#;
    assert_eq!(
        serde_json::from_str::<RemoteAction>(hold).unwrap(),
        RemoteAction::SetPaused { paused: true }
    );
    let rewind_json = serde_json::to_string(&RemoteAction::Rewind10s {}).unwrap();
    assert_eq!(rewind_json, r#"{"op":"rewind_10s"}"#);
    assert_eq!(
        serde_json::from_str::<RemoteAction>(&rewind_json).unwrap(),
        RemoteAction::Rewind10s {}
    );
}

#[test]
fn peer_ip_and_host_allowlists_block_public_and_dns_rebinding() {
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        false
    ));
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 44)),
        false
    ));
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)),
        false
    ));
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(172, 20, 1, 2)),
        false
    ));
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(169, 254, 12, 3)),
        false
    ));
    assert!(is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(100, 100, 1, 2)),
        false
    ));

    assert!(!is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        false
    ));
    assert!(!is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(172, 32, 0, 1)),
        false
    ));
    assert!(!is_allowed_peer_ip(
        IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1)),
        false
    ));

    assert!(validate_host_header(
        "192.168.1.44:38471",
        38471,
        false,
        None
    ));
    assert!(validate_host_header("127.0.0.1:38471", 38471, false, None));
    assert!(validate_host_header("localhost:38471", 38471, false, None));
    assert!(!validate_host_header(
        "evil.example:38471",
        38471,
        false,
        None
    ));
    assert!(!validate_host_header(
        "192.168.1.44:9999",
        38471,
        false,
        None
    ));
    assert!(!validate_host_header("8.8.8.8:38471", 38471, false, None));
}

#[test]
fn manual_code_brute_force_locks_ip_and_rotates_globally() {
    let mut auth = RemoteAuthState::new();
    let t0 = Instant::now();
    let initial = auth.rotate_pairing(t0).unwrap();
    let ip1 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));

    for _ in 0..CODE_MAX_FAILURES_PER_IP {
        assert_eq!(
            auth.pair_with_code("ZZZZZZ", ip1, t0).unwrap_err(),
            PairError::Invalid
        );
    }
    assert_eq!(
        auth.pair_with_code(&initial.manual_code, ip1, t0)
            .unwrap_err(),
        PairError::RateLimited
    );

    // 10 more failures from distinct IPs reach 15 global failures -> auto-rotate manual code.
    for i in 0..(CODE_GLOBAL_ROTATE_FAILURES as usize - CODE_MAX_FAILURES_PER_IP) {
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, (20 + i) as u8));
        assert_eq!(
            auth.pair_with_code("ZZZZZZ", ip, t0).unwrap_err(),
            PairError::Invalid
        );
    }
    assert_eq!(auth.code_auto_rotations(), 1);
    let after = auth.pairing_snapshot(t0).unwrap();
    assert_ne!(after.manual_code, initial.manual_code);
    assert_eq!(after.qr_token, initial.qr_token);

    // Ledger remains bounded at 64 entries.
    for i in 0..(SAVE_LEDGER_CAPACITY + 12) {
        auth.ledger.upsert(RemoteSaveStatus::Saved {
            operation_id: format!("{i:064x}"),
            duration_ms: 6_000,
            reused: false,
        });
    }
    assert_eq!(auth.ledger.len(), SAVE_LEDGER_CAPACITY);
}

#[tokio::test]
async fn a_phone_that_comes_back_is_not_locked_out_by_its_old_connections() {
    let mut auth = RemoteAuthState::new();
    let t0 = Instant::now();
    let code = auth.rotate_pairing(t0).unwrap().manual_code;
    let phone = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
    let cookie = auth.pair_with_code(&code, phone, t0).unwrap().cookie_token;
    let other = auth.pair_with_code(&code, phone, t0).unwrap().cookie_token;
    let mut open = vec![auth.acquire_sse(&other, t0).unwrap()];
    for _ in 0..5 {
        open.push(auth.acquire_sse(&cookie, t0).unwrap());
    }
    let ended = |stream: Arc<tokio::sync::Notify>| async move {
        tokio::time::timeout(Duration::from_millis(20), stream.notified())
            .await
            .is_ok()
    };
    let mut all = Vec::new();
    for (_, stream) in &open {
        all.push(ended(Arc::clone(stream)).await);
    }
    assert_eq!(all, [false, true, true, true, false, false]);
    // A late end of an old connection does not make room twice.
    auth.release_sse(&open[1].0, &open[1].1);
    auth.release_sse(&open[4].0, &open[4].1);
    auth.acquire_sse(&cookie, t0).unwrap();
    assert!(!ended(Arc::clone(&open[5].1)).await);
    assert!(auth.is_paired(&open[5].0, t0));
    assert!(!auth.is_paired(&open[5].0, t0 + SESSION_TTL));
    auth.revoke_all(t0, true).unwrap();
    assert!(!auth.is_paired(&open[5].0, t0));
}

#[tokio::test]
async fn http_security_csrf_origin_host_smuggling_and_scope_isolation() {
    let svc = Arc::new(Service::new());
    let core = svc.core();
    let core_for_sink = Arc::clone(&core);
    let addr = svc
        .start_with_sink(
            Some("127.0.0.1:0"),
            Arc::new(move |env| {
                let _ = core_for_sink.ack_command(RemoteAck {
                    command_id: env.command_id,
                    accepted: true,
                    reason: None,
                    save_status: None,
                });
            }),
        )
        .await
        .unwrap();
    let host = format!("127.0.0.1:{}", addr.port());

    // GET / returns CSP nonce + no-store + zero ACAO
    let (st1, h1, b1) = raw_http(addr, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert_eq!(st1, 200);
    assert_eq!(header_val(&h1, "cache-control"), Some("no-store"));
    assert!(header_val(&h1, "access-control-allow-origin").is_none());
    let csp1 = header_val(&h1, "content-security-policy")
        .unwrap()
        .to_string();
    assert!(csp1.contains("default-src 'none'"));
    assert!(!b1.contains("__RF_CSP_NONCE__"));

    let (st2, h2, _) = raw_http(addr, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
    assert_eq!(st2, 200);
    assert_ne!(csp1, header_val(&h2, "content-security-policy").unwrap());

    // OPTIONS returns 405 and no CORS headers
    let (st_opt, h_opt, _) = raw_http(
        addr,
        &format!("OPTIONS /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    )
    .await;
    assert_eq!(st_opt, 405);
    assert!(header_val(&h_opt, "access-control-allow-origin").is_none());

    // Scope isolation: private, media, and diagnostic routes strictly return 404.
    for forbidden_path in [
        "/review/v1/abc/def",
        "/delay/v1/a/1/1/init/v",
        "/live/v1/still",
        "/diag/bundle",
        "/api/remote/v1/unknown",
    ] {
        let (st, _, _) = raw_http(
            addr,
            &format!("GET {forbidden_path} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        )
        .await;
        assert_eq!(st, 404, "expected 404 for {forbidden_path}");
    }

    // Host DNS rebinding rejected
    let (st_host, _, _) = raw_http(
        addr,
        &format!(
            "GET / HTTP/1.1\r\nHost: attacker.local:{}\r\n\r\n",
            addr.port()
        ),
    )
    .await;
    assert_eq!(st_host, 403);

    // Smuggling: Transfer-Encoding rejected, duplicate Content-Length / Host rejected
    let (st_te, _, _) = raw_http(
        addr,
        &format!("POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"),
    )
    .await;
    assert_eq!(st_te, 400);

    let (st_dup, _, _) = raw_http(
        addr,
        &format!("GET / HTTP/1.1\r\nHost: {host}\r\nHost: {host}\r\n\r\n"),
    )
    .await;
    assert_eq!(st_dup, 400);

    // Pair and test CSRF / Origin / Sec-Fetch-Site checks
    let snap = core
        .auth
        .lock()
        .unwrap()
        .pairing_snapshot(Instant::now())
        .unwrap();
    let (cookie, csrf) = pair_client(addr, &snap.qr_token).await;
    let body = r#"{"op":"toggle_pause"}"#;

    // Wrong Origin -> 403
    let (st_orig, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {csrf}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(st_orig, 403);

    // Cross-site Sec-Fetch-Site -> 403
    let (st_sfs, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: cross-site\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {csrf}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(st_sfs, 403);

    // Bad CSRF -> 403
    let (st_csrf, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {}\r\nContent-Length: {}\r\n\r\n{body}",
            "0".repeat(32),
            body.len()
        ),
    )
    .await;
    assert_eq!(st_csrf, 403);

    // Unknown field rejected -> 400
    let bad_body = r#"{"op":"toggle_pause","extra":true}"#;
    let (st_unk, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {csrf}\r\nContent-Length: {}\r\n\r\n{bad_body}",
            bad_body.len()
        ),
    )
    .await;
    assert_eq!(st_unk, 400);

    // Valid request -> 200 accepted
    let (st_ok, _, resp_ok) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {csrf}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(st_ok, 200);
    let ack: RemoteAck = serde_json::from_str(&resp_ok).unwrap();
    assert!(ack.accepted);

    svc.shutdown();
}

#[tokio::test]
async fn p06_save_idempotency_and_instant_sse_revocation() {
    let svc = Arc::new(Service::new());
    let core = svc.core();
    let save_dispatches = Arc::new(AtomicUsize::new(0));
    let dispatches_clone = Arc::clone(&save_dispatches);
    let core_for_sink = Arc::clone(&core);

    let addr = svc
        .start_with_sink(
            Some("127.0.0.1:0"),
            Arc::new(move |env| {
                if let RemoteAction::Save6s { operation_id, .. } = env.action {
                    dispatches_clone.fetch_add(1, Ordering::SeqCst);
                    let _ = core_for_sink.ack_command(RemoteAck {
                        command_id: env.command_id,
                        accepted: true,
                        reason: None,
                        save_status: Some(RemoteSaveStatus::Saved {
                            operation_id,
                            duration_ms: 6_000,
                            reused: false,
                        }),
                    });
                }
            }),
        )
        .await
        .unwrap();
    let host = format!("127.0.0.1:{}", addr.port());
    let snap = core
        .auth
        .lock()
        .unwrap()
        .pairing_snapshot(Instant::now())
        .unwrap();
    let (cookie, csrf) = pair_client(addr, &snap.qr_token).await;

    // Open SSE stream
    let mut sse = TcpStream::connect(addr).await.unwrap();
    sse.write_all(
        format!("GET /api/remote/v1/events HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    // The HTTP headers and the first event can arrive in separate TCP reads.
    let mut sse = BufReader::new(sse);
    let mut init_text = String::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        // HTTP headers end in CRLF CRLF. The server ends each SSE event with LF LF.
        while !init_text.ends_with("\n\n") {
            let n = sse.read_line(&mut init_text).await.unwrap();
            assert_ne!(n, 0, "stream closed before the first event: {init_text}");
        }
    })
    .await
    .expect("timed out waiting for the first event");
    let (headers, first_event) = init_text.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("text/event-stream"));
    assert!(first_event.starts_with("event: state\n"));

    // Send Save6s twice with identical operation_id -> dispatched once, second returns cached Saved
    let nonce = "cd".repeat(16);
    let session_id = "22".repeat(16);
    let source_id = "33".repeat(16);
    let op_id = canonical_save_operation_id(
        &nonce,
        "local-program",
        &session_id,
        &source_id,
        10_000,
        16_000,
    );
    let save_body = serde_json::json!({
        "op": "save_6s",
        "operation_id": op_id,
        "nonce": nonce,
        "station_id": "local-program",
        "session_id": session_id,
        "source_id": source_id,
        "start_ms": 10_000,
        "end_ms": 16_000,
        "source_mode": "live_delay"
    })
    .to_string();

    for _ in 0..2 {
        let (st, _, resp) = raw_http(
            addr,
            &format!(
                "POST /api/remote/v1/action HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Type: application/json\r\nCookie: {cookie}\r\nX-RF-CSRF: {csrf}\r\nContent-Length: {}\r\n\r\n{save_body}",
                save_body.len()
            ),
        )
        .await;
        assert_eq!(st, 200);
        let ack: RemoteAck = serde_json::from_str(&resp).unwrap();
        assert!(ack.accepted);
        assert!(matches!(
            ack.save_status,
            Some(RemoteSaveStatus::Saved { .. })
        ));
    }
    assert_eq!(save_dispatches.load(Ordering::SeqCst), 1);

    // RevokeAll immediately delivers `event: revoked` and closes the SSE connection.
    svc.revoke_all().unwrap();
    let mut rev_text = String::new();
    tokio::time::timeout(Duration::from_secs(2), sse.read_to_string(&mut rev_text))
        .await
        .expect("stream stayed open after revocation")
        .expect("failed to read through EOF");
    assert!(
        rev_text.lines().any(|line| line == "event: revoked"),
        "got: {rev_text}"
    );

    // Old session cookie is now 401
    let (st_old, _, _) = raw_http(
        addr,
        &format!("GET /api/remote/v1/session HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\r\n"),
    )
    .await;
    assert_eq!(st_old, 401);

    svc.shutdown();
}

async fn expect_stream_ok(s: &mut TcpStream) {
    let mut head = [0u8; 15];
    let read = tokio::time::timeout(Duration::from_secs(2), s.read_exact(&mut head)).await;
    assert!(matches!(read, Ok(Ok(_))), "no answer to a new stream");
    assert_eq!(&head, b"HTTP/1.1 200 OK");
}

#[tokio::test]
async fn sse_40_stream_cap_and_slow_reader_does_not_block_publishers() {
    let svc = Arc::new(Service::new());
    let core = svc.core();
    let addr = svc
        .start_with_sink(Some("127.0.0.1:0"), Arc::new(|_| {}))
        .await
        .unwrap();
    let host = format!("127.0.0.1:{}", addr.port());
    let snap = core
        .auth
        .lock()
        .unwrap()
        .pairing_snapshot(Instant::now())
        .unwrap();

    // Open MAX_SSE_STREAMS (40) across 20 sessions (2 SSE streams per session).
    let mut streams = Vec::with_capacity(MAX_SSE_STREAMS);
    let mut cookies = Vec::new();
    for _ in 0..(MAX_SSE_STREAMS / 2) {
        let (cookie, _) = pair_client(addr, &snap.qr_token).await;
        cookies.push(cookie);
    }

    for cookie in &cookies {
        for _ in 0..2 {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(
                format!("GET /api/remote/v1/events HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
            expect_stream_ok(&mut s).await;
            streams.push(s);
        }
    }
    assert_eq!(streams.len(), MAX_SSE_STREAMS);

    // 41st SSE stream from a fresh session is rejected with 503.
    let (extra_cookie, _) = pair_client(addr, &snap.qr_token).await;
    let (st_cap, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/remote/v1/events HTTP/1.1\r\nHost: {host}\r\nCookie: {extra_cookie}\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(st_cap, 503);

    // Publishing state under 40 unread (slow) SSE clients returns immediately without blocking.
    let pub_start = Instant::now();
    for seq in 1..=20u64 {
        let mut st = PublicRemoteState::initial(1);
        st.state_seq = seq;
        st.mode = RemotePlaybackMode::LiveDelay;
        st.can_control = true;
        svc.publish_state(st).unwrap();
    }
    assert!(
        pub_start.elapsed() < Duration::from_millis(500),
        "publish_state blocked under slow SSE clients: {:?}",
        pub_start.elapsed()
    );

    drop(streams);
    svc.shutdown();
}

/// One phone that opens streams without end and reads none of them.
#[tokio::test]
async fn one_phone_never_holds_more_than_its_two_streams() {
    let svc = Arc::new(Service::new());
    let core = svc.core();
    let addr = svc
        .start_with_sink(Some("127.0.0.1:0"), Arc::new(|_| {}))
        .await
        .unwrap();
    let paired = core.auth.lock().unwrap().pairing_snapshot(Instant::now());
    let token = paired.unwrap().qr_token;
    let (cookie, _) = pair_client(addr, &token).await;
    let open = |cookie: String| async move {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(4096).unwrap();
        let mut s = socket.connect(addr).await.unwrap();
        s.write_all(
            format!("GET /api/remote/v1/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: {cookie}\r\n\r\n", addr.port())
                .as_bytes(),
        )
        .await
        .unwrap();
        expect_stream_ok(&mut s).await;
        s
    };
    let settles_at = |wanted: usize, within: Duration| {
        let core = Arc::clone(&core);
        async move {
            let until = Instant::now() + within;
            while core.open_streams() != wanted {
                let now = core.open_streams();
                assert!(Instant::now() < until, "{now} streams, not {wanted}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
    };
    let flood = |events: u64| {
        let svc = Arc::clone(&svc);
        async move {
            for seq in 0..events {
                let mut state = PublicRemoteState::initial(1);
                state.state_seq = seq;
                svc.publish_state(state).unwrap();
                if seq % 50 == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        }
    };

    // Far more than all the streams there are.
    let mut kept = Vec::new();
    for _ in 0..(MAX_SSE_STREAMS + 10) {
        kept.push(open(cookie.clone()).await);
    }
    settles_at(2, Duration::from_secs(1)).await;
    let (other, _) = pair_client(addr, &token).await;
    kept.push(open(other).await);
    settles_at(3, Duration::from_secs(1)).await;

    drop(kept);

    // How much does it take until the writes hang? Then their time limit of two seconds ends the streams.
    let unread = [open(cookie.clone()).await, open(cookie.clone()).await];
    let mut events = 4_000;
    loop {
        flood(events).await;
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        if core.open_streams() == 0 {
            break;
        }
        events *= 2;
        assert!(events < 100_000, "the writes never hang");
    }
    drop(unread);
    // The last flood came on top of the earlier ones, so twice as much is always enough.
    let unread = [open(cookie.clone()).await, open(cookie.clone()).await];
    flood(events * 2).await;
    assert_eq!(core.open_streams(), 2);
    let newer = [open(cookie.clone()).await, open(cookie.clone()).await];
    settles_at(2, Duration::from_millis(500)).await;
    drop((unread, newer));
    svc.shutdown();
}
