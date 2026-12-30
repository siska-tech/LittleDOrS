#![no_std]
#![no_main]

use littledors_sdk::{Api, DEINIT, INIT, INVALID, IO, LOG, STEP, UNSUPPORTED};

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
unsafe extern "C" {
    static MODULE_BASE: u8;
    static __mapped_end: u8;
}

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
const STACK_BYTES: usize = 1024;

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
static mut REPORT: [u8; 73] =
    *b"MEM: image=0x00000000 stack-budget=0x00000400 probe-used=0x00000000 bytes";

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
fn fixed_memory_step(api: &Api, context: u32, argument: u32) -> i32 {
    use littledors_sdk::memory_inventory as wire;

    // Check before entering the formatting path. Older Thumb host runners
    // accept the legacy probe but do not emulate its newer formatting code.
    let status = unsafe {
        (api.dispatch)(
            context,
            wire::DISCOVER,
            core::ptr::null(),
            0,
            core::ptr::null_mut(),
            0,
        )
    };
    if status != wire::PROTOCOL_1_0 {
        return memory_report(api, context);
    }
    inventory_report(api, context, argument)
}

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
fn write_hex(mut number: usize, output: &mut [u8]) {
    for byte in output.iter_mut().rev() {
        *byte = b"0123456789abcdef"[number & 15];
        number >>= 4;
    }
}

#[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
fn memory_report(api: &Api, context: u32) -> i32 {
    let base = (&raw const MODULE_BASE).addr();
    let stack_bottom = (&raw const __mapped_end).addr();
    let stack_top = stack_bottom + STACK_BYTES;
    let mut stack_probe = 0_u8;
    let probe = (&raw mut stack_probe).addr();
    if !(stack_bottom..stack_top).contains(&probe) {
        return IO;
    }
    // The entry is serialized and LOG borrows this buffer synchronously.
    let report = unsafe { &mut *(&raw mut REPORT) };
    write_hex(stack_bottom - base, &mut report[13..21]);
    write_hex(stack_top - probe, &mut report[59..67]);
    log(api, context, report)
}

#[cfg(feature = "inventory-relocatable")]
fn memory_report(api: &Api, context: u32) -> i32 {
    log(api, context, b"Memory inventory unavailable")
}

#[cfg(not(feature = "memory-app"))]
static mut BSS_PROBE: u32 = 0;

#[cfg(not(feature = "memory-app"))]
fn diagnostic_report(api: &Api, context: u32) -> i32 {
    // The module loader must reinitialize BSS every time this XAP is loaded.
    let probe = &raw mut BSS_PROBE;
    if unsafe { probe.read_volatile() } != 0 {
        return IO;
    }
    unsafe { probe.write_volatile(1) };

    let mut crc = u32::MAX;
    for byte in b"123456789" {
        // Volatile reads keep the on-target calculation in the executable.
        crc ^= u32::from(unsafe { (byte as *const u8).read_volatile() });
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    if !crc != 0xcbf4_3926 {
        return IO;
    }
    log(
        api,
        context,
        b"DIAG: ABI, zeroed BSS, CRC32 known answer OK",
    )
}

fn log(api: &Api, context: u32, message: &[u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            context,
            LOG,
            message.as_ptr(),
            message.len() as u32,
            core::ptr::null_mut(),
            0,
        )
    }
}

#[cfg(feature = "memory-app")]
#[inline(always)]
fn read_record(api: &Api, context: u32, operation: u32, request: &[u8], bytes: &mut [u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            context,
            operation,
            request.as_ptr(),
            request.len() as u32,
            bytes.as_mut_ptr(),
            bytes.len() as u32,
        )
    }
}

/// # Safety
/// Core supplies a live ABI table and a single, serialized module lifetime.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(
    api: *const Api,
    context: u32,
    operation: u32,
    argument: u32,
) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }) else {
        return INVALID;
    };
    if !api.compatible(0) {
        return INVALID;
    }
    match operation {
        INIT | DEINIT => 0,
        #[cfg(all(feature = "memory-app", not(feature = "inventory-relocatable")))]
        STEP => fixed_memory_step(api, context, argument),
        #[cfg(feature = "inventory-relocatable")]
        STEP => inventory_report(api, context, argument),
        #[cfg(not(feature = "memory-app"))]
        STEP => {
            let _ = argument;
            diagnostic_report(api, context)
        }
        _ => UNSUPPORTED,
    }
}

#[cfg(feature = "memory-app")]
#[inline(never)]
fn inventory_report(api: &Api, context: u32, argument: u32) -> i32 {
    use littledors_sdk::memory_inventory as wire;

    if argument == 4 {
        return log(api, context, b"MEM [ /C | /D | /F | /? ]\r\nMEM /C <index> shows a module (0 current, 1 Shell, 2-5 XSV).\r\nMEM /F <index> shows free and isolated spans, starting at 0.");
    }
    if matches!(argument, 1 | 2) {
        return region_report(api, context, argument == 2);
    }
    if (0x100..=0x1ff).contains(&argument) {
        return span_report(api, context, argument as u8);
    }
    if (0x200..=0x205).contains(&argument) {
        return module_report(api, context, argument as u8);
    }
    if !matches!(argument, 0 | 3) {
        return INVALID;
    }
    let mut line = Line::new();
    for kind in wire::FAST..=wire::XIP {
        if argument == 3 && kind == wire::XIP {
            break;
        }
        let request = [1, 0, 4, kind];
        let mut bytes = [0; wire::SUMMARY_BYTES];
        let status = read_record(api, context, wire::SUMMARY, &request, &mut bytes);
        if status == UNSUPPORTED && kind == wire::FAST {
            return memory_report(api, context);
        }
        let Some(row) = (status == bytes.len() as i32)
            .then(|| wire::Summary::decode(&bytes))
            .flatten()
        else {
            return IO;
        };
        line.used = 0;
        match kind {
            wire::FAST => line.push("Internal SRAM: "),
            wire::EXTENDED => line.push("PSRAM: "),
            _ => line.push("Flash mapped: "),
        }
        if argument == 3 {
            line.push("free ");
            line.number(row.free);
            line.push(" B, largest ");
            line.number(row.largest);
            line.push(" B");
        } else if kind == wire::FAST {
            line.number(row.physical);
            line.push(" B total, ");
            line.number(row.free);
            line.push(" B arena free");
        } else if row.physical == wire::UNKNOWN {
            line.push("capacity unknown");
        } else if kind == wire::XIP {
            line.number(row.physical);
            line.push(" B Flash, ");
            line.number(row.free);
            line.push(" B unleased windows");
        } else {
            line.number(row.physical);
            line.push(" B detected, ");
            line.number(row.free);
            line.push(" B ledger free");
        }
        if argument == 3 || kind == wire::EXTENDED || row.physical == wire::UNKNOWN {
            line.state(row.state);
        }
        if line.send(api, context) < 0 {
            return IO;
        }
        if argument == 3 && kind == wire::EXTENDED {
            line.used = 0;
            line.push("PSRAM: isolated ");
            line.number(row.isolated);
            line.push(" B, allocatable ");
            line.number(row.largest_allocatable);
            line.push(" B");
            if line.send(api, context) < 0 {
                return IO;
            }
        }
        if kind == wire::FAST && argument == 0 {
            let profile = match row.profile {
                wire::LARGE_APP => "LARGE APP",
                wire::GENERAL => "GENERAL",
                wire::MINIMAL => "MINIMAL",
                _ => "STANDARD",
            };
            line.used = 0;
            line.push("Profile ");
            line.push(profile);
            line.push(", largest XAP placement ");
            line.number(row.largest_allocatable);
            line.push(" B");
            if line.send(api, context) < 0 {
                return IO;
            }
        }
    }
    0
}

#[cfg(feature = "memory-app")]
fn module_report(api: &Api, context: u32, index: u8) -> i32 {
    use littledors_sdk::{NOT_FOUND, memory_inventory as wire};

    let request = [1, 0, 4, index];
    let mut bytes = [0; wire::MODULE_BYTES];
    let status = read_record(api, context, wire::MODULE, &request, &mut bytes);
    if status == NOT_FOUND {
        return log(api, context, b"Module slot empty");
    }
    if status != bytes.len() as i32 {
        return IO;
    }
    let Some(row) = wire::Module::decode(&bytes) else {
        return IO;
    };
    let mut line = Line::new();
    match row.kind {
        wire::SHELL_MODULE => line.push("Shell "),
        wire::XAP_MODULE => line.push("XAP "),
        _ => {
            line.push("XSV ");
            line.number(row.service_id);
            line.push(" ");
        }
    }
    match row.format {
        wire::RAM => line.push("RAM"),
        wire::LZDM => line.push("LZDM"),
        wire::FLASH_XIP => line.push("XIP"),
        wire::HYBRID => line.push("Hybrid"),
        _ => line.push("unknown format"),
    }
    if row.region == wire::ARENA {
        line.push(" arena: ");
    } else {
        line.push(" fixed: ");
    }
    line.number(row.bytes);
    line.push(" B, PSP ");
    line.number(row.stack);
    line.push(" B");
    line.send(api, context)
}

#[cfg(feature = "memory-app")]
fn span_report(api: &Api, context: u32, index: u8) -> i32 {
    use littledors_sdk::{NOT_FOUND, memory_inventory as wire};

    let mut line = Line::new();
    let mut found = false;
    for kind in wire::FAST..=wire::EXTENDED {
        for isolated in 0..=1 {
            let request = [1, 0, 6, kind, isolated, index];
            let mut bytes = [0; wire::SPAN_BYTES];
            let status = read_record(api, context, wire::SPAN, &request, &mut bytes);
            if matches!(status, NOT_FOUND | UNSUPPORTED) {
                continue;
            }
            if status != bytes.len() as i32 {
                return IO;
            }
            let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            let size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            found = true;
            line.used = 0;
            if kind == wire::FAST {
                line.push("SRAM arena ");
            } else {
                line.push("PSRAM ");
            }
            if isolated == 0 {
                line.push("free +");
            } else {
                line.push("isolated +");
            }
            line.number(offset);
            line.push(" B, length ");
            line.number(size);
            line.push(" B");
            if line.send(api, context) < 0 {
                return IO;
            }
        }
    }
    if found {
        0
    } else {
        log(api, context, b"No spans at this index")
    }
}

#[cfg(feature = "memory-app")]
fn region_report(api: &Api, context: u32, details: bool) -> i32 {
    use littledors_sdk::memory_inventory as wire;

    let indices = if details {
        wire::STATIC_SRAM..=wire::PSRAM_STAGING
    } else {
        wire::CORE..=wire::SPARE
    };
    let mut line = Line::new();
    for id in indices {
        let request = [1, 0, 4, id];
        let mut bytes = [0; wire::REGION_BYTES];
        let status = read_record(api, context, wire::REGION, &request, &mut bytes);
        if status != bytes.len() as i32 {
            return status;
        }
        let Some(row) = wire::Region::decode(&bytes) else {
            return IO;
        };
        line.used = 0;
        match id {
            wire::CORE => line.push("Core "),
            wire::FIXED_XSV => line.push("Fixed XSV "),
            wire::FIXED_XAP => line.push("Fixed XAP "),
            wire::SHELL => line.push("Shell "),
            wire::ARENA => line.push("Arena "),
            wire::CORE1 => line.push("Core 1 "),
            wire::SHARED_IPC_PCM => line.push("IPC/PCM "),
            wire::DMA_STAGING => line.push("DMA staging "),
            wire::SCRATCH => line.push("Scratch "),
            wire::SPARE => line.push("Unassigned "),
            wire::STATIC_SRAM => line.push("Core static "),
            wire::LITTLEFS_HEAP => line.push("  FS heap "),
            wire::MSP_SAMPLE => line.push("MSP budget "),
            wire::PSRAM_METADATA => line.push("PSRAM Core metadata "),
            wire::PSRAM_STAGING => line.push("PSRAM MSP staging "),
            _ => return INVALID,
        }
        line.number(row.bytes);
        line.push(" B");
        if id == wire::MSP_SAMPLE {
            line.push(", sampled ");
            line.number(row.observed);
            line.push(" B");
        } else if id == wire::LITTLEFS_HEAP {
            line.push(", used ");
            line.number(row.observed);
            line.push(" B");
        }
        if line.send(api, context) < 0 {
            return IO;
        }
    }
    if details {
        let mut bytes = [0; wire::SUMMARY_BYTES];
        let request = [1, 0, 4, wire::EXTENDED];
        if read_record(api, context, wire::SUMMARY, &request, &mut bytes) != bytes.len() as i32 {
            return IO;
        }
        let Some(row) = wire::Summary::decode(&bytes) else {
            return IO;
        };
        line.used = 0;
        line.push("PSRAM backend");
        line.state(row.state);
        if row.capabilities & wire::TRANSFER != 0 {
            line.push(", SPI transfer");
        }
        if line.send(api, context) < 0 {
            return IO;
        }
    }
    0
}

#[cfg(feature = "memory-app")]
struct Line {
    bytes: [u8; 96],
    used: usize,
    overflow: bool,
}

#[cfg(feature = "memory-app")]
impl Line {
    fn new() -> Self {
        Self {
            bytes: [0; 96],
            used: 0,
            overflow: false,
        }
    }

    fn push(&mut self, value: &str) {
        self.push_bytes(value.as_bytes());
    }

    fn push_bytes(&mut self, value: &[u8]) {
        let end = self.used.saturating_add(value.len());
        let Some(space) = self.bytes.get_mut(self.used..end) else {
            self.overflow = true;
            return;
        };
        for (destination, source) in space.iter_mut().zip(value) {
            *destination = *source;
        }
        self.used = end;
    }

    fn number(&mut self, mut value: u32) {
        let mut digits = [0; 10];
        let mut start = digits.len();
        for digit in digits.iter_mut().rev() {
            start -= 1;
            *digit = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        if let Some(bytes) = digits.get(start..) {
            self.push_bytes(bytes);
        }
    }

    fn state(&mut self, state: u8) {
        use littledors_sdk::memory_inventory as wire;
        match state {
            wire::ONLINE => self.push(" (online)"),
            wire::NOT_DETECTED => self.push(" (not detected)"),
            wire::STOPPED => self.push(" (stopped)"),
            wire::ISOLATED => self.push(" (isolated)"),
            _ => self.push(" (unsupported)"),
        }
    }

    fn send(&mut self, api: &Api, context: u32) -> i32 {
        self.push("\r\n");
        if self.overflow {
            return IO;
        }
        self.bytes
            .get(..self.used)
            .map_or(IO, |bytes| log(api, context, bytes))
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
