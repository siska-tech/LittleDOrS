.syntax unified
.thumb
.section .text.module_entry,"ax",%progbits
.global module_entry
.type module_entry,%function
.thumb_func
module_entry:
.if sample_service
    cmp r2, #6
    beq service_ipc
    cmp r2, #3
    bne success
    ldr r0, =state
    ldr r1, [r0]
    adds r1, #1
    str r1, [r0]
    b success
service_ipc:
    .if sample_value == 0
        mov r0, r3
    .elseif sample_value == 1
        ldr r1, =state
        ldr r0, [r1]
    .else
        ldr r1, =state
        cmp r3, #0
        beq ramfs_read
        str r3, [r1]
ramfs_read:
        ldr r0, [r1]
    .endif
    bx lr
.else
    cmp r2, #2
    bne success
    push {r4, lr}
    sub sp, #8
    movs r3, #0
    str r3, [sp, #0]
    str r3, [sp, #4]
    ldr r4, [r0, #4]
    mov r0, r1
    movs r1, #sample_call
    adr r2, message
    ldr r3, =message_end - message
    blx r4
    add sp, #8
    pop {r4, pc}
.endif
success:
    movs r0, #0
    bx lr
.if sample_service
    .section .bss.module_state,"aw",%nobits
    .balign 4
state:
    .space 4
    .section .text.module_entry,"ax",%progbits
.endif
.balign 4
message:
