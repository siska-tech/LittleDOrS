MEMORY {
    BOOT2 : ORIGIN = 0x10000000, LENGTH = 256
    /* Keep the filesystem above the Core region. The FLASH length below is
       the 256 KiB default; build.rs rewrites it from the ADR 0010 layout
       table (feature core-512k). */
    FLASH : ORIGIN = 0x10000100, LENGTH = 256K - 256
    RAM   : ORIGIN = 0x20000000, LENGTH = 128K
    XSV   : ORIGIN = 0x20020000, LENGTH = 64K
    XAP   : ORIGIN = 0x20030000, LENGTH = 32K
    SHELL : ORIGIN = 0x20038000, LENGTH = 16K
    ARENA : ORIGIN = 0x2003C000, LENGTH = 16K
}
__ld_xsv_start = ORIGIN(XSV);
__ld_xsv_end = ORIGIN(XSV) + LENGTH(XSV);
__ld_xap_start = ORIGIN(XAP);
__ld_xap_end = ORIGIN(XAP) + LENGTH(XAP);
__ld_shell_start = ORIGIN(SHELL);
__ld_shell_end = ORIGIN(SHELL) + LENGTH(SHELL);
__ld_arena_start = ORIGIN(ARENA);
__ld_arena_end = ORIGIN(ARENA) + LENGTH(ARENA);
ASSERT(__ld_arena_start == __ld_shell_end, "arena overlaps fixed slots");
ASSERT(__ld_arena_end == 0x20040000, "main SRAM limit");
