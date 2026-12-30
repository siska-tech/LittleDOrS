#include "ime.h"
#include <string.h>

int main(void) {
    uint8_t request[LD_IME_ACTION_BYTES] = {0};
    static const uint8_t golden[LD_IME_ACTION_BYTES] = {
        2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 1, 1, 0, 0, 0x42, 0x30, 0, 0
    };
    static const uint8_t extension[LD_IME_ACTION_BYTES] = {
        2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0x34, 0x12, 0, 0, 1, 4, 0, 0
    };
    ld_ime_bind(request, 2, 1, 3);
    ld_ime_action(request, LD_IME_INSERT, 1, 0x3042);
    if (memcmp(golden, request, sizeof request) != 0) return 1;
    ld_ime_extension(request, 0x1234, LD_IME_COMMIT_PREFIX, 0, 0);
    return memcmp(extension, request, sizeof request) != 0;
}
