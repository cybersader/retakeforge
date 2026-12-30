//! Fragmented MP4 (fMP4) Muxer
//!
//! Creates MSE-compatible fMP4 segments from RTMP-wrapped H.264 video data.
//! Used for in-app live preview via the MediaSource Extensions API.
//!
//! Two segment types:
//! - **Init segment** (ftyp + moov): sent once to MSE before any media data.
//! - **Media segment** (moof + mdat): one per GOP, appended as new data arrives.

use crate::video::MediaFrame;

mod export_fmp4;
pub use export_fmp4::{
    paired_intervals, paired_keyframes, slice_codec_copy_fmp4, ExportError, GopKeyFrame, KeyFrames,
    SlicedFmp4, MAX_PAIRED_TAKE_BYTES,
};

/// Codec-copy only. Unlike creator previews, every duration (including the tail)
/// must have a measured successor on the same extended stream axis.
pub mod stage {
    use super::*;
    use crate::rtmp::dvr::{self, ReadError, RowEvidence};
    use ReadError::{InvalidMedia, Limit};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Track {
        Video,
        Audio,
    }

    // Ingest validated this SPS, including RBSP escapes and the profile subset.
    // Do not use preview's macroblock rounding for e.g. cropped 1080p.
    fn dimensions(avcc: &[u8]) -> Option<(u16, u16)> {
        if avcc[5] & 31 != 1 {
            return None;
        }
        let len = u16::from_be_bytes([avcc[6], avcc[7]]) as usize;
        let sps = avcc.get(8..8 + len)?;
        let mut rbsp = Vec::new();
        let mut zeros = 0;
        for &b in &sps[4..] {
            if zeros == 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            rbsp.push(b);
        }
        let mut r = ExpGolombReader::new(&rbsp);
        r.read_ue()?;
        if matches!(sps[1], 100 | 110 | 122 | 244) {
            if r.read_ue()? != 1 || r.read_ue()? != 0 || r.read_ue()? != 0 {
                return None;
            }
            r.read_bits(1)?;
            if r.read_bits(1)? != 0 {
                return None;
            }
        }
        r.read_ue()?;
        match r.read_ue()? {
            0 => {
                r.read_ue()?;
            }
            1 => {
                r.read_bits(1)?;
                r.read_ue()?;
                r.read_ue()?;
                for _ in 0..r.read_ue()? {
                    r.read_ue()?;
                }
            }
            2 => (),
            _ => return None,
        }
        r.read_ue()?;
        r.read_bits(1)?;
        let mut width = (r.read_ue()? + 1) * 16;
        let mut height = (r.read_ue()? + 1) * 16;
        if r.read_bits(1)? != 1 {
            return None;
        }
        r.read_bits(1)?;
        if r.read_bits(1)? != 0 {
            width = width.checked_sub(2 * (r.read_ue()? + r.read_ue()?))?;
            height = height.checked_sub(2 * (r.read_ue()? + r.read_ue()?))?;
        }
        if width == 0 || height == 0 {
            return None;
        }
        Some((width.try_into().ok()?, height.try_into().ok()?))
    }

    pub fn init(track: Track, avc: &[u8], aac: &[u8]) -> Result<Vec<u8>, ReadError> {
        dvr::avc_config(avc).ok_or(InvalidMedia)?;
        dvr::aac_config(aac).ok_or(InvalidMedia)?;
        if !aac.starts_with(&[0xaf, 0, 0x11, 0x90]) {
            return Err(InvalidMedia);
        }
        let (w, h) = dimensions(&avc[5..]).ok_or(InvalidMedia)?;
        let (id, trak) = match track {
            Track::Video => (1, build_trak(&avc[5..], w, h)),
            Track::Audio => (
                2,
                build_audio_trak(&parse_aac_config(aac).map_err(|_| InvalidMedia)?),
            ),
        };
        let mvex = write_box(b"mvex", &track_defaults(id));
        let moov = write_box(b"moov", &[movie_header(id + 1), trak, mvex].concat());
        Ok([build_ftyp(), moov].concat())
    }

    fn track_defaults(id: u32) -> Vec<u8> {
        // No default sample duration. Every trun supplies measured durations.
        let mut defaults = Vec::new();
        for v in [id, 1, 0, 0, 0] {
            put_u32(&mut defaults, v);
        }
        write_full_box(b"trex", 0, 0, &defaults)
    }

    pub(super) fn audio_edits(ticks: u64, audio_offset_ms: u64) -> Result<Vec<u8>, MuxError> {
        // Audio can begin just after the IDR. Express that lead-in on the movie
        // timeline, not as extra samples in the AAC track's decode duration.
        let mut edits = Vec::new();
        if audio_offset_ms != 0 {
            let lead = audio_offset_ms.checked_mul(90).ok_or(MuxError::Timing)?;
            let media = ticks.checked_sub(lead).ok_or(MuxError::Timing)?;
            let mut list = Vec::new();
            put_u32(&mut list, 2);
            for (duration, start) in [(lead, u64::MAX), (media, 0)] {
                put_u64(&mut list, duration);
                put_u64(&mut list, start); // -1 denotes an empty edit
                put_u32(&mut list, 0x0001_0000); // normal playback rate
            }
            edits = write_box(b"edts", &write_full_box(b"elst", 1, 0, &list));
        }
        Ok(edits)
    }

    pub(super) fn paired_init(
        avc: &[u8],
        aac: &[u8],
        duration_ms: u64,
        audio_offset_ms: u64,
    ) -> Result<Vec<u8>, MuxError> {
        dvr::avc_config(avc).ok_or(MuxError::Timing)?;
        let (width, height) = dimensions(&avc[5..]).ok_or(MuxError::Timing)?;
        if !aac.starts_with(&[0xaf, 0, 0x11, 0x90]) || dvr::aac_config(aac).is_none() {
            return Err(MuxError::Audio);
        }
        let audio = parse_aac_config(aac).map_err(|_| MuxError::Audio)?;
        // mvhd's timescale is 90 kHz. All samples live in fragments, not in stbl.
        let ticks = duration_ms.checked_mul(90).ok_or(MuxError::Timing)?;
        let mehd = write_full_box(b"mehd", 1, 0, &ticks.to_be_bytes());
        let edits = audio_edits(ticks, audio_offset_ms)?;
        let mvex = write_box(
            b"mvex",
            &[mehd, track_defaults(1), track_defaults(2)].concat(),
        );
        let moov = write_box(
            b"moov",
            &[
                movie_header(3),
                build_trak(&avc[5..], width, height),
                audio_trak_with_edits(&audio, &edits),
                mvex,
            ]
            .concat(),
        );
        let ftyp = write_box(b"ftyp", b"iso6\0\0\0\x01iso6avc1mp41");
        Ok([ftyp, moov].concat())
    }

    /// How long one frame lasts at 29.97 or 30 fps, in whole milliseconds.
    const FRAME_MS: std::ops::RangeInclusive<u64> = 32..=35;
    const AUDIO_MS: std::ops::RangeInclusive<u64> = 20..=23;
    /// A sender that falls behind skips or delays a frame, and the one before it stays up longer.
    /// Longer than this is a break in the video. The player replaces itself after 250 ms without a
    /// new frame, so an uneven frame has to stay clearly below that.
    const UNEVEN_FRAME_MS: std::ops::RangeInclusive<u64> = 10..=200;
    /// Late and skipped frames may make one interval this much longer. The player reads ahead by a
    /// fixed time, and a longer interval would not fit.
    const MOST_EXTRA_MS: u64 = 500;

    fn spans(times: &[u64], end: u64) -> impl Iterator<Item = u64> + '_ {
        let next = times.iter().skip(1).copied().chain([end]);
        times.iter().zip(next).map(|(a, b)| b.saturating_sub(*a))
    }

    /// Every frame is on time. Camera checks need this. Playback and Save use `playable`.
    pub fn timing(row: &RowEvidence) -> Result<(), ReadError> {
        if !spans(&row.video_ms, row.next_video_ms).all(|ms| FRAME_MS.contains(&ms)) {
            return Err(InvalidMedia);
        }
        playable(row)
    }

    /// The length of the interval if no frame had been late or skipped. An encoder counts frames
    /// between keyframes, so a skipped frame alone makes the interval longer.
    pub fn even_ms(row: &RowEvidence) -> u64 {
        spans(&row.video_ms, row.next_video_ms)
            .map(|ms| {
                if FRAME_MS.contains(&ms) {
                    ms
                } else {
                    *FRAME_MS.start()
                }
            })
            .sum()
    }

    /// 29.97 or 30 fps video with at most a quarter of its frames late or skipped, and steady sound.
    pub fn playable(row: &RowEvidence) -> Result<(), ReadError> {
        let (video, audio) = (&row.video_ms, &row.audio_ms);
        if [video, audio].iter().any(|t| t.is_empty() || t.len() > 256) {
            return Err(InvalidMedia);
        }
        let on_time = spans(video, row.next_video_ms)
            .filter(|ms| FRAME_MS.contains(ms))
            .count();
        let length = row.next_video_ms.saturating_sub(video[0]);
        if on_time * 4 < video.len() * 3
            || length.saturating_sub(even_ms(row)) > MOST_EXTRA_MS
            || !spans(video, row.next_video_ms).all(|ms| UNEVEN_FRAME_MS.contains(&ms))
            || !spans(audio, row.next_audio_ms).all(|ms| AUDIO_MS.contains(&ms))
        {
            return Err(InvalidMedia);
        }
        if !row.idr
            || row.video_ms[0].abs_diff(row.audio_ms[0]) > 23
            || row.next_video_ms.abs_diff(row.next_audio_ms) > 23
        {
            return Err(InvalidMedia);
        }
        Ok(())
    }

    // A zero composition offset alone does not exclude B slices. The caller also
    // validates complete NAL framing, IDR headers and the active PPS at acquisition.
    fn ordered(mut sample: &[u8], sync: bool) -> Option<()> {
        let mut picture = false;
        while !sample.is_empty() {
            let size = u32::from_be_bytes(sample.get(..4)?.try_into().ok()?) as usize;
            let nal = sample.get(4..4 + size)?;
            if matches!(nal.first()? & 31, 1 | 5) {
                if (nal[0] & 31 == 5) != sync {
                    return None;
                }
                picture = true;
                let mut r = ExpGolombReader::new(&nal[1..]);
                r.read_ue()?;
                if !matches!(r.read_ue()?, 0 | 2 | 5 | 7) {
                    return None;
                }
            }
            sample = &sample[4 + size..];
        }
        picture.then_some(())
    }

    pub fn fragment(
        track: Track,
        n: u32,
        origin: u64,
        row: &RowEvidence,
        frames: &[MediaFrame],
    ) -> Result<Vec<u8>, ReadError> {
        playable(row)?;
        if n == 0 || frames.len() != row.video_ms.len() + row.audio_ms.len() {
            return Err(InvalidMedia);
        }
        let audio_config = dvr::aac_config(&[0xaf, 0, 0x11, 0x90]).ok_or(InvalidMedia)?;
        let video = track == Track::Video;
        let (id, scale, times, end) = if video {
            (1u32, 90, &row.video_ms, row.next_video_ms)
        } else {
            (2u32, 48, &row.audio_ms, row.next_audio_ms)
        };
        let tick = |ms: u64| {
            ms.checked_sub(origin)
                .and_then(|t| t.checked_mul(scale))
                .ok_or(InvalidMedia)
        };
        let base = tick(times[0])?;
        let mut run = Vec::new();
        put_u32(&mut run, times.len() as u32);
        put_u32(&mut run, 0);
        let mut data = Vec::new();
        let mut selected = frames.iter().filter(|f| f.is_video == video);
        let mut cursor = base;
        for (i, &ms) in times.iter().enumerate() {
            let frame = selected.next().ok_or(InvalidMedia)?;
            if frame.timestamp_ms != ms as u32 {
                return Err(InvalidMedia);
            }
            let sample = if video {
                let prefix = [if i == 0 { 0x17 } else { 0x27 }, 1, 0, 0, 0];
                let bytes = frame.data.strip_prefix(&prefix).ok_or(InvalidMedia)?;
                ordered(bytes, i == 0).ok_or(InvalidMedia)?;
                bytes
            } else {
                dvr::aac_sample(&frame.data, audio_config)?;
                frame.data.strip_prefix(&[0xaf, 1]).ok_or(InvalidMedia)?
            };
            if sample.is_empty() || sample.len() > dvr::MAX_PENDING - data.len() {
                return Err(InvalidMedia);
            }
            let next = tick(times.get(i + 1).copied().unwrap_or(end))?;
            put_u32(&mut run, (next - cursor).try_into().map_err(|_| Limit)?);
            put_u32(&mut run, sample.len() as u32);
            put_u32(
                &mut run,
                if video && i > 0 {
                    0x0101_0000
                } else {
                    0x0200_0000
                },
            );
            data.extend_from_slice(sample);
            cursor = next;
        }
        if selected.next().is_some() || cursor != tick(end)? {
            return Err(InvalidMedia);
        }
        Ok(boxes(n, id, base, run, data))
    }

    fn boxes(n: u32, id: u32, base: u64, mut run: Vec<u8>, data: Vec<u8>) -> Vec<u8> {
        let mfhd = build_mfhd(n);
        let tfhd = write_full_box(b"tfhd", 0, 0x020000, &id.to_be_bytes());
        let tfdt = build_tfdt(base);
        // moof, traf and mdat headers plus the full trun header.
        let offset = 3 * 8 + mfhd.len() + tfhd.len() + tfdt.len() + 12 + run.len();
        run[4..8].copy_from_slice(&(offset as u32).to_be_bytes());
        let trun = write_full_box(b"trun", 0, 0x701, &run);
        let traf = write_box(b"traf", &[tfhd, tfdt, trun].concat());
        let mut bytes = write_box(b"moof", &[mfhd, traf].concat());
        put_u32(&mut bytes, (data.len() + 8) as u32);
        bytes.extend_from_slice(b"mdat");
        bytes.extend(data);
        bytes
    }

    /// Consecutive pictures without sound, also from the middle of an interval. The last one only says how long
    /// the picture before it lasts, so it is not part of the result.
    pub fn live(frames: &[Arc<dvr::LiveFrame>]) -> Result<Vec<u8>, ReadError> {
        let (shown, first) = (frames.len().saturating_sub(1), frames.first());
        let first = first.filter(|_| shown > 0).ok_or(InvalidMedia)?;
        let base = first.ms.checked_mul(90).ok_or(Limit)?;
        let mut run = Vec::new();
        put_u32(&mut run, shown as u32);
        put_u32(&mut run, 0);
        let mut data = Vec::new();
        for pair in frames.windows(2) {
            let (frame, next) = (&pair[0], &pair[1]);
            let span = next.ms.checked_sub(frame.ms).ok_or(InvalidMedia)?;
            if frame.n + 1 != next.n || !(1..=1000).contains(&span) {
                return Err(InvalidMedia);
            }
            let prefix = [if frame.idr { 0x17 } else { 0x27 }, 1, 0, 0, 0];
            let sample = frame.data.strip_prefix(&prefix).ok_or(InvalidMedia)?;
            ordered(sample, frame.idr).ok_or(InvalidMedia)?;
            put_u32(&mut run, (span * 90) as u32);
            put_u32(&mut run, sample.len() as u32);
            put_u32(&mut run, if frame.idr { 0x0200_0000 } else { 0x0101_0000 });
            data.extend_from_slice(sample);
        }
        Ok(boxes(first.n as u32, 1, base, run, data))
    }
}

use crate::buffer::{CodecEpoch, SequencedGop};
use crate::rtmp::dvr::RowEvidence;
use std::sync::Arc;

pub type PairedRow = (Arc<RowEvidence>, Arc<SequencedGop>);

#[derive(Debug)]
pub enum MuxError {
    Audio,
    Timing,
    Storage(std::io::Error),
}

#[derive(Debug)]
pub struct MuxedTake {
    pub actual_start_ms: u64,
    pub actual_end_ms: u64,
    pub duration_ms: u64,
    pub bytes: u64,
    pub object_sha256: String,
}

/// Stream one fragment at a time with zero-based track decode clocks. Preserve
/// the actual two-track interval, including the measured final AAC tail.
pub fn mux_paired_take_fmp4(
    out: &mut impl std::io::Write,
    init: &CodecEpoch,
    rows: &[PairedRow],
) -> Result<MuxedTake, MuxError> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    use stage::Track;
    use MuxError::*;
    let decode = |s: &Option<String>| {
        base64::engine::general_purpose::STANDARD
            .decode(s.as_ref()?)
            .ok()
    };
    let avc = decode(&init.avc_b64).ok_or(Timing)?;
    let aac = decode(&init.aac_b64).ok_or(Audio)?;
    let first = &rows.first().ok_or(Timing)?.0;
    let last = &rows.last().ok_or(Timing)?.0;
    let actual_start_ms = *first.video_ms.first().ok_or(Timing)?;
    let audio_start_ms = *first.audio_ms.first().ok_or(Audio)?;
    let audio_offset_ms = audio_start_ms.checked_sub(actual_start_ms).ok_or(Timing)?;
    let actual_end_ms = last.next_video_ms.max(last.next_audio_ms);
    let duration_ms = actual_end_ms.checked_sub(actual_start_ms).ok_or(Timing)?;
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut emit = |part: Vec<u8>| {
        out.write_all(&part).map_err(Storage)?;
        hash.update(&part);
        bytes += part.len() as u64;
        Ok::<_, MuxError>(())
    };
    emit(stage::paired_init(
        &avc,
        &aac,
        duration_ms,
        audio_offset_ms,
    )?)?;
    let mut n = 1;
    for (index, (proof, gop)) in rows.iter().enumerate() {
        if index > 0 {
            let prev = &rows[index - 1].0;
            if proof.video_ms.first() != Some(&prev.next_video_ms)
                || proof.audio_ms.first() != Some(&prev.next_audio_ms)
            {
                return Err(Timing);
            }
        }
        for (track, origin) in [
            (Track::Video, actual_start_ms),
            (Track::Audio, audio_start_ms),
        ] {
            emit(stage::fragment(track, n, origin, proof, &gop.gop.frames).map_err(|_| Timing)?)?;
            n += 1;
        }
    }
    Ok(MuxedTake {
        actual_start_ms,
        actual_end_ms,
        duration_ms,
        bytes,
        object_sha256: format!("{:x}", hash.finalize()),
    })
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Create the MP4 initialization segment (ftyp + moov) from the AVC sequence
/// header stored in the ring buffer.  The `avc_seq_header` is the raw RTMP
/// video packet (starts with 0x17 0x00 ...).
pub fn create_init_segment(avc_seq_header: &[u8]) -> Result<Vec<u8>, String> {
    if avc_seq_header.len() < 10 {
        return Err("AVC sequence header too short".into());
    }

    // The first 5 bytes are the RTMP wrapper: 0x17 0x00 0x00 0x00 0x00
    // Bytes 5+ are the AVCDecoderConfigurationRecord (avcC).
    let avcc = &avc_seq_header[5..];

    // Parse width/height from SPS inside the avcC record
    let (width, height) = parse_dimensions_from_avcc(avcc).unwrap_or((1920, 1080));

    // Build codec string from profile/level in avcC for later reference
    // avcC[1] = profile, avcC[2] = compat, avcC[3] = level
    // (not embedded in the binary — just used for logging)
    if avcc.len() >= 4 {
        tracing::info!(
            "fMP4 init: profile={:#04x} compat={:#04x} level={:#04x} {}x{}",
            avcc[1],
            avcc[2],
            avcc[3],
            width,
            height,
        );
    }

    let ftyp = build_ftyp();
    let moov = build_moov(avcc, width, height);

    let mut out = Vec::with_capacity(ftyp.len() + moov.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    Ok(out)
}

/// Create a media segment (moof + mdat) from a GOP's frames.
///
/// Only **video** frames are included (audio is skipped for now).
/// `sequence_number` should increment for each successive fragment.
/// `base_decode_time` is in timescale units (90 000 Hz).
pub fn create_media_segment(
    frames: &[MediaFrame],
    sequence_number: u32,
    base_decode_time: u64,
) -> Result<Vec<u8>, String> {
    create_media_segment_lasting(frames, sequence_number, base_decode_time, 0)
}

/// `create_media_segment` for a GOP of known length: the last picture stays until the GOP ends,
/// so the player finds no hole before the next one. Lengths that do not reach past the last
/// picture (older recordings, 0) use the frame rate instead.
pub fn create_media_segment_lasting(
    frames: &[MediaFrame],
    sequence_number: u32,
    base_decode_time: u64,
    gop_ms: u64,
) -> Result<Vec<u8>, String> {
    // Collect video-only NALU frames (skip sequence headers — avc_packet_type 0x00)
    let video_frames: Vec<&MediaFrame> = frames
        .iter()
        .filter(|f| f.is_video && f.data.len() >= 5 && f.data[1] == 0x01)
        .collect();

    if video_frames.is_empty() {
        // This GOP contains only sequence headers or audio — skip it (not an error)
        return Ok(Vec::new());
    }

    // Build per-sample metadata and collect raw NALU payloads
    let mut samples: Vec<SampleEntry> = Vec::with_capacity(video_frames.len());
    let mut mdat_payload: Vec<u8> = Vec::new();

    // How long every picture stays, in 90 kHz ticks: up to the next one, and the last one up to the
    // end of the GOP. If that end is not known, the last one gets the frame rate of the GOP.
    let mut durations: Vec<u32> = video_frames
        .windows(2)
        .map(|pair| {
            let dt =
                crate::video::ms_since(pair[0].timestamp_ms, pair[1].timestamp_ms).max(0) as u64;
            (dt * 90).min(u64::from(u32::MAX)) as u32
        })
        .collect();
    let cadence = durations.iter().copied().find(|&d| d > 0).unwrap_or(3000);
    let first_to_last = crate::video::ms_since(
        video_frames[0].timestamp_ms,
        video_frames[video_frames.len() - 1].timestamp_ms,
    )
    .max(0) as u64;
    durations.push(match gop_ms.saturating_sub(first_to_last) {
        0 => cadence,
        ms => (ms * 90).min(u64::from(u32::MAX)) as u32,
    });
    // Pictures with the same timestamp share the time up to the next one, so the GOP stays as long
    // as it is.
    let mut first = 0;
    for i in 0..durations.len() {
        if durations[i] > 0 {
            let (count, time) = ((i - first + 1) as u32, durations[i]);
            for (n, duration) in durations[first..=i].iter_mut().enumerate() {
                *duration = (time / count + u32::from((n as u32) < time % count)).max(1);
            }
            first = i + 1;
        }
    }
    // Guard against non-monotonic timestamps overflowing a real caller slot.
    if gop_ms > first_to_last {
        let budget = gop_ms.saturating_mul(90);
        let total: u64 = durations.iter().map(|&d| u64::from(d)).sum();
        if budget >= durations.len() as u64 && total > budget {
            let floors: Vec<u64> = durations
                .iter()
                .map(|&d| (u64::from(d) * budget / total).max(1))
                .collect();
            let sum_floors: u64 = floors.iter().sum();
            let mut rem = budget.saturating_sub(sum_floors);
            for (slot, f) in durations.iter_mut().zip(floors) {
                let extra = if rem > 0 {
                    rem -= 1;
                    1
                } else {
                    0
                };
                *slot = (f + extra).min(u64::from(u32::MAX)) as u32;
            }
            let mut excess = durations
                .iter()
                .map(|&d| u64::from(d))
                .sum::<u64>()
                .saturating_sub(budget);
            for slot in durations.iter_mut().rev() {
                if excess == 0 {
                    break;
                }
                let cut = u64::from(slot.saturating_sub(1)).min(excess);
                *slot -= cut as u32;
                excess -= cut;
            }
        }
    }

    for (i, frame) in video_frames.iter().enumerate() {
        let frame_type = (frame.data[0] >> 4) & 0x0F;
        let is_keyframe = frame_type == 1;

        // Skip 5-byte RTMP header; remaining bytes are AVCC-format NAL data
        let nalu_data = &frame.data[5..];

        // Log first frame's NAL data header for debugging
        if i == 0 && sequence_number <= 2 {
            let preview: Vec<u8> = nalu_data.iter().take(16).cloned().collect();
            tracing::info!(
                "fMP4 seg {}: frame {} type={} kf={} raw_len={} nalu_len={} first_bytes={:02x?}",
                sequence_number,
                i,
                frame_type,
                is_keyframe,
                frame.data.len(),
                nalu_data.len(),
                preview
            );
        }

        // Composition time offset (bytes 2-4 of the RTMP packet, 24-bit signed BE)
        let cts = if frame.data.len() >= 5 {
            let b = &frame.data[2..5];
            ((b[0] as i32) << 16) | ((b[1] as i32) << 8) | (b[2] as i32)
        } else {
            0i32
        };

        samples.push(SampleEntry {
            size: nalu_data.len() as u32,
            duration: durations[i],
            is_keyframe,
            composition_time_offset: cts,
        });

        mdat_payload.extend_from_slice(nalu_data);
    }

    let moof = build_moof(sequence_number, base_decode_time, &samples);
    let mdat = write_box(b"mdat", &mdat_payload);

    let mut out = Vec::with_capacity(moof.len() + mdat.len());
    out.extend_from_slice(&moof);
    out.extend_from_slice(&mdat);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Public API: audio (take playback)
//
// Audio ships as a separate audio-only fMP4 stream (its own init and media segments
// appended to a second MSE SourceBuffer), which MSE composes natively without
// interleaving audio into video fragments.
// ---------------------------------------------------------------------------

/// Parsed AAC AudioSpecificConfig (from the RTMP AAC sequence header).
pub struct AacConfig {
    pub sample_rate: u32,
    pub channels: u8,
    /// Raw AudioSpecificConfig bytes (for the esds DecoderSpecificInfo).
    pub asc: Vec<u8>,
    /// audioObjectType (2 = AAC-LC) — for the `mp4a.40.<aot>` codec string.
    pub audio_object_type: u8,
}

/// Parse the RTMP AAC sequence header: `[0xAF][0x00][AudioSpecificConfig…]`.
pub fn parse_aac_config(aac_seq_header: &[u8]) -> Result<AacConfig, String> {
    if aac_seq_header.len() < 4 {
        return Err("AAC sequence header too short".into());
    }
    let asc = &aac_seq_header[2..];
    // ASC bit layout: 5 bits audioObjectType, 4 bits samplingFrequencyIndex,
    // 4 bits channelConfiguration (we don't handle the 24-bit explicit-rate escape).
    let aot = (asc[0] >> 3) & 0x1F;
    let freq_index = ((asc[0] & 0x07) << 1) | (asc[1] >> 7);
    let channels = (asc[1] >> 3) & 0x0F;
    const RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let sample_rate = RATES
        .get(freq_index as usize)
        .copied()
        .ok_or_else(|| format!("Unsupported AAC sampling frequency index {freq_index}"))?;
    Ok(AacConfig {
        sample_rate,
        channels,
        asc: asc.to_vec(),
        audio_object_type: aot,
    })
}

/// Create the AUDIO-ONLY init segment (ftyp + moov with one mp4a track, track_id 2).
pub fn create_audio_init_segment(aac_seq_header: &[u8]) -> Result<Vec<u8>, String> {
    let cfg = parse_aac_config(aac_seq_header)?;
    tracing::info!(
        "fMP4 audio init: {} Hz, {} ch, aot={}",
        cfg.sample_rate,
        cfg.channels,
        cfg.audio_object_type
    );
    let ftyp = build_ftyp();
    let moov = build_audio_moov(&cfg);
    let mut out = Vec::with_capacity(ftyp.len() + moov.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    Ok(out)
}

/// AAC samples per frame — fixed for AAC-LC.
pub const AAC_SAMPLES_PER_FRAME: u32 = 1024;

/// Create an audio-only media segment (moof + mdat) from a GOP's AAC frames.
/// `base_decode_time` is in AUDIO timescale units (= `sample_rate`); the caller
/// computes `pts_ms * sample_rate / 1000`. `sample_rate` is the audio timescale and
/// drives the ms→ticks conversion for per-sample durations. Returns empty when the
/// GOP has no raw AAC frames (video-only GOP) — skip, not an error.
///
/// Per-sample durations are DERIVED from the frames' own timestamp deltas (nominal
/// 1024 ticks for the last frame / repeated-timestamp holes), then — when
/// `max_span_ticks` is set — proportionally adjusted so the fragment's total span
/// fits the caller's slot exactly (stretch capped at 2x). This keeps fragment N's
/// end at or before fragment N+1's base decode time on the per-GOP mux path, where
/// 46-47 nominal 1024-tick frames (981-1003 ms) otherwise overflow a ~967 ms GOP
/// slot and stall WebKitGTK's GStreamer MSE on overlapping decode times. Slight
/// compression/stretch is valid for AAC: a 1024-sample frame is nominal, not exact.
/// Audio tick budget inside a GOP slot so the fragment never extends past `base_ms + slot_ms`.
/// When audio starts after the video keyframe (`first_audio_ms > pts_ms`), subtracting that
/// positive skew keeps `audio_bdt(base_i) + budget <= audio_bdt(base_{i+1})` across every join.
pub fn audio_slot_ticks(slot_ms: u64, pts_ms: u64, first_audio_ms: u64, sample_rate: u32) -> u64 {
    let skew_ms = first_audio_ms.saturating_sub(pts_ms);
    let span_ms = if skew_ms < slot_ms {
        slot_ms - skew_ms
    } else {
        slot_ms
    };
    (span_ms * u64::from(sample_rate) / 1000).max(1)
}

pub fn create_audio_media_segment(
    frames: &[MediaFrame],
    sequence_number: u32,
    base_decode_time: u64,
    sample_rate: u32,
    max_span_ticks: Option<u64>,
) -> Result<Vec<u8>, String> {
    // Raw AAC frames only: RTMP audio packet [0xAF][0x01][AAC frame…]; skip the
    // sequence header (packet type 0x00).
    let audio_frames: Vec<&MediaFrame> = frames
        .iter()
        .filter(|f| !f.is_video && f.data.len() > 2 && f.data[1] == 0x01)
        .collect();
    if audio_frames.is_empty() {
        return Ok(Vec::new());
    }

    let mut sizes: Vec<u32> = Vec::with_capacity(audio_frames.len());
    let mut mdat_payload: Vec<u8> = Vec::new();
    for f in &audio_frames {
        let payload = &f.data[2..];
        sizes.push(payload.len() as u32);
        mdat_payload.extend_from_slice(payload);
    }

    // Per-sample durations in audio-timescale ticks. Consecutive frames take their
    // real timestamp delta; the LAST frame and repeated-timestamp holes fall back to
    // the previous sample's duration, or the AAC-LC nominal 1024 ticks for the first.
    let rate = u64::from(sample_rate.max(1));
    let mut durations: Vec<u32> = Vec::with_capacity(audio_frames.len());
    for pair in audio_frames.windows(2) {
        let dt = crate::video::ms_since(pair[0].timestamp_ms, pair[1].timestamp_ms).max(0) as u64;
        durations.push(if dt == 0 {
            durations.last().copied().unwrap_or(AAC_SAMPLES_PER_FRAME)
        } else {
            (dt * rate / 1000).min(u64::from(u32::MAX)) as u32
        });
    }
    durations.push(
        durations.last().copied().unwrap_or(AAC_SAMPLES_PER_FRAME), // single-frame GOP
    );

    // Fit the fragment's span to the caller's slot: proportional integer scaling so
    // Σdurations lands exactly on the budget (≤ it when the 2x stretch cap bites).
    if let Some(budget) = max_span_ticks {
        let total: u64 = durations.iter().map(|&d| u64::from(d)).sum();
        if budget > 0 && total > 0 && total != budget {
            // Never stretch more than 2x: a fragment that genuinely holds far less
            // audio than its slot should leave an honest gap, not fake timing.
            let target = budget.min(total * 2);
            let floors: Vec<u64> = durations
                .iter()
                .map(|&d| u64::from(d) * target / total)
                .collect();
            let mut remainder = target - floors.iter().sum::<u64>();
            durations.clear();
            for f in floors {
                // Σ(d_i * target / total − floor(d_i)) < count, so one pass over the
                // samples absorbs the whole remainder (+1 tick each until it runs out).
                let d = if remainder > 0 {
                    remainder -= 1;
                    f + 1
                } else {
                    f
                };
                durations.push(d.max(1) as u32);
            }
        }
    }

    let moof = build_audio_moof(sequence_number, base_decode_time, &sizes, &durations);
    let mdat = write_box(b"mdat", &mdat_payload);
    let mut out = Vec::with_capacity(moof.len() + mdat.len());
    out.extend_from_slice(&moof);
    out.extend_from_slice(&mdat);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

struct SampleEntry {
    size: u32,
    duration: u32,
    is_keyframe: bool,
    composition_time_offset: i32,
}

// ---------------------------------------------------------------------------
// Box writing helpers
// ---------------------------------------------------------------------------

/// Write a plain MP4 box: `[size:4][name:4][content]`
fn write_box(name: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let size = (8 + content.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(content);
    out
}

/// Write a full box: `[size:4][name:4][version:1][flags:3][content]`
fn write_full_box(name: &[u8; 4], version: u8, flags: u32, content: &[u8]) -> Vec<u8> {
    let size = (12 + content.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(name);
    out.push(version);
    out.extend_from_slice(&(flags.to_be_bytes()[1..4])); // 3 bytes of flags
    out.extend_from_slice(content);
    out
}

/// Helper: write a u16 big-endian
fn put_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_be_bytes());
}

/// Helper: write a u32 big-endian
fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

/// Helper: write a u64 big-endian
fn put_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_be_bytes());
}

/// Helper: write an i32 big-endian
fn put_i32(buf: &mut Vec<u8>, v: i32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

// ---------------------------------------------------------------------------
// ftyp
// ---------------------------------------------------------------------------

fn build_ftyp() -> Vec<u8> {
    let mut content = Vec::with_capacity(16);
    content.extend_from_slice(b"isom"); // major brand
    put_u32(&mut content, 0x200); // minor version
    content.extend_from_slice(b"isom"); // compatible brands
    content.extend_from_slice(b"iso2");
    content.extend_from_slice(b"avc1");
    content.extend_from_slice(b"mp41");
    write_box(b"ftyp", &content)
}

// ---------------------------------------------------------------------------
// moov (init segment)
// ---------------------------------------------------------------------------

fn build_moov(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let mvhd = build_mvhd();
    let trak = build_trak(avcc, width, height);
    let mvex = build_mvex();

    let mut content = Vec::with_capacity(mvhd.len() + trak.len() + mvex.len());
    content.extend_from_slice(&mvhd);
    content.extend_from_slice(&trak);
    content.extend_from_slice(&mvex);
    write_box(b"moov", &content)
}

fn build_mvhd() -> Vec<u8> {
    movie_header(2)
}

fn movie_header(next_id: u32) -> Vec<u8> {
    // version-0 mvhd: 96 bytes of content after version+flags
    let mut c = Vec::with_capacity(96);
    put_u32(&mut c, 0); // creation_time
    put_u32(&mut c, 0); // modification_time
    put_u32(&mut c, 90000); // timescale
    put_u32(&mut c, 0); // duration (unknown for live)
    put_u32(&mut c, 0x0001_0000); // rate = 1.0 (fixed 16.16)
    put_u16(&mut c, 0x0100); // volume = 1.0 (fixed 8.8)
    c.extend_from_slice(&[0u8; 10]); // reserved
                                     // identity matrix (9 x u32)
    let matrix: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
    for &v in &matrix {
        put_u32(&mut c, v);
    }
    c.extend_from_slice(&[0u8; 24]); // pre-defined
    put_u32(&mut c, next_id); // next_track_ID
    write_full_box(b"mvhd", 0, 0, &c)
}

fn build_trak(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let tkhd = build_tkhd(width, height);
    let mdia = build_mdia(avcc, width, height);

    let mut content = Vec::with_capacity(tkhd.len() + mdia.len());
    content.extend_from_slice(&tkhd);
    content.extend_from_slice(&mdia);
    write_box(b"trak", &content)
}

fn build_tkhd(width: u16, height: u16) -> Vec<u8> {
    let mut c = Vec::with_capacity(80);
    put_u32(&mut c, 0); // creation_time
    put_u32(&mut c, 0); // modification_time
    put_u32(&mut c, 1); // track_id
    put_u32(&mut c, 0); // reserved
    put_u32(&mut c, 0); // duration (unknown)
    c.extend_from_slice(&[0u8; 8]); // reserved
    put_u16(&mut c, 0); // layer
    put_u16(&mut c, 0); // alternate_group
    put_u16(&mut c, 0); // volume (0 for video)
    put_u16(&mut c, 0); // reserved
                        // identity matrix
    let matrix: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
    for &v in &matrix {
        put_u32(&mut c, v);
    }
    // width/height in fixed 16.16
    put_u32(&mut c, (width as u32) << 16);
    put_u32(&mut c, (height as u32) << 16);
    // flags = 0x000003 (track_enabled | track_in_movie)
    write_full_box(b"tkhd", 0, 3, &c)
}

fn build_mdia(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let mdhd = build_mdhd();
    let hdlr = build_hdlr();
    let minf = build_minf(avcc, width, height);

    let mut content = Vec::with_capacity(mdhd.len() + hdlr.len() + minf.len());
    content.extend_from_slice(&mdhd);
    content.extend_from_slice(&hdlr);
    content.extend_from_slice(&minf);
    write_box(b"mdia", &content)
}

fn build_mdhd() -> Vec<u8> {
    let mut c = Vec::with_capacity(20);
    put_u32(&mut c, 0); // creation_time
    put_u32(&mut c, 0); // modification_time
    put_u32(&mut c, 90000); // timescale
    put_u32(&mut c, 0); // duration
    put_u16(&mut c, 0x55C4); // language = "und"
    put_u16(&mut c, 0); // pre-defined
    write_full_box(b"mdhd", 0, 0, &c)
}

fn build_hdlr() -> Vec<u8> {
    let mut c = Vec::with_capacity(21);
    put_u32(&mut c, 0); // pre-defined
    c.extend_from_slice(b"vide"); // handler_type
    c.extend_from_slice(&[0u8; 12]); // reserved
    c.push(0); // name (null-terminated empty string)
    write_full_box(b"hdlr", 0, 0, &c)
}

fn build_minf(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let vmhd = build_vmhd();
    let dinf = build_dinf();
    let stbl = build_stbl(avcc, width, height);

    let mut content = Vec::with_capacity(vmhd.len() + dinf.len() + stbl.len());
    content.extend_from_slice(&vmhd);
    content.extend_from_slice(&dinf);
    content.extend_from_slice(&stbl);
    write_box(b"minf", &content)
}

fn build_vmhd() -> Vec<u8> {
    let mut c = Vec::with_capacity(8);
    put_u16(&mut c, 0); // graphicsmode
    put_u16(&mut c, 0); // opcolor[0]
    put_u16(&mut c, 0); // opcolor[1]
    put_u16(&mut c, 0); // opcolor[2]
    write_full_box(b"vmhd", 0, 1, &c) // flags=1 per spec
}

fn build_dinf() -> Vec<u8> {
    // dref with one self-referencing entry
    let mut dref_c = Vec::with_capacity(8);
    put_u32(&mut dref_c, 1); // entry_count
    let url_box = write_full_box(b"url ", 0, 1, &[]); // flag 1 = self-contained
    dref_c.extend_from_slice(&url_box);
    let dref = write_full_box(b"dref", 0, 0, &dref_c);
    write_box(b"dinf", &dref)
}

fn build_stbl(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let stsd = build_stsd(avcc, width, height);
    let stts = write_full_box(b"stts", 0, 0, &0u32.to_be_bytes()); // 0 entries
    let stsc = write_full_box(b"stsc", 0, 0, &0u32.to_be_bytes());
    let stsz = {
        let mut c = Vec::with_capacity(8);
        put_u32(&mut c, 0); // sample_size (variable)
        put_u32(&mut c, 0); // sample_count
        write_full_box(b"stsz", 0, 0, &c)
    };
    let stco = write_full_box(b"stco", 0, 0, &0u32.to_be_bytes());

    let mut content =
        Vec::with_capacity(stsd.len() + stts.len() + stsc.len() + stsz.len() + stco.len());
    content.extend_from_slice(&stsd);
    content.extend_from_slice(&stts);
    content.extend_from_slice(&stsc);
    content.extend_from_slice(&stsz);
    content.extend_from_slice(&stco);
    write_box(b"stbl", &content)
}

fn build_stsd(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let avc1 = build_avc1_sample_entry(avcc, width, height);
    let mut c = Vec::with_capacity(4 + avc1.len());
    put_u32(&mut c, 1); // entry_count
    c.extend_from_slice(&avc1);
    write_full_box(b"stsd", 0, 0, &c)
}

fn build_avc1_sample_entry(avcc: &[u8], width: u16, height: u16) -> Vec<u8> {
    let avcc_box = write_box(b"avcC", avcc);

    // avc1 sample entry is 86 bytes of fixed fields + avcC child box
    let total_content = 78 + avcc_box.len(); // 6 reserved + 2 data_ref + 70 visual fields
    let size = (8 + total_content) as u32;

    let mut out = Vec::with_capacity(size as usize);
    // Box header
    put_u32(&mut out, size);
    out.extend_from_slice(b"avc1");
    // SampleEntry fields
    out.extend_from_slice(&[0u8; 6]); // reserved
    put_u16(&mut out, 1); // data_reference_index
                          // VisualSampleEntry fields
    put_u16(&mut out, 0); // pre-defined
    put_u16(&mut out, 0); // reserved
    out.extend_from_slice(&[0u8; 12]); // pre-defined
    put_u16(&mut out, width);
    put_u16(&mut out, height);
    put_u32(&mut out, 0x0048_0000); // horizresolution 72 dpi (fixed 16.16)
    put_u32(&mut out, 0x0048_0000); // vertresolution
    put_u32(&mut out, 0); // reserved
    put_u16(&mut out, 1); // frame_count
    out.extend_from_slice(&[0u8; 32]); // compressorname (32 bytes)
    put_u16(&mut out, 0x0018); // depth = 24
    put_u16(&mut out, 0xFFFF_u16.wrapping_add(0).wrapping_sub(0)); // pre-defined = -1 (0xFFFF)
                                                                   // Child box
    out.extend_from_slice(&avcc_box);
    out
}

fn build_mvex() -> Vec<u8> {
    let trex = build_trex();
    write_box(b"mvex", &trex)
}

fn build_trex() -> Vec<u8> {
    let mut c = Vec::with_capacity(20);
    put_u32(&mut c, 1); // track_id
    put_u32(&mut c, 1); // default_sample_description_index
    put_u32(&mut c, 3000); // default_sample_duration (1/30s at 90kHz)
    put_u32(&mut c, 0); // default_sample_size
    put_u32(&mut c, 0); // default_sample_flags
    write_full_box(b"trex", 0, 0, &c)
}

// ---------------------------------------------------------------------------
// AUDIO boxes (mp4a track — track_id 2; timescale = sample_rate so every AAC
// frame is exactly AAC_SAMPLES_PER_FRAME ticks)
// ---------------------------------------------------------------------------

fn build_audio_moov(cfg: &AacConfig) -> Vec<u8> {
    let mvhd = build_mvhd();
    let trak = build_audio_trak(cfg);
    let mvex = {
        let mut c = Vec::with_capacity(20);
        put_u32(&mut c, 2); // track_id
        put_u32(&mut c, 1); // default_sample_description_index
        put_u32(&mut c, AAC_SAMPLES_PER_FRAME); // default_sample_duration
        put_u32(&mut c, 0); // default_sample_size
        put_u32(&mut c, 0); // default_sample_flags
        let trex = write_full_box(b"trex", 0, 0, &c);
        write_box(b"mvex", &trex)
    };
    let mut content = Vec::with_capacity(mvhd.len() + trak.len() + mvex.len());
    content.extend_from_slice(&mvhd);
    content.extend_from_slice(&trak);
    content.extend_from_slice(&mvex);
    write_box(b"moov", &content)
}

fn build_audio_trak(cfg: &AacConfig) -> Vec<u8> {
    audio_trak_with_edits(cfg, &[])
}

fn audio_trak_with_edits(cfg: &AacConfig, edits: &[u8]) -> Vec<u8> {
    // tkhd — audio: volume 1.0, no dimensions, track_id 2.
    let tkhd = {
        let mut c = Vec::with_capacity(80);
        put_u32(&mut c, 0); // creation_time
        put_u32(&mut c, 0); // modification_time
        put_u32(&mut c, 2); // track_id
        put_u32(&mut c, 0); // reserved
        put_u32(&mut c, 0); // duration
        c.extend_from_slice(&[0u8; 8]); // reserved
        put_u16(&mut c, 0); // layer
        put_u16(&mut c, 1); // alternate_group (audio = 1, convention)
        put_u16(&mut c, 0x0100); // volume = 1.0
        put_u16(&mut c, 0); // reserved
        let matrix: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
        for &v in &matrix {
            put_u32(&mut c, v);
        }
        put_u32(&mut c, 0); // width
        put_u32(&mut c, 0); // height
        write_full_box(b"tkhd", 0, 3, &c)
    };
    let mdia = build_audio_mdia(cfg);
    let mut content = Vec::with_capacity(tkhd.len() + edits.len() + mdia.len());
    content.extend_from_slice(&tkhd);
    content.extend_from_slice(edits);
    content.extend_from_slice(&mdia);
    write_box(b"trak", &content)
}

fn build_audio_mdia(cfg: &AacConfig) -> Vec<u8> {
    let mdhd = {
        let mut c = Vec::with_capacity(20);
        put_u32(&mut c, 0); // creation_time
        put_u32(&mut c, 0); // modification_time
        put_u32(&mut c, cfg.sample_rate); // timescale = sample rate
        put_u32(&mut c, 0); // duration
        put_u16(&mut c, 0x55C4); // language "und"
        put_u16(&mut c, 0); // pre-defined
        write_full_box(b"mdhd", 0, 0, &c)
    };
    let hdlr = {
        let mut c = Vec::with_capacity(21);
        put_u32(&mut c, 0);
        c.extend_from_slice(b"soun");
        c.extend_from_slice(&[0u8; 12]);
        c.push(0);
        write_full_box(b"hdlr", 0, 0, &c)
    };
    let minf = {
        // smhd: balance (u16) + reserved (u16)
        let smhd = write_full_box(b"smhd", 0, 0, &[0u8, 0, 0, 0]);
        let dinf = build_dinf();
        let stbl = build_audio_stbl(cfg);
        let mut c = Vec::with_capacity(smhd.len() + dinf.len() + stbl.len());
        c.extend_from_slice(&smhd);
        c.extend_from_slice(&dinf);
        c.extend_from_slice(&stbl);
        write_box(b"minf", &c)
    };
    let mut content = Vec::with_capacity(mdhd.len() + hdlr.len() + minf.len());
    content.extend_from_slice(&mdhd);
    content.extend_from_slice(&hdlr);
    content.extend_from_slice(&minf);
    write_box(b"mdia", &content)
}

fn build_audio_stbl(cfg: &AacConfig) -> Vec<u8> {
    let stsd = {
        let mp4a = build_mp4a_sample_entry(cfg);
        let mut c = Vec::with_capacity(4 + mp4a.len());
        put_u32(&mut c, 1); // entry_count
        c.extend_from_slice(&mp4a);
        write_full_box(b"stsd", 0, 0, &c)
    };
    let stts = write_full_box(b"stts", 0, 0, &0u32.to_be_bytes());
    let stsc = write_full_box(b"stsc", 0, 0, &0u32.to_be_bytes());
    let stsz = {
        let mut c = Vec::with_capacity(8);
        put_u32(&mut c, 0);
        put_u32(&mut c, 0);
        write_full_box(b"stsz", 0, 0, &c)
    };
    let stco = write_full_box(b"stco", 0, 0, &0u32.to_be_bytes());
    let mut content =
        Vec::with_capacity(stsd.len() + stts.len() + stsc.len() + stsz.len() + stco.len());
    content.extend_from_slice(&stsd);
    content.extend_from_slice(&stts);
    content.extend_from_slice(&stsc);
    content.extend_from_slice(&stsz);
    content.extend_from_slice(&stco);
    write_box(b"stbl", &content)
}

fn build_mp4a_sample_entry(cfg: &AacConfig) -> Vec<u8> {
    let esds = build_esds(cfg);
    // AudioSampleEntry: 6 reserved + dref(2) + 8 reserved + channels(2) +
    // samplesize(2) + pre_defined(2) + reserved(2) + samplerate(4) = 28 + esds
    let total_content = 28 + esds.len();
    let size = (8 + total_content) as u32;
    let mut out = Vec::with_capacity(size as usize);
    put_u32(&mut out, size);
    out.extend_from_slice(b"mp4a");
    out.extend_from_slice(&[0u8; 6]); // reserved
    put_u16(&mut out, 1); // data_reference_index
    out.extend_from_slice(&[0u8; 8]); // reserved (version/revision/vendor)
    put_u16(&mut out, cfg.channels as u16);
    put_u16(&mut out, 16); // samplesize
    put_u16(&mut out, 0); // pre_defined
    put_u16(&mut out, 0); // reserved
    put_u32(&mut out, cfg.sample_rate << 16); // 16.16 fixed
    out.extend_from_slice(&esds);
    out
}

/// MPEG-4 descriptor: `[tag][len][payload]` (single-byte length — all tiny here).
fn descriptor(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + payload.len());
    out.push(tag);
    out.push(payload.len() as u8);
    out.extend_from_slice(payload);
    out
}

fn build_esds(cfg: &AacConfig) -> Vec<u8> {
    // DecoderSpecificInfo (tag 5): the raw AudioSpecificConfig.
    let dsi = descriptor(0x05, &cfg.asc);
    // DecoderConfigDescriptor (tag 4): AAC (0x40), audio stream (0x15).
    let mut dcd_payload = Vec::with_capacity(13 + dsi.len());
    dcd_payload.push(0x40); // objectTypeIndication = MPEG-4 Audio
    dcd_payload.push(0x15); // streamType=audio(5)<<2 | upStream=0 | reserved=1
    dcd_payload.extend_from_slice(&[0, 0, 0]); // bufferSizeDB (24-bit)
    put_u32(&mut dcd_payload, 0); // maxBitrate (0 = unknown)
    put_u32(&mut dcd_payload, 0); // avgBitrate
    dcd_payload.extend_from_slice(&dsi);
    let dcd = descriptor(0x04, &dcd_payload);
    // SLConfigDescriptor (tag 6): predefined = 2 (MP4).
    let slc = descriptor(0x06, &[0x02]);
    // ES_Descriptor (tag 3): ES_ID + flags + children.
    let mut es_payload = Vec::with_capacity(3 + dcd.len() + slc.len());
    put_u16(&mut es_payload, 0); // ES_ID
    es_payload.push(0); // flags
    es_payload.extend_from_slice(&dcd);
    es_payload.extend_from_slice(&slc);
    let es = descriptor(0x03, &es_payload);
    write_full_box(b"esds", 0, 0, &es)
}

/// Audio moof: track_id 2, per-sample durations from the caller (nominal 1024 ticks,
/// adjusted to the GOP's slot when the caller passes a budget), all samples are sync
/// (audio frames are independently decodable).
fn build_audio_moof(
    sequence_number: u32,
    base_decode_time: u64,
    sizes: &[u32],
    durations: &[u32],
) -> Vec<u8> {
    let mfhd = build_mfhd(sequence_number);

    let tfhd = {
        let mut c = Vec::with_capacity(4);
        put_u32(&mut c, 2); // track_id
        write_full_box(b"tfhd", 0, 0x020000, &c) // default-base-is-moof
    };
    let tfdt = build_tfdt(base_decode_time);

    // trun: data-offset + sample-duration + sample-size → 12 + 4 + 4 + n*8.
    let trun_size = 12 + 4 + 4 + sizes.len() * 8;
    let traf_content_size = (tfhd.len() + tfdt.len() + trun_size) as u32;
    let traf_size = 8 + traf_content_size;
    let moof_size = 8 + 16 + traf_size; // moof header + mfhd + traf
    let data_offset = (moof_size + 8) as i32; // + mdat header

    let trun = {
        let flags: u32 = 0x000001 | 0x000100 | 0x000200; // offset + duration + size
        let mut c = Vec::with_capacity(8 + sizes.len() * 8);
        put_u32(&mut c, sizes.len() as u32);
        put_i32(&mut c, data_offset);
        for (&size, &duration) in sizes.iter().zip(durations) {
            put_u32(&mut c, duration);
            put_u32(&mut c, size);
        }
        write_full_box(b"trun", 0, flags, &c)
    };

    let mut traf_content = Vec::with_capacity(traf_content_size as usize);
    traf_content.extend_from_slice(&tfhd);
    traf_content.extend_from_slice(&tfdt);
    traf_content.extend_from_slice(&trun);
    let traf = write_box(b"traf", &traf_content);

    let mut content = Vec::with_capacity(mfhd.len() + traf.len());
    content.extend_from_slice(&mfhd);
    content.extend_from_slice(&traf);
    write_box(b"moof", &content)
}

// ---------------------------------------------------------------------------
// moof (media segment header)
// ---------------------------------------------------------------------------

fn build_moof(sequence_number: u32, base_decode_time: u64, samples: &[SampleEntry]) -> Vec<u8> {
    let mfhd = build_mfhd(sequence_number);
    let traf = build_traf(base_decode_time, samples);

    let mut content = Vec::with_capacity(mfhd.len() + traf.len());
    content.extend_from_slice(&mfhd);
    content.extend_from_slice(&traf);
    write_box(b"moof", &content)
}

fn build_mfhd(sequence_number: u32) -> Vec<u8> {
    write_full_box(b"mfhd", 0, 0, &sequence_number.to_be_bytes())
}

fn build_traf(base_decode_time: u64, samples: &[SampleEntry]) -> Vec<u8> {
    let tfhd = build_tfhd();
    let tfdt = build_tfdt(base_decode_time);
    // We need the moof size to calculate data_offset in trun.
    // data_offset = offset from moof start to first byte of mdat payload.
    // We'll compute this after building all traf children except trun,
    // then build trun, then assemble.
    let trun_placeholder_size = estimate_trun_size(samples.len());

    // moof size = 8 (moof box header)
    //           + mfhd size (16)
    //           + traf box size (8 + tfhd + tfdt + trun)
    let mfhd_size = 16u32;
    let tfhd_size = tfhd.len() as u32;
    let tfdt_size = tfdt.len() as u32;
    let traf_content_size = tfhd_size + tfdt_size + trun_placeholder_size as u32;
    let traf_size = 8 + traf_content_size;
    let moof_size = 8 + mfhd_size + traf_size;

    // data_offset = moof_size + 8 (mdat box header)
    let data_offset = moof_size + 8;

    let trun = build_trun(samples, data_offset as i32);

    let mut content = Vec::with_capacity((tfhd_size + tfdt_size + trun.len() as u32) as usize);
    content.extend_from_slice(&tfhd);
    content.extend_from_slice(&tfdt);
    content.extend_from_slice(&trun);
    write_box(b"traf", &content)
}

fn build_tfhd() -> Vec<u8> {
    // flags: 0x020000 = default-base-is-moof
    let mut c = Vec::with_capacity(4);
    put_u32(&mut c, 1); // track_id
    write_full_box(b"tfhd", 0, 0x020000, &c)
}

fn build_tfdt(base_decode_time: u64) -> Vec<u8> {
    // version 1 for 64-bit base_decode_time
    let mut c = Vec::with_capacity(8);
    put_u64(&mut c, base_decode_time);
    write_full_box(b"tfdt", 1, 0, &c)
}

/// Estimate trun box size (must match actual build_trun output)
fn estimate_trun_size(sample_count: usize) -> usize {
    // full box header = 12
    // sample_count = 4
    // data_offset = 4
    // per sample: duration(4) + size(4) + flags(4) + cts_offset(4) = 16
    12 + 4 + 4 + (sample_count * 16)
}

fn build_trun(samples: &[SampleEntry], data_offset: i32) -> Vec<u8> {
    // flags: 0x000001 data-offset-present
    //        0x000100 sample-duration-present
    //        0x000200 sample-size-present
    //        0x000400 sample-flags-present
    //        0x000800 sample-composition-time-offsets-present
    let flags: u32 = 0x000001 | 0x000100 | 0x000200 | 0x000400 | 0x000800;

    let mut c = Vec::with_capacity(8 + samples.len() * 16);
    put_u32(&mut c, samples.len() as u32); // sample_count
    put_i32(&mut c, data_offset); // data_offset

    for s in samples {
        put_u32(&mut c, s.duration);
        put_u32(&mut c, s.size);
        // sample_flags:
        //   bit 16: sample_is_non_sync_sample
        //   For keyframes: 0x02000000 (depends_on_nothing=2, is_sync)
        //   For inter:     0x01010000 (depends_on_other=1, is_non_sync=1)
        let sample_flags: u32 = if s.is_keyframe {
            0x02000000
        } else {
            0x01010000
        };
        put_u32(&mut c, sample_flags);
        // composition_time_offset (signed, version 1 would use i32 but
        // we use version 0 + u32 reinterpretation for simplicity — most
        // streams have CTS >= 0 since we set bframes=0)
        put_u32(&mut c, s.composition_time_offset as u32);
    }

    write_full_box(b"trun", 0, flags, &c)
}

// ---------------------------------------------------------------------------
// SPS parsing (extract width / height)
// ---------------------------------------------------------------------------

/// Parse video dimensions from an AVCDecoderConfigurationRecord.
/// Returns (width, height) or None if parsing fails.
fn parse_dimensions_from_avcc(avcc: &[u8]) -> Option<(u16, u16)> {
    // avcc[0] = configurationVersion (1)
    // avcc[5] = numSPS & 0x1F
    if avcc.len() < 8 {
        return None;
    }

    let num_sps = avcc[5] & 0x1F;
    if num_sps == 0 {
        return None;
    }

    // SPS length (2 bytes BE) starts at byte 6
    let sps_len = ((avcc[6] as usize) << 8) | (avcc[7] as usize);
    if avcc.len() < 8 + sps_len || sps_len < 4 {
        return None;
    }

    let sps = &avcc[8..8 + sps_len];
    parse_sps_dimensions(sps)
}

/// Minimal SPS parser — extracts pic_width_in_mbs and pic_height_in_map_units
/// to compute pixel dimensions.  This handles the common Baseline/Main/High
/// profiles produced by OBS.
fn parse_sps_dimensions(sps: &[u8]) -> Option<(u16, u16)> {
    // sps[0] = nal header (0x67 typically)
    // sps[1] = profile_idc
    // sps[2] = constraint flags
    // sps[3] = level_idc
    if sps.len() < 4 {
        return None;
    }

    let mut reader = ExpGolombReader::new(&sps[1..]); // skip NAL header byte

    let profile_idc = reader.read_bits(8)?; // profile_idc
    reader.read_bits(8)?; // constraint_set flags + reserved
    reader.read_bits(8)?; // level_idc
    reader.read_ue()?; // seq_parameter_set_id

    // High profile (100) and above have additional fields
    if profile_idc == 100
        || profile_idc == 110
        || profile_idc == 122
        || profile_idc == 244
        || profile_idc == 44
        || profile_idc == 83
        || profile_idc == 86
        || profile_idc == 118
        || profile_idc == 128
    {
        let chroma_format_idc = reader.read_ue()?;
        if chroma_format_idc == 3 {
            reader.read_bits(1)?; // separate_colour_plane_flag
        }
        reader.read_ue()?; // bit_depth_luma_minus8
        reader.read_ue()?; // bit_depth_chroma_minus8
        reader.read_bits(1)?; // qpprime_y_zero_transform_bypass_flag
        let seq_scaling_matrix_present = reader.read_bits(1)?;
        if seq_scaling_matrix_present == 1 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                let present = reader.read_bits(1)?;
                if present == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    skip_scaling_list(&mut reader, size)?;
                }
            }
        }
    }

    reader.read_ue()?; // log2_max_frame_num_minus4
    let pic_order_cnt_type = reader.read_ue()?;
    if pic_order_cnt_type == 0 {
        reader.read_ue()?; // log2_max_pic_order_cnt_lsb_minus4
    } else if pic_order_cnt_type == 1 {
        reader.read_bits(1)?; // delta_pic_order_always_zero_flag
        reader.read_se()?; // offset_for_non_ref_pic
        reader.read_se()?; // offset_for_top_to_bottom_field
        let n = reader.read_ue()?;
        for _ in 0..n {
            reader.read_se()?;
        }
    }

    reader.read_ue()?; // max_num_ref_frames
    reader.read_bits(1)?; // gaps_in_frame_num_value_allowed_flag

    let pic_width_in_mbs_minus1 = reader.read_ue()?;
    let pic_height_in_map_units_minus1 = reader.read_ue()?;
    let frame_mbs_only_flag = reader.read_bits(1)?;

    let width = ((pic_width_in_mbs_minus1 + 1) * 16) as u16;
    let height =
        ((2 - frame_mbs_only_flag as u32) * (pic_height_in_map_units_minus1 + 1) * 16) as u16;

    // Cropping could refine these, but for MSE init segments the
    // macroblock-aligned values are sufficient.
    Some((width, height))
}

fn skip_scaling_list(reader: &mut ExpGolombReader, size: usize) -> Option<()> {
    let mut last_scale = 8i32;
    let mut next_scale = 8i32;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = reader.read_se()?;
            next_scale = (last_scale + delta + 256) % 256;
        }
        last_scale = if next_scale == 0 {
            last_scale
        } else {
            next_scale
        };
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Exp-Golomb bit reader (minimal, for SPS parsing)
// ---------------------------------------------------------------------------

struct ExpGolombReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8, // 0-7, MSB first
}

impl<'a> ExpGolombReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_pos: 0,
        }
    }

    fn read_bit(&mut self) -> Option<u8> {
        if self.byte_pos >= self.data.len() {
            return None;
        }
        let bit = (self.data[self.byte_pos] >> (7 - self.bit_pos)) & 1;
        self.bit_pos += 1;
        if self.bit_pos == 8 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
        Some(bit)
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        let mut val = 0u32;
        for _ in 0..n {
            val = (val << 1) | self.read_bit()? as u32;
        }
        Some(val)
    }

    /// Read unsigned Exp-Golomb coded value
    fn read_ue(&mut self) -> Option<u32> {
        let mut leading_zeros = 0u32;
        loop {
            let bit = self.read_bit()?;
            if bit == 1 {
                break;
            }
            leading_zeros += 1;
            if leading_zeros > 31 {
                return None; // Sanity limit
            }
        }
        if leading_zeros == 0 {
            return Some(0);
        }
        let suffix = self.read_bits(leading_zeros as u8)?;
        Some((1 << leading_zeros) - 1 + suffix)
    }

    /// Read signed Exp-Golomb coded value
    fn read_se(&mut self) -> Option<i32> {
        let ue = self.read_ue()?;
        let sign = if ue & 1 == 1 { 1 } else { -1 };
        Some(sign * ((ue + 1) / 2) as i32)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_write_box() {
        let data = write_box(b"test", &[0xAA, 0xBB]);
        assert_eq!(data.len(), 10); // 8 header + 2 content
        assert_eq!(&data[0..4], &[0, 0, 0, 10]); // size = 10
        assert_eq!(&data[4..8], b"test");
        assert_eq!(&data[8..10], &[0xAA, 0xBB]);
    }

    #[test]
    fn test_write_full_box() {
        let data = write_full_box(b"test", 1, 0x000001, &[0xCC]);
        assert_eq!(data.len(), 13); // 12 header + 1 content
        assert_eq!(&data[0..4], &[0, 0, 0, 13]); // size
        assert_eq!(&data[4..8], b"test");
        assert_eq!(data[8], 1); // version
        assert_eq!(&data[9..12], &[0, 0, 1]); // flags
        assert_eq!(data[12], 0xCC);
    }

    #[test]
    fn test_ftyp_valid() {
        let ftyp = build_ftyp();
        assert!(ftyp.len() > 8);
        assert_eq!(&ftyp[4..8], b"ftyp");
        assert_eq!(&ftyp[8..12], b"isom");
    }

    #[test]
    fn test_create_init_segment_too_short() {
        let result = create_init_segment(&[0x17, 0x00]);
        assert!(result.is_err());
    }

    #[test]
    fn test_create_init_segment_basic() {
        // Minimal AVC sequence header: RTMP wrapper + bare-minimum avcC
        // This won't parse SPS correctly, but should fall back to 1920x1080
        let mut header = vec![0x17, 0x00, 0x00, 0x00, 0x00]; // RTMP wrapper
                                                             // avcC: configVersion=1, profile=66, compat=0xC0, level=30,
                                                             //       lengthSizeMinusOne=3, numSPS=0
        header.extend_from_slice(&[1, 66, 0xC0, 30, 0xFF, 0xE0, 0, 0]);
        let result = create_init_segment(&header);
        assert!(result.is_ok());
        let data = result.unwrap();
        // Should start with ftyp box
        assert_eq!(&data[4..8], b"ftyp");
    }

    #[test]
    fn test_create_media_segment_no_video() {
        let frames = vec![MediaFrame {
            data: vec![0xAF, 0x01, 0x00], // audio frame
            timestamp_ms: 0,
            is_video: false,
        }];
        let result = create_media_segment(&frames, 1, 0);
        // Non-video GOPs return empty Vec (not an error) — skipped by VideoPlayer
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_create_media_segment_basic() {
        // A minimal keyframe video RTMP packet
        let mut frame_data = vec![
            0x17, // keyframe + AVC
            0x01, // NALU
            0x00, 0x00, 0x00, // CTS = 0
        ];
        // AVCC-format NALU: 4-byte length prefix + fake IDR slice
        frame_data.extend_from_slice(&[0x00, 0x00, 0x00, 0x04]); // length = 4
        frame_data.extend_from_slice(&[0x65, 0x00, 0x00, 0x00]); // IDR NAL

        let frames = vec![MediaFrame {
            data: frame_data,
            timestamp_ms: 0,
            is_video: true,
        }];

        let result = create_media_segment(&frames, 1, 0);
        assert!(result.is_ok());
        let data = result.unwrap();
        // Should contain moof then mdat
        assert_eq!(&data[4..8], b"moof");
    }

    #[test]
    fn test_exp_golomb_reader() {
        // Test reading unsigned exp-golomb values
        // 1 -> 0, 010 -> 1, 011 -> 2, 00100 -> 3
        let data = [0b1_010_011_0, 0b0100_0000];
        let mut reader = ExpGolombReader::new(&data);
        assert_eq!(reader.read_ue(), Some(0));
        assert_eq!(reader.read_ue(), Some(1));
        assert_eq!(reader.read_ue(), Some(2));
        assert_eq!(reader.read_ue(), Some(3));
    }

    // ── audio (take playback) ───────────────────────────────────────────────

    /// The classic 48kHz stereo AAC-LC sequence header: ASC = 0x11 0x90.
    fn aac_seq_header_48k_stereo() -> Vec<u8> {
        vec![0xAF, 0x00, 0x11, 0x90]
    }

    #[test]
    fn parse_aac_config_48k_stereo() {
        let cfg = parse_aac_config(&aac_seq_header_48k_stereo()).unwrap();
        assert_eq!(cfg.sample_rate, 48000);
        assert_eq!(cfg.channels, 2);
        assert_eq!(cfg.audio_object_type, 2); // AAC-LC → codec "mp4a.40.2"
        assert_eq!(cfg.asc, vec![0x11, 0x90]);
    }

    #[test]
    fn audio_init_segment_has_mp4a_track() {
        let data = create_audio_init_segment(&aac_seq_header_48k_stereo()).unwrap();
        let has = |needle: &[u8]| data.windows(needle.len()).any(|w| w == needle);
        assert_eq!(&data[4..8], b"ftyp");
        assert!(has(b"moov"));
        assert!(has(b"soun"), "audio handler missing");
        assert!(has(b"mp4a"), "mp4a sample entry missing");
        assert!(has(b"esds"), "esds missing");
        assert!(has(b"smhd"), "sound media header missing");
        // the ASC must be embedded (DecoderSpecificInfo)
        assert!(
            has(&[0x05, 0x02, 0x11, 0x90]),
            "AudioSpecificConfig not embedded"
        );
    }

    #[test]
    fn audio_media_segment_strips_rtmp_headers_and_sets_offsets() {
        // Two raw AAC frames (packet type 0x01) + one video frame (ignored) +
        // a stray audio sequence header (ignored).
        let frames = vec![
            MediaFrame {
                data: vec![0xAF, 0x01, 0xDE, 0xAD, 0xBE],
                timestamp_ms: 0,
                is_video: false,
            },
            MediaFrame {
                data: vec![0x17, 0x01, 0, 0, 0, 0x65],
                timestamp_ms: 5,
                is_video: true,
            },
            MediaFrame {
                data: vec![0xAF, 0x00, 0x11, 0x90],
                timestamp_ms: 6,
                is_video: false,
            },
            MediaFrame {
                data: vec![0xAF, 0x01, 0xCA, 0xFE],
                timestamp_ms: 21,
                is_video: false,
            },
        ];
        let data = create_audio_media_segment(&frames, 3, 48_000, 48_000, None).unwrap();
        assert_eq!(&data[4..8], b"moof");
        // mdat payload = the two AAC payloads, RTMP 2-byte headers stripped
        let mdat_pos = data.windows(4).position(|w| w == b"mdat").unwrap();
        let payload = &data[mdat_pos + 4..];
        assert_eq!(payload, &[0xDE, 0xAD, 0xBE, 0xCA, 0xFE]);
        // trun data_offset must point exactly at the mdat payload
        let trun_pos = data.windows(4).position(|w| w == b"trun").unwrap();
        // trun: [name][version+flags(4)][sample_count(4)][data_offset(4)]
        let off_bytes = &data[trun_pos + 12..trun_pos + 16];
        let data_offset =
            u32::from_be_bytes([off_bytes[0], off_bytes[1], off_bytes[2], off_bytes[3]]) as usize;
        assert_eq!(
            data_offset,
            mdat_pos + 4,
            "data_offset must hit the mdat payload start"
        );
    }

    #[test]
    fn audio_media_segment_empty_for_video_only_gop() {
        let frames = vec![MediaFrame {
            data: vec![0x17, 0x01, 0, 0, 0, 0x65],
            timestamp_ms: 0,
            is_video: true,
        }];
        assert!(create_audio_media_segment(&frames, 1, 0, 48_000, None)
            .unwrap()
            .is_empty());
    }

    /// Read the per-sample durations out of a fragment's trun. `pos` is the box NAME;
    /// after it: version(1)+flags(3), sample_count(4), data_offset(4), then per sample
    /// duration(4)+size(4).
    fn audio_trun_durations(data: &[u8]) -> Vec<u32> {
        let pos = data.windows(4).position(|w| w == b"trun").unwrap();
        let count =
            u32::from_be_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);
        (0..count as usize)
            .map(|i| {
                let b = pos + 16 + i * 8;
                u32::from_be_bytes([data[b], data[b + 1], data[b + 2], data[b + 3]])
            })
            .collect()
    }

    fn aac_frame(ts: u32) -> MediaFrame {
        MediaFrame {
            data: vec![0xAF, 0x01, 0xDE, 0xAD],
            timestamp_ms: ts,
            is_video: false,
        }
    }

    #[test]
    fn audio_durations_derive_from_timestamp_deltas() {
        // 48 kHz: 21.333 ms nominal; a 21 ms delta = 1008 ticks, not a fixed 1024.
        let frames = vec![aac_frame(0), aac_frame(21), aac_frame(43)];
        let data = create_audio_media_segment(&frames, 1, 0, 48_000, None).unwrap();
        assert_eq!(audio_trun_durations(&data), vec![1008, 1056, 1056]);
    }

    #[test]
    fn audio_durations_clamp_to_slot_budget_without_overlap() {
        // 47 frames nominal = 48128 ticks (1002.7 ms) vs a 967 ms GOP slot (46416 @48k):
        // the old fixed-1024 mux OVERLAPPED the next fragment's base; the clamp must fit.
        let frames: Vec<MediaFrame> = (0..47).map(|i| aac_frame(i as u32 * 21)).collect();
        let slot = 967 * 48_000 / 1000;
        let data = create_audio_media_segment(&frames, 1, 0, 48_000, Some(slot)).unwrap();
        let durations = audio_trun_durations(&data);
        let total: u64 = durations.iter().map(|&d| u64::from(d)).sum();
        assert_eq!(total, slot, "Σdurations must land exactly on the slot");
        // Individual samples stay within the 2x stretch cap and never hit zero.
        assert!(durations.iter().all(|&d| d > 0));
        // Without a budget the real deltas survive untouched.
        let free = create_audio_media_segment(&frames, 1, 0, 48_000, None).unwrap();
        let d_free = audio_trun_durations(&free);
        assert_eq!(d_free[0], 1008, "unclamped first delta = 21ms @48k");
    }

    #[test]
    fn audio_durations_stretch_capped_at_2x() {
        // One frame in a 500 ms slot: stretching to the whole slot would fake 500 ms of
        // audio from one 1024-sample frame; the cap holds it at 2048 ticks.
        let frames = vec![aac_frame(0)];
        let data =
            create_audio_media_segment(&frames, 1, 0, 48_000, Some(500 * 48_000 / 1000)).unwrap();
        assert_eq!(audio_trun_durations(&data), vec![2 * AAC_SAMPLES_PER_FRAME]);
    }

    /// End-to-end decode validation of real muxer output: FFmpeg synthesizes AAC, we mux it
    /// with `create_audio_*`, and ffprobe/ffmpeg must validate and decode it with zero errors.
    /// Skips gracefully when ffmpeg is unavailable.
    #[test]
    fn audio_fmp4_decodes_with_ffmpeg() {
        use std::fs;
        use std::process::Command;
        let have = |c: &str| Command::new(c).arg("-version").output().is_ok();
        if !have("ffmpeg") || !have("ffprobe") {
            eprintln!("skipping audio_fmp4_decodes_with_ffmpeg: ffmpeg/ffprobe not on PATH");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rf-audio-ffmpeg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let aac = dir.join("sine.aac");
        let gen = Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:a",
                "aac",
                "-f",
                "adts",
                aac.to_str().unwrap(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !gen {
            eprintln!("skipping: ffmpeg could not synthesize AAC (no lavfi/aac)");
            return;
        }

        // Parse the ADTS stream into raw AAC frames + the AudioSpecificConfig.
        let data = fs::read(&aac).unwrap();
        let mut frames: Vec<Vec<u8>> = Vec::new();
        let mut i = 0usize;
        while i + 7 <= data.len() {
            assert_eq!(data[i], 0xFF, "ADTS sync lost");
            assert_eq!(data[i + 1] & 0xF0, 0xF0, "ADTS sync lost");
            let protection_absent = data[i + 1] & 1;
            let flen = (((data[i + 3] & 0x03) as usize) << 11)
                | ((data[i + 4] as usize) << 3)
                | ((data[i + 5] as usize) >> 5);
            let hdr = if protection_absent == 1 { 7 } else { 9 };
            frames.push(data[i + hdr..i + flen].to_vec());
            i += flen;
        }
        assert!(
            frames.len() > 50,
            "too few AAC frames parsed: {}",
            frames.len()
        );
        let profile = (data[2] >> 6) & 0x03;
        let freq_index = (data[2] >> 2) & 0x0F;
        let channels = ((data[2] & 1) << 2) | (data[3] >> 6);
        let aot = profile + 1;
        let asc = [
            (aot << 3) | (freq_index >> 1),
            ((freq_index & 1) << 7) | (channels << 3),
        ];
        let seq_header = [&[0xAFu8, 0x00][..], &asc[..]].concat();

        // Mux with the REAL functions — one fragment per ~1s, like per-GOP segments.
        let cfg = parse_aac_config(&seq_header).unwrap();
        let mut out = create_audio_init_segment(&seq_header).unwrap();
        let per = (cfg.sample_rate / 1024 + 1) as usize;
        let mut bdt = 0u64;
        let mut seqno = 1u32;
        for chunk in frames.chunks(per) {
            let media: Vec<MediaFrame> = chunk
                .iter()
                .map(|p| MediaFrame {
                    data: [&[0xAFu8, 0x01][..], p].concat(),
                    timestamp_ms: 0,
                    is_video: false,
                })
                .collect();
            out.extend_from_slice(
                &create_audio_media_segment(&media, seqno, bdt, cfg.sample_rate, None).unwrap(),
            );
            bdt += 1024 * chunk.len() as u64;
            seqno += 1;
        }
        let mp4 = dir.join("out.mp4");
        fs::write(&mp4, &out).unwrap();

        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,sample_rate",
                "-of",
                "csv=p=0",
                mp4.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&probe.stdout);
        assert!(
            s.contains("aac"),
            "ffprobe did not report an AAC stream: {s}"
        );
        assert!(
            s.contains(&cfg.sample_rate.to_string()),
            "wrong sample rate: {s}"
        );

        let dec = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-i",
                mp4.to_str().unwrap(),
                "-f",
                "null",
                "-",
            ])
            .output()
            .unwrap();
        assert!(dec.status.success(), "ffmpeg decode failed");
        assert!(
            dec.stderr.is_empty(),
            "ffmpeg reported decode errors: {}",
            String::from_utf8_lossy(&dec.stderr)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Pictures with the same timestamp share the time that follows. The segment keeps its length,
    /// also for older recordings, which do not know how long their last picture stays.
    #[test]
    fn repeated_timestamps_do_not_change_the_length_of_a_segment() {
        let durations = |times: &[u32], gop_ms: u64| {
            let frames: Vec<MediaFrame> = times
                .iter()
                .enumerate()
                .map(|(n, ms)| MediaFrame {
                    data: vec![if n == 0 { 0x17 } else { 0x27 }, 1, 0, 0, 0, 1, 2, 3],
                    timestamp_ms: *ms,
                    is_video: true,
                })
                .collect();
            video_durations(&create_media_segment_lasting(&frames, 1, 0, gop_ms).unwrap())
        };
        for (times, gop_ms, whole_ms) in [
            (&[0, 40, 40, 80][..], 120, 120),
            (&[0, 40, 40, 40, 80], 120, 120),
            (&[0, 40, 80, 80], 120, 120),
            (&[0, 0, 40, 80], 120, 120),
            (&[0, 40, 80], 120, 120),
            // Older recordings stored the time of the last picture as their length.
            (&[0, 40, 40, 80], 80, 120),
            (&[0, 40, 80, 80], 80, 120),
        ] {
            let found = durations(times, gop_ms);
            assert_eq!(found.len(), times.len());
            assert_eq!(found.iter().sum::<u32>(), whole_ms * 90, "{times:?}");
            assert!(found.iter().all(|d| *d >= 13 * 90), "{times:?}: {found:?}");
        }
    }

    /// The durations in the `trun` of a video segment: 16 bytes per picture, the duration first.
    fn video_durations(segment: &[u8]) -> Vec<u32> {
        let at = segment.windows(4).position(|w| w == b"trun").unwrap();
        let word = |at: usize| u32::from_be_bytes(segment[at..at + 4].try_into().unwrap());
        (0..word(at + 8) as usize)
            .map(|n| word(at + 16 + n * 16))
            .collect()
    }
}
