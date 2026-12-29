//! Records a generated clock the way the RTMP server does, exports it and measures the MP4.
//!
//! Needs `ffmpeg` and `ffprobe`. The source shows a frame counter, a flash and a beep each second.

use bytes::Bytes;
use retakeforge::media_backend::MediaBackend;
use retakeforge::stitcher::{export_gops_with_chapters, OutputChapter, OutputClock};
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

struct Recording {
    gops: Vec<Gop>,
    part_starts: Vec<usize>,
    avc: Vec<u8>,
    aac: Vec<u8>,
}

fn record(tags: &[Tag], case: &Case) -> Recording {
    let mut builder = GopBuilder::new();
    let mut result = Recording {
        gops: Vec::new(),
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
        let now_paused = u64::from(tag.ms) % cycle >= case.part_seconds * 1000 + 500;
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
    result
}

fn number(value: &serde_json::Value) -> f64 {
    value.as_str().unwrap().parse().unwrap()
}

fn check(case: &Case, old_project: bool) {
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
        "aevalsrc=0.35*sin(2*PI*880*t)*lt(mod(t\\,1)\\,0.1):s={}",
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
    let tags = flv_tags(&source);
    let mut recording = record(&tags, case);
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

    let clock = OutputClock::of(gops);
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
        gops.clone(),
        Some(recording.avc.clone()),
        Some(recording.aac.clone()),
        &chapters,
        &output,
        MediaBackend::FfmpegCli,
    )
    .unwrap();

    let probe = |args: &[&str]| -> serde_json::Value {
        let mut all = vec!["-v", "error", "-of", "json"];
        all.extend(args);
        all.push(output.to_str().unwrap());
        serde_json::from_slice(&run("ffprobe", &all)).unwrap()
    };
    let info = probe(&["-show_format", "-show_chapters"]);
    let length_ms = number(&info["format"]["duration"]) * 1000.0;
    // What the exporter got, in order: part of the export, time in the source, size.
    let sent = |video: bool| -> Vec<(usize, f64, usize)> {
        gops.iter()
            .enumerate()
            .flat_map(|(i, g)| g.frames.iter().map(move |f| (i, f)))
            .filter(|(_, f)| f.is_video == video && f.data[1] == 1)
            .map(|(i, f)| {
                let (wrapper, shown_later) = if video {
                    let b = [0, f.data[2], f.data[3], f.data[4]];
                    (5, u32::from_be_bytes(b))
                } else {
                    (2, 0)
                };
                let at = f64::from(f.timestamp_ms + shown_later);
                (i, at, f.data.len() - wrapper)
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
            "packet=pts_time,size",
        ]);
        let packets = packets["packets"].as_array().unwrap().clone();
        let sent = sent(video);
        assert_eq!(packets.len(), sent.len(), "{}: {kind} packets", case.name);
        let mut shift = vec![(0.0, 0.0); gops.len()];
        for (packet, (gop, at, size)) in packets.iter().zip(sent) {
            assert_eq!(number(&packet["size"]) as usize, size, "{}", case.name);
            let pts = number(&packet["pts_time"]) * 1000.0;
            shift[gop].0 += pts - at;
            shift[gop].1 += 1.0;
            if video {
                first_shown[gop] = first_shown[gop].min(pts);
            }
        }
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
        "{}{}: {} joins, {pictures} pictures = {expected_ms:.0} ms, shown {shown_ms} ms, file \
         {length_ms:.0} ms, chapters off by {:.1} ms at most, sound against picture {:.1} / {:.1} \
         / {:.1} ms at start, middle, end, {:.1} at most",
        case.name,
        if old_project { " (old project)" } else { "" },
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
    assert!((shown_ms as f64 - expected_ms).abs() <= frame_ms + joins);
    assert!(
        (-frame_ms..=frame_ms + 24.0 * joins).contains(&(length_ms - expected_ms)),
        "{length_ms} for {expected_ms}"
    );
    assert!(worst(&offset) <= 3.0, "{offset:?}");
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
    check(&case, false);
    check(&case, true);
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
        check(&case, false);
        check(&case, true);
    }
}
