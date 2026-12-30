#ifndef LITTLE_DORS_DISPLAY_H
#define LITTLE_DORS_DISPLAY_H
#include <stdint.h>
#define LD_DISPLAY_DISPATCH 0x00120000u

/* Display 1.0 application message.
 * This header describes the byte contract; transport binding is profile-specific. */
enum {
    LD_DISPLAY_QUERY, LD_DISPLAY_ACQUIRE, LD_DISPLAY_TRANSFER,
    LD_DISPLAY_PRESENT, LD_DISPLAY_POLL, LD_DISPLAY_CANCEL, LD_DISPLAY_STOP,
    LD_DISPLAY_PALETTE_QUERY, LD_DISPLAY_PALETTE_SET,
    LD_DISPLAY_HEADER = 24, LD_DISPLAY_RESPONSE = 20, LD_DISPLAY_MAX_TRANSFER = 640
};
enum {
    LD_DISPLAY_CELL = 1, LD_DISPLAY_MONO1, LD_DISPLAY_GRAY2,
    LD_DISPLAY_GRAY4, LD_DISPLAY_RGB565, LD_DISPLAY_INDEX4
};
enum { LD_DISPLAY_TRANSFER_FENCE = 1, LD_DISPLAY_PRESENT_FENCE = 2, LD_DISPLAY_PALETTE_FENCE = 3 };
enum { LD_DISPLAY_PENDING, LD_DISPLAY_COMPLETE, LD_DISPLAY_CANCELLED, LD_DISPLAY_FAILED };

static inline void ld_display_le16(uint8_t *out, uint16_t value) {
    out[0] = (uint8_t)value;
    out[1] = (uint8_t)(value >> 8);
}

static inline void ld_display_le32(uint8_t *out, uint32_t value) {
    ld_display_le16(out, (uint16_t)value);
    ld_display_le16(out + 2, (uint16_t)(value >> 16));
}

static inline void ld_display_header(uint8_t out[LD_DISPLAY_HEADER], uint8_t op,
                                     uint8_t tag, uint32_t generation, uint32_t ticket,
                                     uint16_t x, uint16_t y, uint16_t width, uint16_t height,
                                     uint32_t stride) {
    out[0] = 1;
    out[1] = 0;
    out[2] = op;
    out[3] = tag;
    ld_display_le32(out + 4, generation);
    ld_display_le32(out + 8, ticket);
    ld_display_le16(out + 12, x);
    ld_display_le16(out + 14, y);
    ld_display_le16(out + 16, width);
    ld_display_le16(out + 18, height);
    ld_display_le32(out + 20, stride);
}
#endif
