// What "Saved clip" promises, checked the same way on Linux, Windows and macOS: with a real
// folder, a real second process and a real crash.
use super::{
    mirror,
    save_tests::{entries, intent},
    Rig, VerifiedBinding,
};
use crate::clip_library::ClipFolders;
use crate::delay::{
    review::ReviewRange,
    review_wire,
    save::Service,
    save_store::{ReadOnlyLibrary, Store, CRASH_AT},
    save_wire::{Disabled, Intent, Reply, Request},
    wire,
};
use crate::protocol::pilot::ReviewGet;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const CHILD: &str = "RETAKEFORGE_TEST_CHILD";
const CHILD_DATA: &str = "RETAKEFORGE_TEST_CHILD_DATA";

/// A new folder with a non-ASCII name. On Windows and macOS it is in the real user data folder,
/// because the production checks refuse a temporary one. Dropping it deletes only itself.
fn data_folder() -> TempDir {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").unwrap().into()
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME").unwrap()).join("Library/Application Support")
    } else {
        std::env::temp_dir()
    };
    tempfile::Builder::new()
        .prefix("RetakeForge test Zoë 日本 ")
        .tempdir_in(base)
        .unwrap()
}

fn library(data: &Path) -> PathBuf {
    data.join("retakeforge").join("dvr-library")
}

/// The production path on Windows and macOS. Linux keeps its fixture, because its temporary
/// folder is often in memory and its own tests already cover the production checks.
fn open(data: &Path) -> Result<Store, Disabled> {
    if cfg!(target_os = "linux") {
        return Store::open_fixture(&library(data)).map_err(|e| match e.kind() {
            std::io::ErrorKind::WouldBlock => Disabled::LibraryInUse,
            _ => Disabled::LibraryInvalid,
        });
    }
    Store::configured(ClipFolders::in_data_folder(data))
}

#[cfg(not(target_os = "linux"))]
fn at(path: &Path) -> Result<Store, Disabled> {
    Store::configured(ClipFolders {
        library: Ok(path.to_owned()),
        ..ClipFolders::none()
    })
}

fn rig(store: Store) -> Rig {
    let mut r = Rig::new();
    r.pilot.saves = Service::for_test(store);
    r
}

fn step(r: &Rig, request: Request) -> Reply {
    r.pilot.save_step(request, &mirror().unwrap())
}

/// Plays synthetic video and presses Save. Every new rig asks for the same operation.
fn save(r: &Rig) -> (Intent, Reply) {
    let (_source, target, plan) = r.program(15);
    let wanted = intent(&target, plan.plan_id, 3021, 8912);
    let reply = step(r, Request::Save(wanted.clone()));
    assert!(matches!(
        r.stage_step(wire::Request::Stop { target }),
        wire::Reply::Stopped { .. }
    ));
    (wanted, reply)
}

fn review(r: &Rig, request: review_wire::Request) -> review_wire::Reply {
    r.pilot
        .review_step(request, || Some(VerifiedBinding::desk_private()))
}

fn listed(r: &Rig) -> Vec<review_wire::ReviewTakeDto> {
    match review(r, review_wire::Request::List {}) {
        review_wire::Reply::Takes { takes } => takes,
        other => panic!("{other:?}"),
    }
}

/// Reads a clip the way the private screen's player does.
fn play(r: &Rig, id: &str, range: Option<ReviewRange>) -> Vec<u8> {
    let request = review_wire::Request::OpenMedia { take_id: id.into() };
    let review_wire::Reply::MediaGrant { media_token, .. } = review(r, request) else {
        panic!("the clip did not open")
    };
    let get = ReviewGet {
        token: wire::hex::<serde_json::Error>(&media_token).unwrap(),
        take_id: id.into(),
        range,
    };
    r.pilot
        .serve_review(&get, || Some(VerifiedBinding::desk_private()))
        .unwrap()
        .1
}

fn child(mode: &str, data: &Path) -> Command {
    let name = module_path!().split_once("::").unwrap().1;
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "--nocapture", "--test-threads=1"])
        .arg(format!("{name}::in_a_second_process"))
        .env(CHILD, mode)
        .env(CHILD_DATA, data)
        .env_remove(CRASH_AT);
    command
}

/// Does nothing in a normal test run. The tests below start it as a separate process.
#[test]
fn in_a_second_process() {
    let Ok(mode) = std::env::var(CHILD) else {
        return;
    };
    let data = PathBuf::from(std::env::var_os(CHILD_DATA).unwrap());
    let store = open(&data).unwrap();
    if mode == "save" {
        let (_, reply) = save(&rig(store));
        assert!(matches!(reply, Reply::Saved { .. }), "{reply:?}");
    } else {
        println!("\nholding the library");
        std::thread::sleep(Duration::from_secs(120));
    }
}

#[test]
fn a_saved_clip_is_there_after_a_restart_and_reads_back_identically() {
    let dir = data_folder();
    let r = rig(open(dir.path()).unwrap());
    let (wanted, reply) = save(&r);
    let Reply::Saved {
        take_id,
        object_sha256,
        bytes,
        reused: false,
        ..
    } = reply
    else {
        panic!("{reply:?}")
    };
    drop(r);

    let r = rig(open(dir.path()).unwrap());
    assert!(matches!(
        step(&r, Request::Describe {}),
        Reply::Ready {
            saved_count: 1,
            library_ready: true,
            ..
        }
    ));
    let clips = listed(&r);
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].take_id, take_id);
    let media = play(&r, &take_id, None);
    assert_eq!(media.len() as u64, bytes);
    assert_eq!(format!("{:x}", Sha256::digest(&media)), object_sha256);
    let part = play(&r, &take_id, Some(ReviewRange::From(100, Some(299))));
    assert_eq!(part, media[100..300]);

    // Pressing Save again after a lost answer finds the same clip.
    let again = step(&r, Request::Save(wanted));
    assert!(
        matches!(&again, Reply::Saved { take_id: t, reused: true, .. } if *t == take_id),
        "{again:?}"
    );

    // A trim is kept over a restart, twice, because the second one replaces a file.
    for (revision, end) in [(0, 3000), (1, 4000)] {
        let trimmed = review(
            &r,
            review_wire::Request::SetTrim {
                take_id: take_id.clone(),
                expected_revision: revision,
                trim_start_ms: 1000,
                trim_end_ms: end,
            },
        );
        assert!(
            matches!(trimmed, review_wire::Reply::Trimmed { .. }),
            "{trimmed:?}"
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        let refused = review(
            &r,
            review_wire::Request::PrepareExport {
                take_id: take_id.clone(),
                expected_revision: 2,
            },
        );
        let review_wire::Reply::Rejected { code, message } = refused else {
            panic!("{refused:?}")
        };
        assert_eq!(code, review_wire::Code::ExportUnavailable);
        assert!(message.contains("only on Linux"), "{message}");
        assert!(!dir.path().join("retakeforge/exports").exists());
    }
    drop(r);
    let r = rig(open(dir.path()).unwrap());
    let clip = listed(&r).pop().unwrap();
    assert_eq!((clip.trim_revision, clip.trim_end_ms), (2, 4000));
    assert_eq!(play(&r, &take_id, None), media);

    let reader = ReadOnlyLibrary::open(&fs::canonicalize(library(dir.path())).unwrap()).unwrap();
    let slice = reader
        .read_trimmed_take_slice(&take_id, Some(2), 64 << 20)
        .unwrap();
    assert_eq!(slice.object_sha256, object_sha256);
    println!("read back {bytes} bytes with the saved SHA-256 after a restart");
}

fn unfinished(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy().starts_with(".save-")
}

/// Ends a separate process at every step of the very first Save, including creating the library.
#[test]
fn a_crash_at_any_step_leaves_nothing_or_a_whole_clip() {
    let mut outcomes = Vec::new();
    for crash in 1.. {
        assert!(crash < 40, "the child never finished");
        let dir = data_folder();
        if cfg!(target_os = "linux") {
            // Linux has always refused a folder whose marker was never finished.
            drop(open(dir.path()).unwrap());
        }
        let output = child("save", dir.path())
            .env(CRASH_AT, crash.to_string())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr).into_owned();
        let crashed = log.contains(&format!("crash point {crash}\n"));
        assert_ne!(output.status.success(), crashed, "{log}");

        let r = rig(open(dir.path()).unwrap_or_else(|e| panic!("step {crash}: {e:?}")));
        let root = library(dir.path());
        assert_eq!(entries(&root, "tmp"), 0, "step {crash}");
        if !cfg!(target_os = "linux") {
            for folder in ["", "takes", "ops"] {
                let stray = fs::read_dir(root.join(folder))
                    .unwrap()
                    .filter(|e| unfinished(&e.as_ref().unwrap().file_name()))
                    .count();
                assert_eq!(stray, 0, "step {crash}, {folder}");
            }
        }
        let before = listed(&r);
        assert!(before.len() <= 1);
        for clip in &before {
            let media = play(&r, &clip.take_id, None);
            assert_eq!(media.len() as u64, clip.bytes, "step {crash}");
        }
        // The same request finishes the job once and never makes a second clip.
        let (_, reply) = save(&r);
        let Reply::Saved { take_id, .. } = &reply else {
            panic!("step {crash}: {reply:?}")
        };
        let after = listed(&r);
        assert_eq!(after.len(), 1);
        assert_eq!(&after[0].take_id, take_id);
        for folder in ["objects", "takes", "ops"] {
            // Linux keeps an unfinished `.save-` file. Nothing ever reads it.
            let finished = fs::read_dir(root.join(folder))
                .unwrap()
                .filter(|e| !unfinished(&e.as_ref().unwrap().file_name()))
                .count();
            assert_eq!(finished, 1, "step {crash}, {folder}");
        }
        if !crashed {
            assert_eq!(before.len(), 1);
            break;
        }
        outcomes.push(before.len());
    }
    // Clips only ever go from missing to complete as the crash moves later.
    assert!(outcomes.len() >= 9, "{outcomes:?}");
    assert!(outcomes.is_sorted(), "{outcomes:?}");
    assert_eq!((outcomes[0], *outcomes.last().unwrap()), (0, 1));
    println!("clips found after a crash at each step: {outcomes:?}");
}

#[test]
fn a_second_replay_is_refused_until_the_first_one_dies() {
    let dir = data_folder();
    let mut first = child("hold", dir.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(first.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap().contains("holding the library")));
    assert_eq!(open(dir.path()).err(), Some(Disabled::LibraryInUse));
    // Killed, not closed: nothing in the first process gets to release the lock.
    first.kill().unwrap();
    first.wait().unwrap();
    let started = Instant::now();
    while let Err(reason) = open(dir.path()) {
        assert_eq!(reason, Disabled::LibraryInUse);
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(target_os = "linux"))]
fn link_folder(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    // A junction needs no special rights, so it is the link people really meet on Windows.
    #[cfg(windows)]
    assert!(Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target])
        .status()
        .unwrap()
        .success());
}

#[cfg(not(target_os = "linux"))]
#[test]
fn temporary_linked_and_foreign_folders_are_refused() {
    let temporary = TempDir::new().unwrap();
    assert_eq!(
        open(temporary.path()).err(),
        Some(Disabled::LibraryTemporary)
    );
    assert_eq!(entries(temporary.path(), ""), 0, "nothing was created");

    let dir = data_folder();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let link = dir.path().join("retakeforge");
    link_folder(&real, &link);
    assert_eq!(open(dir.path()).err(), Some(Disabled::LibraryLinked));
    // The store refuses links by itself too, in the last part of the path or before it.
    assert_eq!(at(&link).err(), Some(Disabled::LibraryInvalid));
    let below = link.join("dvr-library");
    assert_eq!(at(&below).err(), Some(Disabled::LibraryInvalid));
    assert_eq!(entries(&real, ""), 0, "nothing was made through the link");

    let root = dir.path().join("library");
    drop(at(&root).unwrap());
    fs::rename(root.join("takes"), dir.path().join("moved")).unwrap();
    link_folder(&dir.path().join("moved"), &root.join("takes"));
    assert_eq!(at(&root).err(), Some(Disabled::LibraryInvalid));

    let foreign = dir.path().join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("notes.txt"), b"keep").unwrap();
    assert_eq!(at(&foreign).err(), Some(Disabled::LibraryInvalid));
    assert_eq!(entries(&foreign, ""), 1);

    #[cfg(windows)]
    for elsewhere in [
        r"\\localhost\C$\clips",
        r"\\?\UNC\localhost\C$\clips",
        r"C:\clips.",
    ] {
        let refused = at(Path::new(elsewhere)).err();
        assert_eq!(refused, Some(Disabled::LibraryInvalid), "{elsewhere}");
    }
}

#[cfg(windows)]
#[test]
fn other_accounts_cannot_read_clips() {
    let dir = data_folder();
    let root = library(dir.path());
    let icacls = |path: &Path, args: &[&str]| {
        let output = Command::new("icacls")
            .arg(path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    // Every account on the computer may read the folder above. The library must not inherit that.
    let everyone_here = ["/grant", "*S-1-5-32-545:(OI)(CI)R"];
    icacls(dir.path(), &everyone_here);
    let r = rig(open(dir.path()).unwrap());
    assert!(matches!(save(&r).1, Reply::Saved { .. }));
    drop(r);
    let objects = fs::read_dir(root.join("objects")).unwrap();
    let clip = objects.map(|e| e.unwrap().path()).next().unwrap();
    for path in [&root, &clip] {
        let list = icacls(path, &[]);
        assert!(list.contains(r"NT AUTHORITY\SYSTEM:"), "{list}");
        // This account and Windows itself, and nobody else.
        assert_eq!(list.matches(":(").count(), 2, "{list}");
    }
    icacls(&root, &everyone_here);
    assert_eq!(open(dir.path()).err(), Some(Disabled::LibraryInvalid));
}

#[cfg(target_os = "macos")]
#[test]
fn other_accounts_cannot_read_clips() {
    use std::os::unix::fs::PermissionsExt;
    let dir = data_folder();
    let root = library(dir.path());
    let r = rig(open(dir.path()).unwrap());
    assert!(matches!(save(&r).1, Reply::Saved { .. }));
    drop(r);
    let objects = fs::read_dir(root.join("objects")).unwrap();
    let clip = objects.map(|e| e.unwrap().path()).next().unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&root), mode(&clip)), (0o700, 0o600));

    let chmod = |args: &[&str]| {
        let status = Command::new("chmod").args(args).arg(&root).status();
        assert!(status.unwrap().success());
    };
    chmod(&["755"]);
    assert_eq!(open(dir.path()).err(), Some(Disabled::LibraryInvalid));
    chmod(&["700"]);
    drop(open(dir.path()).unwrap());
    chmod(&["+a", "everyone allow list,search,readattr"]);
    assert_eq!(open(dir.path()).err(), Some(Disabled::LibraryInvalid));
    chmod(&["-N"]);
    // A rule that only refuses things, like the ones macOS adds itself, is harmless.
    chmod(&["+a", "everyone deny delete"]);
    drop(open(dir.path()).unwrap());
    chmod(&["-N"]);
}

#[cfg(windows)]
#[test]
fn an_open_library_cannot_be_moved_and_long_paths_work() {
    let dir = data_folder();
    let deep = dir.path().join("a".repeat(100)).join("b".repeat(100));
    let root = deep.join("library");
    let r = rig(at(&root).unwrap());
    let away = dir.path().join("away");
    for held in [root.join("takes"), root.clone(), deep.clone()] {
        assert!(fs::rename(&held, &away).is_err(), "{}", held.display());
    }
    let (_, reply) = save(&r);
    assert!(matches!(reply, Reply::Saved { .. }), "{reply:?}");
    drop(r);
    fs::rename(&deep, &away).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn a_library_that_moves_while_open_never_acknowledges_a_clip() {
    let dir = data_folder();
    let (root, away) = (library(dir.path()), dir.path().join("away"));
    let r = rig(open(dir.path()).unwrap());
    fs::rename(&root, &away).unwrap();
    // Somebody puts another library in the same place.
    drop(open(dir.path()).unwrap());
    let (wanted, reply) = save(&r);
    assert_eq!(
        reply,
        crate::delay::save_wire::Code::StorageError.reject(),
        "{wanted:?}"
    );
    assert_eq!(entries(&root, "objects"), 0);
    drop(r);
    fs::remove_dir_all(&root).unwrap();
    fs::rename(&away, &root).unwrap();
    let r = rig(open(dir.path()).unwrap());
    assert!(matches!(save(&r).1, Reply::Saved { .. }));
}

/// Antivirus and players can hold a file without sharing it.
#[cfg(windows)]
#[test]
fn a_file_held_for_a_moment_is_retried_and_then_reported() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = data_folder();
    let r = rig(open(dir.path()).unwrap());
    let Reply::Saved { take_id, .. } = save(&r).1 else {
        panic!("not saved")
    };
    let objects = fs::read_dir(library(dir.path()).join("objects")).unwrap();
    let clip = objects.map(|e| e.unwrap().path()).next().unwrap();
    let hold = || {
        fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&clip)
            .unwrap()
    };
    let held = hold();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    assert!(!play(&r, &take_id, None).is_empty());
    release.join().unwrap();
    let _held = hold();
    let started = Instant::now();
    let reply = review(&r, review_wire::Request::OpenMedia { take_id });
    assert_eq!(reply, review_wire::Code::StorageError.reject());
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Apple's own decoder is what the private screen uses on a Mac.
#[cfg(target_os = "macos")]
#[test]
fn the_system_player_decodes_a_saved_clip() {
    let dir = data_folder();
    let r = rig(open(dir.path()).unwrap());
    let Reply::Saved { take_id, .. } = save(&r).1 else {
        panic!("not saved")
    };
    let clip = dir.path().join("clip.mp4");
    fs::write(&clip, play(&r, &take_id, None)).unwrap();
    let script = dir.path().join("decode.swift");
    fs::write(
        &script,
        r#"import AVFoundation
let asset = AVURLAsset(url: URL(fileURLWithPath: CommandLine.arguments[1]))
func count(_ type: AVMediaType, _ settings: [String: Any]) -> Int {
    let reader = try! AVAssetReader(asset: asset)
    let track = asset.tracks(withMediaType: type)[0]
    let out = AVAssetReaderTrackOutput(track: track, outputSettings: settings)
    reader.add(out)
    precondition(reader.startReading())
    var n = 0
    while let sample = out.copyNextSampleBuffer() { n += CMSampleBufferGetNumSamples(sample) }
    precondition(reader.status == .completed, String(describing: reader.error))
    return n
}
let pixels = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
let frames = count(.video, pixels)
let sound = count(.audio, [AVFormatIDKey: kAudioFormatLinearPCM])
print("playable \(asset.isPlayable), \(frames) frames, \(sound / 480) hundredths of sound")
"#,
    )
    .unwrap();
    let output = Command::new("swift")
        .arg(&script)
        .arg(&clip)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    println!("AVFoundation: {said}");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        said.contains("playable true, 180 frames"),
        "{said}"
    );
    let sound: u32 = said
        .split_whitespace()
        .rev()
        .nth(3)
        .unwrap()
        .parse()
        .unwrap();
    assert!((590..=610).contains(&sound), "{said}");
}

/// The private screen on Windows is WebView2, which is the same engine as Edge.
#[cfg(windows)]
#[test]
fn edge_plays_a_saved_clip_to_the_end() {
    use std::io::Write;
    let dir = data_folder();
    let r = rig(open(dir.path()).unwrap());
    let Reply::Saved {
        take_id,
        duration_ms,
        ..
    } = save(&r).1
    else {
        panic!("not saved")
    };
    let clip = play(&r, &take_id, None);
    let page = br#"<!doctype html><video src="/clip.mp4" muted></video><script>
const v = document.querySelector("video"), tell = m => fetch("/result/" + m);
v.onended = () => tell(`ended/${v.videoWidth}/${v.duration}/${v.currentTime}`);
v.onerror = () => tell("error-" + v.error.code);
v.play().catch(e => tell("refused-" + e.name));
</script>"#;
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let profile = TempDir::new().unwrap();
    let edge = Path::new(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe");
    let mut browser = Command::new(edge)
        .args(["--headless=new", "--no-first-run", "--disable-gpu"])
        .arg("--autoplay-policy=no-user-gesture-required")
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg(format!("http://{}/", server.local_addr().unwrap()))
        .spawn()
        .unwrap();
    let started = Instant::now();
    let result = loop {
        if started.elapsed() > Duration::from_secs(90) {
            break "no answer".to_owned();
        }
        let Ok((mut socket, _)) = server.accept() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        let Some(Ok(first)) = lines.next() else {
            continue;
        };
        let _ = lines
            .take_while(|l| l.as_ref().is_ok_and(|l| !l.is_empty()))
            .count();
        let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
        if let Some(result) = path.strip_prefix("/result/") {
            break result.to_owned();
        }
        let (kind, body): (_, &[u8]) = match path.as_str() {
            "/" => ("text/html", page),
            "/clip.mp4" => ("video/mp4", &clip),
            _ => ("text/plain", b""),
        };
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            body.len()
        );
        let _ = socket
            .write_all(head.as_bytes())
            .and_then(|_| socket.write_all(body));
    };
    let _ = browser.kill();
    let _ = browser.wait();
    println!("Edge: {result}");
    let parts: Vec<&str> = result.split('/').collect();
    let ["ended", width, duration, end] = parts[..] else {
        panic!("{result}")
    };
    assert_ne!(width, "0");
    let [duration, end] = [duration, end].map(|s| s.parse::<f64>().unwrap());
    let saved = duration_ms as f64 / 1000.0;
    assert!((duration - saved).abs() < 0.1, "{result}, saved {saved}");
    assert!((end - duration).abs() < 0.1, "{result}");
}
