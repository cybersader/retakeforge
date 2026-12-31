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

fn exports(data: &Path) -> PathBuf {
    data.join("retakeforge").join("exports")
}

/// The production path on Windows and macOS. Linux keeps its fixture, because its temporary
/// folder is often in memory and its own tests already cover the production checks.
fn open(data: &Path) -> Result<Store, Disabled> {
    if cfg!(target_os = "linux") {
        return Store::export_fixture(&library(data), &exports(data)).map_err(|e| match e.kind() {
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

#[cfg(not(target_os = "linux"))]
fn at_with_exports(lib: &Path, exp: &Path) -> Result<Store, Disabled> {
    Store::configured(ClipFolders {
        library: Ok(lib.to_owned()),
        exports: Ok(exp.to_owned()),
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
        review_wire::Reply::Takes { takes, .. } => takes,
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
    } else if mode == "export" {
        let r = rig(store);
        let take_id = listed(&r).pop().unwrap().take_id;
        let review_wire::Reply::ExportPrepared { release_token, .. } =
            prepare_export(&r, &take_id, 0)
        else {
            panic!("child PrepareExport failed")
        };
        let reply = confirm_export(&r, &take_id, 0, &release_token, true);
        assert!(
            matches!(reply, review_wire::Reply::Exported { .. }),
            "{reply:?}"
        );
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
    // Neither Save, Review, nor Trim creates the exports folder before an explicit export.
    assert!(!exports(dir.path()).exists());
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
        for folder in ["", "takes", "ops", "releases"] {
            let stray = fs::read_dir(root.join(folder))
                .unwrap()
                .filter(|e| unfinished(&e.as_ref().unwrap().file_name()))
                .count();
            assert_eq!(stray, 0, "step {crash}, {folder}");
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
            assert_eq!(entries(&root, folder), 1, "step {crash}, {folder}");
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
    assert!(said.contains("playable true, 180 frames"), "{said}");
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

fn save_exportable(r: &Rig) -> (String, String, String) {
    let (_source, target, plan) = r.program(15);
    let wanted = intent(&target, plan.plan_id, 2010, 7990);
    let Reply::Saved {
        take_id,
        operation_id,
        object_sha256,
        ..
    } = step(r, Request::Save(wanted))
    else {
        panic!("exportable Save failed")
    };
    assert!(matches!(
        r.stage_step(wire::Request::Stop { target }),
        wire::Reply::Stopped { .. }
    ));
    (take_id, operation_id, object_sha256)
}

fn set_clip_title(r: &Rig, take_id: &str, expected_rev: u64, title: &str) {
    use crate::delay::meta_wire::MetaBody;
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    let pending = store
        .prepare_meta(
            take_id,
            expected_rev,
            MetaBody {
                title: title.into(),
                ..Default::default()
            },
        )
        .unwrap();
    pending.publish().unwrap();
    store.sync_meta().unwrap();
}

fn prepare_export(r: &Rig, take_id: &str, rev: u64) -> review_wire::Reply {
    review(
        r,
        review_wire::Request::PrepareExport {
            take_id: take_id.to_owned(),
            expected_revision: rev,
        },
    )
}

fn confirm_export(
    r: &Rig,
    take_id: &str,
    rev: u64,
    token: &str,
    consent: bool,
) -> review_wire::Reply {
    review(
        r,
        review_wire::Request::ConfirmExport {
            release_token: token.to_owned(),
            take_id: take_id.to_owned(),
            expected_revision: rev,
            consent_confirmed: consent,
        },
    )
}

fn mp4_fragments(mut data: &[u8]) -> Vec<&[u8]> {
    let mut result = Vec::new();
    while !data.is_empty() {
        let mut len = super::u32_at(data, 0) as usize;
        if &data[4..8] == b"moof" {
            len += super::u32_at(data, len) as usize;
            result.push(&data[..len]);
        }
        data = &data[len..];
    }
    result
}

#[cfg(target_os = "macos")]
fn decode_with_avfoundation(
    dir: &Path,
    clip: &Path,
    expected_frames: u32,
    sound_range: std::ops::RangeInclusive<u32>,
) {
    let script = dir.join("decode-export.swift");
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
        .arg(clip)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    println!("AVFoundation export: {said}");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        said.contains(&format!("playable true, {expected_frames} frames")),
        "{said}"
    );
    let sound: u32 = said
        .split_whitespace()
        .rev()
        .nth(3)
        .unwrap()
        .parse()
        .unwrap();
    assert!(sound_range.contains(&sound), "{said}");
}

#[cfg(windows)]
fn play_in_edge(clip: &[u8], expected_duration_ms: u64) {
    use std::io::Write;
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
            "/clip.mp4" => ("video/mp4", clip),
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
    println!("Edge export: {result}");
    let parts: Vec<&str> = result.split('/').collect();
    let ["ended", width, duration, end] = parts[..] else {
        panic!("{result}")
    };
    assert_ne!(width, "0");
    let [duration, end] = [duration, end].map(|s| s.parse::<f64>().unwrap());
    let expected = expected_duration_ms as f64 / 1000.0;
    assert!(
        (duration - expected).abs() < 0.1,
        "{result}, expected {expected}"
    );
    assert!((end - duration).abs() < 0.1, "{result}");
}

#[test]
fn export_copy_matches_saved_clip_packets_and_survives_restart() {
    let dir = data_folder();
    let root = library(dir.path());
    let out = exports(dir.path());
    let r = rig(open(dir.path()).unwrap());
    let (take_id, op_id, hash) = save_exportable(&r);

    let saved_paths = [
        root.join(format!("objects/{hash}.mp4")),
        root.join(format!("takes/{take_id}.json")),
        root.join(format!("ops/{op_id}.json")),
    ];
    let saved_hashes = || {
        saved_paths
            .each_ref()
            .map(|p| Sha256::digest(fs::read(p).unwrap()))
    };
    let before = saved_hashes();
    let source = fs::read(&saved_paths[0]).unwrap();
    assert!(!out.exists());

    // Mirrored screen can never prepare an export or create the folder.
    let mirrored = r.pilot.review_step(
        review_wire::Request::PrepareExport {
            take_id: take_id.clone(),
            expected_revision: 0,
        },
        mirror,
    );
    assert_eq!(mirrored, review_wire::Code::MirroredDisplay.reject());
    assert!(!out.exists());

    // Two-step consent: unchecked consent is refused without writing anything.
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        export_location,
        original_duration_ms: 6000,
        duration_ms: 6000,
        trimmed: false,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("PrepareExport failed")
    };
    assert!(out.is_dir());
    assert!(!export_location.is_empty());
    assert_eq!(entries(&out, ""), 0);
    assert_eq!(
        confirm_export(&r, &take_id, 0, &release_token, false),
        review_wire::Code::ConsentRequired.reject()
    );
    assert_eq!(entries(&out, ""), 0);
    assert_eq!(entries(&root, "staging"), 0);

    // Replaying the consumed token fails closed.
    assert_eq!(
        confirm_export(&r, &take_id, 0, &release_token, true),
        review_wire::Code::StaleRelease.reject()
    );

    // Untrimmed export matches the saved clip byte-for-byte.
    let review_wire::Reply::ExportPrepared { release_token, .. } =
        prepare_export(&r, &take_id, 0)
    else {
        panic!("second PrepareExport failed")
    };
    let review_wire::Reply::Exported {
        filename: full_name,
        take,
        exported_bytes,
        exported_duration_ms: 6000,
        ..
    } = confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("untrimmed ConfirmExport failed")
    };
    assert_eq!(full_name, suggested_filename);
    assert_eq!(take.release_count, 1);
    assert!(take.release_authorized);
    let full_path = out.join(&full_name);
    let full_bytes = fs::read(&full_path).unwrap();
    assert_eq!(full_bytes.len() as u64, exported_bytes);
    assert_eq!(full_bytes, source);
    assert_eq!(entries(&root, "staging"), 0);

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&out), mode(&full_path)), (0o700, 0o600));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
        assert_eq!(
            fs::metadata(&full_path).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
            0,
            "exported file must not keep FILE_ATTRIBUTE_TEMPORARY"
        );
        for path in [&out, &full_path] {
            let output = Command::new("icacls").arg(path).output().unwrap();
            assert!(output.status.success());
            let list = String::from_utf8_lossy(&output.stdout);
            assert!(list.contains(r"NT AUTHORITY\SYSTEM:"), "{list}");
            assert_eq!(list.matches(":(").count(), 2, "{list}");
        }
    }

    // Trimmed export slices at GOP boundaries without re-encoding and never replaces the first copy.
    assert!(matches!(
        review(
            &r,
            review_wire::Request::SetTrim {
                take_id: take_id.clone(),
                expected_revision: 0,
                trim_start_ms: 1000,
                trim_end_ms: 5000,
            },
        ),
        review_wire::Reply::Trimmed { .. }
    ));
    let trim_sidecar = fs::read(root.join(format!("trims/{take_id}.json"))).unwrap();

    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename: cut_suggested,
        duration_ms: 4000,
        trimmed: true,
        ..
    } = prepare_export(&r, &take_id, 1)
    else {
        panic!("trimmed PrepareExport failed")
    };
    assert_eq!(cut_suggested, full_name.replace(".mp4", "-2.mp4"));
    let review_wire::Reply::Exported {
        filename: cut_name,
        take,
        exported_bytes: cut_bytes,
        exported_duration_ms: 4000,
        ..
    } = confirm_export(&r, &take_id, 1, &release_token, true)
    else {
        panic!("trimmed ConfirmExport failed")
    };
    assert_eq!(cut_name, cut_suggested);
    assert_eq!(take.release_count, 2);
    assert_eq!(entries(&root, "staging"), 0);

    let cut_path = out.join(&cut_name);
    let cut_data = fs::read(&cut_path).unwrap();
    assert_eq!(cut_data.len() as u64, cut_bytes);

    // Compare every video and audio packet in the trimmed export with the saved clip.
    let originals = mp4_fragments(&source);
    let selected = mp4_fragments(&cut_data);
    assert_eq!(selected.len(), 16);
    let mut clocks = [0u64; 2];
    for (n, fragment) in selected.iter().enumerate() {
        let original = super::mp4_box(originals[n + 4], b"mdat");
        let original = if n == selected.len() - 1 {
            let traf = super::mp4_box(super::mp4_box(originals[n + 4], b"moof"), b"traf");
            let run = super::mp4_box(traf, b"trun");
            let dropped = super::u32_at(run, run.len() - 8) as usize;
            &original[..original.len() - dropped]
        } else {
            original
        };
        let track = [wire::Track::V, wire::Track::A][n % 2];
        let (start, end) = super::inspect(fragment, track, (n + 1) as u32, original);
        assert_eq!(start, clocks[n % 2]);
        clocks[n % 2] = end;
    }
    assert_eq!(clocks, [4000 * 90, (3997 - 8) * 48]);

    // Saved clip, trim, and earlier export stay byte-for-byte untouched.
    assert_eq!(saved_hashes(), before);
    assert_eq!(
        fs::read(root.join(format!("trims/{take_id}.json"))).unwrap(),
        trim_sidecar
    );
    assert_eq!(fs::read(&full_path).unwrap(), source);

    #[cfg(target_os = "macos")]
    decode_with_avfoundation(dir.path(), &cut_path, 120, 390..=410);
    #[cfg(windows)]
    play_in_edge(&cut_data, 4000);

    // Survives a restart with both release receipts intact.
    drop(r);
    let reopened = rig(open(dir.path()).unwrap());
    let clip = listed(&reopened).pop().unwrap();
    assert_eq!(clip.release_count, 2);
    assert!(clip.release_authorized);
}

#[test]
fn export_copy_names_collisions_and_failure_cleanup() {
    let dir = data_folder();
    let root = library(dir.path());
    let out = exports(dir.path());
    let r = rig(open(dir.path()).unwrap());
    let (take_id, ..) = save_exportable(&r);

    // Forbidden characters, Windows reserved names, and trailing dots/spaces.
    let cases = [
        (
            "2026/12/28 / Dive 103B: Finals?*<>|\"",
            "2026-12-28-Dive 103B-Finals.mp4",
        ),
        ("CON", "CON-clip.mp4"),
        ("NUL", "NUL-clip.mp4"),
        ("nul.txt", "nul-clip.txt.mp4"),
        ("CON .dive", "CON-clip.dive.mp4"),
        ("Dive 103B...   ", "Dive 103B.mp4"),
    ];
    for (rev, (title, expected)) in cases.iter().enumerate() {
        set_clip_title(&r, &take_id, rev as u64, title);
        let review_wire::Reply::ExportPrepared {
            release_token,
            suggested_filename,
            ..
        } = prepare_export(&r, &take_id, 0)
        else {
            panic!("PrepareExport failed for {title:?}")
        };
        assert_eq!(suggested_filename, *expected, "{title:?}");
        let review_wire::Reply::Exported { filename, .. } =
            confirm_export(&r, &take_id, 0, &release_token, true)
        else {
            panic!("ConfirmExport failed for {title:?}")
        };
        assert_eq!(filename, *expected, "{title:?}");
        let exported = out.join(&filename);
        assert!(exported.is_file(), "missing {}", exported.display());
        // On Windows, verify an ordinary non-`\\?\` open succeeds (not routed to a DOS device).
        let opened = fs::File::open(&exported).unwrap();
        assert!(opened.metadata().unwrap().len() > 0);
    }

    // Existing files are never replaced, including case-only and NFC/NFD-decomposed matches.
    let sentinel_case = b"keep-existing-case";
    fs::write(out.join("CaseDive.mp4"), sentinel_case).unwrap();
    set_clip_title(&r, &take_id, 6, "casedive");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("case PrepareExport failed")
    };
    assert_eq!(suggested_filename, "casedive-2.mp4");
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("case ConfirmExport failed")
    };
    assert_eq!(filename, "casedive-2.mp4");
    assert_eq!(fs::read(out.join("CaseDive.mp4")).unwrap(), sentinel_case);

    let sentinel_nfc = b"keep-existing-nfc";
    fs::write(out.join("Caf\u{00E9}.mp4"), sentinel_nfc).unwrap();
    set_clip_title(&r, &take_id, 7, "Cafe\u{0301}");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("nfd PrepareExport failed")
    };
    assert_eq!(suggested_filename, "Cafe\u{0301}-2.mp4");
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("nfd ConfirmExport failed")
    };
    assert_eq!(filename, "Cafe\u{0301}-2.mp4");
    assert_eq!(fs::read(out.join("Caf\u{00E9}.mp4")).unwrap(), sentinel_nfc);

    let sentinel_nfd = b"keep-existing-nfd";
    fs::write(out.join("Re\u{0301}sume.mp4"), sentinel_nfd).unwrap();
    set_clip_title(&r, &take_id, 8, "R\u{00E9}sume");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("nfc PrepareExport failed")
    };
    assert_eq!(suggested_filename, "R\u{00E9}sume-2.mp4");
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("nfc ConfirmExport failed")
    };
    assert_eq!(filename, "R\u{00E9}sume-2.mp4");
    assert_eq!(
        fs::read(out.join("Re\u{0301}sume.mp4")).unwrap(),
        sentinel_nfd
    );

    // Publish-time AlreadyExists race advances to -2.mp4 cleanly without strays.
    set_clip_title(&r, &take_id, 9, "RaceClip");
    let review_wire::Reply::ExportPrepared { release_token, .. } =
        prepare_export(&r, &take_id, 0)
    else {
        panic!("race PrepareExport failed")
    };
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();
    *store.fail_next_link.lock().unwrap() = Some(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "simulated publish race",
    ));
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("race ConfirmExport failed")
    };
    assert_eq!(filename, "RaceClip-2.mp4");
    assert!(!out.join("RaceClip.mp4").exists());
    assert!(out.join("RaceClip-2.mp4").is_file());
    assert_eq!(entries(&root, "staging"), 0);
    drop(r);

    // Failures before publication leave nothing half-written in exports, staging, or releases.
    let clean = data_folder();
    let clean_root = library(clean.path());
    let clean_out = exports(clean.path());
    let r = rig(open(clean.path()).unwrap());
    let (take_id, ..) = save_exportable(&r);
    let store = r.pilot.saves.library().unwrap().as_ref().unwrap();

    for (fault, expected) in [
        (
            std::io::Error::from(std::io::ErrorKind::StorageFull),
            review_wire::Code::DiskFull,
        ),
        (
            std::io::Error::from(std::io::ErrorKind::CrossesDevices),
            review_wire::Code::ExportUnavailable,
        ),
    ] {
        let review_wire::Reply::ExportPrepared { release_token, .. } =
            prepare_export(&r, &take_id, 0)
        else {
            panic!("PrepareExport failed")
        };
        *store.fail_next_link.lock().unwrap() = Some(fault);
        assert_eq!(
            confirm_export(&r, &take_id, 0, &release_token, true),
            expected.reject()
        );
        assert_eq!(entries(&clean_out, ""), 0);
        assert_eq!(entries(&clean_root, "staging"), 0);
        assert_eq!(entries(&clean_root, "releases"), 0);
        assert_eq!(listed(&r)[0].release_count, 0);
    }

    // Intent sync failure leaves nothing behind.
    let review_wire::Reply::ExportPrepared { release_token, .. } =
        prepare_export(&r, &take_id, 0)
    else {
        panic!("intent sync PrepareExport failed")
    };
    *store.fail_next_sync.lock().unwrap() = Some("intent");
    assert_eq!(
        confirm_export(&r, &take_id, 0, &release_token, true),
        review_wire::Code::ExportUncertain.reject()
    );
    assert_eq!(entries(&clean_out, ""), 0);
    assert_eq!(entries(&clean_root, "staging"), 0);
    assert_eq!(entries(&clean_root, "releases"), 0);

    // Crash after link reconciles on restart and counts the copy once.
    let review_wire::Reply::ExportPrepared { release_token, .. } =
        prepare_export(&r, &take_id, 0)
    else {
        panic!("crash-after-link PrepareExport failed")
    };
    *store.after_export_link.lock().unwrap() = Some(Box::new(|| {
        Err(std::io::Error::other("simulated crash after link"))
    }));
    assert_eq!(
        confirm_export(&r, &take_id, 0, &release_token, true),
        review_wire::Code::ExportUncertain.reject()
    );
    assert_eq!(entries(&clean_out, ""), 1);
    assert_eq!(entries(&clean_root, "staging"), 0);
    drop(r);

    let reopened = rig(open(clean.path()).unwrap());
    let clip = listed(&reopened).pop().unwrap();
    assert_eq!(clip.release_count, 1);
    assert!(clip.release_authorized);
    assert_eq!(entries(&clean_root, "staging"), 0);
    assert_eq!(entries(&clean_root, "releases"), 1);
}

#[cfg(windows)]
#[test]
fn export_copy_windows_long_paths_held_files_onedrive_and_privacy() {
    use std::os::windows::fs::OpenOptionsExt;

    // 1. Long paths (>260 chars) work end-to-end.
    let dir = data_folder();
    let deep = dir.path().join("a".repeat(110)).join("b".repeat(110));
    let lib = deep.join("library");
    let out = deep.join("exports");
    let r = rig(at_with_exports(&lib, &out).unwrap());
    let (take_id, _, hash) = save_exportable(&r);
    set_clip_title(&r, &take_id, 0, &"L".repeat(75));
    let review_wire::Reply::ExportPrepared { release_token, .. } =
        prepare_export(&r, &take_id, 0)
    else {
        panic!("long-path PrepareExport failed")
    };
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("long-path ConfirmExport failed")
    };
    let verbatim_out = PathBuf::from(format!(r"\\?\{}", out.display())).join(&filename);
    assert!(verbatim_out.as_os_str().len() > 260);
    let source = fs::read(
        PathBuf::from(format!(r"\\?\{}", lib.display())).join(format!("objects\\{hash}.mp4")),
    )
    .unwrap();
    assert_eq!(fs::read(&verbatim_out).unwrap(), source);
    drop(r);

    // 2. An existing file held open exclusively in another program is never replaced,
    // both when present beforehand and when created during a publish-time race.
    let dir = data_folder();
    let out = exports(dir.path());
    let r = rig(open(dir.path()).unwrap());
    let (take_id, ..) = save_exportable(&r);
    assert!(matches!(
        prepare_export(&r, &take_id, 0),
        review_wire::Reply::ExportPrepared { .. }
    ));
    assert_eq!(
        review(&r, review_wire::Request::CancelExport {}),
        review_wire::Reply::ExportCancelled {}
    );

    let held_path = out.join("HeldClip.mp4");
    let held_bytes = b"locked-by-another-player";
    fs::write(&held_path, held_bytes).unwrap();
    let _held = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&held_path)
        .unwrap();
    set_clip_title(&r, &take_id, 0, "HeldClip");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("held PrepareExport failed")
    };
    assert_eq!(suggested_filename, "HeldClip-2.mp4");
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("held ConfirmExport failed")
    };
    assert_eq!(filename, "HeldClip-2.mp4");
    drop(_held);
    assert_eq!(fs::read(&held_path).unwrap(), held_bytes);

    // Race: another program creates and exclusively locks RaceHeld.mp4 after PrepareExport.
    set_clip_title(&r, &take_id, 1, "RaceHeld");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("race-held PrepareExport failed")
    };
    assert_eq!(suggested_filename, "RaceHeld.mp4");
    let race_path = out.join("RaceHeld.mp4");
    let race_bytes = b"raced-and-locked";
    fs::write(&race_path, race_bytes).unwrap();
    let _race_held = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&race_path)
        .unwrap();
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("race-held ConfirmExport failed")
    };
    assert_eq!(filename, "RaceHeld-2.mp4");
    drop(_race_held);
    assert_eq!(fs::read(&race_path).unwrap(), race_bytes);
    drop(r);

    // 3. OneDrive folders are refused with a clear message and nothing created.
    let dir = data_folder();
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let onedrive = home.join("OneDrive").join("RetakeForge-test-exports");
    let folders = ClipFolders::with_export_override(dir.path(), &onedrive);
    assert_eq!(folders.exports, Err(Disabled::LibrarySynced));
    let r = rig(Store::configured(folders).unwrap());
    let (take_id, ..) = save_exportable(&r);
    let review_wire::Reply::Rejected { code, message } = prepare_export(&r, &take_id, 0) else {
        panic!("OneDrive export should be refused")
    };
    assert_eq!(code, review_wire::Code::ExportUnavailable);
    assert!(message.contains("OneDrive"), "{message}");
    assert!(!onedrive.exists());
    drop(r);

    // 4. Junctions and non-private pre-existing export folders are refused.
    let dir = data_folder();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let junction = dir.path().join("linked-exports");
    link_folder(&real, &junction);
    let r = rig(at_with_exports(&library(dir.path()), &junction.join("sub")).unwrap());
    let (take_id, ..) = save_exportable(&r);
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert_eq!(entries(&real, ""), 0);
    drop(r);

    let public = dir.path().join("public-exports");
    fs::create_dir(&public).unwrap();
    let status = Command::new("icacls")
        .arg(&public)
        .args(["/grant", "*S-1-5-32-545:(OI)(CI)R"])
        .status()
        .unwrap();
    assert!(status.success());
    let r = rig(at_with_exports(&library(dir.path()), &public).unwrap());
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert_eq!(entries(&public, ""), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn export_copy_macos_decomposed_case_insensitive_tcc_and_moved_dir() {
    // 1. Decomposed NFD vs uppercase NFC collision at publish time on APFS.
    let dir = data_folder();
    let out = exports(dir.path());
    let r = rig(open(dir.path()).unwrap());
    let (take_id, ..) = save_exportable(&r);
    assert!(matches!(
        prepare_export(&r, &take_id, 0),
        review_wire::Reply::ExportPrepared { .. }
    ));
    assert_eq!(
        review(&r, review_wire::Request::CancelExport {}),
        review_wire::Reply::ExportCancelled {}
    );

    set_clip_title(&r, &take_id, 0, "Cafe\u{0301}");
    let review_wire::Reply::ExportPrepared {
        release_token,
        suggested_filename,
        ..
    } = prepare_export(&r, &take_id, 0)
    else {
        panic!("NFD PrepareExport failed")
    };
    assert_eq!(suggested_filename, "Cafe\u{0301}.mp4");
    // Seed an uppercase NFC file after PrepareExport to prove publish never replaces it.
    let sentinel = b"keep-uppercase-nfc-on-apfs";
    fs::write(out.join("CAF\u{00C9}.mp4"), sentinel).unwrap();
    let review_wire::Reply::Exported { filename, .. } =
        confirm_export(&r, &take_id, 0, &release_token, true)
    else {
        panic!("NFD ConfirmExport failed")
    };
    assert_eq!(filename, "Cafe\u{0301}-2.mp4");
    assert_eq!(fs::read(out.join("CAF\u{00C9}.mp4")).unwrap(), sentinel);

    // 2. Moving the pinned export folder away fails closed and never writes into a replacement.
    let away = dir.path().join("moved-exports");
    fs::rename(&out, &away).unwrap();
    fs::create_dir(&out).unwrap();
    Command::new("chmod")
        .args(["700"])
        .arg(&out)
        .status()
        .unwrap();
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert_eq!(entries(&out, ""), 0);
    drop(r);

    // 3. Desktop and Documents are refused lexically as synced without probing inside them.
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    for protected in [
        home.join("Desktop/retakeforge-export-test"),
        home.join("Documents/retakeforge-export-test"),
        home.join("DESKTOP/retakeforge-export-test"),
    ] {
        let dir = data_folder();
        let folders = ClipFolders::with_export_override(dir.path(), &protected);
        assert_eq!(
            folders.exports,
            Err(Disabled::LibrarySynced),
            "{}",
            protected.display()
        );
        let r = rig(Store::configured(folders).unwrap());
        let (take_id, ..) = save_exportable(&r);
        let review_wire::Reply::Rejected { code, message } = prepare_export(&r, &take_id, 0) else {
            panic!("protected folder should be refused")
        };
        assert_eq!(code, review_wire::Code::ExportUnavailable);
        assert!(message.contains("iCloud"), "{message}");
    }

    // 4. Symlink, 0755, and ACL-shared export folders are refused.
    let dir = data_folder();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let link = dir.path().join("linked-exports");
    link_folder(&real, &link);
    let r = rig(at_with_exports(&library(dir.path()), &link.join("sub")).unwrap());
    let (take_id, ..) = save_exportable(&r);
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert_eq!(entries(&real, ""), 0);
    drop(r);

    let public = dir.path().join("public-exports");
    fs::create_dir(&public).unwrap();
    assert!(Command::new("chmod")
        .args(["755"])
        .arg(&public)
        .status()
        .unwrap()
        .success());
    let r = rig(at_with_exports(&library(dir.path()), &public).unwrap());
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert!(Command::new("chmod")
        .args(["700"])
        .arg(&public)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("chmod")
        .args(["+a", "everyone allow list,search,readattr"])
        .arg(&public)
        .status()
        .unwrap()
        .success());
    assert_eq!(
        prepare_export(&r, &take_id, 0),
        review_wire::Code::ExportUnavailable.reject()
    );
    assert_eq!(entries(&public, ""), 0);
}

/// Kills a real child process at every step of Export a copy, proving that the next startup
/// cleans leftover staging files and reconciles either zero or one complete copy.
#[test]
fn an_export_crash_at_any_step_cleans_staging_and_leaves_nothing_or_a_whole_copy() {
    let mut outcomes = Vec::new();
    for crash in 1.. {
        assert!(crash < 40, "the export child never finished");
        let dir = data_folder();
        let root = library(dir.path());
        let out = exports(dir.path());
        let r = rig(open(dir.path()).unwrap());
        let (take_id, _, hash) = save_exportable(&r);
        let saved_bytes = fs::read(root.join(format!("objects/{hash}.mp4"))).unwrap();
        drop(r);

        let output = child("export", dir.path())
            .env(CRASH_AT, crash.to_string())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr).into_owned();
        let crashed = log.contains(&format!("crash point {crash}\n"));
        assert_ne!(output.status.success(), crashed, "{log}");
        #[cfg(not(target_os = "linux"))]
        if crashed && crash == 1 {
            assert_eq!(
                entries(&root, "staging"),
                1,
                "crash after staging must leave a real .part file before restart cleans it"
            );
        }

        // Reopening in this process must remove every leftover .export-*.part staging file.
        let r = rig(open(dir.path()).unwrap_or_else(|e| panic!("step {crash}: {e:?}")));
        assert_eq!(entries(&root, "staging"), 0, "step {crash}");
        let stray_releases = fs::read_dir(root.join("releases"))
            .unwrap()
            .filter(|e| unfinished(&e.as_ref().unwrap().file_name()))
            .count();
        assert_eq!(stray_releases, 0, "step {crash}");

        let exported_files: Vec<PathBuf> = if out.exists() {
            fs::read_dir(&out)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect()
        } else {
            Vec::new()
        };
        assert!(exported_files.len() <= 1, "step {crash}: {exported_files:?}");
        let clip = listed(&r).pop().unwrap();
        assert_eq!(clip.take_id, take_id);
        assert_eq!(
            clip.release_count as usize,
            exported_files.len(),
            "step {crash}"
        );
        if let Some(copy) = exported_files.first() {
            assert_eq!(fs::read(copy).unwrap(), saved_bytes, "step {crash}");
            assert_eq!(entries(&root, "releases"), 1, "step {crash}");
        } else {
            assert_eq!(entries(&root, "releases"), 0, "step {crash}");
        }
        assert_eq!(
            fs::read(root.join(format!("objects/{hash}.mp4"))).unwrap(),
            saved_bytes,
            "step {crash}"
        );
        if !crashed {
            assert_eq!(exported_files.len(), 1);
            break;
        }
        outcomes.push(exported_files.len());
    }
    assert!(outcomes.len() >= 5, "{outcomes:?}");
    assert!(outcomes.is_sorted(), "{outcomes:?}");
    assert_eq!((outcomes[0], *outcomes.last().unwrap()), (0, 1));
    println!("exported copies found after a child crash at each step: {outcomes:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn export_copy_macos_second_volume_refused_without_creating_folder() {
    struct DetachOnDrop(PathBuf);
    impl Drop for DetachOnDrop {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&self.0)
                .status();
        }
    }

    let dir = data_folder();
    let dmg = dir.path().join("second-vol.dmg");
    let mountpoint = dir.path().join("second-vol-mnt");
    fs::create_dir(&mountpoint).unwrap();
    let created = Command::new("hdiutil")
        .args([
            "create",
            "-size",
            "20m",
            "-fs",
            "APFS",
            "-volname",
            "RFExportVol",
            "-ov",
        ])
        .arg(&dmg)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let attached = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-mountpoint"])
        .arg(&mountpoint)
        .arg(&dmg)
        .output()
        .unwrap();
    assert!(
        attached.status.success(),
        "{}",
        String::from_utf8_lossy(&attached.stderr)
    );
    let _detach = DetachOnDrop(mountpoint.clone());

    let other_exports = mountpoint.join("retakeforge-exports");
    let r = rig(at_with_exports(&library(dir.path()), &other_exports).unwrap());
    let (take_id, ..) = save_exportable(&r);
    let review_wire::Reply::Rejected { code, message } = prepare_export(&r, &take_id, 0) else {
        panic!("second-volume export should be refused")
    };
    assert_eq!(code, review_wire::Code::ExportUnavailable);
    assert!(message.contains("another drive"), "{message}");
    assert!(message.contains("RETAKEFORGE_DVR_EXPORT_DIR"), "{message}");
    assert!(!other_exports.exists(), "must not create folder on other volume");
}

#[cfg(windows)]
#[test]
fn export_copy_windows_second_drive_refused_without_creating_folder() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

    let dir = data_folder();
    let primary = dir
        .path()
        .to_string_lossy()
        .chars()
        .next()
        .unwrap()
        .to_ascii_uppercase();
    let mut second_drive = None;
    for letter in 'A'..='Z' {
        if letter == primary {
            continue;
        }
        let root_str = format!(r"{letter}:\");
        let wide: Vec<u16> = std::ffi::OsStr::new(&root_str)
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: wide is NUL-terminated.
        if unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED {
            let probe = PathBuf::from(&root_str);
            if fs::read_dir(&probe).is_ok() {
                second_drive = Some(probe);
                break;
            }
        }
    }
    let Some(second_root) = second_drive else {
        println!("Windows runner has no second fixed drive besides {primary}:");
        return;
    };
    println!(
        "Testing cross-drive refusal between {primary}: and {}",
        second_root.display()
    );

    // Direction 1: clips on primary drive, export folder on second drive.
    let other_exports = second_root.join("RetakeForge-cross-drive-exports");
    let _ = fs::remove_dir_all(&other_exports);
    let r = rig(at_with_exports(&library(dir.path()), &other_exports).unwrap());
    let (take_id, ..) = save_exportable(&r);
    let review_wire::Reply::Rejected { code, message } = prepare_export(&r, &take_id, 0) else {
        panic!("second-drive export should be refused")
    };
    assert_eq!(code, review_wire::Code::ExportUnavailable);
    assert!(message.contains("another drive"), "{message}");
    assert!(message.contains("RETAKEFORGE_DVR_EXPORT_DIR"), "{message}");
    assert!(!other_exports.exists(), "must not create folder on second drive");
    drop(r);

    // Direction 2: clips moved to second drive, export folder left at default on primary drive.
    let second_temp = tempfile::Builder::new()
        .prefix("RetakeForge-cross-drive-lib-")
        .tempdir_in(&second_root);
    let Ok(second_temp) = second_temp else {
        println!("Second fixed drive {} is not writable for Direction 2", second_root.display());
        return;
    };
    let default_exports = exports(dir.path());
    assert!(!default_exports.exists());
    let second_lib = second_temp.path().join("dvr-library");
    let Ok(store) = at_with_exports(&second_lib, &default_exports) else {
        println!(
            "Second fixed drive {} does not support private library ACLs/hard links",
            second_root.display()
        );
        return;
    };
    let r = rig(store);
    let (take_id, ..) = save_exportable(&r);
    let review_wire::Reply::Rejected { code, message } = prepare_export(&r, &take_id, 0) else {
        panic!("moved-library cross-drive export should be refused")
    };
    assert_eq!(code, review_wire::Code::ExportUnavailable);
    assert!(message.contains("another drive"), "{message}");
    assert!(message.contains("RETAKEFORGE_DVR_EXPORT_DIR"), "{message}");
    assert!(
        !default_exports.exists(),
        "must not create empty default exports folder on primary drive"
    );
}
