#![no_std]
#![no_main]

use core::arch::global_asm;
use littledors_sdk as _;

global_asm!(
    concat!(
        ".equ sample_service, ",
        env!("LD_SAMPLE_SERVICE"),
        "\n",
        ".equ sample_call, ",
        env!("LD_SAMPLE_CALL"),
        "\n",
        ".equ sample_value, ",
        env!("LD_SAMPLE_VALUE"),
        "\n",
        include_str!("entry.S"),
        ".ascii \"",
        env!("LD_SAMPLE_LABEL"),
        "\"\n",
        "message_end:\n",
    ),
    options(raw)
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
