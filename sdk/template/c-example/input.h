#ifndef LITTLE_DORS_INPUT_H
#define LITTLE_DORS_INPUT_H
#include <stdint.h>

/* Input Event 1.0. The Rust form is input.rs of the SDK.
 * Discover returns 8 bytes, acquire 4, poll 0 or 16, release 0.
 * Tokens and event fields are little endian with no native padding. */
enum {
    LD_INPUT_POLL_BYTE = 0x00130000u,
    LD_INPUT_DISCOVER, LD_INPUT_ACQUIRE, LD_INPUT_POLL, LD_INPUT_RELEASE,
    LD_INPUT_EVENT_BYTES = 16
};
enum { LD_INPUT_USB = 1, LD_INPUT_PICOCALC, LD_INPUT_KHD1 };
enum { LD_INPUT_CONNECT = 1, LD_INPUT_DISCONNECT, LD_INPUT_KEY, LD_INPUT_MODIFIERS, LD_INPUT_RESET };
enum {
    LD_INPUT_DOWN = 1, LD_INPUT_REPEAT = 2, LD_INPUT_USAGE = 4,
    LD_INPUT_NATIVE = 8, LD_INPUT_TRANSLATED = 16
};
enum {
    LD_INPUT_KIND_OFFSET = 2, LD_INPUT_SOURCE_OFFSET = 3, LD_INPUT_SOURCE_GEN_OFFSET = 4,
    LD_INPUT_FOCUS_GEN_OFFSET = 8, LD_INPUT_CODE_OFFSET = 12, LD_INPUT_MODIFIERS_OFFSET = 14,
    LD_INPUT_FLAGS_OFFSET = 15
};
#endif
