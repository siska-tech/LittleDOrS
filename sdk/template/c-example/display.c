#include "display.h"
#include "littledors.h"

static uint32_t stage, generation, ticket;
static uint32_t get32(const uint8_t *p) {
    return (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
}

__attribute__((section(".text.module_entry")))
int32_t module_entry(const ld_api *api, uint32_t owner, uint32_t operation, uint32_t argument) {
    (void)argument;
    if (operation != LD_STEP) return 0;
    if (!api || api->major != 1 || api->table_bytes < sizeof(*api)) return LD_INVALID;
    uint8_t req[LD_DISPLAY_HEADER + 7], reply[LD_DISPLAY_RESPONSE];
    static const uint8_t data[] = "DISPLAY";
    uint32_t op, len = LD_DISPLAY_HEADER;
    uint8_t tag = 0;
    uint16_t x = 0, width = 0, height = 0;
    uint32_t stride = 0, key = 0;
    switch (stage) {
    case 0: op = LD_DISPLAY_QUERY; break;
    case 1: op = LD_DISPLAY_ACQUIRE; break;
    case 2:
        op = LD_DISPLAY_TRANSFER; tag = LD_DISPLAY_CELL;
        x = 1; width = 7; height = 1; stride = 7; len += 7;
        for (uint32_t i = 0; i < 7; ++i) req[LD_DISPLAY_HEADER + i] = data[i];
        break;
    case 3: op = LD_DISPLAY_POLL; tag = LD_DISPLAY_TRANSFER_FENCE; key = ticket; break;
    case 4: op = LD_DISPLAY_PRESENT; x = 1; width = 7; height = 1; break;
    case 5: op = LD_DISPLAY_POLL; tag = LD_DISPLAY_PRESENT_FENCE; key = ticket; break;
    default: return LD_INVALID;
    }
    ld_display_header(req, (uint8_t)op, tag, generation, key, x, 0, width, height, stride);
    if (stage == 0) {
        if (api->dispatch(owner + 1, LD_DISPLAY_DISPATCH, req, len, reply, sizeof reply) != LD_INVALID ||
            api->dispatch(owner, LD_DISPLAY_DISPATCH, req, len - 1, reply, sizeof reply) != LD_INVALID ||
            api->dispatch(owner, LD_DISPLAY_DISPATCH, req, len, req + 1, sizeof reply) != LD_INVALID ||
            api->dispatch(owner, LD_DISPLAY_DISPATCH, req, len, (uint8_t *)data, sizeof reply) != LD_INVALID) {
            return LD_INVALID;
        }
    }
    if (api->dispatch(owner, LD_DISPLAY_DISPATCH, req, len, reply, sizeof reply)) return LD_INVALID;
    switch (stage) {
    case 0: if (reply[3] != LD_DISPLAY_CELL) return LD_INVALID; break;
    case 1:
        generation = get32(reply + 8);
        if (!generation) return LD_INVALID;
        break;
    case 2: case 4:
        ticket = get32(reply + 4);
        if (!ticket) return LD_INVALID;
        break;
    case 3: if (reply[3] != LD_DISPLAY_COMPLETE) return LD_INVALID; break;
    case 5:
        if (reply[3] == LD_DISPLAY_PENDING) return 0x100;
        if (reply[3] != LD_DISPLAY_COMPLETE) return LD_INVALID;
        {
            static const uint8_t pass[] = "Display C PASS";
            return api->dispatch(owner, LD_LOG, pass, sizeof pass - 1, 0, 0);
        }
    }
    stage++;
    return 0x100;
}
