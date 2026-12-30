#![no_std]
#![no_main]

use littledors_sdk::{Api, INVALID, LOG, STEP, UNSUPPORTED, extended_memory, memory_inventory as wire};

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, operation: u32, _: u32) -> i32 {
    if operation != STEP {
        return 0;
    }
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let call = |op, input: &[u8], output: &mut [u8]| unsafe {
        (api.dispatch)(owner, op, input.as_ptr(), input.len() as u32,
                       output.as_mut_ptr(), output.len() as u32)
    };
    if call(wire::DISCOVER, &[], &mut []) != wire::PROTOCOL_1_0 {
        return INVALID;
    }
    let summary = |kind| {
        let mut reply = [0; wire::SUMMARY_BYTES];
        let size = call(wire::SUMMARY, &[1, 0, 4, kind], &mut reply);
        (size == reply.len() as i32).then(|| wire::Summary::decode(&reply)).flatten()
    };
    for kind in wire::FAST..=wire::XIP {
        let Some(row) = summary(kind) else { return INVALID };
        if row.kind != kind || row.profile > wire::LARGE_APP || row.largest > row.free ||
            (kind == wire::FAST && row.capabilities & wire::CPU_MAPPED == 0)
        {
            return INVALID;
        }
    }
    let mut reply = [0; wire::SUMMARY_BYTES];
    if call(wire::SUMMARY, &[1, 0, 4, 255], &mut reply) != INVALID ||
        call(wire::SUMMARY, &[1, 0, 4, wire::FAST], &mut reply[..39]) != INVALID ||
        call(wire::SUMMARY, &[2, 0, 4, wire::FAST], &mut reply) != UNSUPPORTED
    {
        return INVALID;
    }
    let Some(before) = summary(wire::EXTENDED) else { return INVALID };
    if before.state == wire::ONLINE {
        let mut handle = [0; 4];
        if call(extended_memory::ALLOCATE, &[19, 0, 0, 0, 8, 0, 0, 0], &mut handle) != 4 {
            return INVALID;
        }
        let changed = summary(wire::EXTENDED).is_some_and(|after| {
            after.reserved.checked_sub(before.reserved) == Some(24) &&
                before.free.checked_sub(after.free) == Some(24) &&
                after.requested.checked_sub(before.requested) == Some(19)
        });
        if call(extended_memory::RELEASE, &handle, &mut []) != 0 || !changed ||
            summary(wire::EXTENDED) != Some(before)
        {
            return INVALID;
        }
    } else if before.largest_allocatable != 0 {
        return INVALID;
    }
    call(LOG, b"Rust memory inventory OK", &mut [])
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
