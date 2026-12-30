#ifndef LITTLE_DORS_TEXT_H
#define LITTLE_DORS_TEXT_H

#include <stddef.h>
#include <stdint.h>

/* Text ABI 1.0. The struct is a local view, never a wire representation. */
enum {
    LD_TEXT_COMMIT = 1, LD_TEXT_PREEDIT = 2, LD_TEXT_CANCEL = 3,
    LD_TEXT_HEADER = 20, LD_TEXT_FRAME = 64, LD_TEXT_MAX = 96
};

typedef struct {
    uint32_t focus, sequence;
    uint16_t total, offset, length, caret;
    uint8_t kind;
    const uint8_t *payload;
} ld_text_fragment;

static inline uint16_t ld_text_get16(const uint8_t *p) {
    return (uint16_t)(p[0] | ((uint16_t)p[1] << 8));
}

static inline uint32_t ld_text_get32(const uint8_t *p) {
    return ld_text_get16(p) | ((uint32_t)ld_text_get16(p + 2) << 16);
}

static inline void ld_text_put32(uint8_t *p, uint32_t v) {
    for (unsigned i = 0; i < 4; ++i) {
        p[i] = (uint8_t)v;
        v >>= 8;
    }
}

static inline int ld_text_valid(const ld_text_fragment *f) {
    if (!f->focus || !f->sequence || f->kind < LD_TEXT_COMMIT || f->kind > LD_TEXT_CANCEL
        || f->total > LD_TEXT_MAX || f->length > LD_TEXT_FRAME - LD_TEXT_HEADER
        || f->offset + f->length > f->total || (f->total && !f->length)
        || (f->kind == LD_TEXT_CANCEL && f->total)
        || (f->kind == LD_TEXT_PREEDIT ? f->caret > f->total : f->caret != 0)) {
        return 0;
    }
    for (size_t i = 0; i < f->length;) {
        unsigned head = f->payload[i++];
        if (head < 0x80) {
            if ((head < 0x20 && head != 9 && head != 10 && head != 13) || head == 0x7f) {
                return 0;
            }
            continue;
        }
        if (head < 0xc2 || head > 0xf4) {
            return 0;
        }
        size_t tails = head < 0xe0 ? 1 : head < 0xf0 ? 2 : 3;
        if (tails > f->length - i) {
            return 0;
        }
        unsigned low = head == 0xe0 ? 0xa0 : head == 0xf0 ? 0x90 : head == 0xc2 ? 0xa0 : 0x80;
        unsigned high = head == 0xed ? 0x9f : head == 0xf4 ? 0x8f : 0xbf;
        unsigned second = f->payload[i++];
        if (second < low || second > high) {
            return 0;
        }
        while (--tails) {
            if ((f->payload[i++] & 0xc0) != 0x80) {
                return 0;
            }
        }
    }
    return 1;
}

/* On failure return zero and leave the destination untouched. The payload and
 * output must not overlap. Caret editing boundaries require whole-record text. */
static inline size_t ld_text_write(uint8_t *out, size_t size, const ld_text_fragment *f) {
    if (size < LD_TEXT_HEADER + (size_t)f->length || !ld_text_valid(f)) {
        return 0;
    }
    out[0] = 1;
    out[1] = 0;
    out[2] = f->kind;
    out[3] = 0;
    ld_text_put32(out + 4, f->focus);
    ld_text_put32(out + 8, f->sequence);
    ld_text_put32(out + 12, f->total | ((uint32_t)f->offset << 16));
    ld_text_put32(out + 16, f->length | ((uint32_t)f->caret << 16));
    for (size_t i = 0; i < f->length; ++i) {
        out[LD_TEXT_HEADER + i] = f->payload[i];
    }
    return LD_TEXT_HEADER + (size_t)f->length;
}

static inline int ld_text_read(ld_text_fragment *out, const uint8_t *frame, size_t size) {
    if (size < LD_TEXT_HEADER || size > LD_TEXT_FRAME || frame[0] != 1 || frame[1] || frame[3]
        || ld_text_get16(frame + 16) != size - LD_TEXT_HEADER) {
        return 0;
    }
    ld_text_fragment f = {
        ld_text_get32(frame + 4), ld_text_get32(frame + 8), ld_text_get16(frame + 12),
        ld_text_get16(frame + 14), ld_text_get16(frame + 16), ld_text_get16(frame + 18),
        frame[2], frame + LD_TEXT_HEADER
    };
    if (!ld_text_valid(&f)) {
        return 0;
    }
    *out = f;
    return 1;
}
#endif
