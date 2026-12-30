ENTRY(module_entry)
SECTIONS
{
  . = DEFINED(XIP_CODE) ? XIP_CODE : MODULE_BASE;
  .text : ALIGN(8) { KEEP(*(.text.module_entry)) *(.text .text.*) . = ALIGN(8); }
  .rodata : ALIGN(8) SUBALIGN(4) { *(.rodata .rodata.*) . = ALIGN(8); }
  . = DEFINED(XIP_CODE) ? MODULE_BASE : .;
  .hot : ALIGN(8) { KEEP(*(.hot.media_read)) *(.hot .hot.*) . = ALIGN(8); }
  .data : ALIGN(8) { KEEP(*(.data.module_state)) *(.data .data.*) . = ALIGN(8); }
  MODULE_STATE_OFFSET = ADDR(.data) - MODULE_BASE;
  ASSERT(DEFINED(MODULE) ? MODULE == ADDR(.data) : 1, "module state must begin .data")
  ASSERT(DEFINED(media_read) ? (media_read & ~1) == MODULE_BASE : 1, "hybrid callback must begin .hot")
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.*) *(COMMON) }
  /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
