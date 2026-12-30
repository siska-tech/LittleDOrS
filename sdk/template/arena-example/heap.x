ARENA_HEAP_BYTES = MODULE_RAM - 2048 - (ALIGN(ADDR(.bss) + SIZEOF(.bss), 8) - MODULE_BASE);
ASSERT(SIZEOF(.data) == 24, "arena fixture data layout");
ASSERT(SIZEOF(.bss) == 1024, "arena fixture BSS layout");
ASSERT(ARENA_HEAP_BYTES > 0 && ARENA_HEAP_BYTES < MODULE_RAM, "arena fixture heap layout");
