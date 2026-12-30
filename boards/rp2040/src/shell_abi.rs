use core::{cell::RefCell, fmt::Write, mem::size_of};
use critical_section::Mutex;
use littledors_runtime::{Loaded, SERVICE_SLOTS, invoke};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api, BUSY, INIT, INVALID, NO_RESOURCE, STEP, UNSUPPORTED, console,
};
use littledors_storage::MAX_PATH_BYTES;

use crate::target_shell::{Output, RESPONSE_BYTES};

const LINE_BYTES: usize = 256;

pub struct Spawn {
    pub path: [u8; MAX_PATH_BYTES],
    pub length: usize,
    pub argument: u32,
}

struct Frame {
    image: Loaded,
    modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
    #[cfg(not(feature = "interactive-console"))]
    line: [u8; LINE_BYTES],
    #[cfg(not(feature = "interactive-console"))]
    length: usize,
    #[cfg(not(feature = "interactive-console"))]
    bytes: [u8; RESPONSE_BYTES],
    #[cfg(not(feature = "interactive-console"))]
    used: usize,
    #[cfg(feature = "interactive-console")]
    buffers: TurnBuffers,
    spawn: Option<Spawn>,
}

static FRAME: Mutex<RefCell<Option<Frame>>> = Mutex::new(RefCell::new(None));

#[cfg(feature = "interactive-console")]
struct TurnBuffers {
    line: *const [u8],
    response: *mut [u8],
    used: usize,
}

// These pointers are installed only around synchronous Shell STEP and are
// accessed only through FRAME under the multicore critical section.
#[cfg(feature = "interactive-console")]
unsafe impl Send for TurnBuffers {}

unsafe extern "C" fn dispatch(
    context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if context != 1 {
        return INVALID;
    }
    if littledors_sdk::memory_inventory::applies(operation) {
        let Some(image) =
            critical_section::with(|cs| FRAME.borrow_ref(cs).as_ref().map(|f| f.image))
        else {
            return BUSY;
        };
        return unsafe {
            crate::inventory_abi::dispatch(
                image,
                (littledors_sdk::memory_inventory::SHELL_MODULE, 0, None),
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    if crate::extended_memory::applies(operation) {
        // Shell dispatch has its own lifetime and does not allocate PSRAM.
        return UNSUPPORTED;
    }
    if !crate::vfs_abi::applies(operation)
        && !(console::DISCOVER..=console::RUN).contains(&operation)
    {
        return UNSUPPORTED;
    }
    let Some(image) = critical_section::with(|cs| FRAME.borrow_ref(cs).as_ref().map(|f| f.image))
    else {
        return BUSY;
    };
    if crate::vfs_abi::applies(operation) {
        return unsafe {
            crate::vfs_abi::dispatch(
                crate::vfs_abi::Slot::Shell,
                image,
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    let (input_len, output_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (input_len != 0 && output_len != 0)
    {
        return INVALID;
    }
    let input = if input_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, input_len) }
    };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    critical_section::with(|cs| {
        let mut frame = FRAME.borrow_ref_mut(cs);
        let Some(frame) = frame.as_mut() else {
            return BUSY;
        };
        match operation {
            console::WRITE => {
                #[cfg(feature = "interactive-console")]
                {
                    let buffers = &mut frame.buffers;
                    let end = buffers.used + input.len();
                    if end > RESPONSE_BYTES {
                        return NO_RESOURCE;
                    }
                    // Only commit the response length if the whole turn fits.
                    // Keep the Shell's per-turn limit independent of prefixes.
                    let response = unsafe { &mut *buffers.response };
                    if let Some(target) = response.get_mut(buffers.used..end) {
                        target.copy_from_slice(input);
                    }
                    buffers.used = end;
                    0
                }
                #[cfg(not(feature = "interactive-console"))]
                {
                    let Some(target) = frame.bytes.get_mut(frame.used..frame.used + input.len()) else {
                        return NO_RESOURCE;
                    };
                    target.copy_from_slice(input);
                    frame.used += input.len();
                    0
                }
            }
            console::RUN => {
                if frame.spawn.is_some() {
                    return BUSY;
                }
                let Some((arg, path)) = input.split_first_chunk::<4>() else {
                    return INVALID;
                };
                if path.is_empty()
                    || path.len() > MAX_PATH_BYTES
                    || core::str::from_utf8(path).is_err()
                {
                    return INVALID;
                }
                let mut spawn = Spawn {
                    path: [0; MAX_PATH_BYTES],
                    length: path.len(),
                    argument: u32::from_le_bytes(*arg),
                };
                spawn.path[..path.len()].copy_from_slice(path);
                frame.spawn = Some(spawn);
                0
            }
            _ if !input.is_empty() => INVALID,
            console::DISCOVER => copy(output, &console::VERSION),
            console::READ_LINE => {
                #[cfg(feature = "interactive-console")]
                let line = unsafe { &*frame.buffers.line };
                #[cfg(not(feature = "interactive-console"))]
                let line = &frame.line[..frame.length];
                copy(output, line)
            }
            console::VERSION_INFO => copy(
                output,
                concat!("LittleDOʳS ", env!("CARGO_PKG_VERSION")).as_bytes(),
            ),
            console::MEMORY_INFO => copy(
                output,
                b"XAP 32 KiB | XSV 4 x 16 KiB | SHELL 16 KiB | FS heap 48 KiB",
            ),
            console::SERVICE_INFO => {
                let mut out = Output::new(output);
                for (id, image) in frame.modules.iter().flatten() {
                    if writeln!(
                        out,
                        "XSV {id:08X} @{:#010x} {} B\r",
                        image.base, image.bytes
                    )
                    .is_err()
                    {
                        return NO_RESOURCE;
                    }
                }
                out.used as i32
            }
            _ => UNSUPPORTED,
        }
    })
}

fn copy(output: &mut [u8], source: &[u8]) -> i32 {
    let Some(output) = output.get_mut(..source.len()) else {
        return NO_RESOURCE;
    };
    output.copy_from_slice(source);
    source.len() as i32
}

crate::kernel_dispatch::kernel_dispatch!(dispatch_on_msp, dispatch);

static API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch: dispatch_on_msp,
};

pub fn initialize(image: Loaded) -> Result<bool, &'static [u8]> {
    match unsafe { invoke(image, &API, 1, INIT, 0) } {
        0 => Ok(false),
        console::NATIVE_INIT => Ok(true),
        _ => {
            crate::vfs_abi::retire(crate::vfs_abi::Slot::Shell, image);
            Err(b"recovery=shell-init\r\n")
        }
    }
}

#[cfg(not(feature = "interactive-console"))]
pub fn execute(
    image: Loaded,
    modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
    line: &str,
    output: &mut Output<'_>,
) -> Result<Option<Spawn>, &'static str> {
    if line.len() > LINE_BYTES {
        return Err("line limit");
    }
    let mut input = [0; LINE_BYTES];
    input[..line.len()].copy_from_slice(line.as_bytes());
    critical_section::with(|cs| {
        FRAME.borrow_ref_mut(cs).replace(Frame {
            image,
            modules,
            line: input,
            length: line.len(),
            bytes: [0; RESPONSE_BYTES],
            used: 0,
            spawn: None,
        });
    });
    let status = unsafe { invoke(image, &API, 1, STEP, 0) };
    let frame =
        critical_section::with(|cs| FRAME.borrow_ref_mut(cs).take()).ok_or("shell frame")?;
    output
        .push(&frame.bytes[..frame.used])
        .map_err(|_| "output limit")?;
    if status == 0 {
        Ok(frame.spawn)
    } else {
        Err("shell step")
    }
}

#[cfg(feature = "interactive-console")]
pub fn execute(
    image: Loaded,
    modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
    line: &str,
    output: &mut Output<'_>,
) -> Result<Option<Spawn>, &'static str> {
    if line.len() > LINE_BYTES {
        return Err("line limit");
    }
    let response = output.remaining();
    let capacity = response.len();
    let buffers = TurnBuffers { line: line.as_bytes(), response, used: 0 };
    critical_section::with(|cs| {
        let mut frame = FRAME.borrow_ref_mut(cs);
        if frame.is_some() {
            return Err("shell frame busy");
        }
        *frame = Some(Frame { image, modules, buffers, spawn: None });
        Ok(())
    })?;
    let status = unsafe { invoke(image, &API, 1, STEP, 0) };
    let frame =
        critical_section::with(|cs| FRAME.borrow_ref_mut(cs).take()).ok_or("shell frame")?;
    if frame.buffers.used > capacity {
        return Err("output limit");
    }
    output.used += frame.buffers.used;
    if status == 0 {
        Ok(frame.spawn)
    } else {
        Err("shell step")
    }
}
