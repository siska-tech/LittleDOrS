#![no_std]
#![no_main]

use core::cell::UnsafeCell;

use littledors_sdk::resource;
use littledors_sdk::{Api, BUSY, DEINIT, EVENT, INIT, INVALID, START, STEP, STOP, UNSUPPORTED};
use littledors_xlink::{
    REPLY_MAX, REQUEST_MAX, Record,
    adapter::{Adapter, UartBridge},
    link::{Mode, Responder, Rx},
};

const ACQUIRE: u32 = 0x0004_0000;
const RELEASE: u32 = 0x0004_0001;
const CLOCK: u32 = 0x0004_0002;
const UART_RX: u32 = 0x0004_0003;
const UART_TX: u32 = 0x0004_0004;
const BOOT_QUERY: u32 = 0x0004_0005;
const REQUEST: u32 = 0x0004_0006;
const HD_STEP: u32 = 0x0004_0007;

struct State {
    link: Adapter,
    context: Option<u32>,
    running: bool,
    hd: bool,
}

struct Resident(UnsafeCell<State>);

// The scheduler services this entry from only one Thread and never recursively.
unsafe impl Sync for Resident {}

static RESIDENT: Resident = Resident(UnsafeCell::new(State {
    link: Adapter::new(cfg!(feature = "protected-vfs-fixture")),
    context: None,
    running: false,
    hd: false,
}));

#[derive(Clone, Copy)]
struct Core<'a> {
    api: &'a Api,
    context: u32,
}

impl Core<'_> {
    fn dispatch(self, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
        unsafe {
            (self.api.dispatch)(
                self.context,
                operation,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        }
    }
}

impl UartBridge for Core<'_> {
    fn clock_us(&self) -> u64 {
        let mut bytes = [0; 8];
        if self.dispatch(CLOCK, &[], &mut bytes) == 8 {
            u64::from_le_bytes(bytes)
        } else {
            0
        }
    }

    fn read_uart(&mut self) -> Rx {
        let mut data = [0];
        match self.dispatch(UART_RX, &[], &mut data) {
            0 => Rx::Empty,
            1 => Rx::Byte(data[0]),
            _ => Rx::Loss,
        }
    }

    fn try_uart_write(&mut self, byte: u8) -> bool {
        self.dispatch(UART_TX, &[byte], &mut []) == 1
    }
}

impl Responder for Core<'_> {
    fn boot_available(&self) -> bool {
        self.dispatch(BOOT_QUERY, &[], &mut []) == 1
    }

    fn invalidate_session(&mut self) {
        self.dispatch(REQUEST, &[2], &mut []);
    }

    fn legacy_boot(&mut self, request: &Record, reply: &mut [u8; REPLY_MAX]) -> usize {
        self.command(Mode::Legacy, request, reply)
    }

    fn command(&mut self, mode: Mode, request: &Record, reply: &mut [u8; REPLY_MAX]) -> usize {
        let mut input = [0; REQUEST_MAX + 2];
        input[0] = u8::from(mode == Mode::Protected);
        input[1] = request.kind;
        let end = 2 + request.payload().len();
        input[2..end].copy_from_slice(request.payload());
        let count = self.dispatch(REQUEST, &input[..end], reply);
        usize::try_from(count)
            .ok()
            .filter(|&count| count <= reply.len())
            .unwrap_or(0)
    }
}

/// # Safety
/// The caller provides an ABI 1.0 table for the duration of the entry and
/// serializes all invocations, including timer events and callback re-entry.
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
    if !api.compatible(0) || context == 0 {
        return INVALID;
    }
    let state = unsafe { &mut *RESIDENT.0.get() };
    let mut core = Core { api, context };
    match operation {
        INIT if state.context.is_none() => {
            state.context = Some(context);
            let result = core.dispatch(
                resource::ACQUIRE,
                &[
                    1,
                    0,
                    resource::UART,
                    0,
                    resource::EXCLUSIVE,
                    resource::GPIO,
                    0,
                    resource::EXCLUSIVE,
                    resource::GPIO,
                    1,
                    resource::EXCLUSIVE,
                ],
                &mut [0; 12],
            );
            if result != 0 && (cfg!(feature = "require-resource-api") || result != UNSUPPORTED) {
                return result;
            }
            0
        }
        _ if state.context != Some(context) => INVALID,
        START if !state.running => {
            let result = core.dispatch(ACQUIRE, &[1, u8::from(argument == 1)], &mut []);
            if result == 0 {
                state.hd = argument == 1;
                state.link.start();
                state.running = true;
            }
            result
        }
        STEP | EVENT if state.running && state.hd => core.dispatch(HD_STEP, &[], &mut []),
        STEP | EVENT if state.running => {
            let mut responder = core;
            state.link.step(&mut core, &mut responder);
            0
        }
        STOP if state.running => {
            let result = core.dispatch(RELEASE, &[], &mut []);
            if result == 0 {
                state.link.stop();
                state.running = false;
            }
            result
        }
        STOP => 0,
        DEINIT if !state.running => {
            state.context = None;
            0
        }
        DEINIT | START => BUSY,
        _ => UNSUPPORTED,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
