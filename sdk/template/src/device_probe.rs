#[cfg(not(feature = "device-sensor"))]
use littledors_sdk::{BUSY, CONTINUE, INVALID, LOG, STEP, UNSUPPORTED};
use littledors_sdk::{Api, device as wire};

#[cfg(feature = "device-sensor")]
pub fn entry(_: &Api, _: u32, operation: u32, argument: u32) -> i32 {
    if operation != littledors_sdk::IPC {
        return 0;
    }
    match argument {
        wire::SENSOR_PROBE => wire::SENSOR_SIGNATURE,
        wire::SENSOR_SAMPLE => 123,
        wire::SENSOR_STOP if cfg!(feature = "device-stop-failure") => littledors_sdk::IO,
        wire::SENSOR_STOP => wire::SENSOR_QUIET,
        _ => littledors_sdk::UNSUPPORTED,
    }
}

#[cfg(not(feature = "device-sensor"))]
pub fn entry(api: &Api, context: u32, operation: u32, _: u32) -> i32 {
    // Foreground invocation is serialized on Core 0.
    static mut HANDLE: (u32, u32) = (0, 0);
    if operation == littledors_sdk::INIT {
        unsafe { (&raw mut HANDLE).write((0, 0)) };
    }
    if operation != STEP {
        return 0;
    }
    let call = |op, id, generation, argument| {
        let request = wire::request(op, id, generation, argument);
        let mut response = [0; wire::RESPONSE_BYTES];
        let status = unsafe {
            (api.dispatch)(context, wire::DISPATCH, request.as_ptr(), request.len() as u32,
                response.as_mut_ptr(), response.len() as u32)
        };
        if status == 0 { Ok(wire::response(&response)) } else { Err(status) }
    };
    let run = || -> Result<i32, i32> {
        let (generation, ticket) = unsafe { (&raw const HANDLE).read() };
        let id = wire::VIRTUAL_SENSOR;
        if generation == 0 {
            let info = call(wire::ENUMERATE, 0, 0, 0)?;
            if info != [id, wire::SENSOR, 1, wire::SAMPLE, wire::READY, 1]
                || call(wire::DESCRIBE, id, 0, 0)? != info
            {
                return Err(INVALID);
            }
            let generation = call(wire::ACQUIRE, id, 0, 0)?[0];
            if call(wire::SUBMIT, id, generation, 9) != Err(UNSUPPORTED) {
                return Err(INVALID);
            }
            let cancelled = call(wire::SUBMIT, id, generation, wire::SAMPLE)?[0];
            if call(wire::SUBMIT, id, generation, wire::SAMPLE) != Err(BUSY) {
                return Err(INVALID);
            }
            call(wire::CANCEL, id, generation, cancelled)?;
            if call(wire::POLL, id, generation, cancelled)?[0] != wire::CANCELLED {
                return Err(INVALID);
            }
            let ticket = call(wire::SUBMIT, id, generation, wire::SAMPLE)?[0];
            if call(wire::POLL, id, generation, ticket) != Err(BUSY) {
                return Err(INVALID);
            }
            unsafe { (&raw mut HANDLE).write((generation, ticket)) };
            return Ok(CONTINUE);
        }
        if call(wire::POLL, id, generation, ticket)?[1] != 123 {
            return Err(INVALID);
        }
        // Implicit retirement must clear the owner on return.
        let message = b"Device Rust PASS";
        Ok(unsafe {
            (api.dispatch)(context, LOG, message.as_ptr(), message.len() as u32,
                core::ptr::null_mut(), 0)
        })
    };
    run().unwrap_or_else(|status| status)
}
