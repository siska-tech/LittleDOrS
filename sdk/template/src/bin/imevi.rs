#![no_std]
#![no_main]

#[path = "../imevi/mod.rs"]
mod imevi;

use littledors_sdk::{Api, DEINIT, INIT, INVALID, IPC, START, STOP, UNSUPPORTED, ime};

static mut ENGINE: imevi::Server = imevi::Server::new();
static mut PHASE: u8 = 0;

fn call(api: &Api, context: u32, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            context,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    }
}

/// # Safety
/// The service loader serializes calls and supplies its current API table.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, context: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let engine = unsafe { &mut *core::ptr::addr_of_mut!(ENGINE) };
    let phase = unsafe { &mut *core::ptr::addr_of_mut!(PHASE) };
    match op {
        #[cfg(feature = "imevi-init-fail")]
        INIT => littledors_sdk::IO,
        #[cfg(feature = "imevi-stop-fail")]
        STOP => littledors_sdk::IO,
        #[cfg(not(feature = "imevi-init-fail"))]
        INIT if *phase == 0 => {
            *phase = 1;
            0
        }
        START if *phase == 1 => {
            *phase = 2;
            0
        }
        STOP | DEINIT => {
            engine.stop();
            *phase = 0;
            0
        }
        IPC if *phase == 2 => {
            let mut request = [0; 64];
            let size = call(api, context, ime::PULL, &[], &mut request);
            if size < 0 {
                return size;
            }
            let Some(request) = request.get(..size as usize) else {
                return INVALID;
            };
            let mut reply = [0; 64];
            match engine.request(arg, request, &mut reply) {
                Ok(len @ (4 | 16 | 20..=64)) => {
                    let status = call(api, context, ime::REPLY, &reply[..len], &mut []);
                    if status == 0 { len as i32 } else { status }
                }
                Ok(value) => value as i32,
                Err(error) => error,
            }
        }
        IPC => INVALID,
        _ => UNSUPPORTED,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
