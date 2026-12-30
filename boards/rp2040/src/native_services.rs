use core::{
    cell::{Cell, RefCell},
    mem::size_of,
};

use critical_section::Mutex;
use littledors_runtime::{
    Error as ModuleError, Kind, Loaded, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS, SHELL_BYTES,
    boot::{BootConfig, service_description},
    invoke,
    io_map::InputRoute,
    services::{Error as RegistryError, Registry, Service},
};
use littledors_sdk::resource;
use littledors_sdk::sd;
use littledors_sdk::{ABI_MAJOR, ABI_MINOR, Api, INIT, INVALID, UNSUPPORTED};
use littledors_storage::{Error as StorageError, FileType, VfsError};
use littledors_usb::bridge::{self, Budget, Mode};

const CONFIG_BYTES: usize = 4096;
const EMPTY_SERVICE: Service = Service {
    id: 0,
    version: 0,
    resources: 0,
    dependency: None,
    timer_period: 0,
};

struct Registration {
    #[cfg(feature = "pio-usb-host")]
    hid_owner: Option<u32>,
    context: u32,
    image: Option<Loaded>,
    usb: bridge::Registry,
}

static REGISTRATION: Mutex<RefCell<Option<Registration>>> = Mutex::new(RefCell::new(None));
#[derive(Clone, Copy)]
struct CallFrame {
    owner: u32,
    image: Loaded,
    phase: u32,
    slot: usize,
}

static CALL_FRAME: Mutex<RefCell<Option<CallFrame>>> = Mutex::new(RefCell::new(None));
static STEP_SUBSCRIPTIONS: Mutex<Cell<u16>> = Mutex::new(Cell::new(0));
static RECOVERING: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
use crate::hardware_resources as resources;
use crate::sd_storage;

pub fn begin_recovery() {
    critical_section::with(|cs| RECOVERING.borrow(cs).set(true));
}

pub fn supervision_available() -> bool {
    critical_section::with(|cs| !RECOVERING.borrow(cs).get())
}

unsafe extern "C" fn dispatch(
    context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    #[cfg(feature = "usbfile")]
    if context == crate::usbfile::ID
        || (littledors_sdk::usbfile::PULL..=littledors_sdk::usbfile::WRITE_RESULT).contains(&operation)
    {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(frame) = frame.filter(|f| {
            context == crate::usbfile::ID && f.owner == context && f.phase == littledors_sdk::IPC
        }) else {
            return INVALID;
        };
        if (littledors_sdk::usbfile::PULL..=littledors_sdk::usbfile::WRITE_RESULT).contains(&operation) {
            if matches!(operation, littledors_sdk::usbfile::VOLUMES | littledors_sdk::usbfile::SPACE) {
                return unsafe {
                    crate::usbfile::volume_info(
                        frame.image, operation, input, input_len as usize, output, output_len as usize,
                    )
                };
            }
            return unsafe {
                crate::usbfile::dispatch(
                    frame.image, operation, input, input_len as usize, output, output_len as usize,
                )
            };
        }
        if !crate::usbfile::vfs_allowed(operation) {
            return UNSUPPORTED;
        }
    }
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if matches!(
        context,
        littledors_sdk::ime::JP_SERVICE | littledors_sdk::ime::VI_SERVICE
    ) {
        use littledors_sdk::{ime, vfs as wire};
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(frame) = frame
            .filter(|frame| frame.owner == context && context == crate::ime_product::engine_id())
        else {
            return INVALID;
        };
        if matches!(operation, ime::PULL | ime::REPLY) && frame.phase == littledors_sdk::IPC {
            return crate::ime_product::worker(
                frame.image,
                operation == ime::REPLY,
                input,
                input_len,
                output,
                output_len,
            );
        }
        if context != ime::JP_SERVICE {
            return UNSUPPORTED;
        }
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        if matches!(operation, ime::SD_MEDIA | ime::SD_READ | ime::SD_CANCEL | ime::SD_VERIFIED) {
            if !crate::ime_product::uses_sd() {
                return UNSUPPORTED;
            }
            return sd_storage::ime::dispatch(
                frame.image, operation, input, input_len as usize, output, output_len as usize,
            );
        }
        match operation {
            littledors_sdk::io::MONOTONIC => {}
            wire::STAT | wire::OPEN
                if input_len as usize == crate::ime_product::DICTIONARY.len()
                    && frame
                        .image
                        .allows_buffer(input.addr(), input_len as usize, false)
                    && unsafe { core::slice::from_raw_parts(input, input_len as usize) }
                        == crate::ime_product::DICTIONARY => {}
            wire::DISCOVER | wire::READ | wire::SEEK | wire::CLOSE => {}
            _ => return UNSUPPORTED,
        }
    }
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        all(feature = "display-reference", not(littledors_rp2350))
    ))]
    if matches!(
        operation,
        littledors_sdk::display::WORKER | littledors_sdk::display::WORKER_ACK
    ) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(frame) = frame.filter(|frame| {
            frame.owner == context
                && context == crate::display_abi::backend_id()
                && frame.phase == littledors_sdk::IPC
        }) else {
            return INVALID;
        };
        if operation == littledors_sdk::display::WORKER_ACK {
            return unsafe {
                crate::display_abi::acknowledge(frame.image, input, input_len, output_len)
            };
        }
        if input_len != 0 {
            return INVALID;
        }
        return unsafe { crate::display_abi::worker(frame.image, output, output_len) };
    }
    #[cfg(feature = "kagura-display")]
    if matches!(
        operation,
        littledors_sdk::audio::WORKER_PULL
            | littledors_sdk::audio::WORKER_ACK
            | littledors_sdk::audio::WORKER_GENERATION
            | littledors_sdk::audio::WORKER_REPORT
    ) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(frame) = frame.filter(|frame| {
            frame.owner == context
                && context == crate::audio_abi::backend_id()
                && frame.phase == littledors_sdk::IPC
        }) else {
            return INVALID;
        };
        return unsafe {
            crate::audio_abi::worker(frame.image, operation, input, input_len, output, output_len)
        };
    }
    if littledors_sdk::memory_inventory::applies(operation) {
        let Some(image) = critical_section::with(|cs| {
            CALL_FRAME
                .borrow_ref(cs)
                .filter(|frame| frame.owner == context)
                .map(|frame| frame.image)
        }) else {
            return INVALID;
        };
        return unsafe {
            crate::inventory_abi::dispatch(
                image,
                (littledors_sdk::memory_inventory::XSV_MODULE, context, None),
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    if operation == littledors_sdk::service::SUBSCRIBE_STEP {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner: id,
            image,
            phase: INIT,
            slot,
        }) = frame
        else {
            return INVALID;
        };
        if id != context
            || id == xlink_id()
            || input_len != 2
            || output_len != 0
            || !image.allows_buffer(input.addr(), 2, false)
        {
            return INVALID;
        }
        if unsafe { input.cast::<[u8; 2]>().read() } != littledors_sdk::service::VERSION {
            return UNSUPPORTED;
        }
        critical_section::with(|cs| {
            let bits = STEP_SUBSCRIPTIONS.borrow(cs);
            bits.set(bits.get() | (1 << slot));
        });
        return 0;
    }
    if crate::extended_memory::applies(operation) {
        #[cfg(littledors_extended)]
        let Some(image) = critical_section::with(|cs| {
            CALL_FRAME
                .borrow_ref(cs)
                .filter(|frame| frame.owner == context)
                .map(|frame| frame.image)
        }) else {
            return INVALID;
        };
        #[cfg(littledors_extended)]
        return unsafe {
            crate::extended_memory::dispatch(image, operation, input, input_len, output, output_len)
        };
        #[cfg(not(littledors_extended))]
        return UNSUPPORTED;
    }
    if crate::vfs_abi::applies(operation) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner: id,
            image,
            slot,
            ..
        }) = frame
        else {
            return INVALID;
        };
        if id != context {
            return INVALID;
        }
        return unsafe {
            crate::vfs_abi::dispatch(
                crate::vfs_abi::Slot::Service(slot),
                image,
                operation,
                input,
                input_len,
                output,
                output_len,
            )
        };
    }
    #[cfg(littledors_quad)]
    if resources::quad_operation(operation) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        let permitted = match operation {
            littledors_sdk::quad::ACQUIRE => phase == INIT,
            littledors_sdk::quad::RELEASE => {
                matches!(phase, littledors_sdk::STOP | littledors_sdk::DEINIT)
            }
            _ => matches!(
                phase,
                littledors_sdk::START
                    | littledors_sdk::STEP
                    | littledors_sdk::IPC
                    | littledors_sdk::STOP
                    | littledors_sdk::DEINIT
            ),
        };
        if owner != context || !permitted {
            return INVALID;
        }
        return unsafe {
            resources::dispatch_quad(
                image, owner, operation, input, input_len, output, output_len,
            )
        };
    }
    if resources::logical(operation) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        if owner != context || (operation == littledors_sdk::io::ACQUIRE && phase != INIT) {
            return INVALID;
        }
        return unsafe {
            resources::dispatch_logical(
                image, owner, operation, input, input_len, output, output_len,
            )
        };
    }
    #[cfg(littledors_rp2350)]
    if crate::pcm::sink_operation(operation) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        if owner != context
            || input_len != 0
            || (operation == littledors_sdk::realtime::PCM_SINK_CLAIM && phase != INIT)
            || !image.allows_buffer(output.addr(), output_len as usize, true)
        {
            return INVALID;
        }
        let out = if output_len == 0 {
            &mut []
        } else {
            unsafe { core::slice::from_raw_parts_mut(output, output_len as usize) }
        };
        return crate::pcm::sink_dispatch(owner, operation, out);
    }
    if matches!(operation, sd::REGISTER | sd::POLL) {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        if context != owner || output_len != 0 {
            return INVALID;
        }
        match (operation, owner, phase, input_len) {
            (sd::REGISTER, sd_storage::SDCARD | sd_storage::STORAGE, INIT, 10)
                if image.allows_buffer(input.addr(), 10, false) =>
            {
                let [major, minor, a, b, c, d, e, f, g, h] =
                    unsafe { input.cast::<[u8; 10]>().read() };
                if [major, minor] != sd::VERSION {
                    return UNSUPPORTED;
                }
                return sd_storage::register(
                    owner,
                    u32::from_le_bytes([a, b, c, d]),
                    u32::from_le_bytes([e, f, g, h]),
                );
            }
            (sd::POLL, sd_storage::FATFS | sd_storage::STORAGE, littledors_sdk::START | littledors_sdk::EVENT, 2)
                if image.allows_buffer(input.addr(), 2, false) =>
            {
                if unsafe { input.cast::<[u8; 2]>().read() } != sd::VERSION {
                    return UNSUPPORTED;
                }
                return sd_storage::poll();
            }
            _ => return INVALID,
        }
    }
    #[cfg(feature = "pio-usb-host")]
    if operation == bridge::READ_HID {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        if owner != context
            || owner != littledors_runtime::boot::service_id("usbhid.xsv")
            || !resources::holds(owner, littledors_runtime::resources::Id(resource::USB, 1))
            || phase != littledors_sdk::IPC
            || input_len != 4
            || output_len != 0
            || !image.allows_buffer(input.addr(), 4, false)
        {
            return INVALID;
        }
        // The active module supplies one initialized u32 as four bytes.
        let selector = u32::from_le_bytes(unsafe { input.cast::<[u8; 4]>().read() });
        return crate::usb_host::read(selector);
    }
    let resource_call = (resource::DISCOVER..=resource::VALIDATE).contains(&operation);
    if resource_call
        || (crate::xlink_transport::ACQUIRE..=crate::xlink_transport::HD_STEP).contains(&operation)
    {
        let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
        let Some(CallFrame {
            owner,
            image,
            phase,
            ..
        }) = frame
        else {
            return INVALID;
        };
        let eligible_phase = match operation {
            crate::xlink_transport::ACQUIRE => littledors_sdk::START,
            crate::xlink_transport::RELEASE => littledors_sdk::STOP,
            _ => littledors_sdk::STEP,
        };
        let (input_len, output_len) = (input_len as usize, output_len as usize);
        if owner != context
            || (!resource_call && (owner != xlink_id() || phase != eligible_phase))
            || (operation == resource::ACQUIRE && phase != INIT)
            || !image.allows_buffer(input.addr(), input_len, false)
            || !image.allows_buffer(output.addr(), output_len, true)
            || (input_len != 0
                && output_len != 0
                && input.addr() < output.addr() + output_len
                && output.addr() < input.addr() + input_len)
        {
            return INVALID;
        }
        // The active slot owns these ranges, and overlap and null/empty are checked.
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
        if resource_call {
            return resources::dispatch(owner, operation, input, output);
        }
        if operation == crate::xlink_transport::ACQUIRE {
            if resources::input_hd()
                && !critical_section::with(|cs| {
                    REGISTRATION
                        .borrow_ref(cs)
                        .as_ref()
                        .and_then(|pending| pending.usb.clone().freeze().ok())
                        .is_some_and(bridge::Plan::hid_host)
                })
            {
                return littledors_sdk::DEPENDENCY;
            }
            let result = resources::hold_xlink(owner);
            if result != 0 {
                return result;
            }
        } else if !resources::holds_xlink(owner) {
            return littledors_sdk::NO_RESOURCE;
        }
        return crate::xlink_transport::dispatch(context, operation, input, output);
    }
    if operation != bridge::REGISTER_CLASS {
        return experimental_net_fallback(context, operation, input, input_len, output, output_len);
    }
    if input_len != 4 || output_len != 0 {
        return INVALID;
    }
    critical_section::with(|cs| {
        let mut pending = REGISTRATION.borrow_ref_mut(cs);
        let Some(pending) = pending
            .as_mut()
            .filter(|pending| pending.context == context)
        else {
            return INVALID;
        };
        let Some(image) = pending.image else {
            return INVALID;
        };
        if !image.allows_buffer(input.addr(), 4, false) {
            return INVALID;
        }
        // Module slots are reserved SRAM; argument is borrowed for this call only.
        let bytes = unsafe { core::slice::from_raw_parts(input, 4) };
        let mut plan = pending.usb.clone();
        if plan.register(bytes).is_err() {
            return INVALID;
        }
        let result = resources::hold_usb(context, bytes[2]);
        if result == 0 {
            pending.usb = plan;
            #[cfg(feature = "pio-usb-host")]
            if bytes[2] == 1 {
                pending.hid_owner = Some(context);
            }
        }
        result
    })
}

crate::kernel_dispatch::kernel_dispatch!(dispatch_on_msp, dispatch);

static API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch: dispatch_on_msp,
};

pub struct Services {
    #[cfg(feature = "usbfile-on-demand")]
    pub(crate) deferred_usbfile: Option<crate::usbfile::Deferred>,
    #[cfg(feature = "pio-usb-host")]
    hid_owner: Option<u32>,
    registry: Registry<SERVICE_SLOTS>,
    modules: [Option<(u32, Loaded)>; SERVICE_SLOTS],
    allocations: [Option<littledors_runtime::arena::Allocation>; SERVICE_SLOTS],
    shell: Option<Loaded>,
    native_shell: bool,
    usb_plan: Option<bridge::Plan>,
    sd_msc: bool,
}

pub fn read_bounded<'a>(path: &str, bytes: &'a mut [u8]) -> Result<&'a [u8], &'static [u8]> {
    let entry = crate::storage::with(|vfs| vfs.stat(path))
        .map_err(|_| b"recovery=module-read\r\n".as_slice())?;
    if entry.ty != FileType::File {
        return Err(b"recovery=module-read\r\n");
    }
    let bytes = bytes
        .get_mut(..entry.size as usize)
        .ok_or(b"recovery=module-memory\r\n".as_slice())?;
    let read = crate::storage::with(|vfs| {
        let id = vfs.open(path)?;
        let read = vfs.read(id, bytes);
        vfs.close(id)?;
        read
    });
    if read != Ok(bytes.len()) {
        return Err(b"recovery=module-read\r\n");
    }
    Ok(bytes)
}

fn capsule_error(error: crate::capsule::Failure) -> &'static [u8] {
    use crate::capsule::Failure;
    match error {
        Failure::Open(_) | Failure::Module(ModuleError::Read) => b"recovery=module-read\r\n",
        Failure::Module(ModuleError::Abi) => b"recovery=module-abi\r\n",
        Failure::Module(ModuleError::NoMemory | ModuleError::Address) => {
            let Failure::Module(error) = error else {
                unreachable!()
            };
            load_error(error)
        }
        Failure::Module(_) => b"recovery=module-format\r\n",
    }
}

fn load_error(error: ModuleError) -> &'static [u8] {
    match error {
        ModuleError::NoMemory => b"recovery=module-memory\r\n".as_slice(),
        _ => b"recovery=module-load\r\n".as_slice(),
    }
}

fn call(modules: &[Option<(u32, Loaded)>], id: u32, op: u32, arg: u32) -> i32 {
    let Some((slot, image)) = find_module(modules, id) else {
        return littledors_sdk::DEPENDENCY;
    };
    call_slot(slot, image, id, op, arg)
}

fn find_module(modules: &[Option<(u32, Loaded)>], id: u32) -> Option<(usize, Loaded)> {
    modules.iter().enumerate().find_map(|(slot, module)| {
        let (owner, image) = (*module)?;
        (owner == id).then_some((slot, image))
    })
}

#[cfg(feature = "usbfile")]
pub(crate) fn usbfile_worker(modules: &[Option<(u32, Loaded)>]) -> Option<crate::usbfile::Worker> {
    find_module(modules, crate::usbfile::ID).map(|(slot, image)| crate::usbfile::Worker(slot, image))
}

pub(crate) fn call_slot(slot: usize, image: Loaded, id: u32, op: u32, arg: u32) -> i32 {
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        all(feature = "display-reference", not(littledors_rp2350))
    ))]
    if id == crate::display_abi::backend_id()
        && matches!(op, littledors_sdk::STOP | littledors_sdk::DEINIT)
    {
        crate::display_abi::detach();
        #[cfg(feature = "kagura-display")]
        crate::audio_abi::detach();
    }
    critical_section::with(|cs| {
        *CALL_FRAME.borrow_ref_mut(cs) = Some(CallFrame {
            owner: id,
            image,
            phase: op,
            slot,
        });
        if let Some(pending) = REGISTRATION.borrow_ref_mut(cs).as_mut() {
            pending.context = if op == INIT { id } else { 0 };
            pending.image = (op == INIT).then_some(image);
        }
    });
    // Boot media is trusted, and slots and stack remain exclusively reserved.
    let arg = if id == xlink_id() && op == littledors_sdk::START {
        u32::from(resources::input_hd())
    } else {
        arg
    };
    let result = unsafe { invoke(image, &API, id, op, arg) };
    critical_section::with(|cs| {
        *CALL_FRAME.borrow_ref_mut(cs) = None;
        if let Some(pending) = REGISTRATION.borrow_ref_mut(cs).as_mut() {
            pending.context = 0;
            pending.image = None;
        }
    });
    if matches!(op, littledors_sdk::STOP | littledors_sdk::DEINIT) || (op == INIT && result != 0) {
        #[cfg(feature = "pio-usb-host")]
        let deferred = crate::usb_host::stop_owner(id, op == littledors_sdk::DEINIT && result == 0);
        sd_storage::stopped(id);
        #[cfg(littledors_rp2350)]
        crate::pcm::retire_sink(id);
        let _dma_quiet = retire_net_and_logical(id);
        crate::vfs_abi::retire(crate::vfs_abi::Slot::Service(slot), image);
        critical_section::with(|cs| {
            let bits = STEP_SUBSCRIPTIONS.borrow(cs);
            bits.set(bits.get() & !(1 << slot));
        });
        #[cfg(not(feature = "pio-usb-host"))]
        let deferred = false;
        #[cfg(littledors_extended)]
        crate::extended_memory::retire(
            image,
            (op == INIT || result == 0) && _dma_quiet && !deferred,
        );
        let dynamic = crate::load_arena::contains(image.base);
        if dynamic && op == littledors_sdk::STOP && !_dma_quiet {
            return littledors_sdk::BUSY;
        }
        if op == littledors_sdk::DEINIT && result == 0 && !deferred {
            let _dma_quiet = resources::retire(id) && _dma_quiet;
            if (dynamic || cfg!(littledors_xip)) && !_dma_quiet {
                return littledors_sdk::BUSY;
            }
        }
        if dynamic && op == littledors_sdk::DEINIT && deferred {
            return littledors_sdk::BUSY;
        }
    }
    result
}

fn xlink_id() -> u32 {
    littledors_runtime::boot::service_id("xlink.xsv")
}

const HID_ID: u32 = littledors_runtime::boot::service_id("usbhid.xsv");

impl Services {
    pub fn boot() -> Result<Option<Self>, &'static [u8]> {
        match crate::storage::with(|vfs| vfs.stat("/CONFIG.SYS")) {
            Err(VfsError::Filesystem(StorageError::NotFound))
                if resources::input_route() != InputRoute::Legacy =>
            {
                return Err(b"recovery=io-dependency\r\n");
            }
            Err(VfsError::Filesystem(StorageError::NotFound)) => return Ok(None),
            Err(_) => return Err(b"recovery=config-read\r\n"),
            Ok(_) => {}
        }
        let mut system = Self {
            #[cfg(feature = "usbfile-on-demand")]
            deferred_usbfile: None,
            #[cfg(feature = "pio-usb-host")]
            hid_owner: None,
            registry: Registry::new(),
            modules: [None; SERVICE_SLOTS],
            allocations: [None; SERVICE_SLOTS],
            shell: None,
            native_shell: false,
            usb_plan: None,
            sd_msc: false,
        };
        let mut result = system.start();
        let plan = critical_section::with(|cs| REGISTRATION.borrow_ref_mut(cs).take());
        if result.is_ok() {
            #[cfg(feature = "pio-usb-host")]
            {
                system.hid_owner = plan.as_ref().and_then(|plan| plan.hid_owner);
            }
            system.usb_plan = plan.and_then(|plan| plan.usb.freeze().ok());
            let missing_input = resources::input_route() == InputRoute::Shell
                && !system
                    .usb_plan
                    .is_some_and(|plan| plan.hid_host() && plan.cdc().is_some());
            let missing_msc =
                system.sd_msc && !system.usb_plan.is_some_and(|plan| plan.msc().is_some());
            if missing_input || missing_msc {
                result = if system
                    .registry
                    .stop(|id, op, arg| call(&system.modules, id, op, arg))
                    .is_ok()
                {
                    if missing_msc {
                        Err(b"recovery=sd-msc-dependency\r\n")
                    } else {
                        Err(b"recovery=io-dependency\r\n")
                    }
                } else {
                    Err(b"recovery=service-shutdown\r\n")
                };
            }
            #[cfg(feature = "stage1-upload")]
            if result.is_ok() {
                result = system.start_sd_extension();
            }
        }
        match result {
            Ok(()) => {
                if system.sd_msc {
                    sd_storage::enable_msc();
                }
                Ok(Some(system))
            }
            Err(reason) => {
                crate::xlink_transport::revoke();
                if reason == b"recovery=service-shutdown\r\n" {
                    resources::disable();
                    #[cfg(littledors_xip)]
                    for (_, image) in system.modules.iter().flatten() {
                        let _ = crate::capsule::retire_xip(*image, false);
                    }
                    #[cfg(feature = "heap-profile")]
                    for (module, allocation) in system.modules.iter().zip(system.allocations) {
                        if let (Some((_, image)), None) = (module, allocation) {
                            crate::memory_inventory::retired(*image, false);
                        }
                    }
                    for extent in system.allocations.into_iter().flatten() {
                        let _ = crate::load_arena::reclaim(extent, false);
                    }
                }
                if reason != b"recovery=service-shutdown\r\n" {
                    for (module, extent) in system.modules.iter_mut().zip(system.allocations) {
                        if let Some(extent) = extent {
                            let quiet = true;
                            #[cfg(littledors_xip)]
                            let quiet = quiet
                                && module.is_none_or(|(_, image)| {
                                    crate::capsule::release_xip(image, Kind::Service).is_ok()
                                });
                            if crate::load_arena::reclaim(extent, quiet).is_err() {
                                resources::disable();
                                return Err(b"recovery=service-shutdown\r\n");
                            }
                            *module = None;
                        }
                    }
                    for image in system
                        .modules
                        .into_iter()
                        .flatten()
                        .map(|(_, image)| image)
                        .chain(system.shell)
                    {
                        #[cfg(littledors_xip)]
                        if crate::capsule::release_xip(image, Kind::Service).is_err() {
                            resources::disable();
                            return Err(b"recovery=service-shutdown\r\n");
                        }
                        // No live module or borrow remains on this failure path.
                        unsafe { (image.base as *mut u8).write_bytes(0, image.bytes) };
                        #[cfg(feature = "heap-profile")]
                        crate::memory_inventory::retired(image, true);
                    }
                }
                Err(reason)
            }
        }
    }

    #[cfg(feature = "stage1-upload")]
    fn start_sd_extension(&mut self) -> Result<(), &'static [u8]> {
        let service = service_description("/sys/external.xsv");
        if self.registry.discover(service.id, 0).is_some() {
            return Ok(());
        }
        let Some(slot) = self.modules.iter().enumerate().position(|(index, module)| {
            module.is_none() && self.deferred_usbfile.is_none_or(|worker| worker.slot != index)
        }) else {
            return Ok(());
        };
        for selection in crate::sd_packages::system_boot_order().into_iter().flatten() {
            let Ok((image, allocation)) = crate::capsule::load_sd_service(&selection) else {
                continue;
            };
            self.modules[slot] = Some((service.id, image));
            self.allocations[slot] = Some(allocation);
            match self.registry.append(service, 0, |id, op, arg| call(&self.modules, id, op, arg)) {
                Ok(()) => return Ok(()),
                Err(RegistryError::Shutdown(_)) => return Err(b"recovery=service-shutdown\r\n"),
                Err(_) => {
                    self.modules[slot] = None;
                    self.allocations[slot] = None;
                    if crate::load_arena::reclaim(allocation, true).is_err() {
                        return Err(b"recovery=service-shutdown\r\n");
                    }
                }
            }
        }
        Ok(())
    }

    fn start(&mut self) -> Result<(), &'static [u8]> {
        let mut config_bytes = [0; CONFIG_BYTES];
        let config = BootConfig::parse(
            read_bounded("/CONFIG.SYS", &mut config_bytes)
                .map_err(|_| b"recovery=config-read\r\n".as_slice())?,
        )
        .map_err(|_| b"recovery=config-format\r\n".as_slice())?;
        if config.memory_profile.expanded() && config.realtime.is_some() {
            return Err(b"recovery=memory-profile\r\n");
        }
        crate::load_arena::configure(config.memory_profile)
            .map_err(|_| b"recovery=memory-profile\r\n".as_slice())?;
        self.sd_msc = config.sd_msc;
        #[cfg(feature = "app-lifecycle")]
        crate::launch_abi::configure(config.home);
        let has = |id| config.services.iter().flatten().any(|path| service_description(path).id == id);
        if has(sd_storage::STORAGE) && (has(sd_storage::SDCARD) || has(sd_storage::FATFS) || config.sd_msc) {
            return Err(b"recovery=sd-binding-conflict\r\n");
        }
        if config.sd_msc
            && [sd_storage::SDCARD, sd_storage::FATFS]
                .into_iter()
                .any(|id| {
                    !config
                        .services
                        .into_iter()
                        .flatten()
                        .any(|path| service_description(path).id == id)
                })
        {
            return Err(b"recovery=sd-msc-dependency\r\n");
        }
        #[cfg(not(littledors_rp2350))]
        if config.realtime.is_some() {
            return Err(b"recovery=realtime-unsupported\r\n");
        }
        self.shell = Some(
            crate::capsule::open(config.shell, Kind::App, |capsule| {
                capsule.fixed(crate::load_arena::shell_base(), SHELL_BYTES)
            })
            .map_err(capsule_error)?,
        );

        let mut identities = [([0; littledors_runtime::HEADER], 0, 0); SERVICE_SLOTS];
        let mut definitions = [EMPTY_SERVICE; SERVICE_SLOTS];
        let mut fixed = [None; SERVICE_SLOTS];
        let mut count = 0;
        #[cfg(feature = "usbfile-on-demand")]
        let mut deferred_ram = 0;
        for (index, path) in config.services.into_iter().flatten().enumerate() {
            let (identity, base, _ram) =
                crate::capsule::open(path, Kind::Service, |capsule| {
                    Ok((
                        capsule.identity(),
                        (!capsule.plan.relocatable).then_some(capsule.plan.base),
                        capsule.plan.ram,
                    ))
                })
                .map_err(capsule_error)?;
            identities[index] = identity;
            fixed[index] = base;
            #[cfg(feature = "usbfile-on-demand")]
            if path == crate::usbfile::PATH && base.is_none() {
                deferred_ram = _ram;
            }
            definitions[index] = service_description(path);
            if definitions[index].id == sd_storage::FATFS {
                definitions[index].dependency = Some((sd_storage::SDCARD, 1));
            }
            if matches!(definitions[index].id, sd_storage::FATFS | sd_storage::STORAGE) {
                definitions[index].timer_period = 1;
            }
            if resources::input_hd() && definitions[index].id == xlink_id() {
                definitions[index].dependency = Some((HID_ID, 1));
            }
            #[cfg(littledors_extended)]
            if definitions[index].id == resources::PSRAM_OWNER {
                return Err(b"recovery=service-id\r\n");
            }
            #[cfg(feature = "console-integration")]
            if definitions[index].id == crate::console_transport::OWNER {
                return Err(b"recovery=service-id\r\n");
            }
            if definitions[index].id == crate::native_probe::LOG_CONTEXT {
                return Err(b"recovery=service-id\r\n");
            }
            count += 1;
        }
        if resources::input_hd()
            && [xlink_id(), HID_ID]
                .into_iter()
                .any(|id| !definitions[..count].iter().any(|service| service.id == id))
        {
            return Err(b"recovery=io-dependency\r\n");
        }
        let slots = littledors_runtime::service_slots(&fixed[..count])
            .map_err(|_| b"recovery=service-slot\r\n".as_slice())?;
        for (index, path) in config.services.into_iter().flatten().enumerate() {
            let slot = slots[index];
            #[cfg(feature = "usbfile-on-demand")]
            if path == crate::usbfile::PATH && fixed[index].is_none() {
                if definitions[..count].iter().filter(|s| s.id == crate::usbfile::ID).count() != 1 {
                    return Err(b"recovery=service-id\r\n");
                }
                self.deferred_usbfile = Some(crate::usbfile::Deferred {
                    slot,
                    ram: deferred_ram,
                    identity: identities[index],
                });
                continue;
            }
            #[cfg(all(feature = "independent-littlefs", not(littledors_rp2350)))]
            if slot >= crate::load_arena::fixed_service_limit() {
                return Err(b"recovery=service-slot\r\n");
            }
            let base = SERVICE_BASE + (slot * SERVICE_BYTES) as u32;
            let image = crate::capsule::open(path, Kind::Service, |capsule| {
                if capsule.identity() != identities[index] {
                    return Err(ModuleError::Integrity);
                }
                if capsule.requires_arena()
                    || crate::load_arena::prefer(
                        capsule.plan.relocatable,
                        capsule.plan.ram,
                        SERVICE_BYTES,
                    )
                {
                    let (image, extent) = capsule.arena()?;
                    self.allocations[slot] = Some(extent);
                    return Ok(image);
                }
                capsule.fixed(base, SERVICE_BYTES)
            })
            .map_err(capsule_error)?;
            self.modules[slot] = Some((definitions[index].id, image));
        }
        #[cfg(feature = "usbfile-on-demand")]
        if self.deferred_usbfile.is_some() {
            let index = definitions[..count]
                .iter().position(|definition| definition.id == crate::usbfile::ID).unwrap();
            definitions.copy_within(index + 1..count, index);
            count -= 1;
        }
        let shell = self.shell.unwrap();
        self.native_shell = crate::shell_abi::initialize(shell)?;
        critical_section::with(|cs| {
            *REGISTRATION.borrow_ref_mut(cs) = Some(Registration {
                #[cfg(feature = "pio-usb-host")]
                hid_owner: None,
                context: 0,
                image: None,
                usb: bridge::Registry::new(
                    Mode::Normal,
                    Budget {
                        endpoint_limit: 15,
                        packet_bytes: 320,
                        hid_host: {
                            #[cfg(feature = "pio-usb-host")]
                            {
                                crate::usb_host::available()
                            }
                            #[cfg(not(feature = "pio-usb-host"))]
                            {
                                false
                            }
                        },
                    },
                ),
            });
        });
        self.registry
            .start(&definitions[..count], 0, |id, op, arg| {
                call(&self.modules, id, op, arg)
            })
            .map_err(|error| match error {
                RegistryError::Shutdown(_) => b"recovery=service-shutdown\r\n".as_slice(),
                _ => b"recovery=service-start\r\n".as_slice(),
            })
    }

    pub fn tick(&mut self, tick: u64) -> bool {
        self.registry
            .tick(tick, |id, op, arg| call(&self.modules, id, op, arg))
            .is_ok()
    }

    #[cfg(feature = "remote-maintenance")]
    pub fn stop_for_maintenance(&mut self) -> bool {
        let stopped = self.stop_services();
        #[cfg(littledors_xip)]
        let stopped = stopped && self.modules.iter().flatten().all(|(_, image)| {
            crate::capsule::retire_xip(*image, true).is_ok()
        });
        stopped
    }

    pub fn stop_after_step_failure(&mut self) {
        let _ = self.stop_services();
    }

    fn stop_services(&mut self) -> bool {
        // No code or buffer is handed back here: recovery resets or preserves
        // the reserved state if the registry cannot confirm shutdown.
        if self
            .registry
            .stop(|id, op, arg| call(&self.modules, id, op, arg))
            .is_err()
        {
            #[cfg(littledors_xip)]
            for (_, image) in self.modules.iter().flatten() {
                let _ = crate::capsule::retire_xip(*image, false);
            }
            #[cfg(feature = "heap-profile")]
            for (module, allocation) in self.modules.iter().zip(self.allocations) {
                if let (Some((_, image)), None) = (module, allocation) {
                    crate::memory_inventory::retired(*image, false);
                }
            }
            for extent in self.allocations.into_iter().flatten() {
                let _ = crate::load_arena::reclaim(extent, false);
            }
            return false;
        }
        true
    }

    pub fn has_subscribers(&self) -> bool {
        critical_section::with(|cs| STEP_SUBSCRIPTIONS.borrow(cs).get() != 0)
    }

    pub fn poll_subscribers(&self) -> bool {
        poll_subscribers(&self.modules)
    }

    pub fn count(&self) -> usize {
        self.registry.services().count()
    }

    pub fn usb_plan(&self) -> Option<bridge::Plan> {
        self.usb_plan
    }

    #[cfg(feature = "pio-usb-host")]
    pub fn hid_owner(&self) -> Option<u32> {
        self.hid_owner
    }

    pub fn has_xlink(&self) -> bool {
        self.registry.discover(xlink_id(), 1).is_some()
    }

    pub fn poll_xlink(&self) -> bool {
        call(&self.modules, xlink_id(), littledors_sdk::STEP, 0) == 0
    }

    pub fn shell(&self) -> Loaded {
        self.shell
            .expect("a running service group has an initialized shell")
    }

    pub fn native_shell(&self) -> bool {
        self.native_shell
    }

    pub fn snapshots(&self) -> [Option<(u32, Loaded)>; SERVICE_SLOTS] {
        self.modules
    }
}

pub(crate) fn poll_subscribers(modules: &[Option<(u32, Loaded)>; SERVICE_SLOTS]) -> bool {
    let subscribed = critical_section::with(|cs| STEP_SUBSCRIPTIONS.borrow(cs).get());
    modules.iter().enumerate().all(|(slot, module)| {
        module.is_none_or(|(id, image)| {
            subscribed & (1 << slot) == 0
                || call_slot(slot, image, id, littledors_sdk::STEP, 0) == 0
        })
    })
}

pub fn request_service(
    modules: &[Option<(u32, Loaded)>; SERVICE_SLOTS],
    id: u32,
    arg: u32,
) -> Option<i32> {
    #[cfg(feature = "usbfile")]
    if id == crate::usbfile::ID {
        return Some(UNSUPPORTED);
    }
    // The reader runs synchronously from the same executor and cannot race a
    // timer event. The console holds images from the published boot registry.
    let (slot, image) = find_module(modules, id)?;
    Some(call_slot(slot, image, id, littledors_sdk::IPC, arg))
}

#[cfg(not(feature = "experimental-net-abi"))]
#[inline(always)]
fn experimental_net_fallback(
    _context: u32,
    _operation: u32,
    _input: *const u8,
    _input_len: u32,
    _output: *mut u8,
    _output_len: u32,
) -> i32 {
    UNSUPPORTED
}

#[cfg(feature = "experimental-net-abi")]
fn experimental_net_fallback(
    context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if !crate::net_core_abi::applies(operation) {
        return UNSUPPORTED;
    }
    let frame = critical_section::with(|cs| *CALL_FRAME.borrow_ref(cs));
    let Some(CallFrame {
        owner,
        image,
        phase,
        ..
    }) = frame
    else {
        return INVALID;
    };
    if owner != context {
        return INVALID;
    }
    unsafe {
        crate::net_core_abi::dispatch(
            image,
            owner,
            phase == INIT,
            operation,
            input,
            input_len,
            output,
            output_len,
        )
    }
}

#[cfg(not(feature = "experimental-net-abi"))]
#[inline(always)]
fn retire_net_and_logical(id: u32) -> bool {
    resources::retire_logical(id)
}

#[cfg(feature = "experimental-net-abi")]
fn retire_net_and_logical(id: u32) -> bool {
    let gspi_quiet = crate::net_core_abi::stop_owner(id);
    resources::retire_logical(id) && gspi_quiet
}
