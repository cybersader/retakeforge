use super::{mirror, Rig, Target};
use crate::clip_library::ClipFolders;
use crate::delay::{
    playhead::VerifiedBinding,
    save::Service,
    save_store::Store,
    save_wire::{Code::*, Disabled, Intent, Reply, Request, SourceMode},
};
use crate::rtmp::dvr::AudioOrigin;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use tempfile::TempDir;

pub(super) fn rig(path: &Path) -> Rig {
    let mut r = Rig::new();
    r.pilot.saves = Service::for_test(Store::open_fixture(path).unwrap());
    r
}
fn step(r: &Rig, request: Request) -> Reply {
    r.pilot.save_step(request, &mirror().unwrap())
}
pub(super) fn saved_count(r: &Rig) -> u32 {
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    store.saved_count.load(std::sync::atomic::Ordering::Relaxed)
}
pub(super) fn intent(target: &Target, plan: u64, start: u64, end: u64) -> Intent {
    let mut i = Intent {
        operation_id: String::new(),
        station_id: target.station_id.clone(),
        session_id: target.session_id.clone(),
        nonce: "1".repeat(32),
        source_id: "3".repeat(32),
        run: None,
        start_ms: start,
        end_ms: end,
        source_mode: SourceMode::LiveDelay,
        revision: target.revision,
        plan_id: format!("{plan:032x}"),
    };
    i.operation_id = i.canonical_id();
    i
}
fn folder(path: impl Into<std::path::PathBuf>) -> ClipFolders {
    ClipFolders {
        library: Ok(path.into()),
        ..ClipFolders::none()
    }
}
fn status(i: &Intent) -> Request {
    Request::Status {
        operation_id: i.operation_id.clone(),
    }
}
pub(super) fn entries(dir: &Path, name: &str) -> usize {
    fs::read_dir(dir.join(name)).unwrap().count()
}

#[test]
fn canonical_operation_and_strict_wire() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let i = intent(&r.target(), 17, 16_000, 22_000);
    assert_eq!(
        i.operation_id,
        "9ccdd3e4c157bc657db480e8f1c86ea4f4a5d229663eb13975e8545f7d31d67e"
    );
    let req = Request::Save(i.clone());
    let value = serde_json::to_value(&req).unwrap();
    assert_eq!(value["op"], "save");
    assert_eq!(value["revision"], "0");
    assert_eq!(value["plan_id"], "00000000000000000000000000000011");
    assert_eq!(
        serde_json::from_value::<Request>(value.clone()).unwrap(),
        req
    );
    for (key, invalid) in [
        ("revision", json!(0)),
        ("revision", json!("00")),
        ("nonce", json!("A".repeat(32))),
        ("plan_id", json!("17")),
        ("end_ms", json!(1u64 << 53)),
        ("extra", json!(true)),
    ] {
        let mut bad = value.clone();
        bad[key] = invalid;
        assert!(serde_json::from_value::<Request>(bad).is_err(), "{key}");
    }
    for invalid in [
        json!(["describe"]),
        json!({"op":"describe","extra":true}),
        json!({"op":"status","operation_id":"AB"}),
    ] {
        assert!(serde_json::from_value::<Request>(invalid).is_err());
    }
    let bad = Intent {
        start_ms: 16_001,
        ..i
    };
    let reply = step(&r, Request::Save(bad));
    assert_eq!(reply, InvalidRange.reject());
    let value = serde_json::to_value(reply).unwrap();
    assert_eq!(value.get("earliest_ms"), Some(&Value::Null));
    assert_eq!(value.get("wall_ms"), Some(&Value::Null));
    for (start, end) in [(0, 999), (0, 12_001), (2, 1), (1, 1)] {
        assert_eq!(
            step(&r, Request::Save(intent(&r.target(), 1, start, end))),
            InvalidRange.reject()
        );
    }
}

#[tokio::test]
async fn initialization_does_not_block_playback_or_save_queries() {
    for disabled in [
        None,
        Some(Disabled::LibraryInvalid),
        Some(Disabled::LibraryUnconfigured),
    ] {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_owned();
        let r = Rig::new();
        let (start, started) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let init = r.pilot.saves.initialize(move || {
            start.send(()).unwrap();
            wait.recv().unwrap();
            match disabled {
                None => Store::open_fixture(&root).map_err(|_| Disabled::LibraryInvalid),
                Some(Disabled::LibraryInvalid) => Store::configured(folder("relative")),
                _ => Store::configured(ClipFolders::none()),
            }
        });
        started.await.unwrap();
        // The library worker is demonstrably stalled while Stage starts.
        let (_src, t, p) = r.program(15);
        let i = intent(&t, p.plan_id, 3000, 9000);
        assert!(matches!(
            step(&r, Request::Describe {}),
            Reply::Ready {
                library_ready: false,
                active_saves: 0,
                ..
            }
        ));
        for request in [status(&i), Request::Save(i.clone())] {
            assert_eq!(
                step(&r, request),
                Reply::Rejected {
                    code: NotReady,
                    message: "Save library is starting up".into(),
                    earliest_ms: None,
                    wall_ms: None,
                }
            );
        }
        resume.send(()).unwrap();
        init.await.unwrap();
        let reply = step(&r, Request::Describe {});
        if let Some(reason) = disabled {
            assert_eq!(reply, Reply::Disabled { reason });
            assert_eq!(step(&r, status(&i)), Reply::Disabled { reason });
        } else {
            assert!(matches!(
                reply,
                Reply::Ready {
                    library_ready: true,
                    ..
                }
            ));
            assert!(matches!(step(&r, Request::Save(i)), Reply::Saved { .. }));
        }
    }
}

#[test]
fn save_admission_and_memory_are_bounded() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let service = &r.pilot.saves;
    let i = intent(&r.target(), 1, 0, 1000);
    let a = service.admit(&i.operation_id).unwrap();
    assert_eq!(
        step(&r, status(&i)),
        Reply::InProgress {
            operation_id: i.operation_id.clone()
        }
    );
    assert_eq!(
        step(&r, Request::Save(i.clone())),
        Reply::InProgress {
            operation_id: i.operation_id
        }
    );
    // Too large on its own can never succeed, so a client must not wait for it.
    assert_eq!(a.reserve((16 << 20) + 1), Err(InvalidRange.reject()));
    assert_eq!(
        a.reserve_satellite((8 << 20) + 1),
        Err(InvalidRange.reject())
    );
    a.reserve(16 << 20).unwrap();
    let b = service.admit("two").unwrap();
    assert!(matches!(
        step(&r, Request::Describe {}),
        Reply::Ready {
            active_saves: 2,
            ..
        }
    ));
    assert_eq!(service.admit("three").err(), Some(Busy.reject()));
    assert_eq!(b.reserve((8 << 20) + 1), Err(Busy.reject()));
    b.reserve(8 << 20).unwrap();
    drop(a);
    service.admit("three").unwrap().reserve(16 << 20).unwrap();
}

#[test]
fn pin_is_read_only_and_both_tracks_must_clear_wall() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let (_src, t, p) = r.program(15);
    let get = r.demand(&t, &p, 1);
    let good = intent(&t, p.plan_id, 3000, 9000);
    let busy = r.pilot.registry.lock().unwrap();
    assert_eq!(step(&r, Request::Save(good.clone())), Busy.reject());
    drop(busy);
    let view = r.pilot.feed.view().unwrap();
    assert_eq!(step(&r, Request::Save(good.clone())), Busy.reject());
    drop(view);
    let permit = r.pilot.media.try_acquire().unwrap();
    assert_eq!(
        r.pilot
            .save_step(Request::Save(good.clone()), &VerifiedBinding::replacement()),
        StaleSession.reject()
    );
    let bounds = r.bounds(&t);
    assert_eq!(bounds.wall_ms, 12_000);
    assert_eq!(bounds.oldest_ms, 500);
    assert!(bounds.safe_end_ms < bounds.wall_ms);
    let expired = intent(&t, p.plan_id, 499, 7500);
    assert_eq!(
        step(&r, Request::Save(expired)),
        Expired.bounds(Some(500), Some(12000))
    );
    assert_eq!(
        step(&r, Request::Save(intent(&t, p.plan_id, 6000, 12000))),
        NotReady.bounds(Some(500), Some(12000))
    );
    for mut stale in [
        Intent {
            revision: t.revision + 1,
            ..good.clone()
        },
        Intent {
            plan_id: "a".repeat(32),
            ..good.clone()
        },
        Intent {
            source_id: "b".repeat(32),
            ..good.clone()
        },
        Intent {
            session_id: "c".repeat(32),
            ..good.clone()
        },
        Intent {
            source_mode: SourceMode::LookBack,
            ..good.clone()
        },
    ] {
        stale.operation_id = stale.canonical_id();
        assert_eq!(step(&r, Request::Save(stale)), StaleSession.reject());
    }
    assert_eq!(entries(tmp.path(), "objects"), 0);
    assert!(matches!(step(&r, Request::Save(good)), Reply::Saved { .. }));
    assert_eq!(r.pilot.media.available_permits(), 0);
    drop(permit);
    assert_eq!(r.pilot.registry.lock().unwrap().target, t);
    assert!(r.pilot.thumb.lock().unwrap().is_some());
    #[cfg(feature = "media-craft")]
    assert!(r.thumb(get).is_ok());
    #[cfg(not(feature = "media-craft"))]
    let _ = get;
    let (target, plan) = r.enter(&t, 4000);
    let mut replay = intent(&target, plan.unwrap().plan_id, 2200, 4200);
    replay.source_mode = SourceMode::LookBack;
    assert!(matches!(
        step(&r, Request::Save(replay)),
        Reply::Saved { .. }
    ));
}

#[test]
fn retained_grants_authorize_save_but_retired_or_expired_ones_do_not() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let (_src, t, p) = r.program(15);
    let renew = || super::stage_ready(r.stage_step(super::Request::Query { target: t.clone() })).1;
    assert_ne!(renew().plan_id, p.plan_id);
    let i = intent(&t, p.plan_id, 3000, 9000);
    assert!(matches!(step(&r, Request::Save(i)), Reply::Saved { .. }));
    let latest = renew();
    let retired = intent(&t, p.plan_id, 4000, 9000);
    assert_eq!(step(&r, Request::Save(retired)), StaleSession.reject());
    r.clock
        .0
        .store(latest.expires_node_ms, std::sync::atomic::Ordering::SeqCst);
    let expired = intent(&t, latest.plan_id, 4000, 9000);
    assert_eq!(step(&r, Request::Save(expired)), StaleSession.reject());
    assert_eq!(entries(tmp.path(), "takes"), 1);
}

#[test]
fn retry_after_busy_renews_authority_not_operation_identity() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let (_src, t, p) = r.program(15);
    let mut i = intent(&t, p.plan_id, 3000, 9000);
    let lock = r.pilot.registry.lock().unwrap();
    assert_eq!(step(&r, Request::Save(i.clone())), Busy.reject());
    drop(lock);
    assert!(matches!(step(&r, status(&i)), Reply::NotFound { .. }));
    let (target, _) = r.enter(&t, 4000);
    assert_ne!(target.revision, i.revision);
    assert_eq!(step(&r, Request::Save(i.clone())), StaleSession.reject());
    let super::Reply::ReplayWindow {
        plan: Some(plan), ..
    } = r.window(&target, 4000, None, false)
    else {
        panic!("expected renewed replay grant");
    };
    i.revision = target.revision;
    i.plan_id = format!("{:032x}", plan.plan_id);
    i.source_mode = SourceMode::LookBack;
    assert_eq!(i.canonical_id(), i.operation_id);
    for stale in [
        Intent {
            session_id: "a".repeat(32),
            ..i.clone()
        },
        Intent {
            source_id: "b".repeat(32),
            ..i.clone()
        },
    ] {
        assert_eq!(step(&r, Request::Save(stale)), StaleSession.reject());
    }
    for changed in [
        Intent {
            nonce: "2".repeat(32),
            ..i.clone()
        },
        Intent {
            station_id: "another".into(),
            ..i.clone()
        },
        Intent {
            start_ms: 3001,
            ..i.clone()
        },
        Intent {
            end_ms: 8999,
            ..i.clone()
        },
    ] {
        assert_eq!(step(&r, Request::Save(changed)), InvalidRange.reject());
    }
    // Another poll arrives before the retry. Its predecessor is still retained.
    assert!(matches!(
        r.window(&target, 4000, None, false),
        super::Reply::ReplayWindow { plan: Some(_), .. }
    ));
    assert!(matches!(
        step(&r, Request::Save(i.clone())),
        Reply::Saved { reused: false, .. }
    ));
    assert!(matches!(
        step(&r, status(&i)),
        Reply::Saved { reused: true, .. }
    ));
    assert_eq!(entries(tmp.path(), "takes"), 1);
}

#[test]
fn a_phone_save_from_before_a_restart_never_keeps_the_new_footage() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let from_phone = |t: &Target, plan: u64, run: String| {
        let mut i = intent(t, plan, 3000, 9000);
        i.run = Some(run);
        i.operation_id = i.canonical_id();
        i
    };
    let (src, t, p) = r.program(15);
    let before = p.range.axis.fence.run();
    drop(src);
    // The same camera is back and its times start again, so 3 to 9 seconds are now other pictures.
    r.stage_step(super::Request::Stop { target: t });
    let (_src, t, p) = r.program(15);
    let now = p.range.axis.fence.run();
    assert_ne!(before, now);
    assert_eq!(p.range.axis.fence.source_id.to_hex(), "3".repeat(32));
    let old = from_phone(&t, p.plan_id, before.clone());
    assert_eq!(step(&r, Request::Save(old.clone())), StaleSession.reject());
    assert_eq!(entries(tmp.path(), "takes"), 0);
    // The run is part of the identity, so it cannot be swapped or dropped on the way.
    for run in [Some(now.clone()), None] {
        let changed = Intent { run, ..old.clone() };
        assert_eq!(step(&r, Request::Save(changed)), InvalidRange.reject());
    }
    let good = from_phone(&t, p.plan_id, now);
    let wire = serde_json::to_value(Request::Save(good.clone())).unwrap();
    for bad in [json!(null), json!("1:2"), json!("1:2:03"), json!("1:2:3:4")] {
        let mut wire = wire.clone();
        wire["run"] = bad;
        assert!(serde_json::from_value::<Request>(wire).is_err());
    }
    assert!(matches!(step(&r, Request::Save(good)), Reply::Saved { .. }));
    assert_eq!(entries(tmp.path(), "takes"), 1);
}

#[test]
fn private_receipts_survive_restart_and_detect_corruption() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let r = rig(root);
    assert!(Store::open_fixture(root).is_err());
    let (src, t, p) = r.program(15);
    let i = intent(&t, p.plan_id, 3021, 8912);
    let result = step(&r, Request::Save(i.clone()));
    let Reply::Saved {
        ref take_id,
        ref object_sha256,
        bytes,
        actual_start_ms: 3000,
        actual_end_ms,
        duration_ms,
        audio_origin: AudioOrigin::RealPaired,
        reused: false,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    assert!(actual_end_ms >= 9000 && actual_end_ms <= 9023);
    assert_eq!(duration_ms, actual_end_ms - 3000);
    let object = root.join(format!("objects/{object_sha256}.mp4"));
    let manifest = root.join(format!("takes/{take_id}.json"));
    let receipt = root.join(format!("ops/{}.json", i.operation_id));
    let m: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(m["privacy"], "private");
    assert_eq!(m["release_authorized"], false);
    assert_eq!(m["bytes"], bytes.to_string());
    assert_eq!(m["audio_origin"], "real_paired");
    #[cfg(unix)]
    for file in [&object, &manifest, &receipt] {
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    #[cfg(unix)]
    for folder in ["objects", "takes", "ops", "tmp"] {
        assert_eq!(
            root.join(folder).metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let mut reused = serde_json::to_value(result.clone()).unwrap();
    reused["reused"] = json!(true);
    let reused: Reply = serde_json::from_value(reused).unwrap();
    assert_eq!(step(&r, Request::Save(i.clone())), reused);
    drop(src);
    drop(r);
    let r = rig(root);
    assert_eq!(step(&r, status(&i)), reused);
    assert_eq!(step(&r, Request::Save(i.clone())), reused);
    assert_eq!(saved_count(&r), 1);
    // Simulate a crash after the manifest and before the receipt rename.
    drop(r);
    fs::remove_file(&receipt).unwrap();
    let r = rig(root);
    assert!(matches!(step(&r, status(&i)), Reply::NotFound { .. }));
    assert_eq!(step(&r, Request::Save(i.clone())), reused);
    assert_eq!(entries(root, "takes"), 1);
    assert_eq!(entries(root, "objects"), 1);
    assert_eq!(entries(root, "ops"), 1);
    fs::write(&object, vec![0; bytes as usize]).unwrap();
    assert_eq!(step(&r, Request::Save(i.clone())), StorageError.reject());
    fs::remove_file(&object).unwrap();
    assert_eq!(step(&r, status(&i)), StorageError.reject());
}

#[test]
fn storage_error_after_publication_recovers_without_duplicate_takes() {
    for fault in ["takes", "ops"] {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let mut r = Rig::new();
        let store = Store::open_fixture(root).unwrap();
        *store.fail_next_sync.lock().unwrap() = Some(fault);
        r.pilot.saves = Service::for_test(store);
        let (source, target, plan) = r.program(15);
        let i = intent(&target, plan.plan_id, 3000, 9000);
        assert_eq!(step(&r, Request::Save(i.clone())), StorageError.reject());
        drop(source); // Recovery must not need another pin or even a live source.
        assert_eq!(entries(root, "takes"), 1);
        assert_eq!(entries(root, "ops"), usize::from(fault == "ops"));
        assert_eq!(saved_count(&r), 0);
        let recovered = if fault == "takes" {
            assert!(matches!(step(&r, status(&i)), Reply::NotFound { .. }));
            step(&r, Request::Save(i.clone()))
        } else {
            step(&r, status(&i))
        };
        assert!(
            matches!(&recovered, Reply::Saved { operation_id, take_id, reused: true, .. }
            if *operation_id == i.operation_id && take_id == &i.operation_id[..32])
        );
        assert_eq!(step(&r, Request::Save(i.clone())), recovered);
        assert_eq!(step(&r, status(&i)), recovered);
        assert_eq!(saved_count(&r), 1);
        for dir in ["objects", "takes", "ops"] {
            assert_eq!(entries(root, dir), 1);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn production_rejects_tmpfs_before_creating_library() {
    let path = Path::new("/dev/shm/retakeforge-test");
    // Never attempt initialization on a host where /dev/shm is a regular directory.
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    if !mounts.lines().any(|line| {
        line.split_whitespace().nth(4) == Some("/dev/shm") && line.contains(" - tmpfs ")
    }) {
        return;
    }
    let existed = path.exists();
    assert_eq!(
        Store::configured(folder(path)).err(),
        Some(Disabled::LibraryInvalid)
    );
    assert_eq!(path.exists(), existed);
}

#[cfg(unix)]
#[test]
fn reject_refused_and_linked_roots_and_clean_only_owned_part_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("library");
    // A refused folder keeps its reason, and the store checks the path again itself.
    for reason in [
        Disabled::LibraryUnconfigured,
        Disabled::LibraryTemporary,
        Disabled::LibraryLinked,
    ] {
        let refused = ClipFolders {
            library: Err(reason),
            ..ClipFolders::none()
        };
        assert_eq!(Store::configured(refused).err(), Some(reason));
    }
    for bad in ["/", "relative", "/foo/../bar"] {
        assert_eq!(
            Store::configured(folder(bad)).err(),
            Some(Disabled::LibraryInvalid)
        );
    }
    drop(Store::open_fixture(&root).unwrap());
    let alias = tmp.path().join("alias");
    symlink(&root, &alias).unwrap();
    assert!(Store::open_fixture(&alias).is_err());
    let part = root.join(format!("tmp/{}.mp4.part", "a".repeat(64)));
    let link = root.join(format!("tmp/{}.mp4.part", "b".repeat(64)));
    let object = root.join(format!("objects/{}.mp4", "c".repeat(64)));
    fs::write(&part, b"partial").unwrap();
    fs::write(&object, b"orphan").unwrap();
    symlink(&object, &link).unwrap();
    let r = rig(&root);
    assert!(!part.exists());
    assert!(link.is_symlink());
    assert!(object.exists());
    assert_eq!(entries(&root, "takes"), 0);
    assert_eq!(entries(&root, "ops"), 0);
    assert!(matches!(
        step(
            &r,
            Request::Status {
                operation_id: "c".repeat(64)
            }
        ),
        Reply::NotFound { .. }
    ));
}

#[cfg(unix)]
#[test]
fn a_new_library_is_private_even_if_sharing_used_the_folder_first() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("retakeforge/dvr-library");
    drop(Store::open_fixture(&root).unwrap());
    for private in [&root, &tmp.path().join("retakeforge")] {
        let mode = fs::metadata(private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", private.display());
    }

    let shared = tmp.path().join("shared");
    fs::create_dir_all(shared.join("remote_releases/records")).unwrap();
    drop(Store::open_fixture(&shared).unwrap());
    let mode = fs::metadata(&shared).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(shared.join("remote_releases/records").is_dir());

    // Somebody else's folder is still never adopted.
    let foreign = tmp.path().join("foreign");
    fs::create_dir_all(foreign.join("remote_releases")).unwrap();
    fs::write(foreign.join("notes.txt"), b"keep").unwrap();
    assert!(Store::open_fixture(&foreign).is_err());
    assert_eq!(fs::read_dir(&foreign).unwrap().count(), 2);
}

#[test]
fn a_second_app_is_told_the_library_is_in_use() {
    let tmp = TempDir::new().unwrap();
    let _first = Store::open_fixture(tmp.path()).unwrap();
    assert_eq!(
        Store::open_fixture(tmp.path()).err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn fmp4_paired_take_decodes_with_measured_duration() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let (_src, t, p) = r.program(15);
    let i = intent(&t, p.plan_id, 4010, 7990);
    let result = step(&r, Request::Save(i.clone()));
    let Reply::Saved {
        object_sha256,
        bytes,
        actual_start_ms: 4000,
        actual_end_ms: 8000,
        duration_ms: 4000,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    let path = tmp.path().join(format!("objects/{object_sha256}.mp4"));
    let file = fs::read(&path).unwrap();
    assert_eq!(file.len() as u64, bytes);
    assert_eq!(format!("{:x}", Sha256::digest(&file)), object_sha256);
    assert_eq!(&file[4..12], b"ftypiso6");
    let moov = super::mp4_box(&file, b"moov");
    let mvex = super::mp4_box(moov, b"mvex");
    assert_eq!(mvex.windows(4).filter(|b| *b == b"trex").count(), 2);
    assert_eq!(
        &super::mp4_box(mvex, b"mehd")[4..],
        &360000u64.to_be_bytes()
    );
    let mut cursor = file.as_slice();
    for id in [1, 2] {
        let moof = super::mp4_box(cursor, b"moof");
        let traf = super::mp4_box(moof, b"traf");
        let tfhd = super::mp4_box(traf, b"tfhd");
        assert_eq!(super::u32_at(tfhd, 4), id);
        assert_eq!(super::u32_at(tfhd, 0), 0x020000);
        assert_eq!(
            super::mp4_box(traf, b"tfdt"),
            &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        let consumed = moof.as_ptr() as usize - cursor.as_ptr() as usize + moof.len();
        cursor = &cursor[consumed..];
    }
    let mut duplicate = i.clone();
    duplicate.nonce = "8".repeat(32);
    duplicate.operation_id = duplicate.canonical_id();
    assert!(matches!(
        step(&r, Request::Save(duplicate)),
        Reply::Saved { reused: false, .. }
    ));
    assert_eq!(entries(tmp.path(), "objects"), 1);
    assert_eq!(entries(tmp.path(), "takes"), 2);
    for (tool, args) in [
        (
            "ffprobe",
            vec![
                "-v",
                "error",
                "-count_frames",
                "-show_entries",
                "stream=codec_name,nb_read_frames,sample_rate,channels",
                "-of",
                "json",
                "-",
            ],
        ),
        (
            "ffmpeg",
            vec!["-v", "error", "-xerror", "-i", "-", "-f", "null", "-"],
        ),
    ] {
        let mut child = match Command::new(tool)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("Skipping media proof: {tool} missing");
                return;
            }
            Err(e) => panic!("{tool}: {e}"),
        };
        child.stdin.take().unwrap().write_all(&file).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{tool}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if tool == "ffprobe" {
            let info: Value = serde_json::from_slice(&output.stdout).unwrap();
            let tracks = info["streams"].as_array().unwrap();
            assert_eq!(tracks.len(), 2);
            assert_eq!(tracks[0]["codec_name"], "h264");
            assert_eq!(tracks[0]["nb_read_frames"], "120");
            assert_eq!(tracks[1]["codec_name"], "aac");
            assert_eq!(tracks[1]["sample_rate"], "48000");
            assert_eq!(tracks[1]["channels"], 2);
            assert_eq!(tracks[1]["nb_read_frames"], "187");
            eprintln!("ffprobe decoded {}", info["streams"]);
        }
    }
    // A nonseekable pipe cannot report the container's total duration.
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=start_time,duration:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(probe.status.success() && probe.stderr.is_empty());
    let info: Value = serde_json::from_slice(&probe.stdout).unwrap();
    eprintln!("ffprobe timing: {info}");
    assert_eq!(info["format"]["duration"], "4.000000");
    assert_eq!(info["streams"][1]["start_time"], "0.011000");
    eprintln!(
        "ffprobe duration {} s; ffmpeg decoded both streams without errors",
        info["format"]["duration"]
    );
}

/// The range handles land on the group edges in `bounds.keys`. A Save between two of them must keep
/// exactly that video, while a request between edges grows to the groups around it. Only the last
/// AAC packet, about 21 ms of sound, may reach past the final video frame.
#[test]
fn a_range_on_group_edges_is_kept_exactly_and_covers_the_request() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let mut source = super::Program::new(&r, 0, 30);
    source.until(30_000);
    let (t, _) = super::stage_ready(r.stage_start(12_000));
    let b = r.bounds(&t);
    let (target, plan) = r.enter(&t, b.keys[8].start_ms);
    let plan = plan.unwrap().plan_id;
    let sound_tail = |end: u64| end..=end + 22;
    for (first, last) in [(8, 8), (5, 12), (3, 14)] {
        let (start, end) = (
            b.keys[first].start_ms,
            b.keys[last].end_ms.min(b.safe_end_ms),
        );
        let mut chosen = intent(&target, plan, start, end);
        chosen.source_mode = SourceMode::LookBack;
        let Reply::Saved {
            requested_start_ms,
            requested_end_ms,
            actual_start_ms,
            actual_end_ms,
            object_sha256,
            ..
        } = step(&r, Request::Save(chosen))
        else {
            panic!("chosen range {start}..{end} was not saved")
        };
        assert_eq!((requested_start_ms, requested_end_ms), (start, end));
        assert_eq!(actual_start_ms, start);
        assert!(sound_tail(b.keys[last].end_ms).contains(&actual_end_ms));
        assert!(tmp
            .path()
            .join(format!("objects/{object_sha256}.mp4"))
            .is_file());
    }
    let mut loose = intent(
        &target,
        plan,
        b.keys[5].start_ms + 10,
        b.keys[7].end_ms - 10,
    );
    loose.source_mode = SourceMode::LookBack;
    assert!(matches!(
        step(&r, Request::Save(loose)),
        Reply::Saved { actual_start_ms, actual_end_ms, .. }
            if actual_start_ms == b.keys[5].start_ms
                && sound_tail(b.keys[7].end_ms).contains(&actual_end_ms)
    ));
}

#[test]
fn camera_silence_is_scoped_to_its_publisher() {
    use crate::capture::{
        flv::{fixture, Tag},
        ipc::AudioMode,
        silence::SilenceInjector,
    };
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let feed = &r.pilot.feed;
    let mut sink = SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic).unwrap();
    sink.packet(Tag {
        video: true,
        dts: 0,
        data: fixture(&[0x17, 0]),
    })
    .unwrap();
    let key = fixture(&[0x17, 1]);
    let inter = fixture(&[0x27, 1]);
    for i in 0..=720 {
        sink.packet(Tag {
            video: true,
            dts: (100 * i + 1) / 3,
            data: if i % 30 == 0 { key } else { inter },
        })
        .unwrap();
    }
    let (target, plan) = super::stage_ready(r.stage_start(12000));
    let request = intent(&target, plan.plan_id, 2000, 8000);
    let result = step(&r, Request::Save(request.clone()));
    assert!(
        matches!(
            result,
            Reply::Saved {
                audio_origin: AudioOrigin::SyntheticSilence,
                ..
            }
        ),
        "{result:?}"
    );
    drop(sink);
    let _obs = feed.publish().unwrap();
    assert_eq!(feed.view().unwrap().audio_origin(), AudioOrigin::RealPaired);
    assert!(matches!(
        step(&r, status(&request)),
        Reply::Saved {
            audio_origin: AudioOrigin::SyntheticSilence,
            ..
        }
    ));
    assert_eq!(
        step(&r, Request::Save(intent(&target, plan.plan_id, 3000, 6000))),
        StaleSession.reject()
    );
}

#[test]
fn eviction_does_not_substitute_a_later_gop() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let (mut source, t, p) = r.program(30);
    let request = intent(&t, p.plan_id, 1000, 7000);
    source.until(65000);
    let b = r.bounds(&t);
    assert!(b.oldest_ms > 1000);
    assert_eq!(
        step(&r, Request::Save(request.clone())),
        Expired.bounds(Some(b.oldest_ms), Some(b.wall_ms))
    );
    assert!(matches!(step(&r, status(&request)), Reply::NotFound { .. }));
    assert_eq!(entries(tmp.path(), "objects"), 0);
}

#[test]
fn save_below_held_floor_is_rejected_as_expired() {
    let tmp = TempDir::new().unwrap();
    let r = rig(tmp.path());
    let mut source = super::Program::new(&r, 0, 30);
    source.until(28000);
    let super::Reply::Snapshot {
        target,
        anchor_seq: Some(_),
        ..
    } = r.held_start(12000)
    else {
        panic!("expected held start snapshot with anchor")
    };
    source.until(43000);
    let (target, plan) = super::stage_ready(r.desk(super::Request::Query { target }));
    let super::Reply::ReplayBounds { bounds: b, .. } = r.desk(super::Request::ReplayBounds {
        target: target.clone(),
    }) else {
        panic!("expected desk replay bounds")
    };
    assert!(b.oldest_ms >= 26000);
    let desk_binding = crate::delay::playhead::VerifiedBinding::desk_stage();
    // Attempting to save pre-Start preview footage (still present in the ring) must fail closed.
    let prestart = intent(&target, plan.plan_id, 10000, 16000);
    assert_eq!(
        r.pilot.save_step(Request::Save(prestart), &desk_binding),
        Expired.bounds(Some(b.oldest_ms), Some(b.wall_ms))
    );
    assert_eq!(entries(tmp.path(), "objects"), 0);
    // Saving a valid post-anchor range succeeds cleanly.
    let valid = intent(&target, plan.plan_id, b.oldest_ms, b.oldest_ms + 3000);
    assert!(matches!(
        r.pilot.save_step(Request::Save(valid), &desk_binding),
        Reply::Saved { .. }
    ));
}

#[cfg(unix)]
#[test]
fn crash_leftover_cleanup_removes_only_verified_save_temps_and_preserves_retry() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("library");
    let r = rig(&root);
    let (_src, t, p) = r.program(15);
    let first = intent(&t, p.plan_id, 3000, 9000);
    let Reply::Saved {
        take_id,
        object_sha256,
        ..
    } = step(&r, Request::Save(first.clone()))
    else {
        panic!("expected saved clip");
    };
    let object = root.join(format!("objects/{object_sha256}.mp4"));
    let manifest = root.join(format!("takes/{take_id}.json"));
    let receipt = root.join(format!("ops/{}.json", first.operation_id));
    drop(r);

    // Simulate a crash between manifest publication and receipt rename, plus stray `.save-` temps
    // in every folder that uses `publish_json`.
    fs::remove_file(&receipt).unwrap();
    let owned_temps = [
        root.join(".save-Ab12Cd"),
        root.join("takes/.save-Ef34Gh"),
        root.join("ops/.save-Ij56Kl"),
        root.join("releases/.save-Mn78Op"),
    ];
    for path in &owned_temps {
        fs::write(path, b"{\"partial\":true}").unwrap();
    }

    // Must never be deleted: symlinks, directories, loose names, oversized files, finished clips.
    let link_in_takes = root.join("takes/.save-Sy12Mk");
    symlink(&object, &link_in_takes).unwrap();
    let dir_in_ops = root.join("ops/.save-Di12Rt");
    fs::create_dir(&dir_in_ops).unwrap();
    let nested_file = dir_in_ops.join("keep.txt");
    fs::write(&nested_file, b"keep").unwrap();
    let loose_names = [
        root.join("takes/.save-notes.txt"),
        root.join("takes/.save-12345"),
        root.join("takes/.save-1234567"),
        root.join("ops/.save-ab_123"),
        root.join("releases/.save-backup.json"),
    ];
    for path in &loose_names {
        fs::write(path, b"keep").unwrap();
    }
    let oversized = root.join("takes/.save-Bi12Gg");
    fs::write(&oversized, vec![b'x'; 16 * 1024 + 1]).unwrap();
    let unreadable = root.join("ops/.save-No12Rd");
    fs::write(&unreadable, b"keep").unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let pending_release = root.join(format!("releases/{}.pending.json", "a".repeat(32)));
    fs::write(&pending_release, b"{}").unwrap();

    let r = rig(&root);
    for path in &owned_temps {
        assert!(
            !path.exists(),
            "expected leftover removed: {}",
            path.display()
        );
    }
    assert!(link_in_takes.is_symlink());
    assert!(object.is_file());
    assert!(manifest.is_file());
    assert!(dir_in_ops.is_dir() && nested_file.is_file());
    for path in &loose_names {
        assert!(path.is_file(), "loose name must stay: {}", path.display());
    }
    assert!(oversized.is_file());
    // A file that cannot be checked stays, and the saved clips still open.
    assert!(unreadable.is_file());
    assert!(pending_release.is_file());

    // Check / Retry with the same operation ID still finishes the receipt without duplicating.
    assert!(matches!(step(&r, status(&first)), Reply::NotFound { .. }));
    assert!(matches!(
        step(&r, Request::Save(first.clone())),
        Reply::Saved {
            take_id: ref id,
            reused: true,
            ..
        } if *id == take_id
    ));
    assert!(receipt.is_file());
    assert_eq!(entries(&root, "objects"), 1);

    // Brand-new private folder with an unfinished marker temp recovers cleanly on Linux.
    let marker_crash = tmp.path().join("marker-crash");
    fs::create_dir(&marker_crash).unwrap();
    fs::set_permissions(&marker_crash, fs::Permissions::from_mode(0o700)).unwrap();
    let marker_tmp = marker_crash.join(".save-Mk12Er");
    fs::write(&marker_tmp, b"{\"schema_version\":1").unwrap();
    drop(Store::open_fixture(&marker_crash).unwrap());
    assert!(!marker_tmp.exists());
    assert!(marker_crash.join(".retakeforge-dvr-library.json").is_file());

    // Foreign folders (non-private, loose `.save-*`, or symlink `.save-XXXXXX`) are still refused.
    let non_private = tmp.path().join("foreign-mode");
    fs::create_dir(&non_private).unwrap();
    fs::set_permissions(&non_private, fs::Permissions::from_mode(0o755)).unwrap();
    let foreign_tmp = non_private.join(".save-Mk12Er");
    fs::write(&foreign_tmp, b"keep").unwrap();
    assert!(Store::open_fixture(&non_private).is_err());
    assert!(foreign_tmp.is_file());

    let foreign_loose = tmp.path().join("foreign-loose");
    fs::create_dir(&foreign_loose).unwrap();
    fs::set_permissions(&foreign_loose, fs::Permissions::from_mode(0o700)).unwrap();
    let loose_marker = foreign_loose.join(".save-notes.txt");
    fs::write(&loose_marker, b"keep").unwrap();
    assert!(Store::open_fixture(&foreign_loose).is_err());
    assert!(loose_marker.is_file());

    let foreign_large = tmp.path().join("foreign-large");
    fs::create_dir(&foreign_large).unwrap();
    fs::set_permissions(&foreign_large, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        foreign_large.join(".save-Bi12Gg"),
        vec![b'x'; 16 * 1024 + 1],
    )
    .unwrap();
    assert!(Store::open_fixture(&foreign_large).is_err());

    let foreign_link = tmp.path().join("foreign-link");
    fs::create_dir(&foreign_link).unwrap();
    fs::set_permissions(&foreign_link, fs::Permissions::from_mode(0o700)).unwrap();
    let link_marker = foreign_link.join(".save-Mk12Er");
    symlink(&foreign_tmp, &link_marker).unwrap();
    assert!(Store::open_fixture(&foreign_link).is_err());
    assert!(link_marker.is_symlink());
    assert!(foreign_tmp.is_file());
}
