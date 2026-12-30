use core::cell::RefCell;
use critical_section::Mutex;
use littledors_runtime::{Loaded, terminal::virtual_backend::VirtualConsole};
use littledors_sdk::{INVALID, terminal as wire};

static TERMINAL: Mutex<RefCell<VirtualConsole>> = Mutex::new(RefCell::new(VirtualConsole::new()));

pub fn turn() {
    critical_section::with(|cs| TERMINAL.borrow_ref_mut(cs).turn());
}

pub fn retire(owner: u32) {
    critical_section::with(|cs| TERMINAL.borrow_ref_mut(cs).retire(owner));
}

/// Only the active foreground XAP can reach this dispatch.
pub unsafe fn dispatch(
    image: Loaded,
    owner: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (a, b) = (input.addr(), output.addr());
    let (n, m) = (input_len as usize, wire::RESPONSE_BYTES);
    if !(wire::HEADER..=m).contains(&n)
        || output_len as usize != m
        || !image.allows_buffer(a, n, false)
        || !image.allows_buffer(b, m, true)
        || (a < b + m && b < a + n)
    {
        return INVALID;
    }
    let mut request = [0; wire::RESPONSE_BYTES];
    unsafe { input.copy_to_nonoverlapping(request.as_mut_ptr(), n) };
    match critical_section::with(|cs| TERMINAL.borrow_ref_mut(cs).dispatch(owner, &request[..n])) {
        Ok(response) => {
            unsafe { response.as_ptr().copy_to_nonoverlapping(output, m) };
            0
        }
        Err(status) => status,
    }
}
