#include "terminal.h"

static int32_t call(const ld_api *api, uint32_t context, uint8_t op, uint32_t id,
                    uint32_t generation, uint32_t argument, const char *payload,
                    uint8_t *response, int32_t *link_status)
{
    uint8_t request[LD_TERMINAL_RESPONSE];
    uint32_t length = LD_TERMINAL_HEADER;
    ld_terminal_request(request, op, id, generation, argument);
    if (op == LD_TERMINAL_WRITE) {
        if (!payload || argument > LD_TERMINAL_CAPACITY) return LD_INVALID;
        for (uint32_t i = 0; i < argument; ++i) request[length++] = (uint8_t)payload[i];
    }
    const int32_t status = api->dispatch(context, LD_TERMINAL_DISPATCH, request, length,
                         response, LD_TERMINAL_RESPONSE);
    if (status == -6) *link_status = status;
    return status;
}

#define CALL(op, epoch, arg, payload) call(api, context, LD_TERMINAL_##op, id, epoch, arg, payload, out, link_status)
#define REPORT(text) api->dispatch(context, LD_LOG, (const uint8_t *)(text), sizeof(text) - 1, 0, 0)

static int32_t probe(const ld_api *api, uint32_t context, uint32_t operation,
                     uint32_t argument, int32_t *link_status)
{
    static uint32_t stage, generation, ticket;
    (void)argument;
    if (!api || api->major != 1 || api->table_bytes < sizeof *api) return LD_INVALID;
    if (operation != LD_STEP) return 0;

    uint8_t out[LD_TERMINAL_RESPONSE];
    const uint32_t id = 1;
    if (stage == 0) {
        const int32_t status = call(api, context, LD_TERMINAL_ENUMERATE, 0, 0, 0, 0, out, link_status);
        if (status == -2) return REPORT("Terminal absent PASS");
        const uint32_t needed = LD_TERMINAL_CAP_READ | LD_TERMINAL_CAP_WRITE | LD_TERMINAL_CAP_ASYNC;
        if (status || ld_terminal_word(out) != id || (ld_terminal_word(out + 4) & needed) != needed
            || CALL(SIZE, 0, 0, 0) != -2) return LD_INVALID;

        ld_terminal_request(out, LD_TERMINAL_DESCRIBE, id, 0, 0);
        if (api->dispatch(context, LD_TERMINAL_DISPATCH, out, LD_TERMINAL_HEADER, out, sizeof out) != LD_INVALID
            || api->dispatch(context, LD_TERMINAL_DISPATCH, (const uint8_t *)(uintptr_t)UINT32_MAX,
                             LD_TERMINAL_HEADER, out, sizeof out) != LD_INVALID
            || api->dispatch(context, LD_TERMINAL_DISPATCH, out, LD_TERMINAL_HEADER,
                             (uint8_t *)(uintptr_t)UINT32_MAX, sizeof out) != LD_INVALID
            || CALL(SELECT, 0, 0, 0)) return LD_INVALID;
        generation = ld_terminal_word(out);
        if (CALL(WRITE, generation, 5, "hello")) return LD_INVALID;
        ticket = ld_terminal_word(out);
        if (CALL(POLL, generation, ticket, 0) != -3) return LD_INVALID;
    } else if (stage == 1) {
        if (CALL(POLL, generation, ticket, 0) || ld_terminal_word(out) || ld_terminal_word(out + 4) != 4
            || CALL(WRITE, generation, 1, "o")) return LD_INVALID;
        ticket = ld_terminal_word(out);
    } else if (stage == 2) {
        if (CALL(POLL, generation, ticket, 0) || ld_terminal_word(out + 4) != 1
            || CALL(READ, generation, 4, 0)) return LD_INVALID;
        ticket = ld_terminal_word(out);
    } else if (stage == 3) {
        if (CALL(POLL, generation, ticket, 0) || ld_terminal_word(out + 4) != 4
            || out[16] != 'h' || out[17] != 'e' || out[18] != 'l' || out[19] != 'l'
            || CALL(RELEASE, generation, 0, 0)) return LD_INVALID;
    } else {
        if (CALL(SELECT, 0, 0, 0) || ld_terminal_word(out) == generation
            || CALL(READ, generation, 1, 0) != LD_INVALID) return LD_INVALID;
        return REPORT("Terminal C PASS");
    }
    ++stage;
    return 0x100;
}


__attribute__((section(".text.module_entry")))
int32_t module_entry(const ld_api *api, uint32_t context, uint32_t operation,
                     uint32_t argument)
{
    int32_t link_status = 0;
    const int32_t result = probe(api, context, operation, argument, &link_status);
    if (link_status == -6) return REPORT("Terminal disconnected");
    return result;
}
