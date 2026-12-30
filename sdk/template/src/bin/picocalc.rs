#![no_std]
#![no_main]

use littledors_sdk::{Api, DEINIT, INIT, INVALID, IPC, STOP, io};

struct Host<'a>(&'a Api, u32);

impl Host<'_> {
    fn call(&self, op: u32, request: &[u8], response: &mut [u8]) -> i32 {
        unsafe {
            (self.0.dispatch)(
                self.1,
                op,
                request.as_ptr(),
                request.len() as u32,
                response.as_mut_ptr(),
                response.len() as u32,
            )
        }
    }

    fn io(&self, op: u32, token: u32, data: &[u8], out: &mut [u8]) -> Result<(), i32> {
        let mut request = [0; 102];
        request[..2].copy_from_slice(&io::VERSION);
        request[2..6].copy_from_slice(&token.to_le_bytes());
        request[6..6 + data.len()].copy_from_slice(data);
        check(self.call(op, &request[..6 + data.len()], out))
    }

    fn acquire(&self, name: &[u8]) -> Result<u32, i32> {
        let mut request = [0; 17];
        request[..2].copy_from_slice(&io::VERSION);
        request[2..2 + name.len()].copy_from_slice(name);
        let mut reply = [0; 4];
        check(self.call(io::ACQUIRE, &request[..2 + name.len()], &mut reply))?;
        Ok(u32::from_le_bytes(reply))
    }

    fn now(&self) -> Result<u64, i32> {
        let mut reply = [0; 8];
        check(self.call(io::MONOTONIC, &io::VERSION, &mut reply))?;
        Ok(u64::from_le_bytes(reply))
    }

    fn release(&self, token: &mut u32) -> Result<(), i32> {
        if *token != 0 {
            let value = core::mem::take(token);
            self.io(io::RELEASE, value, &[], &mut [])?;
        }
        Ok(())
    }
}

fn check(status: i32) -> Result<(), i32> {
    if status == 0 { Ok(()) } else { Err(status) }
}

/// # Safety
/// The loader owns the API table and serializes execution of this XSV.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    implementation::entry(&Host(api, owner), op, arg).unwrap_or_else(|status| status)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(feature = "picocalc-keyboard")]
#[path = "picocalc/keyboard.rs"]
mod implementation;
#[cfg(feature = "picocalc-lcd")]
#[path = "picocalc/lcd.rs"]
mod implementation;
