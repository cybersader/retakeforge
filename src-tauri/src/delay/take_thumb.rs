//! Pull-only poster and filmstrip thumbnails for saved Takes.
//! Pure function of immutable saved objects, cached only in RAM inside Private Review.
use super::playhead::{Pilot, VerifiedBinding};
use super::review;
use super::save_wire::Disabled;
use super::take_thumb_wire::{
    sample_strip, Code, FrameSpanDto, Reply, Request, ThumbSize, MAX_STRIP_TILES,
};
use super::thumb;
use crate::stitcher::fmp4::paired_keyframes;
use base64::Engine;
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::sync::Arc;
use tauri::Manager;

const MAX_CACHE_ENTRIES: usize = 96;
const MAX_CACHE_BYTES: usize = 8 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CacheKey {
    pub sha256: String,
    pub gop: u32,
    pub size: ThumbSize,
}

struct CachedTile {
    start_ms: u64,
    end_ms: u64,
    jpeg: Arc<[u8]>,
}

struct Entry {
    key: CacheKey,
    tile: CachedTile,
}

#[derive(Default)]
pub(super) struct Cache {
    tiles: VecDeque<Entry>,
    bytes: usize,
}

impl Cache {
    pub fn get(&mut self, key: &CacheKey) -> Option<(u64, u64, Arc<[u8]>)> {
        let pos = self.tiles.iter().position(|e| &e.key == key)?;
        let entry = self.tiles.remove(pos)?;
        let out = (
            entry.tile.start_ms,
            entry.tile.end_ms,
            entry.tile.jpeg.clone(),
        );
        self.tiles.push_back(entry);
        Some(out)
    }

    pub fn insert(&mut self, key: CacheKey, start_ms: u64, end_ms: u64, jpeg: Arc<[u8]>) {
        if jpeg.len() > MAX_CACHE_BYTES {
            return;
        }
        if let Some(pos) = self.tiles.iter().position(|e| e.key == key) {
            if let Some(old) = self.tiles.remove(pos) {
                self.bytes = self.bytes.saturating_sub(old.tile.jpeg.len());
            }
        }
        while self.tiles.len() >= MAX_CACHE_ENTRIES
            || self.bytes.saturating_add(jpeg.len()) > MAX_CACHE_BYTES
        {
            let Some(old) = self.tiles.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(old.tile.jpeg.len());
        }
        self.bytes += jpeg.len();
        self.tiles.push_back(Entry {
            key,
            tile: CachedTile {
                start_ms,
                end_ms,
                jpeg,
            },
        });
    }

    pub fn clear(&mut self) {
        self.tiles.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    pub fn usage(&self) -> (usize, usize) {
        (self.tiles.len(), self.bytes)
    }
}

enum Admission {
    Closed,
    Ready(review::Dispatch, u64),
}

fn admit(pilot: Option<&Pilot>, request: &Request) -> Result<Admission, Reply> {
    let pilot = pilot.ok_or(Reply::Disabled {
        reason: Disabled::NotPilot,
    })?;
    if matches!(request, Request::Close {}) {
        pilot.review.close_thumbs();
        return Ok(Admission::Closed);
    }
    if pilot.saves.dispatch.available_permits() < 4 {
        return Err(Code::Busy.reject());
    }
    let (ticket, epoch) = pilot
        .review
        .admit_thumb(&pilot.review_thumb_permit)
        .map_err(|code| Code::from(code).reject())?;
    Ok(Admission::Ready(ticket, epoch))
}

struct Fence<'a> {
    pilot: &'a Pilot,
    ticket: review::Dispatch,
    epoch: u64,
    caller: &'a dyn Fn() -> Option<VerifiedBinding>,
    #[cfg(test)]
    after_decode: &'a dyn Fn(),
}

impl Fence<'_> {
    fn check<T>(&self, action: impl FnOnce(&mut Cache) -> T) -> Result<T, Code> {
        self.pilot
            .with_thumbs((self.caller)(), &self.ticket, self.epoch, action)
            .map_err(Code::from)
    }

    fn is_current(&self) -> bool {
        self.pilot.review.is_thumb_current(&self.ticket, self.epoch)
    }

    fn run(&self, request: Request) -> Result<Reply, Code> {
        self.check(|_| ())?;
        let store = match self.pilot.saves.library() {
            Some(Err(reason)) => return Ok(Reply::Disabled { reason: *reason }),
            None => return Err(Code::NotReady),
            Some(Ok(store)) => store,
        };
        if !cfg!(feature = "media-craft") {
            return Err(Code::Unsupported);
        }
        match request {
            Request::Close {} => Ok(Reply::Closed {}),
            Request::Index { take_id } => {
                let (_, duration_ms, gops) = store.thumb_index(&take_id).map_err(map_store_err)?;
                let frames: Vec<FrameSpanDto> = gops
                    .iter()
                    .enumerate()
                    .map(|(i, &(start_ms, end_ms))| FrameSpanDto {
                        gop: i as u32,
                        start_ms,
                        end_ms,
                    })
                    .collect();
                let strip = sample_strip(frames.len(), MAX_STRIP_TILES);
                let reply = Reply::Indexed {
                    take_id,
                    duration_ms,
                    frames,
                    strip,
                };
                self.check(|_| reply)
            }
            Request::Tile { take_id, gop, size } => {
                let (width, height) = size.dimensions();
                let manifest_sha = store.thumb_manifest_sha(&take_id).map_err(map_store_err)?;
                let key = CacheKey {
                    sha256: manifest_sha,
                    gop,
                    size,
                };
                if let Some((start_ms, end_ms, cached)) = self.check(|c| c.get(&key))? {
                    let reply =
                        tile_reply(take_id, gop, start_ms, end_ms, size, width, height, &cached);
                    return self.check(|_| reply);
                }

                let (sha256, duration_ms, gops) =
                    store.thumb_index(&take_id).map_err(map_store_err)?;
                let Some(&(start_ms, end_ms)) = gops.get(gop as usize) else {
                    return Err(Code::InvalidFrame);
                };
                let key = CacheKey {
                    sha256: sha256.clone(),
                    gop,
                    size,
                };
                if let Some((c_start, c_end, cached)) = self.check(|c| c.get(&key))? {
                    let reply =
                        tile_reply(take_id, gop, c_start, c_end, size, width, height, &cached);
                    return self.check(|_| reply);
                }
                let (_, bytes) = store
                    .read_take_object_range(&take_id, &sha256, None)
                    .map_err(map_store_err)?;
                let keyframes = paired_keyframes(&bytes, duration_ms).ok_or(Code::StorageError)?;
                let frame = keyframes
                    .frames
                    .get(gop as usize)
                    .filter(|f| f.start_ms == start_ms && f.end_ms == end_ms)
                    .ok_or(Code::StorageError)?;
                let avcc = keyframes.avcc.to_vec();
                let idr = frame.idr.to_vec();
                drop(bytes);

                let decoded = thumb::decode_saved(&avcc, &idr, width, height, || {
                    if !self.pilot.review.is_current(&self.ticket) {
                        Err(403)
                    } else if !self.is_current() {
                        Err(503)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|status| match status {
                    403 => Code::Denied,
                    503 => Code::Busy,
                    _ => Code::Undecodable,
                })?;

                #[cfg(test)]
                {
                    self.pilot
                        .review_thumb_decodes
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    (self.after_decode)();
                }

                let jpeg: Arc<[u8]> = Arc::from(decoded);
                let reply = tile_reply(take_id, gop, start_ms, end_ms, size, width, height, &jpeg);
                self.check(|c| {
                    c.insert(key, start_ms, end_ms, jpeg);
                    reply
                })
            }
        }
    }
}

fn tile_reply(
    take_id: String,
    gop: u32,
    start_ms: u64,
    end_ms: u64,
    size: ThumbSize,
    width: usize,
    height: usize,
    jpeg: &[u8],
) -> Reply {
    Reply::Tile {
        take_id,
        gop,
        start_ms,
        end_ms,
        size,
        width: width as u32,
        height: height as u32,
        jpeg_b64: base64::engine::general_purpose::STANDARD.encode(jpeg),
    }
}

fn map_store_err(error: std::io::Error) -> Code {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof => Code::NotFound,
        _ => Code::StorageError,
    }
}

#[tauri::command]
pub async fn review_thumb_step(request: Request, window: tauri::WebviewWindow) -> Reply {
    let state = window.state::<crate::AppState>();
    let (ticket, epoch) = match admit(state.pilot.as_ref(), &request) {
        Ok(Admission::Closed) => return Reply::Closed {},
        Ok(Admission::Ready(ticket, epoch)) => (ticket, epoch),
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
            epoch,
            caller: &|| VerifiedBinding::verify_review(&window),
            #[cfg(test)]
            after_decode: &|| {},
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
    use crate::delay::{meta_wire, review_wire, save, save_store::Store, save_wire};
    use sha2::{Digest, Sha256};
    use std::collections::{BTreeMap, HashSet};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::Instant;
    use tempfile::TempDir;

    fn make_pilot_from_flv(root: &Path, flv: &[u8], repeat_gops: usize) -> (Arc<Pilot>, String) {
        let id = |s: &str| SourceId::parse_hex(&s.repeat(32)).unwrap();
        let mut pilot = Pilot::new(id("1"), id("2"), id("3"), Arc::new(Instant::now())).unwrap();
        pilot.saves = save::Service::for_test(Store::open_fixture(root).unwrap());
        let mut tx = pilot.feed.publish().unwrap();
        let mut rest = &flv[13..];
        let mut video_frames = Vec::new();
        let mut audio_frames = Vec::new();
        while rest.len() >= 15 {
            let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let tag = &rest[11..11 + len];
            match (rest[0], rest[12]) {
                (8 | 9, 0) => tx.packet(rest[0] == 9, 0, tag).unwrap(),
                (9, 1) => video_frames.push(tag),
                (8, 1) => audio_frames.push(tag),
                _ => {}
            }
            rest = &rest[15 + len..];
        }
        // Build `repeat_gops` distinct GOPs by feeding video_frames repeatedly.
        let mut gop_video = Vec::new();
        for _ in 0..repeat_gops {
            gop_video.extend(video_frames.iter().copied());
        }
        gop_video.push(video_frames[0]);
        let mut a = 0usize;
        for (i, frame) in gop_video.into_iter().enumerate() {
            let ms = (i * 1000 + 15) / 30;
            while (a * 64 + 1) / 3 <= ms + 23 {
                tx.packet(
                    false,
                    ((a * 64 + 1) / 3) as u32,
                    audio_frames[a % audio_frames.len()],
                )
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
        after_decode: impl Fn(),
    ) -> Reply {
        let (ticket, epoch) = match admit(Some(pilot), &request) {
            Ok(Admission::Closed) => return Reply::Closed {},
            Ok(Admission::Ready(t, e)) => (t, e),
            Err(r) => return r,
        };
        Fence {
            pilot,
            ticket,
            epoch,
            caller: &caller,
            after_decode: &after_decode,
        }
        .run(request)
        .unwrap_or_else(Code::reject)
    }

    fn step(pilot: &Pilot, request: Request) -> Reply {
        step_with(
            pilot,
            request,
            || Some(VerifiedBinding::desk_private()),
            || {},
        )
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

    #[cfg(feature = "media-craft")]
    #[test]
    fn decode_saved_matches_live_tile_and_renders_384x216_poster() {
        let flv = include_bytes!("../../tests/fixtures/media-backend-1080p-grid.flv");
        let mut rest = &flv[13..];
        let mut avc = None;
        while rest.len() >= 15 {
            let n = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let tag = &rest[11..11 + n];
            if rest[0] == 9 && tag.starts_with(&[0x17, 0]) {
                avc = Some(tag);
            }
            if rest[0] == 9 && tag.starts_with(&[0x17, 1]) {
                let header = avc.unwrap();
                let live = thumb::decode(header, tag, || Ok(())).unwrap();
                let saved_tile =
                    thumb::decode_saved(&header[5..], &tag[5..], 192, 108, || Ok(())).unwrap();
                assert_eq!(live, saved_tile);

                let poster =
                    thumb::decode_saved(&header[5..], &tag[5..], 384, 216, || Ok(())).unwrap();
                assert!(thumb::valid_jpeg_sized(&poster, 384, 216));
                assert!(poster
                    .windows(10)
                    .any(|w| w == [0xff, 0xc0, 0, 17, 8, 0, 216, 1, 128, 3]));
                return;
            }
            rest = &rest[15 + n..];
        }
        panic!("missing 1080p grid fixture IDR");
    }

    #[test]
    fn paired_keyframes_matches_intervals_and_rejects_malformed() {
        let flv = include_bytes!("../../tests/fixtures/media-backend.flv");
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot_from_flv(dir.path(), flv, 2);
        let store = pilot.saves.library().unwrap().as_ref().unwrap();
        let (sha, duration_ms, gops) = store.thumb_index(&take_id).unwrap();
        let (_, bytes) = store.read_take_object_range(&take_id, &sha, None).unwrap();
        let kf = paired_keyframes(&bytes, duration_ms).unwrap();
        let spans: Vec<(u64, u64)> = kf.frames.iter().map(|f| (f.start_ms, f.end_ms)).collect();
        assert_eq!(spans, gops.as_ref());
        assert!(!kf.avcc.is_empty());
        assert!(kf.frames.iter().all(|f| !f.idr.is_empty()));
        assert!(paired_keyframes(&bytes[..bytes.len() - 10], duration_ms).is_none());
        assert!(paired_keyframes(&vec![0u8; (17 << 20) + 1], duration_ms).is_none());
    }

    #[cfg(feature = "media-craft")]
    #[test]
    fn index_tiles_cache_revocation_and_core_immutability() {
        let flv = include_bytes!("../../tests/fixtures/media-backend.flv");
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot_from_flv(dir.path(), flv, 2);
        let before = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases", "meta"],
        );

        let t0 = Instant::now();
        let idx = step(
            &pilot,
            Request::Index {
                take_id: take_id.clone(),
            },
        );
        let index_ms = t0.elapsed().as_millis();
        let frames = match idx {
            Reply::Indexed { frames, strip, .. } => {
                assert!(frames.len() >= 2);
                assert_eq!(strip.len(), frames.len().min(MAX_STRIP_TILES));
                frames
            }
            other => panic!("expected indexed, got {other:?}"),
        };

        let mut seen_sizes = HashSet::new();
        for f in &frames {
            for size in [ThumbSize::Poster, ThumbSize::Tile] {
                let t = Instant::now();
                let rep = step(
                    &pilot,
                    Request::Tile {
                        take_id: take_id.clone(),
                        gop: f.gop,
                        size,
                    },
                );
                let dt = t.elapsed().as_millis();
                match rep {
                    Reply::Tile {
                        gop,
                        start_ms,
                        end_ms,
                        width,
                        height,
                        jpeg_b64,
                        ..
                    } => {
                        assert_eq!(gop, f.gop);
                        assert_eq!((start_ms, end_ms), (f.start_ms, f.end_ms));
                        let jpeg = base64::engine::general_purpose::STANDARD
                            .decode(jpeg_b64.as_bytes())
                            .unwrap();
                        assert!(thumb::valid_jpeg_sized(
                            &jpeg,
                            width as usize,
                            height as usize
                        ));
                        seen_sizes.insert((width, height));
                        assert!(dt < 5000, "decode took too long: {dt}ms");
                    }
                    other => panic!("expected tile, got {other:?}"),
                }
            }
        }
        assert!(index_ms < 5000);
        assert!(seen_sizes.contains(&(384, 216)));
        assert!(seen_sizes.contains(&(192, 108)));

        let decodes_before_hit = pilot.review_thumb_decodes.load(Relaxed);
        let hit = step(
            &pilot,
            Request::Tile {
                take_id: take_id.clone(),
                gop: 0,
                size: ThumbSize::Poster,
            },
        );
        assert!(matches!(hit, Reply::Tile { .. }));
        assert_eq!(pilot.review_thumb_decodes.load(Relaxed), decodes_before_hit);

        // Close wipes cache cleanly
        assert_eq!(step(&pilot, Request::Close {}), Reply::Closed {});
        assert_eq!(pilot.review.thumb_usage(), (0, 0));

        // Revocation mid-decode returns Denied and leaves cache empty
        let revoked_mid = step_with(
            &pilot,
            Request::Tile {
                take_id: take_id.clone(),
                gop: 0,
                size: ThumbSize::Poster,
            },
            || Some(VerifiedBinding::desk_private()),
            || pilot.review.revoke(),
        );
        assert_eq!(revoked_mid, Code::Denied.reject());
        assert_eq!(pilot.review.thumb_usage(), (0, 0));

        let after = snapshot_tree(
            dir.path(),
            &["objects", "takes", "ops", "trims", "releases", "meta"],
        );
        assert_eq!(before, after);
    }

    #[test]
    fn cache_evicts_lru_and_bounds_entries_and_bytes() {
        let mut cache = Cache::default();
        for i in 0..100u32 {
            cache.insert(
                CacheKey {
                    sha256: "a".repeat(64),
                    gop: i,
                    size: ThumbSize::Tile,
                },
                u64::from(i) * 1000,
                u64::from(i + 1) * 1000,
                Arc::from(vec![0u8; 1024]),
            );
        }
        assert_eq!(cache.usage().0, MAX_CACHE_ENTRIES);
        assert!(cache.usage().1 <= MAX_CACHE_BYTES);
        assert!(cache
            .get(&CacheKey {
                sha256: "a".repeat(64),
                gop: 0,
                size: ThumbSize::Tile,
            })
            .is_none());
        assert!(cache
            .get(&CacheKey {
                sha256: "a".repeat(64),
                gop: 99,
                size: ThumbSize::Tile,
            })
            .is_some());
    }

    #[test]
    fn permits_isolation_refusals_and_handler_registration() {
        assert_eq!(
            include_str!("../main.rs")
                .matches("delay::take_thumb::review_thumb_step,")
                .count(),
            2
        );
        assert!(matches!(
            admit(None, &Request::Close {}),
            Err(Reply::Disabled {
                reason: Disabled::NotPilot
            })
        ));

        let flv = include_bytes!("../../tests/fixtures/media-backend.flv");
        let dir = TempDir::new().unwrap();
        let (pilot, take_id) = make_pilot_from_flv(dir.path(), flv, 1);

        // Hold review_thumb_permit -> thumb is busy, heartbeat & OpenMedia & meta_step stay unstarved
        let _held = pilot
            .review_thumb_permit
            .clone()
            .try_acquire_owned()
            .unwrap();
        assert_eq!(
            step(
                &pilot,
                Request::Index {
                    take_id: take_id.clone()
                }
            ),
            Code::Busy.reject()
        );
        let hb_req = review_wire::Request::Describe {};
        let hb_t = pilot.review.admit(&hb_req).unwrap();
        assert!(matches!(
            pilot.dispatch_review(hb_t, hb_req, || Some(VerifiedBinding::desk_private())),
            review_wire::Reply::Ready { .. }
        ));
        let open_req = review_wire::Request::OpenMedia {
            take_id: take_id.clone(),
        };
        let open_t = pilot.review.admit(&open_req).unwrap();
        assert!(matches!(
            pilot.dispatch_review(open_t, open_req, || Some(VerifiedBinding::desk_private())),
            review_wire::Reply::MediaGrant { .. }
        ));
        let meta_t = pilot.review.admit_observer(&pilot.meta_permit).unwrap();
        assert!(pilot.review.is_current(&meta_t));
        drop(_held);

        // Save in flight -> busy
        let _save = pilot.saves.dispatch.clone().try_acquire_owned().unwrap();
        assert_eq!(
            step(
                &pilot,
                Request::Index {
                    take_id: take_id.clone()
                }
            ),
            Code::Busy.reject()
        );
        drop(_save);

        // Invalid frame, not found, denied
        assert_eq!(
            step(
                &pilot,
                Request::Tile {
                    take_id: take_id.clone(),
                    gop: 89,
                    size: ThumbSize::Tile,
                },
            ),
            Code::InvalidFrame.reject()
        );
        assert_eq!(
            step(
                &pilot,
                Request::Index {
                    take_id: "9".repeat(32),
                },
            ),
            Code::NotFound.reject()
        );
        assert_eq!(
            step_with(&pilot, Request::Index { take_id }, || None, || {},),
            Code::Denied.reject()
        );
        let _ = meta_wire::Code::Busy;
    }
}
