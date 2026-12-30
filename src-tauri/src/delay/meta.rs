//! Private core Take metadata commands. Shares the display fence, never starves heartbeat.
use super::meta_wire::{Code, Reply, Request};
use super::playhead::{Pilot, VerifiedBinding};
use super::save_store::MetaStoreError;
use super::{review, save_wire::Disabled};
use tauri::Manager;

impl From<MetaStoreError> for Code {
    fn from(error: MetaStoreError) -> Self {
        match error {
            MetaStoreError::NotFound => Self::NotFound,
            MetaStoreError::InvalidMeta => Self::InvalidMeta,
            MetaStoreError::StaleRevision => Self::StaleRevision,
            MetaStoreError::Revoked => Self::Denied,
            MetaStoreError::DiskFull => Self::DiskFull,
            MetaStoreError::StorageError => Self::StorageError,
        }
    }
}

fn admit(pilot: Option<&Pilot>) -> Result<review::Dispatch, Reply> {
    let pilot = pilot.ok_or(Reply::Disabled {
        reason: Disabled::NotPilot,
    })?;
    pilot
        .review
        .admit_observer(&pilot.meta_permit)
        .map_err(|code| Code::from(code).reject())
}

struct Fence<'a> {
    pilot: &'a Pilot,
    ticket: review::Dispatch,
    caller: &'a dyn Fn() -> Option<VerifiedBinding>,
}

impl Fence<'_> {
    fn check<T>(&self, action: impl FnOnce() -> T) -> Result<T, Code> {
        self.pilot
            .with_private_output((self.caller)(), &self.ticket, action)
            .map_err(Code::from)
    }

    fn is_current(&self) -> bool {
        self.pilot.review.is_current(&self.ticket)
    }

    fn run(&self, request: Request) -> Result<Reply, Code> {
        self.check(|| ())?;
        let reply = match self.pilot.saves.library() {
            Some(Err(reason)) => Reply::Disabled { reason: *reason },
            None => return Err(Code::NotReady),
            Some(Ok(store)) => match request {
                Request::ListMeta {} => {
                    let (metas, unreadable) = store.list_meta(|| self.is_current())?;
                    Reply::MetaList { metas, unreadable }
                }
                Request::GetMeta { take_id } => {
                    let meta = store.take_meta(&take_id)?;
                    Reply::Meta { take_id, meta }
                }
                Request::SetMeta {
                    take_id,
                    expected_revision,
                    body,
                } => {
                    let pending = store.prepare_meta(&take_id, expected_revision, body)?;
                    let meta = self.check(|| pending.publish())?.map_err(|e| {
                        if super::save_store::is_disk_full(&e) {
                            Code::DiskFull
                        } else {
                            Code::StorageError
                        }
                    })?;
                    store.sync_meta().map_err(|e| {
                        if super::save_store::is_disk_full(&e) {
                            Code::DiskFull
                        } else {
                            Code::StorageError
                        }
                    })?;
                    Reply::MetaSaved { meta }
                }
                Request::ReplaceDamagedMeta { take_id, body } => {
                    let pending = store.prepare_replace_damaged_meta(&take_id, body)?;
                    let meta = self.check(|| pending.publish())?.map_err(|e| {
                        if super::save_store::is_disk_full(&e) {
                            Code::DiskFull
                        } else {
                            Code::StorageError
                        }
                    })?;
                    store.sync_meta().map_err(|e| {
                        if super::save_store::is_disk_full(&e) {
                            Code::DiskFull
                        } else {
                            Code::StorageError
                        }
                    })?;
                    Reply::MetaSaved { meta }
                }
            },
        };
        self.check(|| reply)
    }
}

#[tauri::command]
pub async fn meta_step(request: Request, window: tauri::WebviewWindow) -> Reply {
    let state = window.state::<crate::AppState>();
    let ticket = match admit(state.pilot.as_ref()) {
        Ok(ticket) => ticket,
        Err(reply) => return reply,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let state = window.state::<crate::AppState>();
        let Some(pilot) = &state.pilot else {
            return Reply::Disabled {
                reason: Disabled::NotPilot,
            };
        };
        Fence {
            pilot,
            ticket,
            caller: &|| VerifiedBinding::verify_review(&window),
        }
        .run(request)
        .unwrap_or_else(Code::reject)
    })
    .await
    .unwrap_or_else(|_| Code::StorageError.reject())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::buffer::SourceId;
    use crate::delay::meta_wire::{KeepStatus, MarkerDto, MarkerKind, MetaBody};
    use crate::delay::playhead::{Pilot, VerifiedBinding};
    use crate::delay::{review_wire, save, save_store::Store, save_wire};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;
    use tempfile::TempDir;

    fn make_pilot(root: &Path, exports: Option<&Path>) -> (Arc<Pilot>, String) {
        let id = |s: &str| SourceId::parse_hex(&s.repeat(32)).unwrap();
        let mut pilot = Pilot::new(id("1"), id("2"), id("3"), Arc::new(Instant::now())).unwrap();
        let store = match exports {
            Some(exp) => Store::export_fixture(root, exp).unwrap(),
            None => Store::open_fixture(root).unwrap(),
        };
        pilot.saves = save::Service::for_test(store);

        let mut tx = pilot.feed.publish().unwrap();
        let mut rest = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
        let (mut video, mut audio) = (Vec::new(), Vec::new());
        while rest.len() >= 15 {
            let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let packet = &rest[11..11 + len];
            match (rest[0], rest[12]) {
                (8 | 9, 0) => tx.packet(rest[0] == 9, 0, packet).unwrap(),
                (9, 1) => video.push(packet),
                (8, 1) => audio.push(packet),
                _ => (),
            }
            rest = &rest[15 + len..];
        }
        video.push(video[0]);
        let mut a = 0;
        for (i, frame) in video.into_iter().enumerate() {
            let ms = (i * 1000 + 15) / 30;
            while (a * 64 + 1) / 3 <= ms + 23 {
                tx.packet(false, ((a * 64 + 1) / 3) as u32, audio[a])
                    .unwrap();
                a += 1;
            }
            tx.packet(true, ms as u32, frame).unwrap();
        }
        let (rows, init, origin) = {
            let view = pilot.feed.view().unwrap();
            let init = view.init_shared().unwrap();
            let rows: Vec<_> = view
                .snapshot()
                .unwrap()
                .into_iter()
                .map(|row| {
                    let payload = view.observe(&row, &init).unwrap();
                    (row, payload)
                })
                .collect();
            (rows, init, view.audio_origin())
        };
        let intent = save_wire::Intent {
            operation_id: "4".repeat(64),
            nonce: "4".repeat(32),
            station_id: "local-program".into(),
            session_id: "2".repeat(32),
            source_id: "3".repeat(32),
            run: None,
            start_ms: rows[0].0.video_ms[0],
            end_ms: rows.last().unwrap().0.next_video_ms,
            source_mode: save_wire::SourceMode::LiveDelay,
            revision: 1,
            plan_id: "1".repeat(32),
        };
        let pin = save::Pin { rows, init, origin };
        let reply = pilot
            .saves
            .library()
            .unwrap()
            .as_ref()
            .unwrap()
            .commit(intent, pin)
            .unwrap();
        let take_id = match reply {
            save_wire::Reply::Saved { take_id, .. } => take_id,
            other => panic!("expected saved take, got {other:?}"),
        };
        (Arc::new(pilot), take_id)
    }

    fn step_with(
        pilot: &Pilot,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Reply {
        let ticket = match admit(Some(pilot)) {
            Ok(t) => t,
            Err(r) => return r,
        };
        Fence {
            pilot,
            ticket,
            caller: &caller,
        }
        .run(request)
        .unwrap_or_else(Code::reject)
    }

    fn step(pilot: &Pilot, request: Request) -> Reply {
        step_with(pilot, request, || Some(VerifiedBinding::desk_private()))
    }

    fn snapshot_tree(root: &Path, subdirs: &[&str]) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for sub in subdirs {
            let dir = root.join(sub);
            if !dir.exists() {
                continue;
            }
            for entry in fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_file() {
                    let bytes = fs::read(entry.path()).unwrap();
                    let hash = format!("{:x}", Sha256::digest(&bytes));
                    map.insert(
                        format!("{sub}/{}", entry.file_name().to_string_lossy()),
                        hash,
                    );
                }
            }
        }
        map
    }

    #[test]
    fn set_reopen_and_clear_preserve_core_and_reject_stale_writers() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        let before = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases"],
        );

        assert_eq!(
            step(
                &pilot,
                Request::GetMeta {
                    take_id: take_id.clone()
                }
            ),
            Reply::Meta {
                take_id: take_id.clone(),
                meta: None
            }
        );

        let body = MetaBody {
            keep_status: KeepStatus::Good,
            title: "  Opening run  ".into(),
            note: "Line 1\r\nLine 2".into(),
            tags: vec!["keeper".into(), "desk".into()],
            markers: vec![
                MarkerDto {
                    kind: MarkerKind::Note,
                    at_ms: 800,
                    label: "Check cue".into(),
                },
                MarkerDto {
                    kind: MarkerKind::Highlight,
                    at_ms: 400,
                    label: "".into(),
                },
            ],
        };
        let too_far = MetaBody {
            markers: vec![MarkerDto {
                kind: MarkerKind::Note,
                at_ms: 5000,
                label: "past end".into(),
            }],
            ..Default::default()
        };
        assert_eq!(
            step(
                &pilot,
                Request::SetMeta {
                    take_id: take_id.clone(),
                    expected_revision: 0,
                    body: too_far,
                },
            ),
            Code::InvalidMeta.reject()
        );
        let saved = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body,
            },
        );
        let meta1 = match saved {
            Reply::MetaSaved { meta } => meta,
            other => panic!("expected meta_saved, got {other:?}"),
        };
        assert_eq!(meta1.meta_revision, 1);
        assert_eq!(meta1.body.title, "Opening run");
        assert_eq!(meta1.body.note, "Line 1\nLine 2");
        assert_eq!(meta1.body.markers[0].at_ms, 400);
        assert_eq!(meta1.body.markers[1].at_ms, 800);

        let cleared = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 1,
                body: MetaBody::default(),
            },
        );
        let meta2 = match cleared {
            Reply::MetaSaved { meta } => meta,
            other => panic!("expected cleared meta_saved, got {other:?}"),
        };
        assert_eq!(meta2.meta_revision, 2);
        assert_eq!(meta2.body, MetaBody::default());

        for stale in [0u64, 1] {
            let reply = step(
                &pilot,
                Request::SetMeta {
                    take_id: take_id.clone(),
                    expected_revision: stale,
                    body: MetaBody {
                        title: "stale".into(),
                        ..Default::default()
                    },
                },
            );
            assert_eq!(reply, Code::StaleRevision.reject());
        }

        drop(pilot);
        let reopened = Store::open_fixture(dir.path()).unwrap();
        let reloaded = reopened.take_meta(&take_id).unwrap().unwrap();
        assert_eq!(reloaded.meta_revision, 2);
        assert_eq!(reloaded.body, MetaBody::default());
        assert_eq!(
            reopened
                .prepare_meta(&take_id, 0, MetaBody::default())
                .err(),
            Some(MetaStoreError::StaleRevision)
        );
        assert_eq!(
            reopened
                .prepare_meta(&take_id, 1, MetaBody::default())
                .err(),
            Some(MetaStoreError::StaleRevision)
        );

        let after = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases"],
        );
        assert_eq!(before, after);
    }

    #[test]
    fn only_one_writer_can_claim_a_revision() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        let store = pilot.saves.library().unwrap().as_ref().unwrap();
        let first = store
            .prepare_meta(
                &take_id,
                0,
                MetaBody {
                    title: "first".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        first.publish().unwrap();
        store.sync_meta().unwrap();
        let second = store.prepare_meta(
            &take_id,
            0,
            MetaBody {
                title: "second".into(),
                ..Default::default()
            },
        );
        assert_eq!(second.err(), Some(MetaStoreError::StaleRevision));
    }

    #[test]
    fn damaged_sidecar_is_unreadable_and_never_overwritten() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        let bad_path = dir.path().join("meta").join(format!("{take_id}.json"));
        fs::write(&bad_path, b"{not valid json").unwrap();

        assert_eq!(
            step(&pilot, Request::ListMeta {}),
            Reply::MetaList {
                metas: vec![],
                unreadable: vec![take_id.clone()],
            }
        );
        assert_eq!(
            step(
                &pilot,
                Request::GetMeta {
                    take_id: take_id.clone()
                }
            ),
            Code::StorageError.reject()
        );
        assert_eq!(
            step(
                &pilot,
                Request::SetMeta {
                    take_id: take_id.clone(),
                    expected_revision: 0,
                    body: MetaBody {
                        title: "overwrite".into(),
                        ..Default::default()
                    },
                },
            ),
            Code::StorageError.reject()
        );
        assert_eq!(fs::read(&bad_path).unwrap(), b"{not valid json");
    }

    #[test]
    fn directory_sync_failure_never_acknowledges_a_meta_edit() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        {
            let store = pilot.saves.library().unwrap().as_ref().unwrap();
            *store.fail_next_sync.lock().unwrap() = Some("meta");
        }
        let reply = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body: MetaBody {
                    title: "unsynced".into(),
                    ..Default::default()
                },
            },
        );
        assert_eq!(reply, Code::StorageError.reject());
    }

    #[test]
    fn marker_beyond_duration_is_invalid_and_trim_preserves_markers() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        let duration_ms = pilot
            .saves
            .library()
            .unwrap()
            .as_ref()
            .unwrap()
            .review_take(&take_id)
            .unwrap()
            .0
            .duration_ms;

        let bad = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body: MetaBody {
                    markers: vec![MarkerDto {
                        kind: MarkerKind::Highlight,
                        at_ms: duration_ms + 1,
                        label: "".into(),
                    }],
                    ..Default::default()
                },
            },
        );
        assert_eq!(bad, Code::InvalidMeta.reject());

        let saved = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body: MetaBody {
                    markers: vec![MarkerDto {
                        kind: MarkerKind::Highlight,
                        at_ms: duration_ms,
                        label: "End peak".into(),
                    }],
                    ..Default::default()
                },
            },
        );
        assert!(matches!(saved, Reply::MetaSaved { .. }));

        let trim_req = review_wire::Request::SetTrim {
            take_id: take_id.clone(),
            expected_revision: 0,
            trim_start_ms: 0,
            trim_end_ms: duration_ms / 2,
        };
        let ticket = pilot.review.admit(&trim_req).unwrap();
        let trimmed =
            pilot.dispatch_review(ticket, trim_req, || Some(VerifiedBinding::desk_private()));
        assert!(matches!(trimmed, review_wire::Reply::Trimmed { .. }));

        let after = step(
            &pilot,
            Request::GetMeta {
                take_id: take_id.clone(),
            },
        );
        match after {
            Reply::Meta { meta: Some(m), .. } => {
                assert_eq!(m.meta_revision, 1);
                assert_eq!(m.body.markers[0].at_ms, duration_ms);
            }
            other => panic!("expected preserved marker, got {other:?}"),
        }
    }

    #[test]
    fn meta_edit_keeps_media_grant_and_pending_export_consent_and_filename_private() {
        let dir = TempDir::new().unwrap();
        let exports = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), Some(exports.path()));

        let open_req = review_wire::Request::OpenMedia {
            take_id: take_id.clone(),
        };
        let open_t = pilot.review.admit(&open_req).unwrap();
        let grant =
            pilot.dispatch_review(open_t, open_req, || Some(VerifiedBinding::desk_private()));
        assert!(matches!(grant, review_wire::Reply::MediaGrant { .. }));

        let prep_req = review_wire::Request::PrepareExport {
            take_id: take_id.clone(),
            expected_revision: 0,
        };
        let prep_t = pilot.review.admit(&prep_req).unwrap();
        let prepared =
            pilot.dispatch_review(prep_t, prep_req, || Some(VerifiedBinding::desk_private()));
        let token = match prepared {
            review_wire::Reply::ExportPrepared {
                release_token,
                suggested_filename,
                ..
            } => {
                assert!(!suggested_filename.contains("SecretTitle"));
                release_token
            }
            other => panic!("expected export_prepared, got {other:?}"),
        };

        let saved = step(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body: MetaBody {
                    title: "SecretTitle".into(),
                    ..Default::default()
                },
            },
        );
        assert!(matches!(saved, Reply::MetaSaved { .. }));

        let conf_req = review_wire::Request::ConfirmExport {
            release_token: token,
            take_id: take_id.clone(),
            expected_revision: 0,
            consent_confirmed: true,
        };
        let conf_t = pilot.review.admit(&conf_req).unwrap();
        let exported =
            pilot.dispatch_review(conf_t, conf_req, || Some(VerifiedBinding::desk_private()));
        match exported {
            review_wire::Reply::Exported { filename, .. } => {
                assert!(!filename.contains("SecretTitle"));
            }
            other => panic!("expected exported, got {other:?}"),
        }
    }

    #[test]
    fn privacy_heartbeat_works_while_meta_permit_is_held_and_refuses_mirrored_display() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);

        let _held_meta = pilot.meta_permit.clone().try_acquire_owned().unwrap();
        assert_eq!(step(&pilot, Request::ListMeta {}), Code::Busy.reject());

        let hb_req = review_wire::Request::Describe {};
        let hb_t = pilot.review.admit(&hb_req).unwrap();
        let hb_rep = pilot.dispatch_review(hb_t, hb_req, || Some(VerifiedBinding::desk_private()));
        assert!(matches!(hb_rep, review_wire::Reply::Ready { .. }));
        drop(_held_meta);

        let refused = step_with(
            &pilot,
            Request::SetMeta {
                take_id: take_id.clone(),
                expected_revision: 0,
                body: MetaBody {
                    title: "blocked".into(),
                    ..Default::default()
                },
            },
            || None,
        );
        assert_eq!(refused, Code::Denied.reject());
        assert!(!dir
            .path()
            .join("meta")
            .join(format!("{take_id}.json"))
            .exists());
    }

    #[test]
    fn refuses_symlinked_meta_sidecar_and_ignores_orphans() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);

        let orphan_id = "99999999999999999999999999999999";
        let orphan_path = dir.path().join("meta").join(format!("{orphan_id}.json"));
        fs::write(&orphan_path, b"{}").unwrap();
        assert_eq!(
            step(&pilot, Request::ListMeta {}),
            Reply::MetaList {
                metas: vec![],
                unreadable: vec![]
            }
        );
        assert!(orphan_path.exists());
        assert_eq!(
            step(
                &pilot,
                Request::GetMeta {
                    take_id: orphan_id.into()
                }
            ),
            Code::NotFound.reject()
        );

        let outside = TempDir::new().unwrap();
        let target = outside.path().join("target.json");
        fs::write(&target, b"{}").unwrap();
        let link = dir.path().join("meta").join(format!("{take_id}.json"));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(
            step(
                &pilot,
                Request::GetMeta {
                    take_id: take_id.clone()
                }
            ),
            Code::StorageError.reject()
        );
    }

    #[test]
    fn sweeps_crashed_meta_temps_on_open_and_pins_handler_registration() {
        assert_eq!(
            include_str!("../main.rs")
                .matches("delay::meta::meta_step,")
                .count(),
            2
        );
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        assert!(matches!(
            step(
                &pilot,
                Request::SetMeta {
                    take_id: take_id.clone(),
                    expected_revision: 0,
                    body: MetaBody {
                        title: "Kept".into(),
                        ..Default::default()
                    },
                },
            ),
            Reply::MetaSaved { .. }
        ));
        let stray = dir.path().join("meta").join(".meta-crashed");
        fs::write(&stray, b"partial").unwrap();
        drop(pilot);

        let reopened = Store::open_fixture(dir.path()).unwrap();
        assert!(!stray.exists());
        assert_eq!(
            reopened.take_meta(&take_id).unwrap().unwrap().body.title,
            "Kept"
        );
    }

    #[test]
    fn replace_damaged_meta_recovers_corrupt_or_symlinked_sidecar_and_rejects_healthy_ones() {
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot(dir.path(), None);
        let before = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases"],
        );

        assert_eq!(
            step(
                &pilot,
                Request::ReplaceDamagedMeta {
                    take_id: take_id.clone(),
                    body: MetaBody::default(),
                },
            ),
            Code::StaleRevision.reject()
        );

        let sidecar_path = dir.path().join("meta").join(format!("{take_id}.json"));
        fs::write(&sidecar_path, b"{not valid json").unwrap();
        assert_eq!(
            step(&pilot, Request::ListMeta {}),
            Reply::MetaList {
                metas: vec![],
                unreadable: vec![take_id.clone()],
            }
        );

        let recovered = step(
            &pilot,
            Request::ReplaceDamagedMeta {
                take_id: take_id.clone(),
                body: MetaBody::default(),
            },
        );
        match recovered {
            Reply::MetaSaved { meta } => {
                assert_eq!(meta.meta_revision, 1);
                assert_eq!(meta.body, MetaBody::default());
            }
            other => panic!("expected recovered meta_saved, got {other:?}"),
        }

        assert_eq!(
            step(
                &pilot,
                Request::ReplaceDamagedMeta {
                    take_id: take_id.clone(),
                    body: MetaBody::default(),
                },
            ),
            Code::StaleRevision.reject()
        );

        assert!(matches!(
            step(
                &pilot,
                Request::SetMeta {
                    take_id: take_id.clone(),
                    expected_revision: 1,
                    body: MetaBody {
                        title: "After recovery".into(),
                        ..Default::default()
                    },
                },
            ),
            Reply::MetaSaved { meta } if meta.meta_revision == 2
        ));

        let outside = TempDir::new().unwrap();
        let target = outside.path().join("untouched.json");
        fs::write(&target, b"preserve-me").unwrap();
        fs::remove_file(&sidecar_path).unwrap();
        std::os::unix::fs::symlink(&target, &sidecar_path).unwrap();

        assert!(matches!(
            step(
                &pilot,
                Request::ReplaceDamagedMeta {
                    take_id: take_id.clone(),
                    body: MetaBody::default(),
                },
            ),
            Reply::MetaSaved { meta } if meta.meta_revision == 1
        ));
        assert_eq!(fs::read(&target).unwrap(), b"preserve-me");
        assert!(!fs::symlink_metadata(&sidecar_path)
            .unwrap()
            .file_type()
            .is_symlink());

        let after = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases"],
        );
        assert_eq!(before, after);
    }
}
