#ifndef LITTLEDO_TERMINAL_H
#define LITTLEDO_TERMINAL_H
#include "littledors.h"

#define LD_TERMINAL_DISPATCH 0x00110000u
#define LD_TERMINAL_HEADER 16u
#define LD_TERMINAL_CAPACITY 64u
#define LD_TERMINAL_RESPONSE (LD_TERMINAL_HEADER + LD_TERMINAL_CAPACITY)

enum ld_terminal_operation {
    LD_TERMINAL_ENUMERATE, LD_TERMINAL_DESCRIBE, LD_TERMINAL_SELECT,
    LD_TERMINAL_READ, LD_TERMINAL_WRITE, LD_TERMINAL_POLL,
    LD_TERMINAL_CANCEL, LD_TERMINAL_RELEASE, LD_TERMINAL_ROUTE, LD_TERMINAL_SIZE
};

enum ld_terminal_capability {
    LD_TERMINAL_CAP_READ = 1u << 0, LD_TERMINAL_CAP_WRITE = 1u << 1,
    LD_TERMINAL_CAP_FLUSH = 1u << 2, LD_TERMINAL_CAP_ASYNC = 1u << 3,
    LD_TERMINAL_CAP_CONNECTION = 1u << 4, LD_TERMINAL_CAP_SIZE = 1u << 5,
    LD_TERMINAL_CAP_CELLS = 1u << 6, LD_TERMINAL_CAP_CURSOR = 1u << 7,
    LD_TERMINAL_CAP_NEWLINE = 1u << 8, LD_TERMINAL_CAP_CLEAR = 1u << 9,
    LD_TERMINAL_CAP_ECHO = 1u << 10, LD_TERMINAL_CAP_FLOW = 1u << 11,
    LD_TERMINAL_CAP_UTF8 = 1u << 12, LD_TERMINAL_CAP_DISCONNECT = 1u << 13
};

static inline void ld_terminal_put(uint8_t *bytes, uint32_t word)
{
    for (unsigned i = 0; i < 4; ++i) bytes[i] = (uint8_t)(word >> (8 * i));
}

static inline uint32_t ld_terminal_word(const uint8_t *bytes)
{
    return (uint32_t)bytes[0] | ((uint32_t)bytes[1] << 8)
        | ((uint32_t)bytes[2] << 16) | ((uint32_t)bytes[3] << 24);
}

static inline void ld_terminal_request(uint8_t *out, uint8_t op, uint32_t id,
                                       uint32_t generation, uint32_t argument)
{
    ld_terminal_put(out, 1u | ((uint32_t)op << 16));
    ld_terminal_put(out + 4, id);
    ld_terminal_put(out + 8, generation);
    ld_terminal_put(out + 12, argument);
}
#endif
