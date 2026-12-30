//! Run synchronous Core dispatch on its suspended MSP, preserving the caller
//! PSP. The experimental storage bridge may enter its bounded, private leaf.

macro_rules! kernel_dispatch {
    ($name:ident, $handler:ident) => {
        #[unsafe(naked)]
        unsafe extern "C" fn $name(
            _: u32, _: u32, _: *const u8, _: u32, _: *mut u8, _: u32,
        ) -> i32 {
            core::arch::naked_asm!(
                "push {{r4-r7, lr}}",
                "mrs r4, CONTROL",
                "cmp r4, #2",
                "bne 1f",
                "ldr r6, [sp, #20]",
                "ldr r7, [sp, #24]",
                "movs r4, #0",
                "msr CONTROL, r4",
                "isb",
                "push {{r6, r7}}",
                "bl {handler}",
                "add sp, #8",
                "movs r4, #2",
                "msr CONTROL, r4",
                "isb",
                "pop {{r4-r7, pc}}",
                "1:",
                "movs r0, #1",
                "rsbs r0, r0, #0",
                "pop {{r4-r7, pc}}",
                handler = sym $handler,
            );
        }
    };
}

pub(crate) use kernel_dispatch;
