#![no_std]
#![no_main]

#[path = "../imejp/asset.rs"]
mod asset;
#[path = "../imejp/mod.rs"]
mod imejp;

use littledors_sdk::{Api, DEINIT, INIT, INVALID, IPC, START, STOP, UNSUPPORTED, ime, io, vfs};

static mut ENGINE: imejp::Server = imejp::Server::new();
static mut PHASE: u8 = 0;
static mut FILE: asset::File = asset::File::new();

fn call(api: &Api, context: u32, operation: u32, input: &[u8], out: &mut [u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            context,
            operation,
            input.as_ptr(),
            input.len() as u32,
            out.as_mut_ptr(),
            out.len() as u32,
        )
    }
}

/// # Safety
/// The XSV loader serializes calls and supplies its active dispatch frame.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, context: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let engine = unsafe { &mut *core::ptr::addr_of_mut!(ENGINE) };
    let file = unsafe { &mut *core::ptr::addr_of_mut!(FILE) };
    let client = unsafe { vfs::Client::new(api, context) };
    let mut media = file.media(&client);
    let phase = unsafe { &mut *core::ptr::addr_of_mut!(PHASE) };
    match op {
        INIT if *phase == 0 => match client.discover() {
            Ok(()) => {
                *phase = 1;
                0
            }
            Err(error) => error,
        },
        START if *phase == 1 => {
            *phase = 2;
            0
        }
        STOP | DEINIT => {
            *phase = 3;
            engine.stop(&mut media).map_or_else(
                |error| error,
                |_| {
                    *phase = 0;
                    0
                },
            )
        }
        IPC if *phase == 3 => littledors_sdk::BUSY,
        IPC if *phase != 2 => INVALID,
        IPC => {
            let mut request = [0; 64];
            let size = call(api, context, ime::PULL, &[], &mut request);
            if size < 0 {
                return size;
            }
            let Some(request) = request.get(..size as usize) else {
                return INVALID;
            };
            let mut counter = [0; 8];
            let answer = call(api, context, io::MONOTONIC, &io::VERSION, &mut counter);
            if answer != 0 {
                return if answer < 0 { answer } else { INVALID };
            }
            let now = u64::from_le_bytes(counter);
            let mut reply = [0; 64];
            match engine.request(arg, request, &mut reply, &mut media, now) {
                Ok(len @ (4 | 16 | 20..=64)) => {
                    let status = call(api, context, ime::REPLY, &reply[..len], &mut []);
                    if status == 0 { len as i32 } else { status }
                }
                Ok(result) => result as i32,
                Err(error) => error,
            }
        }
        _ => UNSUPPORTED,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
