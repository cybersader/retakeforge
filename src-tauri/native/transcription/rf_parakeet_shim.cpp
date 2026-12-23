#include "rf_parakeet_shim.h"
#include "parakeet.h"

#include <algorithm>
#include <cerrno>
#include <cstring>
#include <cstdlib>
#include <exception>
#include <limits>
#include <new>
#include <string>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

namespace {

struct LoaderState {
    int fd;
    uint64_t size;
    uint64_t offset;
    bool failed;
};

static_assert(GGML_LOG_LEVEL_WARN == 3, "pinned ggml WARN level changed");
static_assert(GGML_LOG_LEVEL_ERROR == 4, "pinned ggml ERROR level changed");
static_assert(GGML_LOG_LEVEL_CONT == 5, "pinned ggml CONT level changed");

struct LogCapture {
    std::string text;
    int subsampling_factor = -1;
    int max_tokens_per_timestep = -1;
    bool retain_continuation = false;
};

struct TokenLimitState {
    size_t emitted = 0;
    size_t accepted_limit = 0;
    bool exceeded = false;
    int qualification_phase_fd = -1;
    bool phase_reported = false;
};

struct StateGuard {
    parakeet_state * state = nullptr;

    ~StateGuard() {
        if (state != nullptr) {
            parakeet_free_state(state);
        }
    }
};

void set_error(char * error, size_t capacity, const std::string & message) {
    if (error == nullptr || capacity == 0) {
        return;
    }
    const size_t count = std::min(capacity - 1, message.size());
    std::memcpy(error, message.data(), count);
    error[count] = '\0';
}

bool parse_exact_positive_hparam(const char * text, const char * prefix, int * output) {
    const size_t prefix_length = std::strlen(prefix);
    if (std::strncmp(text, prefix, prefix_length) != 0) {
        return false;
    }
    const char * digits = text + prefix_length;
    if (*digits < '1' || *digits > '9') {
        return false;
    }
    char * end = nullptr;
    errno = 0;
    const long parsed = std::strtol(digits, &end, 10);
    if (errno != 0 || parsed <= 0 || parsed > std::numeric_limits<int>::max()) {
        return false;
    }
    if (!(*end == '\0' || (*end == '\n' && end[1] == '\0'))) {
        return false;
    }
    *output = static_cast<int>(parsed);
    return true;
}

void append_bounded_diagnostic(LogCapture * capture, const char * text) {
    constexpr size_t kMaxLogBytes = 4096;
    if (capture->text.size() >= kMaxLogBytes) {
        return;
    }
    const size_t available = kMaxLogBytes - capture->text.size();
    capture->text.append(text, std::min(available, std::strlen(text)));
}

void capture_log(enum ggml_log_level level, const char * text, void * user_data) {
    if (user_data == nullptr || text == nullptr) {
        return;
    }
    auto * capture = static_cast<LogCapture *>(user_data);

    if (level == GGML_LOG_LEVEL_INFO) {
        constexpr const char * kSubsamplingPrefix =
            "parakeet_model_load: subsampling_factor     = ";
        constexpr const char * kMaxTokensPrefix =
            "parakeet_model_load: n_max_tokens           = ";
        int parsed = -1;
        if (parse_exact_positive_hparam(text, kSubsamplingPrefix, &parsed)) {
            capture->subsampling_factor = parsed;
        } else if (parse_exact_positive_hparam(text, kMaxTokensPrefix, &parsed)) {
            capture->max_tokens_per_timestep = parsed;
        }
    }

    const bool starts_diagnostic =
        level == GGML_LOG_LEVEL_WARN || level == GGML_LOG_LEVEL_ERROR;
    const bool continues_diagnostic =
        level == GGML_LOG_LEVEL_CONT && capture->retain_continuation;
    if (starts_diagnostic || continues_diagnostic) {
        append_bounded_diagnostic(capture, text);
    }
    if (level != GGML_LOG_LEVEL_CONT) {
        capture->retain_continuation = starts_diagnostic;
    }
}

void quiet_log(enum ggml_log_level, const char *, void *) {
}

void observe_token(
    parakeet_context *,
    parakeet_state *,
    const parakeet_token_data *,
    void * user_data) {
    auto * limit = static_cast<TokenLimitState *>(user_data);
    if (limit == nullptr) {
        return;
    }
    ++limit->emitted;
    if (limit->emitted > limit->accepted_limit) {
        limit->exceeded = true;
    }
}

bool observe_encoder_begin(parakeet_context *, parakeet_state *, void * user_data) {
    auto * limit = static_cast<TokenLimitState *>(user_data);
    if (limit == nullptr || limit->qualification_phase_fd < 0 || limit->phase_reported) {
        return true;
    }
    const uint8_t marker = 1;
    ssize_t written;
    do {
        written = ::write(limit->qualification_phase_fd, &marker, sizeof(marker));
    } while (written < 0 && errno == EINTR);
    limit->phase_reported = written == static_cast<ssize_t>(sizeof(marker));
    return true;
}

bool abort_at_token_limit(void * user_data) {
    const auto * limit = static_cast<const TokenLimitState *>(user_data);
    return limit != nullptr && limit->exceeded;
}

size_t loader_read(void * opaque, void * output, size_t requested) {
    auto * loader = static_cast<LoaderState *>(opaque);
    if (loader == nullptr || output == nullptr || loader->failed) {
        return 0;
    }
    if (loader->offset > loader->size) {
        loader->failed = true;
        return 0;
    }
    const uint64_t remaining = loader->size - loader->offset;
    const size_t wanted = static_cast<size_t>(std::min<uint64_t>(remaining, requested));
    size_t completed = 0;
    while (completed < wanted) {
        const uint64_t absolute = loader->offset + completed;
        if (absolute > static_cast<uint64_t>(std::numeric_limits<off_t>::max())) {
            loader->failed = true;
            return completed;
        }
        const ssize_t result = ::pread(
            loader->fd,
            static_cast<char *>(output) + completed,
            wanted - completed,
            static_cast<off_t>(absolute));
        if (result > 0) {
            completed += static_cast<size_t>(result);
            continue;
        }
        if (result < 0 && errno == EINTR) {
            continue;
        }
        loader->failed = true;
        return completed;
    }
    loader->offset += completed;
    return completed;
}

bool loader_eof(void * opaque) {
    auto * loader = static_cast<LoaderState *>(opaque);
    return loader == nullptr || loader->failed || loader->offset >= loader->size;
}

void loader_close(void *) {
    // The Rust sidecar owns the inherited descriptor. Native model loading never closes it.
}

} // namespace

struct rf_parakeet_model {
    parakeet_context * context = nullptr;
    int subsampling_factor = -1;
    int max_tokens_per_timestep = -1;
    size_t max_tokens_per_chunk = 0;
    std::vector<rf_parakeet_token> tokens;
};

extern "C" int rf_parakeet_model_load_fd(
    int fd,
    uint64_t expected_bytes,
    rf_parakeet_model ** out_model,
    char * error,
    size_t error_capacity) {
    if (out_model != nullptr) {
        *out_model = nullptr;
    }
    if (fd < 0 || expected_bytes == 0 || out_model == nullptr) {
        set_error(error, error_capacity, "invalid model loader arguments");
        return RF_PARAKEET_INVALID_ARGUMENT;
    }

    try {
        struct stat metadata {};
        if (::fstat(fd, &metadata) != 0 || !S_ISREG(metadata.st_mode)) {
            set_error(error, error_capacity, "model descriptor is not a regular file");
            return RF_PARAKEET_IO_ERROR;
        }
        if (metadata.st_size < 0 || static_cast<uint64_t>(metadata.st_size) != expected_bytes) {
            set_error(error, error_capacity, "model descriptor length differs from the pin");
            return RF_PARAKEET_MODEL_ERROR;
        }

        LoaderState loader_state {fd, expected_bytes, 0, false};
        parakeet_model_loader loader {};
        loader.context = &loader_state;
        loader.read = loader_read;
        loader.eof = loader_eof;
        loader.close = loader_close;

        auto * model = new (std::nothrow) rf_parakeet_model();
        if (model == nullptr) {
            set_error(error, error_capacity, "model wrapper allocation failed");
            return RF_PARAKEET_MODEL_ERROR;
        }

        LogCapture logs;
        parakeet_log_set(capture_log, &logs);
        parakeet_context_params params = parakeet_context_default_params();
        params.use_gpu = false;
        params.gpu_device = 0;
        model->context = parakeet_init_with_params_no_state(&loader, params);
        parakeet_log_set(quiet_log, nullptr);

        if (model->context == nullptr || loader_state.failed || loader_state.offset != expected_bytes) {
            if (model->context != nullptr) {
                parakeet_free(model->context);
            }
            delete model;
            set_error(
                error,
                error_capacity,
                logs.text.empty() ? "pinned Parakeet model load failed" : logs.text);
            return RF_PARAKEET_MODEL_ERROR;
        }
        model->subsampling_factor = logs.subsampling_factor;
        model->max_tokens_per_timestep = logs.max_tokens_per_timestep;
        const int audio_context = parakeet_model_n_audio_ctx(model->context);
        if (model->subsampling_factor <= 0 || model->max_tokens_per_timestep <= 0 ||
            audio_context <= 0 ||
            static_cast<size_t>(audio_context) >
                std::numeric_limits<size_t>::max() /
                    static_cast<size_t>(model->max_tokens_per_timestep)) {
            parakeet_free(model->context);
            delete model;
            set_error(error, error_capacity, "pinned model hparam log contract was missing or invalid");
            return RF_PARAKEET_MODEL_ERROR;
        }
        model->max_tokens_per_chunk =
            static_cast<size_t>(audio_context) *
            static_cast<size_t>(model->max_tokens_per_timestep);
        *out_model = model;
        return RF_PARAKEET_OK;
    } catch (const std::exception & exception) {
        parakeet_log_set(quiet_log, nullptr);
        set_error(error, error_capacity, exception.what());
        return RF_PARAKEET_EXCEPTION;
    } catch (...) {
        parakeet_log_set(quiet_log, nullptr);
        set_error(error, error_capacity, "unknown exception while loading Parakeet model");
        return RF_PARAKEET_EXCEPTION;
    }
}

extern "C" void rf_parakeet_model_free(rf_parakeet_model * model) {
    if (model == nullptr) {
        return;
    }
    if (model->context != nullptr) {
        parakeet_free(model->context);
    }
    delete model;
}

extern "C" int rf_parakeet_model_audio_context(const rf_parakeet_model * model) {
    if (model == nullptr || model->context == nullptr) {
        return -1;
    }
    return parakeet_model_n_audio_ctx(model->context);
}

extern "C" int rf_parakeet_model_subsampling_factor(const rf_parakeet_model * model) {
    return model == nullptr ? -1 : model->subsampling_factor;
}

extern "C" int rf_parakeet_model_max_tokens_per_timestep(const rf_parakeet_model * model) {
    return model == nullptr ? -1 : model->max_tokens_per_timestep;
}

extern "C" size_t rf_parakeet_model_max_tokens_per_chunk(const rf_parakeet_model * model) {
    return model == nullptr ? 0 : model->max_tokens_per_chunk;
}

extern "C" int rf_parakeet_run_chunk(
    rf_parakeet_model * model,
    const float * samples,
    int sample_count,
    int thread_count,
    int qualification_phase_fd,
    char * error,
    size_t error_capacity) {
    if (model == nullptr || model->context == nullptr || samples == nullptr ||
        sample_count <= 0 || thread_count < 1 || thread_count > 4 ||
        model->max_tokens_per_chunk == 0) {
        set_error(error, error_capacity, "invalid chunk inference arguments");
        return RF_PARAKEET_INVALID_ARGUMENT;
    }

    try {
        model->tokens.clear();
        // The pinned API supports independent state allocation over one immutable model context.
        // A fresh state per chunk prevents parakeet_chunk's result_all history from accumulating
        // across a long job while preserving no_context=true semantics.
        StateGuard chunk;
        chunk.state = parakeet_init_state(model->context);
        if (chunk.state == nullptr) {
            set_error(error, error_capacity, "fresh Parakeet chunk state allocation failed");
            return RF_PARAKEET_MODEL_ERROR;
        }

        TokenLimitState limit;
        limit.accepted_limit = model->max_tokens_per_chunk;
        limit.qualification_phase_fd = qualification_phase_fd;

        parakeet_full_params params = parakeet_full_default_params(PARAKEET_SAMPLING_GREEDY);
        params.n_threads = thread_count;
        params.no_context = true;
        params.audio_ctx = 0;
        params.new_segment_callback = nullptr;
        params.new_token_callback = observe_token;
        params.new_token_callback_user_data = &limit;
        params.progress_callback = nullptr;
        params.encoder_begin_callback = observe_encoder_begin;
        params.encoder_begin_callback_user_data = &limit;
        params.abort_callback = abort_at_token_limit;
        params.abort_callback_user_data = &limit;

        const int result = parakeet_chunk(
            model->context,
            chunk.state,
            params,
            samples,
            sample_count);
        if (limit.exceeded) {
            set_error(
                error,
                error_capacity,
                "native token generation exceeded the derived per-chunk limit of " +
                    std::to_string(model->max_tokens_per_chunk));
            return RF_PARAKEET_RESOURCE_LIMIT;
        }
        if (result != 0) {
            set_error(error, error_capacity, "parakeet_chunk returned " + std::to_string(result));
            return RF_PARAKEET_INFERENCE_ERROR;
        }

        const int segments = parakeet_full_n_segments_from_state(chunk.state);
        if (segments < 0 || segments > 1) {
            set_error(error, error_capacity, "fresh chunk state produced an invalid segment count");
            return RF_PARAKEET_RESOURCE_LIMIT;
        }
        size_t accumulated_tokens = 0;
        for (int segment = 0; segment < segments; ++segment) {
            const int count = parakeet_full_n_tokens_from_state(chunk.state, segment);
            if (count < 0) {
                set_error(error, error_capacity, "negative token count");
                return RF_PARAKEET_TOKEN_ERROR;
            }
            const size_t token_count = static_cast<size_t>(count);
            if (token_count > model->max_tokens_per_chunk - accumulated_tokens) {
                set_error(error, error_capacity, "native segment token count exceeded the derived limit");
                return RF_PARAKEET_RESOURCE_LIMIT;
            }
            accumulated_tokens += token_count;
            for (int index = 0; index < count; ++index) {
                const parakeet_token_data data =
                    parakeet_full_get_token_data_from_state(chunk.state, segment, index);
                const char * piece = parakeet_full_get_token_text_from_state(
                    model->context,
                    chunk.state,
                    segment,
                    index);
                if (piece == nullptr) {
                    set_error(error, error_capacity, "null token piece");
                    return RF_PARAKEET_TOKEN_ERROR;
                }
                const size_t length = std::strlen(piece);
                if (length >= RF_PARAKEET_TOKEN_PIECE_CAPACITY) {
                    set_error(error, error_capacity, "token piece exceeds fixed FFI capacity");
                    return RF_PARAKEET_TOKEN_ERROR;
                }
                rf_parakeet_token token {};
                token.id = data.id;
                token.t0 = data.t0;
                token.t1 = data.t1;
                token.probability = data.p;
                token.is_word_start = data.is_word_start ? 1 : 0;
                token.piece_length = static_cast<uint32_t>(length);
                std::memcpy(token.piece, piece, length);
                token.piece[length] = '\0';
                model->tokens.push_back(token);
            }
        }
        if (limit.emitted != accumulated_tokens) {
            set_error(error, error_capacity, "native token callback count differed from retained result");
            return RF_PARAKEET_TOKEN_ERROR;
        }
        return RF_PARAKEET_OK;
    } catch (const std::exception & exception) {
        set_error(error, error_capacity, exception.what());
        return RF_PARAKEET_EXCEPTION;
    } catch (...) {
        set_error(error, error_capacity, "unknown exception during Parakeet inference");
        return RF_PARAKEET_EXCEPTION;
    }
}

extern "C" size_t rf_parakeet_token_count(const rf_parakeet_model * model) {
    return model == nullptr ? 0 : model->tokens.size();
}

extern "C" int rf_parakeet_token_at(
    const rf_parakeet_model * model,
    size_t index,
    rf_parakeet_token * out_token,
    char * error,
    size_t error_capacity) {
    if (model == nullptr || out_token == nullptr || index >= model->tokens.size()) {
        set_error(error, error_capacity, "token index is outside the chunk result");
        return RF_PARAKEET_INVALID_ARGUMENT;
    }
    *out_token = model->tokens[index];
    return RF_PARAKEET_OK;
}

extern "C" int rf_parakeet_log_capture_contract_test(void) {
    LogCapture capture;

    capture_log(
        GGML_LOG_LEVEL_INFO,
        "parakeet_model_load: subsampling_factor     = 8\n",
        &capture);
    capture_log(
        GGML_LOG_LEVEL_INFO,
        "parakeet_model_load: n_max_tokens           = 10\n",
        &capture);
    if (capture.subsampling_factor != 8 || capture.max_tokens_per_timestep != 10 ||
        !capture.text.empty()) {
        return 1;
    }

    // Similar-looking records, zeroes, trailing data, and non-INFO records must not alter hparams.
    capture_log(
        GGML_LOG_LEVEL_INFO,
        "prefix parakeet_model_load: subsampling_factor     = 16\n",
        &capture);
    capture_log(
        GGML_LOG_LEVEL_INFO,
        "parakeet_model_load: subsampling_factor     = 0\n",
        &capture);
    capture_log(
        GGML_LOG_LEVEL_INFO,
        "parakeet_model_load: n_max_tokens           = 11 trailing\n",
        &capture);
    capture_log(
        GGML_LOG_LEVEL_WARN,
        "parakeet_model_load: n_max_tokens           = 12\n",
        &capture);
    if (capture.subsampling_factor != 8 || capture.max_tokens_per_timestep != 10) {
        return 2;
    }

    // Only WARN/ERROR records and their CONT fragments enter bounded diagnostics.
    capture_log(GGML_LOG_LEVEL_CONT, "warn-cont\n", &capture);
    capture_log(GGML_LOG_LEVEL_INFO, "routine-info\n", &capture);
    capture_log(GGML_LOG_LEVEL_CONT, "discarded-cont\n", &capture);
    capture_log(GGML_LOG_LEVEL_ERROR, "error-start\n", &capture);
    capture_log(GGML_LOG_LEVEL_CONT, "error-cont\n", &capture);
    if (capture.text.find("n_max_tokens           = 12") == std::string::npos ||
        capture.text.find("warn-cont") == std::string::npos ||
        capture.text.find("error-start") == std::string::npos ||
        capture.text.find("error-cont") == std::string::npos ||
        capture.text.find("routine-info") != std::string::npos ||
        capture.text.find("discarded-cont") != std::string::npos) {
        return 3;
    }

    const std::string oversized(8192, 'x');
    capture_log(GGML_LOG_LEVEL_WARN, oversized.c_str(), &capture);
    capture_log(GGML_LOG_LEVEL_CONT, oversized.c_str(), &capture);
    if (capture.text.size() != 4096) {
        return 4;
    }
    return 0;
}
