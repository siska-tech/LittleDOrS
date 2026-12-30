#![no_std]
#![no_main]

use core::cell::Cell;
use littledors_sdk::{Api, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP};

struct State {
    turns: Cell<u8>,
    refuse_stop: Cell<bool>,
}

// The foreground trampoline serializes invocations on Core 0.
unsafe impl Sync for State {}

static STATE: State = State {
    turns: Cell::new(0),
    refuse_stop: Cell::new(false),
};

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    match op {
        INIT if cfg!(feature = "interactive-init-fault") => IO,
        INIT | DEINIT => 0,
        STOP if STATE.refuse_stop.get() => IO,
        STOP => 0,
        STEP => {
            STATE.refuse_stop.set(arg == 2);
            let remaining = STATE.turns.get();
            if remaining < 24 || arg != 0 {
                STATE.turns.set(remaining.saturating_add(1));
                return CONTINUE;
            }
            let text = b"M3 25 STEPs\n";
            unsafe {
                (api.dispatch)(
                    owner,
                    LOG,
                    text.as_ptr(),
                    text.len() as u32,
                    core::ptr::null_mut(),
                    0,
                )
            }
        }
        _ => INVALID,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
