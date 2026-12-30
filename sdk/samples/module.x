ENTRY(module_entry)
SECTIONS
{
  . = MODULE_BASE;
  .text : ALIGN(8) { KEEP(*(.text.module_entry)) *(.text .text.*) . = ALIGN(8); }
  .rodata : ALIGN(8) { *(.rodata .rodata.*) . = ALIGN(8); }
  .data : ALIGN(8) { *(.data .data.*) *(.got .got.*) . = ALIGN(8); }
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.*) *(COMMON) }
  __mapped_end = ALIGN(8);
  /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
