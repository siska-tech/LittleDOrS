#include "../c-example/littledors.h"

#ifndef ARENA_FAULT
#define ARENA_FAULT 0
#endif

int32_t arena_body(const ld_api *api, uint32_t owner, uint32_t operation,
                   uint32_t argument, volatile uint32_t *data, uint32_t heap_bytes) {
    (void)argument;
    volatile uint32_t *bss = data + 6;
    volatile uint8_t *heap = (volatile uint8_t *)(bss + 256);
    volatile uint8_t *far = heap + heap_bytes - 1;
    switch (operation) {
    case LD_INIT:
        if (data[0] != 0x50686136 || data[4] != (uintptr_t)data ||
            data[5] != (uintptr_t)bss || bss[0] || bss[255] || *heap || *far)
            return -1;
        bss[0] = 41;
        bss[255] = 1;
        *heap = 17;
        *far = 23;
        data[1] = 42;
        return ARENA_FAULT == 1 ? -1 : 0;
    case LD_STEP:
    case LD_IPC: {
        volatile uint8_t stack[256];
        stack[0] = *heap;
        stack[255] = *far;
        if (stack[0] != 17 || stack[255] != 23 || bss[0] + bss[255] != 42 || data[1] != 42)
            return -1;
        if (operation == LD_IPC)
            return 42;
        if (ARENA_FAULT == 2)
            return -1;
        return api->dispatch(owner, LD_LOG, (const uint8_t *)(data + 2), 8, 0, 0);
    }
    case LD_STOP:
        return ARENA_FAULT == 3 ? -1 : 0;
    case LD_DEINIT:
        return ARENA_FAULT == 4 ? -1 : 0;
    default:
        return 0;
    }
}
