#include "device.h"

static int32_t call(const ld_api *api, uint32_t context, uint8_t op,
                    uint32_t id, uint32_t generation, uint32_t argument,
                    uint8_t *response)
{
    uint8_t request[LD_DEVICE_REQUEST_BYTES];
    ld_device_request(request, op, id, generation, argument);
    return api->dispatch(context, LD_DEVICE_DISPATCH, request, sizeof request,
                         response, LD_DEVICE_RESPONSE_BYTES);
}

#define REPORT(message) api->dispatch(context, LD_LOG, (const uint8_t *)(message), \
                                      sizeof(message) - 1, 0, 0)

__attribute__((section(".text.module_entry")))
int32_t module_entry(const ld_api *api, uint32_t context, uint32_t operation,
                     uint32_t argument)
{
    static uint32_t generation;
    (void)argument;
    if (!api || api->major != 1 || api->table_bytes < sizeof *api) return LD_INVALID;
    if (operation != LD_STEP) return 0;

    uint8_t response[LD_DEVICE_RESPONSE_BYTES];
    const uint32_t id = 1;
    int32_t status = call(api, context, LD_DEVICE_DESCRIBE, id, 0, 0, response);
    if (status == -7) return REPORT("Device absent PASS");
    if (status != 0) return LD_INVALID;
    if (ld_device_word(response, 4) == LD_DEVICE_QUARANTINED) {
        if (call(api, context, LD_DEVICE_ACQUIRE, id, 0, 0, response) != -6) return LD_INVALID;
        if (generation) return REPORT("Device failed stop PASS");
        return REPORT("Device quarantine PASS");
    }
    if (!generation) {
        ld_device_request(response, LD_DEVICE_ENUMERATE, 0, 0, 0);
        if (api->dispatch(context, LD_DEVICE_DISPATCH, response, LD_DEVICE_REQUEST_BYTES,
                          response, sizeof response) != LD_INVALID ||
            api->dispatch(context, LD_DEVICE_DISPATCH, response, LD_DEVICE_REQUEST_BYTES - 1,
                          response, sizeof response) != LD_INVALID ||
            api->dispatch(context, LD_DEVICE_DISPATCH, (const uint8_t *)(uintptr_t)UINT32_MAX,
                          LD_DEVICE_REQUEST_BYTES, response, sizeof response) != LD_INVALID ||
            api->dispatch(context, LD_DEVICE_DISPATCH, response, LD_DEVICE_REQUEST_BYTES,
                          (uint8_t *)(uintptr_t)UINT32_MAX, sizeof response) != LD_INVALID ||
            call(api, context, LD_DEVICE_ACQUIRE, id, 0, 0, response)) return LD_INVALID;
        generation = ld_device_word(response, 0);
        if (!generation || call(api, context, LD_DEVICE_SUBMIT, id, generation, LD_SAMPLE, response) ||
            call(api, context, LD_DEVICE_RELEASE, id, generation, 0, response) ||
            call(api, context, LD_DEVICE_ACQUIRE, id, 0, 0, response) != -3 ||
            call(api, context, LD_DEVICE_DESCRIBE, id, 0, 0, response) ||
            ld_device_word(response, 4) != LD_DEVICE_STOPPING) return LD_INVALID;
        return 0x100;
    }
    if (call(api, context, LD_DEVICE_ACQUIRE, id, 0, 0, response) ||
        ld_device_word(response, 0) == generation ||
        call(api, context, LD_DEVICE_SUBMIT, id, generation, LD_SAMPLE, response) != LD_INVALID)
        return LD_INVALID;
    return REPORT("Device C PASS");
}
