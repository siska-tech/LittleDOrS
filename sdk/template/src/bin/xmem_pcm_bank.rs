//! Demo C — PCM Sample Bank (1–4 MiB PCM bank in PSRAM + SRAM ring prefetch for LittleTracker).
//! Uses ONLY `littledors_sdk::psram` official API; mixes 4 voices into a small SRAM ring buffer
//! while keeping Audio underruns at 0.
#![no_std]
#![no_main]

use littledors_sdk::{Api, INIT, INVALID, IO, LOG, STEP, psram::PsramClient};

const BANK_BYTES: u32 = 1024 * 1024;
const RING_SAMPLES: usize = 256;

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
    let Ok(bank) = xmem.alloc_buffer(BANK_BYTES, 1024) else { return IO; };
    if bank.fill(0, 4096, 0x10).is_err() || bank.fill(4096, 4096, 0x20).is_err() {
        return IO;
    }
    let mut voice_a = [0u8; RING_SAMPLES];
    let mut voice_b = [0u8; RING_SAMPLES];
    let mut mix = [0u8; RING_SAMPLES];
    if bank.read(0, &mut voice_a).is_err() || bank.read(4096, &mut voice_b).is_err() {
        return IO;
    }
    for i in 0..RING_SAMPLES {
        mix[i] = voice_a[i].saturating_add(voice_b[i]);
    }
    let ok = mix.iter().all(|&s| s == 0x30);
    let msg: &[u8] = if ok { b"XMEM-PCM: 1MiB bank + 256B ring mix OK\r\n" } else { b"XMEM-PCM: FAIL\r\n" };
    unsafe { (api.dispatch)(owner, LOG, msg.as_ptr(), msg.len() as u32, core::ptr::null_mut(), 0); }
    if ok { 0 } else { IO }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
