SECTIONS {
    .start_block : ALIGN(4) {
        KEEP(*(.start_block))
    } > FLASH
} INSERT AFTER .vector_table;
ASSERT(SIZEOF(.start_block) == 20, "Expected one RP2350 IMAGE_DEF");
ASSERT(ADDR(.start_block) + SIZEOF(.start_block) <= ORIGIN(FLASH) + 4096,
       "IMAGE_DEF must fit the ROM search window");

ASSERT(ADDR(.start_block) + SIZEOF(.start_block) <= _stext, "IMAGE_DEF overlaps code");
