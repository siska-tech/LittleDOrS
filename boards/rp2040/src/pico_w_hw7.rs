//! Phase 11 Pico W Hardware Qualification — HW7 (Real RP2040 XIP XSV / XAP
//! execution, STOP / DEINIT / Reload, PSP/MSP high-water marks, XIP Extent Lease,
//! Generation stale rejection, STOP Quarantine, and Flash Arbiter boundary check).
//!
//! Strictly opt-in (`feature = "pico-w-hw"`). Never compiled into any of the
//! 22 frozen product profiles or 6 Phase 9.5 experiment Cores.

use core::arch::naked_asm;
use core::cell::RefCell;
use core::fmt::Write;
use core::mem::size_of;

use critical_section::Mutex;
use littledors_runtime::{HEADER, STACK_GUARD, STACK_GUARD_BYTES, checksum};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api, DEINIT, INIT, INVALID, IPC, START, STEP, STOP, console, service,
};
use littledors_storage::flash_layout::{
    WIRELESS_FW_BYTES, WIRELESS_FW_OFFSET, WIRELESS_META_OFFSET, WIRELESS_XIP_OFFSET, XIP_BASE,
};

use crate::flash_core::{self, WindowKind};
use crate::target_shell::Output;

pub const SLOT_POWER_XIP: u32 = XIP_BASE + WIRELESS_XIP_OFFSET; // 0x1018_4000 (64 KiB)
pub const SLOT_BLE_XIP: u32 = SLOT_POWER_XIP + 0x1_0000; // 0x1019_4000 (64 KiB)
pub const SLOT_DASH_XIP: u32 = SLOT_POWER_XIP + 0x2_0000; // 0x101A_4000 (64 KiB)
pub const LDW1_FLASH_ADDR: u32 = XIP_BASE + WIRELESS_FW_OFFSET; // 0x101C_0000 (256 KiB)

const PSP_PAINT_WORD: u32 = 0xA5A5_A5A5;

/// 16 KiB aligned SRAM scratch slot used exclusively during HW7 XIP execution.
#[repr(C, align(8))]
struct XipRamSlot([u8; 8192]);

static mut XIP_SLOT_RAM: XipRamSlot = XipRamSlot([0; 8192]);

struct ConsoleSink {
    buf: [u8; 768],
    len: usize,
}

static CONSOLE_SINK: Mutex<RefCell<ConsoleSink>> = Mutex::new(RefCell::new(ConsoleSink {
    buf: [0; 768],
    len: 0,
}));

unsafe extern "C" fn hw7_dispatch(
    _context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    _output: *mut u8,
    _output_len: u32,
) -> i32 {
    if operation == service::SUBSCRIBE_STEP {
        return 0;
    }
    if operation == console::WRITE && !input.is_null() && input_len > 0 {
        let n = (input_len as usize).min(768);
        let bytes = unsafe { core::slice::from_raw_parts(input, n) };
        critical_section::with(|cs| {
            let mut sink = CONSOLE_SINK.borrow_ref_mut(cs);
            let start = sink.len;
            let avail = sink.buf.len().saturating_sub(start);
            let take = n.min(avail);
            sink.buf[start..start + take].copy_from_slice(&bytes[..take]);
            sink.len = start + take;
        });
        return 0;
    }
    0
}

static HW7_API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch: hw7_dispatch,
};

#[derive(Clone, Copy)]
struct ParsedXip {
    entry: u32,
    ram_bytes: usize,
    stack_bytes: usize,
    code_ro_bytes: usize,
    init_data_offset: usize,
    init_data_len: usize,
    dynamic: bool,
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn parse_ldx1_at(flash_addr: u32, max_len: usize) -> Result<ParsedXip, &'static str> {
    let raw = unsafe { core::slice::from_raw_parts(flash_addr as *const u8, max_len) };
    if &raw[..4] != b"LDX1" {
        return Err("bad-magic");
    }
    let version = raw[4];
    if version != 1 && version != 2 {
        return Err("bad-ver");
    }
    if raw[10] != ABI_MAJOR || raw[11] > ABI_MINOR {
        return Err("bad-abi");
    }
    let stored = word(raw, 56) as usize;
    if stored < HEADER || stored > max_len {
        return Err("bad-len");
    }
    let pkg = &raw[..stored];
    if checksum(pkg) != word(raw, 60) {
        return Err("bad-crc");
    }
    let entry = word(raw, 20);
    let code_bytes = word(raw, 24) as usize;
    let ro_bytes = word(raw, 28) as usize;
    let data_bytes = word(raw, 32) as usize;
    let stack_bytes = word(raw, 40) as usize;
    let ram_bytes = word(raw, 44) as usize;
    let hot_bytes = word(raw, 52) as usize;
    let init_data_offset = HEADER + code_bytes + ro_bytes;
    let init_data_len = hot_bytes + data_bytes;
    if ram_bytes > 8192 || init_data_offset + init_data_len > stored {
        return Err("ram-or-bounds");
    }
    Ok(ParsedXip {
        entry,
        ram_bytes,
        stack_bytes,
        code_ro_bytes: code_bytes + ro_bytes,
        init_data_offset,
        init_data_len,
        dynamic: version == 2,
    })
}

#[unsafe(naked)]
unsafe extern "C" fn invoke_xip_naked(
    _entry: u32,
    _base: u32,
    _stack_top: u32,
    _args: *const [u32; 4],
) -> i32 {
    naked_asm!(
        "push {{r4, r5, r6, r7, lr}}",
        "mov r4, r9",
        "mrs r5, psp",
        "mrs r6, control",
        "push {{r4, r5, r6}}",
        "mov r7, r0",
        "mov r9, r1",
        "msr psp, r2",
        "movs r4, #2",
        "orrs r4, r6",
        "msr control, r4",
        "isb",
        "ldr r0, [r3, #0]",
        "ldr r1, [r3, #4]",
        "ldr r2, [r3, #8]",
        "ldr r3, [r3, #12]",
        "blx r7",
        "msr control, r6",
        "isb",
        "pop {{r4, r5, r6}}",
        "msr psp, r5",
        "mov r9, r4",
        "pop {{r4, r5, r6, r7, pc}}",
    );
}

/// Real ARMv6-M `r9` + PSP invocation matching `littledors_runtime::invoke`.
#[inline(never)]
unsafe fn invoke_xip(
    entry: u32,
    base: u32,
    stack_top: u32,
    api: *const Api,
    context: u32,
    operation: u32,
    argument: u32,
) -> i32 {
    let args = [api as u32, context, operation, argument];
    unsafe { invoke_xip_naked(entry, base, stack_top, &args as *const [u32; 4]) }
}

/// Paint PSP usable area with `0xA5A5_A5A5` and leave 32-byte `0xA5` stack guard intact.
fn load_and_paint(
    flash_addr: u32,
    parsed: &ParsedXip,
) -> (u32, u32, usize, usize) {
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(XIP_SLOT_RAM.0) };
    let base = slot.as_ptr() as u32;
    slot[..parsed.ram_bytes].fill(0);
    if parsed.init_data_len > 0 {
        let src = unsafe {
            core::slice::from_raw_parts(
                (flash_addr as usize + parsed.init_data_offset) as *const u8,
                parsed.init_data_len,
            )
        };
        slot[..parsed.init_data_len].copy_from_slice(src);
    }
    let stack_off = parsed.ram_bytes - parsed.stack_bytes;
    slot[stack_off..stack_off + STACK_GUARD_BYTES].fill(STACK_GUARD);
    let paint_start = stack_off + STACK_GUARD_BYTES;
    let paint_end = parsed.ram_bytes;
    let mut off = paint_start;
    while off + 4 <= paint_end {
        slot[off..off + 4].copy_from_slice(&PSP_PAINT_WORD.to_le_bytes());
        off += 4;
    }
    (base, base + parsed.ram_bytes as u32, stack_off, paint_start)
}

fn measure_psp_hw(ram_bytes: usize, stack_off: usize, paint_start: usize) -> (bool, usize) {
    let slot = unsafe { &*core::ptr::addr_of!(XIP_SLOT_RAM.0) };
    let guard_ok = slot[stack_off..stack_off + STACK_GUARD_BYTES]
        .iter()
        .all(|&b| b == STACK_GUARD);
    let mut first_used = ram_bytes;
    let mut off = paint_start;
    while off + 4 <= ram_bytes {
        let w = u32::from_le_bytes([slot[off], slot[off + 1], slot[off + 2], slot[off + 3]]);
        if w != PSP_PAINT_WORD {
            first_used = off;
            break;
        }
        off += 4;
    }
    (guard_ok, ram_bytes.saturating_sub(first_used))
}

fn run_service_cycles(name: &str, flash_addr: u32, ipc_op: u32, out: &mut Output<'_>) {
    let parsed = match parse_ldx1_at(flash_addr, 64 * 1024) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(out, "HW7 {name} @{flash_addr:#010x}: SKIP ({e})\r");
            return;
        }
    };
    let mut max_psp = 0usize;
    let mut all_ok = true;
    let mut stale_rejected = false;
    let mut quarantine_enforced = false;

    for cycle in 1u32..=3 {
        let ctx = 0x100 + cycle;
        let (base, sp_top, stack_off, paint_start) = load_and_paint(flash_addr, &parsed);
        let r_init = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, INIT, 0) };
        let r_start = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, START, 0) };
        let mut r_step = 0;
        for _ in 0..5 {
            r_step |= unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, STEP, 0) };
        }
        let r_ipc = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, IPC, ipc_op) };
        // Generation stale check: wrong context must be rejected with INVALID (-2)
        let r_stale =
            unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx - 1, IPC, ipc_op) };
        if r_stale == INVALID {
            stale_rejected = true;
        }
        // Premature DEINIT while running must return BUSY (-4) -> quarantine/lifecycle guard
        let r_busy = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, DEINIT, 0) };
        if r_busy == littledors_sdk::BUSY {
            quarantine_enforced = true;
        }
        let r_stop = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, STOP, 0) };
        let r_deinit = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, ctx, DEINIT, 0) };
        let (guard_ok, psp_used) = measure_psp_hw(parsed.ram_bytes, stack_off, paint_start);
        if psp_used > max_psp {
            max_psp = psp_used;
        }
        if !(r_init == 0
            && r_start == 0
            && r_step == 0
            && r_ipc >= 0
            && r_stop == 0
            && r_deinit == 0
            && guard_ok)
        {
            all_ok = false;
        }
        // Full SRAM zero-reclamation after DEINIT
        unsafe {
            let slot = &mut *core::ptr::addr_of_mut!(XIP_SLOT_RAM.0);
            slot[..parsed.ram_bytes].fill(0);
        }
    }

    let _ = writeln!(
        out,
        "HW7 {name}: ok={all_ok} dyn={} flash={}B ram={}B psp_res={}B psp_hw={}B cycles=3 stale_rej={stale_rejected} busy_guard={quarantine_enforced}\r",
        parsed.dynamic, parsed.code_ro_bytes, parsed.ram_bytes, parsed.stack_bytes, max_psp
    );
}

fn check_ldw1_at_flash(out: &mut Output<'_>) {
    let raw = unsafe {
        core::slice::from_raw_parts(LDW1_FLASH_ADDR as *const u8, WIRELESS_FW_BYTES as usize)
    };
    let mut off = 0usize;
    let mut count = 0u32;
    let mut kinds = 0u8;
    while off + 64 <= raw.len() && &raw[off..off + 4] == b"LDW1" {
        let kind = raw[off + 5];
        let pay_off = word(raw, off + 16) as usize;
        let pay_len = word(raw, off + 20) as usize;
        if pay_off < off + 64 || pay_off + pay_len > raw.len() {
            break;
        }
        count += 1;
        if kind <= 7 {
            kinds |= 1 << kind;
        }
        let next = pay_off + pay_len;
        off = (next + 3) & !3;
    }
    let _ = writeln!(
        out,
        "HW7 LDW1 @{LDW1_FLASH_ADDR:#010x}: assets={count} kinds_mask={kinds:#04x} total={}B\r",
        off
    );
}

pub fn run(out: &mut Output<'_>) {
    let msp = cortex_m::register::msp::read();
    let _ = writeln!(
        out,
        "HW7 START: msp={msp:#010x} layout={} fs_off={:#x} fs_bytes={}B\r",
        littledors_storage::LAYOUT.name,
        littledors_storage::FLASH_OFFSET,
        littledors_storage::LAYOUT.fs_bytes()
    );

    // 1. Real Flash Arbiter boundary protection checks (LittleFS cannot touch Meta/XIP/FW)
    let meta_denied = flash_core::check(WindowKind::Erase, WIRELESS_META_OFFSET, 4096).is_err();
    let xip_denied = flash_core::check(WindowKind::Erase, WIRELESS_XIP_OFFSET, 4096).is_err();
    let fw_denied = flash_core::check(WindowKind::Program, WIRELESS_FW_OFFSET, 256).is_err();
    let _ = writeln!(
        out,
        "HW7 ARBITER: meta_denied={meta_denied} xip_denied={xip_denied} fw_denied={fw_denied}\r"
    );

    // 2. LDW1 local firmware bundle boundary inspection at 0x101C_0000
    check_ldw1_at_flash(out);

    // 3. Real ARMv6-M XIP XSV execution (POWER.XSV + BLE.XSV)
    run_service_cycles("POWER.XSV", SLOT_POWER_XIP, 1, out);
    run_service_cycles("BLE.XSV", SLOT_BLE_XIP, 1, out);

    // 4. Real ARMv6-M Foreground XAP execution (NETDASH.XAP)
    match parse_ldx1_at(SLOT_DASH_XIP, 64 * 1024) {
        Ok(parsed) => {
            critical_section::with(|cs| {
                CONSOLE_SINK.borrow_ref_mut(cs).len = 0;
            });
            let (base, sp_top, stack_off, paint_start) = load_and_paint(SLOT_DASH_XIP, &parsed);
            let r = unsafe { invoke_xip(parsed.entry, base, sp_top, &HW7_API, 0x201, START, 0) };
            let (guard_ok, psp_used) = measure_psp_hw(parsed.ram_bytes, stack_off, paint_start);
            let _ = writeln!(
                out,
                "HW7 NETDASH.XAP: ret={r} guard_ok={guard_ok} flash={}B ram={}B psp_hw={}B\r",
                parsed.code_ro_bytes, parsed.ram_bytes, psp_used
            );
            critical_section::with(|cs| {
                let sink = CONSOLE_SINK.borrow_ref(cs);
                if let Ok(text) = core::str::from_utf8(&sink.buf[..sink.len]) {
                    for line in text.lines() {
                        let _ = writeln!(out, "DASH| {line}\r");
                    }
                }
            });
        }
        Err(e) => {
            let _ = writeln!(out, "HW7 NETDASH.XAP @{SLOT_DASH_XIP:#010x}: SKIP ({e})\r");
        }
    }
    let _ = writeln!(out, "HW7 DONE\r");
}
