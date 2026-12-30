//! Records a generated clock the way the RTMP server does, exports it and measures the MP4.
//!
//! Needs `ffmpeg` and `ffprobe`. The source shows a frame counter, a flash and a beep each second.

use bytes::Bytes;
use retakeforge::buffer::SourceId;
use retakeforge::media_backend::MediaBackend;
use retakeforge::stitcher::{
    export_gops_with_chapters, GopOrigin, OutputChapter, OutputClock, RecordedIn,
};
use retakeforge::video::{Gop, GopBuilder};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

struct Case {
    name: &'static str,
    rate: &'static str,
    fps: f64,
    group: u32,
    sample_rate: u32,
    b_frames: u32,
    /// Recorded parts, with a pause of three seconds after each.
    parts: u64,
    part_seconds: u64,
}

fn run(program: &str, args: &[&str]) -> Vec<u8> {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("{program}: {e}"));
    assert!(
        output.status.success(),
        "{program}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// Everything as it was recorded.
    Plain,
    /// The parts in another order. Every second one comes from a second stream, whose clock
    /// happens to continue 400 ms after the last keyframe of the part in front of it.
    TwoStreamsReordered,
    /// A relay that joins in the middle of a group and repeats its headers with time 0.
    Relay,
}

#[derive(Clone)]
struct Tag {
    video: bool,
    ms: u32,
    data: Vec<u8>,
}

/// Every audio and video tag of an FLV file. These are the packets OBS sends over RTMP.
fn flv_tags(path: &Path) -> Vec<Tag> {
    let bytes = std::fs::read(path).unwrap();
    let mut tags = Vec::new();
    let mut at = 13;
    while at + 11 <= bytes.len() {
        let b = &bytes[at..at + 11];
        let size = u32::from_be_bytes([0, b[1], b[2], b[3]]) as usize;
        if matches!(b[0], 8 | 9) {
            tags.push(Tag {
                video: b[0] == 9,
                ms: u32::from_be_bytes([b[7], b[4], b[5], b[6]]),
                data: bytes[at + 11..at + 11 + size].to_vec(),
            });
        }
        at += 11 + size + 4;
    }
    tags
}

/// The sound packet between two parts.
const SILENT_STEREO: [u8; 6] = [0x21, 0, 0, 0, 0, 0x1C];

fn hash(data: &[u8]) -> String {
    use sha2::Digest;
    let sum = sha2::Sha256::digest(data);
    sum.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Recording {
    gops: Vec<Gop>,
    origins: Vec<GopOrigin>,
    part_starts: Vec<usize>,
    avc: Vec<u8>,
    aac: Vec<u8>,
}

fn record(tags: &[Tag], case: &Case) -> Recording {
    let mut builder = GopBuilder::new();
    let mut result = Recording {
        gops: Vec::new(),
        origins: Vec::new(),
        part_starts: vec![0],
        avc: Vec::new(),
        aac: Vec::new(),
    };
    let cycle = (case.part_seconds + 3) * 1000;
    let mut paused = false;
    for tag in tags {
        if tag.data[1] == 0 {
            let header = if tag.video {
                &mut result.avc
            } else {
                &mut result.aac
            };
            *header = tag.data.clone();
        }
        // Half a second off the keyframe, as when a person presses Space.
        // A header has no time of its own.
        let now_paused = if tag.data[1] == 0 {
            paused
        } else {
            u64::from(tag.ms) % cycle >= case.part_seconds * 1000 + 500
        };
        if now_paused {
            paused = true;
            continue;
        }
        let data = Bytes::from(tag.data.clone());
        let at = Duration::from_millis(u64::from(tag.ms));
        if tag.video {
            if std::mem::take(&mut paused) {
                builder.reset();
                result.part_starts.push(result.gops.len());
            }
            result.gops.extend(builder.push_video_data(&data, at));
        } else if !paused {
            builder.push_audio_data(&data, at);
        }
    }
    result.gops.extend(builder.flush());
    result
        .part_starts
        .retain(|first| *first < result.gops.len());
    result.origins = origins(0, 1, 0, result.gops.len());
    result
}

fn origins(take: usize, source: u128, first_seq: usize, count: usize) -> Vec<GopOrigin> {
    (first_seq..first_seq + count)
        .map(|seq| GopOrigin {
            take,
            source: RecordedIn::Session(SourceId::from_u128(source).unwrap()),
            seq: seq as u64,
        })
        .collect()
}

fn relay(tags: Vec<Tag>) -> Vec<Tag> {
    let headers: Vec<Tag> = tags.iter().filter(|t| t.data[1] == 0).cloned().collect();
    let mut result = headers.clone();
    let mut keyframes = 0;
    for tag in tags {
        if tag.data[1] == 0 || tag.ms < 400 {
            continue;
        }
        if tag.video && tag.data[0] == 0x17 {
            keyframes += 1;
            if keyframes % 5 == 0 {
                result.extend(headers.clone());
            }
        }
        result.push(tag);
    }
    for tag in result.iter_mut().filter(|t| t.data[1] == 0) {
        tag.ms = 0;
    }
    result
}

fn two_streams_reordered(recording: Recording) -> Recording {
    let mut result = Recording {
        gops: Vec::new(),
        origins: Vec::new(),
        part_starts: Vec::new(),
        ..recording
    };
    let count = recording.part_starts.len();
    for take in 0..count {
        let part = (take * 2 + 1) % count;
        let first = recording.part_starts[part];
        let next = recording.part_starts.get(part + 1);
        let mut gops = recording.gops[first..*next.unwrap_or(&recording.gops.len())].to_vec();
        if take % 2 == 1 {
            let before = result.gops.last().unwrap().pts.as_millis() as i64;
            let shift = before + 400 - gops[0].pts.as_millis() as i64;
            for gop in &mut gops {
                gop.pts = Duration::from_millis((gop.pts.as_millis() as i64 + shift) as u64);
                for frame in &mut gop.frames {
                    frame.timestamp_ms = (i64::from(frame.timestamp_ms) + shift) as u32;
                }
            }
        }
        result.part_starts.push(result.gops.len());
        let source = 1 + take as u128 % 2;
        let seq = if take % 2 == 1 {
            result.gops.len()
        } else {
            first
        };
        result
            .origins
            .extend(origins(take, source, seq, gops.len()));
        result.gops.extend(gops);
    }
    result
}

fn number(value: &serde_json::Value) -> f64 {
    value.as_str().unwrap().parse().unwrap()
}

/// The exporters in this build.
fn backends() -> Vec<MediaBackend> {
    let mut all = vec![MediaBackend::FfmpegCli];
    if cfg!(feature = "media-craft") {
        all.push(MediaBackend::Artcraft);
    }
    if cfg!(feature = "media-libav") {
        all.push(MediaBackend::FfmpegBuiltin);
    }
    all
}

fn generate(case: &Case) -> Vec<Tag> {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.flv");
    let seconds = (case.parts * (case.part_seconds + 3)).to_string();
    let counter = (0..15)
        .map(|i| {
            format!(
                ",drawbox=x={}:y=60:w=9:h=20:c=white:t=fill:enable='mod(floor(n/{}),2)'",
                5 + 10 * i,
                1 << i
            )
        })
        .collect::<String>();
    let picture = format!(
        "color=c=0x285c84:s=160x90:r={},drawbox=w=iw:h=18:c=white:t=fill:enable='lt(mod(t,1),0.1)'{counter}",
        case.rate
    );
    let sound = format!(
        "aevalsrc=0.35*sin(2*PI*880*t)*lt(mod(t\\,1)\\,0.1)+0.004*(random(0)-0.5):s={}",
        case.sample_rate
    );
    run(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &picture,
            "-f",
            "lavfi",
            "-i",
            &sound,
            "-t",
            &seconds,
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &case.group.to_string(),
            "-sc_threshold",
            "0",
            "-bf",
            &case.b_frames.to_string(),
            "-c:a",
            "aac",
            "-ac",
            "2",
            source.to_str().unwrap(),
        ],
    );
    flv_tags(&source)
}

fn check(case: &Case, cut: Cut) {
    let mut tags = generate(case);
    if cut == Cut::Relay {
        tags = relay(tags);
    }
    let mut recording = record(&tags, case);
    if cut == Cut::TwoStreamsReordered {
        recording = two_streams_reordered(recording);
    }
    for old_project in [false, true] {
        for backend in backends() {
            measure(case, cut, &mut recording, old_project, backend);
        }
    }
}

/// Exports the recording and compares the file with it. An old project keeps its short lengths
/// from then on.
fn measure(
    case: &Case,
    cut: Cut,
    recording: &mut Recording,
    old_project: bool,
    backend: MediaBackend,
) {
    let dir = tempfile::tempdir().unwrap();
    let gops = &mut recording.gops;
    let pictures = gops
        .iter()
        .flat_map(|g| &g.frames)
        .filter(|f| f.is_picture())
        .count();
    let expected_ms = pictures as f64 * 1000.0 / case.fps;
    let shown_ms: u128 = gops.iter().map(|g| g.duration.as_millis()).sum();
    if old_project {
        for gop in gops.iter_mut() {
            gop.duration = gop.first_to_last_picture();
        }
    }

    let clock = OutputClock::new(gops, &recording.origins);
    let chapters: Vec<OutputChapter> = recording
        .part_starts
        .iter()
        .enumerate()
        .map(|(i, first)| OutputChapter {
            start_ms: clock.file_ms(*first, 0),
            end_ms: recording
                .part_starts
                .get(i + 1)
                .map_or(clock.end_ms(), |next| clock.file_ms(*next, 0)),
            title: format!("Part {}", i + 1),
        })
        .collect();
    let output = dir.path().join("export.mp4");
    export_gops_with_chapters(
        &mut gops.clone(),
        &clock,
        Some(recording.avc.clone()),
        Some(recording.aac.clone()),
        &chapters,
        &output,
        backend,
        dir.path(),
    )
    .unwrap();

    let probe = |args: &[&str]| -> serde_json::Value {
        let mut all = vec!["-v", "error", "-of", "json"];
        all.extend(args);
        all.push(output.to_str().unwrap());
        serde_json::from_slice(&run("ffprobe", &all)).unwrap()
    };
    let info = probe(&["-show_format", "-show_chapters"]);
    // A backend that refuses hands over to the FFmpeg program, which signs its files.
    let signed = info["format"]["tags"]["encoder"].is_string();
    assert_eq!(signed, backend != MediaBackend::Artcraft, "{}", case.name);
    let length_ms = number(&info["format"]["duration"]) * 1000.0;
    // What the exporter got, in order: part of the export, time in the source, what is in it.
    let sent = |video: bool| -> Vec<(usize, f64, String)> {
        gops.iter()
            .enumerate()
            .flat_map(|(i, g)| g.frames.iter().map(move |f| (i, f)))
            .filter(|(_, f)| f.is_video == video && f.data[1] == 1)
            .map(|(i, f)| {
                let (wrapper, shown_later) = if video {
                    // 24 bits with a sign: a picture can be shown before the time of its packet.
                    let b = [f.data[2], f.data[3], f.data[4], 0];
                    (5, i32::from_be_bytes(b) >> 8)
                } else {
                    (2, 0)
                };
                let at = f64::from(f.timestamp_ms) + f64::from(shown_later);
                (i, at, hash(&f.data[wrapper..]))
            })
            .collect()
    };
    let mut moved = Vec::new();
    let mut first_shown = vec![f64::MAX; gops.len()];
    for (kind, video) in [("v", true), ("a", false)] {
        let packets = probe(&[
            "-select_streams",
            kind,
            "-show_entries",
            "packet=pts_time,data_hash",
            "-show_data_hash",
            "sha256",
        ]);
        let packets = packets["packets"].as_array().unwrap().clone();
        let sent = sent(video);
        let joins = recording.part_starts.len() - 1;
        if video {
            assert_eq!(packets.len(), sent.len(), "{}: pictures", case.name);
        }
        let mut shown: Vec<f64> = packets
            .iter()
            .map(|p| number(&p["pts_time"]) * 1000.0)
            .collect();
        shown.sort_by(f64::total_cmp);
        let step = if video {
            1000.0 / case.fps
        } else {
            1_024_000.0 / f64::from(case.sample_rate)
        };
        // Pause cuts a recording in the order of its packets. With B-frames, the picture before the last
        // one can be missing then, and nothing follows it at the end of the file.
        let whole = shown.len() - usize::from(video && case.b_frames > 0);
        for pair in shown[..whole].windows(2) {
            let off = (pair[1] - pair[0] - step).abs();
            assert!(off <= 2.1, "{}: {kind} {pair:?}", case.name);
        }
        if !video {
            // Every sound packet right behind the other from the first to the last. The times that the
            // exporters get are whole milliseconds.
            let grid = shown.iter().zip(0u32..);
            let off = grid.map(|(at, n)| (at - shown[0] - f64::from(n) * step).abs());
            let off = off.fold(0.0, f64::max);
            println!("{}: {kind} off the grid by {off:.2} ms", case.name);
            assert!(off <= 1.0, "{}: {off} ms", case.name);
        }
        let mut shift = vec![(0.0, 0.0); gops.len()];
        let (mut silent, mut left_out) = (0, 0);
        let mut sent = sent.into_iter().peekable();
        for packet in &packets {
            let found = packet["data_hash"].as_str().unwrap();
            let found = found.rsplit(':').next().unwrap();
            if !video && found == hash(&SILENT_STEREO) {
                silent += 1;
                continue;
            }
            // Packets are left out only at joins, one or two of them.
            let mut skipped = 0;
            let (gop, at) = loop {
                let (gop, at, own) = sent.next().expect("a packet that was recorded");
                if own == found {
                    break (gop, at);
                }
                skipped += 1;
                assert!(!video && skipped <= 2, "{}: {kind} packet", case.name);
            };
            left_out += skipped;
            let pts = number(&packet["pts_time"]) * 1000.0;
            shift[gop].0 += pts - at;
            shift[gop].1 += 1.0;
            if video {
                first_shown[gop] = first_shown[gop].min(pts);
            }
        }
        assert!(sent.count() <= 1);
        assert!(
            silent <= joins && left_out <= 2 * joins,
            "{silent} {left_out}"
        );
        moved.push(shift.iter().map(|(sum, n)| sum / n).collect::<Vec<_>>());
    }
    // Sound minus picture for every group, against the source.
    let offset: Vec<f64> = moved[1].iter().zip(&moved[0]).map(|(a, v)| a - v).collect();
    let chapter_error: Vec<f64> = info["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&recording.part_starts)
        .map(|(c, first)| number(&c["start_time"]) * 1000.0 - first_shown[*first])
        .collect();
    let worst = |v: &[f64]| v.iter().fold(0.0_f64, |a, b| a.max(b.abs()));
    println!(
        "{}{}{}, {}: {} joins, {pictures} pictures = {expected_ms:.0} ms, shown {shown_ms} ms, file \
         {length_ms:.0} ms, chapters off by {:.1} ms at most, sound against picture {:.1} / {:.1} \
         / {:.1} ms at start, middle, end, {:.1} at most",
        case.name,
        match cut {
            Cut::Plain => "",
            Cut::TwoStreamsReordered => ", two streams reordered",
            Cut::Relay => ", relay",
        },
        if old_project { " (old project)" } else { "" },
        backend.key(),
        recording.part_starts.len() - 1,
        worst(&chapter_error[1..]),
        offset[0],
        offset[offset.len() / 2],
        offset[offset.len() - 1],
        worst(&offset),
    );

    let frame_ms = 1000.0 / case.fps;
    let joins = recording.part_starts.len() as f64 - 1.0;
    assert_eq!(chapter_error.len(), case.parts as usize);
    // The first chapter begins with the file. FFmpeg sends sound shortly before its first
    // picture, so that picture is not at 0 here.
    assert_eq!(number(&info["chapters"][0]["start_time"]), 0.0);
    assert!(
        (-100.0..=0.0).contains(&chapter_error[0]),
        "{chapter_error:?}"
    );
    assert!(worst(&chapter_error[1..]) <= 1.0, "{chapter_error:?}");
    assert!(old_project || (shown_ms as f64 - expected_ms).abs() <= frame_ms + joins);
    assert!(
        (-frame_ms - 24.0..=frame_ms + joins + 24.0).contains(&(length_ms - expected_ms)),
        "{length_ms} for {expected_ms}"
    );
    // Half a sound packet, and the rounding to milliseconds. FFmpeg sends its sound a little early, and
    // the first group shows by how much.
    let packet_ms = 1_024_000.0 / f64::from(case.sample_rate);
    assert!(worst(&offset) <= packet_ms / 2.0 + 3.0, "{offset:?}");
}

#[test]
fn twelve_minutes_with_24_pauses_stay_in_step() {
    let case = Case {
        name: "30 fps, 48 kHz",
        rate: "30",
        fps: 30.0,
        group: 30,
        sample_rate: 48_000,
        b_frames: 0,
        parts: 25,
        part_seconds: 26,
    };
    check(&case, Cut::Plain);
}

#[test]
fn other_formats_stay_in_step() {
    let base = Case {
        name: "2 s groups",
        rate: "30",
        fps: 30.0,
        group: 60,
        sample_rate: 48_000,
        b_frames: 0,
        parts: 5,
        part_seconds: 15,
    };
    for case in [
        Case {
            name: "60 fps",
            rate: "60",
            fps: 60.0,
            ..base
        },
        Case {
            name: "29.97 fps, 44.1 kHz",
            rate: "30000/1001",
            fps: 30_000.0 / 1001.0,
            group: 30,
            sample_rate: 44_100,
            ..base
        },
        Case {
            name: "B-frames",
            group: 30,
            b_frames: 2,
            ..base
        },
        base,
    ] {
        check(&case, Cut::Plain);
    }
}

#[test]
fn two_streams_and_a_relay_stay_in_step() {
    let case = Case {
        name: "30 fps",
        rate: "30",
        fps: 30.0,
        group: 30,
        sample_rate: 48_000,
        b_frames: 0,
        parts: 5,
        part_seconds: 15,
    };
    check(&case, Cut::TwoStreamsReordered);
    check(&case, Cut::Relay);
}

/// Titles that a person can type, two chapters on the same picture, and sound that goes on after
/// the last picture. Every exporter has to take them without handing over to the FFmpeg program.
#[test]
fn awkward_chapters_reach_the_file_through_every_exporter() {
    let case = Case {
        name: "chapters",
        rate: "30",
        fps: 30.0,
        group: 30,
        sample_rate: 48_000,
        b_frames: 0,
        parts: 2,
        part_seconds: 5,
    };
    let recording = record(&generate(&case), &case);
    let mut gops = recording.gops;
    let last = gops.last_mut().unwrap();
    let until = last.pts.as_millis() as u32 + 200;
    last.frames
        .retain(|f| !f.is_video || f.timestamp_ms < until);
    let clock = OutputClock::new(&gops, &recording.origins);
    let second = clock.file_ms(recording.part_starts[1], 0);
    let chapter = |start_ms, title: &str| OutputChapter {
        start_ms,
        end_ms: clock.end_ms(),
        title: title.into(),
    };
    let chapters = [
        chapter(0, "  a=b; #1 \\ \u{e4}\n"),
        chapter(second, "The part"),
        chapter(second, "A marker on its first picture"),
    ];
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("export.mp4");
        export_gops_with_chapters(
            &mut gops.clone(),
            &clock,
            Some(recording.avc.clone()),
            Some(recording.aac.clone()),
            &chapters,
            &output,
            backend,
            dir.path(),
        )
        .unwrap();
        let info: serde_json::Value = serde_json::from_slice(&run(
            "ffprobe",
            &[
                "-v",
                "error",
                "-of",
                "json",
                "-show_chapters",
                "-show_format",
                output.to_str().unwrap(),
            ],
        ))
        .unwrap();
        let signed = info["format"]["tags"]["encoder"].is_string();
        assert_eq!(signed, backend != MediaBackend::Artcraft);
        let found: Vec<_> = info["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                let start = (number(&c["start_time"]) * 1000.0).round() as u64;
                (start, c["tags"]["title"].as_str().unwrap().to_string())
            })
            .collect();
        let expected = [
            (0, "a=b; #1 \\ \u{e4}".to_string()),
            (second, "The part".to_string()),
        ];
        assert_eq!(found, expected, "{}", backend.key());
    }
}
