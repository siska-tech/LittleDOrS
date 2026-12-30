//! Cortex-M0+ entry trampoline. Trusted native code runs in Thread mode on PSP;
//! exception handlers keep their Core MSP. Nested native calls are rejected.

use core::arch::naked_asm;
use littledors_sdk::Api;

// Cortex-M0+ AAPCS32 incoming registers are r0=api, r1=context, r2=operation,
// r3=argument, with entry, stack top and SRAM base passed on the MSP.
#[unsafe(naked)]
unsafe extern "C" fn enter(
    _api: *const Api,
    _context: u32,
    _operation: u32,
    _argument: u32,
    _entry: u32,
    _stack_top: u32,
    _ram_base: u32,
) -> i32 {
    naked_asm!(
        "push {{r3-r7, lr}}",
        "mrs r5, IPSR",
        "cmp r5, #0",
        "bne 2f",
        // Require privileged Thread mode on MSP, preserving the normal IRQ stack.
        "mrs r6, CONTROL",
        "cmp r6, #0",
        "bne 2f",
        "mrs r7, PSP",
        "ldr r4, [sp, #24]",
        "ldr r5, [sp, #28]",
        "msr PSP, r5",
        "mov r5, r9",
        "push {{r4, r5}}",
        "ldr r5, [sp, #40]",
        "mov r9, r5",
        "dsb",
        "movs r5, #2",
        "msr CONTROL, r5",
        "isb",
        // r0-r3 are still the AAPCS32 module entry arguments.
        "blx r4",
        // A conforming module preserves r6/r7 and rebalances its process stack.
        "msr CONTROL, r6",
        "isb",
        "msr PSP, r7",
        "pop {{r4, r5}}",
        "mov r9, r5",
        "pop {{r3-r7, pc}}",
        "2:",
        "movs r0, #2",
        "rsbs r0, r0, #0",
        "pop {{r3-r7, pc}}",
    );
}

/// # Safety
/// Caller provides the validated entry and stack top in a uniquely reserved
/// module SRAM range. The module and its callbacks satisfy AAPCS32 and fit all
/// Thread frames plus Cortex-M exception stacking in its declared stack.
pub unsafe fn invoke(
    loaded: crate::Loaded,
    api: &Api,
    context: u32,
    operation: u32,
    argument: u32,
) -> i32 {
    let guard_intact = || {
        (0..crate::STACK_GUARD_BYTES).all(|index| {
            let address = loaded.stack_bottom as usize + index;
            // The exclusively owned module slot remains allocated across entry.
            unsafe { (address as *const u8).read_volatile() == crate::STACK_GUARD }
        })
    };
    if !guard_intact() {
        return littledors_sdk::NO_RESOURCE;
    }
    let result = unsafe {
        enter(
            api,
            context,
            operation,
            argument,
            loaded.entry,
            loaded.stack_top,
            loaded.base,
        )
    };
    if guard_intact() {
        result
    } else {
        littledors_sdk::NO_RESOURCE
    }
}
