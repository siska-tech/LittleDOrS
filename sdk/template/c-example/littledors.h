#ifndef LITTLE_DORS_H
#define LITTLE_DORS_H
#include <stddef.h>
#include <stdint.h>

typedef int32_t (*ld_dispatch)(uint32_t, uint32_t, const uint8_t *, uint32_t, uint8_t *, uint32_t);
typedef struct ld_api {
    uint16_t table_bytes;
    uint8_t major;
    uint8_t minor;
    ld_dispatch dispatch;
} ld_api;

#if defined(__arm__) || defined(__thumb__)
_Static_assert(sizeof(ld_api) == 8, "LDM1 Thumb API table size");
_Static_assert(offsetof(ld_api, dispatch) == 4, "LDM1 dispatch offset");
#endif
enum { LD_INIT = 0, LD_STEP = 2, LD_STOP = 4, LD_DEINIT = 5, LD_IPC = 6 };
enum { LD_LOG = 1, LD_INVALID = -1 };
/* Memory Inventory 1.0. Request: {1, 0, 4, memory class}. The exact 40-byte
 * response begins with {1, 0, 40, 0, class, profile, state, capabilities}.
 * Remaining fields are unsigned little-endian byte counts. */
enum {
    LD_INVENTORY_SUMMARY = 0x000f0000u,
    LD_INVENTORY_REGION = 0x000f0001u,
    LD_INVENTORY_SPAN = 0x000f0002u,
    LD_INVENTORY_MODULE = 0x000f0003u,
    LD_INVENTORY_DISCOVER = 0x000f0004u,
    LD_INVENTORY_PROTOCOL_1_0 = 0x0100,
    LD_INVENTORY_BYTES = 40,
    LD_INVENTORY_REGION_BYTES = 16,
    LD_INVENTORY_SPAN_BYTES = 8,
    LD_INVENTORY_MODULE_BYTES = 20,
    LD_INVENTORY_FAST = 0, LD_INVENTORY_EXTENDED = 1, LD_INVENTORY_XIP = 2,
    LD_INVENTORY_STANDARD = 0, LD_INVENTORY_MINIMAL = 1,
    LD_INVENTORY_GENERAL = 2, LD_INVENTORY_LARGE_APP = 3,
    LD_INVENTORY_UNSUPPORTED = 0, LD_INVENTORY_NOT_DETECTED = 1,
    LD_INVENTORY_ONLINE = 2, LD_INVENTORY_STOPPED = 3, LD_INVENTORY_ISOLATED = 4,
    LD_INVENTORY_CPU_MAPPED = 1, LD_INVENTORY_EXECUTABLE = 2,
    LD_INVENTORY_VOLATILE = 4, LD_INVENTORY_TRANSFER = 8,
    LD_INVENTORY_SHARED = 16, LD_INVENTORY_DMA_ACCESSIBLE = 32,
    LD_INVENTORY_PHYSICAL = 8, LD_INVENTORY_RESERVED = 12, LD_INVENTORY_LIVE = 16,
    LD_INVENTORY_FREE = 20, LD_INVENTORY_LARGEST = 24, LD_INVENTORY_QUARANTINED = 28,
    LD_INVENTORY_LARGEST_ALLOCATABLE = 32, LD_INVENTORY_REQUESTED = 36
};
#define LD_INVENTORY_UNKNOWN UINT32_MAX
/* Extended Memory dispatch 1.0. The operation namespace has its own DISCOVER.
 * See extended_memory.rs of the SDK for byte layouts and partial completion.
 */
enum {
    LD_EXTMEM_DISCOVER = 0x000e0000u,
    LD_EXTMEM_INFO,
    LD_EXTMEM_ALLOCATE,
    LD_EXTMEM_RELEASE,
    LD_EXTMEM_VALIDATE,
    LD_EXTMEM_READ,
    LD_EXTMEM_WRITE,
    LD_EXTMEM_FILL
};
enum {
    LD_EXTMEM_FAST = 1,
    LD_EXTMEM_EXTENDED = 2,
    LD_EXTMEM_XIP = 3,
    LD_EXTMEM_CAN_READ = 1,
    LD_EXTMEM_CAN_WRITE = 2,
    LD_EXTMEM_VOLATILE = 64,
    LD_EXTMEM_INFO_BYTES = 32,
    LD_EXTMEM_TRANSFER_HEADER = 8
};
#endif
