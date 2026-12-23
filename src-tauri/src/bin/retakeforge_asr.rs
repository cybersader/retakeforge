//! Killable one-job local ASR sidecar. Stdout is reserved exclusively for bounded JSONL protocol.

#[path = "../transcription/chunking.rs"]
mod chunking;
#[path = "../transcription/protocol.rs"]
mod protocol;

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
mod linux {
    #[cfg(feature = "native-transcription-diagnostics")]
    use super::chunking::diagnose_seam_matches;
    use super::chunking::{
        group_chunk_tokens, plan_chunks, reconcile_chunks, ChunkCandidate, ChunkingError,
        LocalHypothesis, NativeToken, ReconciledChunks,
    };
    use super::protocol::{
        decode_line, encode_line, validate_infer, validate_result, CanonicalU64, LineAccumulator,
        ProtocolFailure, ProtocolMessage, ProtocolSeam, ProtocolSeamAnchor, ProtocolWord,
        ResultBudget, ResultStatus, SelectedHypothesis, CONTROL_FRAME_MAX_BYTES,
        MAX_NATIVE_TOKENS_PER_CHUNK, MAX_RESULT_WORDS, MODEL_AUDIO_CONTEXT_FRAMES,
        MODEL_MAX_TOKENS_PER_TIMESTEP, PROTOCOL_VERSION, RESULT_FRAME_MAX_BYTES,
        SUPPORTED_SUBSAMPLING_FACTOR,
    };
    use sha2::{Digest, Sha256};
    use std::ffi::c_char;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, RawFd};
    use std::os::unix::fs::{FileExt, MetadataExt};
    use std::ptr::NonNull;
    use thiserror::Error;

    const ERROR_CAPACITY: usize = 4096;
    const READ_CHUNK: usize = 64 * 1024;
    const RF_PARAKEET_RESOURCE_LIMIT: i32 = 7;

    #[repr(C)]
    struct RfParakeetModel {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct RfParakeetToken {
        id: i32,
        t0: i64,
        t1: i64,
        probability: f32,
        is_word_start: u8,
        piece_length: u32,
        piece: [c_char; 256],
    }

    impl Default for RfParakeetToken {
        fn default() -> Self {
            Self {
                id: 0,
                t0: 0,
                t1: 0,
                probability: 0.0,
                is_word_start: 0,
                piece_length: 0,
                piece: [0; 256],
            }
        }
    }

    extern "C" {
        fn rf_parakeet_model_load_fd(
            fd: i32,
            expected_bytes: u64,
            out_model: *mut *mut RfParakeetModel,
            error: *mut c_char,
            error_capacity: usize,
        ) -> i32;
        fn rf_parakeet_model_free(model: *mut RfParakeetModel);
        fn rf_parakeet_model_audio_context(model: *const RfParakeetModel) -> i32;
        fn rf_parakeet_model_subsampling_factor(model: *const RfParakeetModel) -> i32;
        fn rf_parakeet_model_max_tokens_per_timestep(model: *const RfParakeetModel) -> i32;
        fn rf_parakeet_model_max_tokens_per_chunk(model: *const RfParakeetModel) -> usize;
        fn rf_parakeet_run_chunk(
            model: *mut RfParakeetModel,
            samples: *const f32,
            sample_count: i32,
            thread_count: i32,
            qualification_phase_fd: i32,
            error: *mut c_char,
            error_capacity: usize,
        ) -> i32;
        fn rf_parakeet_token_count(model: *const RfParakeetModel) -> usize;
        fn rf_parakeet_token_at(
            model: *const RfParakeetModel,
            index: usize,
            out_token: *mut RfParakeetToken,
            error: *mut c_char,
            error_capacity: usize,
        ) -> i32;
        #[cfg(test)]
        fn rf_parakeet_log_capture_contract_test() -> i32;
    }

    struct NativeModel(NonNull<RfParakeetModel>);

    impl Drop for NativeModel {
        fn drop(&mut self) {
            // SAFETY: the pointer was returned by the shim and is uniquely owned here.
            unsafe { rf_parakeet_model_free(self.0.as_ptr()) };
        }
    }

    #[derive(Debug, Error)]
    enum JobError {
        #[error("model descriptor identity failed: {0}")]
        ModelIdentity(String),
        #[error("PCM descriptor identity failed: {0}")]
        PcmIdentity(String),
        #[error("native model load failed: {0}")]
        ModelLoad(String),
        #[error("model timing policy is unsupported: {0}")]
        UnsupportedModelTiming(String),
        #[error("native chunk inference failed: {0}")]
        Inference(String),
        #[error("native resource limit was exceeded: {0}")]
        ResourceLimit(String),
        #[error("chunk policy refused the result: {0}")]
        Chunking(#[from] ChunkingError),
        #[error("result protocol refused the result: {0}")]
        Protocol(#[from] super::protocol::ProtocolError),
        #[error("sidecar I/O failed: {0}")]
        Io(#[from] std::io::Error),
    }

    impl JobError {
        fn code(&self) -> &'static str {
            match self {
                Self::ModelIdentity(_) | Self::ModelLoad(_) => "invalid-model",
                Self::UnsupportedModelTiming(_) => "unsupported-model-timing",
                Self::PcmIdentity(_) => "invalid-pcm",
                Self::Inference(_) => "inference-failed",
                Self::ResourceLimit(_) => "resource-limit",
                Self::Chunking(ChunkingError::AmbiguousSeam { .. }) => "ambiguous-seam",
                Self::Chunking(_) => "invalid-chunk-evidence",
                Self::Protocol(_) => "invalid-result",
                Self::Io(_) => "io-failed",
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct ObjectSnapshot {
        device: u64,
        inode: u64,
        bytes: u64,
        modified_seconds: i64,
        modified_nanos: i64,
        changed_seconds: i64,
        changed_nanos: i64,
    }

    pub fn main() -> i32 {
        if let Err(error) = write_message(&ProtocolMessage::ready("x86_64-unknown-linux-gnu")) {
            eprintln!("sidecar ready write failed: {error}");
            return 2;
        }

        let request = match read_request() {
            Ok(request) => request,
            Err(error) => {
                eprintln!("sidecar request rejected: {error}");
                return 2;
            }
        };
        if let Err(error) = validate_infer(&request) {
            eprintln!("sidecar infer contract rejected: {error}");
            return 2;
        }
        let ProtocolMessage::Infer {
            run_id, model, pcm, ..
        } = request
        else {
            unreachable!("validated infer")
        };

        let result = match run_job(&run_id, &model, &pcm) {
            Ok(output) => ProtocolMessage::Result {
                protocol_version: PROTOCOL_VERSION,
                run_id: run_id.clone(),
                status: ResultStatus::Ok,
                words: output.words,
                seams: output.seams,
                error: None,
            },
            Err(error) => ProtocolMessage::Result {
                protocol_version: PROTOCOL_VERSION,
                run_id: run_id.clone(),
                status: ResultStatus::Error,
                words: Vec::new(),
                seams: Vec::new(),
                error: Some(ProtocolFailure {
                    code: error.code().into(),
                    message: bounded_message(&error.to_string(), 2048),
                }),
            },
        };
        if let Err(error) = validate_result(&result, &run_id, pcm.sample_count.0) {
            eprintln!("sidecar terminal validation failed: {error}");
            return 3;
        }
        if let Err(error) = write_message(&result) {
            eprintln!("sidecar terminal write failed: {error}");
            return 3;
        }
        0
    }

    fn read_request() -> Result<ProtocolMessage, super::protocol::ProtocolError> {
        let mut accumulator = LineAccumulator::new(CONTROL_FRAME_MAX_BYTES);
        let mut stdin = std::io::stdin().lock();
        let mut buffer = [0_u8; 4096];
        loop {
            let read = stdin
                .read(&mut buffer)
                .map_err(|error| super::protocol::ProtocolError::Json(error.to_string()))?;
            if read == 0 {
                accumulator.finish()?;
                return Err(super::protocol::ProtocolError::TruncatedLine);
            }
            let lines = accumulator.feed(&buffer[..read])?;
            if let Some(line) = lines.into_iter().next() {
                return decode_line(&line);
            }
        }
    }

    fn write_message(message: &ProtocolMessage) -> Result<(), super::protocol::ProtocolError> {
        let bytes = encode_line(message)?;
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(&bytes)
            .and_then(|_| stdout.flush())
            .map_err(|error| super::protocol::ProtocolError::Json(error.to_string()))
    }

    struct WireJobOutput {
        words: Vec<ProtocolWord>,
        seams: Vec<ProtocolSeam>,
    }

    fn run_job(
        run_id: &str,
        model_identity: &super::protocol::ModelIdentity,
        pcm_identity: &super::protocol::PcmIdentity,
    ) -> Result<WireJobOutput, JobError> {
        let model_file = inherited_file(model_identity.inherited_fd, model_identity.byte_length.0)
            .map_err(JobError::ModelIdentity)?;
        let pcm_bytes = pcm_identity
            .sample_count
            .0
            .checked_mul(2)
            .ok_or_else(|| JobError::PcmIdentity("sample byte count overflow".into()))?;
        let pcm_file =
            inherited_file(pcm_identity.inherited_fd, pcm_bytes).map_err(JobError::PcmIdentity)?;

        let model_before = snapshot(&model_file)?;
        let pcm_before = snapshot(&pcm_file)?;
        let model_digest = hash_open_file(&model_file, model_identity.byte_length.0)?;
        if model_digest != model_identity.sha256 {
            return Err(JobError::ModelIdentity("full digest differs".into()));
        }
        let pcm_digest = hash_open_file(&pcm_file, pcm_bytes)?;
        if pcm_digest != pcm_identity.sha256 {
            return Err(JobError::PcmIdentity("full digest differs".into()));
        }

        let native = load_native_model(
            model_identity.inherited_fd as RawFd,
            model_identity.byte_length.0,
        )?;
        let context = unsafe { rf_parakeet_model_audio_context(native.0.as_ptr()) };
        if context != i32::try_from(MODEL_AUDIO_CONTEXT_FRAMES).expect("context fits i32") {
            return Err(JobError::ModelLoad(format!(
                "model audio context is {context}, expected {MODEL_AUDIO_CONTEXT_FRAMES}"
            )));
        }
        let subsampling_factor = unsafe { rf_parakeet_model_subsampling_factor(native.0.as_ptr()) };
        if subsampling_factor
            != i32::try_from(SUPPORTED_SUBSAMPLING_FACTOR).expect("supported factor fits i32")
        {
            return Err(JobError::UnsupportedModelTiming(format!(
                "loaded subsampling factor is {subsampling_factor}, expected {SUPPORTED_SUBSAMPLING_FACTOR}"
            )));
        }
        let max_tokens_per_timestep =
            unsafe { rf_parakeet_model_max_tokens_per_timestep(native.0.as_ptr()) };
        let max_tokens_per_chunk =
            unsafe { rf_parakeet_model_max_tokens_per_chunk(native.0.as_ptr()) };
        if max_tokens_per_timestep
            != i32::try_from(MODEL_MAX_TOKENS_PER_TIMESTEP).expect("pinned token limit fits i32")
            || max_tokens_per_chunk != MAX_NATIVE_TOKENS_PER_CHUNK
        {
            return Err(JobError::ModelLoad(format!(
                "loaded native token limits are {max_tokens_per_timestep} per timestep and \
                 {max_tokens_per_chunk} per chunk, expected {MODEL_MAX_TOKENS_PER_TIMESTEP} and \
                 {MAX_NATIVE_TOKENS_PER_CHUNK}"
            )));
        }
        ensure_unchanged(
            &model_file,
            model_before,
            model_identity.byte_length.0,
            &model_identity.sha256,
            "model",
        )
        .map_err(JobError::ModelIdentity)?;

        let threads = inference_threads();
        let diagnostic_phase_fd = qualification_phase_fd(run_id);
        let plans = plan_chunks(pcm_identity.sample_count.0)?;
        let mut candidates = Vec::<ChunkCandidate>::with_capacity(plans.len());
        #[cfg(feature = "native-transcription-diagnostics")]
        let mut diagnostic_native = Vec::<Vec<NativeToken>>::with_capacity(plans.len());
        for plan in plans {
            let samples = read_pcm_window(&pcm_file, plan.window_start, plan.window_len())?;
            let native_tokens = infer_chunk(&native, &samples, threads, diagnostic_phase_fd)?;
            #[cfg(feature = "native-transcription-diagnostics")]
            diagnostic_native.push(native_tokens.clone());
            candidates.push(group_chunk_tokens(plan, native_tokens)?);
            write_message(&ProtocolMessage::Progress {
                protocol_version: PROTOCOL_VERSION,
                run_id: run_id.into(),
                completed_owned_samples: CanonicalU64(plan.core_end),
                total_samples: pcm_identity.sample_count,
            })?;
        }
        let reconciled = match reconcile_chunks(&candidates) {
            Ok(reconciled) => reconciled,
            Err(error @ ChunkingError::AmbiguousSeam { .. }) => {
                #[cfg(feature = "native-transcription-diagnostics")]
                if let Err(write_error) = write_seam_diagnostic(
                    run_id,
                    pcm_identity.sample_count.0,
                    subsampling_factor,
                    &diagnostic_native,
                    &candidates,
                    &error,
                ) {
                    eprintln!("qualification diagnostic write failed: {write_error}");
                }
                return Err(JobError::Chunking(error));
            }
            Err(error) => return Err(JobError::Chunking(error)),
        };
        ensure_unchanged(
            &pcm_file,
            pcm_before,
            pcm_bytes,
            &pcm_identity.sha256,
            "PCM",
        )
        .map_err(JobError::PcmIdentity)?;

        let ReconciledChunks { words, seams } = reconciled;
        let mut budget = ResultBudget::new();
        let mut wire_words = Vec::with_capacity(words.len());
        for word in words {
            let value = ProtocolWord {
                start_sample: CanonicalU64(word.start_sample),
                end_sample: CanonicalU64(word.end_sample),
                text: word.text,
                // Confidence remains unavailable until separately calibrated and qualified.
                confidence: None,
            };
            budget.admit(&value)?;
            wire_words.push(value);
        }
        if wire_words.len() > MAX_RESULT_WORDS {
            return Err(JobError::Protocol(
                super::protocol::ProtocolError::ResultBudgetExceeded {
                    limit: RESULT_FRAME_MAX_BYTES,
                },
            ));
        }
        let wire_seams = seams
            .into_iter()
            .map(|seam| {
                let anchor = seam
                    .anchor
                    .map(|anchor| -> Result<ProtocolSeamAnchor, JobError> {
                        Ok(ProtocolSeamAnchor {
                            left_word_index: u32::try_from(anchor.left_word_index).map_err(
                                |_| {
                                    JobError::Protocol(super::protocol::ProtocolError::Result(
                                        "left seam word index exceeds u32".into(),
                                    ))
                                },
                            )?,
                            right_word_index: u32::try_from(anchor.right_word_index).map_err(
                                |_| {
                                    JobError::Protocol(super::protocol::ProtocolError::Result(
                                        "right seam word index exceeds u32".into(),
                                    ))
                                },
                            )?,
                            token_ids: anchor.token_ids,
                            token_ids_clipped: anchor.token_ids_clipped,
                        })
                    })
                    .transpose()?;
                Ok(ProtocolSeam {
                    policy_id: seam.policy_id.into(),
                    policy_version: seam.policy_version,
                    left_chunk_index: u32::try_from(seam.left_chunk_index).map_err(|_| {
                        JobError::Protocol(super::protocol::ProtocolError::Result(
                            "left chunk index exceeds u32".into(),
                        ))
                    })?,
                    right_chunk_index: u32::try_from(seam.right_chunk_index).map_err(|_| {
                        JobError::Protocol(super::protocol::ProtocolError::Result(
                            "right chunk index exceeds u32".into(),
                        ))
                    })?,
                    left_window_start: CanonicalU64(seam.left_window_start),
                    left_window_end: CanonicalU64(seam.left_window_end),
                    right_window_start: CanonicalU64(seam.right_window_start),
                    right_window_end: CanonicalU64(seam.right_window_end),
                    nominal_boundary: CanonicalU64(seam.nominal_boundary),
                    compatible_start: CanonicalU64(seam.compatible_start),
                    compatible_end: CanonicalU64(seam.compatible_end),
                    selected_cut: CanonicalU64(seam.selected_cut),
                    left_retained_words: u32::try_from(seam.left_retained_words).map_err(|_| {
                        JobError::Protocol(super::protocol::ProtocolError::Result(
                            "left retained word count exceeds u32".into(),
                        ))
                    })?,
                    right_suffix_word_index: u32::try_from(seam.right_suffix_word_index).map_err(
                        |_| {
                            JobError::Protocol(super::protocol::ProtocolError::Result(
                                "right suffix word index exceeds u32".into(),
                            ))
                        },
                    )?,
                    selected_local_hypothesis: match seam.selected_local_hypothesis {
                        LocalHypothesis::Left => SelectedHypothesis::Left,
                        LocalHypothesis::Right => SelectedHypothesis::Right,
                        LocalHypothesis::NoWords => SelectedHypothesis::NoWords,
                    },
                    anchor,
                })
            })
            .collect::<Result<Vec<_>, JobError>>()?;
        Ok(WireJobOutput {
            words: wire_words,
            seams: wire_seams,
        })
    }

    fn inherited_file(fd: u32, expected_bytes: u64) -> Result<File, String> {
        if fd < 3 || fd > i32::MAX as u32 {
            return Err("descriptor is outside the inherited range".into());
        }
        // SAFETY: the parent deliberately inherited this unique descriptor into the one-job child.
        let file = unsafe { File::from_raw_fd(fd as RawFd) };
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        if !metadata.file_type().is_file() || metadata.len() != expected_bytes {
            return Err("descriptor is not a regular file of the declared length".into());
        }
        Ok(file)
    }

    fn snapshot(file: &File) -> Result<ObjectSnapshot, std::io::Error> {
        let metadata = file.metadata()?;
        Ok(ObjectSnapshot {
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
            modified_seconds: metadata.mtime(),
            modified_nanos: metadata.mtime_nsec(),
            changed_seconds: metadata.ctime(),
            changed_nanos: metadata.ctime_nsec(),
        })
    }

    fn hash_open_file(file: &File, expected_bytes: u64) -> Result<String, std::io::Error> {
        let mut digest = Sha256::new();
        let mut buffer = vec![0_u8; READ_CHUNK];
        let mut offset = 0_u64;
        while offset < expected_bytes {
            let wanted = usize::try_from((expected_bytes - offset).min(buffer.len() as u64))
                .expect("bounded read size");
            read_exact_at(file, &mut buffer[..wanted], offset)?;
            digest.update(&buffer[..wanted]);
            offset += wanted as u64;
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    fn ensure_unchanged(
        file: &File,
        before: ObjectSnapshot,
        expected_bytes: u64,
        expected_digest: &str,
        label: &str,
    ) -> Result<(), String> {
        let after = snapshot(file).map_err(|error| error.to_string())?;
        if after != before {
            return Err(format!(
                "{label} object metadata changed during consumption"
            ));
        }
        let digest = hash_open_file(file, expected_bytes).map_err(|error| error.to_string())?;
        if digest != expected_digest {
            return Err(format!("{label} object digest changed during consumption"));
        }
        Ok(())
    }

    fn read_exact_at(file: &File, mut output: &mut [u8], mut offset: u64) -> std::io::Result<()> {
        while !output.is_empty() {
            match file.read_at(output, offset) {
                Ok(0) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "inherited object ended early",
                    ))
                }
                Ok(read) => {
                    offset += read as u64;
                    output = &mut output[read..];
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn read_pcm_window(
        file: &File,
        start_sample: u64,
        sample_count: u64,
    ) -> Result<Vec<f32>, JobError> {
        let byte_count = sample_count
            .checked_mul(2)
            .and_then(|bytes| usize::try_from(bytes).ok())
            .ok_or_else(|| JobError::PcmIdentity("chunk byte count overflow".into()))?;
        let byte_offset = start_sample
            .checked_mul(2)
            .ok_or_else(|| JobError::PcmIdentity("chunk byte offset overflow".into()))?;
        let mut bytes = vec![0_u8; byte_count];
        read_exact_at(file, &mut bytes, byte_offset)?;
        let mut samples = Vec::with_capacity(sample_count as usize);
        for pair in bytes.chunks_exact(2) {
            samples.push(f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0);
        }
        Ok(samples)
    }

    fn load_native_model(fd: RawFd, expected_bytes: u64) -> Result<NativeModel, JobError> {
        let mut pointer = std::ptr::null_mut();
        let mut error = [0 as c_char; ERROR_CAPACITY];
        // SAFETY: pointers are valid for the call and the shim does not retain the error buffer.
        let status = unsafe {
            rf_parakeet_model_load_fd(
                fd,
                expected_bytes,
                &mut pointer,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if status != 0 {
            return Err(JobError::ModelLoad(error_text(&error)));
        }
        NonNull::new(pointer)
            .map(NativeModel)
            .ok_or_else(|| JobError::ModelLoad("native loader returned null success".into()))
    }

    fn infer_chunk(
        model: &NativeModel,
        samples: &[f32],
        threads: i32,
        qualification_phase_fd: i32,
    ) -> Result<Vec<NativeToken>, JobError> {
        let sample_count = i32::try_from(samples.len())
            .map_err(|_| JobError::Inference("chunk does not fit native count".into()))?;
        let mut error = [0 as c_char; ERROR_CAPACITY];
        // SAFETY: model and sample pointers remain valid for the synchronous call.
        let status = unsafe {
            rf_parakeet_run_chunk(
                model.0.as_ptr(),
                samples.as_ptr(),
                sample_count,
                threads,
                qualification_phase_fd,
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if status == RF_PARAKEET_RESOURCE_LIMIT {
            return Err(JobError::ResourceLimit(error_text(&error)));
        }
        if status != 0 {
            return Err(JobError::Inference(error_text(&error)));
        }
        // SAFETY: model remains live and owns the immutable snapshot until the next chunk call.
        let count = unsafe { rf_parakeet_token_count(model.0.as_ptr()) };
        if count > MAX_NATIVE_TOKENS_PER_CHUNK {
            return Err(JobError::ResourceLimit(
                "native token count exceeded the chunk bound".into(),
            ));
        }
        let mut output = Vec::with_capacity(count);
        for index in 0..count {
            let mut token = RfParakeetToken::default();
            let mut token_error = [0 as c_char; ERROR_CAPACITY];
            // SAFETY: output pointer is valid and index is below the just-observed count.
            let status = unsafe {
                rf_parakeet_token_at(
                    model.0.as_ptr(),
                    index,
                    &mut token,
                    token_error.as_mut_ptr(),
                    token_error.len(),
                )
            };
            if status != 0 || token.piece_length as usize >= token.piece.len() {
                return Err(JobError::Inference(if status == 0 {
                    "native token piece length is invalid".into()
                } else {
                    error_text(&token_error)
                }));
            }
            let piece_bytes = token.piece[..token.piece_length as usize]
                .iter()
                .map(|value| *value as u8)
                .collect::<Vec<_>>();
            let piece = String::from_utf8(piece_bytes)
                .map_err(|_| JobError::Inference("native token piece is not UTF-8".into()))?;
            output.push(NativeToken {
                id: token.id,
                piece,
                is_word_start: token.is_word_start == 1,
                t0: token.t0,
                t1: token.t1,
                probability: token.probability,
            });
        }
        Ok(output)
    }

    #[cfg(feature = "native-transcription-diagnostics")]
    fn write_seam_diagnostic(
        run_id: &str,
        sample_count: u64,
        subsampling_factor: i32,
        native_chunks: &[Vec<NativeToken>],
        candidates: &[ChunkCandidate],
        error: &ChunkingError,
    ) -> std::io::Result<()> {
        const MAX_TRACE_BYTES: usize = 256 * 1024;
        const MAX_TOKENS_PER_SIDE: usize = 200;
        if run_id != "native-qualification"
            || std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() != Ok("1")
        {
            return Ok(());
        }
        let leaf = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_RUN")
            .map_err(|_| std::io::Error::other("qualification run leaf is missing"))?;
        if leaf.len() > 96
            || !leaf.starts_with("run-")
            || !leaf
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(std::io::Error::other("qualification run leaf is invalid"));
        }
        let repository = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .ok_or_else(|| std::io::Error::other("manifest directory has no repository parent"))?;
        let directory = repository
            .join(".workspace")
            .join("b4-seam-diagnostic")
            .join(&leaf);
        let metadata = std::fs::symlink_metadata(&directory)?;
        if !metadata.file_type().is_dir() || metadata.file_type().is_symlink() {
            return Err(std::io::Error::other(
                "qualification diagnostic directory is not a real directory",
            ));
        }

        let ChunkingError::AmbiguousSeam {
            left,
            right,
            reason,
        } = error
        else {
            return Ok(());
        };
        let left_position = candidates
            .iter()
            .position(|candidate| candidate.plan.index == *left)
            .ok_or_else(|| std::io::Error::other("left seam candidate is missing"))?;
        let right_position = candidates
            .iter()
            .position(|candidate| candidate.plan.index == *right)
            .ok_or_else(|| std::io::Error::other("right seam candidate is missing"))?;
        let left_candidate = &candidates[left_position];
        let right_candidate = &candidates[right_position];
        let diagnostic = diagnose_seam_matches(left_candidate, right_candidate)
            .map_err(|value| std::io::Error::other(value.to_string()))?;
        let quantum_samples = u64::try_from(subsampling_factor)
            .ok()
            .and_then(|factor| factor.checked_mul(super::protocol::HOP_SAMPLES));

        let make_trace = |token_limit: usize, size_reduced: bool| {
            let first_failure = diagnostic.first_failure.as_ref().map(|failure| {
                serde_json::json!({
                    "side": failure.side,
                    "tokenIndex": failure.token_index,
                    "candidateIndices": failure.candidate_indices,
                    "candidateCount": failure.candidate_indices.len(),
                    "reciprocalCandidateCounts": failure.reciprocal_candidate_counts,
                    "reason": failure.reason,
                })
            });
            serde_json::json!({
                "schemaVersion": 1,
                "qualificationOnly": true,
                "runId": run_id,
                "pcmSampleCount": sample_count.to_string(),
                "nativeModel": {
                    "subsamplingFactor": subsampling_factor,
                    "tokenTimestampUnitSamples": super::protocol::HOP_SAMPLES,
                    "tokenGridQuantumSamples": quantum_samples,
                },
                "policy": {
                    "id": super::protocol::CHUNK_POLICY_ID,
                    "maxChunkSamples": super::protocol::MAX_CHUNK_SAMPLES.to_string(),
                    "contextSamples": super::protocol::CHUNK_CONTEXT_SAMPLES.to_string(),
                    "ownedSamples": super::protocol::CHUNK_OWNED_SAMPLES.to_string(),
                    "version": super::protocol::CHUNK_POLICY_VERSION,
                    "tokenGridQuantumSamples": super::protocol::TOKEN_GRID_QUANTUM_SAMPLES.to_string(),
                    "supportedSubsamplingFactor": super::protocol::SUPPORTED_SUBSAMPLING_FACTOR,
                    "ownership": "whole-word-left-prefix-right-suffix",
                    "diagnosticTokenGuardSamplesEachSide": "16000",
                    "diagnosticTokenGraphIsAcceptancePolicy": false,
                },
                "seam": {
                    "leftChunkIndex": left,
                    "rightChunkIndex": right,
                    "boundary": diagnostic.boundary.to_string(),
                    "guardStart": diagnostic.guard_start.to_string(),
                    "guardEnd": diagnostic.guard_end.to_string(),
                    "requiredLeftIndices": diagnostic.required_left,
                    "requiredRightIndices": diagnostic.required_right,
                    "terminalReason": reason,
                    "firstFailure": first_failure,
                },
                "left": diagnostic_chunk_json(
                    "left",
                    &native_chunks[left_position],
                    left_candidate,
                    &diagnostic.left_matches,
                    quantum_samples,
                    token_limit,
                ),
                "right": diagnostic_chunk_json(
                    "right",
                    &native_chunks[right_position],
                    right_candidate,
                    &diagnostic.right_matches,
                    quantum_samples,
                    token_limit,
                ),
                "traceBounds": {
                    "maximumTokensPerSide": MAX_TOKENS_PER_SIDE,
                    "maximumSerializedBytes": MAX_TRACE_BYTES,
                    "sizeReduced": size_reduced,
                },
            })
        };

        let mut bytes = serde_json::to_vec_pretty(&make_trace(MAX_TOKENS_PER_SIDE, false))
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        if bytes.len() > MAX_TRACE_BYTES {
            bytes = serde_json::to_vec_pretty(&make_trace(64, true))
                .map_err(|error| std::io::Error::other(error.to_string()))?;
        }
        if bytes.len() > MAX_TRACE_BYTES {
            return Err(std::io::Error::other(
                "bounded qualification seam trace still exceeds 256 KiB",
            ));
        }
        bytes.push(b'\n');
        let trace_path = directory.join("seam-trace.json");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(trace_path)?;
        file.write_all(&bytes)?;
        file.sync_all()
    }

    #[cfg(feature = "native-transcription-diagnostics")]
    fn diagnostic_chunk_json(
        side: &str,
        native: &[NativeToken],
        candidate: &ChunkCandidate,
        matches: &[Vec<usize>],
        quantum_samples: Option<u64>,
        token_limit: usize,
    ) -> serde_json::Value {
        let retained = native.len().min(token_limit).min(candidate.tokens.len());
        let tokens = (0..retained)
            .map(|index| {
                let raw = &native[index];
                let absolute = &candidate.tokens[index];
                serde_json::json!({
                    "index": index,
                    "id": raw.id,
                    "piece": raw.piece,
                    "wordStart": raw.is_word_start,
                    "localT0": raw.t0,
                    "localT1": raw.t1,
                    "uncalibratedProbability": raw.probability,
                    "absoluteStartSample": absolute.start_sample.to_string(),
                    "absoluteEndSample": absolute.end_sample.to_string(),
                    "zeroWidth": absolute.start_sample == absolute.end_sample,
                    "startGridResidue": quantum_samples.map(|quantum| absolute.start_sample % quantum),
                    "candidateIndices": matches.get(index).cloned().unwrap_or_default(),
                    "candidateCount": matches.get(index).map_or(0, Vec::len),
                })
            })
            .collect::<Vec<_>>();
        let words = candidate
            .words
            .iter()
            .take(200)
            .enumerate()
            .map(|(index, word)| {
                let midpoint = word.start_sample
                    + word.end_sample.saturating_sub(word.start_sample) / 2;
                serde_json::json!({
                    "index": index,
                    "text": word.text,
                    "startSample": word.start_sample.to_string(),
                    "endSample": word.end_sample.to_string(),
                    "midpointSample": midpoint.to_string(),
                    "owned": midpoint >= candidate.plan.core_start && midpoint < candidate.plan.core_end,
                    "tokenIds": word.tokens.iter().take(64).map(|token| token.id).collect::<Vec<_>>(),
                    "tokenIdsClipped": word.tokens.len() > 64,
                    "uncalibratedMeanTokenProbability": word.confidence,
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "side": side,
            "plan": {
                "index": candidate.plan.index,
                "windowStart": candidate.plan.window_start.to_string(),
                "windowEnd": candidate.plan.window_end.to_string(),
                "coreStart": candidate.plan.core_start.to_string(),
                "coreEnd": candidate.plan.core_end.to_string(),
                "windowStartGridResidue": quantum_samples.map(|quantum| candidate.plan.window_start % quantum),
                "coreStartGridResidue": quantum_samples.map(|quantum| candidate.plan.core_start % quantum),
            },
            "rawTokens": {
                "total": native.len(),
                "retained": retained,
                "clipped": native.len() > retained,
                "tokens": tokens,
            },
            "groupedWords": {
                "total": candidate.words.len(),
                "retained": words.len(),
                "clipped": candidate.words.len() > words.len(),
                "words": words,
            },
        })
    }

    fn qualification_phase_fd(run_id: &str) -> i32 {
        if run_id == "native-qualification"
            && std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() == Ok("1")
        {
            return std::env::var("RETAKEFORGE_ASR_QUALIFICATION_PHASE_FD")
                .ok()
                .and_then(|value| value.parse::<i32>().ok())
                .filter(|fd| *fd >= 3)
                .unwrap_or(-1);
        }
        -1
    }

    fn inference_threads() -> i32 {
        std::env::var("RETAKEFORGE_ASR_THREADS")
            .ok()
            .and_then(|value| value.parse::<i32>().ok())
            .filter(|value| (1..=4).contains(value))
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|count| count.get().min(4) as i32)
                    .unwrap_or(1)
            })
    }

    fn error_text(buffer: &[c_char]) -> String {
        let bytes = buffer
            .iter()
            .take_while(|value| **value != 0)
            .map(|value| *value as u8)
            .collect::<Vec<_>>();
        bounded_message(&String::from_utf8_lossy(&bytes), 2048)
    }

    fn bounded_message(message: &str, max_bytes: usize) -> String {
        if message.len() <= max_bytes {
            return message.to_string();
        }
        let mut end = max_bytes;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message[..end].to_string()
    }

    #[cfg(test)]
    mod tests {
        use super::rf_parakeet_log_capture_contract_test;

        #[test]
        fn pinned_native_log_capture_contract_is_strict_and_bounded() {
            // SAFETY: the model-free shim self-test owns all of its local buffers.
            assert_eq!(unsafe { rf_parakeet_log_capture_contract_test() }, 0);
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn main() {
    std::process::exit(linux::main());
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
fn main() {
    eprintln!("retakeforge-asr is unsupported on this target");
    std::process::exit(2);
}
