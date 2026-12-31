use super::{
    id, mirror,
    save_tests::{intent, rig},
    Rig, VerifiedBinding,
};
use crate::delay::{
    review::{MediaError, ReviewRange},
    review_wire::*,
    save::Service,
    save_store::Store,
    save_wire, wire,
};
use crate::protocol::pilot::{parse_route, review_response, PilotRoute, ReviewGet};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
};
use tauri::http::{header, Request as Http};
use tempfile::TempDir;

fn caller() -> Option<VerifiedBinding> {
    Some(VerifiedBinding::desk_private())
}

fn saved(path: &Path) -> (Rig, String, String, String) {
    saved_with_gop(path, 15)
}

fn saved_with_gop(path: &Path, frames: u64) -> (Rig, String, String, String) {
    save_range(rig(path), frames, 3021, 8912)
}

fn save_range(r: Rig, frames: u64, start: u64, end: u64) -> (Rig, String, String, String) {
    let (_src, target, plan) = r.program(frames);
    let save = intent(&target, plan.plan_id, start, end);
    let save_wire::Reply::Saved {
        take_id,
        operation_id,
        object_sha256,
        ..
    } = r
        .pilot
        .save_step(save_wire::Request::Save(save), &VerifiedBinding::stage())
    else {
        panic!("fixture Save failed")
    };
    assert!(matches!(
        r.stage_step(wire::Request::Stop { target }),
        wire::Reply::Stopped { .. }
    ));
    (r, take_id, operation_id, object_sha256)
}

fn step(r: &Rig, request: Request) -> Reply {
    r.pilot.review_step(request, caller)
}

fn open(id: &str) -> Request {
    Request::OpenMedia {
        take_id: id.to_owned(),
    }
}
fn grant(r: &Rig, id: &str) -> ReviewGet {
    grant_on(r, id, caller)
}
fn grant_on(r: &Rig, id: &str, screen: fn() -> Option<VerifiedBinding>) -> ReviewGet {
    let Reply::MediaGrant {
        media_token,
        take_id,
        ..
    } = r.pilot.review_step(open(id), screen)
    else {
        panic!("no grant")
    };
    ReviewGet {
        token: wire::hex::<serde_json::Error>(&media_token).unwrap(),
        take_id,
        range: None,
    }
}
fn trim(id: &str, revision: u64, start: u64, end: u64) -> Request {
    Request::SetTrim {
        take_id: id.to_owned(),
        expected_revision: revision,
        trim_start_ms: start,
        trim_end_ms: end,
    }
}
fn reset(id: &str, revision: u64) -> Request {
    Request::ResetTrim {
        take_id: id.to_owned(),
        expected_revision: revision,
    }
}
fn takes(r: &Rig) -> Vec<ReviewTakeDto> {
    let Reply::Takes { takes, .. } = step(r, Request::List {}) else {
        panic!("no list")
    };
    takes
}

#[test]
fn golden_and_strict_wire() {
    let fixture: Value =
        serde_json::from_str(include_str!("../../../scripts/fixtures/delay-review.json")).unwrap();
    for value in fixture["requests"].as_array().unwrap() {
        let request = serde_json::from_value::<Request>(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *value);
        let mut extra = value.clone();
        extra["extra"] = json!(true);
        assert!(serde_json::from_value::<Request>(extra).is_err());
    }
    for value in fixture["replies"].as_array().unwrap() {
        let reply = serde_json::from_value::<Reply>(value.clone()).unwrap();
        if let Reply::Rejected { code, .. } = &reply {
            assert_eq!(reply, code.reject());
        }
        assert_eq!(serde_json::to_value(reply).unwrap(), *value);
        let mut extra = value.clone();
        extra["path"] = json!("library");
        assert!(serde_json::from_value::<Reply>(extra).is_err());
    }
    for (key, invalid) in [
        ("take_id", json!("0".repeat(32))),
        ("take_id", json!("A".repeat(32))),
        ("expected_revision", json!(0)),
        ("expected_revision", json!("00")),
        ("expected_revision", json!("18446744073709551616")),
        ("trim_start_ms", json!(1u64 << 53)),
        ("trim_end_ms", json!(-1)),
        ("trim_start_ms", json!("1")),
    ] {
        let mut v = fixture["requests"][4].clone();
        v[key] = invalid;
        assert!(serde_json::from_value::<Request>(v).is_err(), "{key}");
    }
    for (key, invalid) in [
        ("object_sha256", json!("hidden")),
        ("bytes", json!(1)),
        ("trim_revision", json!("01")),
        ("trim_end_ms", json!(1u64 << 53)),
    ] {
        let mut v = fixture["replies"][6].clone();
        v["takes"][0][key] = invalid;
        assert!(serde_json::from_value::<Reply>(v).is_err());
    }
    assert!(serde_json::from_str::<Request>(r#"{"op":"describe","op":"list"}"#).is_err());
    assert!(serde_json::from_value::<Request>(json!(["list"])).is_err());
    assert!(serde_json::from_value::<Reply>(json!({"kind":"takes","takes":[[]]})).is_err());
}

#[test]
fn trim_widen_reset_and_reopen_preserve_every_save_byte() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let (r, take, op, hash) = saved(root);
    let paths = [
        format!("objects/{hash}.mp4"),
        format!("takes/{take}.json"),
        format!("ops/{op}.json"),
    ];
    let snapshot = || paths.each_ref().map(|p| fs::read(root.join(p)).unwrap());
    let before = snapshot();
    assert_eq!(format!("{:x}", Sha256::digest(&before[0])), hash);
    assert_eq!(
        step(&r, Request::Describe {}),
        Reply::Ready {
            saved_count: 1,
            min_trim_ms: 500,
            library_ready: true,
            only_tv: false
        }
    );
    let original = takes(&r).pop().unwrap();
    assert_eq!(
        (
            original.trim_start_ms,
            original.trim_end_ms,
            original.trim_revision
        ),
        (0, original.duration_ms, 0)
    );
    assert!(!original.trimmed && !original.release_authorized);
    let sidecar = root.join(format!("trims/{take}.json"));
    assert!(!sidecar.exists());
    for (start, end) in [
        (0, 0),
        (1, 500),
        (2000, 1000),
        (0, original.duration_ms + 1),
    ] {
        assert_eq!(
            step(&r, trim(&take, 0, start, end)),
            Code::InvalidRange.reject()
        );
    }
    let Reply::Trimmed { take: first } = step(&r, trim(&take, 0, 1000, 1500)) else {
        panic!()
    };
    assert_eq!(first.trim_revision, 1);
    assert!(first.trimmed);
    assert_eq!(snapshot(), before);
    let get = grant(&r, &take);
    assert_eq!(r.pilot.serve_review(&get, caller).unwrap().1, before[0]);
    assert_eq!(
        sidecar.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        root.join("trims").metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(step(&r, reset(&take, 0)), Code::StaleRevision.reject());
    assert_eq!(
        step(&r, trim(&take, 0, 0, 5000)),
        Code::StaleRevision.reject()
    );
    let Reply::Trimmed { take: wider } = step(&r, trim(&take, 1, 500, 5000)) else {
        panic!()
    };
    assert_eq!(
        (wider.trim_revision, wider.trim_start_ms, wider.trim_end_ms),
        (2, 500, 5000)
    );
    drop(r);
    let r = rig(root);
    assert_eq!(takes(&r), vec![wider]);
    let restored = ReviewTakeDto {
        trim_revision: 3,
        ..original
    };
    assert_eq!(
        step(&r, reset(&take, 2)),
        Reply::Trimmed {
            take: restored.clone()
        }
    );
    drop(r);
    let store = Store::open_fixture(root).unwrap();
    assert_eq!(store.list_takes(|| true).unwrap(), vec![restored]);
    assert_eq!(snapshot(), before);
}

#[test]
fn only_one_writer_can_claim_a_revision() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    std::thread::scope(|s| {
        let a = s.spawn(|| step(&r, trim(&take, 0, 100, 3000)));
        let b = s.spawn(|| step(&r, trim(&take, 0, 500, 4000)));
        let results = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Reply::Trimmed { .. }))
                .count(),
            1
        );
        assert!(results.contains(&Code::StaleRevision.reject()));
    });
    assert_eq!(takes(&r)[0].trim_revision, 1);
}

#[test]
fn unsnapped_sidecars_cannot_authorize_playback_or_edits() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    assert!(matches!(
        step(&r, trim(&take, 0, 500, 2000)),
        Reply::Trimmed { .. }
    ));
    let path = tmp.path().join(format!("trims/{take}.json"));
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (field, value) in [("trim_start_ms", 501), ("trim_end_ms", 1999)] {
        let mut legacy = original.clone();
        legacy[field] = json!(value);
        let bytes = serde_json::to_vec(&legacy).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert_eq!(takes(&r).len(), 1);
        assert_eq!(step(&r, open(&take)), Code::StorageError.reject());
        assert_eq!(
            step(&r, trim(&take, 1, 500, 1500)),
            Code::StorageError.reject()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn invalid_receipts_objects_and_sidecars_are_never_trusted() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let (r, take, op, hash) = saved(root);
    let obj = root.join(format!("objects/{hash}.mp4"));
    let receipt = root.join(format!("ops/{op}.json"));
    let saved_receipt = fs::read(&receipt).unwrap();
    fs::remove_file(&receipt).unwrap();
    assert!(takes(&r).is_empty());
    assert_eq!(step(&r, open(&take)), Code::NotFound.reject());
    assert_eq!(step(&r, trim(&take, 0, 0, 1000)), Code::NotFound.reject());
    fs::write(&receipt, br#"{"schema_version":1,"take_id":"bad"}"#).unwrap();
    assert!(takes(&r).is_empty());
    fs::write(&receipt, saved_receipt).unwrap();
    let sidecar = root.join(format!("trims/{take}.json"));
    fs::write(&sidecar, b"bad").unwrap();
    assert!(matches!(
        step(&r, Request::List {}),
        Reply::Takes { takes, broken }
            if takes.is_empty()
                && broken.len() == 1
                && broken[0].take_id == take
                && broken[0].problem == ClipProblem::Damaged
    ));
    assert_eq!(step(&r, reset(&take, 0)), Code::StorageError.reject());
    assert_eq!(fs::read(&sidecar).unwrap(), b"bad");
    fs::remove_file(&sidecar).unwrap();
    let get = grant(&r, &take);
    let mut data = fs::read(&obj).unwrap();
    data[20] ^= 1;
    fs::write(&obj, &data).unwrap();
    assert_eq!(
        r.pilot.serve_review(
            &ReviewGet {
                range: Some(ReviewRange::From(0, Some(1))),
                ..get
            },
            caller
        ),
        Err(MediaError::Denied)
    );
    // Listing only probes size. Operations that consume the object verify its hash.
    assert_eq!(takes(&r).len(), 1);
    assert_eq!(step(&r, open(&take)), Code::StorageError.reject());
    assert_eq!(
        step(&r, trim(&take, 0, 0, 1000)),
        Code::StorageError.reject()
    );
    fs::write(&obj, b"short").unwrap();
    assert!(takes(&r).is_empty());
    drop(r);
    fs::remove_dir(root.join("trims")).unwrap();
    symlink(root.join("takes"), root.join("trims")).unwrap();
    assert!(Store::open_fixture(root).is_err());
}

fn assert_blocked(
    r: &Rig,
    take: &str,
    binding: fn() -> Option<VerifiedBinding>,
    block: BlockCode,
    reason: Code,
) {
    assert!(
        matches!(r.pilot.review_step(Request::Describe {}, binding), Reply::Blocked { code, .. } if code == block)
    );
    assert_eq!(
        r.pilot.review_step(Request::CloseMedia {}, binding),
        Reply::Closed {}
    );
    for request in [
        Request::List {},
        open(take),
        trim(take, 0, 0, 500),
        reset(take, 0),
        prepare(take, 0),
        confirm(take, 0, &"1".repeat(32)),
    ] {
        assert_eq!(r.pilot.review_step(request, binding), reason.reject());
    }
}

#[test]
fn private_review_never_changes_the_public_reader() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let get = grant(&r, &take);
    assert_eq!(r.pilot.review_error(mirror(), 416), 403);
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    let get = grant(&r, &take);
    assert_eq!(r.pilot.serve_review(&get, mirror), Err(MediaError::Denied));
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    let get = grant(&r, &take);
    assert_blocked(
        &r,
        &take,
        mirror,
        BlockCode::MirroredDisplay,
        Code::MirroredDisplay,
    );
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    let get = grant(&r, &take);
    let wire::Reply::Snapshot { target, .. } = r.stage_start(12000) else {
        panic!()
    };
    assert!(r.pilot.held());
    assert_blocked(
        &r,
        &take,
        caller,
        BlockCode::PlaybackActive,
        Code::PlaybackActive,
    );
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    assert!(r.pilot.held());
    assert!(matches!(
        r.stage_step(wire::Request::Stop { target }),
        wire::Reply::Stopped { .. }
    ));
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    let get = grant(&r, &take);
    let wire::Reply::Snapshot { target, .. } = r.start(1000) else {
        panic!()
    };
    r.step(wire::Request::Stop { target });
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    let get = grant(&r, &take);
    r.pilot.detach();
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    assert_eq!(step(&r, open(&take)), Code::Denied.reject());
}

#[test]
fn revocation_while_disk_is_unlocked_fences_open_and_read() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let seen = Cell::new(false);
    let close_during_io = || {
        if seen.replace(true) {
            assert_eq!(step(&r, Request::CloseMedia {}), Reply::Closed {});
        }
        caller()
    };
    assert_eq!(
        r.pilot.review_step(open(&take), close_during_io),
        Code::Denied.reject()
    );
    let get = grant(&r, &take);
    seen.set(false);
    assert_eq!(
        r.pilot.serve_review(&get, close_during_io),
        Err(MediaError::Denied)
    );
    let get = grant(&r, &take);
    seen.set(false);
    assert_eq!(
        r.pilot.serve_review(&get, || if seen.replace(true) {
            mirror()
        } else {
            caller()
        }),
        Err(MediaError::Denied)
    );
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
}

#[test]
fn authenticated_media_and_single_byte_ranges() {
    let tmp = TempDir::new().unwrap();
    let (r, take, _, hash) = saved(tmp.path());
    let full = fs::read(tmp.path().join(format!("objects/{hash}.mp4"))).unwrap();
    let get = grant(&r, &take);
    let uri = format!("rfcache://localhost/review/v1/{}/{}", get.token, take);
    let req = || Http::builder().uri(&uri);
    let parsed = |builder: tauri::http::request::Builder| {
        parse_route("main", &builder.body(vec![]).unwrap())
    };
    assert_eq!(parsed(req()), Ok(PilotRoute::Review(get.clone())));
    assert_eq!(
        parsed(req().header("Origin", "null")),
        Ok(PilotRoute::Review(get.clone()))
    );
    assert_eq!(
        parsed(req().header("Origin", "https://example.org")),
        Err(403)
    );
    assert_eq!(parse_route("other", &req().body(vec![]).unwrap()), Err(403));
    let serve = |g: &ReviewGet| review_response(None, g, r.pilot.serve_review(g, caller));
    let res = serve(&get);
    assert_eq!(res.status(), 200);
    assert_eq!(res.body(), &full);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(res.headers()[header::ACCEPT_RANGES], "bytes");
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(res.headers()["x-rf-proto"], "1");
    for (range, start, end) in [
        ("bytes=-500", full.len() - 500, full.len() - 1),
        ("bytes=-999999999", 0, full.len() - 1),
        ("bytes=1-9", 1, 9),
        ("bytes=0-0", 0, 0),
        ("bytes=37-", 37, full.len() - 1),
        ("bytes=9-999999999", 9, full.len() - 1),
    ] {
        let PilotRoute::Review(g) = parsed(req().header("Range", range)).unwrap() else {
            panic!()
        };
        let res = serve(&g);
        assert_eq!(res.status(), 206);
        assert_eq!(res.body(), &full[start..=end]);
        assert_eq!(
            res.headers()[header::CONTENT_RANGE],
            format!("bytes {start}-{end}/{}", full.len())
        );
        assert_eq!(
            res.headers()[header::CONTENT_LENGTH],
            (end - start + 1).to_string()
        );
    }
    for range in [
        "bytes=1-2,3-4",
        "bytes=2-1",
        "bytes=-0",
        "items=1-2",
        "bytes=+1-",
        "bytes=18446744073709551616-",
    ] {
        let PilotRoute::Review(bad) = parsed(req().header("Range", range)).unwrap() else {
            panic!()
        };
        let res = serve(&bad);
        assert_eq!(res.status(), 416);
        assert_eq!(
            res.headers()[header::CONTENT_RANGE],
            format!("bytes */{}", full.len())
        );
        let denied = serve(&ReviewGet {
            token: id("7"),
            ..bad
        });
        assert_eq!(denied.status(), 403);
        assert!(!denied.headers().contains_key(header::CONTENT_RANGE));
    }
    let PilotRoute::Review(duplicate) = parsed(
        req()
            .header("Range", "bytes=1-")
            .header("Range", "bytes=2-"),
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(serve(&duplicate).status(), 416);
    let past_end = serve(&ReviewGet {
        range: Some(ReviewRange::From(full.len() as u64, None)),
        ..get.clone()
    });
    assert_eq!(past_end.status(), 416);
    assert_eq!(
        past_end.headers()[header::CONTENT_RANGE],
        format!("bytes */{}", full.len())
    );
    assert_eq!(
        serve(&ReviewGet {
            token: id("7"),
            ..get.clone()
        })
        .status(),
        403
    );
    assert_eq!(
        serve(&ReviewGet {
            take_id: "7".repeat(32),
            ..get.clone()
        })
        .status(),
        403
    );
    let next = grant(&r, &take);
    assert_eq!(serve(&get).status(), 403);
    r.pilot.review.expire();
    assert_eq!(serve(&next).status(), 403);
    let get = grant(&r, &take);
    assert_eq!(step(&r, Request::CloseMedia {}), Reply::Closed {});
    assert_eq!(serve(&get).status(), 403);
}

#[test]
fn strict_room_mode_blocks_even_desk_evidence() {
    // Isolate the environment change from tests running in parallel.
    if std::env::var("RETAKEFORGE_DVR_REQUIRE_MIRROR").as_deref() != Ok("1") {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env("RETAKEFORGE_DVR_REQUIRE_MIRROR", "1")
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let r = Rig::new();
    assert_blocked(
        &r,
        &"1".repeat(32),
        caller,
        BlockCode::MirroredDisplay,
        Code::MirroredDisplay,
    );
    assert_eq!(r.pilot.review_error(caller(), 416), 403);
}

#[test]
fn directory_sync_failure_never_acknowledges_an_edit() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.fail_next_sync.lock().unwrap() = Some("trims");
    assert_eq!(
        step(&r, trim(&take, 0, 500, 3000)),
        Code::StorageError.reject()
    );
    // The replace happened before sync. Never overwrite it on a blind retry.
    assert_eq!(
        step(&r, trim(&take, 0, 500, 3000)),
        Code::StaleRevision.reject()
    );
    assert_eq!(takes(&r)[0].trim_revision, 1);
}

fn three_takes(path: &Path) -> Rig {
    let r = rig(path);
    let (_src, target, plan) = r.program(15);
    for i in 1..=3 {
        let mut save = intent(&target, plan.plan_id, 3021, 8912);
        save.nonce = format!("{i:032x}");
        save.operation_id = save.canonical_id();
        assert!(matches!(
            r.pilot
                .save_step(save_wire::Request::Save(save), &VerifiedBinding::stage()),
            save_wire::Reply::Saved { .. }
        ));
    }
    r.stage_step(wire::Request::Stop { target });
    r
}

#[test]
fn describe_stays_ready_across_clip_switches_but_not_detach() {
    let tmp = TempDir::new().unwrap();
    let r = three_takes(tmp.path());
    let clips = takes(&r);
    let first = grant(&r, &clips[0].take_id);
    let heartbeat = || r.pilot.review.admit(&Request::Describe {}).unwrap();
    let finish = |ticket| {
        r.pilot
            .dispatch_review(ticket, Request::Describe {}, caller)
    };
    let pending = heartbeat();
    let second = grant(&r, &clips[1].take_id);
    assert!(matches!(finish(pending), Reply::Ready { .. }));
    assert_eq!(
        r.pilot.serve_review(&first, caller),
        Err(MediaError::Denied)
    );
    assert!(r.pilot.serve_review(&second, caller).is_ok());
    let pending = heartbeat();
    assert_eq!(step(&r, Request::CloseMedia {}), Reply::Closed {});
    assert!(matches!(finish(pending), Reply::Ready { .. }));
    let pending = heartbeat();
    r.pilot.detach();
    assert_eq!(finish(pending), Code::Denied.reject());
}

#[test]
fn newest_first_for_distinct_takes_sharing_an_object() {
    let tmp = TempDir::new().unwrap();
    let r = three_takes(tmp.path());
    let all = takes(&r);
    assert_eq!(all.len(), 3);
    assert!(all
        .windows(2)
        .all(|w| (&w[0].created_at_utc, &w[0].take_id) > (&w[1].created_at_utc, &w[1].take_id)));
    assert_eq!(fs::read_dir(tmp.path().join("objects")).unwrap().count(), 1);
    assert!(matches!(
        step(&r, trim(&all[1].take_id, 0, 0, 500)),
        Reply::Trimmed { .. }
    ));
    assert_eq!(
        takes(&r)
            .iter()
            .map(|t| t.trim_revision)
            .collect::<Vec<_>>(),
        [0, 1, 0]
    );
}

#[test]
fn creator_registers_review_and_returns_not_pilot() {
    let creator = include_str!("../main.rs")
        .split_once("fn main() {")
        .unwrap()
        .1;
    let handler = creator
        .split_once(".invoke_handler(tauri::generate_handler![")
        .unwrap()
        .1
        .split_once("])")
        .unwrap()
        .0;
    assert!(handler.contains("delay::review_step,"));
    let disabled = crate::delay::review_admission(None, &Request::Describe {})
        .err()
        .unwrap();
    assert_eq!(
        serde_json::to_value(disabled).unwrap(),
        json!({"kind":"disabled", "reason":"not_pilot", "only_tv":false})
    );
}

#[test]
fn desk_fallback_without_private_proof_cannot_list_or_read() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    for binding in [
        VerifiedBinding::main(),
        VerifiedBinding::stage(),
        VerifiedBinding::replacement(),
        VerifiedBinding::denied(),
    ] {
        assert!(!binding.private_review_allowed());
        let get = grant(&r, &take);
        assert_eq!(
            r.pilot.serve_review(&get, || Some(binding.clone())),
            Err(MediaError::Denied)
        );
        assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
        assert!(matches!(
            r.pilot
                .review_step(Request::List {}, || Some(binding.clone())),
            Reply::Rejected { .. }
        ));
    }
}

// The app opens Updates and pairing from this reply, so a library problem may only be reported
// once the display is confirmed private.
#[test]
fn a_library_problem_is_reported_only_on_a_private_display() {
    for reason in [
        save_wire::Disabled::PlatformUnsupported,
        save_wire::Disabled::LibraryTemporary,
        save_wire::Disabled::LibraryInvalid,
    ] {
        let mut r = Rig::new();
        r.pilot.saves = Service::unavailable(reason);
        for (screen, only_tv) in [(caller(), false), (lone_tv(), true)] {
            assert_eq!(
                r.pilot.review_step(Request::Describe {}, || screen.clone()),
                Reply::Disabled { reason, only_tv }
            );
        }
        for binding in [
            None,
            mirror(),
            Some(VerifiedBinding::main()),
            Some(VerifiedBinding::stage()),
            Some(VerifiedBinding::replacement()),
            Some(VerifiedBinding::denied()),
        ] {
            let reply = r
                .pilot
                .review_step(Request::Describe {}, || binding.clone());
            assert!(
                matches!(reply, Reply::Blocked { .. } | Reply::Rejected { .. }),
                "{reply:?}"
            );
        }
    }
}

#[test]
fn trim_snap_uses_measured_video_fragments_not_a_fixed_grid() {
    for (frames, expected, short) in [
        (30, (1000, 4000), (0, 1000)),
        (15, (1500, 3500), (0, 1000)),
        (24, (800, 4000), (0, 800)),
    ] {
        let tmp = TempDir::new().unwrap();
        let (r, take, ..) = saved_with_gop(tmp.path(), frames);
        let duration = takes(&r)[0].duration_ms;
        for (revision, start, end, bounds) in [(0, 1537, 3271, expected), (1, 250, 750, short)] {
            let Reply::Trimmed { take: edited } = step(&r, trim(&take, revision, start, end))
            else {
                panic!("{frames}")
            };
            assert_eq!((edited.trim_start_ms, edited.trim_end_ms), bounds);
            assert_eq!(takes(&r), [edited]);
        }
        assert_eq!(
            step(&r, trim(&take, 2, 250, 749)),
            Code::InvalidRange.reject()
        );
        let Reply::Trimmed { take: restored } = step(&r, reset(&take, 2)) else {
            panic!()
        };
        assert_eq!(
            (restored.trim_start_ms, restored.trim_end_ms),
            (0, duration)
        );
    }
}

#[test]
fn revoked_trim_and_reset_do_not_publish_even_after_stage_stops() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let sidecar = tmp.path().join(format!("trims/{take}.json"));
    let seen = Cell::new(false);
    let revoke = || {
        if seen.replace(true) {
            let wire::Reply::Snapshot { target, .. } = r.stage_start(12000) else {
                panic!()
            };
            r.stage_step(wire::Request::Stop { target });
        }
        caller()
    };
    assert_eq!(
        r.pilot.review_step(trim(&take, 0, 500, 2000), revoke),
        Code::Denied.reject()
    );
    assert!(!sidecar.exists());
    assert!(matches!(
        step(&r, trim(&take, 0, 500, 2000)),
        Reply::Trimmed { .. }
    ));
    let before = fs::read(&sidecar).unwrap();
    seen.set(false);
    assert_eq!(
        r.pilot.review_step(reset(&take, 1), revoke),
        Code::Denied.reject()
    );
    seen.set(false);
    assert_eq!(
        r.pilot
            .review_step(reset(&take, 1), || if seen.replace(true) {
                mirror()
            } else {
                caller()
            }),
        Code::MirroredDisplay.reject()
    );
    assert_eq!(fs::read(&sidecar).unwrap(), before);
    assert_eq!(fs::read_dir(tmp.path().join("trims")).unwrap().count(), 1);
}

#[test]
fn gallery_requires_a_successful_receipt_sync() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let (_src, target, plan) = r.program(15);
    *store.fail_next_sync.lock().unwrap() = Some("ops");
    let save = intent(&target, plan.plan_id, 3021, 8912);
    assert_eq!(
        r.pilot
            .save_step(save_wire::Request::Save(save), &VerifiedBinding::stage()),
        save_wire::Code::StorageError.reject()
    );
    r.stage_step(wire::Request::Stop { target });
    *store.fail_next_sync.lock().unwrap() = Some("ops");
    assert_eq!(step(&r, Request::List {}), Code::StorageError.reject());
    assert_eq!(
        store.saved_count.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(takes(&r).len(), 1);
    assert_eq!(
        store.saved_count.load(std::sync::atomic::Ordering::Relaxed),
        1
    );
}

#[test]
fn busy_and_late_grant_mutations_cannot_invalidate_the_latest_open() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let pilot = &r.pilot;
    let get = grant(&r, &take);
    let reads = [
        pilot.reserve_review().unwrap(),
        pilot.reserve_review().unwrap(),
    ];
    assert!(matches!(pilot.reserve_review(), Err(503)));
    drop(reads);
    let calls = [
        pilot.review.admit(&Request::List {}).unwrap(),
        pilot.review.admit(&Request::List {}).unwrap(),
    ];
    assert_eq!(step(&r, open(&take)), Code::Busy.reject());
    assert!(pilot.serve_review(&get, caller).is_ok());
    assert_eq!(step(&r, Request::CloseMedia {}), Reply::Closed {});
    assert_eq!(pilot.serve_review(&get, caller), Err(MediaError::Denied));
    drop(calls);
    let earlier = open(&"7".repeat(32));
    let ticket = pilot.review.admit(&earlier).unwrap();
    let latest = grant(&r, &take);
    assert_eq!(
        pilot.dispatch_review(ticket, earlier, caller),
        Code::Denied.reject()
    );
    assert!(pilot.serve_review(&latest, caller).is_ok());
}

#[test]
fn gallery_skips_hashing_and_cancels_between_entries() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let count = || {
        store
            .review_hashes
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    assert_eq!(takes(&r).len(), 1);
    assert_eq!(count(), 0);
    let get = grant(&r, &take);
    assert_eq!(count(), 1);
    assert!(r.pilot.serve_review(&get, caller).is_ok());
    assert!(matches!(
        step(&r, trim(&take, 0, 500, 2000)),
        Reply::Trimmed { .. }
    ));
    grant(&r, &take);
    assert_eq!(count(), 1);
    fs::write(tmp.path().join("takes/extra"), b"").unwrap();
    let seen = Cell::new(false);
    assert_eq!(
        store.list_takes(|| !seen.replace(true)),
        Err(crate::delay::save_store::ReviewStoreError::Revoked)
    );
}

#[test]
fn gallery_cannot_observe_the_receipt_rename_before_the_count_changes() {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;
    let tmp = TempDir::new().unwrap();
    let (r, ..) = saved(tmp.path());
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    // Reproduce the rename-to-counter gap: file present, counts equal, writer
    // still holds the publication fence. A count-only check would return early.
    std::thread::scope(|scope| {
        let writer = store.hold_receipt_publication();
        let (entered, ready) = channel();
        let (done, result) = channel();
        scope.spawn(move || {
            let takes = store.list_takes(|| {
                entered.send(()).unwrap();
                true
            });
            done.send(takes).unwrap();
        });
        ready.recv().unwrap();
        assert_eq!(
            result.recv_timeout(Duration::from_millis(50)),
            Err(RecvTimeoutError::Timeout)
        );
        drop(writer);
        assert_eq!(result.recv().unwrap().unwrap().len(), 1);
    });
}

fn export_rig(root: &Path, dir: &Path) -> Rig {
    let mut r = Rig::new();
    r.pilot.saves =
        crate::delay::save::Service::for_test(Store::export_fixture(root, dir).unwrap());
    r
}

fn export_source(tmp: &TempDir) -> (Rig, String, String, String) {
    let r = export_rig(&tmp.path().join("library"), &tmp.path().join("exports"));
    // Save calls mux_paired_take_fmp4. 2..8 s ends on both a GOP and an AAC
    // boundary, while 3..7 s needs a different initial audio edit and a tail.
    save_range(r, 15, 2010, 7990)
}

fn prepare(id: &str, revision: u64) -> Request {
    Request::PrepareExport {
        take_id: id.to_owned(),
        expected_revision: revision,
    }
}

fn token(r: &Rig, id: &str, revision: u64) -> String {
    let reply = step(r, prepare(id, revision));
    let Reply::ExportPrepared { release_token, .. } = reply else {
        panic!("{reply:?}")
    };
    release_token
}

fn confirm(id: &str, revision: u64, token: &str) -> Request {
    Request::ConfirmExport {
        release_token: token.to_owned(),
        take_id: id.to_owned(),
        expected_revision: revision,
        consent_confirmed: true,
    }
}

fn decode_export(path: &Path, duration: f64, lead: &str, video: &str, audio: &str) {
    use std::process::Command;
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-show_entries",
            "stream=codec_name,nb_read_frames,start_time,duration:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        probe.status.success() && probe.stderr.is_empty(),
        "{probe:?}"
    );
    let info: Value = serde_json::from_slice(&probe.stdout).unwrap();
    eprintln!("ffprobe: {info}");
    let streams = info["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0]["codec_name"], "h264");
    assert_eq!(streams[1]["codec_name"], "aac");
    assert_eq!(streams[0]["nb_read_frames"], video);
    assert_eq!(streams[1]["nb_read_frames"], audio);
    assert_eq!(streams[0]["start_time"], "0.000000");
    assert_eq!(streams[1]["start_time"], lead);
    let actual: f64 = info["format"]["duration"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(actual <= duration && duration - actual <= 0.023);
    for stream in streams {
        let length = stream["duration"].as_str().unwrap().parse::<f64>().unwrap();
        let offset = stream["start_time"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        let micros = |s: f64| (s * 1_000_000.0).round() as u64;
        assert!(
            length > 0.0 && micros(offset) + micros(length) <= micros(duration),
            "{stream}"
        );
    }
    let decode = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        decode.status.success() && decode.stderr.is_empty(),
        "{decode:?}"
    );
    eprintln!("ffmpeg decoded both streams with empty stderr");
}

fn fragments(mut data: &[u8]) -> Vec<&[u8]> {
    let mut result = Vec::new();
    while !data.is_empty() {
        let mut len = super::u32_at(data, 0) as usize;
        if &data[4..8] == b"moof" {
            len += super::u32_at(data, len) as usize;
            result.push(&data[..len]);
        }
        data = &data[len..];
    }
    result
}

#[test]
fn slicer_shortens_from_zero_and_rebases_one_gop_with_v0_clocks() {
    use crate::stitcher::fmp4::slice_codec_copy_fmp4 as slice;
    let tmp = TempDir::new().unwrap();
    let (_r, _, _, hash) = export_source(&tmp);
    let source = fs::read(tmp.path().join(format!("library/objects/{hash}.mp4"))).unwrap();
    let path = tmp.path().join("cut.mp4");
    let prefix = slice(&source, 0, 1000, 6000).unwrap();
    assert_eq!(fragments(&prefix.bytes).len(), 4);
    fs::write(&path, &prefix.bytes).unwrap();
    decode_export(&path, 1.0, "0.005000", "30", "46");

    // Represent the very same saved sample runs with 32-bit decode clocks.
    let pairs = fragments(&source);
    let init = source.len() - pairs.iter().map(|f| f.len()).sum::<usize>();
    let mut v0 = source[..init].to_vec();
    for fragment in pairs {
        let mut f = fragment.to_vec();
        let name = |kind: &[u8; 4]| fragment.windows(4).position(|s| s == kind).unwrap();
        let tfdt = name(b"tfdt");
        assert_eq!(&f[tfdt + 4..tfdt + 12], &[1, 0, 0, 0, 0, 0, 0, 0]);
        for pos in [0, name(b"traf") - 4, tfdt - 4, name(b"trun") + 12] {
            let value = super::u32_at(fragment, pos) - 4;
            f[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
        }
        f.drain(tfdt + 4..tfdt + 8);
        v0.extend(f);
    }
    let single = slice(&v0, 1000, 1500, 6000).unwrap();
    let selected = fragments(&single.bytes);
    assert_eq!(selected.len(), 2);
    for f in selected {
        let traf = super::mp4_box(super::mp4_box(f, b"moof"), b"traf");
        assert_eq!(super::mp4_box(traf, b"tfdt"), &[0; 8]);
    }
    fs::write(&path, &single.bytes).unwrap();
    decode_export(&path, 0.5, "0.008000", "15", "23");
}

#[test]
fn codec_copy_rejects_malformed_pairs_and_unsnapped_ranges() {
    use crate::stitcher::fmp4::slice_codec_copy_fmp4 as slice;
    let tmp = TempDir::new().unwrap();
    let (_r, _, _, hash) = export_source(&tmp);
    let bytes = fs::read(tmp.path().join(format!("library/objects/{hash}.mp4"))).unwrap();
    for (start, end) in [
        (100, 5000),
        (0, 4999),
        (5000, 5000),
        (5000, 1000),
        (1000, u64::MAX),
    ] {
        assert!(slice(&bytes, start, end, 6000).is_err());
    }
    for end in [0, 1, 8, 40, bytes.len() - 1] {
        assert!(slice(&bytes[..end], 0, 6000, 6000).is_err());
    }
    // The untrimmed fast path and cuts must validate even discarded fragments.
    for name in [b"mehd", b"tfhd", b"tfdt", b"trun", b"mfhd"] {
        let mut malformed = bytes.clone();
        let pos = bytes.windows(4).position(|s| s == name).unwrap();
        malformed[pos + 8..pos + 12].fill(0xff);
        assert!(slice(&malformed, 0, 6000, 6000).is_err());
        assert!(slice(&malformed, 1000, 5000, 6000).is_err());
    }
}

#[test]
fn codec_copy_release_decodes_and_survives_restart_without_changing_save_or_trim() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("library");
    let exports = tmp.path().join("exports");
    let (r, id, op, hash) = export_source(&tmp);
    let paths = [
        root.join(format!("objects/{hash}.mp4")),
        root.join(format!("takes/{id}.json")),
        root.join(format!("ops/{op}.json")),
    ];
    let hashes = || {
        paths
            .each_ref()
            .map(|p| Sha256::digest(fs::read(p).unwrap()))
    };
    let before = hashes();
    let source = fs::read(&paths[0]).unwrap();
    assert_eq!(format!("{:x}", before[0]), hash);
    assert!(!exports.exists());
    let Reply::ExportPrepared {
        release_token,
        suggested_filename,
        original_duration_ms: 6000,
        duration_ms: 6000,
        trimmed: false,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!()
    };
    for dir in [&exports, &root.join("releases")] {
        assert_eq!(
            fs::metadata(dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert_eq!(takes(&r)[0].release_count, 0);
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);
    let request = confirm(&id, 0, &release_token);
    let reply = step(&r, request.clone());
    let Reply::Exported {
        filename,
        take,
        exported_duration_ms: 6000,
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(take.release_count, 1);
    assert!(take.release_authorized);
    assert_eq!(step(&r, request), Code::StaleRelease.reject());
    assert_eq!(filename, suggested_filename);
    let full = exports.join(&filename);
    assert_eq!(fs::read(&full).unwrap(), source);
    decode_export(&full, 6.0, "0.005000", "180", "281");
    let sidecar = root.join(format!("trims/{id}.json"));
    assert!(!sidecar.exists());
    assert!(matches!(
        step(&r, trim(&id, 0, 1000, 5000)),
        Reply::Trimmed { .. }
    ));
    let saved_trim = fs::read(&sidecar).unwrap();
    let Reply::ExportPrepared {
        release_token,
        trim_revision: 1,
        trim_start_ms: 1000,
        trim_end_ms: 5000,
        duration_ms: 4000,
        trimmed: true,
        ..
    } = step(&r, prepare(&id, 1))
    else {
        panic!()
    };
    let reply = step(&r, confirm(&id, 1, &release_token));
    let Reply::Exported {
        release_id,
        take,
        filename: cut,
        exported_bytes,
        exported_duration_ms: 4000,
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(cut, filename.replace(".mp4", "-2.mp4"));
    assert_eq!(take.release_count, 2);
    let trimmed = exports.join(cut);
    decode_export(&trimmed, 4.0, "0.008000", "120", "187");
    let data = fs::read(&trimmed).unwrap();
    assert_eq!(data.len() as u64, exported_bytes);
    let originals = fragments(&source);
    let selected = fragments(&data);
    assert_eq!(selected.len(), 16);
    let mut clocks = [0; 2];
    for (n, fragment) in selected.iter().enumerate() {
        let original = super::mp4_box(originals[n + 4], b"mdat");
        let original = if n == selected.len() - 1 {
            // The final 6997..7019 ms AAC packet crosses the 7000 ms cut.
            let traf = super::mp4_box(super::mp4_box(originals[n + 4], b"moof"), b"traf");
            let run = super::mp4_box(traf, b"trun");
            let dropped = super::u32_at(run, run.len() - 8) as usize;
            &original[..original.len() - dropped]
        } else {
            original
        };
        let track = [wire::Track::V, wire::Track::A][n % 2];
        let (start, end) = super::inspect(fragment, track, (n + 1) as u32, original);
        assert_eq!(start, clocks[n % 2]);
        clocks[n % 2] = end;
    }
    assert_eq!(clocks, [4000 * 90, (3997 - 8) * 48]);
    let mvex = super::mp4_box(super::mp4_box(&data, b"moov"), b"mvex");
    assert_eq!(
        &super::mp4_box(mvex, b"mehd")[4..],
        &360000u64.to_be_bytes()
    );
    let receipt = fs::read(root.join(format!("releases/{release_id}.json"))).unwrap();
    let receipt: Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(
        receipt["exported_sha256"],
        format!("{:x}", Sha256::digest(&data))
    );
    assert_eq!(receipt["consent_confirmed"], true);
    assert_eq!(fs::read(&full).unwrap(), source);
    assert_eq!(hashes(), before);
    assert_eq!(fs::read(&sidecar).unwrap(), saved_trim);
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 2);
    assert_eq!(fs::read_dir(root.join("releases")).unwrap().count(), 2);
    drop(r);
    // Malformed, mismatched and unconfirmed receipts must not inflate counts.
    let fake = |s: &str| root.join(format!("releases/{}.json", s.repeat(32)));
    fs::write(fake("a"), "{}").unwrap();
    fs::write(fake("b"), receipt.to_string()).unwrap();
    let mut damaged = receipt;
    damaged["release_id"] = json!("c".repeat(32));
    damaged["consent_confirmed"] = json!(false);
    fs::write(fake("c"), damaged.to_string()).unwrap();
    let store = Store::open_fixture(&root).unwrap();
    assert_eq!(store.review_take(&id).unwrap().0, take);
    assert_eq!(store.list_takes(|| true).unwrap(), vec![take]);
}

#[test]
fn consent_is_single_use_expiring_and_bound_to_the_selected_trim() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let pending = || token(&r, &id, 0);
    let stale = Code::StaleRelease.reject();
    let mut refused = confirm(&id, 0, &pending());
    if let Request::ConfirmExport {
        consent_confirmed, ..
    } = &mut refused
    {
        *consent_confirmed = false;
    }
    assert_eq!(step(&r, refused), Code::ConsentRequired.reject());
    assert_eq!(step(&r, confirm(&id, 1, &pending())), stale);
    assert_eq!(step(&r, confirm(&"a".repeat(32), 0, &pending())), stale);
    let old = pending();
    pending();
    assert_eq!(step(&r, confirm(&id, 0, &old)), stale);
    let expired = pending();
    r.pilot.review.expire_release();
    assert_eq!(step(&r, confirm(&id, 0, &expired)), stale);
    for request in [Request::CloseMedia {}, Request::CancelExport {}] {
        let t = pending();
        let calls = [
            r.pilot.review.admit(&Request::List {}).unwrap(),
            r.pilot.review.admit(&Request::List {}).unwrap(),
        ];
        assert_eq!(step(&r, prepare(&id, 0)), Code::Busy.reject());
        assert!(matches!(
            r.pilot.review_step(request, mirror),
            Reply::Closed {} | Reply::ExportCancelled {}
        ));
        drop(calls);
        assert_eq!(step(&r, confirm(&id, 0, &t)), stale);
    }
    let t = pending();
    assert!(matches!(
        step(&r, trim(&id, 0, 1000, 5000)),
        Reply::Trimmed { .. }
    ));
    assert_eq!(step(&r, confirm(&id, 0, &t)), stale);
    assert_eq!(step(&r, prepare(&id, 0)), Code::StaleRevision.reject());
    let t = token(&r, &id, 1);
    assert!(matches!(step(&r, reset(&id, 1)), Reply::Trimmed { .. }));
    assert_eq!(step(&r, confirm(&id, 1, &t)), stale);
    assert_eq!(takes(&r)[0].release_count, 0);
    assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 0);
}

#[test]
fn export_publication_is_fenced_against_revocation_during_disk_work() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let make = || confirm(&id, 0, &token(&r, &id, 0));
    let request = make();
    assert_eq!(
        r.pilot.review_step(request.clone(), mirror),
        Code::MirroredDisplay.reject()
    );
    assert_eq!(step(&r, request), Code::StaleRelease.reject());
    let request = make();
    let wire::Reply::Snapshot { target, .. } = r.stage_start(12000) else {
        panic!()
    };
    r.stage_step(wire::Request::Stop { target });
    assert_eq!(step(&r, request), Code::StaleRelease.reject());
    // Even a short-lived visible entry that disappeared before the callback
    // would have been observable to an export-folder watcher.
    use std::io::{ErrorKind, Read};
    use std::os::fd::{AsRawFd, FromRawFd};
    let path =
        std::ffi::CString::new(tmp.path().join("exports").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: take ownership of a fresh descriptor only on success, and keep
    // the descriptor and path alive for the duration of inotify_add_watch.
    let mut events = unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        assert!(fd >= 0);
        let file = fs::File::from_raw_fd(fd);
        assert!(
            libc::inotify_add_watch(
                file.as_raw_fd(),
                path.as_ptr(),
                libc::IN_CREATE | libc::IN_MOVED_TO
            ) >= 0
        );
        file
    };
    for reason in [Code::StaleRelease, Code::MirroredDisplay, Code::Denied] {
        let calls = Cell::new(0);
        let reply = r.pilot.review_step(make(), || {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                // Inspect the fully staged export immediately before the fence,
                // not just after Drop had a chance to unlink a visible file.
                assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 0);
                assert_eq!(
                    fs::read_dir(tmp.path().join("library/releases"))
                        .unwrap()
                        .count(),
                    1
                );
                match reason {
                    Code::StaleRelease => assert_eq!(
                        step(&r, Request::CancelExport {}),
                        Reply::ExportCancelled {}
                    ),
                    Code::MirroredDisplay => return mirror(),
                    _ => r.pilot.detach(),
                }
            }
            caller()
        });
        assert_eq!(reply, reason.reject());
        assert_eq!(
            events.read(&mut [0; 4096]).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 0);
        assert_eq!(
            fs::read_dir(tmp.path().join("library/releases"))
                .unwrap()
                .count(),
            0
        );
    }
}

#[test]
fn invalid_export_folder_does_not_disable_save_or_review() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("library");
    let (r, id, ..) = saved(&root);
    let Reply::Rejected { code, message } = step(&r, prepare(&id, 0)) else {
        panic!("no export folder")
    };
    assert_eq!(code, Code::ExportUnavailable);
    assert!(message.contains("export folder"), "{message}");
    drop(r);
    let alias = tmp.path().join("alias");
    symlink(tmp.path(), &alias).unwrap();
    let public = tmp.path().join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
    for destination in [
        alias.join("copies"),
        public,
        root.join("objects"),
        tmp.path().join("x/../copies"),
        "relative".into(),
    ] {
        let r = export_rig(&root, &destination);
        assert_eq!(takes(&r).len(), 1);
        grant(&r, &id);
        assert!(matches!(
            step(&r, prepare(&id, 0)),
            Reply::Rejected {
                code: Code::ExportUnavailable,
                ..
            }
        ));
    }
    assert!(!tmp.path().join("copies").exists());
}

#[test]
fn late_prepare_and_superseded_confirm_cannot_replace_or_consume_new_consent() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let old = token(&r, &id, 0);
    let request = prepare(&id, 0);
    let late = r.pilot.review.admit(&request).unwrap();
    assert_eq!(
        step(&r, Request::CancelExport {}),
        Reply::ExportCancelled {}
    );
    let current = token(&r, &id, 0);
    assert_eq!(
        r.pilot.dispatch_review(late, request, caller),
        Code::StaleRelease.reject()
    );
    assert_eq!(step(&r, confirm(&id, 0, &old)), Code::StaleRelease.reject());
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.fail_next_sync.lock().unwrap() = Some("releases");
    let request = confirm(&id, 0, &current);
    assert_eq!(step(&r, request.clone()), Code::ExportUncertain.reject());
    assert_eq!(step(&r, request), Code::StaleRelease.reject());
    // A later successful receipt-directory sync recovers the already released
    // file. It must never cause a second publication or an earlier overwrite.
    assert_eq!(takes(&r)[0].release_count, 1);
    assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 1);
}

#[test]
fn save_and_private_review_do_not_initialize_an_optional_destination() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    grant(&r, &id);
    assert_eq!(takes(&r)[0].release_count, 0);
    assert!(!exports.exists());
    drop(r);
    let r = export_rig(&tmp.path().join("library"), &exports);
    grant(&r, &id);
    assert!(!exports.exists());
    token(&r, &id, 0);
    assert!(exports.is_dir());
}

#[test]
fn consent_rejects_valid_equal_length_replacement_footage() {
    let tmp = TempDir::new().unwrap();
    let (r, id, _, hash) = export_source(&tmp);
    let playback = grant(&r, &id);
    let request = confirm(&id, 0, &token(&r, &id, 0));
    let root = tmp.path().join("library");
    let mut source = fs::read(root.join(format!("objects/{hash}.mp4"))).unwrap();
    // Swap a real AAC access unit for a different one with identical byte size.
    let first = &super::sample(&[0xaf, 1])[2..];
    let mut rest = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
    let alternate = loop {
        let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
        let packet = &rest[11..11 + len];
        if packet.starts_with(&[0xaf, 1]) && len == first.len() + 2 && &packet[2..] != first {
            break &packet[2..];
        }
        rest = &rest[15 + len..];
    };
    let pos = source
        .windows(first.len())
        .position(|w| w == first)
        .unwrap();
    source[pos..pos + first.len()].copy_from_slice(alternate);
    let digest = format!("{:x}", Sha256::digest(&source));
    let path = root.join(format!("objects/{digest}.mp4"));
    fs::write(&path, &source).unwrap();
    decode_export(&path, 6.0, "0.005000", "180", "281");
    let manifest = root.join(format!("takes/{id}.json"));
    let before = takes(&r);
    fs::write(
        &manifest,
        fs::read_to_string(&manifest)
            .unwrap()
            .replace(&hash, &digest),
    )
    .unwrap();
    assert_eq!(takes(&r), before);
    assert_eq!(step(&r, request), Code::StaleRelease.reject());
    // Preparing afresh must not authorize a different object from the one
    // already opened for playback, even if every visible field still matches.
    assert_eq!(step(&r, prepare(&id, 0)), Code::StaleRelease.reject());
    assert_eq!(
        r.pilot.serve_review(&playback, caller),
        Err(MediaError::Denied)
    );
    grant(&r, &id);
    token(&r, &id, 0);
    assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root.join("releases")).unwrap().count(), 0);
}

#[test]
fn failed_intent_sync_cannot_publish_or_count_a_later_copy_twice() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let root = tmp.path().join("library");
    let exports = tmp.path().join("exports");
    *store.fail_next_sync.lock().unwrap() = Some("intent");
    let confirm_again = || step(&r, confirm(&id, 0, &token(&r, &id, 0)));
    assert_eq!(confirm_again(), Code::StorageError.reject());
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);
    assert_eq!(fs::read_dir(root.join("releases")).unwrap().count(), 0);
    assert!(matches!(confirm_again(), Reply::Exported { .. }));
    drop(r);
    let store = Store::export_fixture(&root, &exports).unwrap();
    assert_eq!(store.review_take(&id).unwrap().0.release_count, 1);
}

#[test]
fn restart_reconciles_only_matching_published_copies_once() {
    for outcome in ["published", "absent", "mismatch"] {
        let tmp = TempDir::new().unwrap();
        let (r, id, _, hash) = export_source(&tmp);
        let root = tmp.path().join("library");
        let exports = tmp.path().join("exports");
        let releases = root.join("releases");
        let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
        *store.after_export_link.lock().unwrap() =
            Some(Box::new(|| Err(std::io::Error::other("crash after link"))));
        let reply = step(&r, confirm(&id, 0, &token(&r, &id, 0)));
        assert_eq!(reply, Code::ExportUncertain.reject());
        drop(r);
        let pending = fs::read_dir(&releases)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let intent: Value = serde_json::from_slice(&fs::read(&pending).unwrap()).unwrap();
        let release_id = intent["release_id"].as_str().unwrap();
        let committed = releases.join(format!("{release_id}.json"));
        assert_eq!(pending, releases.join(format!("{release_id}.pending.json")));
        assert!(!committed.exists());
        assert_eq!(intent["object_sha256"], hash);
        assert!(intent["created_at_utc"].is_string());
        let published = exports.join(intent["filename"].as_str().unwrap());
        assert!(published.is_file());
        if outcome == "published" {
            use std::os::unix::fs::MetadataExt;
            let meta = fs::metadata(&exports).unwrap();
            assert_eq!(intent["destination"]["export_dir_path"], json!(exports));
            assert_eq!(intent["destination"]["dev"], meta.dev());
            assert_eq!(intent["destination"]["ino"], meta.ino());
            let original = fs::read(&pending).unwrap();
            let other = tmp.path().join("other");
            let offline = tmp.path().join("offline");
            fs::rename(&exports, &offline).unwrap();
            for path in [&other, &exports] {
                let store = Store::export_fixture(&root, path).unwrap();
                assert_eq!(store.review_take(&id).unwrap().0.release_count, 0);
                assert!(!path.exists());
                assert_eq!(fs::read(&pending).unwrap(), original);
            }
            // A mount point can still exist while the original disk is absent.
            fs::create_dir(&exports).unwrap();
            fs::set_permissions(&exports, fs::Permissions::from_mode(0o700)).unwrap();
            drop(Store::export_fixture(&root, &exports).unwrap());
            assert_eq!(fs::read(&pending).unwrap(), original);
            fs::remove_dir(&exports).unwrap();
            fs::rename(&offline, &exports).unwrap();
        }
        if outcome == "absent" {
            fs::remove_file(&published).unwrap();
        }
        if outcome == "mismatch" {
            let mut bytes = fs::read(&published).unwrap();
            bytes[0] ^= 1;
            fs::write(&published, bytes).unwrap();
        }
        for _ in 0..2 {
            let store = Store::export_fixture(&root, &exports).unwrap();
            assert_eq!(committed.exists(), outcome == "published");
            assert_eq!(pending.exists(), outcome == "mismatch");
            let take = store.review_take(&id).unwrap().0;
            assert_eq!(take.release_count, u32::from(outcome == "published"));
            assert_eq!(take.release_authorized, outcome == "published");
        }
    }
}

#[test]
fn cancellation_after_link_cannot_claim_to_have_withdrawn_the_copy() {
    use std::sync::mpsc::sync_channel;
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let request = confirm(&id, 0, &token(&r, &id, 0));
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let (linked, wait) = sync_channel(0);
    let (finish, resume) = sync_channel(0);
    *store.after_export_link.lock().unwrap() = Some(Box::new(move || {
        linked.send(()).unwrap();
        resume.recv().unwrap();
        Ok(())
    }));
    std::thread::scope(|scope| {
        let confirm = scope.spawn(|| step(&r, request));
        wait.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        let busy = r.pilot.review.admit(&Request::List {}).unwrap();
        let reply = r.pilot.review_step(Request::CancelExport {}, mirror);
        finish.send(()).unwrap();
        drop(busy);
        assert_eq!(
            reply,
            Reply::Rejected {
                code: Code::StaleRelease,
                message: "The exported copy was already written and cannot be cancelled.".into(),
            }
        );
        assert!(matches!(confirm.join().unwrap(), Reply::Exported { .. }));
    });
    assert_eq!(takes(&r)[0].release_count, 1);
}

#[test]
fn private_stage_fallback_is_invisible_until_authorized_and_cleaned_at_restart() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    store
        .force_private_staging
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let exports = tmp.path().join("exports");
    let root = tmp.path().join("library");
    let staging = root.join("staging");
    assert_eq!(
        fs::metadata(&staging).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let request = confirm(&id, 0, &token(&r, &id, 0));
    let reply = r.pilot.review_step(request, || {
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);
        if fs::read_dir(&staging).unwrap().count() == 1 {
            assert_eq!(
                step(&r, Request::CancelExport {}),
                Reply::ExportCancelled {}
            );
        }
        caller()
    });
    assert_eq!(reply, Code::StaleRelease.reject());
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
    assert!(matches!(
        step(&r, confirm(&id, 0, &token(&r, &id, 0))),
        Reply::Exported { .. }
    ));
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 1);
    drop(r);
    fs::write(staging.join(".export-abandoned.part"), b"private").unwrap();
    let _store = Store::open_fixture(&root).unwrap();
    assert_eq!(fs::read_dir(&staging).unwrap().count(), 0);
}

#[test]
fn cross_device_private_stage_fails_closed_without_export_files() {
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    store.force_private_staging.store(true, Relaxed);
    *store.fail_next_link.lock().unwrap() = Some(std::io::Error::from_raw_os_error(libc::EXDEV));
    let reply = step(&r, confirm(&id, 0, &token(&r, &id, 0)));
    assert_eq!(reply, Code::ExportUnavailable.reject());
    for dir in ["exports", "library/staging", "library/releases"] {
        assert_eq!(
            fs::read_dir(tmp.path().join(dir)).unwrap().count(),
            0,
            "{dir}"
        );
    }
    assert_eq!(takes(&r)[0].release_count, 0);
}

#[test]
fn aborted_intent_with_failed_unlink_reserves_its_filename() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let root = tmp.path().join("library");
    let exports = tmp.path().join("exports");
    *store.fail_next_sync.lock().unwrap() = Some("intent");
    store
        .fail_next_unlink
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let export = || step(&r, confirm(&id, 0, &token(&r, &id, 0)));
    assert_eq!(export(), Code::StorageError.reject());
    let pending = fs::read_dir(root.join("releases"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let intent: Value = serde_json::from_slice(&fs::read(&pending).unwrap()).unwrap();
    let reserved = intent["filename"].as_str().unwrap();
    let Reply::Exported { filename, .. } = export() else {
        panic!("retry failed")
    };
    assert_eq!(
        filename,
        format!("{}-2.mp4", reserved.strip_suffix(".mp4").unwrap())
    );
    assert!(!exports.join(reserved).exists());
    assert!(pending.exists());
    drop(r);
    let store = Store::export_fixture(&root, &exports).unwrap();
    assert_eq!(store.review_take(&id).unwrap().0.release_count, 1);
    assert!(!pending.exists());
}

#[test]
fn unsynced_receipt_survives_a_moved_export_without_double_counting() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.fail_next_sync.lock().unwrap() = Some("releases");
    assert_eq!(
        step(&r, confirm(&id, 0, &token(&r, &id, 0))),
        Code::ExportUncertain.reject()
    );
    let root = tmp.path().join("library");
    let releases = root.join("releases");
    let exports = tmp.path().join("exports");
    assert_eq!(fs::read_dir(&releases).unwrap().count(), 2);
    let copy = fs::read_dir(&exports)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::rename(copy, tmp.path().join("moved.mp4")).unwrap();
    for _ in 0..2 {
        assert_eq!(takes(&r)[0].release_count, 1);
        assert_eq!(fs::read_dir(&releases).unwrap().count(), 1);
    }
    drop(r);
    let store = Store::export_fixture(&root, &exports).unwrap();
    assert_eq!(store.review_take(&id).unwrap().0.release_count, 1);
}

#[test]
fn cancel_at_final_authority_probe_reports_already_written() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let request = confirm(&id, 0, &token(&r, &id, 0));
    let probed = Cell::new(false);
    let reply = r.pilot.review_step(request, || {
        if fs::read_dir(tmp.path().join("exports"))
            .unwrap()
            .next()
            .is_some()
        {
            probed.set(true);
            assert!(matches!(
                step(&r, Request::CancelExport {}),
                Reply::Rejected {
                    code: Code::StaleRelease,
                    ..
                }
            ));
        }
        caller()
    });
    assert!(probed.get());
    assert!(matches!(reply, Reply::Exported { .. }));
    assert_eq!(
        step(&r, Request::CancelExport {}),
        Reply::ExportCancelled {}
    );
}

#[test]
fn panic_during_finish_releases_the_finalizing_guard() {
    let tmp = TempDir::new().unwrap();
    let (r, id, ..) = export_source(&tmp);
    let request = confirm(&id, 0, &token(&r, &id, 0));
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.after_export_link.lock().unwrap() =
        Some(Box::new(|| panic!("injected panic during finish")));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(&r, request)));
    assert!(result.is_err());
    assert_eq!(
        step(&r, Request::CancelExport {}),
        Reply::ExportCancelled {}
    );
}

fn saved_live_with(
    r: Rig,
    frames: u64,
    start: u64,
    end: u64,
) -> (Rig, super::Program, String, String, String) {
    let (src, target, plan) = r.program(frames);
    let save = intent(&target, plan.plan_id, start, end);
    let save_wire::Reply::Saved {
        take_id,
        operation_id,
        object_sha256,
        ..
    } = r
        .pilot
        .save_step(save_wire::Request::Save(save), &VerifiedBinding::stage())
    else {
        panic!("fixture Save failed")
    };
    assert!(matches!(
        r.stage_step(wire::Request::Stop { target }),
        wire::Reply::Stopped { .. }
    ));
    (r, src, take_id, operation_id, object_sha256)
}

fn saved_live(path: &Path, frames: u64) -> (Rig, super::Program, String, String, String) {
    saved_live_with(rig(path), frames, 3021, 8912)
}

fn saved_live_export(tmp: &TempDir, frames: u64) -> (Rig, super::Program, String, String, String) {
    let r = export_rig(&tmp.path().join("library"), &tmp.path().join("exports"));
    saved_live_with(r, frames, 2010, 7990)
}

fn feed_state(r: &Rig) -> (u64, u64, u64, u64) {
    let view = r.pilot.feed.view().unwrap();
    let edge = view.edge().expect("live feed edge").0;
    let last_seq = view.snapshot().unwrap().last().expect("sealed GOP").row.seq;
    (view.generation(), view.publisher_epoch(), edge, last_seq)
}

fn review_thumb_tile(
    r: &Rig,
    take_id: &str,
    gop: u32,
    size: crate::delay::take_thumb_wire::ThumbSize,
    binding: impl Fn() -> Option<VerifiedBinding>,
) -> Result<Vec<u8>, Code> {
    let (ticket, epoch) = r.pilot.review.admit_thumb(&r.pilot.review_thumb_permit)?;
    r.pilot.with_thumbs(binding(), &ticket, epoch, |_| ())?;
    let store = r
        .pilot
        .saves
        .library()
        .ok_or(Code::NotReady)?
        .as_ref()
        .map_err(|_| Code::Denied)?;
    let (sha256, duration_ms, gops) = store.thumb_index(take_id).map_err(|_| Code::StorageError)?;
    let &(start_ms, end_ms) = gops.get(gop as usize).ok_or(Code::NotFound)?;
    let (_, bytes) = store
        .read_take_object_range(take_id, &sha256, None)
        .map_err(|_| Code::StorageError)?;
    let keyframes =
        crate::stitcher::fmp4::paired_keyframes(&bytes, duration_ms).ok_or(Code::StorageError)?;
    let frame = keyframes
        .frames
        .get(gop as usize)
        .ok_or(Code::StorageError)?;
    let (width, height) = size.dimensions();
    #[cfg(feature = "media-craft")]
    let decoded =
        crate::delay::thumb::decode_saved(keyframes.avcc, frame.idr, width, height, || {
            if !r.pilot.review.is_current(&ticket) {
                Err(403)
            } else if !r.pilot.review.is_thumb_current(&ticket, epoch) {
                Err(503)
            } else {
                Ok(())
            }
        })
        .map_err(|status| match status {
            403 => Code::Denied,
            503 => Code::Busy,
            _ => Code::StorageError,
        })?;
    #[cfg(not(feature = "media-craft"))]
    let decoded = {
        let _ = (frame, width, height);
        vec![0xff, 0xd8, 0xff, 0xd9]
    };
    let key = crate::delay::take_thumb::CacheKey { sha256, gop, size };
    let jpeg: std::sync::Arc<[u8]> = std::sync::Arc::from(decoded.clone());
    r.pilot.with_thumbs(binding(), &ticket, epoch, |cache| {
        cache.insert(key, start_ms, end_ms, jpeg);
    })?;
    Ok(decoded)
}

fn review_meta_write(
    r: &Rig,
    take_id: &str,
    expected_revision: u64,
    body: crate::delay::meta_wire::MetaBody,
    binding: impl Fn() -> Option<VerifiedBinding>,
) -> Result<crate::delay::meta_wire::TakeMetaDto, Code> {
    let ticket = r.pilot.review.admit_observer(&r.pilot.meta_permit)?;
    r.pilot.with_private_output(binding(), &ticket, || ())?;
    let store = r
        .pilot
        .saves
        .library()
        .ok_or(Code::NotReady)?
        .as_ref()
        .map_err(|_| Code::Denied)?;
    let pending = store
        .prepare_meta(take_id, expected_revision, body)
        .map_err(|_| Code::StorageError)?;
    let meta = r
        .pilot
        .with_private_output(binding(), &ticket, || pending.publish())?
        .map_err(|_| Code::StorageError)?;
    store.sync_meta().map_err(|_| Code::StorageError)?;
    r.pilot.with_private_output(binding(), &ticket, || meta)
}

#[test]
fn review_runs_while_ingest_publishes_and_reader_is_idle() {
    use crate::delay::meta_wire::{KeepStatus, MetaBody};
    use crate::delay::take_thumb_wire::ThumbSize;

    let tmp = TempDir::new().unwrap();
    let (r, mut src, take, _op, hash) = saved_live(tmp.path(), 15);
    assert!(!r.pilot.held());
    let expected_bytes = fs::read(tmp.path().join(format!("objects/{hash}.mp4"))).unwrap();

    let (gen0, pub_epoch0, mut prev_edge, mut prev_seq) = feed_state(&r);
    let mut seal_and_assert = |src: &mut super::Program, until_ms: u64| {
        src.until(until_ms);
        let (gen, pub_epoch, edge, seq) = feed_state(&r);
        assert_eq!(gen, gen0);
        assert_eq!(pub_epoch, pub_epoch0);
        assert!(
            edge > prev_edge,
            "edge did not advance: {edge} <= {prev_edge}"
        );
        assert!(seq > prev_seq, "seq did not advance: {seq} <= {prev_seq}");
        prev_edge = edge;
        prev_seq = seq;
    };

    seal_and_assert(&mut src, 25_000);
    let listed = takes(&r);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].take_id, take);

    seal_and_assert(&mut src, 26_000);
    let get = grant(&r, &take);

    seal_and_assert(&mut src, 27_000);
    let (total, served) = r.pilot.serve_review(&get, caller).unwrap();
    assert_eq!(total, expected_bytes.len() as u64);
    assert_eq!(served, expected_bytes);

    seal_and_assert(&mut src, 28_000);
    let jpeg = review_thumb_tile(&r, &take, 0, ThumbSize::Tile, caller).unwrap();
    #[cfg(feature = "media-craft")]
    assert!(crate::delay::thumb::valid_jpeg_sized(&jpeg, 192, 108));
    assert_eq!(r.pilot.review.thumb_usage(), (1, jpeg.len()));

    seal_and_assert(&mut src, 29_000);
    let body = MetaBody {
        keep_status: KeepStatus::Good,
        title: "Live ingest review".into(),
        note: "Annotated while ring stays warm".into(),
        tags: vec!["warm-ring".into()],
        markers: vec![],
    };
    let saved_meta = review_meta_write(&r, &take, 0, body, caller).unwrap();
    assert_eq!(saved_meta.meta_revision, 1);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    assert_eq!(store.take_meta(&take).unwrap(), Some(saved_meta));

    seal_and_assert(&mut src, 30_000);
    assert!(r.pilot.serve_review(&get, caller).is_ok());
    assert!(!r.pilot.held());
}

#[test]
fn warm_return_is_ready_on_first_tick() {
    use crate::delay::meta_wire::{KeepStatus, MetaBody};
    use crate::delay::take_thumb_wire::ThumbSize;

    for (frames, delay_ms, review_edges) in [
        (
            15u64,
            12_000u64,
            [25_000u64, 26_000, 27_000, 28_000, 29_000],
        ),
        (
            30u64,
            45_000u64,
            [35_000u64, 42_000, 48_000, 54_000, 58_000],
        ),
    ] {
        let tmp = TempDir::new().unwrap();
        let (r, mut src, take, ..) = saved_live(tmp.path(), frames);
        let (gen0, pub_epoch0, _, _) = feed_state(&r);

        src.until(review_edges[0]);
        assert_eq!(takes(&r).len(), 1);
        src.until(review_edges[1]);
        let get = grant(&r, &take);
        src.until(review_edges[2]);
        assert!(r.pilot.serve_review(&get, caller).is_ok());
        src.until(review_edges[3]);
        review_thumb_tile(&r, &take, 0, ThumbSize::Tile, caller).unwrap();
        assert_eq!(r.pilot.review.thumb_usage().0, 1);
        src.until(review_edges[4]);
        let body = MetaBody {
            keep_status: KeepStatus::Good,
            title: "Warm return".into(),
            ..Default::default()
        };
        assert_eq!(
            review_meta_write(&r, &take, 0, body, caller)
                .unwrap()
                .meta_revision,
            1
        );

        let reply = r.stage_start(delay_ms);
        assert!(
            matches!(
                reply,
                wire::Reply::Snapshot {
                    mode: wire::Mode::Stage,
                    configured_delay_ms,
                    buffer_sufficient: true,
                    state: wire::State::Ready { .. },
                    ..
                } if configured_delay_ms == delay_ms
            ),
            "expected immediate State::Ready for delay {delay_ms}ms, got {reply:?}"
        );
        assert!(r.pilot.held());
        assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
        assert_eq!(r.pilot.review.thumb_usage(), (0, 0));

        let (gen1, pub_epoch1, ..) = feed_state(&r);
        assert_eq!(gen1, gen0);
        assert_eq!(pub_epoch1, pub_epoch0);
    }
}

#[test]
fn mirror_during_review_revokes_without_touching_ingest() {
    use crate::delay::take_thumb_wire::ThumbSize;

    let tmp = TempDir::new().unwrap();
    let (r, mut src, take, ..) = saved_live_export(&tmp, 15);
    let (gen0, pub_epoch0, edge0, seq0) = feed_state(&r);

    src.until(25_000);
    let get = grant(&r, &take);
    review_thumb_tile(&r, &take, 0, ThumbSize::Tile, caller).unwrap();
    assert_eq!(r.pilot.review.thumb_usage().0, 1);
    let release_token = token(&r, &take, 0);
    assert!(r.pilot.serve_review(&get, caller).is_ok());

    assert!(matches!(
        r.pilot.review_step(Request::Describe {}, mirror),
        Reply::Blocked {
            code: BlockCode::MirroredDisplay,
            ..
        }
    ));
    assert_eq!(
        r.pilot.review_step(Request::List {}, mirror),
        Code::MirroredDisplay.reject()
    );
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    assert_eq!(r.pilot.review.thumb_usage(), (0, 0));
    assert_eq!(
        step(&r, confirm(&take, 0, &release_token)),
        Code::StaleRelease.reject()
    );
    assert_eq!(fs::read_dir(tmp.path().join("exports")).unwrap().count(), 0);

    let (gen_mid, pub_mid, edge_mid, seq_mid) = feed_state(&r);
    assert_eq!(gen_mid, gen0);
    assert_eq!(pub_mid, pub_epoch0);
    assert!(edge_mid > edge0);
    assert!(seq_mid > seq0);

    src.until(27_000);
    let (gen_after, pub_after, edge_after, seq_after) = feed_state(&r);
    assert_eq!(gen_after, gen0);
    assert_eq!(pub_after, pub_epoch0);
    assert!(edge_after > edge_mid);
    assert!(seq_after > seq_mid);

    let _ = super::stage_ready(r.stage_start(12_000));
}

#[test]
fn strict_env_blocks_review_with_ingest_running() {
    use crate::delay::meta_wire::MetaBody;
    use crate::delay::take_thumb_wire::ThumbSize;

    if std::env::var("RETAKEFORGE_DVR_REQUIRE_MIRROR").as_deref() != Ok("1") {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .env("RETAKEFORGE_DVR_REQUIRE_MIRROR", "1")
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }

    let tmp = TempDir::new().unwrap();
    let (r, mut src, take, ..) = saved_live(tmp.path(), 15);
    let (gen0, pub_epoch0, edge0, seq0) = feed_state(&r);

    src.until(25_000);
    assert_blocked(
        &r,
        &take,
        caller,
        BlockCode::MirroredDisplay,
        Code::MirroredDisplay,
    );
    assert_eq!(r.pilot.review_error(caller(), 416), 403);
    assert_eq!(
        review_thumb_tile(&r, &take, 0, ThumbSize::Tile, caller),
        Err(Code::MirroredDisplay)
    );
    assert_eq!(r.pilot.review.thumb_usage(), (0, 0));
    assert_eq!(
        review_meta_write(&r, &take, 0, MetaBody::default(), caller),
        Err(Code::MirroredDisplay)
    );

    src.until(27_000);
    let (gen1, pub_epoch1, edge1, seq1) = feed_state(&r);
    assert_eq!(gen1, gen0);
    assert_eq!(pub_epoch1, pub_epoch0);
    assert!(edge1 > edge0);
    assert!(seq1 > seq0);

    let _ = super::stage_ready(r.stage_start(12_000));
}

#[test]
fn ingest_never_waits_on_review_locks() {
    use crate::delay::meta_wire::{KeepStatus, MetaBody};
    use crate::delay::take_thumb_wire::ThumbSize;
    use std::sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::channel,
    };
    use std::time::{Duration, Instant};

    let tmp = TempDir::new().unwrap();
    let (r, mut src, take, ..) = saved_live(tmp.path(), 15);
    let (gen0, pub_epoch0, mut prev_edge, mut prev_seq) = feed_state(&r);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();

    // Deterministically park an in-flight Review List behind the store receipt
    // publication fence while also exhausting every remaining review permit.
    // Publishing must complete before the blocked List is released.
    std::thread::scope(|scope| {
        let writer = store.hold_receipt_publication();
        let (list_started_tx, list_started_rx) = channel();
        let r_ref = &r;
        let list_thread = scope.spawn(move || {
            let ticket = r_ref.pilot.review.admit(&Request::List {}).unwrap();
            list_started_tx.send(()).unwrap();
            r_ref
                .pilot
                .dispatch_review(ticket, Request::List {}, caller)
        });
        list_started_rx.recv().unwrap();

        let dispatch_hold = r.pilot.review.admit(&Request::List {}).unwrap();
        let heartbeat_hold = r.pilot.review.admit(&Request::Describe {}).unwrap();
        let reads_hold = [
            r.pilot.reserve_review().unwrap(),
            r.pilot.reserve_review().unwrap(),
        ];
        let meta_hold = r.pilot.review.admit_observer(&r.pilot.meta_permit).unwrap();
        let thumb_hold = r
            .pilot
            .review
            .admit_thumb(&r.pilot.review_thumb_permit)
            .unwrap();

        let start = Instant::now();
        src.until(25_000);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(2000),
            "ingest blocked while all review permits were saturated: {elapsed:?}"
        );
        let (gen, pub_epoch, edge, seq) = feed_state(&r);
        assert_eq!(gen, gen0);
        assert_eq!(pub_epoch, pub_epoch0);
        assert!(edge > prev_edge && seq > prev_seq);
        prev_edge = edge;
        prev_seq = seq;

        drop((
            dispatch_hold,
            heartbeat_hold,
            reads_hold,
            meta_hold,
            thumb_hold,
        ));
        drop(writer);
        assert!(matches!(list_thread.join().unwrap(), Reply::Takes { .. }));
    });

    // Run concurrent Review, thumbnail decode, and metadata writes while
    // sealing a burst of GOPs and verify publish latency stays bounded.
    let done = AtomicBool::new(false);
    let started = std::sync::Barrier::new(4);
    let get = grant(&r, &take);
    std::thread::scope(|scope| {
        let review_worker = scope.spawn(|| {
            started.wait();
            let mut ops = 0u32;
            while !done.load(Relaxed) || ops == 0 {
                assert!(matches!(
                    step(&r, Request::Describe {}),
                    Reply::Ready { .. }
                ));
                assert!(matches!(step(&r, Request::List {}), Reply::Takes { .. }));
                assert!(r.pilot.serve_review(&get, caller).is_ok());
                ops += 1;
            }
            assert!(ops > 0);
        });
        let thumb_worker = scope.spawn(|| {
            started.wait();
            let mut decodes = 0u32;
            while !done.load(Relaxed) || decodes == 0 {
                assert!(review_thumb_tile(&r, &take, 0, ThumbSize::Tile, caller).is_ok());
                decodes += 1;
            }
            assert!(decodes > 0);
        });
        let meta_worker = scope.spawn(|| {
            started.wait();
            let mut rev = 0u64;
            while !done.load(Relaxed) || rev == 0 {
                let body = MetaBody {
                    keep_status: KeepStatus::Good,
                    title: format!("Concurrent rev {rev}"),
                    ..Default::default()
                };
                let saved = review_meta_write(&r, &take, rev, body, caller).unwrap();
                rev = saved.meta_revision;
            }
            assert!(rev > 0);
        });

        started.wait();
        let mut max_step = Duration::ZERO;
        let mut cursor = 25_000u64;
        for _ in 0..10 {
            cursor += 500;
            let t0 = Instant::now();
            src.until(cursor);
            max_step = max_step.max(t0.elapsed());
        }
        done.store(true, Relaxed);
        review_worker.join().unwrap();
        thumb_worker.join().unwrap();
        meta_worker.join().unwrap();

        assert!(
            max_step < Duration::from_millis(2000),
            "single GOP publish exceeded bound during concurrent review: {max_step:?}"
        );
    });

    let (gen, pub_epoch, edge, seq) = feed_state(&r);
    assert_eq!(gen, gen0);
    assert_eq!(pub_epoch, pub_epoch0);
    assert!(edge > prev_edge && seq > prev_seq);
}

#[test]
fn read_trimmed_take_slice_works_alongside_live_store_and_decodes_cleanly() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("library");
    let exports = tmp.path().join("exports");
    let (r, id, op, hash) = export_source(&tmp);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let readonly = crate::delay::save_store::ReadOnlyLibrary::open(&root).unwrap();

    let paths = [
        root.join(format!("objects/{hash}.mp4")),
        root.join(format!("takes/{id}.json")),
        root.join(format!("ops/{op}.json")),
    ];
    let hashes = || {
        paths
            .each_ref()
            .map(|p| Sha256::digest(fs::read(p).unwrap()))
    };
    let before = hashes();
    let source = fs::read(&paths[0]).unwrap();
    let budget = crate::stitcher::fmp4::MAX_PAIRED_TAKE_BYTES as usize;

    let untrimmed_live = store.read_trimmed_take_slice(&id, Some(0), budget).unwrap();
    let untrimmed_ro = readonly
        .read_trimmed_take_slice(&id, Some(0), budget)
        .unwrap();
    assert_eq!(untrimmed_live, untrimmed_ro);
    assert_eq!(untrimmed_ro.bytes, source);
    assert_eq!(untrimmed_ro.exported_sha256, hash);
    assert_eq!(untrimmed_ro.exported_duration_ms, 6000);
    assert!(untrimmed_ro.stem.starts_with("retakeforge-"));
    assert!(untrimmed_ro.stem.ends_with(&id[..8]));

    assert!(matches!(
        step(&r, trim(&id, 0, 1000, 5000)),
        Reply::Trimmed { .. }
    ));
    let sidecar = root.join(format!("trims/{id}.json"));
    let saved_trim = fs::read(&sidecar).unwrap();

    assert_eq!(
        readonly.read_trimmed_take_slice(&id, Some(0), budget),
        Err(crate::delay::save_store::ReviewStoreError::StaleRevision)
    );
    let trimmed_live = store.read_trimmed_take_slice(&id, Some(1), budget).unwrap();
    let trimmed_ro = readonly
        .read_trimmed_take_slice(&id, Some(1), budget)
        .unwrap();
    assert_eq!(trimmed_live, trimmed_ro);
    assert_eq!(trimmed_ro.trim_revision, 1);
    assert_eq!(trimmed_ro.trim_start_ms, 1000);
    assert_eq!(trimmed_ro.trim_end_ms, 5000);
    assert_eq!(trimmed_ro.exported_duration_ms, 4000);
    assert_eq!(trimmed_ro.exported_bytes, trimmed_ro.bytes.len() as u64);
    assert_eq!(
        trimmed_ro.exported_sha256,
        format!("{:x}", Sha256::digest(&trimmed_ro.bytes))
    );

    let decoded = tmp.path().join("in-memory-trimmed.mp4");
    fs::write(&decoded, &trimmed_ro.bytes).unwrap();
    decode_export(&decoded, 4.0, "0.008000", "120", "187");

    assert!(!exports.exists());
    assert_eq!(fs::read_dir(root.join("releases")).unwrap().count(), 0);
    assert_eq!(hashes(), before);
    assert_eq!(fs::read(&sidecar).unwrap(), saved_trim);
}

fn lone_tv() -> Option<VerifiedBinding> {
    Some(VerifiedBinding::lone_tv())
}

#[test]
fn a_lone_tv_shows_no_clip_until_the_setting_allows_it() {
    use crate::delay::meta_wire::MetaBody;
    use crate::delay::take_thumb_wire::ThumbSize;

    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let settings = TempDir::new().unwrap();
    r.pilot.tv_clips.load(settings.path());
    let refused = |r: &Rig| {
        assert_blocked(
            r,
            &take,
            lone_tv,
            BlockCode::TvOnlyScreen,
            Code::TvOnlyScreen,
        );
        assert_eq!(
            review_thumb_tile(r, &take, 0, ThumbSize::Tile, lone_tv),
            Err(Code::TvOnlyScreen)
        );
        assert_eq!(
            review_meta_write(r, &take, 0, MetaBody::default(), lone_tv),
            Err(Code::TvOnlyScreen)
        );
    };
    refused(&r);
    // The number of clips is private too.
    let closed = r.pilot.review_step(Request::Describe {}, lone_tv);
    assert!(!serde_json::to_string(&closed)
        .unwrap()
        .contains("saved_count"));
    // The setting is only about a lone TV.
    assert!(matches!(
        step(&r, Request::Describe {}),
        Reply::Ready { saved_count: 1, .. }
    ));

    r.pilot.tv_clips.set(true).unwrap();
    assert!(matches!(
        r.pilot.review_step(Request::Describe {}, lone_tv),
        Reply::Ready {
            saved_count: 1,
            only_tv: true,
            ..
        }
    ));
    let get = grant_on(&r, &take, lone_tv);
    assert!(r.pilot.serve_review(&get, lone_tv).is_ok());

    r.pilot.tv_clips.set(false).unwrap();
    assert_eq!(r.pilot.serve_review(&get, lone_tv), Err(MediaError::Denied));
    refused(&r);
    // Turning it on again does not bring an old permission back.
    r.pilot.tv_clips.set(true).unwrap();
    assert_eq!(r.pilot.serve_review(&get, lone_tv), Err(MediaError::Denied));
}

#[test]
fn sharing_follows_the_setting_on_a_lone_tv() {
    let settings = TempDir::new().unwrap();
    let state = crate::AppState::new_pilot(
        settings.path().to_path_buf(),
        crate::clip_library::ClipFolders::none(),
    )
    .unwrap();
    let setting = &state.pilot.as_ref().unwrap().tv_clips;
    let mut watch = state.remote_share_interlock.subscribe();
    let mut may_share = |screen: Option<VerifiedBinding>| {
        state.refresh_interlock_watch(state.clips_private(screen.as_ref()));
        watch.borrow_and_update().check_maintenance_safe().is_ok()
    };
    assert!(may_share(caller()));
    assert!(!may_share(lone_tv()));
    setting.set(true).unwrap();
    assert!(may_share(lone_tv()));
    assert!(!may_share(mirror()));
    assert!(!may_share(None));
    setting.set(false).unwrap();
    assert!(!may_share(lone_tv()));
}

#[test]
fn a_second_screen_after_the_clips_were_closed_is_an_ordinary_computer() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let settings = TempDir::new().unwrap();
    r.pilot.tv_clips.load(settings.path());
    r.pilot.tv_clips.set(true).unwrap();
    grant_on(&r, &take, lone_tv);
    assert_eq!(
        r.pilot.review_step(Request::CloseMedia {}, lone_tv),
        Reply::Closed {}
    );
    assert!(matches!(
        step(&r, Request::Describe {}),
        Reply::Ready { .. }
    ));
}

#[test]
fn a_second_screen_closes_clips_that_were_open_on_a_lone_tv() {
    let tmp = TempDir::new().unwrap();
    let (r, take, ..) = saved(tmp.path());
    let settings = TempDir::new().unwrap();
    r.pilot.tv_clips.load(settings.path());
    r.pilot.tv_clips.set(true).unwrap();
    let open = |r: &Rig| {
        assert!(matches!(
            r.pilot.review_step(Request::List {}, lone_tv),
            Reply::Takes { .. }
        ));
        let get = grant_on(r, &take, lone_tv);
        assert!(r.pilot.serve_review(&get, lone_tv).is_ok());
        get
    };

    // Extended: the same TV is now one of two screens.
    let get = open(&r);
    assert_eq!(r.pilot.serve_review(&get, caller), Err(MediaError::Denied));
    assert_eq!(r.pilot.serve_review(&get, lone_tv), Err(MediaError::Denied));
    // From here on it is an ordinary computer with two screens. The window is told that this is no
    // longer the lone TV, and closes the list.
    assert!(matches!(
        step(&r, Request::Describe {}),
        Reply::Ready { only_tv: false, .. }
    ));

    // Mirrored: the setting has no say.
    let get = open(&r);
    assert_eq!(r.pilot.serve_review(&get, mirror), Err(MediaError::Denied));
    assert_blocked(
        &r,
        &take,
        mirror,
        BlockCode::MirroredDisplay,
        Code::MirroredDisplay,
    );
    assert_eq!(r.pilot.serve_review(&get, lone_tv), Err(MediaError::Denied));
}

#[test]
fn broken_clips_stay_listed_without_hiding_healthy_clips_or_changing_disk() {
    let cases = [
        ("missing", ClipProblem::Missing),
        ("truncated", ClipProblem::Damaged),
        ("unreadable", ClipProblem::Unreadable),
    ];
    for (case, expected_problem) in cases {
        let tmp = TempDir::new().unwrap();
        let (r, victim_id, _, victim_sha) = save_range(rig(tmp.path()), 15, 1000, 5000);
        let (r, healthy_id, _, healthy_sha) = save_range(r, 15, 3000, 8000);
        assert_ne!(victim_sha, healthy_sha);
        drop(r);

        let victim_obj = tmp.path().join(format!("objects/{victim_sha}.mp4"));
        let victim_manifest = tmp.path().join(format!("takes/{victim_id}.json"));
        let manifest_before = fs::read(&victim_manifest).unwrap();
        let healthy_obj = tmp.path().join(format!("objects/{healthy_sha}.mp4"));
        let healthy_before = fs::read(&healthy_obj).unwrap();

        match case {
            "missing" => fs::remove_file(&victim_obj).unwrap(),
            "truncated" => {
                let bytes = fs::read(&victim_obj).unwrap();
                fs::write(&victim_obj, &bytes[..bytes.len() / 2]).unwrap();
            }
            "unreadable" => {
                fs::set_permissions(&victim_obj, fs::Permissions::from_mode(0o000)).unwrap();
            }
            _ => unreachable!(),
        }

        let r = rig(tmp.path());
        let Reply::Ready { saved_count, .. } = step(&r, Request::Describe {}) else {
            panic!("{case}: describe did not return Ready");
        };
        assert_eq!(saved_count, 2, "{case}: start count should stay 2");

        let Reply::Takes { takes, broken } = step(&r, Request::List {}) else {
            panic!("{case}: list should not fail when one clip is {case}");
        };
        assert_eq!(takes.len(), 1, "{case}: healthy clip must stay listed");
        assert_eq!(takes[0].take_id, healthy_id);
        assert_eq!(broken.len(), 1, "{case}: broken clip must be reported");
        assert_eq!(broken[0].take_id, victim_id);
        assert_eq!(broken[0].problem, expected_problem);
        assert!(broken[0].created_at_utc.is_some());
        assert_eq!(
            takes.len() + broken.len(),
            saved_count as usize,
            "{case}: start count must equal total cards"
        );

        // Metadata listing must also keep working when one clip is unreadable/missing/damaged.
        let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
        assert!(store.list_meta(|| true).is_ok());

        // Nothing on disk was deleted or modified by listing.
        assert_eq!(fs::read(&victim_manifest).unwrap(), manifest_before);
        assert_eq!(fs::read(&healthy_obj).unwrap(), healthy_before);

        if case == "unreadable" {
            fs::set_permissions(&victim_obj, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

#[test]
fn export_enospc_before_link_reports_disk_full_without_publishing_a_copy() {
    let tmp = TempDir::new().unwrap();
    let (r, id, _, _) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    let tok = token(&r, &id, 0);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.fail_next_link.lock().unwrap() =
        Some(std::io::Error::from(std::io::ErrorKind::StorageFull));
    assert_eq!(step(&r, confirm(&id, 0, &tok)), Code::DiskFull.reject());
    assert_eq!(fs::read_dir(&exports).unwrap().count(), 0);
    assert_eq!(takes(&r)[0].release_count, 0);
}

#[test]
fn export_filename_uses_safe_clip_title_and_never_replaces_existing_files() {
    use crate::delay::meta_wire::MetaBody;
    use crate::delay::save_store::{export_stem, sanitize_title_stem, short_export_folder};

    assert_eq!(
        sanitize_title_stem("Yesterday 103B tuck").as_deref(),
        Some("Yesterday 103B tuck")
    );
    assert_eq!(
        sanitize_title_stem("2026/12/28 / Dive 103B: Finals?*").as_deref(),
        Some("2026-12-28-Dive 103B-Finals")
    );
    assert_eq!(sanitize_title_stem("CON").as_deref(), Some("CON-clip"));
    assert_eq!(sanitize_title_stem("nul.txt").as_deref(), Some("nul-clip.txt"));
    assert_eq!(sanitize_title_stem("com1").as_deref(), Some("com1-clip"));
    assert_eq!(sanitize_title_stem("LPT9").as_deref(), Some("LPT9-clip"));
    assert_eq!(sanitize_title_stem("///...---"), None);
    let long = "A".repeat(150);
    let capped = sanitize_title_stem(&long).unwrap();
    assert!(capped.chars().count() <= 80 && capped.len() <= 120);

    let fallback = export_stem(Some("///"), "2026-12-29T02:56:22.000Z", &"a".repeat(32)).unwrap();
    assert_eq!(fallback, "retakeforge-20261229-025622-aaaaaaaa");
    assert_eq!(
        short_export_folder(Path::new("/var/data/retakeforge/exports")),
        "retakeforge/exports"
    );

    // End-to-end titled export + collision numbering (-2.mp4) + restart receipt validation.
    let tmp = TempDir::new().unwrap();
    let (r, id, _, _) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let meta = store
        .prepare_meta(
            &id,
            0,
            MetaBody {
                title: "2026/12/28 / Yesterday 103B".into(),
                ..Default::default()
            },
        )
        .unwrap();
    meta.publish().unwrap();
    store.sync_meta().unwrap();

    let Reply::ExportPrepared {
        release_token,
        suggested_filename,
        export_location,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!("expected ExportPrepared");
    };
    assert_eq!(suggested_filename, "2026-12-28-Yesterday 103B.mp4");
    assert!(!export_location.is_empty());
    assert_ne!(export_location, "Local exports folder");

    let Reply::Exported { filename: first, .. } = step(&r, confirm(&id, 0, &release_token)) else {
        panic!("first export failed");
    };
    assert_eq!(first, "2026-12-28-Yesterday 103B.mp4");
    let first_bytes = fs::read(exports.join(&first)).unwrap();

    // Second export must get -2.mp4 and leave the first file untouched.
    let Reply::ExportPrepared {
        release_token: tok2,
        suggested_filename: second_name,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!("expected second ExportPrepared");
    };
    assert_eq!(second_name, "2026-12-28-Yesterday 103B-2.mp4");
    let Reply::Exported {
        filename: second,
        take,
        ..
    } = step(&r, confirm(&id, 0, &tok2))
    else {
        panic!("second export failed");
    };
    assert_eq!(second, "2026-12-28-Yesterday 103B-2.mp4");
    assert_eq!(take.release_count, 2);
    assert_eq!(fs::read(exports.join(&first)).unwrap(), first_bytes);

    // Reopening the library preserves both titled release receipts.
    let root = tmp.path().join("library");
    drop(r);
    let reopened = Store::open_fixture(&root).unwrap();
    assert_eq!(reopened.list_takes(|| true).unwrap()[0].release_count, 2);
}

#[test]
fn export_handles_double_dots_and_strips_bidi_only_from_filename() {
    use crate::delay::meta_wire::MetaBody;
    use crate::delay::save_store::valid_export_filename;

    let tmp = TempDir::new().unwrap();
    let (r, id, _, _) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();

    let cases = [
        ("Series 2..3", "Series 2.3.mp4"),
        ("wait...x", "wait.x.mp4"),
        ("dive\u{202E}4pm.exe", "dive4pm.exe.mp4"),
        ("غوص\u{200E} 103B", "غوص 103B.mp4"),
        ("שלום\u{200F} עולם", "שלום עולם.mp4"),
    ];

    for (rev, (raw_title, expected_file)) in cases.iter().enumerate() {
        let meta = store
            .prepare_meta(
                &id,
                rev as u64,
                MetaBody {
                    title: (*raw_title).into(),
                    ..Default::default()
                },
            )
            .unwrap();
        meta.publish().unwrap();
        store.sync_meta().unwrap();

        // Stored clip title stays intact (including bidi/dots as typed by user).
        assert_eq!(store.take_meta(&id).unwrap().unwrap().body.title, *raw_title);

        let Reply::ExportPrepared {
            release_token,
            suggested_filename,
            ..
        } = step(&r, prepare(&id, 0))
        else {
            panic!("expected ExportPrepared for {raw_title:?}");
        };
        assert_eq!(suggested_filename, *expected_file);
        assert!(valid_export_filename(&suggested_filename));

        let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
            panic!("expected Exported for {raw_title:?}");
        };
        assert_eq!(filename, *expected_file);
        assert!(exports.join(&filename).is_file());
    }
}

#[test]
fn export_never_replaces_case_or_accent_equivalent_files_including_on_publish_race() {
    use crate::delay::meta_wire::MetaBody;
    use std::io;

    let tmp = TempDir::new().unwrap();
    let (r, id, _, _) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    // Provision the private exports directory via the store before seeding pre-existing files.
    assert!(matches!(
        step(&r, prepare(&id, 0)),
        Reply::ExportPrepared { .. }
    ));
    assert!(matches!(
        step(&r, Request::CancelExport {}),
        Reply::ExportCancelled {}
    ));

    // 1. Pre-existing "Dive.mp4" -> clip titled "dive" gets "dive-2.mp4"; "Dive.mp4" untouched.
    let existing_case = b"keep-existing-Dive";
    fs::write(exports.join("Dive.mp4"), existing_case).unwrap();
    let meta = store
        .prepare_meta(
            &id,
            0,
            MetaBody {
                title: "dive".into(),
                ..Default::default()
            },
        )
        .unwrap();
    meta.publish().unwrap();
    store.sync_meta().unwrap();

    let Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!("expected ExportPrepared");
    };
    assert_eq!(suggested_filename, "dive-2.mp4");
    let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
        panic!("expected Exported");
    };
    assert_eq!(filename, "dive-2.mp4");
    assert_eq!(fs::read(exports.join("Dive.mp4")).unwrap(), existing_case);

    // 2. Pre-existing NFC "Café.mp4" -> clip titled NFD "Cafe\u{0301}" gets "Cafe\u{0301}-2.mp4".
    let existing_nfc = b"keep-existing-nfc";
    fs::write(exports.join("Caf\u{00E9}.mp4"), existing_nfc).unwrap();
    let meta = store
        .prepare_meta(
            &id,
            1,
            MetaBody {
                title: "Cafe\u{0301}".into(),
                ..Default::default()
            },
        )
        .unwrap();
    meta.publish().unwrap();
    store.sync_meta().unwrap();

    let Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!("expected ExportPrepared");
    };
    assert_eq!(suggested_filename, "Cafe\u{0301}-2.mp4");
    let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
        panic!("expected Exported");
    };
    assert_eq!(filename, "Cafe\u{0301}-2.mp4");
    assert_eq!(fs::read(exports.join("Caf\u{00E9}.mp4")).unwrap(), existing_nfc);

    // 3. Pre-existing NFD "R\u{0065}\u{0301}sume.mp4" -> clip titled NFC "R\u{00E9}sume" gets "-2.mp4".
    let existing_nfd = b"keep-existing-nfd";
    fs::write(exports.join("Re\u{0301}sume.mp4"), existing_nfd).unwrap();
    let meta = store
        .prepare_meta(
            &id,
            2,
            MetaBody {
                title: "R\u{00E9}sume".into(),
                ..Default::default()
            },
        )
        .unwrap();
    meta.publish().unwrap();
    store.sync_meta().unwrap();

    let Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = step(&r, prepare(&id, 0))
    else {
        panic!("expected ExportPrepared");
    };
    assert_eq!(suggested_filename, "R\u{00E9}sume-2.mp4");
    let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
        panic!("expected Exported");
    };
    assert_eq!(filename, "R\u{00E9}sume-2.mp4");
    assert_eq!(
        fs::read(exports.join("Re\u{0301}sume.mp4")).unwrap(),
        existing_nfd
    );

    // 4. Publish-time race (simulating concurrent case/normalization collision on Windows/macOS):
    // link() returns AlreadyExists -> export never overwrites, aborts intent, advances to -2.mp4.
    let meta = store
        .prepare_meta(
            &id,
            3,
            MetaBody {
                title: "RaceDive".into(),
                ..Default::default()
            },
        )
        .unwrap();
    meta.publish().unwrap();
    store.sync_meta().unwrap();

    let Reply::ExportPrepared { release_token, .. } = step(&r, prepare(&id, 0)) else {
        panic!("expected ExportPrepared");
    };
    *store.fail_next_link.lock().unwrap() = Some(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "simulated case-insensitive collision at link",
    ));
    let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
        panic!("expected Exported after race advance");
    };
    assert_eq!(filename, "RaceDive-2.mp4");
    assert!(!exports.join("RaceDive.mp4").exists());
    assert!(exports.join("RaceDive-2.mp4").is_file());
}

#[test]
fn clip_title_never_reaches_logs_or_issue_report_through_export_filename() {
    use crate::delay::meta_wire::MetaBody;
    use retakeforge::diag::schema::{
        ClockSyncMode, DomSkeletonPayload, FeBundleInput, FeClockSyncSummary, FeDroppedCounts,
        LauncherKind, SymptomTag,
    };
    use retakeforge::diag::DiagRecorder;
    use std::io;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct LogBuf(Arc<Mutex<Vec<u8>>>);
    impl io::Write for LogBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl<'a> MakeWriter<'a> for LogBuf {
        type Writer = LogBuf;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    let marker = "SECRET_MARKER_ZEBRA_9182";
    let tmp = TempDir::new().unwrap();
    let (r, id, _, _) = export_source(&tmp);
    let exports = tmp.path().join("exports");
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let diag = DiagRecorder::start(LauncherKind::Replay);

    let log_buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(log_buf.clone())
        .finish();

    tracing::subscriber::with_default(subscriber, || {
        let meta = store
            .prepare_meta(
                &id,
                0,
                MetaBody {
                    title: format!("{marker} / 103B"),
                    ..Default::default()
                },
            )
            .unwrap();
        meta.publish().unwrap();
        store.sync_meta().unwrap();

        // Successful export writes the titled filename to disk.
        let Reply::ExportPrepared {
            release_token,
            suggested_filename,
            ..
        } = step(&r, prepare(&id, 0))
        else {
            panic!("expected ExportPrepared");
        };
        assert!(suggested_filename.contains(marker));
        let Reply::Exported { filename, .. } = step(&r, confirm(&id, 0, &release_token)) else {
            panic!("expected Exported");
        };
        assert!(filename.contains(marker));
        assert!(exports.join(&filename).is_file());

        // Failing export (DiskFull) emits rf.review_refused without any filename or title.
        let Reply::ExportPrepared { release_token, .. } = step(&r, prepare(&id, 0)) else {
            panic!("expected ExportPrepared");
        };
        *store.fail_next_link.lock().unwrap() = Some(io::Error::from_raw_os_error(libc::ENOSPC));
        assert!(matches!(
            step(&r, confirm(&id, 0, &release_token)),
            Reply::Rejected {
                code: Code::DiskFull,
                ..
            }
        ));

        // Failing export (ExportUnavailable) emits rf.review_refused without any filename or title.
        let Reply::ExportPrepared { release_token, .. } = step(&r, prepare(&id, 0)) else {
            panic!("expected ExportPrepared");
        };
        *store.fail_next_link.lock().unwrap() = Some(io::Error::from_raw_os_error(libc::EACCES));
        assert!(matches!(
            step(&r, confirm(&id, 0, &release_token)),
            Reply::Rejected {
                code: Code::ExportUnavailable,
                ..
            }
        ));
    });

    // 1. Check all captured tracing logs at TRACE level.
    let log_text = String::from_utf8_lossy(&log_buf.0.lock().unwrap()).into_owned();
    assert!(
        !log_text.contains(marker) && !log_text.to_lowercase().contains("zebra_9182"),
        "clip title leaked into tracing logs: {log_text}"
    );

    // 2. Check all files of a frozen and exported "Report a problem" (.rfbug) bundle.
    let report_root = TempDir::new().unwrap();
    let snap = diag.freeze().unwrap();
    let fe = FeBundleInput {
        clock_sync: FeClockSyncSummary {
            mode: ClockSyncMode::TauriMinRtt,
            offset_us: 0,
            min_rtt_us: 100,
            sample_count: 1,
        },
        events: vec![],
        rects: vec![],
        skeleton: DomSkeletonPayload {
            viewport_w: 1440,
            viewport_h: 900,
            dpr_x100: 100,
            captured_node_us: 1000,
            nodes: vec![],
        },
        symptoms: vec![SymptomTag::Other],
        dropped: FeDroppedCounts::default(),
    };
    let written = diag
        .export_frozen(report_root.path(), snap.freeze_id, &fe)
        .unwrap();
    for rel in [
        "manifest.json",
        "consent.json",
        "timeline/rust.ndjson",
        "timeline/fe.ndjson",
        "timeline/fe_rects.ndjson",
        "dom/skeleton.json",
    ] {
        let body = fs::read_to_string(written.bundle_dir.join(rel)).unwrap();
        assert!(
            !body.contains(marker) && !body.to_lowercase().contains("zebra_9182"),
            "clip title leaked into issue report file {rel}: {body}"
        );
    }
    diag.shutdown();
}

#[test]
fn open_export_folder_launches_file_manager_with_pinned_folder_and_restored_env() {
    use std::ffi::OsString;
    use std::time::{Duration, Instant};

    struct RestoreEnv(Vec<(&'static str, Option<OsString>)>);
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            for (k, v) in self.0.drain(..) {
                // SAFETY: cargo test runs with --test-threads=1 in CI and locally for this module.
                unsafe {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }
    }

    let tmp = TempDir::new().unwrap();
    let exports = tmp.path().join("exports");
    let (r, id, ..) = export_source(&tmp);

    // Before any export completes, OpenExportFolder is refused.
    assert_eq!(
        step(&r, Request::OpenExportFolder {}),
        Code::ExportUnavailable.reject()
    );

    // Export a copy on a private screen.
    assert!(matches!(
        step(&r, confirm(&id, 0, &token(&r, &id, 0))),
        Reply::Exported { .. }
    ));

    // A mirrored screen cannot open the folder and revokes the session's folder grant.
    assert_eq!(
        r.pilot.review_step(Request::OpenExportFolder {}, mirror),
        Code::MirroredDisplay.reject()
    );
    assert_eq!(
        step(&r, Request::OpenExportFolder {}),
        Code::ExportUnavailable.reject()
    );

    // Export again so a fresh pinned folder grant is active.
    assert!(matches!(
        step(&r, confirm(&id, 0, &token(&r, &id, 0))),
        Reply::Exported { .. }
    ));

    // Configure a real desktop handler for inode/directory so system xdg-open launches it.
    let xdg_config = tmp.path().join("xdg-config");
    let xdg_data = tmp.path().join("xdg-data");
    let apps = xdg_data.join("applications");
    let record = tmp.path().join("fm-invoked.txt");
    let stub = tmp.path().join("rf-test-fm.sh");
    fs::create_dir_all(&xdg_config).unwrap();
    fs::create_dir_all(&apps).unwrap();
    fs::write(
        &stub,
        format!(
            "#!/bin/sh\nprintf 'ARG=%s\\nAPPIMAGE=%s\\nGTK_PATH=%s\\n' \"$1\" \"$APPIMAGE\" \"$GTK_PATH\" > \"{}\"\n",
            record.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        apps.join("rf-test-fm.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=RF Test FM\nExec={} %f\nMimeType=inode/directory;\n",
            stub.display()
        ),
    )
    .unwrap();
    fs::write(
        xdg_config.join("mimeapps.list"),
        "[Default Applications]\ninode/directory=rf-test-fm.desktop\n",
    )
    .unwrap();

    let keys = [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_DATA_DIRS",
        "XDG_CURRENT_DESKTOP",
        "DESKTOP_SESSION",
        "KDE_FULL_SESSION",
        "GNOME_DESKTOP_SESSION_ID",
        "DISPLAY",
        "RETAKEFORGE_HOST_ENV",
        "RETAKEFORGE_HOST_XDG_DATA_DIRS",
        "GTK_PATH",
        "APPIMAGE",
        "PATH",
    ];
    let saved: Vec<_> = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
    let _restore = RestoreEnv(saved);

    // Simulate AppImage environment overrides to verify host_command strips them.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &xdg_config);
        std::env::set_var("XDG_DATA_HOME", &xdg_data);
        std::env::set_var("XDG_CURRENT_DESKTOP", "");
        std::env::remove_var("DESKTOP_SESSION");
        std::env::remove_var("KDE_FULL_SESSION");
        std::env::remove_var("GNOME_DESKTOP_SESSION_ID");
        std::env::set_var("DISPLAY", ":99");
        std::env::set_var("RETAKEFORGE_HOST_ENV", "GTK_PATH XDG_DATA_DIRS");
        std::env::set_var("GTK_PATH", "/tmp/.mount_fake/usr/lib/gtk-3.0");
        std::env::set_var("XDG_DATA_DIRS", "/tmp/.mount_fake/usr/share");
        std::env::set_var("RETAKEFORGE_HOST_XDG_DATA_DIRS", &xdg_data);
        std::env::set_var("APPIMAGE", "/tmp/RetakeForge.AppImage");
    }

    assert_eq!(
        step(&r, Request::OpenExportFolder {}),
        Reply::ExportFolderOpened {}
    );

    let started = Instant::now();
    while !record.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "xdg-open did not invoke the configured file manager handler"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let observed = fs::read_to_string(&record).unwrap();
    let expected_arg = format!("ARG={}", exports.display());
    assert!(
        observed.lines().any(|line| line == expected_arg),
        "expected {expected_arg:?}, got {observed:?}"
    );
    assert!(
        observed.lines().any(|line| line == "APPIMAGE="),
        "APPIMAGE must be cleared: {observed:?}"
    );
    assert!(
        observed.lines().any(|line| line == "GTK_PATH="),
        "GTK_PATH must be cleared: {observed:?}"
    );

    // Missing file manager command returns a plain explanation.
    unsafe {
        std::env::set_var("PATH", "");
    }
    let Reply::Rejected { code, message } = step(&r, Request::OpenExportFolder {}) else {
        panic!("expected Rejected when xdg-open is missing")
    };
    assert_eq!(code, Code::ExportUnavailable);
    assert!(message.contains("no file manager command"), "{message}");
}
