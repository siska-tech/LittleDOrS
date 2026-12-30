#include "../c-example/text.h"
#include <stdio.h>
#include <string.h>

static int run(const char *input, const char *output) {
    uint8_t frame[LD_TEXT_FRAME], coded[LD_TEXT_FRAME];
    const uint8_t japanese[] = {0xe3, 0x81, 0x8b, 0xe3, 0x82, 0x99};
    ld_text_fragment f;
    FILE *source = fopen(input, "rb");
    if (!source) {
        return 1;
    }
    size_t size = fread(frame, 1, sizeof(frame), source);
    fclose(source);
    if (!ld_text_read(&f, frame, size) || f.kind != LD_TEXT_PREEDIT || f.focus != 0x12345678
        || f.sequence != 0x23456789 || f.total != 96 || f.offset || f.length != 42 || f.caret != 42
        || ld_text_write(coded, sizeof(coded), &f) != size || memcmp(frame, coded, size)
        || ld_text_read(&f, frame, size - 1)) {
        return 2;
    }
    frame[LD_TEXT_HEADER] = 0xff;
    if (ld_text_read(&f, frame, size)) {
        return 3;
    }
    f = (ld_text_fragment){0x12345678, 0x2345678a, sizeof(japanese), 0, sizeof(japanese), 0,
                           LD_TEXT_COMMIT, japanese};
    size = ld_text_write(coded, sizeof(coded), &f);
    FILE *dest = fopen(output, "wb");
    if (!dest || !size) {
        return 4;
    }
    int wrote = fwrite(coded, 1, size, dest) == size;
    return fclose(dest) == 0 && wrote ? 0 : 5;
}

int main(int argc, char **argv) {
    return argc == 3 ? run(argv[1], argv[2]) : 6;
}
