#include "littledors.h"

static void put32(uint8_t *bytes, uint32_t value) {
    for (unsigned i = 0; i < 4; ++i) bytes[i] = (uint8_t)(value >> (8 * i));
}

static uint32_t get32(const uint8_t *bytes) {
    uint32_t value = 0;
    for (unsigned i = 0; i < 4; ++i) value |= (uint32_t)bytes[i] << (8 * i);
    return value;
}

static uint32_t crc_update(uint32_t crc, uint8_t byte) {
    crc ^= byte;
    for (unsigned i = 0; i < 8; ++i)
        crc = (crc >> 1) ^ ((crc & 1) ? 0xedb88320u : 0);
    return crc;
}

#if defined(__arm__) || defined(__thumb__)
__attribute__((section(".text.module_entry")))
#endif
int32_t module_entry(const ld_api *api, uint32_t context, uint32_t operation, uint32_t arg) {
    if (operation != LD_STEP) return 0;
    uint8_t version[2];
    int32_t result = api->dispatch(context, LD_EXTMEM_DISCOVER, 0, 0, version, 2);
    if (result < 0) return result;
    if (result != 2 || version[0] != 1 || version[1] != 0) return LD_INVALID;

    enum { BLOCK = 256, BUFFER = 1024 * 1024 };
    uint8_t request[8 + BLOCK];
    uint8_t response[8 + BLOCK];
    uint8_t handle[4];
    put32(request, BUFFER);
    put32(request + 4, BLOCK);
    result = api->dispatch(context, LD_EXTMEM_ALLOCATE, request, 8, handle, 4);
    if (result < 0) return result;
    if (result != 4) return LD_INVALID;
    put32(request, get32(handle));

    uint32_t source_crc = ~0u;
    uint32_t read_crc = ~0u;
    uint32_t state = 1;
#if defined(__arm__) || defined(__thumb__)
    (void)arg;
    const uint32_t first = BUFFER - 4096;
#else
    const uint32_t first = arg ? BUFFER - 4096 : 0;
#endif
    for (uint32_t offset = first; offset < BUFFER; offset += BLOCK) {
        put32(request + 4, offset);
        for (unsigned i = 0; i < BLOCK; ++i) {
            state = 1664525u * state + 1013904223u;
            request[8 + i] = (uint8_t)(state >> 24);
            source_crc = crc_update(source_crc, request[8 + i]);
        }
        result = api->dispatch(context, LD_EXTMEM_WRITE, request, sizeof(request), response, 8);
        if (result != 8 || get32(response) != BLOCK || get32(response + 4) != 0) goto fail;
    }
    for (uint32_t offset = first; offset < BUFFER; offset += BLOCK) {
        put32(request + 4, offset);
        result = api->dispatch(context, LD_EXTMEM_READ, request, 8, response, sizeof(response));
        if (result != sizeof(response) || get32(response) != BLOCK || get32(response + 4) != 0)
            goto fail;
        for (unsigned i = 0; i < BLOCK; ++i) read_crc = crc_update(read_crc, response[8 + i]);
    }
    if (read_crc != source_crc) goto fail;
    return api->dispatch(context, LD_EXTMEM_RELEASE, handle, sizeof(handle), 0, 0);

fail:
    api->dispatch(context, LD_EXTMEM_RELEASE, handle, sizeof(handle), 0, 0);
    return result < 0 ? result : LD_INVALID;
}
