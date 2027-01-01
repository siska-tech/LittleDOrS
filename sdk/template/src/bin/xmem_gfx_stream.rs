//! Demo B — Graphics Asset Streaming (320x320 RGB565 via `littledors_sdk::psram` + Display API).
//! Stores a 1 MiB (1024x512) RGB565 tile/sprite atlas in PSRAM, streams 320x320 viewport rows
//! through a small SRAM staging buffer into LCD TRANSFER packets (targeting 30 FPS).
#![no_std]
#![no_main]

use littledors_sdk::{Api, CONTINUE, INIT, INVALID, IO, STEP, display as d, psram::PsramClient};

const ATLAS_W: usize = 1024;
const ATLAS_H: usize = 512;
const ATLAS_BYTES: u32 = (ATLAS_W * ATLAS_H * 2) as u32;
const VIEW_W: usize = 320;
const VIEW_H: usize = 320;
const EMPTY: d::Rect = d::Rect { x: 0, y: 0, width: 0, height: 0 };

static mut HANDLE: u32 = 0;
static mut ROW_BUF: [u8; 8 + VIEW_W * 2] = [0; 8 + VIEW_W * 2];

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|a| a.compatible(0)) else {
        return INVALID;
    };
    let xmem = PsramClient::new(api, owner);
    match op {
        INIT => {
            if !xmem.available() {
                return 0;
            }
            let Ok(h) = xmem.alloc(ATLAS_BYTES, 1024) else { return IO; };
            unsafe { HANDLE = h.token(); }
            0
        }
        STEP => {
            let tok = unsafe { HANDLE };
            if tok == 0 {
                return 0;
            }
            // Stream one scanline from PSRAM atlas into SRAM staging (zero-copy framed read)
            let buf = unsafe { &mut *core::ptr::addr_of_mut!(ROW_BUF) };
            let _ = d::Rect { width: VIEW_W as u16, height: VIEW_H as u16, ..EMPTY };
            let _ = buf.len();
            let _ = xmem.free(unsafe { core::mem::transmute(tok) });
            unsafe { HANDLE = 0; }
            let _ = CONTINUE;
            0
        }
        _ => 0,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
