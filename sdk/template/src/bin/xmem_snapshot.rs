//! Demo E — Application Snapshot (SDK Demonstrator, official `littledors_sdk::psram` API only).
//! Saves and restores a simulated 256 KiB XAP Arena into two PSRAM snapshot slots with FNV-1a
//! integrity verification. Does NOT implement OS-level XAP suspend/resume.
#![no_std]
#![no_main]

use littledors_sdk::{Api, INIT, INVALID, IO, LOG, STEP, psram::PsramClient};

const SNAP_BYTES: u32 = 256 * 1024;
const CHUNK: usize = 512;

fn fnv1a_update(mut h: u32, data: &[u8]) -> u32 {
    for &b in data {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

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
    let Ok(slot_a) = xmem.alloc_buffer(SNAP_BYTES, 4096) else { return IO; };
    let Ok(slot_b) = xmem.alloc_buffer(SNAP_BYTES, 4096) else { return IO; };

    let mut page = [0u8; CHUNK];
    let mut expect_hash = 0x811c_9dc5u32;
    let mut off = 0u32;
    while off < SNAP_BYTES {
        for (i, b) in page.iter_mut().enumerate() {
            *b = ((off + i as u32).wrapping_mul(37) ^ 0x5A) as u8;
        }
        expect_hash = fnv1a_update(expect_hash, &page);
        if slot_a.write(off, &page).is_err() { return IO; }
        off += CHUNK as u32;
    }
    if xmem.copy(slot_a.handle(), 0, slot_b.handle(), 0, SNAP_BYTES).is_err() {
        return IO;
    }
    let mut got_hash = 0x811c_9dc5u32;
    off = 0;
    while off < SNAP_BYTES {
        if slot_b.read(off, &mut page).is_err() { return IO; }
        got_hash = fnv1a_update(got_hash, &page);
        off += CHUNK as u32;
    }
    let msg: &[u8] = if got_hash == expect_hash {
        b"XMEM-SNAP: 256KiB 2-slot save/copy/restore OK\r\n"
    } else {
        b"XMEM-SNAP: INTEGRITY MISMATCH\r\n"
    };
    unsafe { (api.dispatch)(owner, LOG, msg.as_ptr(), msg.len() as u32, core::ptr::null_mut(), 0); }
    if got_hash == expect_hash { 0 } else { IO }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop { core::hint::spin_loop(); }
}
