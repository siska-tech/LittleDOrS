use littledors_runtime::{APP_BYTES, Loaded, boot::MemoryProfile};
use littledors_sdk::{BUSY, INVALID, NOT_FOUND, UNSUPPORTED, memory_inventory as wire};

unsafe extern "C" {
    static __sdata: u8;
    static __euninit: u8;
    static _stack_start: u8;
}

fn region(id: u8) -> wire::Region {
    use littledors_runtime::{SERVICE_BYTES, SHELL_BYTES};
    let profile = crate::load_arena::profile();
    let pico2 = cfg!(littledors_rp2350);
    let realtime_map = pico2 && !profile.expanded();
    let mut parent = u8::MAX;
    let mut observed = wire::UNKNOWN;
    let bytes = match id {
        wire::CORE => 128 * 1024,
        wire::FIXED_XSV => (SERVICE_BYTES * crate::load_arena::fixed_service_limit()) as u32,
        wire::FIXED_XAP => {
            if profile.expanded() {
                0
            } else {
                APP_BYTES as u32
            }
        }
        wire::SHELL => SHELL_BYTES as u32,
        wire::ARENA => {
            if pico2 || profile == MemoryProfile::Minimal {
                let (accounting, _) = crate::load_arena::inventory(profile);
                observed = accounting.allocated;
                accounting.allocated + accounting.free.total
            } else {
                0
            }
        }
        wire::CORE1 => u32::from(realtime_map) * 16 * 1024,
        wire::SHARED_IPC_PCM => u32::from(realtime_map) * 72 * 1024,
        wire::DMA_STAGING => u32::from(realtime_map) * 16 * 1024,
        wire::SCRATCH => 8 * 1024,
        wire::SPARE => spare_bytes(profile),
        wire::STATIC_SRAM => {
            parent = wire::CORE;
            ((&raw const __euninit).addr() - (&raw const __sdata).addr()) as u32
        }
        wire::LITTLEFS_HEAP => {
            parent = wire::STATIC_SRAM;
            observed = crate::storage_heap::reserved_live_bytes();
            crate::storage_heap::FS_HEAP_BYTES as u32
        }
        wire::PSRAM_METADATA => {
            parent = wire::STATIC_SRAM;
            #[cfg(littledors_extended)]
            {
                crate::extended_memory::METADATA_BYTES
            }
            #[cfg(not(littledors_extended))]
            {
                0
            }
        }
        wire::PSRAM_STAGING => {
            parent = wire::MSP_SAMPLE;
            #[cfg(littledors_extended)]
            {
                littledors_runtime::extended_memory::STAGING_BYTES as u32
            }
            #[cfg(not(littledors_extended))]
            {
                0
            }
        }
        wire::MSP_SAMPLE => {
            parent = wire::CORE;
            let sp: u32;
            unsafe {
                core::arch::asm!("mrs {}, MSP", out(reg) sp, options(nomem, nostack, preserves_flags))
            };
            let top = (&raw const _stack_start).addr() as u32;
            observed = top.saturating_sub(sp);
            top.saturating_sub((&raw const __euninit).addr() as u32)
        }
        wire::FLASH_DEVICE => flash_physical(),
        wire::FLASH_OS => {
            parent = wire::FLASH_DEVICE;
            littledors_storage::FLASH_OFFSET
        }
        wire::FLASH_LITTLEFS => {
            parent = wire::FLASH_DEVICE;
            littledors_storage::IMAGE_SIZE as u32
        }
        wire::FLASH_EXTENTS => {
            parent = wire::FLASH_DEVICE;
            if cfg!(littledors_xip) {
                XIP_WINDOW_BYTES
            } else {
                0
            }
        }
        wire::FLASH_OTHER => {
            parent = wire::FLASH_DEVICE;
            if cfg!(littledors_xip) {
                flash_physical()
                    - littledors_storage::FLASH_OFFSET
                    - littledors_storage::IMAGE_SIZE as u32
                    - XIP_WINDOW_BYTES
            } else {
                wire::UNKNOWN
            }
        }
        _ => unreachable!(),
    };
    wire::Region {
        id,
        parent,
        capabilities: match id {
            wire::SHARED_IPC_PCM if bytes != 0 => wire::SHARED | wire::CPU_MAPPED | wire::VOLATILE,
            wire::DMA_STAGING if bytes != 0 => {
                wire::DMA_ACCESSIBLE | wire::CPU_MAPPED | wire::VOLATILE
            }
            wire::FLASH_EXTENTS if bytes != 0 => wire::CPU_MAPPED | wire::EXECUTABLE,
            _ => 0,
        },
        bytes,
        observed,
    }
}

// XIP slot 1 is not selectable by the loader.
const XIP_WINDOW_BYTES: u32 =
    (littledors_runtime::xip::SLOTS as u32 - 1) * littledors_runtime::xip::SLOT_BYTES;

fn flash_physical() -> u32 {
    #[cfg(feature = "pico-w-hw")]
    {
        littledors_storage::flash_layout::PICO_W_FLASH_BYTES
    }
    #[cfg(littledors_xip)]
    {
        crate::capsule::FLASH_BYTES
    }
    #[cfg(not(any(littledors_xip, feature = "pico-w-hw")))]
    {
        wire::UNKNOWN
    }
}

fn spare_bytes(profile: MemoryProfile) -> u32 {
    if cfg!(littledors_rp2350) {
        8 * 1024
    } else if profile == MemoryProfile::Minimal {
        0
    } else {
        16 * 1024
    }
}

fn summarize(kind: u8) -> wire::Summary {
    let profile = crate::load_arena::profile();
    let mut summary = wire::Summary {
        kind,
        profile: match profile {
            MemoryProfile::Standard => wire::STANDARD,
            MemoryProfile::Minimal => wire::MINIMAL,
            MemoryProfile::General => wire::GENERAL,
            MemoryProfile::LargeApp => wire::LARGE_APP,
        },
        state: wire::UNSUPPORTED,
        capabilities: 0,
        physical: 0,
        reserved: 0,
        live: 0,
        free: 0,
        largest: 0,
        isolated: 0,
        largest_allocatable: 0,
        requested: 0,
    };
    match kind {
        wire::FAST => {
            let pico2 = cfg!(littledors_rp2350);
            summary.state = wire::ONLINE;
            summary.capabilities = wire::CPU_MAPPED | wire::VOLATILE | wire::EXECUTABLE;
            summary.physical = if pico2 { 520 * 1024 } else { 264 * 1024 };
            summary.reserved = summary.physical - spare_bytes(profile);
            // FAST dynamic occupancy describes the arena. Static and fixed
            // reservations are reported separately through REGION and MODULE.
            summary.requested = wire::UNKNOWN;
            if pico2 || profile == MemoryProfile::Minimal {
                let (accounting, largest) = crate::load_arena::inventory(profile);
                summary.live = accounting.allocated - accounting.quarantined;
                summary.free = accounting.free.total;
                summary.largest = accounting.free.largest;
                summary.isolated = accounting.quarantined;
                summary.largest_allocatable = largest;
            }
            let (can_run, fixed_busy) = crate::native_probe::foreground_state();
            if !can_run {
                summary.largest_allocatable = 0;
            } else if !profile.expanded() && !fixed_busy {
                summary.largest_allocatable = summary.largest_allocatable.max(APP_BYTES as u32);
            }
        }
        #[cfg(littledors_extended)]
        wire::EXTENDED => crate::extended_memory::summarize(&mut summary),
        wire::XIP => {
            summary.physical = flash_physical();
            #[cfg(littledors_xip)]
            {
                let (mapped, windows, held) = crate::capsule::flash_inventory();
                use littledors_runtime::xip::SLOT_BYTES;
                summary.state = wire::ONLINE;
                summary.capabilities = wire::CPU_MAPPED | wire::EXECUTABLE;
                summary.reserved = windows * SLOT_BYTES;
                summary.live = mapped;
                summary.free = XIP_WINDOW_BYTES - summary.reserved;
                summary.largest = if summary.free == 0 { 0 } else { SLOT_BYTES };
                summary.isolated = held * SLOT_BYTES;
                summary.requested = wire::UNKNOWN;
            }
        }
        _ => {}
    }
    summary
}

pub unsafe fn dispatch(
    image: Loaded,
    caller: (u8, u32, Option<&crate::target_shell::Console>),
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if operation == wire::DISCOVER {
        return if input_len == 0 && output_len == 0 {
            wire::PROTOCOL_1_0
        } else {
            INVALID
        };
    }
    let (request_len, len) = match operation {
        wire::SUMMARY => (4, wire::SUMMARY_BYTES),
        wire::REGION => (4, wire::REGION_BYTES),
        wire::SPAN => (6, wire::SPAN_BYTES),
        wire::MODULE => (4, wire::MODULE_BYTES),
        _ => return UNSUPPORTED,
    };
    if input_len != request_len as u32
        || output_len != len as u32
        || !image.allows_buffer(input.addr(), request_len, false)
        || !image.allows_buffer(output.addr(), len, true)
        || (input.addr() < output.addr() + len && output.addr() < input.addr() + request_len)
    {
        return INVALID;
    }
    let request = unsafe { core::slice::from_raw_parts(input, request_len) };
    if request[..2] != wire::VERSION {
        return UNSUPPORTED;
    }
    if request[2] as usize != request_len {
        return INVALID;
    }
    match operation {
        wire::SUMMARY if request[3] <= wire::XIP => unsafe {
            output
                .cast::<[u8; wire::SUMMARY_BYTES]>()
                .write(summarize(request[3]).encode());
        },
        wire::REGION if request[3] <= wire::FLASH_OTHER => unsafe {
            output
                .cast::<[u8; wire::REGION_BYTES]>()
                .write(region(request[3]).encode());
        },
        wire::MODULE if request[3] < (2 + littledors_runtime::SERVICE_SLOTS) as u8 => {
            let index = request[3];
            let (kind, id, console) = caller;
            let record = if index == 0 {
                Some((kind, id, image))
            } else {
                if index >= 2 && !crate::native_services::supervision_available() {
                    return BUSY;
                }
                let Some(console) = console else {
                    return UNSUPPORTED;
                };
                console.inventory_module(index)
            };
            let Some((kind, service_id, module)) = record else {
                return NOT_FOUND;
            };
            let region = if crate::load_arena::contains(module.base) {
                wire::ARENA
            } else {
                match kind {
                    wire::SHELL_MODULE => wire::SHELL,
                    wire::XSV_MODULE => wire::FIXED_XSV,
                    _ => wire::FIXED_XAP,
                }
            };
            let record = wire::Module {
                index,
                kind,
                service_id,
                region,
                format: module.format,
                bytes: module.bytes as u32,
                stack: module.stack_top - module.stack_bottom,
            }
            .encode();
            unsafe { output.cast::<[u8; wire::MODULE_BYTES]>().write(record) };
        }
        wire::SPAN if request[4] <= 1 && request[3] <= wire::EXTENDED => {
            let isolated = request[4] != 0;
            let index = request[5] as usize;
            let span = if request[3] == wire::FAST {
                crate::load_arena::inventory_span(isolated, index)
            } else {
                #[cfg(littledors_extended)]
                {
                    crate::extended_memory::inventory_span(isolated, index)
                }
                #[cfg(not(littledors_extended))]
                {
                    return UNSUPPORTED;
                }
            };
            let Some((offset, bytes)) = span else {
                return NOT_FOUND;
            };
            let mut result = [0; wire::SPAN_BYTES];
            result[..4].copy_from_slice(&offset.to_le_bytes());
            result[4..].copy_from_slice(&bytes.to_le_bytes());
            unsafe { output.cast::<[u8; wire::SPAN_BYTES]>().write(result) };
        }
        _ => return INVALID,
    }
    len as i32
}
