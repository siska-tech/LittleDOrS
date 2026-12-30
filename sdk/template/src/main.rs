#![no_std]
#![no_main]

use littledors_sdk::{Api, INVALID};
#[cfg(feature = "device-probe")]
mod device_probe;
#[cfg(feature = "io-probe")]
mod io_probe;
#[cfg(feature = "pkg")]
mod pkg;
#[cfg(feature = "native-shell")]
mod shell;
#[cfg(any(
    feature = "edit",
    feature = "filemgr",
    feature = "hexdump",
    feature = "crc"
))]
mod standard_apps;
#[cfg(any(
    feature = "storage-card",
    feature = "storage-fat",
    feature = "storage-probe",
    feature = "storage-control"
))]
mod storage;
#[cfg(feature = "terminal-probe")]
mod terminal_probe;
#[cfg(any(feature = "vfs-probe", feature = "vfs-service"))]
mod vfs_probe;

#[cfg(hybrid_runtime)]
#[inline(never)]
fn hybrid_cold(value: u32) -> u32 {
    static BIAS: u32 = 3;
    value.wrapping_add(unsafe { core::ptr::read_volatile(&BIAS) })
}

#[cfg(hybrid_runtime)]
#[inline(never)]
#[unsafe(link_section = ".hot")]
fn hybrid_leaf(value: u32) -> u32 {
    value.wrapping_add(1)
}

#[cfg(hybrid_runtime)]
#[inline(never)]
#[unsafe(link_section = ".hot")]
fn hybrid_hot(value: u32) -> u32 {
    hybrid_leaf(hybrid_cold(value))
}

const _: () = assert!(size_of::<Api>() == 8 && core::mem::offset_of!(Api, dispatch) == 4);

/// # Safety
/// Core passes its live, aligned API table for this call.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(
    api: *const Api,
    context: u32,
    operation: u32,
    _argument: u32,
) -> i32 {
    // The runtime link contract guarantees a live aligned API table.
    let Some(api) = (unsafe { api.as_ref() }) else {
        return INVALID;
    };
    if !api.compatible(0) {
        return INVALID;
    }
    #[cfg(hybrid_runtime)]
    if matches!(
        operation,
        littledors_sdk::INIT | littledors_sdk::STEP | littledors_sdk::IPC
    ) {
        static mut CALL: fn(u32) -> u32 = hybrid_hot;
        let call = unsafe { core::ptr::read_volatile(&raw const CALL) };
        if call(33) != 37 || hybrid_hot(33) != 37 || hybrid_cold(34) != 37 {
            return INVALID;
        }
    }
    #[cfg(feature = "device-probe")]
    return device_probe::entry(api, context, operation, _argument);
    #[cfg(feature = "terminal-probe")]
    return terminal_probe::entry(api, context, operation);
    #[cfg(feature = "native-shell")]
    return shell::entry(api, context, operation);
    #[cfg(any(feature = "vfs-probe", feature = "vfs-service"))]
    return vfs_probe::entry(api, context, operation, _argument);
    #[cfg(feature = "io-probe")]
    return io_probe::entry(api, context, operation, _argument);
    #[cfg(feature = "pkg")]
    return pkg::entry(api, context, operation, _argument);
    #[cfg(any(
        feature = "edit",
        feature = "filemgr",
        feature = "hexdump",
        feature = "crc"
    ))]
    return standard_apps::entry(api, context, operation, _argument);
    #[cfg(any(
        feature = "storage-card",
        feature = "storage-fat",
        feature = "storage-probe",
        feature = "storage-control"
    ))]
    return storage::entry(api, context, operation, _argument);
    #[cfg(not(any(
        feature = "terminal-probe",
        feature = "device-probe",
        feature = "native-shell",
        feature = "vfs-probe",
        feature = "vfs-service",
        feature = "io-probe",
        feature = "pkg",
        feature = "edit",
        feature = "filemgr",
        feature = "hexdump",
        feature = "crc",
        feature = "storage-card",
        feature = "storage-fat",
        feature = "storage-probe",
        feature = "storage-control"
    )))]
    return example(api, context, operation, _argument);
}

#[cfg(not(any(
    feature = "terminal-probe",
    feature = "device-probe",
    feature = "native-shell",
    feature = "vfs-probe",
    feature = "vfs-service",
    feature = "io-probe",
    feature = "pkg",
    feature = "edit",
    feature = "filemgr",
    feature = "hexdump",
    feature = "crc",
    feature = "storage-card",
    feature = "storage-fat",
    feature = "storage-probe",
    feature = "storage-control"
)))]
fn example(api: &Api, context: u32, operation: u32, argument: u32) -> i32 {
    if cfg!(feature = "service") && operation == littledors_sdk::IPC {
        return (argument & i32::MAX as u32) as i32;
    }
    if !cfg!(feature = "service") && operation == littledors_sdk::STEP {
        let message = b"External Rust XAP";
        let status = unsafe {
            (api.dispatch)(
                context,
                littledors_sdk::LOG,
                message.as_ptr(),
                message.len() as u32,
                core::ptr::null_mut(),
                0,
            )
        };
        if status != 0 || !cfg!(feature = "ipc-example") {
            return status;
        }
        let name = b"EXTERNAL";
        return unsafe {
            (api.dispatch)(
                context,
                littledors_sdk::CALL,
                name.as_ptr(),
                name.len() as u32,
                core::ptr::null_mut(),
                0,
            )
        };
    }
    0
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
