//! Demo D — Dictionary & File Cache (SDK `PsramCache` opt-in hot-block cache over PSRAM).
//! Demonstrates independent small random lookups (16 B) accelerated by a 4 KiB (8 x 512 B)
//! SRAM line cache with 0 B Core SRAM overhead.
#![no_std]
#![no_main]

use littledors_sdk::{Api, INIT, INVALID, IO, LOG, STEP, psram::{PsramCache, PsramClient}};

const DICT_BYTES: u32 = 64 * 1024;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|a| a.compatible(0)) else {
        return INVALID;
    };
    if op != STEP {
        return if op == INIT { 0 } else { 0 };
    }
    let xmem = PsramClient::new(api, owner);
    if !xmem.available() {
        return 0;
    }
    let Ok(dict) = xmem.alloc_buffer(DICT_BYTES, 1024) else { return IO; };
    if dict.fill(0, DICT_BYTES, 0x5A).is_err() {
        return IO;
    }
    let mut cache = PsramCache::<8, 512>::new(dict.as_region());
    let mut entry = [0u8; 16];
    let mut seed = 0x1234_5678u32;
    for i in 0..128u32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let off = if i % 5 != 0 { (seed >> 16) % (4096 - 16) } else { (seed >> 16) % (DICT_BYTES - 16) };
        if cache.read(off, &mut entry).is_err() || !entry.iter().all(|&b| b == 0x5A) {
            return IO;
        }
    }
    let msg = b"XMEM-DICT: 64KiB dict + 8x512B PsramCache OK\r\n";
    unsafe { (api.dispatch)(owner, LOG, msg.as_ptr(), msg.len() as u32, core::ptr::null_mut(), 0); }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
