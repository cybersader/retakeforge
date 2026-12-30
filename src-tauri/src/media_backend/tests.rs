use super::*;

#[test]
fn registry_discloses_compilation_and_job_availability() {
    let statuses = registry(false);
    assert_eq!(
        statuses.iter().map(|s| s.id).collect::<Vec<_>>(),
        MediaBackend::ALL
    );
    assert!(statuses[0].compiled_in && !statuses[0].available);
    assert_eq!(statuses[0].reason, Some("FFmpeg was not found on PATH"));
    assert_eq!(statuses[1].available, cfg!(feature = "media-libav"));
    assert_eq!(statuses[2].available, cfg!(feature = "media-craft"));
    assert!(statuses[2].experimental);
    for status in &statuses[1..] {
        assert!(!status.transcript_audio);
        if !status.compiled_in {
            assert_eq!(status.reason, Some(NOT_BUILT));
        }
    }
    assert!(registry(true)[0].transcript_audio);
}

#[test]
fn missing_capability_and_failed_native_attempt_fall_back() {
    let default = MediaBackend::default();
    let native = || panic!("unsupported backend must not run");
    for id in MediaBackend::ALL {
        assert_eq!(
            transcript_audio(id, || Ok::<_, ()>("cli normalizer")),
            Ok("cli normalizer")
        );
        assert_eq!(
            transcript_audio(id, || Err::<(), _>("missing decoder")),
            Err("missing decoder")
        );
        if !id.compiled_in() || id == default {
            assert_eq!(
                dispatch(id, MediaJob::Thumbnail, |_| native(), || Ok::<_, ()>(1)),
                Ok(1)
            );
        } else {
            assert_eq!(
                dispatch(
                    id,
                    MediaJob::Thumbnail,
                    |selected| {
                        assert_eq!(selected, id);
                        anyhow::bail!("invalid media")
                    },
                    || Ok::<_, ()>(2)
                ),
                Ok(2)
            );
        }
    }
}

#[cfg(feature = "media-craft")]
#[test]
fn native_panic_runs_logged_fallback() {
    let result = dispatch(
        MediaBackend::Artcraft,
        MediaJob::Thumbnail,
        |_| panic!("synthetic native unwind"),
        || Ok::<_, ()>(42),
    );
    assert_eq!(result, Ok(42));
}

#[test]
fn cli_does_not_publish_a_partial_or_empty_video() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    let other = dir.path().join(".retakeforge-export-other");
    std::fs::write(&other, b"unrelated").unwrap();
    for existing in [false, true] {
        if existing {
            std::fs::write(&output, b"previous video").unwrap();
        }
        for failure in [
            None,
            Some(std::io::ErrorKind::StorageFull),
            Some(std::io::ErrorKind::Interrupted),
        ] {
            let result = export::<anyhow::Error>(
                MediaBackend::FfmpegCli,
                &output,
                &output,
                &[],
                &output,
                |path| {
                    if let Some(kind) = failure {
                        std::fs::write(path, b"partial")?;
                        return Err(std::io::Error::from(kind).into());
                    }
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert_eq!(std::fs::read(&other).unwrap(), b"unrelated");
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                1 + usize::from(existing)
            );
            if existing {
                assert_eq!(std::fs::read(&output).unwrap(), b"previous video");
            } else {
                assert!(!output.exists());
            }
        }
    }
}

#[test]
fn cli_replaces_writable_or_removed_destination() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("video.mp4");
    let run = |remove: bool| {
        export::<anyhow::Error>(
            MediaBackend::FfmpegCli,
            &output,
            &output,
            &[],
            &output,
            |path| {
                std::fs::write(path, b"new")?;
                if remove {
                    std::fs::remove_file(&output)?;
                }
                Ok(())
            },
        )
    };
    std::fs::write(&output, b"old").unwrap();
    let original = output.metadata().unwrap().permissions();
    let mut protected = original.clone();
    protected.set_readonly(true);
    std::fs::set_permissions(&output, protected).unwrap();
    assert!(run(false).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"old");
    std::fs::set_permissions(&output, original).unwrap();
    run(false).unwrap();
    assert_eq!(std::fs::read(&output).unwrap(), b"new");
    run(true).unwrap();
    assert_eq!(std::fs::read(&output).unwrap(), b"new");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn cli_does_not_overwrite_a_file_that_appeared_during_export() {
    for replace in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("video.mp4");
        if replace {
            std::fs::write(&output, b"old").unwrap();
        }
        let error = export::<anyhow::Error>(
            MediaBackend::FfmpegCli,
            &output,
            &output,
            &[],
            &output,
            |stage| {
                std::fs::write(stage, b"new")?;
                if replace {
                    std::fs::remove_file(&output)?;
                }
                std::fs::write(&output, b"other")?;
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(std::fs::read(&output).unwrap(), b"other");
        let message = crate::stitcher::remux::StitcherError::Publication(error).user_message();
        assert!(message.contains("The destination appeared during export"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn unsupported_exclusive_move_retries_only_for_a_free_name() {
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage.mp4");
    let output = dir.path().join("video.mp4");
    #[cfg(unix)]
    let codes = [
        libc::EINVAL,
        libc::ENOTSUP,
        libc::EOPNOTSUPP,
        libc::EPERM,
        libc::ENOSYS,
    ];
    #[cfg(windows)]
    let codes = [1, 50, 87, 120];
    for code in codes {
        let retry = || retry_new_name(&stage, &output, std::io::Error::from_raw_os_error(code));
        std::fs::write(&stage, b"finished").unwrap();
        std::fs::write(&output, b"other").unwrap();
        assert!(retry().unwrap_err().is::<DestinationAppeared>());
        assert_eq!(std::fs::read(&output).unwrap(), b"other");
        std::fs::remove_file(&output).unwrap();
        retry().unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"finished");
        assert!(!stage.exists());
    }
}

#[test]
fn exclusive_move_never_retries_a_collision_or_write_failure() {
    use std::io::ErrorKind;
    let dir = tempfile::tempdir().unwrap();
    let stage = dir.path().join("stage.mp4");
    let output = dir.path().join("video.mp4");
    std::fs::write(&stage, b"finished").unwrap();
    for kind in [
        ErrorKind::AlreadyExists,
        ErrorKind::PermissionDenied,
        ErrorKind::StorageFull,
    ] {
        assert!(retry_new_name(&stage, &output, kind.into()).is_err());
        assert!(!output.exists());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("absent", &output).unwrap();
        assert!(
            retry_new_name(&stage, &output, ErrorKind::Unsupported.into())
                .unwrap_err()
                .is::<DestinationAppeared>()
        );
        assert!(output.is_symlink());
    }
}

#[cfg(unix)]
#[test]
fn cli_follows_a_relative_link_and_stages_beside_the_real_video() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("videos");
    std::fs::create_dir(&folder).unwrap();
    let real = folder.join("original");
    let link = dir.path().join("video.mp4");
    std::fs::write(&real, b"old").unwrap();
    std::os::unix::fs::symlink("videos/original", &link).unwrap();
    export::<anyhow::Error>(MediaBackend::FfmpegCli, &link, &link, &[], &link, |stage| {
        assert_eq!(
            stage.parent().unwrap().parent().unwrap(),
            folder.canonicalize().unwrap()
        );
        assert_eq!(stage.extension().unwrap(), "mp4");
        std::fs::write(stage, b"new")?;
        assert_eq!(std::fs::read(&real)?, b"old");
        Ok(())
    })
    .unwrap();
    assert!(link.is_symlink());
    assert_eq!(std::fs::read(&real).unwrap(), b"new");
}

#[test]
fn exports_to_the_same_path_wait_for_the_first_writer() {
    use std::{sync::mpsc, thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("same.mp4");
    let timeout = Duration::from_secs(10);
    let (first_entered, first_ready) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (second_start, second_started) = mpsc::channel();
    let (second_entered, second_ready) = mpsc::channel();
    let write = |cli: &mut dyn FnMut(&Path) -> anyhow::Result<()>| {
        export(MediaBackend::FfmpegCli, &path, &path, &[], &path, cli).unwrap();
    };
    thread::scope(|scope| {
        let first = scope.spawn(move || {
            write(&mut |destination| {
                first_entered.send(()).unwrap();
                released.recv_timeout(timeout).unwrap();
                std::fs::write(destination, b"first finished")?;
                Ok(())
            });
        });
        first_ready.recv_timeout(timeout).unwrap();
        assert!(
            EXPORT_LOCK.try_lock().is_err(),
            "first remux must hold the lock"
        );
        let path = &path;
        let second = scope.spawn(move || {
            second_start.send(()).unwrap();
            write(&mut |destination| {
                second_entered.send(()).unwrap();
                assert_eq!(std::fs::read(path)?, b"first finished");
                std::fs::write(destination, b"second finished")?;
                Ok(())
            });
        });
        second_started.recv_timeout(timeout).unwrap();
        let waiting = second_ready.recv_timeout(Duration::from_millis(150));
        release.send(()).unwrap();
        assert_eq!(waiting, Err(mpsc::RecvTimeoutError::Timeout));
        second_ready.recv_timeout(timeout).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    assert_eq!(std::fs::read(path).unwrap(), b"second finished");
}

#[test]
fn unsupported_native_export_uses_the_same_staged_cli_path() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("unused.flv");
    for id in [MediaBackend::Artcraft, MediaBackend::FfmpegBuiltin] {
        for ext in ["mkv", "mp4"] {
            if ext == "mp4" && id.compiled_in() {
                continue;
            }
            let output = dir.path().join(format!("export.{ext}"));
            let warning = export::<anyhow::Error>(id, &input, &input, &[], &output, |path| {
                assert_ne!(path, output);
                assert_eq!(path.extension(), output.extension());
                std::fs::write(path, b"program output without a playback check")?;
                Ok(())
            })
            .unwrap();
            assert_eq!(warning, None);
            assert_eq!(
                std::fs::read(output).unwrap(),
                b"program output without a playback check"
            );
        }
    }
}

#[cfg(any(feature = "media-craft", feature = "media-libav"))]
mod fixture {
    use super::*;
    use crate::stitcher::remux::run_ffmpeg_remux;
    use serde_json::Value;
    use std::ffi::OsStr;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::OnceLock;

    // Synthetic FFmpeg 8.1.2 fixture: testsrc2 at 96x64, 25 fps, 1.2 s, and a 997 Hz
    // sine at 48 kHz. Encoded with libopenh264 at 80k, GOP 15, yuv420p, and stereo AAC at 64k.
    const FLV: &[u8] = include_bytes!("../../tests/fixtures/media-backend.flv");

    fn tools_available() -> bool {
        static FFMPEG: OnceLock<bool> = OnceLock::new();
        static FFPROBE: OnceLock<bool> = OnceLock::new();
        for (program, available) in [("ffmpeg", &FFMPEG), ("ffprobe", &FFPROBE)] {
            if !*available.get_or_init(|| {
                Command::new(program)
                    .arg("-version")
                    .output()
                    .is_ok_and(|o| o.status.success())
            }) {
                if std::env::var_os("RETAKEFORGE_SKIP_FFMPEG_FIXTURES").is_some() {
                    eprintln!("SKIPPED: {program} not on PATH; no media fixture was measured");
                    return false;
                }
                panic!("{program} required for media fixture tests");
            }
        }
        true
    }

    fn command(program: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Vec<u8> {
        let output = Command::new(program).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{program}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn tags_from(data: &'static [u8]) -> impl Iterator<Item = (u8, &'static [u8])> {
        let mut tail = &data[13..];
        std::iter::from_fn(move || {
            if tail.is_empty() {
                return None;
            }
            let size = u32::from_be_bytes([0, tail[1], tail[2], tail[3]]) as usize;
            let result = (tail[0], &tail[11..11 + size]);
            tail = &tail[15 + size..];
            Some(result)
        })
    }

    fn tags() -> impl Iterator<Item = (u8, &'static [u8])> {
        tags_from(FLV)
    }

    fn first_video(data: &'static [u8], path: &Path) -> (&'static [u8], &'static [u8]) {
        let avc = tags_from(data)
            .find(|(kind, p)| *kind == 9 && p[1] == 0)
            .unwrap()
            .1;
        let sample = tags_from(data)
            .find(|(kind, p)| *kind == 9 && p[0] >> 4 == 1 && p[1] == 1)
            .unwrap()
            .1;
        let mut flv = b"FLV\x01\x01\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        for (ts, payload) in [(0, avc), (1, sample)] {
            let len = payload.len() as u32;
            flv.push(9);
            flv.extend_from_slice(&len.to_be_bytes()[1..]);
            flv.extend_from_slice(&[0, 0, ts, 0, 0, 0, 0]);
            flv.extend_from_slice(payload);
            flv.extend_from_slice(&(len + 11).to_be_bytes());
        }
        std::fs::write(path, flv).unwrap();
        (avc, sample)
    }

    fn native_backends() -> impl Iterator<Item = MediaBackend> {
        MediaBackend::ALL
            .into_iter()
            .filter(|&id| id != MediaBackend::FfmpegCli && id.compiled_in())
    }

    #[cfg(feature = "media-craft")]
    #[test]
    fn cli_thumbnail_falls_back_to_builtin_artcraft_when_ffmpeg_is_absent() {
        let dir = tempfile::tempdir().unwrap();
        let (avc, key) = first_video(FLV, &dir.path().join("keyframe.flv"));
        let jpeg = keyframe_thumbnail(MediaBackend::FfmpegCli, avc, key, || {
            Err::<Vec<u8>, _>("FFmpeg not available")
        })
        .expect("built-in ArtCraft decoder should decode thumbnail when FFmpeg is absent");
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
        let err = keyframe_thumbnail(MediaBackend::FfmpegCli, &[], &[], || {
            Err::<Vec<u8>, _>("FFmpeg not available")
        })
        .unwrap_err();
        assert_eq!(err, "FFmpeg not available");
    }

    #[test]
    fn fixture_thumbnail_pixels_and_jpeg_compare_with_shipping_cli() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let flv = dir.path().join("keyframe.flv");
        let (tag, key) = first_video(FLV, &flv);
        let raw = command(
            "ffmpeg",
            [
                "-v",
                "error",
                "-i",
                flv.to_str().unwrap(),
                "-frames:v",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-",
            ],
        );
        const Y: usize = 96 * 64;
        const C: usize = 48 * 32;
        assert_eq!(raw.len(), Y + 2 * C);
        let expected = cli_thumbnail_rgb(&flv, dir.path());
        for id in native_backends() {
            let picture = match id {
                #[cfg(feature = "media-libav")]
                MediaBackend::FfmpegBuiltin => libav::thumbnail(&tag[5..], &key[5..]).unwrap(),
                #[cfg(feature = "media-craft")]
                MediaBackend::Artcraft => craft::thumbnail(&tag[5..], &key[5..]).unwrap(),
                _ => unreachable!(),
            };
            assert!(picture.packed() == raw, "{id:?}: decoded pixels differ");
            let jpeg =
                keyframe_thumbnail::<()>(id, tag, key, || panic!("{id:?} fell back")).unwrap();
            let output = dir.path().join("native.jpg");
            std::fs::write(&output, jpeg).unwrap();
            let actual = decode_rgb(&output);
            let psnr = rgb_psnr(&actual, &expected);
            // Both native renderers measured 26.05 dB; 3 dB headroom allows about twice
            // the squared error for resampler/JPEG variation, on this fixture only.
            assert!(psnr >= 23.0, "{id:?} native/CLI JPEG RGB PSNR {psnr:.2} dB");
            eprintln!("{id:?} native/CLI JPEG RGB PSNR {psnr:.2} dB");
        }
    }

    fn cli_thumbnail_rgb(flv: &Path, dir: &Path) -> Vec<u8> {
        let cli_jpeg = dir.join("program.jpg");
        command(
            "ffmpeg",
            [
                "-y",
                "-v",
                "error",
                "-i",
                flv.to_str().unwrap(),
                "-frames:v",
                "1",
                "-s",
                "160x90",
                "-q:v",
                "8",
                cli_jpeg.to_str().unwrap(),
            ],
        );
        decode_rgb(&cli_jpeg)
    }

    fn decode_rgb(path: &Path) -> Vec<u8> {
        command(
            "ffmpeg",
            [
                "-v",
                "error",
                "-i",
                path.to_str().unwrap(),
                "-frames:v",
                "1",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ],
        )
    }

    fn rgb_psnr(actual: &[u8], expected: &[u8]) -> f64 {
        assert_eq!(expected.len(), 160 * 90 * 3);
        assert_eq!(actual.len(), expected.len());
        let mse = actual
            .iter()
            .zip(expected)
            .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum::<f64>()
            / expected.len() as f64;
        10.0 * (255.0_f64.powi(2) / mse).log10()
    }

    #[test]
    fn thumbnail_1080p_downscale_preserves_fine_grid_against_program() {
        if !tools_available() {
            return;
        }
        // Synthetic 1920x1080 testsrc2, with a white 960x540 top-left patch containing
        // a 2px black grid every 12px. The 12x shrink makes point sampling erase the grid.
        let source = include_bytes!("../../tests/fixtures/media-backend-1080p-grid.flv");
        let dir = tempfile::tempdir().unwrap();
        let flv = dir.path().join("keyframe.flv");
        let (avc, key) = first_video(source, &flv);
        let expected = cli_thumbnail_rgb(&flv, dir.path());
        let interior_grid_mean = |rgb: &[u8]| {
            let sum: u32 = (8..38)
                .flat_map(|y| (8..72).map(move |x| (y * 160 + x) * 3))
                .map(|i| u32::from(rgb[i]))
                .sum();
            f64::from(sum) / (30.0 * 64.0)
        };
        let expected_grid = interior_grid_mean(&expected);
        assert!(
            (150.0..215.0).contains(&expected_grid),
            "CLI grid mean {expected_grid}"
        );
        for id in native_backends() {
            let jpeg =
                keyframe_thumbnail::<()>(id, avc, key, || panic!("{id:?} fell back")).unwrap();
            let output = dir.path().join("native.jpg");
            std::fs::write(&output, jpeg).unwrap();
            let actual = decode_rgb(&output);
            let actual_grid = interior_grid_mean(&actual);
            assert!(
                (actual_grid - expected_grid).abs() <= 12.0,
                "{id:?} grid mean {actual_grid} vs CLI {expected_grid}"
            );
            let psnr = rgb_psnr(&actual, &expected);
            eprintln!("{id:?} 1080p JPEG RGB PSNR {psnr:.2} dB; grid mean {actual_grid:.1} vs CLI {expected_grid:.1}");
            // Both native engines measured 24.27 dB; leave 2.27 dB for CLI build differences.
            assert!(psnr >= 22.0, "{id:?} 1080p JPEG RGB PSNR {psnr:.2} dB");
        }
    }

    #[cfg(feature = "media-libav")]
    #[test]
    fn linked_runtime_gate_checks_registry_and_thumbnail_dispatch() {
        let rejection_expected =
            std::env::var_os("RETAKEFORGE_EXPECT_LIBAV_RUNTIME_REJECTION").is_some();
        let status = registry(true)
            .into_iter()
            .find(|status| status.id == MediaBackend::FfmpegBuiltin)
            .unwrap();
        assert!(status.compiled_in);
        assert_eq!(status.available, !rejection_expected);
        assert_eq!(
            status.reason,
            rejection_expected.then_some(libav::UNAPPROVED_RUNTIME)
        );
        let dir = tempfile::tempdir().unwrap();
        let (avc, key) = first_video(FLV, &dir.path().join("keyframe.flv"));
        let mut program_calls = 0;
        let jpeg = keyframe_thumbnail::<()>(MediaBackend::FfmpegBuiltin, avc, key, || {
            program_calls += 1;
            Ok(vec![7])
        })
        .unwrap();
        assert_eq!(program_calls, usize::from(rejection_expected));
        if rejection_expected {
            assert_eq!(jpeg, vec![7]);
            let unused = dir.path().join("unused.flv");
            let output = dir.path().join("export.mp4");
            let warning = export::<anyhow::Error>(
                MediaBackend::FfmpegBuiltin,
                &unused,
                &unused,
                &[],
                &output,
                |path| {
                    assert_ne!(path, output);
                    assert_eq!(path.extension(), output.extension());
                    std::fs::write(path, b"program output without a playback check")?;
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(warning, None);
            assert_eq!(
                std::fs::read(output).unwrap(),
                b"program output without a playback check"
            );
        } else {
            assert!(jpeg.starts_with(&[0xff, 0xd8]));
        }
    }

    fn source_and_chapters(dir: &Path) -> (PathBuf, PathBuf, Vec<OutputChapter>) {
        let source = dir.join("source.flv");
        std::fs::write(&source, FLV).unwrap();
        let metadata = dir.join("chapters.txt");
        let chapters = vec![
            OutputChapter {
                start_ms: 0,
                end_ms: 400,
                title: "Intro".into(),
            },
            OutputChapter {
                start_ms: 400,
                end_ms: 1160,
                title: "Second take".into(),
            },
        ];
        std::fs::write(
            &metadata,
            concat!(
                ";FFMETADATA1\n\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=400\ntitle=Intro\n",
                "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=400\nEND=1160\ntitle=Second take\n",
            ),
        )
        .unwrap();
        (source, metadata, chapters)
    }

    fn packet_info(path: &Path, stream: &str) -> Vec<Value> {
        let json: Value = serde_json::from_slice(&command(
            "ffprobe",
            [
                "-v",
                "error",
                "-select_streams",
                stream,
                "-show_packets",
                "-show_data_hash",
                "sha256",
                "-show_entries",
                "packet=dts_time,pts_time,duration_time,data_hash,flags",
                "-of",
                "json",
                path.to_str().unwrap(),
            ],
        ))
        .unwrap();
        json["packets"].as_array().unwrap().clone()
    }

    fn chapters(path: &Path) -> Vec<Value> {
        let json: Value = serde_json::from_slice(&command(
            "ffprobe",
            [
                "-v",
                "error",
                "-show_chapters",
                "-show_entries",
                "chapter=start_time,end_time:chapter_tags=title",
                "-of",
                "json",
                path.to_str().unwrap(),
            ],
        ))
        .unwrap();
        json["chapters"].as_array().unwrap().clone()
    }

    fn decode_video(path: &Path) -> Vec<u8> {
        command(
            "ffmpeg",
            [
                "-v",
                "error",
                "-i",
                path.to_str().unwrap(),
                "-map",
                "0:v:0",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-",
            ],
        )
    }

    fn decode_audio(path: &Path) -> Vec<f32> {
        command(
            "ffmpeg",
            [
                "-v",
                "error",
                "-i",
                path.to_str().unwrap(),
                "-map",
                "0:a:0",
                "-c:a",
                "pcm_f32le",
                "-f",
                "f32le",
                "-",
            ],
        )
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect()
    }

    fn time(row: &Value, key: &str) -> f64 {
        row[key].as_str().unwrap().parse().unwrap()
    }

    fn assert_packets(actual: &[Value], expected: &[Value], label: &str) {
        assert_eq!(actual.len(), expected.len(), "{label} packet count");
        for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(actual, expected, "{label} packet {index}");
        }
    }

    #[test]
    fn fixture_export_packets_frames_and_known_craft_differences() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, chapter_input) = source_and_chapters(dir.path());
        let cli = dir.path().join("ffmpeg-cli.mp4");
        export(
            MediaBackend::FfmpegCli,
            &source,
            &metadata,
            &chapter_input,
            &cli,
            |destination| run_ffmpeg_remux(&source, &metadata, destination),
        )
        .unwrap();
        let direct = dir.path().join("direct.mp4");
        run_ffmpeg_remux(&source, &metadata, &direct).unwrap();
        assert_eq!(
            std::fs::read(&cli).unwrap(),
            std::fs::read(&direct).unwrap()
        );
        let reference_video = packet_info(&cli, "v:0");
        let reference_audio = packet_info(&cli, "a:0");
        let reference_chapters = chapters(&cli);
        let video_pixels = decode_video(&cli);
        let audio_samples = decode_audio(&cli);
        assert_eq!((reference_video.len(), reference_chapters.len()), (30, 2));
        assert!(
            !reference_audio.is_empty() && !video_pixels.is_empty() && !audio_samples.is_empty()
        );

        for id in native_backends() {
            let output = dir.path().join(format!("{}.mp4", id.key()));
            export::<anyhow::Error>(id, &source, &metadata, &chapter_input, &output, |_| {
                panic!("{id:?} fell back")
            })
            .unwrap();
            assert_packets(&packet_info(&output, "v:0"), &reference_video, id.key());
            assert!(
                decode_video(&output) == video_pixels,
                "{id:?} decoded video differs"
            );
            assert!(
                decode_audio(&output) == audio_samples,
                "{id:?} decoded audio differs"
            );
            let actual_audio = packet_info(&output, "a:0");
            let actual_chapters = chapters(&output);
            if id == MediaBackend::FfmpegBuiltin {
                assert_packets(&actual_audio, &reference_audio, "libav audio");
                assert_eq!(actual_chapters, reference_chapters, "libav chapters");
            } else {
                assert_eq!(actual_audio.len(), reference_audio.len());
                let mut max_drift = 0.0_f64;
                for (actual, reference) in actual_audio.iter().zip(&reference_audio) {
                    assert_eq!(actual["data_hash"], reference["data_hash"]);
                    for key in ["dts_time", "pts_time"] {
                        max_drift = max_drift.max((time(actual, key) - time(reference, key)).abs());
                    }
                }
                assert!(
                    max_drift > 0.0 && max_drift < 0.001,
                    "AAC timestamp drift: {max_drift}"
                );
                assert_eq!(actual_chapters.len(), 2);
                for (actual, reference) in actual_chapters.iter().zip(&reference_chapters) {
                    assert_eq!(actual["tags"], reference["tags"]);
                    assert_eq!(actual["start_time"], reference["start_time"]);
                }
                let overrun = time(&actual_chapters[1], "end_time")
                    - time(&reference_chapters[1], "end_time");
                assert!(
                    (0.01..0.1).contains(&overrun),
                    "Craft final chapter overrun: {overrun}"
                );
            }
        }
    }

    #[test]
    fn fixture_aac_decoder_output_compares_with_cli_at_source_rate() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.flv");
        std::fs::write(&source, FLV).unwrap();
        let asc = tags().find(|(kind, p)| *kind == 8 && p[1] == 0).unwrap().1;
        let units: Vec<_> = tags()
            .filter(|(kind, p)| *kind == 8 && p[1] == 1)
            .map(|(_, p)| p[2..].to_vec())
            .collect();
        let expected = decode_audio(&source);
        for id in native_backends() {
            let output = match id {
                #[cfg(feature = "media-libav")]
                MediaBackend::FfmpegBuiltin => {
                    libav::decode_fixture_aac(&asc[2..], &units).unwrap()
                }
                #[cfg(feature = "media-craft")]
                MediaBackend::Artcraft => craft::decode_fixture_aac(&asc[2..], &units).unwrap(),
                _ => unreachable!(),
            };
            assert_eq!(output.len(), expected.len(), "{id:?}");
            assert!(output.iter().all(|sample| sample.is_finite()), "{id:?}");
            let mut peak = 0.0_f64;
            let mut error_energy = 0.0_f64;
            let mut reference_energy = 0.0_f64;
            for (&actual, &reference) in output.iter().zip(&expected) {
                let delta = f64::from(actual) - f64::from(reference);
                peak = peak.max(delta.abs());
                error_energy += delta * delta;
                reference_energy += f64::from(reference).powi(2);
            }
            assert!(reference_energy > 0.0, "AAC fixture is silent");
            let relative_rms = (error_energy / reference_energy).sqrt();
            eprintln!("{id:?} AAC peak error {peak}, signal-relative RMS error {relative_rms}");
            if id == MediaBackend::FfmpegBuiltin {
                assert_eq!(peak, 0.0, "libav and CLI AAC differ");
            } else {
                assert!(
                    peak < 0.002 && relative_rms < 0.01,
                    "ArtCraft AAC peak error {peak}, signal-relative RMS error {relative_rms}"
                );
            }
        }
    }

    #[test]
    fn native_publish_rejects_corrupt_mp4_and_reports_unverified_without_validator() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("existing.mp4");
        std::fs::write(&dest, b"previous file").unwrap();
        let corrupt = StagedExport::new(&dest).unwrap();
        std::fs::write(&corrupt.path, b"not an MP4").unwrap();
        assert!(checked(corrupt, |path| validate_playback(path, "ffmpeg".as_ref())).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"previous file");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let staged = StagedExport::new(&dest).unwrap();
        std::fs::write(&staged.path, b"native output").unwrap();
        let missing = dir.path().join("absent-ffmpeg");
        let (stage, warning) =
            checked(staged, |path| validate_playback(path, missing.as_os_str())).unwrap();
        assert_eq!(warning, Some(UNVERIFIED_EXPORT));
        stage
            .publish(&dest, writable_target(&dest).unwrap())
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"native output");
    }

    #[cfg(feature = "media-craft")]
    #[test]
    fn artcraft_long_utf8_chapter_takes_cli_fallback_without_truncation() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, _) = source_and_chapters(dir.path());
        let title = "é".repeat(150);
        let output = dir.path().join("output.mp4");
        std::fs::write(
            &metadata,
            format!(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1160\ntitle={title}\n"),
        )
        .unwrap();
        let mut fell_back = false;
        export(
            MediaBackend::Artcraft,
            &source,
            &metadata,
            &[OutputChapter {
                start_ms: 0,
                end_ms: 1160,
                title: title.clone(),
            }],
            &output,
            |destination| {
                fell_back = true;
                run_ffmpeg_remux(&source, &metadata, destination)
            },
        )
        .unwrap();
        assert!(fell_back);
        // The CLI's QuickTime chapter track retains the full title, even when its chpl table cannot.
        assert_eq!(chapters(&output)[0]["tags"]["title"], title);
    }

    /// ArtCraft refuses footage whose encoder settings change. What FFmpeg makes of it is only saved
    /// if it plays.
    #[cfg(feature = "media-craft")]
    #[test]
    fn mixed_settings_are_never_saved_unchecked() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, requested) = source_and_chapters(dir.path());
        // A second, different video header at the end of the file.
        let mut mixed = FLV.to_vec();
        let header = [0x17, 0, 0, 0, 0, 1, 2, 3, 4];
        mixed.extend([9, 0, 0, header.len() as u8, 0x10, 0, 0, 0, 0, 0, 0]);
        mixed.extend(header);
        mixed.extend((11 + header.len() as u32).to_be_bytes());
        std::fs::write(&source, mixed).unwrap();
        let output = dir.path().join("output.mp4");
        std::fs::write(&output, b"the older video").unwrap();
        let mut asked = false;
        let result = export(
            MediaBackend::Artcraft,
            &source,
            &metadata,
            &requested,
            &output,
            |destination| {
                asked = true;
                std::fs::write(destination, b"does not play").map_err(anyhow::Error::from)
            },
        );
        assert!(asked && result.is_err());
        assert_eq!(std::fs::read(&output).unwrap(), b"the older video");
    }

    #[cfg(feature = "media-craft")]
    #[test]
    fn artcraft_audio_first_44100_at_one_millisecond_remuxes() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("audio-first.flv");
        std::fs::write(
            &source,
            include_bytes!("../../tests/fixtures/media-backend-44100.flv"),
        )
        .unwrap();
        let audio = packet_info(&source, "a:0");
        let video = packet_info(&source, "v:0");
        assert_eq!(time(&audio[0], "dts_time"), 0.001);
        assert!(time(&audio[0], "dts_time") < time(&video[0], "dts_time"));
        let output = dir.path().join("output.mp4");
        let warning = export::<anyhow::Error>(
            MediaBackend::Artcraft,
            &source,
            &source,
            &[],
            &output,
            |_| panic!("audio-first ArtCraft remux fell back"),
        )
        .unwrap();
        assert_eq!(warning, None);
        assert_eq!(decode_audio(&output), decode_audio(&source));
        assert_eq!(decode_video(&output), decode_video(&source));
    }

    #[test]
    fn damaged_aac_fails_both_playback_checks_without_overwriting() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, _) = source_and_chapters(dir.path());
        let dest = dir.path().join("existing.mp4");
        run_ffmpeg_remux(&source, &metadata, &dest).unwrap();
        let known_good = std::fs::read(&dest).unwrap();
        assert!(validate_playback(&dest, "ffmpeg".as_ref()).unwrap());

        let audio = tags()
            .find(|(kind, payload)| *kind == 8 && payload[1] == 1)
            .unwrap()
            .1;
        let start = audio.as_ptr() as usize - FLV.as_ptr() as usize;
        let mut broken_bytes = FLV.to_vec();
        // Corrupt the raw AAC element without accidentally signaling an ADTS sync word.
        broken_bytes[start + 2..start + audio.len()].fill(0x80);
        let broken = dir.path().join("broken.flv");
        std::fs::write(&broken, broken_bytes).unwrap();

        for id in native_backends() {
            #[cfg(feature = "media-craft")]
            if id == MediaBackend::Artcraft {
                // Prove this input reaches the native playback gate, not just a remux error.
                let stage = StagedExport::new(&dest).unwrap();
                craft::remux(&broken, &[], &stage.path).unwrap();
                assert!(validate_playback(&stage.path, "ffmpeg".as_ref())
                    .unwrap_err()
                    .to_string()
                    .contains("Independent MP4 playback check failed"));
            }
            let mut ran_staged_fallback = false;
            let err = export(id, &broken, &metadata, &[], &dest, |destination| {
                assert_ne!(destination, dest);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = destination
                        .parent()
                        .unwrap()
                        .metadata()
                        .unwrap()
                        .permissions()
                        .mode();
                    assert_eq!(mode & 0o077, 0, "staging must stay private");
                }
                assert_eq!(std::fs::read(&dest).unwrap(), known_good);
                ran_staged_fallback = true;
                run_ffmpeg_remux(&broken, &metadata, destination)
            })
            .unwrap_err();
            assert!(ran_staged_fallback, "{id:?}");
            assert!(
                err.to_string()
                    .contains("Independent MP4 playback check failed"),
                "{id:?}: {err}"
            );
            assert!(
                err.to_string()
                    .contains("Switch Media backend to FFmpeg program"),
                "{id:?}: {err}"
            );
            let message = err.user_message();
            assert!(message.contains("Switch Media backend to FFmpeg program"));
            assert!(!message.contains("Independent MP4 playback check failed"));
            assert_eq!(std::fs::read(&dest).unwrap(), known_good);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);

            let recovered = dir.path().join("recovered.mp4");
            let warning = export(id, &broken, &metadata, &[], &recovered, |destination| {
                assert_ne!(destination, recovered);
                run_ffmpeg_remux(&source, &metadata, destination)
            })
            .unwrap();
            assert_eq!(warning, None);
            assert_eq!(std::fs::read(&recovered).unwrap(), known_good);
            std::fs::remove_file(recovered).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn native_publication_preserves_mode_or_uses_program_creation_mode() {
        use std::os::unix::fs::PermissionsExt;
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, chapter_input) = source_and_chapters(dir.path());
        let cli = dir.path().join("program.mp4");
        run_ffmpeg_remux(&source, &metadata, &cli).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        for id in native_backends() {
            let output = dir.path().join(format!("{}.mp4", id.key()));
            let export_native = || {
                export::<anyhow::Error>(id, &source, &metadata, &chapter_input, &output, |_| {
                    panic!("{id:?} fell back")
                })
                .unwrap()
            };
            assert_eq!(export_native(), None);
            assert_eq!(mode(&output), mode(&cli));
            std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o640)).unwrap();
            assert_eq!(export_native(), None);
            assert_eq!(mode(&output), 0o640);
        }
    }

    #[cfg(feature = "media-craft")]
    #[test]
    fn artcraft_falls_back_for_out_of_tolerance_chapter_ends() {
        if !tools_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (source, metadata, _) = source_and_chapters(dir.path());
        let output = dir.path().join("output.mp4");
        let (title, end_ms) = ("A long chapter", 120_000);
        std::fs::write(
            &metadata,
            format!(
                ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND={end_ms}\ntitle={title}\n"
            ),
        )
        .unwrap();
        let requested = [OutputChapter {
            start_ms: 0,
            end_ms,
            title: title.into(),
        }];
        let stage = StagedExport::new(&output).unwrap();
        let err = craft::remux(&source, &requested, &stage.path).unwrap_err();
        assert!(err.to_string().contains("requested 120000 ms"), "{err}");
        let mut fell_back = false;
        export(
            MediaBackend::Artcraft,
            &source,
            &metadata,
            &requested,
            &output,
            |destination| {
                fell_back = true;
                run_ffmpeg_remux(&source, &metadata, destination)
            },
        )
        .unwrap();
        assert!(fell_back);
        assert_eq!(time(&chapters(&output)[0], "end_time"), 120.0);
    }

    #[test]
    fn native_remux_failure_uses_staged_cli_and_propagates_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("existing.mp4");
        let missing = dir.path().join("missing.flv");
        for id in native_backends() {
            std::fs::write(&output, b"previous file").unwrap();
            let result =
                export::<anyhow::Error>(id, &missing, &missing, &[], &output, |destination| {
                    assert_ne!(destination, output);
                    assert_eq!(std::fs::read(&output).unwrap(), b"previous file");
                    Err(anyhow::anyhow!("CLI error was not swallowed"))
                });
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            assert_eq!(
                result.unwrap_err().to_string(),
                "CLI error was not swallowed"
            );
        }
    }

    #[test]
    fn export_refuses_silent_overwrite_when_disallowed_and_replaces_when_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("walk.mp4");
        let unused = dir.path().join("unused.flv");
        std::fs::write(&output, b"original video").unwrap();
        let mut called = false;
        let refused = export_with_overwrite::<anyhow::Error>(
            MediaBackend::FfmpegCli,
            &unused,
            &unused,
            &[],
            &output,
            false,
            |_| {
                called = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(
            !called,
            "exporter must not run when overwrite is disallowed"
        );
        assert!(
            refused.is::<DestinationExists>(),
            "unexpected error: {refused}"
        );
        assert_eq!(
            refused.to_string(),
            "walk.mp4 already exists. Choose another name."
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"original video");

        export_with_overwrite::<anyhow::Error>(
            MediaBackend::FfmpegCli,
            &unused,
            &unused,
            &[],
            &output,
            true,
            |destination| {
                std::fs::write(destination, b"replaced video")?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"replaced video");
    }
}
