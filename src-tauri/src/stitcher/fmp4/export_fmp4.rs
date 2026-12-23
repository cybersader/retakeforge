//! Read only the bounded iso6 subset emitted by mux_paired_take_fmp4. Trim and
//! export share one parser so they cannot disagree about valid cut points.
use super::{stage::audio_edits, write_box};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

pub const MAX_PAIRED_TAKE_BYTES: u64 = 17 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopKeyFrame<'a> {
    pub index: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub idr: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFrames<'a> {
    pub avcc: &'a [u8],
    pub frames: Vec<GopKeyFrame<'a>>,
}

pub fn paired_intervals(data: &[u8], duration: u64) -> Option<Vec<(u64, u64)>> {
    Some(
        layout(data, duration)?
            .pairs
            .iter()
            .map(Pair::video_span)
            .collect(),
    )
}

pub fn paired_keyframes(data: &[u8], duration: u64) -> Option<KeyFrames<'_>> {
    let layout = layout(data, duration)?;
    let avcc = layout.video.avcc()?;
    let frames = layout
        .pairs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            Some(GopKeyFrame {
                index: u32::try_from(i).ok()?,
                start_ms: p.video.start_ms,
                end_ms: p.video.end_ms,
                idr: p.video.first_sample()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(KeyFrames { avcc, frames })
}

fn word(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        data.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}

fn wide(data: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        data.get(offset..)?.get(..8)?.try_into().ok()?,
    ))
}

fn expect_box<'a>(data: &mut &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    let size = word(data, 0)? as usize;
    if data.get(4..8)? != kind {
        return None;
    }
    let payload = data.get(8..size)?;
    *data = data.get(size..)?;
    Some(payload)
}

fn clock(data: &[u8]) -> Option<u64> {
    match (word(data, 0)?, data.len()) {
        (0, 8) => Some(word(data, 4)?.into()),
        (0x01000000, 12) => wide(data, 4),
        _ => None,
    }
}

fn set_clock(data: &mut [u8], ticks: u64) -> Option<()> {
    match data.len() {
        8 => data
            .get_mut(4..)?
            .copy_from_slice(&u32::try_from(ticks).ok()?.to_be_bytes()),
        12 => data.get_mut(4..)?.copy_from_slice(&ticks.to_be_bytes()),
        _ => return None,
    }
    Some(())
}

struct Track<'a> {
    id: u32,
    ticks_per_ms: u64,
    lead_ms: u64,
    tkhd: &'a [u8],
    mdia: &'a [u8],
}

impl<'a> Track<'a> {
    fn avcc(&self) -> Option<&'a [u8]> {
        let mut media = self.mdia;
        expect_box(&mut media, b"mdhd")?;
        expect_box(&mut media, b"hdlr")?;
        let mut minf = expect_box(&mut media, b"minf")?;
        expect_box(&mut minf, b"vmhd")?;
        expect_box(&mut minf, b"dinf")?;
        let mut stbl = expect_box(&mut minf, b"stbl")?;
        let stsd = expect_box(&mut stbl, b"stsd")?;
        if word(stsd, 0)? != 0 || word(stsd, 4)? != 1 {
            return None;
        }
        let mut entries = stsd.get(8..)?;
        let entry = expect_box(&mut entries, b"avc1")?;
        let mut children = entry.get(78..)?;
        let avcc = expect_box(&mut children, b"avcC")?;
        (entries.is_empty() && children.is_empty()).then_some(avcc)
    }
}

fn track(mut trak: &[u8], video: bool, movie_ticks: u64) -> Option<Track<'_>> {
    let tkhd = expect_box(&mut trak, b"tkhd")?;
    let id = word(tkhd, 12)?;
    let mut lead_ms = 0;
    if !video && trak.get(4..8)? == b"edts" {
        let mut edits = expect_box(&mut trak, b"edts")?;
        let list = expect_box(&mut edits, b"elst")?;
        let lead = wide(list, 8)?;
        if !edits.is_empty()
            || list.len() != 48
            || word(list, 0)? != 0x01000000
            || word(list, 4)? != 2
            || lead % 90 != 0
            || wide(list, 16)? != u64::MAX
            || word(list, 24)? != 65536
            || wide(list, 28)? != movie_ticks.checked_sub(lead)?
            || wide(list, 36)? != 0
            || word(list, 44)? != 65536
        {
            return None;
        }
        lead_ms = lead / 90;
    }
    let mdia = expect_box(&mut trak, b"mdia")?;
    let mut media = mdia;
    let mdhd = expect_box(&mut media, b"mdhd")?;
    let handler = expect_box(&mut media, b"hdlr")?;
    let scale = word(mdhd, 12)?;
    let (kind, expected_scale) = if video {
        (b"vide", 90000)
    } else {
        (b"soun", 48000)
    };
    if !trak.is_empty()
        || *tkhd.first()? != 0
        || *mdhd.first()? != 0
        || id == 0
        || handler.get(8..12)? != kind
        || scale != expected_scale
        || expect_box(&mut media, b"minf")?.is_empty()
        || !media.is_empty()
    {
        return None;
    }
    Some(Track {
        id,
        ticks_per_ms: u64::from(scale / 1000),
        lead_ms,
        tkhd,
        mdia,
    })
}

struct Fragment<'a> {
    bytes: &'a [u8],
    tfdt: std::ops::Range<usize>,
    base: u64,
    start_ms: u64,
    end_ms: u64,
}

impl<'a> Fragment<'a> {
    fn first_sample(&self) -> Option<&'a [u8]> {
        let mut boxes = self.bytes;
        let mut moof = expect_box(&mut boxes, b"moof")?;
        let mdat = expect_box(&mut boxes, b"mdat")?;
        expect_box(&mut moof, b"mfhd")?;
        let mut traf = expect_box(&mut moof, b"traf")?;
        expect_box(&mut traf, b"tfhd")?;
        expect_box(&mut traf, b"tfdt")?;
        let trun = expect_box(&mut traf, b"trun")?;
        let size = word(trun, 16)? as usize;
        mdat.get(..size)
    }

    // The paired muxer sets no trex duration: every validated run carries
    // explicit (duration, size, flags) triples. Keep only complete AAC packets.
    fn audio_until(&self, end_ms: u64, ticks_per_ms: u64) -> Option<Vec<u8>> {
        let limit = end_ms
            .checked_sub(self.start_ms)?
            .checked_mul(ticks_per_ms)?;
        let mut boxes = self.bytes;
        let mut moof = expect_box(&mut boxes, b"moof")?;
        let payload = expect_box(&mut boxes, b"mdat")?;
        let mfhd = expect_box(&mut moof, b"mfhd")?;
        let mut traf = expect_box(&mut moof, b"traf")?;
        let tfhd = expect_box(&mut traf, b"tfhd")?;
        let tfdt = expect_box(&mut traf, b"tfdt")?;
        let trun = expect_box(&mut traf, b"trun")?;
        let mut ticks = 0u64;
        let mut bytes = 0usize;
        let mut run = trun.get(..12)?.to_vec();
        for entry in trun.get(12..)?.chunks_exact(12) {
            ticks = ticks.checked_add(u64::from(word(entry, 0)?))?;
            if ticks > limit {
                break;
            }
            bytes = bytes.checked_add(word(entry, 4)? as usize)?;
            run.extend_from_slice(entry);
        }
        if bytes == 0 {
            return Some(Vec::new());
        }
        let count = u32::try_from((run.len() - 12) / 12).ok()?;
        let removed = u32::try_from(trun.len() - run.len()).ok()?;
        let offset = word(trun, 8)?.checked_sub(removed)?;
        run[4..8].copy_from_slice(&count.to_be_bytes());
        run[8..12].copy_from_slice(&offset.to_be_bytes());
        let mut traf = write_box(b"tfhd", tfhd);
        traf.extend(write_box(b"tfdt", tfdt));
        traf.extend(write_box(b"trun", &run));
        let mut moof = write_box(b"mfhd", mfhd);
        moof.extend(write_box(b"traf", &traf));
        let mut result = write_box(b"moof", &moof);
        result.extend(write_box(b"mdat", payload.get(..bytes)?));
        Some(result)
    }

    fn copy_to(&self, out: &mut Vec<u8>, sequence: u32, origin: u64, bytes: &[u8]) -> Option<()> {
        let offset = out.len();
        out.extend_from_slice(bytes);
        let fragment = out.get_mut(offset..)?;
        // The parser requires mfhd first: two box headers plus version/flags.
        fragment
            .get_mut(20..24)?
            .copy_from_slice(&sequence.to_be_bytes());
        set_clock(
            fragment.get_mut(self.tfdt.clone())?,
            self.base.checked_sub(origin)?,
        )
    }
}

fn fragment<'a>(
    data: &mut &'a [u8],
    track: &Track<'_>,
    video: bool,
    sequence: u32,
    cursor: &mut u64,
) -> Option<Fragment<'a>> {
    let original = *data;
    let mut moof = expect_box(data, b"moof")?;
    let moof_len = moof.len();
    let mdat = expect_box(data, b"mdat")?;
    let mfhd = expect_box(&mut moof, b"mfhd")?;
    let mut traf = expect_box(&mut moof, b"traf")?;
    let tfhd = expect_box(&mut traf, b"tfhd")?;
    let tfdt = expect_box(&mut traf, b"tfdt")?;
    let clock_end = (8 + moof_len).checked_sub(traf.len())?;
    let trun = expect_box(&mut traf, b"trun")?;
    let count = word(trun, 4)? as usize;
    let base = clock(tfdt)?;
    if !moof.is_empty()
        || !traf.is_empty()
        || mfhd.len() != 8
        || word(mfhd, 0)? != 0
        || word(mfhd, 4)? != sequence
        || tfhd.len() != 8
        || word(tfhd, 0)? != 0x020000
        || word(tfhd, 4)? != track.id
        || base != *cursor
        || word(trun, 0)? != 0x701
        || !(1..=256).contains(&count)
        || trun.len() != 12 + 12 * count
        || word(trun, 8)? as usize != moof_len + 16
    {
        return None;
    }
    let mut size = 0usize;
    for (i, sample) in trun.get(12..)?.chunks_exact(12).enumerate() {
        let ticks = u64::from(word(sample, 0)?);
        let bytes = word(sample, 4)? as usize;
        let flags = if !video || i == 0 {
            0x0200_0000
        } else {
            0x0101_0000
        };
        if ticks == 0 || ticks % track.ticks_per_ms != 0 || bytes == 0 || word(sample, 8)? != flags
        {
            return None;
        }
        *cursor = cursor.checked_add(ticks)?;
        size = size.checked_add(bytes)?;
    }
    if size != mdat.len() {
        return None;
    }
    let ms = |ticks| track.lead_ms.checked_add(ticks / track.ticks_per_ms);
    Some(Fragment {
        bytes: original.get(..original.len().checked_sub(data.len())?)?,
        tfdt: clock_end.checked_sub(tfdt.len())?..clock_end,
        base,
        start_ms: ms(base)?,
        end_ms: ms(*cursor)?,
    })
}

struct Pair<'a> {
    video: Fragment<'a>,
    audio: Fragment<'a>,
}
impl Pair<'_> {
    fn video_span(&self) -> (u64, u64) {
        (self.video.start_ms, self.video.end_ms)
    }
}

struct Layout<'a> {
    init_prefix: &'a [u8],
    movie_prefix: &'a [u8],
    video: Track<'a>,
    audio: Track<'a>,
    mvex: &'a [u8],
    pairs: Vec<Pair<'a>>,
}

fn layout(source: &[u8], duration: u64) -> Option<Layout<'_>> {
    if source.len() as u64 > MAX_PAIRED_TAKE_BYTES {
        return None;
    }
    let ticks = duration.checked_mul(90)?;
    let mut data = source;
    if expect_box(&mut data, b"ftyp")?.get(..4)? != b"iso6" {
        return None;
    }
    let init_prefix = source.get(..source.len() - data.len())?;
    let movie = expect_box(&mut data, b"moov")?;
    let mut moov = movie;
    let mvhd = expect_box(&mut moov, b"mvhd")?;
    if *mvhd.first()? != 0 || word(mvhd, 12)? != 90000 {
        return None;
    }
    let video = track(expect_box(&mut moov, b"trak")?, true, ticks)?;
    let movie_prefix = movie.get(..movie.len() - moov.len())?;
    let audio = track(expect_box(&mut moov, b"trak")?, false, ticks)?;
    let mvex = expect_box(&mut moov, b"mvex")?;
    if !moov.is_empty() || video.id == audio.id {
        return None;
    }
    let mut defaults = mvex;
    if defaults.get(4..8)? == b"mehd" && clock(expect_box(&mut defaults, b"mehd")?)? != ticks {
        return None;
    }
    for id in [video.id, audio.id] {
        if word(expect_box(&mut defaults, b"trex")?, 4)? != id {
            return None;
        }
    }
    if !defaults.is_empty() {
        return None;
    }
    let (mut v, mut a) = (0, 0);
    let mut pairs = Vec::new();
    while !data.is_empty() {
        if pairs.len() >= crate::rtmp::dvr::MAX_ROWS {
            return None;
        }
        let seq = u32::try_from(pairs.len())
            .ok()?
            .checked_mul(2)?
            .checked_add(1)?;
        let video = fragment(&mut data, &video, true, seq, &mut v)?;
        let audio = fragment(&mut data, &audio, false, seq.checked_add(1)?, &mut a)?;
        // Ingest assigns AAC packets by their start time to the matching GOP.
        if audio.start_ms.checked_sub(video.start_ms)? > 23
            || audio.end_ms.checked_sub(video.end_ms)? > 23
            || audio.start_ms >= video.end_ms
        {
            return None;
        }
        pairs.push(Pair { video, audio });
    }
    if pairs.last()?.audio.end_ms != duration {
        return None;
    }
    Some(Layout {
        init_prefix,
        movie_prefix,
        video,
        audio,
        mvex,
        pairs,
    })
}

impl Layout<'_> {
    fn cut(&self, start: u64, end: u64) -> Option<Vec<u8>> {
        let mut selected = self
            .pairs
            .iter()
            .filter(|p| p.video.start_ms >= start && p.video.end_ms <= end)
            .peekable();
        let first = *selected.peek()?;
        if first.video.start_ms != start {
            return None;
        }
        let ticks = end.checked_sub(start)?.checked_mul(90)?;
        let lead = first.audio.start_ms.checked_sub(start)?;
        // Both tfdt clocks restart at zero. A new empty edit retains the true
        // AAC offset of this GOP, not the offset of the original first GOP.
        let mut trak = write_box(b"tkhd", self.audio.tkhd);
        trak.extend(audio_edits(ticks, lead).ok()?);
        trak.extend(write_box(b"mdia", self.audio.mdia));
        let mut mvex = self.mvex.to_vec();
        if mvex.get(4..8)? == b"mehd" {
            let size = word(&mvex, 0)? as usize;
            set_clock(mvex.get_mut(8..size)?, ticks)?;
        }
        let mut movie = self.movie_prefix.to_vec();
        movie.extend(write_box(b"trak", &trak));
        movie.extend(write_box(b"mvex", &mvex));
        let mut out = self.init_prefix.to_vec();
        out.extend(write_box(b"moov", &movie));
        let mut seq = 1u32;
        let mut cursor = start;
        for pair in selected {
            if pair.video.start_ms != cursor {
                return None;
            }
            pair.video
                .copy_to(&mut out, seq, first.video.base, pair.video.bytes)?;
            let shortened;
            let audio = if pair.audio.end_ms > end {
                shortened = pair.audio.audio_until(end, self.audio.ticks_per_ms)?;
                shortened.as_slice()
            } else {
                pair.audio.bytes
            };
            if !audio.is_empty() {
                pair.audio
                    .copy_to(&mut out, seq.checked_add(1)?, first.audio.base, audio)?;
            } else if pair.video.end_ms != end || cursor == start {
                return None;
            }
            seq = seq.checked_add(2)?;
            cursor = pair.video.end_ms;
        }
        (cursor == end).then_some(out)
    }
}

pub struct SlicedFmp4<'a> {
    pub bytes: Cow<'a, [u8]>,
    pub exported_sha256: String,
    pub exported_duration_ms: u64,
}

#[derive(Debug)]
pub struct ExportError;

pub fn slice_codec_copy_fmp4(
    source_bytes: &[u8],
    trim_start_ms: u64,
    trim_end_ms: u64,
    full_duration_ms: u64,
) -> Result<SlicedFmp4<'_>, ExportError> {
    let source = layout(source_bytes, full_duration_ms).ok_or(ExportError)?;
    let bytes = if trim_start_ms == 0 && trim_end_ms == full_duration_ms {
        Cow::Borrowed(source_bytes)
    } else {
        Cow::Owned(source.cut(trim_start_ms, trim_end_ms).ok_or(ExportError)?)
    };
    Ok(SlicedFmp4 {
        exported_sha256: format!("{:x}", Sha256::digest(&bytes)),
        exported_duration_ms: trim_end_ms.checked_sub(trim_start_ms).ok_or(ExportError)?,
        bytes,
    })
}
