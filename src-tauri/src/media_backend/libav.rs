//! Linked libav adapters, based on the ffmpeg-next bake-off in commit 7acb300.
use super::thumbnail::{Picture, Plane};
use anyhow::{anyhow, bail, ensure, Result};
use ff::codec::{decoder, threading, Id};
use ff::format::{self, Pixel};
#[cfg(test)]
use ff::format::{sample, Sample};
use ff::media::Type;
use ffmpeg_next as ff;
use std::path::Path;
use std::sync::OnceLock;

pub(super) const UNAPPROVED_RUNTIME: &str =
    "Loaded FFmpeg libraries do not match the approved build";

pub(super) fn unavailable() -> Option<&'static str> {
    static APPROVED: OnceLock<bool> = OnceLock::new();
    let approved = APPROVED.get_or_init(|| {
        use ff::ffi::*;
        let matches = |reported: *const std::ffi::c_char, expected: &str| {
            // FFmpeg's identity getters return NUL-terminated, static strings, or null.
            !reported.is_null()
                && unsafe { std::ffi::CStr::from_ptr(reported) }.to_bytes() == expected.as_bytes()
        };
        // SAFETY: These parameterless getters inspect the loaded libraries without initializing
        // their codec state. They must run before ffmpeg-next or any native media operation.
        let approved = unsafe {
            matches(av_version_info(), env!("RF_LIBAV_VERSION"))
                && [
                    avutil_configuration(),
                    avcodec_configuration(),
                    avformat_configuration(),
                ]
                .into_iter()
                .all(|v| matches(v, env!("RF_LIBAV_CONFIG")))
                && [avutil_license(), avcodec_license(), avformat_license()]
                    .into_iter()
                    .all(|v| matches(v, env!("RF_LIBAV_LICENSE")))
        };
        if !approved {
            tracing::warn!(target: super::TARGET, "{UNAPPROVED_RUNTIME}");
        }
        approved
    });
    (!*approved).then_some(UNAPPROVED_RUNTIME)
}

// ffmpeg-next registers Rust-side error strings in process-global storage.
fn init() -> Result<()> {
    if let Some(reason) = unavailable() {
        bail!(reason);
    }
    static INIT: OnceLock<std::result::Result<(), ff::Error>> = OnceLock::new();
    INIT.get_or_init(ff::init)
        .as_ref()
        .map(|_| ())
        .map_err(|err| anyhow!("FFmpeg initialization failed: {err}"))
}

pub(super) fn remux(input: &Path, metadata: &Path, output: &Path) -> Result<()> {
    init()?;
    for path in [input, metadata, output] {
        ensure!(
            path.to_str().is_some_and(|s| !s.as_bytes().contains(&0)),
            "Unsupported libav path"
        );
    }
    let mut source = format::input(&input)?;
    let metadata = format::input(&metadata)?;
    let mut destination = format::output_as(output, "mp4")?;
    let streams: Vec<_> = source
        .streams()
        .map(|s| (s.time_base(), s.parameters().medium()))
        .collect();
    ensure!(
        streams.iter().filter(|x| x.1 == Type::Video).count() == 1
            && streams.iter().filter(|x| x.1 == Type::Audio).count() <= 1
            && streams
                .iter()
                .all(|x| matches!(x.1, Type::Video | Type::Audio)),
        "Expected one video stream and optional audio"
    );
    for s in source.streams() {
        let mut out = destination.add_stream(None)?;
        out.set_parameters(s.parameters());
        out.set_time_base(s.time_base());
        // As in FFmpeg's stream-copy setup, let the muxer infer a duration for video
        // packets when FLV leaves it unknown. Without this, the last frame can be discarded.
        out.set_avg_frame_rate(s.avg_frame_rate());
        // SAFETY: stream parameters are live and uniquely writable via the output stream;
        // clearing the FLV container's codec tag lets the MP4 muxer choose its own tag.
        unsafe {
            (*out.parameters().as_mut_ptr()).codec_tag = 0;
        }
    }
    for chapter in metadata.chapters() {
        let tags = chapter.metadata();
        let title = tags.get("title").unwrap_or("");
        ensure!(!title.as_bytes().contains(&0), "Invalid chapter title");
        destination.add_chapter(
            chapter.id(),
            chapter.time_base(),
            chapter.start(),
            chapter.end(),
            title,
        )?;
    }
    let mut opts = ff::Dictionary::new();
    opts.set("movflags", "+faststart");
    destination.write_header_with(opts)?;

    // SAFETY: read-only access to the live input AVFormatContext. AV_NOPTS_VALUE means no shift.
    let origin = unsafe { (*source.as_ptr()).start_time };
    let mut audio_rescale_last = ff::ffi::AV_NOPTS_VALUE;
    loop {
        super::stop::EXPORTS.check()?;
        let mut pkt = ff::Packet::empty();
        match pkt.read(&mut source) {
            Ok(()) => {}
            Err(ff::Error::Eof) => break,
            Err(err) => return Err(err.into()),
        }
        let index = pkt.stream();
        let &(timebase, medium) = streams
            .get(index)
            .ok_or_else(|| anyhow!("Unexpected packet stream"))?;
        let target = destination
            .stream(index)
            .ok_or_else(|| anyhow!("Missing output stream"))?;
        let output_tb = target.time_base();
        if origin != ff::ffi::AV_NOPTS_VALUE {
            use ff::Rescale;
            let shift = origin.rescale((1, ff::ffi::AV_TIME_BASE), timebase);
            pkt.set_pts(pkt.pts().map(|ts| ts - shift));
            pkt.set_dts(pkt.dts().map(|ts| ts - shift));
        }
        if medium == Type::Audio {
            // Reproduce ffmpeg CLI's AAC stream-copy rescaling from fftools/ffmpeg_mux.c.
            let input_dts = pkt.dts().ok_or_else(|| anyhow!("Missing AAC DTS"))?;
            let par = target.parameters();
            // SAFETY: par points to this live output stream; FFmpeg takes neither ownership nor
            // mutable access to it. The rescale accumulator is initialized and exclusively owned.
            let dts = unsafe {
                let sample_rate = (*par.as_ptr()).sample_rate;
                if sample_rate <= 0 {
                    bail!("Invalid AAC sample rate");
                }
                let mut dur = ff::ffi::av_get_audio_frame_duration2(
                    par.as_ptr().cast_mut(),
                    i32::try_from(pkt.size())?,
                );
                if dur <= 0 {
                    dur = (*par.as_ptr()).frame_size;
                }
                ff::ffi::av_rescale_delta(
                    timebase.into(),
                    input_dts,
                    ff::Rational(1, sample_rate).into(),
                    dur,
                    &mut audio_rescale_last,
                    output_tb.into(),
                )
            };
            use ff::Rescale;
            pkt.set_pts(Some(dts));
            pkt.set_dts(Some(dts));
            pkt.set_duration(pkt.duration().rescale(timebase, output_tb));
        } else {
            pkt.rescale_ts(timebase, output_tb);
        }
        pkt.set_position(-1);
        pkt.write_interleaved(&mut destination)?;
    }
    destination.write_trailer()?;
    Ok(())
}

fn open_decoder(id: Id, extra: &[u8], threads: usize) -> Result<decoder::Opened> {
    init()?;
    let codec = decoder::find(id).ok_or_else(|| anyhow!("Native FFmpeg decoder not built"))?;
    let mut context = ff::codec::Context::new_with_codec(codec);
    let size = i32::try_from(extra.len())?;
    let len = extra
        .len()
        .checked_add(ff::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
        .ok_or_else(|| anyhow!("Extradata overflow"))?;
    // SAFETY: context is a fresh, owned codec allocation with no previous extradata. FFmpeg
    // requires av_malloc-compatible storage followed by zero padding and frees it with context.
    // `len` includes both the whole copied slice and the padding; source storage doesn't alias it.
    unsafe {
        let ptr = ff::ffi::av_mallocz(len).cast::<u8>();
        if ptr.is_null() {
            bail!("Could not allocate padded FFmpeg extradata");
        }
        ptr.copy_from_nonoverlapping(extra.as_ptr(), extra.len());
        (*context.as_mut_ptr()).extradata = ptr;
        (*context.as_mut_ptr()).extradata_size = size;
    }
    context.set_threading(threading::Config {
        kind: if id == Id::H264 {
            threading::Type::Slice
        } else {
            threading::Type::None
        },
        count: threads,
        ..Default::default()
    });
    let mut d = context.decoder();
    d.check(decoder::Check::EXPLODE);
    Ok(d.open_as(codec)?)
}

fn drain<T: std::ops::DerefMut<Target = ff::Frame>>(
    d: &mut decoder::Opened,
    frame: &mut T,
    mut consume: impl FnMut(&T) -> Result<()>,
) -> Result<()> {
    loop {
        match d.receive_frame(frame) {
            Ok(()) if frame.is_corrupt() => {
                bail!("Native FFmpeg returned a corrupt frame");
            }
            Ok(()) => consume(frame)?,
            Err(ff::Error::Eof) => break,
            Err(ff::Error::Other { errno }) if errno == ff::error::EAGAIN => break,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

pub(super) fn thumbnail(avcc: &[u8], sample: &[u8]) -> Result<Picture> {
    let mut decoder = open_decoder(Id::H264, avcc, 1)?;
    let mut packet = ff::Packet::copy(sample);
    packet.set_pts(Some(0));
    packet.set_dts(Some(0));
    decoder.send_packet(&packet)?;
    let mut frame = ff::frame::Video::empty();
    let mut picture = None;
    let mut pack = |frame: &ff::frame::Video| -> Result<()> {
        ensure!(
            picture.is_none(),
            "Native FFmpeg returned more than one picture"
        );
        ensure!(
            matches!(frame.format(), Pixel::YUV420P | Pixel::YUVJ420P) && frame.planes() == 3,
            "Expected an 8-bit 4:2:0 picture"
        );
        let plane = |i| {
            Plane::copy(
                frame.data(i),
                frame.plane_width(i) as usize,
                frame.plane_height(i) as usize,
                frame.stride(i),
            )
        };
        picture = Some(Picture {
            planes: [plane(0)?, plane(1)?, plane(2)?],
            full_range: frame.format() == Pixel::YUVJ420P
                || frame.color_range() == ff::color::Range::JPEG,
        });
        Ok(())
    };
    drain(&mut decoder, &mut frame, &mut pack)?;
    decoder.send_eof()?;
    drain(&mut decoder, &mut frame, &mut pack)?;
    picture.ok_or_else(|| anyhow!("Native FFmpeg did not produce a picture"))
}

// Raw decoder qualification only; transcription continues to use its existing CLI normalizer.
#[cfg(test)]
pub(super) fn decode_fixture_aac(asc: &[u8], access_units: &[Vec<u8>]) -> Result<Vec<f32>> {
    let mut decoder = open_decoder(Id::AAC, asc, 1)?;
    let mut frame = ff::frame::Audio::empty();
    let mut pcm = Vec::new();
    let mut pack = |f: &ff::frame::Audio| -> Result<()> {
        ensure!(
            f.format() == Sample::F32(sample::Type::Planar)
                && f.samples() == 1024
                && (1..=2).contains(&f.channels()),
            "Unexpected libav AAC sample layout"
        );
        let planes: Vec<_> = (0..f.channels())
            .map(|i| f.plane::<f32>(usize::from(i)))
            .collect();
        for i in 0..f.samples() {
            pcm.extend(planes.iter().map(|p| p[i]));
        }
        Ok(())
    };
    for packet in access_units {
        decoder.send_packet(&ff::Packet::copy(packet))?;
        drain(&mut decoder, &mut frame, &mut pack)?;
    }
    decoder.send_eof()?;
    drain(&mut decoder, &mut frame, &mut pack)?;
    Ok(pcm)
}
