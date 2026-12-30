#include "../../../sdk/template/c-example/display.h"
#include <string.h>

int main(void) {
    uint8_t header[LD_DISPLAY_HEADER];
    const uint8_t expected[] = {
        1, 0, 2, 5, 4, 3, 2, 1, 0, 0, 0, 0, 2, 1, 4, 3, 6, 5, 8, 7, 0x14, 0x13, 0x12, 0x11
    };
    ld_display_header(header, LD_DISPLAY_TRANSFER, LD_DISPLAY_RGB565, 0x01020304u, 0,
                      0x0102, 0x0304, 0x0506, 0x0708, 0x11121314u);
    return memcmp(header, expected, sizeof expected) != 0;
}
