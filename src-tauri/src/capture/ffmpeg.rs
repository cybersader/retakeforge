//! Is the FFmpeg program there, and is it new enough for a camera?
use serde::Serialize;
use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// The first version with `-fps_mode`, which every camera command uses.
const OLDEST: (u32, u32) = (5, 1);

#[cfg_attr(test, derive(serde::Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ffmpeg {
    Ready,
    Missing,
    TooOld,
}

/// Which advice about getting FFmpeg is true on this computer.
#[cfg_attr(test, derive(serde::Deserialize))]
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum System {
    Debian,
    Fedora,
    Arch,
    Linux,
    Windows,
    Macos,
}

pub(super) fn system() -> System {
    if cfg!(target_os = "windows") {
        System::Windows
    } else if cfg!(target_os = "macos") {
        System::Macos
    } else {
        linux_family(&std::fs::read_to_string("/etc/os-release").unwrap_or_default())
    }
}

fn linux_family(release: &str) -> System {
    let names: Vec<&str> = ["ID=", "ID_LIKE="]
        .iter()
        .filter_map(|key| release.lines().find_map(|line| line.strip_prefix(key)))
        .flat_map(|value| value.trim_matches(['"', '\'']).split_whitespace())
        .collect();
    let is = |name: &str| names.contains(&name);
    if is("debian") || is("ubuntu") {
        System::Debian
    } else if is("fedora") {
        System::Fedora
    } else if is("arch") {
        System::Arch
    } else {
        System::Linux
    }
}

/// Builds without a release number, such as a daily one, are new enough as far as anyone can tell.
fn judge(output: &str) -> Ffmpeg {
    let version = output
        .strip_prefix("ffmpeg version ")
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_default()
        .trim_start_matches('n');
    let mut numbers = version
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()
        .unwrap_or_default()
        .split('.')
        .map(str::parse::<u32>);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) if (major, minor) < OLDEST => Ffmpeg::TooOld,
        _ => Ffmpeg::Ready,
    }
}

fn has_bwdif(output: &str) -> bool {
    output.lines().any(|line| line.trim() == "Filter bwdif")
}

fn ffmpeg_command() -> Command {
    let mut cmd = retakeforge::host_command::host_command("ffmpeg");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

/// `None` when it gave no answer in time.
pub(super) fn check() -> Option<Ffmpeg> {
    ask(ffmpeg_command().arg("-version"), Duration::from_secs(3))
}

/// Whether this FFmpeg build includes the `bwdif` filter. `None` when it gave no answer in time.
pub(super) fn check_bwdif() -> Option<bool> {
    if cfg!(target_os = "macos") {
        return Some(false);
    }
    ask_bwdif(
        ffmpeg_command().args(["-hide_banner", "-h", "filter=bwdif"]),
        Duration::from_secs(3),
    )
}

enum Output {
    TimedOut,
    Failed,
    Ok(String),
}

fn run_stdout(cmd: &mut Command, limit: Duration) -> Output {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return Output::Failed;
    };
    let deadline = Instant::now() + limit;
    // The whole answer fits into the pipe, so it can be read after the program has ended.
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Output::TimedOut;
            }
        }
    };
    if !ended {
        return Output::Failed;
    }
    let mut text = String::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(64 * 1024).read_to_string(&mut text);
    }
    Output::Ok(text)
}

fn ask(cmd: &mut Command, limit: Duration) -> Option<Ffmpeg> {
    match run_stdout(cmd, limit) {
        Output::TimedOut => None,
        Output::Failed => Some(Ffmpeg::Missing),
        Output::Ok(text) => Some(judge(&text)),
    }
}

fn ask_bwdif(cmd: &mut Command, limit: Duration) -> Option<bool> {
    match run_stdout(cmd, limit) {
        Output::TimedOut => None,
        Output::Failed => Some(false),
        Output::Ok(text) => Some(has_bwdif(&text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_an_answer_in_time_says_anything() {
        let ask = |script: &str, ms| {
            super::ask(
                Command::new("sh").args(["-c", script]),
                Duration::from_millis(ms),
            )
        };
        assert_eq!(ask("echo ffmpeg version 7.1", 5000), Some(Ffmpeg::Ready));
        assert_eq!(ask("exec sleep 30", 100), None);
        assert_eq!(ask("exit 1", 5000), Some(Ffmpeg::Missing));
    }

    #[cfg(unix)]
    #[test]
    fn bwdif_filter_check_distinguishes_present_missing_and_timeout() {
        let check = |script: &str, ms| {
            super::ask_bwdif(
                Command::new("sh").args(["-c", script]),
                Duration::from_millis(ms),
            )
        };
        assert_eq!(
            check(
                "printf 'Filter bwdif\\n  Deinterlace the input image.\\n'",
                5000
            ),
            Some(true)
        );
        assert_eq!(
            check("printf \"Unknown filter 'bwdif'.\\n\"", 5000),
            Some(false)
        );
        assert_eq!(check("exit 1", 5000), Some(false));
        assert_eq!(check("exec sleep 30", 100), None);
    }

    #[test]
    fn only_a_release_before_5_1_is_too_old() {
        for (version, expected) in [
            ("4.4.2-0ubuntu0.22.04.1", Ffmpeg::TooOld),
            ("5.0.3", Ffmpeg::TooOld),
            ("n4.4", Ffmpeg::TooOld),
            ("5.1.6-0+deb12u1", Ffmpeg::Ready),
            ("6.1.1-3ubuntu5", Ffmpeg::Ready),
            ("n7.1", Ffmpeg::Ready),
            ("7.1-full_build-www.gyan.dev", Ffmpeg::Ready),
            ("10.0", Ffmpeg::Ready),
            ("N-117771-g07904231cb", Ffmpeg::Ready),
            ("2024-12-04-git-2f95bc3cb3-full_build", Ffmpeg::Ready),
        ] {
            let text = format!("ffmpeg version {version} Copyright (c) 2000-2026\nbuilt with gcc");
            assert_eq!(judge(&text), expected, "{version}");
        }
    }

    #[test]
    fn linux_family_comes_from_the_name_or_what_it_is_like() {
        for (text, expected) in [
            ("NAME=x\nID=ubuntu\nID_LIKE=debian\n", System::Debian),
            ("ID=linuxmint\nID_LIKE=\"ubuntu debian\"", System::Debian),
            ("ID=fedora", System::Fedora),
            ("ID=nobara\nID_LIKE=\"rhel centos fedora\"", System::Fedora),
            ("ID=manjaro\nID_LIKE=arch", System::Arch),
            (
                "ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"",
                System::Linux,
            ),
            ("", System::Linux),
        ] {
            assert_eq!(linux_family(text), expected, "{text}");
        }
    }
}
