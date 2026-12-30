#include "littledors.h"

#ifdef HYBRID_RUNTIME
static volatile uint32_t bias = 3;
static volatile uint32_t steps;

__attribute__((noinline)) static uint32_t cold(uint32_t value)
{
    return value + bias;
}

__attribute__((noinline, section(".hot"))) static uint32_t hot_leaf(uint32_t value)
{
    return value + 1;
}

__attribute__((noinline, section(".hot"))) static uint32_t hot(uint32_t value)
{
    return hot_leaf(cold(value));
}

static uint32_t (*volatile hot_pointer)(uint32_t) = hot;
#endif

__attribute__((section(".text.module_entry")))
int32_t module_entry(const struct ld_api *api, uint32_t context,
                     uint32_t operation, uint32_t argument)
{
    if (!api || api->table_bytes < sizeof(*api) || api->major != 1) {
        return LD_INVALID;
    }
#ifdef HYBRID_RUNTIME
    if (operation == LD_INIT || operation == LD_STEP || operation == LD_IPC) {
        ++steps;
        if (hot_pointer(33) != 37 || hot(33) != 37 || cold(34) != 37) {
            return LD_INVALID;
        }
    }
#endif
#ifdef EXTERNAL_SERVICE
    (void)context;
    return operation == LD_IPC ? (int32_t)(argument & INT32_MAX) : 0;
#else
    static const uint8_t message[] = "External C XAP";
    (void)argument;
    if (operation != LD_STEP) {
        return 0;
    }
    return api->dispatch(context, LD_LOG, message, sizeof(message) - 1, NULL, 0);
#endif
}
