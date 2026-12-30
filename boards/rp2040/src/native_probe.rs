use core::{cell::RefCell, mem::size_of};
use critical_section::Mutex;
use littledors_runtime::boot::CallName;
use littledors_runtime::{APP_BASE, APP_BYTES, Error, Kind, Loaded, invoke};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api, CALL, COMMAND, CONTINUE, DEINIT, INIT, INVALID, LOG, NO_RESOURCE,
    STEP, UNSUPPORTED,
};
use littledors_sdk::{
    EVENT, STOP,
    foreground::{CANCELLED, SUSPENDED},
};
use littledors_storage::{Error as StorageError, VfsError};

use crate::target_shell::Console;

const HELLO_PATH: &str = "/bin/hello.xap";
pub(crate) const LOG_CONTEXT: u32 = 1;
const LOG_BYTES: usize = 256;

#[cfg(feature = "remote-maintenance")]
pub(crate) fn maintenance_idle() -> bool {
    critical_section::with(|cs| {
        let log = LOG_OUTPUT.borrow_ref(cs);
        log.image.is_none() && !log.quarantined
    })
}

struct Log {
    image: Option<Loaded>,
    initializing: bool,
    bytes: [u8; LOG_BYTES],
    len: usize,
    request: Option<Request>,
    console: bool,
    legacy_commands: bool,
    quarantined: bool,
    inventory_view: usize,
}

#[derive(Clone, Copy)]
pub enum Request {
    Service(CallName),
    Command(&'static str),
}

static LOG_OUTPUT: Mutex<RefCell<Log>> = Mutex::new(RefCell::new(Log {
    image: None,
    initializing: false,
    bytes: [0; LOG_BYTES],
    len: 0,
    request: None,
    console: false,
    legacy_commands: false,
    quarantined: false,
    inventory_view: 0,
}));

pub fn foreground_state() -> (bool, bool) {
    critical_section::with(|cs| {
        let log = LOG_OUTPUT.borrow_ref(cs);
        (
            !log.quarantined,
            log.image.is_some_and(|image| image.base == APP_BASE),
        )
    })
}

unsafe extern "C" fn dispatch(
    context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if context != LOG_CONTEXT {
        return INVALID;
    }
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if if cfg!(feature = "imjp-extended") {
        littledors_sdk::ime::foreground_operation(operation)
    } else {
        (littledors_sdk::ime::FOREGROUND..=littledors_sdk::ime::FOREGROUND + 11)
            .contains(&operation)
    } {
        let Some(image) = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image) else {
            return INVALID;
        };
        return crate::ime_product::app(
            image,
            operation - littledors_sdk::ime::FOREGROUND,
            input,
            input_len,
            output,
            output_len,
        );
    }
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if operation == littledors_sdk::input::POLL_BYTE {
        if input_len != 0 || output_len != 0 {
            return INVALID;
        }
        return i32::from(crate::input_abi::take_legacy_key());
    }
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if operation == littledors_sdk::audio::DISPATCH {
        let (image, source) = critical_section::with(|cs| {
            let log = LOG_OUTPUT.borrow_ref(cs);
            (log.image, log.inventory_view)
        });
        let Some(image) = image else {
            return INVALID;
        };
        // run holds the shared Console borrow throughout synchronous invoke.
        let console = unsafe { core::ptr::with_exposed_provenance::<Console>(source).as_ref() };
        return unsafe {
            crate::audio_abi::dispatch(
                image, context, input, input_len, output, output_len, console,
            )
        };
    }
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        all(feature = "display-reference", not(littledors_rp2350))
    ))]
    if operation == littledors_sdk::display::DISPATCH {
        let Some(image) = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image) else {
            return INVALID;
        };
        return unsafe {
            crate::display_abi::dispatch(image, context, input, input_len, output, output_len)
        };
    }
    if operation == littledors_sdk::terminal::DISPATCH {
        #[cfg(not(feature = "console-reference"))]
        return UNSUPPORTED;
        #[cfg(feature = "console-reference")]
        {
            let Some(image) = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image) else {
                return INVALID;
            };
            return unsafe {
                crate::terminal_abi::dispatch(
                    image,
                    LOG_CONTEXT,
                    input,
                    input_len,
                    output,
                    output_len,
                )
            };
        }
    }
    if operation == littledors_sdk::device::DISPATCH {
        #[cfg(not(feature = "device-reference"))]
        return UNSUPPORTED;
        #[cfg(feature = "device-reference")]
        {
            let image = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image);
            let Some(image) = image else {
                return INVALID;
            };
            return unsafe {
                crate::device_abi::dispatch(image, context, input, input_len, output, output_len)
            };
        }
    }
    #[cfg(feature = "app-lifecycle")]
    if crate::launch_abi::applies(operation) {
        let Some(image) = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image) else {
            return INVALID;
        };
        return unsafe {
            crate::launch_abi::dispatch(image, operation, input, input_len, output, output_len)
        };
    }
    if littledors_sdk::memory_inventory::applies(operation) {
        let (image, source) = critical_section::with(|cs| {
            let log = LOG_OUTPUT.borrow_ref(cs);
            (log.image, log.inventory_view)
        });
        let Some(image) = image else {
            return INVALID;
        };
        // run holds the shared Console borrow throughout synchronous invoke
        // and clears this pointer before returning. This ABI is Core 0 only.
        let console = unsafe { core::ptr::with_exposed_provenance::<Console>(source).as_ref() };
        return unsafe {
            crate::inventory_abi::dispatch(
                image,
                (littledors_sdk::memory_inventory::XAP_MODULE, 0, console),
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    if crate::hardware_resources::logical(operation) {
        let frame = critical_section::with(|cs| {
            let log = LOG_OUTPUT.borrow_ref(cs);
            (log.image, log.initializing)
        });
        let (Some(image), initializing) = frame else {
            return INVALID;
        };
        if operation == littledors_sdk::io::ACQUIRE && !initializing {
            return INVALID;
        }
        return unsafe {
            crate::hardware_resources::dispatch_logical(
                image, context, operation, input, input_len, output, output_len,
            )
        };
    }
    if crate::extended_memory::applies(operation) {
        #[cfg(littledors_extended)]
        let Some(image) = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image) else {
            return INVALID;
        };
        #[cfg(littledors_extended)]
        return unsafe {
            crate::extended_memory::dispatch(image, operation, input, input_len, output, output_len)
        };
        #[cfg(not(littledors_extended))]
        return UNSUPPORTED;
    }
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        feature = "pio-usb-host"
    ))]
    let input_op =
        (littledors_sdk::input::DISCOVER..=littledors_sdk::input::RELEASE).contains(&operation);
    #[cfg(not(any(
        feature = "picocalc",
        feature = "kagura-display",
        feature = "pio-usb-host"
    )))]
    let input_op = false;
    if input_op || crate::vfs_abi::applies(operation) {
        let image = critical_section::with(|cs| LOG_OUTPUT.borrow_ref(cs).image);
        let Some(image) = image else {
            return INVALID;
        };
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            feature = "pio-usb-host"
        ))]
        if input_op {
            return unsafe {
                crate::input_abi::dispatch(image, operation, input, input_len, output, output_len)
            };
        }
        return unsafe {
            crate::vfs_abi::dispatch(
                crate::vfs_abi::Slot::App,
                image,
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    if output_len != 0 {
        return INVALID;
    }
    if input_len == 0 {
        return 0;
    }
    critical_section::with(|cs| {
        let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
        let len = input_len as usize;
        if !log
            .image
            .is_some_and(|image| image.allows_buffer(input.addr(), len, false))
        {
            return INVALID;
        }
        // The active image remains loaded for the duration of dispatch.
        // Keep the copy inside the validated, read-only borrow.
        let source = unsafe { core::slice::from_raw_parts(input, len) };
        if operation != LOG {
            if !log.console || log.request.is_some() {
                return UNSUPPORTED;
            }
            log.request = match (operation, source) {
                (CALL, name) => match CallName::parse(name) {
                    Some(name) => Some(Request::Service(name)),
                    None => return INVALID,
                },
                (COMMAND, b"DIR") if log.legacy_commands => Some(Request::Command("DIR")),
                (COMMAND, b"TYPE") if log.legacy_commands => Some(Request::Command("TYPE")),
                (COMMAND, b"SYSINFO") if log.legacy_commands => Some(Request::Command("SYSINFO")),
                _ => return UNSUPPORTED,
            };
            return 0;
        }
        let start = log.len;
        if len > LOG_BYTES - start {
            return NO_RESOURCE;
        }
        log.bytes[start..start + len].copy_from_slice(source);
        log.len += len;
        0
    })
}

crate::kernel_dispatch::kernel_dispatch!(dispatch_on_msp, dispatch);

const API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch: dispatch_on_msp,
};

pub fn verify_service(path: &str) -> Result<(), &'static str> {
    if critical_section::with(|cs| {
        let app = LOG_OUTPUT.borrow_ref(cs);
        app.quarantined || app.image.is_some()
    }) {
        return Err("verification workspace busy");
    }
    crate::capsule::open(path, Kind::Service, |capsule| {
        if !crate::load_arena::profile().expanded() && capsule.plan.ram <= APP_BYTES {
            // This uses the idle foreground slot as private verification memory.
            // The service's logical base is used only for range/fixup checks.
            let scratch =
                unsafe { core::slice::from_raw_parts_mut(APP_BASE as *mut u8, APP_BYTES) };
            return capsule.verify_in(scratch);
        }
        #[cfg(littledors_xip)]
        if capsule.plan.relocatable {
            let (image, allocation) = capsule.arena()?;
            let clean = crate::capsule::release_xip(image, Kind::Service).is_ok();
            return crate::load_arena::reclaim(allocation, clean);
        }
        Err(Error::NoMemory)
    })
    .map_err(|error| match error {
        crate::capsule::Failure::Open(_) | crate::capsule::Failure::Module(Error::Read) => {
            "module read"
        }
        crate::capsule::Failure::Module(Error::NoMemory) => "module memory",
        _ => "module format or ABI",
    })
}

pub fn run_hello(output: impl FnMut(&[u8])) -> &'static [u8] {
    run_app(HELLO_PATH, false, &mut None, None, output)
}

pub fn run_app(
    path: &str,
    console: bool,
    request: &mut Option<Request>,
    inventory: Option<&Console>,
    mut output: impl FnMut(&[u8]),
) -> &'static [u8] {
    run(
        path,
        console,
        console,
        request,
        0,
        inventory,
        None,
        &mut output,
    )
}

pub fn run_child(
    path: &str,
    request: &mut Option<Request>,
    argument: u32,
    inventory: Option<&Console>,
    mut output: impl FnMut(&[u8]),
) -> &'static [u8] {
    run(
        path,
        true,
        false,
        request,
        argument,
        inventory,
        None,
        &mut output,
    )
}

/// The caller provides an already-available value or cancels. The callback
/// runs on Core after native invoke returns and must return promptly.
#[cfg(littledors_rp2350)]
pub fn run_child_with_resume(
    path: &str,
    inventory: &Console,
    resume: &mut dyn FnMut() -> Result<Option<i32>, ()>,
    mut output: impl FnMut(&[u8]),
) -> &'static [u8] {
    run(
        path,
        false,
        false,
        &mut None,
        0,
        Some(inventory),
        Some(resume),
        &mut output,
    )
}

#[inline(never)]
fn run(
    path: &str,
    console: bool,
    legacy_commands: bool,
    request: &mut Option<Request>,
    argument: u32,
    inventory: Option<&Console>,
    mut resume: Option<&mut dyn FnMut() -> Result<Option<i32>, ()>>,
    output: &mut dyn FnMut(&[u8]),
) -> &'static [u8] {
    if critical_section::with(|cs| {
        let log = LOG_OUTPUT.borrow_ref(cs);
        log.quarantined || log.image.is_some()
    }) {
        return b"recovery=app-cleanup\r\n";
    }
    use crate::capsule::{Failure, open};
    let mut allocation = None;
    let loaded = match open(path, Kind::App, |capsule| {
        #[cfg(littledors_rp2350)]
        if resume.is_some() && !(capsule.is_relocatable_ram() || capsule.requires_arena()) {
            return Err(Error::Format);
        }
        if capsule.requires_arena()
            || crate::load_arena::prefer(capsule.plan.relocatable, capsule.plan.ram, APP_BYTES)
        {
            let (image, extent) = capsule.arena()?;
            allocation = Some(extent);
            return Ok(image);
        }
        if capsule.plan.ram <= APP_BYTES {
            return capsule.fixed(APP_BASE, APP_BYTES);
        }
        Err(Error::NoMemory)
    }) {
        Ok(image) => image,
        Err(Failure::Open(VfsError::Filesystem(StorageError::NotFound))) => {
            return b"native=hello-missing\r\n";
        }
        Err(Failure::Open(_) | Failure::Module(Error::Read)) => return b"recovery=hello-read\r\n",
        Err(Failure::Module(Error::Abi)) => return b"recovery=hello-abi\r\n",
        Err(Failure::Module(Error::NoMemory)) => return b"recovery=hello-memory\r\n",
        Err(Failure::Module(Error::Address)) => return b"recovery=hello-load\r\n",
        Err(Failure::Module(_)) => return b"recovery=hello-format\r\n",
    };
    critical_section::with(|cs| {
        let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
        log.image = Some(loaded);
        log.initializing = true;
        log.len = 0;
        log.request = None;
        log.console = console;
        log.legacy_commands = legacy_commands;
        log.inventory_view =
            inventory.map_or(0, |console| (console as *const Console).expose_provenance());
    });

    #[cfg(feature = "device-reference")]
    crate::device_abi::detect(inventory);
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        all(feature = "display-reference", not(littledors_rp2350))
    ))]
    crate::display_abi::detect(inventory);
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    crate::audio_abi::detect(inventory);

    // Trusted media only. The loader reserves the app process stack, and
    // the module may borrow the ABI table only while this call is active.
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        feature = "pio-usb-host"
    ))]
    crate::input_abi::lifecycle(true);
    let mut last_streamed_byte = None;
    let (result, cleanup) = unsafe {
        let init = invoke(loaded, &API, LOG_CONTEXT, INIT, 0);
        critical_section::with(|cs| LOG_OUTPUT.borrow_ref_mut(cs).initializing = false);
        let mut result = init;
        if init == 0 {
            // Local-display profiles run an interactive foreground app until it
            // returns, the user presses Ctrl+C on the local keyboard, or a
            // single STEP outlives the hardware watchdog. The Core feeds the
            // watchdog only between STEPs.
            // M4.5: INIT has returned, so the module has handed control back;
            // feeding here cannot hide a stuck INIT or STEP (neither returns),
            // and the first STEP gets the full window instead of sharing it
            // with the load and INIT.
            #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
            crate::feed_foreground_watchdog();
            #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
            let mut watchdog_at =
                embassy_time::Instant::now() + embassy_time::Duration::from_millis(250);
            let turns: u32 = if resume.is_none()
                && cfg!(any(feature = "picocalc", feature = "kagura-display"))
            {
                u32::MAX
            } else {
                littledors_runtime::foreground::ACTIVE_TURN_LIMIT
            };
            let mut event = None;
            for _turn in 1..=turns {
                result = match event.take() {
                    Some(value) => invoke(loaded, &API, LOG_CONTEXT, EVENT, value),
                    None => invoke(loaded, &API, LOG_CONTEXT, STEP, argument),
                };
                if resume.is_some() {
                    let (log, len) = critical_section::with(|cs| {
                        let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
                        (log.bytes, core::mem::take(&mut log.len))
                    });
                    if len != 0 {
                        output(&log[..len]);
                        last_streamed_byte = Some(log[len - 1]);
                    }
                }
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if let Some(key) = match crate::input_abi::turn(|| {
                    inventory.map_or((0, false), crate::picocalc_console::raw_key)
                }) {
                    Some(cancel) => cancel.then_some(3),
                    None => inventory.and_then(crate::picocalc_console::foreground_key),
                } {
                    if key == 3 && (result == CONTINUE || resume.is_some() && result == SUSPENDED) {
                        #[cfg(any(
                            feature = "picocalc",
                            feature = "kagura-display",
                            feature = "pio-usb-host"
                        ))]
                        crate::input_abi::lifecycle(false);
                        result = if resume.is_some() {
                            invoke(loaded, &API, LOG_CONTEXT, STOP, 0)
                        } else {
                            0
                        };
                        break;
                    }
                    crate::input_abi::legacy_key(key);
                }
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if embassy_time::Instant::now() >= watchdog_at {
                    crate::feed_foreground_watchdog();
                    watchdog_at =
                        embassy_time::Instant::now() + embassy_time::Duration::from_millis(250);
                }
                #[cfg(all(
                    feature = "pio-usb-host",
                    not(any(feature = "picocalc", feature = "kagura-display"))
                ))]
                crate::input_abi::turn(crate::usb_host::raw_key);
                #[cfg(feature = "device-reference")]
                if result == CONTINUE && _turn < turns {
                    crate::device_abi::turn(inventory);
                }
                #[cfg(feature = "console-reference")]
                if result == CONTINUE && _turn < turns {
                    crate::terminal_abi::turn();
                }
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if result == CONTINUE {
                    // Synchronous RUN also needs to advance an outstanding
                    // SD dictionary read between calls into the foreground.
                    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
                    crate::sd_storage::ime::turn();
                    crate::ime_product::turn(inventory);
                }
                #[cfg(any(
                    feature = "picocalc",
                    feature = "kagura-display",
                    all(feature = "display-reference", not(littledors_rp2350))
                ))]
                if result == CONTINUE && _turn < turns {
                    crate::display_abi::turn(inventory);
                }
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if result == CONTINUE && _turn < turns {
                    crate::audio_abi::turn(inventory);
                }
                if let Some(next) = resume.as_mut()
                    && result == SUSPENDED
                {
                    let decision = if _turn < turns { next() } else { Ok(None) };
                    match decision {
                        // The value belongs to this invocation and is consumed
                        // on the next turn. It is never queued across teardown.
                        Ok(Some(value)) => event = Some(value as u32),
                        decision => {
                            #[cfg(any(
                                feature = "picocalc",
                                feature = "kagura-display",
                                feature = "pio-usb-host"
                            ))]
                            crate::input_abi::lifecycle(false);
                            result = invoke(loaded, &API, LOG_CONTEXT, STOP, 0);
                            if decision.is_err() && (result == 0 || result == CANCELLED) {
                                result = littledors_sdk::IO;
                            }
                            break;
                        }
                    }
                } else if result != CONTINUE {
                    break;
                } else if _turn == turns && resume.is_some() {
                    #[cfg(any(
                        feature = "picocalc",
                        feature = "kagura-display",
                        feature = "pio-usb-host"
                    ))]
                    crate::input_abi::lifecycle(false);
                    result = invoke(loaded, &API, LOG_CONTEXT, STOP, 0);
                }
            }
        }
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            feature = "pio-usb-host"
        ))]
        crate::input_abi::lifecycle(false);
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        crate::ime_product::clear();
        (result, invoke(loaded, &API, LOG_CONTEXT, DEINIT, 0))
    };
    #[cfg(feature = "device-reference")]
    crate::device_abi::retire(LOG_CONTEXT, inventory);
    #[cfg(feature = "console-reference")]
    crate::terminal_abi::retire(LOG_CONTEXT);
    // Audio first: the output is silenced before any other teardown.
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    crate::audio_abi::retire(LOG_CONTEXT, inventory);
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        all(feature = "display-reference", not(littledors_rp2350))
    ))]
    crate::display_abi::retire(LOG_CONTEXT, inventory);
    let vfs_quiet = crate::vfs_abi::try_retire(crate::vfs_abi::Slot::App, loaded).is_ok();
    let _dma_quiet = crate::hardware_resources::retire(LOG_CONTEXT);
    #[cfg(feature = "immutable-assets")]
    crate::immutable_assets::retire(cleanup == 0 && vfs_quiet && _dma_quiet);
    #[cfg(littledors_extended)]
    crate::extended_memory::retire(loaded, cleanup == 0 && vfs_quiet && _dma_quiet);
    let clean = cleanup == 0 && vfs_quiet;
    #[cfg(littledors_xip)]
    let clean = clean && _dma_quiet;
    #[cfg(littledors_xip)]
    let clean = crate::capsule::retire_xip(loaded, clean).is_ok() && clean;
    let clean = allocation.map_or(clean, |extent| {
        crate::load_arena::reclaim(extent, clean && _dma_quiet).is_ok()
    });

    let (log, len) = critical_section::with(|cs| {
        let mut output = LOG_OUTPUT.borrow_ref_mut(cs);
        output.image = None;
        output.inventory_view = 0;
        output.quarantined = !clean;
        if result == 0 && clean {
            *request = output.request.take();
        }
        (output.bytes, output.len)
    });
    if clean && allocation.is_none() && loaded.base == APP_BASE {
        // App execution and teardown have finished and the ABI borrow ended.
        unsafe { (APP_BASE as *mut u8).write_bytes(0, loaded.bytes) };
    }
    #[cfg(feature = "heap-profile")]
    if allocation.is_none() {
        crate::memory_inventory::retired(loaded, clean);
    }
    if len != 0 {
        output(&log[..len]);
        last_streamed_byte = Some(log[len - 1]);
    }
    if last_streamed_byte.is_some_and(|byte| byte != b'\n') {
        output(b"\r\n");
    }
    if !clean {
        b"recovery=app-cleanup\r\n"
    } else if result == 0 {
        b"native=hello-ok\r\n"
    } else if result == CANCELLED && resume.is_some() {
        b"native=app-cancelled\r\n"
    } else {
        b"recovery=hello-exit\r\n"
    }
}

#[cfg(feature = "interactive-console")]
#[path = "interactive_foreground.rs"]
pub(crate) mod interactive;
