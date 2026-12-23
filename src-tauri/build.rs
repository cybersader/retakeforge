use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const PINNED_COMMIT: &str = "306c88f4d1286aec1bf96e544632897886af5501";
const PINNED_TREE: &str = "8f71d09d10a51543a6d1b476a88080d2e33a163d";
const PINNED_FILE_COUNT: u64 = 1_282;
const PINNED_BYTE_COUNT: u64 = 20_125_908;
const NATIVE_TARGET: &str = "rf_parakeet_shim";
const MAX_BUILD_JOBS: u64 = 2;

const EXPECTED_CMAKE_FLAGS: &[&str] = &[
    "-DCMAKE_BUILD_TYPE=Release",
    "-DBUILD_SHARED_LIBS=OFF",
    "-DWHISPER_BUILD_TESTS=OFF",
    "-DWHISPER_BUILD_EXAMPLES=OFF",
    "-DWHISPER_BUILD_SERVER=OFF",
    "-DWHISPER_CURL=OFF",
    "-DGGML_BUILD_TESTS=OFF",
    "-DGGML_BUILD_EXAMPLES=OFF",
    "-DGGML_NATIVE=OFF",
    "-DGGML_CPU=ON",
    "-DGGML_OPENMP=ON",
    "-DGGML_BACKEND_DL=OFF",
    "-DGGML_CPU_ALL_VARIANTS=OFF",
    "-DGGML_CCACHE=OFF",
    "-DGGML_BLAS=OFF",
    "-DGGML_LLAMAFILE=OFF",
    "-DGGML_SSE42=OFF",
    "-DGGML_AVX=OFF",
    "-DGGML_AVX_VNNI=OFF",
    "-DGGML_AVX2=OFF",
    "-DGGML_BMI2=OFF",
    "-DGGML_FMA=OFF",
    "-DGGML_F16C=OFF",
    "-DGGML_AVX512=OFF",
    "-DGGML_AVX512_VBMI=OFF",
    "-DGGML_AVX512_VNNI=OFF",
    "-DGGML_AVX512_BF16=OFF",
    "-DGGML_CUDA=OFF",
    "-DGGML_HIP=OFF",
    "-DGGML_MUSA=OFF",
    "-DGGML_VULKAN=OFF",
    "-DGGML_WEBGPU=OFF",
    "-DGGML_METAL=OFF",
    "-DGGML_RPC=OFF",
    "-DGGML_SYCL=OFF",
    "-DGGML_OPENVINO=OFF",
    "-DGGML_OPENCL=OFF",
    "-DGGML_ZDNN=OFF",
    "-DGGML_ZENDNN=OFF",
];

fn verify_media_libav() -> Result<PathBuf, String> {
    const RECIPE: &str = include_str!("../scripts/with-media-libav.sh");
    const CONFIG: &str = concat!(
        "--prefix=/usr --libdir=/usr/lib --enable-shared --disable-static ",
        "--disable-autodetect --disable-doc --disable-debug --disable-ffplay --disable-avdevice ",
        "--disable-network --disable-everything --enable-protocol='file,pipe' ",
        "--enable-demuxer='flv,mov,ffmetadata,aac,rawvideo' ",
        "--enable-muxer='mp4,rawvideo,pcm_f32le,framemd5,image2,image2pipe,null,flv,adts' ",
        "--enable-parser='h264,aac' --enable-bsf='h264_mp4toannexb,aac_adtstoasc,extract_extradata' ",
        "--enable-decoder='h264,aac,rawvideo,wrapped_avframe' ",
        "--enable-encoder='pcm_f32le,rawvideo,mjpeg,wrapped_avframe' ",
        "--enable-filter='aresample,aformat,format,scale,transpose,null,anull,trim,atrim'"
    );
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux")
        || std::env::var_os("HOST") != std::env::var_os("TARGET")
    {
        return Err("only a native Linux source build is approved".into());
    }
    let prefix = PathBuf::from(std::env::var_os("FFMPEG_DIR").ok_or("FFMPEG_DIR is missing")?);
    let stage = prefix.parent().ok_or("FFMPEG_DIR has no stage")?;
    let expected = format!("stage-{:x}", Sha256::digest(RECIPE.as_bytes()));
    if prefix.file_name().and_then(|n| n.to_str()) != Some("usr")
        || stage.file_name().and_then(|n| n.to_str()) != Some(&expected)
        || prefix.canonicalize().map_err(|e| e.to_string())? != prefix
        || !stage.join(".ready").is_file()
    {
        return Err("FFMPEG_DIR is not the completed pinned source-build stage".into());
    }
    println!("cargo:rerun-if-changed={}", stage.join(".ready").display());
    let lib = prefix.join("lib");
    if lib.canonicalize().map_err(|e| e.to_string())? != lib {
        return Err("the approved library directory is a symlink".into());
    }
    println!("cargo:rerun-if-changed={}", lib.display());
    // ffmpeg-sys-next prefers these directories to lib on their respective architectures.
    for override_dir in ["amd64", "armhf", "arm64"] {
        if lib.join(override_dir).symlink_metadata().is_ok() {
            return Err(format!(
                "unexpected alternate library directory: {override_dir}"
            ));
        }
    }
    let mut libraries = Vec::new();
    for (name, version) in [
        ("avutil", "60.26.102"),
        ("avcodec", "62.28.102"),
        ("avformat", "62.12.102"),
    ] {
        let stem = format!("lib{name}");
        let real = lib.join(format!("{stem}.so.{version}"));
        let major = version.split('.').next().unwrap();
        for path in [
            lib.join(format!("{stem}.so")),
            lib.join(format!("{stem}.so.{major}")),
            real.clone(),
        ] {
            println!("cargo:rerun-if-changed={}", path.display());
            if path.canonicalize().map_err(|e| e.to_string())? != real {
                return Err(format!(
                    "{name} does not resolve to the pinned library in the stage"
                ));
            }
        }
        if lib.join(format!("{stem}.a")).exists() {
            return Err(format!("unexpected static {name} archive"));
        }
        libraries.push(real);
    }
    let probe = PathBuf::from(std::env::var_os("OUT_DIR").ok_or("OUT_DIR is missing")?)
        .join("media-libav-probe");
    let status = Command::new("cc")
        .args(["-std=c11", "media-libav-probe.c", "-ldl", "-o"])
        .arg(&probe)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("could not build the library configuration probe".into());
    }
    let result = Command::new(probe)
        .args(libraries)
        .env("LD_LIBRARY_PATH", &lib)
        .env_remove("LD_PRELOAD")
        .env_remove("LD_AUDIT")
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "could not probe linked libraries: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(result.stdout).map_err(|e| e.to_string())?;
    let mut lines = stdout.lines();
    const VERSION: &str = "8.1.2";
    const LICENSE: &str = "LGPL version 2.1 or later";
    if lines.next() != Some(VERSION) || !lines.eq([CONFIG, LICENSE].into_iter().cycle().take(6)) {
        return Err(
            "linked libraries do not report the approved FFmpeg 8.1.2 LGPL-only configuration"
                .into(),
        );
    }
    println!("cargo:rustc-env=RF_LIBAV_VERSION={VERSION}");
    println!("cargo:rustc-env=RF_LIBAV_CONFIG={CONFIG}");
    println!("cargo:rustc-env=RF_LIBAV_LICENSE={LICENSE}");
    Ok(lib)
}

fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=RETAKEFORGE_RELEASE_BUNDLE");
    println!("cargo:rerun-if-changed=media-libav-probe.c");
    if cfg!(feature = "media-libav") {
        assert!(
            std::env::var_os("RETAKEFORGE_RELEASE_BUNDLE").is_none()
                && std::env::var("PROFILE").as_deref() != Ok("release"),
            "media-libav is developer-only and cannot be bundled. Remove the feature or use bun run tauri:dev:libav."
        );
        let lib = verify_media_libav().unwrap_or_else(|err| {
            panic!("Unapproved media-libav build: {err}. Use scripts/with-media-libav.sh.");
        });
        // Only this executable inherits the RPATH; the external FFmpeg program keeps its own.
        println!("cargo:rustc-link-arg=-Wl,--disable-new-dtags");
        for arg in [
            "-Xlinker",
            "-rpath",
            "-Xlinker",
            lib.to_str().expect("UTF-8 FFmpeg library path"),
        ] {
            println!("cargo:rustc-link-arg={arg}");
        }
    }
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_NATIVE_TRANSCRIPTION");
    println!("cargo:rerun-if-changed=native/transcription/source-manifest.json");
    println!("cargo:rerun-if-changed=native/transcription/CMakeLists.txt");
    println!("cargo:rerun-if-changed=native/transcription/rf_parakeet_shim.h");
    println!("cargo:rerun-if-changed=native/transcription/rf_parakeet_shim.cpp");

    if std::env::var_os("CARGO_FEATURE_NATIVE_TRANSCRIPTION").is_some() {
        let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_os == "linux" && target_arch == "x86_64" && target_env == "gnu" {
            build_native_transcription();
        } else {
            println!(
                "cargo:warning=native-transcription has no native runtime for {target_arch}-{target_os}-{target_env}; compiling the typed unsupported-runtime path"
            );
        }
    }

    tauri_build::build();
}

fn build_native_transcription() {
    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"),
    );
    let native_dir = manifest_dir.join("native/transcription");
    let vendor_dir = native_dir.join("vendor");
    let manifest_path = native_dir.join("source-manifest.json");
    let manifest_bytes = fs::read(&manifest_path).expect("read pinned native source manifest");
    let manifest: serde_json::Value =
        serde_json::from_slice(&manifest_bytes).expect("parse pinned native source manifest");
    validate_manifest_contract(&manifest);
    verify_vendor_closure(&vendor_dir, &manifest);

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let build_dir = out_dir.join("rf-parakeet-native");
    fs::create_dir_all(&build_dir).expect("create native CMake build directory");

    let mut configure = Command::new("cmake");
    configure
        .arg("-S")
        .arg(&native_dir)
        .arg("-B")
        .arg(&build_dir)
        .args(EXPECTED_CMAKE_FLAGS)
        .env("CMAKE_BUILD_PARALLEL_LEVEL", MAX_BUILD_JOBS.to_string())
        .env("MAKEFLAGS", format!("-j{MAX_BUILD_JOBS}"));
    run_checked(configure, "configure pinned Parakeet native source");

    let mut build = Command::new("cmake");
    build
        .arg("--build")
        .arg(&build_dir)
        .arg("--target")
        .arg(NATIVE_TARGET)
        .arg("--parallel")
        .arg(MAX_BUILD_JOBS.to_string())
        .env("CMAKE_BUILD_PARALLEL_LEVEL", MAX_BUILD_JOBS.to_string())
        .env("MAKEFLAGS", format!("-j{MAX_BUILD_JOBS}"));
    run_checked(build, "build pinned Parakeet shim");

    let mut archives = BTreeMap::<String, PathBuf>::new();
    collect_archives(&build_dir, &mut archives);
    // This package also has a Rust library target. Cargo applies rustc-link-lib to that library,
    // while the FFI references live only in retakeforge-asr, so link the exact verified build
    // outputs to that binary explicitly. A linker group resolves the intentional ggml archive
    // cycles without whole-archiving unused backends.
    println!("cargo:rustc-link-arg-bin=retakeforge-asr=-Wl,--start-group");
    for library in [
        "rf_parakeet_shim",
        "parakeet",
        "ggml",
        "ggml-cpu",
        "ggml-base",
    ] {
        let filename = format!("lib{library}.a");
        let path = archives
            .get(&filename)
            .unwrap_or_else(|| panic!("native build did not produce {filename}"));
        println!(
            "cargo:rustc-link-arg-bin=retakeforge-asr={}",
            path.display()
        );
    }
    println!("cargo:rustc-link-arg-bin=retakeforge-asr=-Wl,--end-group");
    for library in ["stdc++", "gomp", "pthread", "dl", "m"] {
        println!("cargo:rustc-link-arg-bin=retakeforge-asr=-l{library}");
    }
}

fn validate_manifest_contract(manifest: &serde_json::Value) {
    let expect_str = |pointer: &str, expected: &str| {
        assert_eq!(
            manifest
                .pointer(pointer)
                .and_then(serde_json::Value::as_str),
            Some(expected),
            "native source manifest contract mismatch at {pointer}"
        );
    };
    let expect_u64 = |pointer: &str, expected: u64| {
        assert_eq!(
            manifest
                .pointer(pointer)
                .and_then(serde_json::Value::as_u64),
            Some(expected),
            "native source manifest contract mismatch at {pointer}"
        );
    };

    expect_u64("/schemaVersion", 1);
    expect_str("/upstream/commit", PINNED_COMMIT);
    expect_str("/upstream/tree", PINNED_TREE);
    expect_u64("/closure/fileCount", PINNED_FILE_COUNT);
    expect_u64("/closure/byteCount", PINNED_BYTE_COUNT);
    expect_str("/supportedNativeTarget/os", "linux");
    expect_str("/supportedNativeTarget/arch", "x86_64");
    expect_str("/supportedNativeTarget/abi", "gnu");
    expect_str("/buildPolicy/network", "forbidden");
    expect_u64("/buildPolicy/maxParallelJobs", MAX_BUILD_JOBS);
    expect_str("/buildPolicy/target", NATIVE_TARGET);
    assert_eq!(
        manifest
            .pointer("/patches")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(0),
        "pinned closure declares no source patches"
    );

    let flags = manifest
        .pointer("/cmakeFlags")
        .and_then(serde_json::Value::as_array)
        .expect("cmakeFlags array")
        .iter()
        .map(|value| value.as_str().expect("cmake flag string"))
        .collect::<Vec<_>>();
    assert_eq!(
        flags, EXPECTED_CMAKE_FLAGS,
        "CMake policy drifted from build.rs"
    );
}

fn verify_vendor_closure(vendor_dir: &Path, manifest: &serde_json::Value) {
    let records = manifest
        .pointer("/files")
        .and_then(serde_json::Value::as_array)
        .expect("source manifest files array");
    let mut expected = BTreeMap::<String, (u64, String)>::new();
    for record in records {
        let path = record
            .get("path")
            .and_then(serde_json::Value::as_str)
            .expect("manifest file path");
        let relative = Path::new(path);
        assert!(
            !relative.is_absolute()
                && relative
                    .components()
                    .all(|component| { matches!(component, Component::Normal(_)) }),
            "unsafe path in source manifest: {path}"
        );
        let bytes = record
            .get("bytes")
            .and_then(serde_json::Value::as_u64)
            .expect("manifest file byte count");
        let digest = record
            .get("sha256")
            .and_then(serde_json::Value::as_str)
            .expect("manifest file digest");
        assert!(expected
            .insert(path.to_string(), (bytes, digest.to_string()))
            .is_none());
        println!(
            "cargo:rerun-if-changed={}",
            vendor_dir.join(relative).display()
        );
    }
    assert_eq!(expected.len() as u64, PINNED_FILE_COUNT);

    let mut actual = BTreeMap::<String, (u64, String)>::new();
    collect_vendor_files(vendor_dir, vendor_dir, &mut actual);
    assert_eq!(
        actual, expected,
        "vendored native source closure or digest drifted"
    );
    let total = actual.values().map(|(bytes, _)| *bytes).sum::<u64>();
    assert_eq!(total, PINNED_BYTE_COUNT);
}

fn collect_vendor_files(
    root: &Path,
    directory: &Path,
    output: &mut BTreeMap<String, (u64, String)>,
) {
    let mut entries = fs::read_dir(directory)
        .unwrap_or_else(|error| {
            panic!(
                "read native source directory {}: {error}",
                directory.display()
            )
        })
        .collect::<Result<Vec<_>, _>>()
        .expect("read native source entry");
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).expect("inspect native source entry");
        assert!(
            !metadata.file_type().is_symlink(),
            "symlink in pinned source closure"
        );
        if metadata.is_dir() {
            collect_vendor_files(root, &path, output);
        } else {
            assert!(metadata.is_file(), "non-file in pinned source closure");
            let relative = path
                .strip_prefix(root)
                .expect("native source under vendor root")
                .to_string_lossy()
                .replace('\\', "/");
            let digest = hash_file(&path);
            assert!(output.insert(relative, (metadata.len(), digest)).is_none());
        }
    }
}

fn hash_file(path: &Path) -> String {
    let mut file = File::open(path).expect("open pinned source file");
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).expect("hash pinned source file");
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    format!("{:x}", digest.finalize())
}

fn run_checked(mut command: Command, action: &str) {
    let status = command
        .status()
        .unwrap_or_else(|error| panic!("failed to {action}: {error}"));
    assert!(status.success(), "failed to {action}: {status}");
}

fn collect_archives(directory: &Path, output: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_archives(&path, output);
        } else if path.extension().and_then(|value| value.to_str()) == Some("a") {
            let filename = path
                .file_name()
                .expect("archive filename")
                .to_string_lossy()
                .into_owned();
            assert!(
                output.insert(filename.clone(), path).is_none(),
                "duplicate native archive filename {filename}"
            );
        }
    }
}
