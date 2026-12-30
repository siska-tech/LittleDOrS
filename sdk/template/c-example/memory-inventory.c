#include "littledors.h"

static uint32_t read32(const uint8_t *bytes) {
    return (uint32_t)bytes[0] | ((uint32_t)bytes[1] << 8) |
           ((uint32_t)bytes[2] << 16) | ((uint32_t)bytes[3] << 24);
}

static int32_t summary(const ld_api *api, uint32_t owner, uint8_t kind, uint8_t *reply) {
    uint8_t request[4] = {1, 0, 4, kind};
    return api->dispatch(owner, LD_INVENTORY_SUMMARY, request, sizeof(request),
                         reply, LD_INVENTORY_BYTES);
}

__attribute__((section(".text.module_entry")))
int32_t module_entry(const ld_api *api, uint32_t owner, uint32_t operation, uint32_t arg) {
    (void)arg;
    if (operation != LD_STEP) return 0;
    if (api->dispatch(owner, LD_INVENTORY_DISCOVER, 0, 0, 0, 0) != LD_INVENTORY_PROTOCOL_1_0)
        return LD_INVALID;
    uint8_t row[LD_INVENTORY_BYTES];
    for (uint8_t kind = LD_INVENTORY_FAST; kind <= LD_INVENTORY_XIP; ++kind) {
        if (summary(api, owner, kind, row) != sizeof(row) || row[0] != 1 ||
            row[1] != 0 || row[2] != sizeof(row) || row[3] != 0 || row[4] != kind ||
            row[5] > LD_INVENTORY_LARGE_APP ||
            read32(row + LD_INVENTORY_LARGEST) > read32(row + LD_INVENTORY_FREE))
            return LD_INVALID;
        if (kind == LD_INVENTORY_FAST && !(row[7] & LD_INVENTORY_CPU_MAPPED))
            return LD_INVALID;
    }
    uint8_t request[4] = {1, 0, 4, 255};
    if (api->dispatch(owner, LD_INVENTORY_SUMMARY, request, 4, row, sizeof(row)) != LD_INVALID)
        return LD_INVALID;
    request[3] = LD_INVENTORY_FAST;
    if (api->dispatch(owner, LD_INVENTORY_SUMMARY, request, 4, row, sizeof(row) - 1) != LD_INVALID)
        return LD_INVALID;
    request[0] = 2;
    if (api->dispatch(owner, LD_INVENTORY_SUMMARY, request, 4, row, sizeof(row)) != -2)
        return LD_INVALID;
    request[0] = 1;
    if (api->dispatch(owner, LD_INVENTORY_SUMMARY, request, 4,
                      (uint8_t *)(uintptr_t)(UINT32_MAX - 7), sizeof(row)) != LD_INVALID)
        return LD_INVALID;
    row[0] = 1;
    row[1] = 0;
    row[2] = 4;
    row[3] = LD_INVENTORY_FAST;
    if (api->dispatch(owner, LD_INVENTORY_SUMMARY, row, 4, row, sizeof(row)) != LD_INVALID)
        return LD_INVALID;

    if (summary(api, owner, LD_INVENTORY_EXTENDED, row) != sizeof(row)) return LD_INVALID;
    if (row[6] == LD_INVENTORY_ONLINE) {
        const uint32_t free = read32(row + LD_INVENTORY_FREE);
        const uint32_t largest = read32(row + LD_INVENTORY_LARGEST);
        const uint32_t reserved = read32(row + LD_INVENTORY_RESERVED);
        static const uint8_t allocation[8] = {19, 0, 0, 0, 8, 0, 0, 0};
        uint8_t handle[4];
        if (api->dispatch(owner, LD_EXTMEM_ALLOCATE, allocation, 8, handle, 4) != 4)
            return LD_INVALID;
        const int changed = summary(api, owner, LD_INVENTORY_EXTENDED, row) == sizeof(row) &&
            free >= 24 && read32(row + LD_INVENTORY_FREE) == free - 24 &&
            read32(row + LD_INVENTORY_RESERVED) == reserved + 24;
        if (api->dispatch(owner, LD_EXTMEM_RELEASE, handle, 4, 0, 0) != 0 || !changed ||
            summary(api, owner, LD_INVENTORY_EXTENDED, row) != sizeof(row) ||
            read32(row + LD_INVENTORY_FREE) != free ||
            read32(row + LD_INVENTORY_LARGEST) != largest)
            return LD_INVALID;
    } else if (read32(row + LD_INVENTORY_LARGEST_ALLOCATABLE) != 0) {
        return LD_INVALID;
    }
    static const uint8_t message[] = "C memory inventory OK";
    return api->dispatch(owner, LD_LOG, message, sizeof(message) - 1, 0, 0);
}
