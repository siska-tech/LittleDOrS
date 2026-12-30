.syntax unified
.thumb
.section .text.module_entry,"ax",%progbits
.global module_entry
.thumb_func
module_entry:
    push {r4-r6, lr}
    adr r4, 1f
    ldr r5, 1f
    adds r4, r4, r5
    ldr r5, 2f
    sub sp, #8
    str r4, [sp]
    str r5, [sp, #4]
    bl arena_body
    add sp, #8
    pop {r4-r6, pc}
    .balign 4
1:  .word arena_data - 1b
2:  .word ARENA_HEAP_BYTES

.section .data.arena,"aw",%progbits
.balign 8
arena_data:
    .word 0x50686136
    .word 0
    .ascii "arena-ok"
    .word arena_data
    .word arena_bss
.section .bss.arena,"aw",%nobits
.balign 4
arena_bss:
    .space 1024
