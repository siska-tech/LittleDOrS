MEMORY {
    /* 256 KiB default; build.rs rewrites the length from the ADR 0010
       layout table (feature core-512k). */
    FLASH : ORIGIN = 0x10000000, LENGTH = 256K
    RAM   : ORIGIN = 0x20000000, LENGTH = 128K
    XSV   : ORIGIN = 0x20020000, LENGTH = 64K
    XAP   : ORIGIN = 0x20030000, LENGTH = 32K
    SHELL : ORIGIN = 0x20038000, LENGTH = 16K
    ARENA : ORIGIN = 0x2003C000, LENGTH = 160K
    CORE1 : ORIGIN = 0x20064000, LENGTH = 16K
    SHARED : ORIGIN = 0x20068000, LENGTH = 72K
    STAGING : ORIGIN = 0x2007A000, LENGTH = 16K
    MAIN_SPARE : ORIGIN = 0x2007E000, LENGTH = 8K
    SCRATCH_X : ORIGIN = 0x20080000, LENGTH = 4K
    SCRATCH_Y : ORIGIN = 0x20081000, LENGTH = 4K
}
__ld_xsv_start = ORIGIN(XSV);
__ld_xsv_end = ORIGIN(XSV) + LENGTH(XSV);
__ld_xap_start = ORIGIN(XAP);
__ld_xap_end = ORIGIN(XAP) + LENGTH(XAP);
__ld_shell_start = ORIGIN(SHELL);
__ld_shell_end = ORIGIN(SHELL) + LENGTH(SHELL);
__ld_arena_start = ORIGIN(ARENA);
__ld_arena_end = ORIGIN(ARENA) + LENGTH(ARENA);
__ld_core1_guard_start = ORIGIN(CORE1);
__ld_core1_stack_bottom = ORIGIN(CORE1) + 1K;
__ld_core1_stack_top = ORIGIN(CORE1) + LENGTH(CORE1);
__ld_ipc_start = ORIGIN(SHARED);
__ld_pcm_start = ORIGIN(SHARED) + 8K;
__ld_pcm_end = ORIGIN(SHARED) + LENGTH(SHARED);
__ld_staging_start = ORIGIN(STAGING);
__ld_staging_end = ORIGIN(STAGING) + LENGTH(STAGING);
__ld_large_start = ORIGIN(XSV);
__ld_general_start = ORIGIN(XSV) + 32K;
__ld_expanded_shell_start = ORIGIN(MAIN_SPARE) - LENGTH(SHELL);
ASSERT(__ld_expanded_shell_start - __ld_large_start == 360K, "large app arena");
ASSERT(__ld_expanded_shell_start - __ld_general_start == 328K, "general arena");

ASSERT(__ld_arena_start == __ld_shell_end, "arena must follow fixed slots");
ASSERT(__ld_arena_end == __ld_core1_guard_start, "Core 1 reservation overlaps arena");
ASSERT(__ld_core1_stack_top == __ld_ipc_start, "shared reservation overlaps Core 1");
ASSERT(__ld_pcm_end == __ld_staging_start, "staging overlaps shared reservation");
ASSERT((__ld_ipc_start & 31) == 0, "IPC control alignment");
ASSERT((__ld_pcm_start & 31) == 0, "PCM alignment");
ASSERT(__ld_staging_end == ORIGIN(MAIN_SPARE), "spare SRAM overlaps staging");
ASSERT(ORIGIN(MAIN_SPARE) + LENGTH(MAIN_SPARE) == 0x20080000, "main SRAM limit");
ASSERT((__ld_staging_start & 31) == 0, "DMA staging alignment");
ASSERT((__ld_core1_stack_top & 7) == 0, "Core 1 stack alignment");

_stext = ORIGIN(FLASH) + 0x200;

