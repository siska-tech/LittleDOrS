#ifndef LITTLE_DORS_IME_H
#define LITTLE_DORS_IME_H
#include "text.h"

enum {
    LD_IME_STATUS = 3,
    LD_IME_ENGINE_CAPS,
    LD_IME_OPEN,
    LD_IME_SUBMIT,
    LD_IME_POLL,
    LD_IME_ACK,
    LD_IME_CANCEL,
    LD_IME_CLOSE,
    LD_IME_CANDIDATE_POSITION,
    LD_IME_EXTENSION_CAPS = 0x20,
    LD_IME_EXTENSION_ACTION = 0x21,
    LD_IME_EXTENSION_RANGE = 0x22,
    LD_IME_SESSION_BYTES = 12,
    LD_IME_ACTION_BYTES = 20,
    LD_IME_FOREGROUND = 0x00150010u
};
enum {
    LD_IME_KANJI_PANEL = 1, LD_IME_NEXT_CLAUSE, LD_IME_WIDEN_CLAUSE,
    LD_IME_COMMIT_PREFIX, LD_IME_WHOLE_EXACT, LD_IME_CLAUSE_EXACT,
    LD_IME_NARROW_CLAUSE, LD_IME_PREVIOUS_CLAUSE
};
enum {
    LD_IME_HAS_KANJI_PANEL = 1, LD_IME_HAS_CLAUSE_EDIT = 2,
    LD_IME_HAS_COMMIT_PREFIX = 4, LD_IME_HAS_EXACT_LIST = 8,
    LD_IME_HAS_CANDIDATE_RANGE = 16
};
enum {
    LD_IME_INSERT = 1, LD_IME_BACKSPACE = 2, LD_IME_CONVERT = 6, LD_IME_PREVIOUS,
    LD_IME_ACCEPT, LD_IME_ESCAPE, LD_IME_KATAKANA, LD_IME_KANA, LD_IME_LITERAL_NEXT
};

static inline void ld_ime_bind(uint8_t out[LD_IME_SESSION_BYTES],
                               uint32_t focus, uint32_t generation, uint32_t session) {
    ld_text_put32(out, focus);
    ld_text_put32(out + 4, generation);
    ld_text_put32(out + 8, session);
}

static inline void ld_ime_action(uint8_t out[LD_IME_ACTION_BYTES], uint8_t action,
                                 uint8_t shift, uint32_t scalar) {
    out[12] = action;
    out[13] = shift;
    out[14] = 0;
    out[15] = 0;
    ld_text_put32(out + 16, action == LD_IME_INSERT ? scalar : 0);
}

/* The first 12 bytes already contain the binding. Sequence is the last ACK. */
static inline void ld_ime_extension(uint8_t out[LD_IME_ACTION_BYTES],
                                    uint32_t sequence, uint8_t action,
                                    uint8_t start, uint8_t count) {
    ld_text_put32(out + 12, sequence);
    out[16] = 1;
    out[17] = action;
    out[18] = start;
    out[19] = count;
}
#endif
