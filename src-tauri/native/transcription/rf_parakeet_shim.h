#ifndef RETAKEFORGE_PARAKEET_SHIM_H
#define RETAKEFORGE_PARAKEET_SHIM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct rf_parakeet_model rf_parakeet_model;

enum rf_parakeet_status {
    RF_PARAKEET_OK = 0,
    RF_PARAKEET_INVALID_ARGUMENT = 1,
    RF_PARAKEET_IO_ERROR = 2,
    RF_PARAKEET_MODEL_ERROR = 3,
    RF_PARAKEET_INFERENCE_ERROR = 4,
    RF_PARAKEET_TOKEN_ERROR = 5,
    RF_PARAKEET_EXCEPTION = 6,
    RF_PARAKEET_RESOURCE_LIMIT = 7
};

enum { RF_PARAKEET_TOKEN_PIECE_CAPACITY = 256 };

typedef struct rf_parakeet_token {
    int32_t id;
    int64_t t0;
    int64_t t1;
    float probability;
    uint8_t is_word_start;
    uint32_t piece_length;
    char piece[RF_PARAKEET_TOKEN_PIECE_CAPACITY];
} rf_parakeet_token;

/// Load through the already-open descriptor. The loader uses pread and never opens or resolves a
/// path. The caller retains descriptor ownership and must keep it open until this function returns.
int rf_parakeet_model_load_fd(
    int fd,
    uint64_t expected_bytes,
    rf_parakeet_model ** out_model,
    char * error,
    size_t error_capacity);

void rf_parakeet_model_free(rf_parakeet_model * model);

int rf_parakeet_model_audio_context(const rf_parakeet_model * model);

/// Return exact pinned-format model hparams captured during native model loading.
int rf_parakeet_model_subsampling_factor(const rf_parakeet_model * model);
int rf_parakeet_model_max_tokens_per_timestep(const rf_parakeet_model * model);

/// Conservative accepted-token bound for one fresh chunk state: n_audio_ctx * n_max_tokens.
size_t rf_parakeet_model_max_tokens_per_chunk(const rf_parakeet_model * model);

/// Run exactly one bounded chunk in a fresh native state and replace the model-owned token snapshot.
/// `qualification_phase_fd` is -1 in production. A diagnostics-only test may pass an inherited
/// descriptor which receives one byte immediately before native encoder execution begins.
int rf_parakeet_run_chunk(
    rf_parakeet_model * model,
    const float * samples,
    int sample_count,
    int thread_count,
    int qualification_phase_fd,
    char * error,
    size_t error_capacity);

size_t rf_parakeet_token_count(const rf_parakeet_model * model);

int rf_parakeet_token_at(
    const rf_parakeet_model * model,
    size_t index,
    rf_parakeet_token * out_token,
    char * error,
    size_t error_capacity);

/// Model-free self-test for strict pinned hparam parsing and bounded WARN/ERROR continuation capture.
int rf_parakeet_log_capture_contract_test(void);

#ifdef __cplusplus
}
#endif

#endif
