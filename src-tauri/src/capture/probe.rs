//! Local compatibility check. No live publisher, camera identifiers in reports or saved media.
use super::{
    flv::FlvReader,
    ipc::*,
    platform, recipe,
    silence::SilenceInjector,
    supervisor::{Control, Pipe},
    Device,
};
use crate::{
    buffer::SourceId,
    delay::required_buffer_seconds_for_delay,
    rtmp::{
        dvr::RowEvidence,
        dvr::{ReadError, MAX_BYTES, MAX_ROWS},
        DvrFeed,
    },
    stitcher::fmp4::stage,
    video::MediaFrame,
};
use std::{
    cell::Cell,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use ProbeIssue::*;

#[derive(Default)]
pub(super) struct Slot {
    serial: u64,
    run: Arc<Run>,
    // Binding evidence belongs to the caller, not the camera worker. A progress
    // update or final seal must never restore the mirror seen at startup.
    mode: Option<CaptureModeDto>,
    hdmi_mirror_ready: Option<bool>,
    pub(super) worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub(super) struct Run {
    control: Control,
    latest: Mutex<ProbeStatusDto>,
}

impl Slot {
    pub(super) fn status(&mut self, mirror: Option<bool>) -> Result<CaptureReply, Reject> {
        let status = self
            .run
            .latest
            .lock()
            .map_err(|_| Reject::Unavailable)?
            .clone();
        self.hdmi_mirror_ready = mirror.or(self.hdmi_mirror_ready);
        Ok(self.reply(status))
    }

    fn reply(&self, mut status: ProbeStatusDto) -> CaptureReply {
        if let Some(mode) = &self.mode {
            // Keep TV advice out of the evaluator's stream-failure checks.
            status.hdmi_mirror_ready = self.hdmi_mirror_ready;
            if self.hdmi_mirror_ready == Some(false) {
                status.issues.push(HdmiNotMirrored);
            }
            if status.verdict.is_some() {
                status.report_json = Some(report(&status, mode));
            }
        }
        CaptureReply::Probe(status)
    }

    pub(super) fn start(
        &mut self,
        device: Device,
        mode: CaptureModeDto,
        target_secs: u32,
        hdmi_mirror_ready: Option<bool>,
        runner: impl FnOnce(&Device, &CaptureModeDto, &Run, &mut ProbeStatusDto) + Send + 'static,
    ) -> Result<CaptureReply, Reject> {
        if self.worker.is_some() {
            return Err(Reject::Busy);
        }
        let serial = self.serial.checked_add(1).ok_or(Reject::Unavailable)?;
        let initial = ProbeStatusDto {
            probe_id: Some(serial.to_string()),
            state: ProbePhase::Running,
            device_name: Some(device.dto.name.clone()),
            mode_label: Some(mode.label.clone()),
            target_secs,
            ..Default::default()
        };
        let run = Arc::new(Run {
            latest: Mutex::new(initial.clone()),
            ..Default::default()
        });
        let shared = run.clone();
        let mut result = initial.clone();
        let report_mode = mode.clone();
        let worker = thread::Builder::new()
            .name("camera-check".into())
            .spawn(move || {
                runner(&device, &mode, &shared, &mut result);
                // Publish terminal state only after the child's Drop has killed and reaped it.
                // A cancel that acquired this lock first wins even at the final seal.
                if let Ok(mut status) = shared.latest.lock() {
                    if shared.control.stopped() {
                        status.state = ProbePhase::Cancelled;
                        status.summary = Some("Camera check cancelled.".into());
                    } else {
                        *status = result;
                    }
                }
            })
            .map_err(|_| Reject::Unavailable)?;
        *self = Self {
            serial,
            run,
            mode: Some(report_mode),
            hdmi_mirror_ready,
            worker: Some(worker),
        };
        Ok(self.reply(initial))
    }

    pub(super) fn cancel(&self, id: u64) -> Result<(), Reject> {
        let status = self.run.latest.lock().map_err(|_| Reject::Unavailable)?;
        if id != self.serial || status.state != ProbePhase::Running {
            return Err(Reject::StaleRun);
        }
        self.run.control.cancel();
        Ok(())
    }

    pub(super) fn close(&self) {
        self.run.control.cancel();
    }
}

impl ProbeIssue {
    fn explanation(self) -> &'static str {
        match self {
            FrameRateDrop => {
                "The camera could not keep a steady frame rate. Try brighter lighting."
            }
            GopTooShort => "The camera sends keyframes too often. Try another camera mode.",
            GopTooLong => "The camera sends keyframes too far apart. Try another camera mode.",
            StreamInterrupted => {
                "The camera stopped sending video. Check its connection and try again."
            }
            IncompatibleStream => {
                "This video format cannot be played back. Try another camera mode."
            }
            EncoderUnavailable => "No video encoder worked. Try another camera mode.",
            HdmiNotMirrored => "Check that the TV mirrors this screen.",
        }
    }
}

// The report is an allowlist, never a redacted copy of the picker or the status.
fn report(s: &ProbeStatusDto, mode: &CaptureModeDto) -> String {
    let format = match mode.pixel_format.as_ref() {
        f @ ("mjpeg" | "h264" | "yuyv422" | "uyvy422" | "nv12") => f,
        _ => "unknown",
    };
    serde_json::json!({
        "schema": "retakeforge.compat-probe.v1", "verdict": s.verdict,
        "mode": {"width": mode.width, "height": mode.height, "fps_num": mode.fps_num,
            "fps_den": mode.fps_den, "pixel_format": format},
        "target_secs": s.target_secs, "elapsed_secs": s.elapsed_secs,
        "selected_encoder": s.selected_encoder, "fallback_used": s.fallback_used,
        "measured_fps_x100": s.measured_fps_x100, "min_gop_ms": s.min_gop_ms,
        "max_gop_ms": s.max_gop_ms, "sealed_gops": s.sealed_gops,
        "dropped_or_gap_events": s.dropped_or_gap_events, "hdmi_mirror_ready": s.hdmi_mirror_ready,
        "attempts": s.attempts, "issues": s.issues,
    })
    .to_string()
}

/// A fresh, bounded two-track feed for each candidate. Only count a GOP when
/// both successors have arrived, not merely when the next IDR appears.
struct ProbeEvaluator {
    /// The camera's own stream reaches the player as it is. Everything else is timed evenly first.
    copy: bool,
    reader: FlvReader,
    sink: SilenceInjector,
    feed: Arc<DvrFeed>,
    sealed: Arc<AtomicBool>,
    admitted_gops: u32,
    frames: u64,
    duration_ms: u64,
    last_frame: Option<Instant>,
}

impl ProbeEvaluator {
    fn new(copy: bool) -> Result<Self, ReadError> {
        let sealed = Arc::new(AtomicBool::new(false));
        let flag = sealed.clone();
        let source = SourceId::mint().map_err(|_| ReadError::Unavailable)?;
        let feed = Arc::new(
            DvrFeed::new(source, Arc::new(Instant::now()))?.with_notices(move |n| {
                if n.sealed.is_some() {
                    flag.store(true, Ordering::Relaxed);
                }
            }),
        );
        Ok(Self {
            copy,
            reader: FlvReader::video_only(),
            sink: SilenceInjector::new(feed.clone(), AudioMode::SilentSynthetic)?,
            feed,
            sealed,
            admitted_gops: 0,
            frames: 0,
            duration_ms: 0,
            last_frame: None,
        })
    }

    fn pipe_result(
        &self,
        outcome: Option<Result<(), ProbeIssue>>,
        timed_out: bool,
    ) -> Result<(), ProbeIssue> {
        // EOF is diagnosed by push_at. Only a silent startup timeout can add
        // another startup failure here; never relabel an explicit continuity gap.
        outcome.unwrap_or(Err(if timed_out && self.admitted_gops == 0 {
            EncoderUnavailable
        } else {
            StreamInterrupted
        }))
    }

    fn push(&mut self, bytes: &[u8], s: &mut ProbeStatusDto) -> Result<(), ProbeIssue> {
        self.push_at(bytes, s, Instant::now())
    }

    fn push_at(
        &mut self,
        bytes: &[u8],
        s: &mut ProbeStatusDto,
        arrival: Instant,
    ) -> Result<(), ProbeIssue> {
        if bytes.is_empty() {
            return Err(if s.sealed_gops == 0 {
                EncoderUnavailable
            } else {
                StreamInterrupted
            });
        }
        let target = u64::from(s.target_secs) * 1000;
        let frame_ms = if self.copy {
            recipe::FRAME_MS
        } else {
            recipe::ARRIVAL_MS
        };
        let result = self.reader.push(bytes, |tag| {
            if self.duration_ms >= target {
                return Ok(());
            }
            // Stage expires a stale edge even if the next burst has perfect media DTS.
            if tag.data[1] == 1
                && self.last_frame.replace(arrival).is_some_and(|last| {
                    arrival.saturating_duration_since(last) > Duration::from_millis(250)
                })
            {
                s.dropped_or_gap_events += 1;
                s.issues.push(FrameRateDrop);
                return Err(ReadError::Gap);
            }
            let pending = self.sink.pending_timing(tag.dts);
            if let Err(err) = self.sink.diagnostic_packet(tag) {
                // Extreme timing faults exceed the DVR's pending limit before
                // a row exists. Don't label a missing keyframe as an unplug.
                if err == ReadError::Gap && tag.data[1] == 1 {
                    if let Some((delta, span)) = pending {
                        if !frame_ms.contains(&u64::from(delta)) {
                            s.dropped_or_gap_events += 1;
                            s.issues.push(FrameRateDrop);
                        } else if u64::from(span) > recipe::MAX_GOP_MS {
                            s.issues.push(GopTooLong);
                        }
                    }
                }
                return Err(err);
            }
            if !self.sealed.swap(false, Ordering::Relaxed) {
                return Ok(());
            }
            let view = self.feed.view()?;
            let rows = view.snapshot()?;
            let row = rows.last().ok_or(ReadError::Gap)?;
            let item = view.observe(row, view.init().ok_or(ReadError::MissingInit)?)?;
            drop(view);
            let ms = u32::try_from(row.row.duration.as_millis()).map_err(|_| ReadError::Limit)?;
            if ms == 0 {
                return Err(ReadError::InvalidMedia);
            }
            let measured_ms = self.duration_ms + u64::from(ms);
            self.frames += row.video_ms.len() as u64;
            s.sealed_gops += 1;
            s.elapsed_secs = (measured_ms.min(target) / 1000) as u32;
            s.min_gop_ms = Some(ms.min(s.min_gop_ms.unwrap_or(ms)));
            s.max_gop_ms = Some(ms.max(s.max_gop_ms.unwrap_or(ms)));
            s.measured_fps_x100 =
                Some(((self.frames * 100_000 + measured_ms / 2) / measured_ms) as u32);
            let gaps = row
                .video_ms
                .iter()
                .zip(row.video_ms.iter().skip(1).chain([&row.next_video_ms]))
                .filter(|(a, b)| !frame_ms.contains(&b.saturating_sub(**a)))
                .count() as u32;
            s.dropped_or_gap_events += gaps;
            let count = row.video_ms.len();
            // Evenly timed, a faster camera would not fit either.
            let too_fast = !self.copy && u64::from(ms) < *recipe::FRAME_MS.start() * count as u64;
            if gaps != 0 || too_fast || !recipe::steady_rate(count as u64, ms.into()) {
                s.issues.push(FrameRateDrop);
            }
            // Pictures that arrive unevenly move the ends of an interval, so count them instead.
            let (short, long) = if self.copy {
                let ms = u64::from(ms);
                (ms < recipe::MIN_GOP_MS, ms > recipe::MAX_GOP_MS)
            } else {
                (count < recipe::GOP_FRAMES, count > recipe::GOP_FRAMES)
            };
            if short {
                s.issues.push(GopTooShort);
            }
            if long {
                s.issues.push(GopTooLong);
            }
            let origin = row
                .next_video_ms
                .checked_sub(measured_ms)
                .ok_or(ReadError::Gap)?;
            let even = (!self.copy).then(|| evenly(row, &item.gop.frames));
            let (played, frames) = match &even {
                Some((row, frames)) => (row, frames),
                None => (row.as_ref(), &item.gop.frames),
            };
            for track in [stage::Track::Video, stage::Track::Audio] {
                stage::fragment(track, s.sealed_gops, origin, played, frames)?;
            }
            self.admitted_gops += 1;
            if !s.issues.is_empty() {
                return Err(ReadError::Gap);
            }
            // Project each new GOP before it can roll out. Older rows already passed
            // this check; their actual retained duration must still cover the suffix.
            let required = (required_buffer_seconds_for_delay(45_000) + 1) * 1000;
            let retained = rows
                .iter()
                .map(|r| r.row.duration.as_millis() as u64)
                .sum::<u64>();
            if retained < required.min(measured_ms)
                || required.div_ceil(u64::from(ms)) > MAX_ROWS.min(MAX_BYTES / row.size) as u64
            {
                s.summary = Some(
                    "The video bitrate is too high for a 45-second delay. Try a lower resolution."
                        .into(),
                );
                return Err(ReadError::Limit);
            }
            self.duration_ms = measured_ms;
            Ok(())
        });
        result.map_err(|e| {
            s.issues.first().copied().unwrap_or(match e {
                ReadError::Gap | ReadError::SignalLost => StreamInterrupted,
                _ => IncompatibleStream,
            })
        })
    }
}

/// The same interval with the times that `-fps_mode cfr` gives it in Live Delay.
fn evenly(row: &RowEvidence, frames: &[MediaFrame]) -> (RowEvidence, Vec<MediaFrame>) {
    let mut row = row.clone();
    let (start, count) = (row.video_ms[0], row.video_ms.len() as u64);
    let length = row.next_video_ms - start;
    for (time, i) in row.video_ms.iter_mut().zip(0..) {
        *time = start + (i * length + count / 2) / count;
    }
    let mut times = row.video_ms.iter();
    let mut frames = frames.to_vec();
    for frame in frames.iter_mut().filter(|f| f.is_video) {
        if let Some(time) = times.next() {
            frame.timestamp_ms = *time as u32;
        }
    }
    (row, frames)
}

/// Selection and the sustained test use the same window. Don't restart a
/// proven stream on a later fault: that would hide a mid-test unplug or drop.
fn evaluate_stream(
    mode: &CaptureModeDto,
    deinterlace: bool,
    run: &Run,
    status: &mut ProbeStatusDto,
    attempt: impl FnMut(
        &'static str,
        &mut ProbeEvaluator,
        &mut ProbeStatusDto,
    ) -> Result<(), ProbeIssue>,
) {
    evaluate_candidates(
        mode,
        run,
        status,
        recipe::candidates(mode, deinterlace),
        attempt,
    );
}

fn evaluate_candidates(
    mode: &CaptureModeDto,
    run: &Run,
    status: &mut ProbeStatusDto,
    candidates: impl Iterator<Item = &'static str>,
    mut attempt: impl FnMut(
        &'static str,
        &mut ProbeEvaluator,
        &mut ProbeStatusDto,
    ) -> Result<(), ProbeIssue>,
) {
    let initial = status.clone();
    let mut candidates = candidates.peekable();
    while let Some(encoder) = candidates.next() {
        if run.control.stopped() {
            return;
        }
        let attempts = std::mem::take(&mut status.attempts);
        *status = ProbeStatusDto {
            attempts,
            ..initial.clone()
        };
        run.publish(status);
        tracing::info!(name: "rf.probe_try", encoder);
        let mut admitted_gops = 0;
        let result = ProbeEvaluator::new(encoder == "copy")
            .map_err(|_| StreamInterrupted)
            .and_then(|mut eval| {
                let outcome = attempt(encoder, &mut eval, status);
                admitted_gops = eval.admitted_gops;
                outcome?;
                if eval.duration_ms < u64::from(status.target_secs) * 1000 {
                    return Err(StreamInterrupted);
                }
                Ok(())
            });
        if run.control.stopped() {
            return;
        }
        tracing::info!(name: "rf.probe_end", encoder, code=?result.err());
        status.attempts.push(ProbeAttemptDto {
            encoder: encoder.into(),
            outcome: if result.is_ok() {
                AttemptOutcome::Passed
            } else {
                AttemptOutcome::Failed
            },
            reason: result.err().map(|e| match e {
                EncoderUnavailable => "This encoder could not start.".into(),
                _ => e.explanation().into(),
            }),
        });
        match result {
            Ok(()) => {
                status.selected_encoder = Some(encoder.into());
                status.fallback_used =
                    matches!(encoder, "libopenh264" | "libx264") && status.attempts.len() > 1;
                let (state, verdict, summary) = if status.fallback_used {
                    (
                        ProbePhase::Fallback,
                        ProbeVerdict::Fallback,
                        "The camera passed using software encoding.",
                    )
                } else {
                    (
                        ProbePhase::Passed,
                        ProbeVerdict::Pass,
                        "The camera passed the video timing check.",
                    )
                };
                status.state = state;
                status.verdict = Some(verdict);
                status.summary = Some(summary.into());
                break;
            }
            Err(issue) => {
                if !status.issues.contains(&issue) {
                    status.issues.push(issue);
                }
                if issue == StreamInterrupted {
                    status.dropped_or_gap_events += 1;
                }
                // Only startup failures (or copy mode rejecting a camera's native GOP cadence
                // before any GOP is admitted) can try a different encoder. Never erase measured
                // re-encode timing faults or disguise an interruption as exhausted encoders.
                let retryable_copy_gop =
                    encoder == "copy" && matches!(issue, GopTooLong | GopTooShort);
                if admitted_gops != 0
                    || (!matches!(issue, EncoderUnavailable | IncompatibleStream)
                        && !retryable_copy_gop)
                    || candidates.peek().is_none()
                {
                    status.state = ProbePhase::Failed;
                    status.verdict = Some(ProbeVerdict::Fail);
                    status
                        .summary
                        .get_or_insert_with(|| issue.explanation().into());
                    break;
                }
            }
        }
    }
    status.report_json = Some(report(status, mode));
}

impl Run {
    fn publish(&self, progress: &ProbeStatusDto) {
        if let Ok(mut latest) = self.latest.lock() {
            *latest = progress.clone();
        }
    }
}

pub(super) fn camera(
    device: &Device,
    mode: &CaptureModeDto,
    deinterlace: bool,
    run: &Run,
    status: &mut ProbeStatusDto,
) {
    evaluate_stream(mode, deinterlace, run, status, |encoder, eval, progress| {
        if run.control.stopped() {
            return Err(StreamInterrupted);
        }
        let mut pipe =
            Pipe::camera(device, mode, encoder, true, deinterlace).map_err(|e| match e {
                Reject::Unavailable => EncoderUnavailable,
                _ => StreamInterrupted,
            })?;
        let start = Instant::now();
        let deadline = start + Duration::from_secs(u64::from(progress.target_secs) + 5);
        let last = Cell::new(start);
        let done = Cell::new(false);
        let mut outcome = None;
        let mut timed_out = false;
        let mut warmup_bytes = 0usize;
        let _ = pipe.pump(
            &run.control,
            |bytes| {
                let before = progress.sealed_gops;
                if before == 0 {
                    warmup_bytes += bytes.len();
                    if warmup_bytes > 12 << 20 {
                        return Err(ReadError::Limit);
                    }
                }
                if let Err(issue) = eval.push(bytes, progress) {
                    outcome = Some(Err(issue));
                    return Err(ReadError::SignalLost);
                }
                if before != progress.sealed_gops {
                    // A fresh FFmpeg listing can take longer than the 250 ms
                    // frame deadline. Check portable identity at the end of this
                    // private measurement, never pause reads in the middle of it.
                    let check_binding = if cfg!(target_os = "linux") {
                        before == 0
                    } else {
                        progress.elapsed_secs >= progress.target_secs
                    };
                    if check_binding && !platform::verify(device) {
                        return Err(ReadError::SignalLost);
                    }
                    last.set(Instant::now());
                    run.publish(progress);
                    if progress.elapsed_secs >= progress.target_secs {
                        outcome = Some(Ok(()));
                        done.set(true);
                    }
                }
                Ok(())
            },
            || {
                timed_out =
                    Instant::now() >= deadline || last.get().elapsed() >= Duration::from_secs(3);
                !done.get() && !timed_out
            },
        );
        eval.pipe_result(outcome, timed_out)
    });
}

#[cfg(all(test, target_os = "linux"))]
#[path = "matrix_tests.rs"]
mod matrix_tests;
