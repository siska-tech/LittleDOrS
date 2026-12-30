//! Application lifecycle 1.0 (`app-lifecycle`): the Core's one
//! `littledors_runtime::launch::LaunchStack` behind `littledors_sdk::launch`.
//! Only the app the home lifecycle is running can reach it; every buffer is
//! checked against that image. Nothing here starts code: the lifecycle loop
//! in `picocalc_console` applies a request after the app has exited.
use core::cell::RefCell;
use critical_section::Mutex;
use littledors_runtime::Loaded;
pub(crate) use littledors_runtime::launch::Request;
use littledors_runtime::launch::LaunchStack;
use littledors_sdk::launch::{self as wire, PATH_BYTES};
use littledors_sdk::{INVALID, NO_RESOURCE};

static STACK: Mutex<RefCell<LaunchStack>> = Mutex::new(RefCell::new(LaunchStack::new()));

fn with<R>(f: impl FnOnce(&mut LaunchStack) -> R) -> R {
    critical_section::with(|cs| f(&mut STACK.borrow_ref_mut(cs)))
}

pub(crate) fn configure(home: Option<&str>) {
    with(|s| s.configure(home.map(str::as_bytes)));
}

pub(crate) fn begin() -> bool {
    with(LaunchStack::begin)
}

pub(crate) fn top(out: &mut [u8; PATH_BYTES]) -> Option<usize> {
    with(|s| s.top(out))
}

pub(crate) fn exited(status: i32) -> Request {
    with(|s| s.exited(status))
}

pub(crate) fn start_failed(status: i32) -> bool {
    with(|s| s.start_failed(status))
}

pub(crate) fn applies(operation: u32) -> bool {
    (wire::DISPATCH..=wire::SYSTEM).contains(&operation)
}

/// # Safety
/// `input`/`output` come from the running app; both are checked against
/// `image` before use.
pub(crate) unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (in_len, out_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), in_len, false)
        || !image.allows_buffer(output.addr(), out_len, true)
    {
        return INVALID;
    }
    let input = unsafe { core::slice::from_raw_parts(input, in_len) };
    let output = unsafe { core::slice::from_raw_parts_mut(output, out_len) };
    if operation != wire::SYSTEM {
        return with(|s| s.call(operation, input, output));
    }
    const TEXT: &[u8] = concat!("LittleDOʳS ", env!("CARGO_PKG_VERSION")).as_bytes();
    if !input.is_empty() || with(|s| s.depth()) == 0 {
        return INVALID;
    }
    let Some(out) = output.get_mut(..8 + TEXT.len()) else {
        return NO_RESOURCE;
    };
    let board = if cfg!(littledors_rp2350) {
        wire::BOARD_PICOCALC_RP2350
    } else {
        wire::BOARD_PICOCALC_RP2040
    };
    out[..8].copy_from_slice(&[
        littledors_sdk::ABI_MAJOR,
        littledors_sdk::ABI_MINOR,
        wire::VERSION[0],
        wire::VERSION[1],
        board,
        0,
        0,
        0,
    ]);
    out[8..].copy_from_slice(TEXT);
    out.len() as i32
}
