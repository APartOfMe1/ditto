// Plain-C wrapper around whisper.cpp so the Rust side needs no struct layouts.
#include <string.h>
#include "whisper.h"

static void quiet_log(enum ggml_log_level level, const char *text, void *user) {
    (void)level; (void)text; (void)user;
}

void *ditto_whisper_load(const char *path) {
    whisper_log_set(quiet_log, NULL);
    struct whisper_context_params cp = whisper_context_default_params();
    cp.use_gpu = false;
    return whisper_init_from_file_with_params(path, cp);
}

void ditto_whisper_free(void *ctx) {
    if (ctx) whisper_free((struct whisper_context *)ctx);
}

// Transcribes 16 kHz mono audio into `out` (UTF-8). Returns the text length,
// or -1 on failure. `prompt` (may be NULL) biases the vocabulary.
int ditto_whisper_transcribe(void *ctx, const float *pcm, int n, int threads, const char *lang, const char *prompt, char *out, int out_len) {
    struct whisper_context *c = (struct whisper_context *)ctx;
    struct whisper_full_params p = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    p.n_threads = threads;
    p.print_progress = false;
    p.print_realtime = false;
    p.print_timestamps = false;
    p.print_special = false;
    p.translate = false;
    p.language = lang;
    p.single_segment = true;
    p.no_context = true;
    p.no_timestamps = true;
    p.suppress_blank = true;
    p.initial_prompt = prompt;
    if (whisper_full(c, p, pcm, n) != 0) return -1;
    int len = 0;
    out[0] = 0;
    int segs = whisper_full_n_segments(c);
    for (int i = 0; i < segs; i++) {
        const char *t = whisper_full_get_segment_text(c, i);
        int tl = (int)strlen(t);
        if (len + tl >= out_len) tl = out_len - len - 1;
        if (tl <= 0) break;
        memcpy(out + len, t, tl);
        len += tl;
        out[len] = 0;
    }
    return len;
}
