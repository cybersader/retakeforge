use super::{mirror, save_tests, Rig};
use crate::delay::{
    playhead::VerifiedBinding,
    remote_wire::{canonical_save_operation_id, RemoteAck},
    save_wire::Request as SaveRequest,
    tv_satellite::{
        TvDeskError, TvHttpHandler, TvLeaseResponse, TvPairResponse, TvPlanDto, TvSaveReceipt,
        TvSaveRejectCode, TV_NOMINAL_HEADROOM_MS,
    },
    wire::{Anchor, Mode, Reply, Request},
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn raw_http_bytes(addr: SocketAddr, req: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut buf)).await;
    let sep = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(buf.len());
    let head = String::from_utf8_lossy(&buf[..sep]);
    let body = if sep + 4 <= buf.len() {
        buf[sep + 4..].to_vec()
    } else {
        Vec::new()
    };
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap_or("")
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
    (status, headers, body)
}

async fn raw_http(addr: SocketAddr, req: &str) -> (u16, Vec<(String, String)>, String) {
    let (st, h, b) = raw_http_bytes(addr, req).await;
    (st, h, String::from_utf8_lossy(&b).to_string())
}

fn header_val<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

async fn start_combined_server(r: &Rig) -> (SocketAddr, Arc<TvHttpHandler>) {
    let handler = r.pilot.tv_satellite.make_handler(r.pilot.tv_core_context());
    let remote_core = r.pilot.remote.core();
    remote_core.attach_tv_satellite(Some(Arc::clone(&handler)));
    let sink_core = Arc::clone(&remote_core);
    let addr = r
        .pilot
        .remote
        .start_with_sink(
            Some("127.0.0.1:0"),
            Arc::new(move |env| {
                let _ = sink_core.ack_command(RemoteAck {
                    command_id: env.command_id,
                    accepted: true,
                    reason: None,
                    save_status: None,
                });
            }),
        )
        .await
        .unwrap();
    (addr, handler)
}

async fn pair_tv_device(
    r: &Rig,
    addr: SocketAddr,
    label: &str,
    allow_save: bool,
) -> TvPairResponse {
    let desk = VerifiedBinding::desk_private();
    let snap = r
        .pilot
        .tv_satellite
        .start_pairing(&desk, allow_save)
        .unwrap();
    let host = format!("127.0.0.1:{}", addr.port());
    let body = json!({
        "credential": { "method": "token", "token": snap.qr_token },
        "device_label": label,
        "pinned_cert_fingerprint": snap.tls_cert_fingerprint,
        "tls_verified": true,
        "request_save": allow_save
    })
    .to_string();
    let req = format!(
        "POST /api/tv/v1/pair HTTP/1.1\r\n\
         Host: {host}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (st, headers, resp) = raw_http(addr, &req).await;
    assert_eq!(st, 200, "pair tv failed: {resp}");
    let cookie = header_val(&headers, "set-cookie").expect("missing tv Set-Cookie");
    assert!(cookie.starts_with("rf_tv_sat="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Secure"));
    serde_json::from_str(&resp).unwrap()
}

#[test]
fn desk_only_pairing_gate_blocks_mirrored_room_tv() {
    let r = Rig::new();
    let desk = VerifiedBinding::desk_private();
    let mirrored = VerifiedBinding::stage();
    let denied = VerifiedBinding::denied();

    assert_eq!(
        r.pilot
            .tv_satellite
            .start_pairing(&denied, true)
            .unwrap_err(),
        TvDeskError::Denied
    );
    assert_eq!(
        r.pilot
            .tv_satellite
            .start_pairing(&mirrored, true)
            .unwrap_err(),
        TvDeskError::MirroredDisplay
    );

    let snap = r.pilot.tv_satellite.start_pairing(&desk, true).unwrap();
    assert_eq!(snap.tls_cert_fingerprint.len(), 64);
    assert_eq!(snap.manual_code.len(), 6);

    // Switching to a mirrored display invalidates the pending invitation immediately.
    assert_eq!(
        r.pilot.tv_satellite.status_for_desk(&mirrored).unwrap_err(),
        TvDeskError::MirroredDisplay
    );
    let status = r.pilot.tv_satellite.status_for_desk(&desk).unwrap();
    assert!(status.pairing.is_none());
}

#[tokio::test]
async fn tls_pin_fail_closed_and_cross_credential_isolation() {
    let tmp = TempDir::new().unwrap();
    let r = save_tests::rig(tmp.path());
    let (_src, _t, _p) = r.program(20);
    let (addr, _handler) = start_combined_server(&r).await;
    let host = format!("127.0.0.1:{}", addr.port());

    let desk = VerifiedBinding::desk_private();
    let snap = r.pilot.tv_satellite.start_pairing(&desk, true).unwrap();

    // Plaintext fallback (tls_verified = false) fails closed 403.
    let no_tls_body = json!({
        "credential": { "method": "token", "token": snap.qr_token },
        "device_label": "Pool TV",
        "pinned_cert_fingerprint": snap.tls_cert_fingerprint,
        "tls_verified": false,
        "request_save": true
    })
    .to_string();
    let (st_no_tls, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/pair HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{no_tls_body}",
            no_tls_body.len()
        ),
    )
    .await;
    assert_eq!(st_no_tls, 403);

    // Wrong TLS cert fingerprint fails closed 403 (no silent TOFU).
    let wrong_fp_body = json!({
        "credential": { "method": "token", "token": snap.qr_token },
        "device_label": "Pool TV",
        "pinned_cert_fingerprint": "f".repeat(64),
        "tls_verified": true,
        "request_save": true
    })
    .to_string();
    let (st_fp, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/pair HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{wrong_fp_body}",
            wrong_fp_body.len()
        ),
    )
    .await;
    assert_eq!(st_fp, 403);

    // Valid TLS pin pairs once and consumes both QR and manual code atomically.
    let valid_body = json!({
        "credential": { "method": "token", "token": snap.qr_token },
        "device_label": "Pool TV",
        "pinned_cert_fingerprint": snap.tls_cert_fingerprint,
        "tls_verified": true,
        "request_save": true
    })
    .to_string();
    let (st_ok, _, resp_ok) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/pair HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{valid_body}",
            valid_body.len()
        ),
    )
    .await;
    assert_eq!(st_ok, 200);
    let tv: TvPairResponse = serde_json::from_str(&resp_ok).unwrap();

    // Replay of manual code from same consumed invitation is rejected 401.
    let replay_code = json!({
        "credential": { "method": "code", "code": snap.manual_code },
        "device_label": "Rogue TV",
        "pinned_cert_fingerprint": snap.tls_cert_fingerprint,
        "tls_verified": true,
        "request_save": false
    })
    .to_string();
    let (st_replay, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/pair HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{replay_code}",
            replay_code.len()
        ),
    )
    .await;
    assert_eq!(st_replay, 401);

    // Pair a phone remote client on /api/remote/v1/pair.
    let phone_snap = r
        .pilot
        .remote
        .core()
        .auth
        .lock()
        .unwrap()
        .pairing_snapshot(Instant::now())
        .unwrap();
    let phone_pair_body = json!({ "method": "token", "token": phone_snap.qr_token }).to_string();
    let (st_phone, phone_headers, _) = raw_http(
        addr,
        &format!(
            "POST /api/remote/v1/pair HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{phone_pair_body}",
            phone_pair_body.len()
        ),
    )
    .await;
    assert_eq!(st_phone, 200);
    let phone_cookie_pair = header_val(&phone_headers, "set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let phone_token = phone_cookie_pair.strip_prefix("rf_remote=").unwrap();

    // Phone rf_remote cookie is rejected 401 on /api/tv/v1/plan (and even if stuffed into Bearer/rf_tv_sat).
    for auth_hdr in [
        format!("Cookie: {phone_cookie_pair}"),
        format!("Authorization: Bearer {phone_token}"),
        format!("Cookie: rf_tv_sat={phone_token}"),
    ] {
        let (st, _, _) = raw_http(
            addr,
            &format!("GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\n{auth_hdr}\r\n\r\n"),
        )
        .await;
        assert_eq!(
            st, 401,
            "phone credential must fail on tv route: {auth_hdr}"
        );
    }

    // TV token is rejected 401 on /api/remote/v1/session (as rf_remote, rf_tv_sat, or Bearer).
    for auth_hdr in [
        format!("Cookie: rf_remote={}", tv.access_token),
        format!("Cookie: rf_tv_sat={}", tv.access_token),
        format!("Authorization: Bearer {}", tv.access_token),
    ] {
        let (st, _, _) = raw_http(
            addr,
            &format!("GET /api/remote/v1/session HTTP/1.1\r\nHost: {host}\r\n{auth_hdr}\r\n\r\n"),
        )
        .await;
        assert_eq!(
            st, 401,
            "tv credential must fail on phone route: {auth_hdr}"
        );
    }

    // Path traversal & non-allowlisted admin/library routes fail closed.
    for (path, expected) in [
        ("/api/tv/v1/plan/1/frag/v/..%2f0", 400),
        ("/api/tv/v1/../remote/v1/session", 400),
        ("/api/tv/v1/library", 404),
        ("/api/tv/v1/admin", 404),
    ] {
        let (st, _, _) = raw_http(
            addr,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
                tv.access_token
            ),
        )
        .await;
        assert_eq!(st, expected, "unexpected status for {path}");
    }

    r.pilot.remote.shutdown();
}

#[tokio::test]
async fn delayed_plan_and_fragments_never_leak_prefetch_preroll_or_pre_anchor() {
    let tmp = TempDir::new().unwrap();
    let r = save_tests::rig(tmp.path());
    // 25 one-second GOPs => edge at 25_000ms, wired delay = 12_000ms => wall = 13_000ms.
    let (_src, _t, hdmi_plan) = r.program(25);
    let (addr, _handler) = start_combined_server(&r).await;
    let host = format!("127.0.0.1:{}", addr.port());
    let tv = pair_tv_device(&r, addr, "Board TV", true).await;

    let (st_plan, h_plan, body_plan) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv.access_token
        ),
    )
    .await;
    assert_eq!(st_plan, 200, "plan failed: {body_plan}");
    assert_eq!(header_val(&h_plan, "cache-control"), Some("no-store"));

    // Verify all 64-bit IDs are serialized as decimal strings in raw JSON.
    let raw_json: Value = serde_json::from_str(&body_plan).unwrap();
    assert!(raw_json["plan_id"].is_string());
    assert!(raw_json["reader_revision"].is_string());
    assert!(raw_json["first_seq"].is_string());
    assert!(raw_json["target_seq"].is_string());
    assert!(raw_json["last_seq"].is_string());
    assert!(raw_json["revocation_epoch"].is_string());
    assert!(raw_json["axis"]["fence"]["ring_generation"].is_string());

    let plan: TvPlanDto = serde_json::from_str(&body_plan).unwrap();
    assert_eq!(plan.configured_delay_ms, 12_000);
    assert_eq!(plan.nominal_delay_ms, 12_000 + TV_NOMINAL_HEADROOM_MS);
    assert!(plan.target_ms <= plan.wall_ms.saturating_sub(TV_NOMINAL_HEADROOM_MS));
    assert!(!plan.rows.is_empty());
    // Never leak preroll row 0 or any row completing after wall_ms (no local HDMI +4s prefetch!).
    for row in &plan.rows {
        assert!(row.seq >= 1, "preroll row 0 must never be exposed");
        assert!(row.v_end_ms <= plan.wall_ms, "video leaked past wall");
        assert!(row.a_end_ms <= plan.wall_ms, "audio leaked past wall");
    }

    // Confirm HDMI's local stage_plan DOES prefetch past wall_ms, proving TV excludes it!
    let hdmi_prefetch_seq = hdmi_plan.last_seq;
    assert!(
        hdmi_prefetch_seq > plan.last_seq,
        "expected HDMI prefetch seq {} > TV last_seq {}",
        hdmi_prefetch_seq,
        plan.last_seq
    );

    // Direct attempt to fetch the HDMI prefetch seq via TV route fails closed 403.
    let (st_prefetch, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/v/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, hdmi_prefetch_seq, tv.access_token
        ),
    )
    .await;
    assert_eq!(st_prefetch, 403);

    // Direct attempt to fetch preroll seq 0 fails closed 403.
    let (st_zero, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/v/0 HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, tv.access_token
        ),
    )
    .await;
    assert_eq!(st_zero, 403);

    // Look-Back ahead of wall fails closed 403; before oldest fails 410.
    let (st_ahead, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan?mode=look_back&cursor_ms={} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.wall_ms + 1000,
            tv.access_token
        ),
    )
    .await;
    assert_eq!(st_ahead, 403);

    let (st_evicted, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan?mode=look_back&cursor_ms={} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.oldest_ms.saturating_sub(1),
            tv.access_token
        ),
    )
    .await;
    assert_eq!(st_evicted, 410);

    // Valid init + video/audio fragments return real codec-copy fMP4 bytes with Cache-Control: no-store.
    let (st_iv, h_iv, init_v) = raw_http_bytes(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/init/v HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, tv.access_token
        ),
    )
    .await;
    assert_eq!(st_iv, 200);
    assert_eq!(header_val(&h_iv, "cache-control"), Some("no-store"));
    assert_eq!(header_val(&h_iv, "content-type"), Some("video/mp4"));
    assert!(init_v.windows(4).any(|w| w == b"ftyp"));
    assert!(init_v.windows(4).any(|w| w == b"moov"));

    let (st_fv, h_fv, frag_v) = raw_http_bytes(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/v/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, plan.target_seq, tv.access_token
        ),
    )
    .await;
    assert_eq!(st_fv, 200);
    assert_eq!(header_val(&h_fv, "cache-control"), Some("no-store"));
    assert!(frag_v.windows(4).any(|w| w == b"moof"));
    assert!(frag_v.windows(4).any(|w| w == b"mdat"));

    let (st_fa, h_fa, frag_a) = raw_http_bytes(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/a/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, plan.target_seq, tv.access_token
        ),
    )
    .await;
    assert_eq!(st_fa, 200);
    assert_eq!(header_val(&h_fa, "content-type"), Some("audio/mp4"));
    assert!(frag_a.windows(4).any(|w| w == b"moof"));

    // Held Start anchor: pre-Start anchor rows are NEVER exposed in /api/tv/v1/plan.
    let tmp2 = TempDir::new().unwrap();
    let r2 = save_tests::rig(tmp2.path());
    let mut src2 = super::Program::new(&r2, 0, 30);
    src2.until(8_000);
    let desk_stage = VerifiedBinding::desk_stage();
    let target2 = match r2.pilot.step(
        Request::Describe {},
        || Some(desk_stage.clone()),
        &r2.hold,
        || {},
    ) {
        Reply::Described { target } => target,
        _ => panic!("describe failed"),
    };
    let Reply::Snapshot { anchor_seq, .. } = r2.pilot.step(
        Request::Start {
            target: target2,
            anchor: Anchor::Held,
            mode: Mode::Stage,
            delay_ms: 12_000,
        },
        || Some(desk_stage.clone()),
        &r2.hold,
        || {},
    ) else {
        panic!("held start failed");
    };
    let anchor_seq = anchor_seq.expect("expected anchor_seq");
    assert!(anchor_seq >= 5);
    src2.until(28_000);
    let (addr2, _) = start_combined_server(&r2).await;
    let host2 = format!("127.0.0.1:{}", addr2.port());
    let tv2 = pair_tv_device(&r2, addr2, "Anchor TV", false).await;
    let (st_p2, _, body_p2) = raw_http(
        addr2,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host2}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv2.access_token
        ),
    )
    .await;
    assert_eq!(st_p2, 200, "anchor plan failed: {body_p2}");
    let plan2: TvPlanDto = serde_json::from_str(&body_p2).unwrap();
    assert!(
        plan2.first_seq >= anchor_seq,
        "pre-Start anchor row leaked: first_seq={} < anchor_seq={}",
        plan2.first_seq,
        anchor_seq
    );

    r.pilot.remote.shutdown();
    r2.pilot.remote.shutdown();
}

#[tokio::test]
async fn per_device_revocation_lease_expiry_and_overload_shedding() {
    let tmp = TempDir::new().unwrap();
    let r = save_tests::rig(tmp.path());
    let (_src, _t, _p) = r.program(22);
    let (addr, handler) = start_combined_server(&r).await;
    let host = format!("127.0.0.1:{}", addr.port());

    let tv_a = pair_tv_device(&r, addr, "TV A", true).await;
    let tv_b = pair_tv_device(&r, addr, "TV B", true).await;

    // Fetch a plan for TV A and TV B.
    let (st_a, _, body_a) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_a.access_token
        ),
    )
    .await;
    assert_eq!(st_a, 200);
    let plan_a: TvPlanDto = serde_json::from_str(&body_a).unwrap();

    // TV B cannot fetch TV A's plan_id (deny-by-default device scoping).
    let (st_foreign, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/init/v HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan_a.plan_id, tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_foreign, 403);

    // 2-second display lease expiry blocks media/plan until renewed via POST /api/tv/v1/lease.
    assert!(r
        .pilot
        .tv_satellite
        .auth()
        .lock()
        .unwrap()
        .expire_device_lease_for_test(&tv_b.device_id));
    let (st_lease_exp, _, body_exp) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_lease_exp, 401);
    assert!(body_exp.contains("lease_expired"));

    let (st_renew, _, body_renew) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/lease HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: 2\r\n\r\n{{}}",
            tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_renew, 200, "lease renew failed: {body_renew}");
    let lease: TvLeaseResponse = serde_json::from_str(&body_renew).unwrap();
    assert_eq!(lease.device_id, tv_b.device_id);
    assert_eq!(lease.lease_ttl_ms, 2000);
    assert_eq!(lease.renew_after_ms, 500);

    // Revoke TV A only -> TV A immediately fails 401 on plan/frag/lease, while TV B keeps working!
    let desk = VerifiedBinding::desk_private();
    assert!(r
        .pilot
        .tv_satellite
        .revoke_device(&desk, &tv_a.device_id)
        .unwrap());

    for req_str in [
        format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_a.access_token
        ),
        format!(
            "GET /api/tv/v1/plan/{}/frag/v/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan_a.plan_id, plan_a.target_seq, tv_a.access_token
        ),
        format!(
            "POST /api/tv/v1/lease HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: 2\r\n\r\n{{}}",
            tv_a.access_token
        ),
    ] {
        let (st, _, _) = raw_http(addr, &req_str).await;
        assert_eq!(st, 401, "revoked TV A must be rejected immediately");
    }

    // TV B still works cleanly!
    let (st_b_ok, _, body_b) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_b_ok, 200);
    let plan_b: TvPlanDto = serde_json::from_str(&body_b).unwrap();

    // Overload shedding: saturating global in-flight semaphore returns immediate 503 with Retry-After via try_acquire!
    let sem = handler.inflight_semaphore();
    let p1 = sem.clone().try_acquire_owned().unwrap();
    let p2 = sem.clone().try_acquire_owned().unwrap();
    let started = Instant::now();
    let (st_503, h_503, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/v/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan_b.plan_id, plan_b.target_seq, tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_503, 503);
    assert_eq!(header_val(&h_503, "retry-after"), Some("1"));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "503 shedding must fail fast without blocking"
    );
    drop(p1);
    drop(p2);

    // Core overload shedding flag also sheds /plan with 503 + Retry-After.
    handler.set_shedding(true);
    let (st_shed, h_shed, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_b.access_token
        ),
    )
    .await;
    assert_eq!(st_shed, 503);
    assert_eq!(header_val(&h_shed, "retry-after"), Some("1"));
    handler.set_shedding(false);

    r.pilot.remote.shutdown();
}

#[tokio::test]
async fn satellite_save_pins_viewer_range_idempotent_expired_and_local_priority() {
    let tmp = TempDir::new().unwrap();
    let r = save_tests::rig(tmp.path());
    // 25s buffered => edge = 25_000ms, wall = 13_000ms (HDMI is at Live Delay ~13s).
    let (mut src, _t, _p) = r.program(25);
    let (addr, _handler) = start_combined_server(&r).await;
    let host = format!("127.0.0.1:{}", addr.port());

    let tv_save = pair_tv_device(&r, addr, "Coach TV", true).await;
    let tv_nosave = pair_tv_device(&r, addr, "Spectator TV", false).await;

    // Satellite TV looks back at 8000ms (independent of HDMI Live Delay cursor!).
    let (st_lb, _, body_lb) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan?mode=look_back&cursor_ms=8000 HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_save.access_token
        ),
    )
    .await;
    assert_eq!(st_lb, 200, "look_back plan failed: {body_lb}");
    let plan: TvPlanDto = serde_json::from_str(&body_lb).unwrap();
    let source_hex = plan.axis.fence.source_id.to_hex();

    // Build Save intent for Satellite's exact viewer range 2000..8000 (NOT HDMI's 13000 cursor!).
    let nonce = "ab".repeat(16);
    let op_id = canonical_save_operation_id(
        &nonce,
        &plan.axis.station_id,
        &plan.axis.session_id,
        &source_hex,
        2_000,
        8_000,
    );
    let save_body = json!({
        "operation_id": op_id,
        "nonce": nonce,
        "station_id": plan.axis.station_id,
        "session_id": plan.axis.session_id,
        "source_id": source_hex,
        "start_ms": 2_000,
        "end_ms": 8_000,
        "source_mode": "look_back",
        "plan_id": plan.plan_id.to_string()
    })
    .to_string();

    // TV without allow_save is rejected 403.
    let (st_forbid, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{save_body}",
            tv_nosave.access_token,
            save_body.len()
        ),
    )
    .await;
    assert_eq!(st_forbid, 403);

    // Local Save priority: if Core holds 1 active local Save slot, satellite Save returns 503 Busy immediately.
    let local_job = r.pilot.saves.admit("local-core-save-priority").unwrap();
    let (st_busy, h_busy, body_busy) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{save_body}",
            tv_save.access_token,
            save_body.len()
        ),
    )
    .await;
    assert_eq!(st_busy, 503);
    assert_eq!(header_val(&h_busy, "retry-after"), Some("1"));
    let busy_receipt: TvSaveReceipt = serde_json::from_str(&body_busy).unwrap();
    assert!(matches!(
        busy_receipt,
        TvSaveReceipt::Rejected {
            code: TvSaveRejectCode::Busy,
            ..
        }
    ));
    drop(local_job);

    // Now satellite Save commits cleanly and pins exact viewer range 2000..8000.
    let (st_save1, _, body_save1) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{save_body}",
            tv_save.access_token,
            save_body.len()
        ),
    )
    .await;
    assert_eq!(st_save1, 200, "satellite save failed: {body_save1}");
    // Verify zero private fields leaked in satellite receipt.
    for forbidden in ["take_id", "object_sha256", "saved_count"] {
        assert!(!body_save1.contains(forbidden), "leaked {forbidden}");
    }
    let r1: TvSaveReceipt = serde_json::from_str(&body_save1).unwrap();
    assert!(matches!(
        r1,
        TvSaveReceipt::Saved {
            requested_start_ms: 2_000,
            requested_end_ms: 8_000,
            reused: false,
            ..
        }
    ));

    // Idempotent retry returns same durable receipt with reused: true.
    let (st_save2, _, body_save2) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{save_body}",
            tv_save.access_token,
            save_body.len()
        ),
    )
    .await;
    assert_eq!(st_save2, 200);
    let r2: TvSaveReceipt = serde_json::from_str(&body_save2).unwrap();
    assert!(matches!(
        r2,
        TvSaveReceipt::Saved {
            requested_start_ms: 2_000,
            requested_end_ms: 8_000,
            reused: true,
            ..
        }
    ));

    // GET /api/tv/v1/save/{op_id} returns receipt for owning TV, 404 for another TV.
    let (st_get_own, _, body_get_own) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/save/{op_id} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_save.access_token
        ),
    )
    .await;
    assert_eq!(st_get_own, 200);
    assert!(body_get_own.contains(&op_id));

    let (st_get_other, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/save/{op_id} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv_nosave.access_token
        ),
    )
    .await;
    assert_eq!(st_get_other, 404);

    // Core library has exactly 1 durable Take for this op.
    let desc = r
        .pilot
        .save_step(SaveRequest::Describe {}, &mirror().unwrap());
    assert!(matches!(
        desc,
        crate::delay::save_wire::Reply::Ready { saved_count: 1, .. }
    ));

    // Roll the ring forward continuously past the 60s ring window so 2000..8000 is evicted ->
    // a NEW save intent for that rolled-off range returns 410 Expired (never substitutes HDMI's current range!).
    src.until(90_000);
    let nonce_exp = "cd".repeat(16);
    let op_exp = canonical_save_operation_id(
        &nonce_exp,
        &plan.axis.station_id,
        &plan.axis.session_id,
        &source_hex,
        2_000,
        8_000,
    );
    let exp_body = json!({
        "operation_id": op_exp,
        "nonce": nonce_exp,
        "station_id": plan.axis.station_id,
        "session_id": plan.axis.session_id,
        "source_id": source_hex,
        "start_ms": 2_000,
        "end_ms": 8_000,
        "source_mode": "look_back",
        "plan_id": plan.plan_id.to_string()
    })
    .to_string();
    let (st_exp, _, body_exp) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{exp_body}",
            tv_save.access_token,
            exp_body.len()
        ),
    )
    .await;
    assert_eq!(st_exp, 410, "expected 410 Expired, got {body_exp}");
    let exp_receipt: TvSaveReceipt = serde_json::from_str(&body_exp).unwrap();
    assert!(matches!(exp_receipt, TvSaveReceipt::Expired { .. }));

    // Confirm Core still only has 1 saved Take (no substitution commit!).
    let desc2 = r
        .pilot
        .save_step(SaveRequest::Describe {}, &mirror().unwrap());
    assert!(matches!(
        desc2,
        crate::delay::save_wire::Reply::Ready { saved_count: 1, .. }
    ));

    r.pilot.remote.shutdown();
}

#[tokio::test]
async fn delay_increase_and_plan_expiry_tighten_existing_plan_media_and_save() {
    let tmp = TempDir::new().unwrap();
    let r = save_tests::rig(tmp.path());
    // 25s buffered at 12s delay => wall = 13_000ms.
    let (mut src, _t, _p) = r.program(25);
    let (addr, _handler) = start_combined_server(&r).await;
    let host = format!("127.0.0.1:{}", addr.port());

    let tv = pair_tv_device(&r, addr, "Pool Deck TV", true).await;
    let (st_plan, _, body_plan) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            tv.access_token
        ),
    )
    .await;
    assert_eq!(st_plan, 200);
    let plan: TvPlanDto = serde_json::from_str(&body_plan).unwrap();
    let source_hex = plan.axis.fence.source_id.to_hex();

    // Operator raises live delay from 12s to 45s while the old 12s plan is still stored.
    // Even without refetching a plan, BOTH media and Save must honor the stricter 45s wall immediately!
    {
        let mut reg = r.pilot.registry.lock().unwrap();
        let active = reg.active.as_mut().unwrap();
        active.delay = crate::delay::DelaySession::new(45_000);
    }

    let (st_frag_tight, _, _) = raw_http(
        addr,
        &format!(
            "GET /api/tv/v1/plan/{}/frag/v/{} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {}\r\n\r\n",
            plan.plan_id, plan.target_seq, tv.access_token
        ),
    )
    .await;
    assert_eq!(
        st_frag_tight, 403,
        "raising delay must immediately block fragments from an older shorter-delay plan"
    );

    let nonce_tight = "ef".repeat(16);
    let op_tight = canonical_save_operation_id(
        &nonce_tight,
        &plan.axis.station_id,
        &plan.axis.session_id,
        &source_hex,
        4_000,
        10_000,
    );
    let body_tight = json!({
        "operation_id": op_tight,
        "nonce": nonce_tight,
        "station_id": plan.axis.station_id,
        "session_id": plan.axis.session_id,
        "source_id": source_hex,
        "start_ms": 4_000,
        "end_ms": 10_000,
        "source_mode": "live_delay",
        "plan_id": plan.plan_id.to_string()
    })
    .to_string();
    let (st_save_tight, _, _) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body_tight}",
            tv.access_token,
            body_tight.len()
        ),
    )
    .await;
    assert_ne!(
        st_save_tight, 200,
        "raising delay must immediately prevent Save past the stricter delay wall"
    );

    // Restore 12s delay and advance node clock past plan expiry (25_000 + 2_000 > expires_node_ms)
    // while keeping 4_000..10_000 still in the ring: Save must fail closed with 409 StaleSession.
    {
        let mut reg = r.pilot.registry.lock().unwrap();
        let active = reg.active.as_mut().unwrap();
        active.delay = crate::delay::DelaySession::new(12_000);
    }
    r.clock
        .0
        .store(plan.expires_node_ms, std::sync::atomic::Ordering::SeqCst);
    src.until(27_000);
    let (st_save_stale, _, body_save_stale) = raw_http(
        addr,
        &format!(
            "POST /api/tv/v1/save HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body_tight}",
            tv.access_token,
            body_tight.len()
        ),
    )
    .await;
    assert_eq!(
        st_save_stale, 409,
        "expired plan must fail closed with 409 StaleSession, got {body_save_stale}"
    );

    r.pilot.remote.shutdown();
}
