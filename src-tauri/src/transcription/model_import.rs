//! Verified, import-only lifecycle for the pinned Parakeet model.
//!
//! Installation is a versioned immutable directory. The model, canonical manifest, and full
//! license text become visible together through one directory rename; no failed import can replace
//! an existing coherent installation.

use super::artifact::TranscriptModelProvenance;
use super::extraction::{available_disk_bytes, CancelToken, ExtractionError};
use super::protocol::{MODEL_ARTIFACT, MODEL_BYTES, MODEL_ID, MODEL_SHA256};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

const MODEL_MANIFEST_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/transcription/models/parakeet-tdt-0.6b-v3-q8_0.json"
));
const MODEL_LICENSE_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/transcription/licenses/CC-BY-4.0.txt"
));
const MODEL_NAMESPACE: &str = "models";
const TRANSCRIPTION_NAMESPACE: &str = "transcription";
const MODEL_DIRECTORY: &str = "nvidia-parakeet-tdt-0.6b-v3-q8_0";
const MANIFEST_NAME: &str = "model-manifest.json";
const LICENSE_NAME: &str = "LICENSE-CC-BY-4.0.txt";
pub const IMPORT_DISK_MARGIN_BYTES: u64 = 64 * 1024 * 1024;
const COPY_CHUNK_BYTES: usize = 1024 * 1024;
static IMPORT_NONCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelImportStatus {
    Installed,
    AlreadyInstalled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelAttribution {
    pub model_id: String,
    pub artifact_name: String,
    pub creator: String,
    pub license: String,
    pub conversion_creator: String,
    pub modification_statement: String,
    pub no_endorsement_statement: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedModelInstallation {
    directory: PathBuf,
    model_path: PathBuf,
    manifest_path: PathBuf,
    license_path: PathBuf,
    pub model_id: String,
    pub artifact_name: String,
    pub byte_length: u64,
    pub sha256: String,
}

impl VerifiedModelInstallation {
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Canonical artifact provenance for the exact verified installation. The
    /// byte digest is the immutable source authority; the research-observed
    /// repository revision is deliberately not promoted into blob identity.
    pub fn artifact_provenance(&self) -> TranscriptModelProvenance {
        TranscriptModelProvenance {
            model_id: self.model_id.clone(),
            artifact_name: self.artifact_name.clone(),
            format: "whisper.cpp-parakeet-bin".into(),
            quantization: "q8_0".into(),
            byte_length: self.byte_length,
            sha256: self.sha256.clone(),
            source_revision: format!("sha256:{}", self.sha256),
            license: "CC-BY-4.0".into(),
        }
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn manifest_path(&self) -> &Path {
        &self.manifest_path
    }

    pub fn license_path(&self) -> &Path {
        &self.license_path
    }

    #[cfg(test)]
    pub(crate) fn fixture(model_path: PathBuf) -> Self {
        let directory = model_path
            .parent()
            .expect("fixture model has a parent")
            .to_path_buf();
        Self {
            manifest_path: directory.join(MANIFEST_NAME),
            license_path: directory.join(LICENSE_NAME),
            directory,
            model_path,
            model_id: MODEL_ID.into(),
            artifact_name: MODEL_ARTIFACT.into(),
            byte_length: MODEL_BYTES,
            sha256: MODEL_SHA256.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelImportOutcome {
    pub status: ModelImportStatus,
    pub installation: VerifiedModelInstallation,
    pub attribution: ModelAttribution,
}

#[derive(Debug, Error)]
pub enum ModelImportError {
    #[error("model import is not built on this runtime")]
    UnsupportedRuntime,
    #[error("the pinned model is not installed")]
    NotInstalled,
    #[error("model import was cancelled before activation")]
    Cancelled,
    #[error("model source is a symlink and was not followed")]
    SourceSymlink,
    #[error("model source is not a regular file")]
    SourceNotRegular,
    #[error("model source has {actual} bytes, expected {expected}")]
    WrongSize { expected: u64, actual: u64 },
    #[error("model source digest does not match the pinned manifest")]
    WrongDigest,
    #[error("model storage namespace is unsafe or incoherent: {0}")]
    UnsafeNamespace(String),
    #[error("an installed model exists but is not the exact coherent pinned installation: {0}")]
    InvalidInstalledModel(String),
    #[error("model import disk preflight failed: {0}")]
    DiskPreflight(String),
    #[error("model import I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(
        "model activation may have committed but directory durability could not be confirmed: {0}"
    )]
    DurabilityUncertain(String),
}

pub fn import_pinned_model(
    app_data_dir: &Path,
    source: &Path,
    cancel: &CancelToken,
) -> Result<ModelImportOutcome, ModelImportError> {
    let spec = pinned_model_spec();
    import_with_spec(app_data_dir, source, cancel, &spec)
}

/// Verify the machine-global installed model without creating directories or
/// accepting a caller-selected model namespace. The full pinned digest is read
/// on the caller's blocking worker and remains cancellation-aware.
pub fn verify_pinned_model(
    app_data_dir: &Path,
    cancel: &CancelToken,
) -> Result<VerifiedModelInstallation, ModelImportError> {
    #[cfg(not(unix))]
    {
        let _ = (app_data_dir, cancel);
        return Err(ModelImportError::UnsupportedRuntime);
    }

    #[cfg(unix)]
    {
        check_cancel(cancel)?;
        verify_existing_app_data_root(app_data_dir)?;
        let models = existing_real_directory(app_data_dir, MODEL_NAMESPACE)?;
        let transcription = existing_real_directory(&models, TRANSCRIPTION_NAMESPACE)?;
        let final_dir = transcription.join(MODEL_DIRECTORY);
        match fs::symlink_metadata(&final_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Err(ModelImportError::NotInstalled)
            }
            Err(error) => Err(ModelImportError::Io(error)),
            Ok(_) => verify_installed(&final_dir, &pinned_model_spec(), cancel),
        }
    }
}

pub fn pinned_model_attribution() -> ModelAttribution {
    ModelAttribution {
        model_id: MODEL_ID.into(),
        artifact_name: MODEL_ARTIFACT.into(),
        creator: "NVIDIA".into(),
        license: "CC-BY-4.0".into(),
        conversion_creator: "ggml-org".into(),
        modification_statement:
            "RetakeForge performs a byte-preserving verified local import and makes no model-weight modification."
                .into(),
        no_endorsement_statement: "RetakeForge is not endorsed by NVIDIA or ggml-org.".into(),
    }
}

fn pinned_model_spec() -> ModelSpec<'static> {
    ModelSpec {
        model_id: MODEL_ID,
        artifact_name: MODEL_ARTIFACT,
        directory_name: MODEL_DIRECTORY,
        byte_length: MODEL_BYTES,
        sha256: MODEL_SHA256,
        manifest: MODEL_MANIFEST_BYTES,
        license: MODEL_LICENSE_BYTES,
        disk_margin: IMPORT_DISK_MARGIN_BYTES,
        copy_chunk: COPY_CHUNK_BYTES,
    }
}

#[derive(Clone, Copy)]
struct ModelSpec<'a> {
    model_id: &'a str,
    artifact_name: &'a str,
    directory_name: &'a str,
    byte_length: u64,
    sha256: &'a str,
    manifest: &'a [u8],
    license: &'a [u8],
    disk_margin: u64,
    copy_chunk: usize,
}

fn import_with_spec(
    app_data_dir: &Path,
    source: &Path,
    cancel: &CancelToken,
    spec: &ModelSpec<'_>,
) -> Result<ModelImportOutcome, ModelImportError> {
    #[cfg(not(unix))]
    {
        let _ = (app_data_dir, source, cancel, spec);
        return Err(ModelImportError::UnsupportedRuntime);
    }

    #[cfg(unix)]
    {
        check_cancel(cancel)?;
        let parent = ensure_model_parent(app_data_dir)?;
        let final_dir = parent.join(spec.directory_name);
        if final_dir.exists() {
            let installation = verify_installed(&final_dir, spec, cancel)?;
            return Ok(outcome(ModelImportStatus::AlreadyInstalled, installation));
        }

        let mut source_file = open_nofollow_read(source).map_err(|error| {
            if error.raw_os_error() == Some(libc::ELOOP) {
                ModelImportError::SourceSymlink
            } else {
                ModelImportError::Io(error)
            }
        })?;
        let source_metadata = source_file.metadata()?;
        if !source_metadata.file_type().is_file() {
            return Err(ModelImportError::SourceNotRegular);
        }
        if source_metadata.len() != spec.byte_length {
            return Err(ModelImportError::WrongSize {
                expected: spec.byte_length,
                actual: source_metadata.len(),
            });
        }

        let required = spec
            .byte_length
            .checked_add(spec.disk_margin)
            .ok_or_else(|| ModelImportError::DiskPreflight("required bytes overflow".into()))?;
        let available = available_disk_bytes(&parent, cancel).map_err(map_disk_error)?;
        if available < required {
            return Err(ModelImportError::DiskPreflight(format!(
                "need {required} bytes, {available} available"
            )));
        }

        let nonce = IMPORT_NONCE.fetch_add(1, Ordering::Relaxed);
        let temp_dir = parent.join(format!(".import-{}-{nonce}", std::process::id()));
        fs::create_dir(&temp_dir)?;
        set_private_dir(&temp_dir)?;
        let mut guard = TempImportGuard {
            path: temp_dir.clone(),
            armed: true,
        };

        let temp_model = temp_dir.join(spec.artifact_name);
        let mut destination = open_new_private_rw(&temp_model)?;
        let copied = copy_and_hash(
            &mut source_file,
            &mut destination,
            spec.byte_length,
            spec.copy_chunk,
            cancel,
        )?;
        if copied != spec.sha256 {
            return Err(ModelImportError::WrongDigest);
        }
        destination.sync_all()?;
        destination.seek(SeekFrom::Start(0))?;
        let reread =
            hash_exact_open_file(&mut destination, spec.byte_length, spec.copy_chunk, cancel)?;
        if reread != spec.sha256 {
            return Err(ModelImportError::WrongDigest);
        }

        write_new_synced(&temp_dir.join(MANIFEST_NAME), spec.manifest)?;
        write_new_synced(&temp_dir.join(LICENSE_NAME), spec.license)?;
        sync_directory(&temp_dir)?;
        check_cancel(cancel)?;

        match fs::rename(&temp_dir, &final_dir) {
            Ok(()) => {
                guard.armed = false;
                if let Err(error) = sync_directory(&parent) {
                    return Err(ModelImportError::DurabilityUncertain(error.to_string()));
                }
                // The retained model handle names the same inode across directory rename. Compare
                // it with a no-follow open of the activated path before reporting success.
                let activated = open_nofollow_read(&final_dir.join(spec.artifact_name))?;
                if !same_file(&destination, &activated)? {
                    return Err(ModelImportError::DurabilityUncertain(
                        "activated model path does not name the verified inode".into(),
                    ));
                }
                let installation = installation_paths(&final_dir, spec);
                Ok(outcome(ModelImportStatus::Installed, installation))
            }
            Err(rename_error) => match fs::symlink_metadata(&final_dir) {
                // Linux can report EEXIST or ENOTEMPTY when another importer wins the directory
                // race. ErrorKind is not stable across those errno values, so the destination's
                // exact coherent identity, not the rename error category, decides the outcome.
                Ok(_) => {
                    let installation = verify_installed(&final_dir, spec, cancel)?;
                    Ok(outcome(ModelImportStatus::AlreadyInstalled, installation))
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    Err(ModelImportError::Io(rename_error))
                }
                Err(error) => Err(ModelImportError::Io(error)),
            },
        }
    }
}

fn outcome(
    status: ModelImportStatus,
    installation: VerifiedModelInstallation,
) -> ModelImportOutcome {
    ModelImportOutcome {
        status,
        installation,
        attribution: pinned_model_attribution(),
    }
}

#[cfg(unix)]
fn verify_existing_app_data_root(path: &Path) -> Result<(), ModelImportError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(
            ModelImportError::InvalidInstalledModel("app data root is a symlink".into()),
        ),
        Ok(metadata) if !metadata.is_dir() => Err(ModelImportError::InvalidInstalledModel(
            "app data root is not a directory".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(ModelImportError::NotInstalled)
        }
        Err(error) => Err(ModelImportError::Io(error)),
    }
}

#[cfg(unix)]
fn existing_real_directory(parent: &Path, name: &str) -> Result<PathBuf, ModelImportError> {
    let path = parent.join(name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(
            ModelImportError::InvalidInstalledModel(format!("{name} is a symlink")),
        ),
        Ok(metadata) if !metadata.is_dir() => Err(ModelImportError::InvalidInstalledModel(
            format!("{name} is not a directory"),
        )),
        Ok(_) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(ModelImportError::NotInstalled)
        }
        Err(error) => Err(ModelImportError::Io(error)),
    }
}

#[cfg(unix)]
fn ensure_model_parent(app_data_dir: &Path) -> Result<PathBuf, ModelImportError> {
    ensure_trusted_directory(app_data_dir)?;
    let models = ensure_fixed_child(app_data_dir, MODEL_NAMESPACE)?;
    ensure_fixed_child(&models, TRANSCRIPTION_NAMESPACE)
}

#[cfg(unix)]
fn ensure_trusted_directory(path: &Path) -> Result<(), ModelImportError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(
            ModelImportError::UnsafeNamespace("app data root is a symlink".into()),
        ),
        Ok(metadata) if !metadata.is_dir() => Err(ModelImportError::UnsafeNamespace(
            "app data root is not a directory".into(),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
            let metadata = fs::symlink_metadata(path)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                Err(ModelImportError::UnsafeNamespace(
                    "created app data root is unsafe".into(),
                ))
            } else {
                Ok(())
            }
        }
        Err(error) => Err(ModelImportError::Io(error)),
    }
}

#[cfg(unix)]
fn ensure_fixed_child(parent: &Path, name: &str) -> Result<PathBuf, ModelImportError> {
    let child = parent.join(name);
    match fs::symlink_metadata(&child) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(
            ModelImportError::UnsafeNamespace(format!("{name} is a symlink")),
        ),
        Ok(metadata) if !metadata.is_dir() => Err(ModelImportError::UnsafeNamespace(format!(
            "{name} is not a directory"
        ))),
        Ok(_) => Ok(child),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&child)?;
            set_private_dir(&child)?;
            sync_directory(parent)?;
            Ok(child)
        }
        Err(error) => Err(ModelImportError::Io(error)),
    }
}

#[cfg(unix)]
fn verify_installed(
    final_dir: &Path,
    spec: &ModelSpec<'_>,
    cancel: &CancelToken,
) -> Result<VerifiedModelInstallation, ModelImportError> {
    let metadata = fs::symlink_metadata(final_dir)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(ModelImportError::InvalidInstalledModel(
            "installation directory is not a real directory".into(),
        ));
    }
    let expected = [spec.artifact_name, MANIFEST_NAME, LICENSE_NAME];
    let mut actual = fs::read_dir(final_dir)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    actual.sort();
    let mut expected_sorted = expected.map(str::to_string).to_vec();
    expected_sorted.sort();
    if actual != expected_sorted {
        return Err(ModelImportError::InvalidInstalledModel(
            "directory entries differ from the coherent manifest/model/license set".into(),
        ));
    }
    verify_exact_file(&final_dir.join(MANIFEST_NAME), spec.manifest)?;
    verify_exact_file(&final_dir.join(LICENSE_NAME), spec.license)?;
    let mut model = open_nofollow_read(&final_dir.join(spec.artifact_name)).map_err(|error| {
        ModelImportError::InvalidInstalledModel(format!("model open failed: {error}"))
    })?;
    let metadata = model.metadata()?;
    if !metadata.file_type().is_file() || metadata.len() != spec.byte_length {
        return Err(ModelImportError::InvalidInstalledModel(
            "model is not a regular file of the pinned length".into(),
        ));
    }
    let digest = hash_exact_open_file(&mut model, spec.byte_length, spec.copy_chunk, cancel)?;
    if digest != spec.sha256 {
        return Err(ModelImportError::InvalidInstalledModel(
            "model full digest differs".into(),
        ));
    }
    Ok(installation_paths(final_dir, spec))
}

#[cfg(unix)]
fn installation_paths(final_dir: &Path, spec: &ModelSpec<'_>) -> VerifiedModelInstallation {
    VerifiedModelInstallation {
        directory: final_dir.to_path_buf(),
        model_path: final_dir.join(spec.artifact_name),
        manifest_path: final_dir.join(MANIFEST_NAME),
        license_path: final_dir.join(LICENSE_NAME),
        model_id: spec.model_id.into(),
        artifact_name: spec.artifact_name.into(),
        byte_length: spec.byte_length,
        sha256: spec.sha256.into(),
    }
}

#[cfg(unix)]
fn verify_exact_file(path: &Path, expected: &[u8]) -> Result<(), ModelImportError> {
    let mut file = open_nofollow_read(path).map_err(|error| {
        ModelImportError::InvalidInstalledModel(format!("metadata open failed: {error}"))
    })?;
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() || metadata.len() != expected.len() as u64 {
        return Err(ModelImportError::InvalidInstalledModel(
            "manifest or license type/length differs".into(),
        ));
    }
    let mut actual = Vec::with_capacity(expected.len());
    file.read_to_end(&mut actual)?;
    if actual != expected {
        return Err(ModelImportError::InvalidInstalledModel(
            "manifest or license bytes differ".into(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn copy_and_hash(
    source: &mut File,
    destination: &mut File,
    expected: u64,
    chunk_size: usize,
    cancel: &CancelToken,
) -> Result<String, ModelImportError> {
    let mut digest = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = vec![0_u8; chunk_size.max(1)];
    loop {
        check_cancel(cancel)?;
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(ModelImportError::WrongSize {
                expected,
                actual: u64::MAX,
            })?;
        if total > expected {
            return Err(ModelImportError::WrongSize {
                expected,
                actual: total,
            });
        }
        destination.write_all(&buffer[..read])?;
        digest.update(&buffer[..read]);
    }
    if total != expected {
        return Err(ModelImportError::WrongSize {
            expected,
            actual: total,
        });
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(unix)]
fn hash_exact_open_file(
    file: &mut File,
    expected: u64,
    chunk_size: usize,
    cancel: &CancelToken,
) -> Result<String, ModelImportError> {
    file.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = vec![0_u8; chunk_size.max(1)];
    loop {
        check_cancel(cancel)?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(ModelImportError::WrongSize {
                expected,
                actual: u64::MAX,
            })?;
        if total > expected {
            return Err(ModelImportError::WrongSize {
                expected,
                actual: total,
            });
        }
        digest.update(&buffer[..read]);
    }
    if total != expected {
        return Err(ModelImportError::WrongSize {
            expected,
            actual: total,
        });
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(unix)]
fn open_nofollow_read(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(unix)]
fn open_new_private_rw(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(unix)]
fn write_new_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(unix)]
fn set_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> std::io::Result<()> {
    File::open(path)?.sync_all()
}

#[cfg(unix)]
fn same_file(left: &File, right: &File) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let left = left.metadata()?;
    let right = right.metadata()?;
    Ok(left.dev() == right.dev() && left.ino() == right.ino())
}

fn check_cancel(cancel: &CancelToken) -> Result<(), ModelImportError> {
    if cancel.is_cancelled() {
        Err(ModelImportError::Cancelled)
    } else {
        Ok(())
    }
}

fn map_disk_error(error: ExtractionError) -> ModelImportError {
    match error {
        ExtractionError::Cancelled { .. } => ModelImportError::Cancelled,
        other => ModelImportError::DiskPreflight(other.to_string()),
    }
}

struct TempImportGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempImportGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rf-b4-import-{name}-{}-{}",
            std::process::id(),
            IMPORT_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    struct RemoveOnDrop(PathBuf);

    impl Drop for RemoveOnDrop {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture_spec<'a>(bytes: &'a [u8], manifest: &'a [u8], license: &'a [u8]) -> ModelSpec<'a> {
        ModelSpec {
            model_id: "fixture/model",
            artifact_name: "fixture.bin",
            directory_name: "fixture-model",
            byte_length: bytes.len() as u64,
            sha256: Box::leak(format!("{:x}", Sha256::digest(bytes)).into_boxed_str()),
            manifest,
            license,
            disk_margin: 0,
            copy_chunk: 3,
        }
    }

    #[test]
    #[ignore = "requires the exact pinned 668 MB local Parakeet model"]
    fn exact_pinned_model_import_activates_atomically_and_revalidates() {
        let source = PathBuf::from(
            std::env::var_os("RETAKEFORGE_TEST_MODEL")
                .expect("set RETAKEFORGE_TEST_MODEL to the exact pinned model"),
        );
        assert_eq!(fs::metadata(&source).unwrap().len(), MODEL_BYTES);
        let root = temp_dir("exact-pinned");
        let _cleanup = RemoveOnDrop(root.clone());
        let cancel = CancelToken::new();

        let first = import_pinned_model(&root, &source, &cancel).unwrap();
        assert_eq!(first.status, ModelImportStatus::Installed);
        assert_eq!(first.installation.byte_length, MODEL_BYTES);
        assert_eq!(first.installation.sha256, MODEL_SHA256);
        assert_eq!(
            fs::read(first.installation.manifest_path()).unwrap(),
            MODEL_MANIFEST_BYTES
        );
        assert_eq!(
            fs::read(first.installation.license_path()).unwrap(),
            MODEL_LICENSE_BYTES
        );

        // A second import performs the full installed-model digest and proves that the atomic
        // activation is exactly the coherent model/manifest/license directory.
        let second = import_pinned_model(&root, &source, &cancel).unwrap();
        assert_eq!(second.status, ModelImportStatus::AlreadyInstalled);
        assert_eq!(
            second.installation.directory(),
            first.installation.directory()
        );
        println!(
            "ASR_MODEL_IMPORT_EVIDENCE bytes={} sha256={} directory_entries=3",
            MODEL_BYTES, MODEL_SHA256
        );
    }

    #[test]
    fn small_fixture_import_is_atomic_coherent_and_full_hashes_existing() {
        let root = temp_dir("success");
        let source = root.join("source.bin");
        let bytes = b"deterministic model fixture";
        fs::write(&source, bytes).unwrap();
        let spec = fixture_spec(bytes, b"{\"fixture\":true}\n", b"fixture license\n");
        let cancel = CancelToken::new();
        let first = import_with_spec(&root, &source, &cancel, &spec).unwrap();
        assert_eq!(first.status, ModelImportStatus::Installed);
        assert_eq!(fs::read(first.installation.model_path()).unwrap(), bytes);
        assert_eq!(
            fs::read(first.installation.manifest_path()).unwrap(),
            spec.manifest
        );
        assert_eq!(
            fs::read(first.installation.license_path()).unwrap(),
            spec.license
        );
        let second = import_with_spec(&root, &source, &cancel, &spec).unwrap();
        assert_eq!(second.status, ModelImportStatus::AlreadyInstalled);
        fs::write(first.installation.model_path(), b"corrupt").unwrap();
        assert!(matches!(
            import_with_spec(&root, &source, &cancel, &spec),
            Err(ModelImportError::InvalidInstalledModel(_))
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn wrong_digest_and_cancel_leave_no_visible_installation() {
        let root = temp_dir("failure");
        let source = root.join("source.bin");
        fs::write(&source, b"wrong bytes").unwrap();
        let expected = b"right bytes";
        let spec = fixture_spec(expected, b"manifest", b"license");
        assert!(matches!(
            import_with_spec(&root, &source, &CancelToken::new(), &spec),
            Err(ModelImportError::WrongDigest)
        ));
        let final_dir = root
            .join(MODEL_NAMESPACE)
            .join(TRANSCRIPTION_NAMESPACE)
            .join(spec.directory_name);
        assert!(!final_dir.exists());

        fs::write(&source, expected).unwrap();
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            import_with_spec(&root, &source, &cancelled, &spec),
            Err(ModelImportError::Cancelled)
        ));
        assert!(!final_dir.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn read_only_pinned_verifier_never_creates_missing_namespaces_and_rejects_root_symlink() {
        let parent = temp_dir("verify-read-only-parent");
        let missing = parent.join("missing-app-data");
        assert!(matches!(
            verify_pinned_model(&missing, &CancelToken::new()),
            Err(ModelImportError::NotInstalled)
        ));
        assert!(!missing.exists());

        let real = parent.join("real-app-data");
        fs::create_dir(&real).unwrap();
        let linked = parent.join("linked-app-data");
        symlink(&real, &linked).unwrap();
        assert!(matches!(
            verify_pinned_model(&linked, &CancelToken::new()),
            Err(ModelImportError::InvalidInstalledModel(_))
        ));
        let _ = fs::remove_dir_all(parent);
    }

    #[test]
    fn source_and_namespace_symlinks_are_refused() {
        let root = temp_dir("symlink");
        let real = root.join("real.bin");
        fs::write(&real, b"fixture").unwrap();
        let link = root.join("link.bin");
        symlink(&real, &link).unwrap();
        let spec = fixture_spec(b"fixture", b"manifest", b"license");
        assert!(matches!(
            import_with_spec(&root, &link, &CancelToken::new(), &spec),
            Err(ModelImportError::SourceSymlink)
        ));

        let namespace_root = temp_dir("namespace-symlink");
        let namespace_source = namespace_root.join("real.bin");
        fs::write(&namespace_source, b"fixture").unwrap();
        let other = namespace_root.join("other");
        fs::create_dir(&other).unwrap();
        symlink(&other, namespace_root.join(MODEL_NAMESPACE)).unwrap();
        assert!(matches!(
            import_with_spec(
                &namespace_root,
                &namespace_source,
                &CancelToken::new(),
                &spec
            ),
            Err(ModelImportError::UnsafeNamespace(_))
        ));
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(namespace_root);
    }

    #[test]
    fn failed_reimport_never_replaces_existing_good_metadata_or_model() {
        let root = temp_dir("old-good");
        let good = root.join("good.bin");
        let good_bytes = b"old good immutable fixture";
        fs::write(&good, good_bytes).unwrap();
        let spec = fixture_spec(good_bytes, b"manifest-v1", b"license-v1");
        let installed = import_with_spec(&root, &good, &CancelToken::new(), &spec)
            .unwrap()
            .installation;
        let before_model = fs::read(installed.model_path()).unwrap();
        let before_manifest = fs::read(installed.manifest_path()).unwrap();
        let before_license = fs::read(installed.license_path()).unwrap();

        let bad = root.join("bad.bin");
        fs::write(&bad, b"same length but bad bytes....").unwrap();
        // Existing coherent identity wins only after a full installed hash; bad source is never
        // allowed to touch the active directory.
        let outcome = import_with_spec(&root, &bad, &CancelToken::new(), &spec).unwrap();
        assert_eq!(outcome.status, ModelImportStatus::AlreadyInstalled);
        assert_eq!(fs::read(installed.model_path()).unwrap(), before_model);
        assert_eq!(
            fs::read(installed.manifest_path()).unwrap(),
            before_manifest
        );
        assert_eq!(fs::read(installed.license_path()).unwrap(), before_license);
        let _ = fs::remove_dir_all(root);
    }
}
