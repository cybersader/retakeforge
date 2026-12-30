//! ArtCraft adapters, based on the craft-media bake-off in commit 7acb300.
use super::thumbnail::{Picture, Plane};
use anyhow::{ensure, Context, Result};
use craft_media::bitstream::unescape_rbsp;
use craft_media::isobmff::{
    AvcConfig, Brand, Chapter, Edit, Mp4Writer, ReadSeekSource, SampleEntry, TrackConfig,
    WriteSample, WriterOptions, MAX_CHAPTERS, MAX_CHAPTER_TITLE_BYTES,
};
use craft_video::h264::decode::{params::Sps, Decoder};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const VIDEO_TIMESCALE: u32 = 16_000;
const AAC_FRAME_SAMPLES: u32 = 1024;

pub(super) fn thumbnail(avcc: &[u8], sample: &[u8]) -> Result<Picture> {
    let mut decoder = Decoder::with_threads(1);
    decoder.configure_avcc(avcc)?;
    let mut pictures = decoder.decode(sample, 0)?;
    pictures.extend(decoder.flush());
    if let Some(error) = decoder.take_error() {
        return Err(error.into());
    }
    ensure!(
        pictures.len() == 1 && pictures[0].pts == 0 && pictures[0].key && !pictures[0].draft,
        "Expected one complete ArtCraft keyframe"
    );
    let pic = &pictures[0];
    let w = pic.width as usize;
    let h = pic.height as usize;
    let cw = pic.chroma_width as usize;
    let ch = pic.chroma_height as usize;
    ensure!(
        cw == w.div_ceil(2) && ch == h.div_ceil(2),
        "Expected an 8-bit 4:2:0 picture"
    );
    Ok(Picture {
        planes: [
            Plane::copy(&pic.y, w, h, pic.y_stride)?,
            Plane::copy(&pic.u, cw, ch, pic.uv_stride)?,
            Plane::copy(&pic.v, cw, ch, pic.uv_stride)?,
        ],
        full_range: pic.color.full_range,
    })
}

/// The footage changes its encoder settings on the way, which one MP4 track cannot describe.
#[derive(Debug)]
pub(super) struct MixedSettings;

impl std::fmt::Display for MixedSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FLV decoder configuration changed")
    }
}

impl std::error::Error for MixedSettings {}

#[derive(Clone, Copy)]
struct Packet {
    offset: u64,
    size: usize,
    ms: i64,
    composition_ms: i64,
    video: bool,
    key: bool,
}

struct FlvIndex {
    avcc: Vec<u8>,
    asc: Vec<u8>,
    packets: Vec<Packet>,
}

impl FlvIndex {
    // The spool remux has already normalized the app's timestamps and written its own FLV.
    // Index lightweight packet descriptors, then read one payload at a time while writing MP4.
    fn read(reader: &mut BufReader<File>) -> Result<Self> {
        let mut header = [0; 13];
        reader.read_exact(&mut header)?;
        ensure!(
            &header[..4] == b"FLV\x01" && header[5..] == [0, 0, 0, 9, 0, 0, 0, 0],
            "Unsupported FLV header"
        );
        let mut index = Self {
            avcc: Vec::new(),
            asc: Vec::new(),
            packets: Vec::new(),
        };
        let be24 = |b: &[u8]| u32::from_be_bytes([0, b[0], b[1], b[2]]);
        let mut tag = [0; 11];
        while reader.read(&mut tag[..1])? == 1 {
            reader.read_exact(&mut tag[1..])?;
            let size = be24(&tag[1..4]);
            let timestamp = i64::from(u32::from_be_bytes([tag[7], tag[4], tag[5], tag[6]]));
            let start = reader.stream_position()?;
            let tag_len = match tag[0] {
                9 => 5,
                8 => 2,
                18 => 0, // Ignore metadata tags; project chapters are passed separately.
                _ => anyhow::bail!("Unsupported FLV tag {}", tag[0]),
            };
            if tag_len != 0 {
                ensure!(size >= tag_len as u32, "Truncated FLV media tag");
                let mut prefix = [0; 5];
                reader.read_exact(&mut prefix[..tag_len])?;
                let video = tag[0] == 9;
                ensure!(
                    (video && prefix[0] & 0xf == 7) || (!video && prefix[0] >> 4 == 10),
                    "ArtCraft export expects H.264 video and optional AAC audio"
                );
                let size = size as usize - tag_len;
                match prefix[1] {
                    0 => {
                        // Configuration changes need a new sample description, not a silent merge.
                        ensure!(
                            (1..=u16::MAX as usize).contains(&size),
                            "Invalid decoder configuration size"
                        );
                        let config = if video {
                            &mut index.avcc
                        } else {
                            &mut index.asc
                        };
                        let mut fresh = vec![0; size];
                        reader.read_exact(&mut fresh)?;
                        if !config.is_empty() && *config != fresh {
                            return Err(MixedSettings.into());
                        }
                        *config = fresh;
                    }
                    1 => {
                        ensure!(size > 0, "Empty FLV sample");
                        ensure!(
                            !(if video { &index.avcc } else { &index.asc }).is_empty(),
                            "Missing FLV decoder configuration"
                        );
                        index.packets.push(Packet {
                            offset: start + tag_len as u64,
                            size,
                            ms: timestamp,
                            composition_ms: i64::from(
                                i32::from_be_bytes([prefix[2], prefix[3], prefix[4], 0]) >> 8,
                            ),
                            video,
                            key: !video || prefix[0] >> 4 == 1,
                        });
                    }
                    2 if video => {} // AVC end-of-sequence marker, not an MP4 sample.
                    _ => anyhow::bail!("Unsupported FLV packet type {}", prefix[1]),
                }
            }
            reader.seek(SeekFrom::Start(start + u64::from(size)))?;
            let mut previous = [0; 4];
            reader.read_exact(&mut previous)?;
            ensure!(
                u32::from_be_bytes(previous) == 11 + size,
                "Invalid FLV previous-tag size"
            );
        }
        ensure!(!index.avcc.is_empty(), "Missing AVC configuration");
        Ok(index)
    }
}

fn to_ticks(ms: i64, timescale: u32) -> i64 {
    (ms * i64::from(timescale)).div_euclid(1000)
}

struct SampleTiming {
    duration: u32,
    offset: i32,
}

struct TrackTiming {
    samples: Vec<SampleTiming>,
    edits: Vec<Edit>,
}

fn timing(
    packets: &[Packet],
    video: bool,
    timescale: u32,
    last_duration: u32,
    origin_ms: i64,
) -> Result<TrackTiming> {
    let track: Vec<_> = packets.iter().filter(|p| p.video == video).collect();
    let first = track.first().context("Missing track packets")?;
    let origin = to_ticks(first.ms, timescale);
    // FLV has whole milliseconds. A sound packet that is this close to the end of the one before it
    // follows it without a hole, as in FFmpeg.
    let rounding = 2 * i64::from(timescale) / 1000;
    let mut at: Vec<i64> = Vec::with_capacity(track.len());
    for p in &track {
        let own = to_ticks(p.ms, timescale) - origin;
        let follows = at.last().map(|last| last + i64::from(last_duration));
        at.push(match follows {
            Some(follows) if !video && (follows - own).abs() <= rounding => follows,
            _ => own,
        });
    }
    let mut min_pts = i64::MAX;
    let mut max_end = i64::MIN;
    let mut samples = Vec::with_capacity(track.len());
    for (i, p) in track.iter().enumerate() {
        let dts = at[i];
        let offset = i32::try_from(to_ticks(p.composition_ms, timescale))?;
        let duration = if let Some(next) = at.get(i + 1) {
            u32::try_from(next - dts)?
        } else {
            last_duration
        };
        ensure!(duration > 0, "Nonpositive duration for ArtCraft sample {i}");
        let pts = dts + i64::from(offset);
        min_pts = min_pts.min(pts);
        max_end = max_end.max(pts + i64::from(duration));
        samples.push(SampleTiming { duration, offset });
    }
    // Compare the exact FLV origins before converting relative presentation ticks. At
    // 44.1 kHz, round-tripping an absolute 1 ms timestamp can turn it into 0 ms.
    let skip_ms = first.ms - origin_ms + (min_pts * 1000).div_euclid(i64::from(timescale));
    ensure!(
        skip_ms >= 0 && min_pts >= 0,
        "Unsupported negative media edit origin"
    );
    let mut edits = Vec::new();
    if skip_ms > 0 {
        edits.push(Edit {
            segment_duration: skip_ms.try_into()?,
            media_time: -1,
            media_rate: 0x10000,
        });
    }
    if video || skip_ms > 0 {
        let span_ms = ((max_end - min_pts) * 1000).div_euclid(i64::from(timescale));
        edits.push(Edit {
            segment_duration: span_ms.try_into()?,
            media_time: min_pts,
            media_rate: 0x10000,
        });
    }
    Ok(TrackTiming { samples, edits })
}

pub(super) fn remux(input: &Path, chapters: &[super::OutputChapter], output: &Path) -> Result<()> {
    let mut reader = BufReader::new(File::open(input)?);
    let input = FlvIndex::read(&mut reader)?;
    let avc = AvcConfig::parse(&input.avcc)?;
    ensure!(
        avc.sps.len() == 1,
        "ArtCraft export expects a single AVC SPS"
    );
    let sps = Sps::parse(&unescape_rbsp(avc.sps[0].get(1..).context("Empty SPS")?))?;
    let (.., width, height) = sps.crop_rect();
    let mut video_entry = SampleEntry::avc(avc, width.try_into()?, height.try_into()?);
    if let (Some(vui), Some(params)) = (sps.vui.as_ref(), video_entry.video.as_mut()) {
        let (x, y) = vui.sar;
        if x != 0 && y != 0 {
            params.pixel_aspect = Some((x.into(), y.into()));
        }
    }
    let cadence_ms = sps
        .vui
        .as_ref()
        .and_then(|vui| vui.timing)
        .filter(|(units, scale, _)| *units > 0 && *scale > 0)
        .map(|(units, scale, _)| 2000 * i64::from(units) / i64::from(scale))
        .filter(|&ms| ms > 0)
        .or_else(|| {
            let stamps: Vec<_> = input
                .packets
                .iter()
                .filter(|p| p.video)
                .map(|p| p.ms)
                .collect();
            let mut deltas: Vec<_> = stamps
                .windows(2)
                .map(|p| p[1] - p[0])
                .filter(|&d| d > 0)
                .collect();
            deltas.sort_unstable();
            deltas.get(deltas.len() / 2).copied()
        })
        .context("Cannot infer final video sample duration")?;
    let origin_ms = input
        .packets
        .iter()
        .map(|p| p.ms + p.composition_ms)
        .min()
        .context("Empty media")?;
    let video = timing(
        &input.packets,
        true,
        VIDEO_TIMESCALE,
        to_ticks(cadence_ms, VIDEO_TIMESCALE).try_into()?,
        origin_ms,
    )?;

    let mut opts = WriterOptions::new(Brand::Mp4);
    opts.movie_timescale = 1_000;
    ensure!(
        chapters.len() <= MAX_CHAPTERS,
        "ArtCraft would truncate chapters"
    );
    ensure!(
        chapters.windows(2).all(|w| w[0].start_ms < w[1].start_ms),
        "ArtCraft would reorder or merge chapter starts"
    );
    // ArtCraft accepts starts only. Verify the inferred ends after writing.
    for chapter in chapters {
        let title = &chapter.title;
        ensure!(
            title.len() <= MAX_CHAPTER_TITLE_BYTES
                && title.trim() == title
                && !title.chars().any(char::is_control),
            "ArtCraft would alter a chapter title"
        );
        opts.chapters.push(Chapter {
            start: chapter.start_ms,
            title: title.clone(),
        });
    }
    let expected_chapters = opts.chapters.clone();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .truncate(true)
        .open(output)?;
    let mut writer = Mp4Writer::new(file, opts)?;
    let mut config = TrackConfig::new(video_entry, VIDEO_TIMESCALE);
    config.edits = video.edits;
    let video_id = writer.add_track(config)?;
    let mut video_samples = video.samples.into_iter();
    let mut audio_track = if input.packets.iter().any(|p| !p.video) {
        let audio = craft_audio::aac::AudioSpecificConfig::parse(&input.asc)?;
        ensure!(
            audio.object_type == 2
                && !audio.sbr
                && !audio.frame_length_flag
                && matches!(audio.channel_config, 1 | 2),
            "ArtCraft export expects AAC-LC mono/stereo with 1024-sample frames"
        );
        let timing = timing(
            &input.packets,
            false,
            audio.sample_rate,
            AAC_FRAME_SAMPLES,
            origin_ms,
        )?;
        let entry = SampleEntry::aac(input.asc, audio.channel_config.into(), audio.sample_rate);
        let mut config = TrackConfig::new(entry, audio.sample_rate);
        config.edits = timing.edits;
        Some((writer.add_track(config)?, timing.samples.into_iter()))
    } else {
        None
    };
    let mut sample = Vec::new();
    for p in input.packets {
        super::stop::EXPORTS.check()?;
        let (track, timing) = if p.video {
            (video_id, video_samples.next())
        } else {
            let (id, samples) = audio_track.as_mut().context("Missing AAC track")?;
            (*id, samples.next())
        };
        let t = timing.context("Missing ArtCraft sample timing")?;
        reader.seek(SeekFrom::Start(p.offset))?;
        sample.resize(p.size, 0);
        reader.read_exact(&mut sample)?;
        writer.write_sample(
            track,
            WriteSample {
                data: &sample,
                duration: t.duration,
                composition_offset: t.offset,
                is_sync: p.key,
            },
        )?;
    }
    drop(writer.finish_faststart()?);
    if !expected_chapters.is_empty() {
        // The writer can also drop starts at or beyond the measured movie duration.
        let source = ReadSeekSource::new(File::open(output)?)?;
        let file = craft_media::isobmff::open(&source)?;
        ensure!(
            file.chpl_chapters == expected_chapters
                && file.read_chapters(&source)? == expected_chapters,
            "ArtCraft did not preserve all chapter starts and titles"
        );
        let chapter_track = file
            .tracks
            .iter()
            .filter(|track| track.enabled)
            .flat_map(|track| &track.references)
            .find(|(kind, _)| kind == b"chap")
            .and_then(|(_, ids)| ids.first())
            .and_then(|id| file.tracks.iter().find(|track| track.id == *id))
            .context("ArtCraft did not write a QuickTime chapter track")?;
        ensure!(
            chapter_track.timescale == 1_000 && chapter_track.samples.len() == chapters.len(),
            "Unexpected ArtCraft chapter track timing"
        );
        const MAX_CHAPTER_END_DRIFT_MS: u64 = 100;
        for (i, (chapter, sample)) in chapters.iter().zip(&chapter_track.samples).enumerate() {
            let end_ms = chapter
                .start_ms
                .checked_add(u64::from(sample.duration))
                .context("Invalid ArtCraft chapter end")?;
            ensure!(end_ms.abs_diff(chapter.end_ms) <= MAX_CHAPTER_END_DRIFT_MS,
                "ArtCraft chapter {} ends at {end_ms} ms, requested {} ms (over {MAX_CHAPTER_END_DRIFT_MS} ms apart)",
                i + 1, chapter.end_ms);
        }
    }
    Ok(())
}

// Kept in fixture coverage until transcript provenance and native normalization are qualified.
#[cfg(test)]
pub(super) fn decode_fixture_aac(asc: &[u8], access_units: &[Vec<u8>]) -> Result<Vec<f32>> {
    use craft_audio::aac::{AudioSpecificConfig, Decoder};
    let mut decoder = Decoder::from_config(AudioSpecificConfig::parse(asc)?)?;
    let mut pcm = Vec::new();
    for access_unit in access_units {
        let frame = decoder.decode(access_unit)?;
        ensure!(
            frame.len() == decoder.channels()
                && frame.iter().all(|p| p.len() == AAC_FRAME_SAMPLES as usize),
            "Unexpected ArtCraft audio layout"
        );
        for i in 0..AAC_FRAME_SAMPLES as usize {
            pcm.extend(frame.iter().map(|plane| plane[i]));
        }
    }
    Ok(pcm)
}
