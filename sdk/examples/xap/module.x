/* An application file: one block of code, constants and variables. The
   constants keep an alignment of 4, because the Core can only correct
   addresses that are stored at multiples of 4. */
ENTRY(module_entry)
SECTIONS
{
  . = MODULE_BASE;
  .text : ALIGN(8) { KEEP(*(.text.module_entry)) *(.text .text.*) . = ALIGN(8); }
  .rodata : ALIGN(8) SUBALIGN(4) { *(.rodata .rodata.*) . = ALIGN(8); }
  .data : ALIGN(8) { *(.data .data.*) . = ALIGN(8); }
  .bss (NOLOAD) : ALIGN(4) { *(.bss .bss.*) *(COMMON) }
  /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
