//! Moving live video for a private screen, from pictures that are only a moment old. It never touches the reader,
//! its grants or the media permit, so it cannot hold up the delayed picture.
use super::media::status;
use super::playhead::{Pilot, VerifiedBinding};
use super::wire::ReadError;
use crate::rtmp::dvr::slept_since;
use crate::stitcher::fmp4::stage;
use std::sync::{
    atomic::{AtomicU64, Ordering::SeqCst},
    Mutex, TryLockError,
};
use std::time::Duration;
use tokio::sync::OwnedSemaphorePermit;

/// On Linux, asking the system about its screens can take a moment, so one good answer counts for several requests.
/// A changed screen ends it at once, because the system tells and the ports are read each time. Windows and macOS
/// have nothing like that here, so there every request looks at the screens again.
pub(super) const PASS_MS: u64 = if cfg!(target_os = "linux") { 250 } else { 0 };
/// Without a new picture for this long, nothing is live.
const EDGE_MAX_AGE_MS: u64 = 1000;
/// Asking for frames after this sentinel continues from the last picture served in the same run,
/// so the page can reuse one URL instead of accumulating one WebKitGTK entry per poll.
const NEXT_AFTER: u64 = u64::MAX;

/// Retries brief lock contention from ingest or delay queries without blocking the delayed player.
fn try_briefly<T, E>(
    mut attempt: impl FnMut() -> Result<T, E>,
    should_retry: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let mut n = 0u8;
    loop {
        match attempt() {
            Ok(value) => return Ok(value),
            Err(err) if n == 19 || !should_retry(&err) => return Err(err),
            Err(_) if n < 4 => std::thread::yield_now(),
            Err(_) => std::thread::sleep(Duration::from_millis(1)),
        }
        n += 1;
    }
}

/// When the screen was last seen to be private. Nothing waits for a check of the screen: the lock is only held
/// to read or write the answer.
#[derive(Default)]
pub(super) struct Pass {
    seen: Mutex<Option<Seen>>,
    cursor: Mutex<Option<(Run, u64)>>,
    /// Counts everything that makes an earlier answer worthless, so a check that was already running is not kept.
    turn: AtomicU64,
    /// Counts only the changes of screens and window. No pictures that were asked for before one leave after it.
    screens: AtomicU64,
}
#[derive(Clone, Copy)]
struct Seen {
    at: u64,
    slept: u64,
    ports: u64,
}
impl Pass {
    pub(super) fn forget(&self) {
        self.turn.fetch_add(1, SeqCst);
        if let Ok(mut seen) = self.seen.lock() {
            *seen = None;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveGet {
    /// The header of the video, and which run of the source it belongs to.
    Init,
    /// The pictures of that run after this number. Zero begins at the newest keyframe.
    Frames { run: Run, after: u64 },
}
/// One uninterrupted run of the source. Its pictures fit one player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub generation: u64,
    pub publisher: u64,
    pub codec: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LivePart {
    pub run: Run,
    /// Ask for the pictures after this one next.
    pub last: u64,
    /// Only with the header.
    pub codec: Option<String>,
    /// Empty if there is no new picture yet.
    pub bytes: Vec<u8>,
}

impl Pilot {
    /// The system says that the screens or the window changed. Whatever was known about them is worthless.
    pub(crate) fn screens_changed(&self) {
        self.live_pass.screens.fetch_add(1, SeqCst);
        self.clear_live_still();
    }
    pub(crate) fn reserve_live(&self) -> Result<OwnedSemaphorePermit, u16> {
        self.live_permit
            .clone()
            .try_acquire_owned()
            .map_err(|_| 503)
    }
    fn live_allowed(&self, caller: impl Fn() -> Option<VerifiedBinding>) -> Result<(), u16> {
        let pass = &self.live_pass;
        let turn = pass.turn.load(SeqCst);
        let now = Seen {
            at: self.feed.now(),
            slept: self.feed.slept(),
            ports: super::screen_events::ports(),
        };
        let seen = *pass.seen.lock().map_err(|_| 503u16)?;
        if seen.is_some_and(|s| {
            now.at.checked_sub(s.at).is_some_and(|age| age < PASS_MS)
                && s.ports == now.ports
                && !slept_since(s.slept, now.slept)
        }) {
            return Ok(());
        }
        let binding = caller()
            .filter(VerifiedBinding::private_review_allowed)
            .ok_or(403u16)?;
        let reg = try_briefly(
            || self.registry.try_lock(),
            |e| matches!(e, TryLockError::WouldBlock),
        )
        .map_err(|_| 503u16)?;
        if binding.epoch() != reg.target.binding_epoch {
            return Err(403);
        }
        let mut seen = pass.seen.lock().map_err(|_| 503u16)?;
        *seen = (turn == pass.turn.load(SeqCst)).then_some(now);
        Ok(())
    }
    pub(crate) fn serve_live(
        &self,
        get: LiveGet,
        _permit: OwnedSemaphorePermit,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Result<LivePart, u16> {
        let screens = self.live_pass.screens.load(SeqCst);
        self.live_allowed(caller)?;
        let part = self.live_part(get)?;
        if screens != self.live_pass.screens.load(SeqCst) {
            return Err(503);
        }
        Ok(part)
    }
    fn live_part(&self, get: LiveGet) -> Result<LivePart, u16> {
        {
            // The delayed picture may already be on a mirrored screen that nobody has asked about again.
            let reg = try_briefly(
                || self.registry.try_lock(),
                |e| matches!(e, TryLockError::WouldBlock),
            )
            .map_err(|_| 503u16)?;
            if reg.target.binding_epoch == 0
                || reg
                    .active
                    .as_ref()
                    .is_some_and(|a| a.binding.is_hdmi_mirror())
            {
                return Err(403);
            }
        }
        let (now, run, init) = {
            let view = try_briefly(
                || self.feed.try_save_view(),
                |e| matches!(e, ReadError::Unavailable),
            )
            .map_err(|e| match e {
                ReadError::SignalLost => 404,
                other => status(other),
            })?;
            let init = view.init_shared().ok_or(404u16)?;
            let fresh = view
                .edge()
                .and_then(|(_, at)| view.now.checked_sub(at))
                .is_some_and(|age| age < EDGE_MAX_AGE_MS);
            if !fresh {
                return Err(404);
            }
            let run = Run {
                generation: view.generation(),
                publisher: view.publisher_epoch(),
                codec: view.codec_epoch(),
            };
            (view.now, run, init)
        };
        match get {
            LiveGet::Init => {
                let headers = init.header_bytes().ok_or(422u16)?;
                let (Some(avc), Some(aac)) = headers else {
                    return Err(422);
                };
                let bytes = stage::init(stage::Track::Video, &avc, &aac).map_err(status)?;
                let codec = format!("avc1.{:02X}{:02X}{:02X}", avc[6], avc[7], avc[8]);
                // From now on the pictures are kept, so the first question for them finds some.
                let _ = self.feed.live_frames(run.generation, now, 0);
                if let Ok(mut cursor) = self.live_pass.cursor.lock() {
                    *cursor = Some((run, 0));
                }
                Ok(LivePart {
                    run,
                    last: NEXT_AFTER,
                    codec: Some(codec),
                    bytes,
                })
            }
            LiveGet::Frames { run: wanted, after } => {
                if wanted != run {
                    return Err(409);
                }
                let effective_after = if after == NEXT_AFTER {
                    let guard = self.live_pass.cursor.lock().map_err(|_| 503u16)?;
                    match *guard {
                        Some((cur_run, last)) if cur_run == run => last,
                        _ => return Err(410),
                    }
                } else {
                    after
                };
                let frames = self.feed.live_frames(run.generation, now, effective_after);
                // This reader was away for too long. It begins again at the newest keyframe.
                if effective_after > 0 && frames.first().is_some_and(|f| f.n != effective_after + 1)
                {
                    return Err(410);
                }
                // The newest picture waits for the one after it, which says how long it lasts.
                let (last, bytes) = match frames.len() {
                    0 | 1 => (effective_after, Vec::new()),
                    n => (frames[n - 2].n, stage::live(&frames).map_err(status)?),
                };
                if !bytes.is_empty() {
                    if let Ok(mut cursor) = self.live_pass.cursor.lock() {
                        *cursor = Some((run, last));
                    }
                }
                Ok(LivePart {
                    run,
                    last,
                    codec: None,
                    bytes,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::try_briefly;

    #[test]
    fn try_briefly_retries_transient_errors_and_stops_on_fatal() {
        let mut tries = 0u8;
        let ok = try_briefly(
            || {
                tries += 1;
                if tries < 3 {
                    Err(503u16)
                } else {
                    Ok(42)
                }
            },
            |&e| e == 503,
        );
        assert_eq!(ok, Ok(42));
        assert_eq!(tries, 3);

        let mut fatal_tries = 0u8;
        let fatal: Result<(), u16> = try_briefly(
            || {
                fatal_tries += 1;
                Err(404u16)
            },
            |&e| e == 503,
        );
        assert_eq!(fatal, Err(404));
        assert_eq!(fatal_tries, 1);
    }
}
