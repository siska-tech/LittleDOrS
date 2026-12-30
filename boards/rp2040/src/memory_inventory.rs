//! Debugger-visible SRAM partition and committed module footprints.

use core::cell::RefCell;
use critical_section::Mutex;
use littledors_runtime::{
    APP_BASE, APP_BYTES, Loaded, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS, SHELL_BYTES,
    STACK_GUARD_BYTES,
};

#[repr(C)]
struct Inventory {
    signature: u32,
    physical: u32,
    core: u32,
    fixed_modules: u32,
    core1: u32,
    shared: u32,
    staging: u32,
    scratch: u32,
    spare: u32,
    allocated: u32,
    used_modules: u32,
    free: u32,
    largest: u32,
    quarantined_arena: u32,
    guard: u32,
    xip_mapped: u32,
    core_static: u32,
    core_msp_sample: u32,
    quarantined_fixed: u32,
    // Capacity, reserved, free, largest, isolated, manager, backend, staging,
    // active reserved bytes, and requested live bytes.
    extended: [u32; 10],
}

unsafe extern "C" {
    static __sdata: u8;
    static __euninit: u8;
    static _stack_start: u8;
}

#[unsafe(no_mangle)]
static LD_MEMORY_INVENTORY: Mutex<RefCell<Option<Inventory>>> = Mutex::new(RefCell::new(None));
static FIXED: Mutex<RefCell<[Fixed; SERVICE_SLOTS + 2]>> = Mutex::new(RefCell::new(
    [Fixed { used: 0, held: 0 }; SERVICE_SLOTS + 2],
));

#[derive(Clone, Copy)]
struct Fixed {
    used: u32,
    held: u32,
}

fn slot(base: u32) -> Option<(usize, usize)> {
    if base == crate::load_arena::shell_base() {
        return Some((SERVICE_SLOTS + 1, SHELL_BYTES));
    }
    if base == APP_BASE && !crate::load_arena::profile().expanded() {
        return Some((SERVICE_SLOTS, APP_BYTES));
    }
    let offset = base.checked_sub(SERVICE_BASE)? as usize;
    let index = offset / SERVICE_BYTES;
    (offset.is_multiple_of(SERVICE_BYTES) && index < crate::load_arena::fixed_service_limit())
        .then_some((index, SERVICE_BYTES))
}

pub fn loaded(image: Loaded) {
    if let Some((index, _)) = slot(image.base) {
        critical_section::with(|cs| {
            FIXED.borrow_ref_mut(cs)[index] = Fixed {
                used: image.bytes as u32,
                held: 0,
            };
        });
    }
    capture();
}

pub fn retired(image: Loaded, quiet: bool) {
    if let Some((index, bytes)) = slot(image.base) {
        critical_section::with(|cs| {
            let mut fixed = FIXED.borrow_ref_mut(cs);
            if quiet {
                fixed[index] = Fixed { used: 0, held: 0 };
            } else {
                fixed[index].held = bytes as u32;
            }
        });
    }
    capture();
}

pub fn capture() {
    let profile = crate::load_arena::profile();
    let pico2 = cfg!(littledors_rp2350);
    let rt = pico2 && !profile.expanded();
    let dynamic = pico2 || profile == littledors_runtime::boot::MemoryProfile::Minimal;
    let arena = dynamic.then(crate::load_arena::accounting);
    let allocated = arena.map_or(0, |value| value.allocated);
    let free = arena.map_or(0, |value| value.free.total);
    let fixed = SHELL_BYTES
        + SERVICE_BYTES * crate::load_arena::fixed_service_limit()
        + if profile.expanded() { 0 } else { APP_BYTES };
    let (fixed_used, fixed_count, quarantined_fixed) = critical_section::with(|cs| {
        FIXED
            .borrow_ref(cs)
            .iter()
            .fold((0, 0, 0), |(bytes, count, held), slot| {
                (
                    bytes + slot.used,
                    count + usize::from(slot.used != 0),
                    held + slot.held,
                )
            })
    });
    let physical = if pico2 { 520 * 1024 } else { 264 * 1024 };
    let core = 128 * 1024;
    let scratch = 8 * 1024;
    let (core1, shared, staging) = if rt {
        (16 * 1024, 72 * 1024, 16 * 1024)
    } else {
        (0, 0, 0)
    };
    let msp: u32;
    // Captures run on Core 0. This samples MSP, outside any module PSP frame.
    unsafe {
        core::arch::asm!("mrs {}, MSP", out(reg) msp, options(nomem, nostack, preserves_flags))
    };
    let snapshot = Inventory {
        signature: 0x4c44_4d49,
        physical,
        core,
        fixed_modules: fixed as u32,
        core1,
        shared,
        staging,
        scratch,
        spare: physical
            - core
            - fixed as u32
            - core1
            - shared
            - staging
            - scratch
            - allocated
            - free,
        allocated,
        used_modules: fixed_used + allocated,
        free,
        largest: arena.map_or(0, |value| value.free.largest),
        quarantined_arena: arena.map_or(0, |value| value.quarantined),
        guard: ((fixed_count + arena.map_or(0, |value| value.allocations)) * STACK_GUARD_BYTES)
            as u32
            + if rt { 1024 } else { 0 },
        #[cfg(littledors_xip)]
        xip_mapped: crate::capsule::mapped_bytes(),
        #[cfg(not(littledors_xip))]
        xip_mapped: 0,
        core_static: ((&raw const __euninit).addr() - (&raw const __sdata).addr()) as u32,
        core_msp_sample: ((&raw const _stack_start).addr() as u32).saturating_sub(msp),
        quarantined_fixed,
        #[cfg(littledors_extended)]
        extended: crate::extended_memory::inventory(),
        #[cfg(not(littledors_extended))]
        extended: [0; 10],
    };
    critical_section::with(|cs| LD_MEMORY_INVENTORY.borrow_ref_mut(cs).replace(snapshot));
}
