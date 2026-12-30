use core::cell::RefCell;
use critical_section::Mutex;
use littledors_runtime::{
    Loaded,
    boot::service_id,
    device::{Detection, Sensor},
};
use littledors_sdk::{INVALID, IO, device as wire};

use crate::target_shell::Console;

static SENSOR: Mutex<RefCell<Sensor>> = Mutex::new(RefCell::new(Sensor::new()));

fn backend(console: Option<&Console>, operation: u32) -> Option<i32> {
    console?.device_service(service_id("v-sensor.xsv"), operation)
}

pub fn detect(console: Option<&Console>) {
    if !critical_section::with(|cs| SENSOR.borrow_ref(cs).can_detect()) {
        return;
    }
    let detection = match backend(console, wire::SENSOR_PROBE) {
        None => Detection::Absent,
        Some(wire::SENSOR_SIGNATURE) => Detection::Ready,
        Some(_) => Detection::Fault,
    };
    critical_section::with(|cs| SENSOR.borrow_ref_mut(cs).detect(detection));
}

pub fn turn(console: Option<&Console>) {
    let pending = critical_section::with(|cs| SENSOR.borrow_ref(cs).pending());
    if pending {
        let result = backend(console, wire::SENSOR_SAMPLE)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(IO);
        critical_section::with(|cs| SENSOR.borrow_ref_mut(cs).complete(result));
    }
    finish_stop(console);
}

fn finish_stop(console: Option<&Console>) {
    if critical_section::with(|cs| SENSOR.borrow_ref(cs).stopping()) {
        // Only this fixture has the synchronous stop contract. Any other
        // response leaves the request and owner quarantined until reboot.
        let quiet = backend(console, wire::SENSOR_STOP) == Some(wire::SENSOR_QUIET);
        critical_section::with(|cs| SENSOR.borrow_ref_mut(cs).acknowledge_stop(quiet));
    }
}

pub fn retire(owner: u32, console: Option<&Console>) {
    critical_section::with(|cs| SENSOR.borrow_ref_mut(cs).retire(owner));
    finish_stop(console);
}

/// Caller authenticates the active foreground context and its loaded image.
pub unsafe fn dispatch(
    image: Loaded,
    owner: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (a, b) = (input.addr(), output.addr());
    let (n, m) = (wire::REQUEST_BYTES, wire::RESPONSE_BYTES);
    if input_len as usize != n
        || output_len as usize != m
        || !image.allows_buffer(a, n, false)
        || !image.allows_buffer(b, m, true)
        || (a < b + m && b < a + n)
    {
        return INVALID;
    }
    // Range checks above establish the bounds and rule out address wrap.
    let request = unsafe { input.cast::<[u8; wire::REQUEST_BYTES]>().read() };
    let response = critical_section::with(|cs| SENSOR.borrow_ref_mut(cs).dispatch(owner, &request));
    match response {
        Ok(words) => {
            for (index, word) in words.into_iter().enumerate() {
                unsafe {
                    output
                        .add(index * 4)
                        .cast::<[u8; 4]>()
                        .write(word.to_le_bytes())
                };
            }
            0
        }
        Err(status) => status,
    }
}
