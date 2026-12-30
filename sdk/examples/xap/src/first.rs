// SPDX-License-Identifier: Apache-2.0
//! The smallest application: one line of text, with nothing but the ABI.
#![no_std]
#![no_main]

use littledors_sdk::{Api, INVALID, LOG, STEP};

/// The Core calls this for every step of the life of the application.
///
/// # Safety
/// Called by the Core only, with a live table of functions.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _argument: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    if op != STEP {
        return 0; // INIT, STOP and DEINIT: nothing to do
    }
    let text = b"Hello from LittleDOrS!\r\n";
    // SAFETY: the text lives longer than the call.
    unsafe { (api.dispatch)(owner, LOG, text.as_ptr(), text.len() as u32, core::ptr::null_mut(), 0) }
    // STEP returns 0: the application has ended. `CONTINUE` asks for another.
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
