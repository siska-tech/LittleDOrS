#![no_main]
#![no_std]

use core::cell::UnsafeCell;
use littledors_sdk::{self as abi, Api, usbfile as mailbox};
use littledors_usbfile::{Backend, Ingest, Session};

struct State(UnsafeCell<Session>);
// The Core invokes this capsule synchronously from one thread.
unsafe impl Sync for State {}
#[used]
#[unsafe(link_section = ".data.module_state")]
static SESSION: State = State(UnsafeCell::new(Session::new()));

struct Call<'a> {
    api: &'a Api,
    owner: u32,
}

impl Call<'_> {
    fn dispatch(&self, operation: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        let result = unsafe {
            (self.api.dispatch)(
                self.owner,
                operation,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        };
        if result < 0 {
            Err(result)
        } else if result as usize > output.len() {
            Err(abi::INVALID)
        } else {
            Ok(result as usize)
        }
    }
}

impl Backend for Call<'_> {
    fn vfs(&mut self, operation: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        self.dispatch(operation, input, output)
    }

    fn write_mode(&mut self) -> bool {
        self.dispatch(mailbox::WRITE_MODE, &[], &mut [0]).is_ok_and(|len| len == 1)
    }

    fn submit_write(&mut self, request: &[u8]) -> Result<(), u16> {
        let mut status = [0; 2];
        if self.dispatch(mailbox::WRITE_REQUEST, request, &mut status) != Ok(2) {
            return Err(littledors_usbfile::IO);
        }
        match u16::from_le_bytes(status) {
            0 => Ok(()),
            status => Err(status),
        }
    }

    fn poll_write(&mut self, output: &mut [u8]) -> Option<Result<usize, u16>> {
        let mut response = [0; 10];
        let result = match self.dispatch(mailbox::WRITE_RESULT, &[], &mut response) {
            Ok(0) => return None,
            Ok(size @ 2..=10) => match u16::from_le_bytes([response[0], response[1]]) {
                0 => {
                    output[..size - 2].copy_from_slice(&response[2..size]);
                    Ok(size - 2)
                }
                status => Err(status),
            },
            _ => Err(littledors_usbfile::IO),
        };
        Some(result)
    }
}

// ABI 1.0 sets r9 to the loaded SRAM base. Pass the linker-defined state
// offset as well, so neither code nor read-only data needs an SRAM address.
core::arch::global_asm!(
    ".section .text.module_entry, \"ax\", %progbits",
    ".global module_entry",
    ".thumb_func",
    "module_entry:",
    "push {{r4, lr}}",
    "sub sp, #8",
    "mov r4, r9",
    "str r4, [sp]",
    "ldr r4, 1f",
    "str r4, [sp, #4]",
    "bl usbfile_entry",
    "add sp, #8",
    "pop {{r4, pc}}",
    ".balign 4",
    "1: .word MODULE_STATE_OFFSET",
);

/// # Safety
/// The veneer passes a valid ABI table and this capsule's state allocation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn usbfile_entry(
    api: &Api,
    owner: u32,
    phase: u32,
    argument: u32,
    base: usize,
    offset: usize,
) -> i32 {
    let state = (base + offset) as *const State;
    let session = unsafe { &mut *(*state).0.get() };
    let mut packet = [0; mailbox::PACKET_BYTES];
    let mut call = Call { api, owner };
    match phase {
        abi::INIT | abi::START => 0,
        abi::STOP | abi::DEINIT => {
            session.end();
            0
        }
        abi::IPC => match argument {
            mailbox::START_SESSION => match call.dispatch(mailbox::PULL, &[], &mut packet) {
                Ok(5) => {
                    session.start(
                        u32::from_le_bytes(packet[..4].try_into().unwrap()),
                        packet[4],
                    );
                    0
                }
                _ => abi::IO,
            },
            mailbox::END_SESSION => {
                session.end();
                0
            }
            mailbox::PACKET => {
                let Ok(count) = call.dispatch(mailbox::PULL, &[], &mut packet) else {
                    return abi::IO;
                };
                match session.ingest(&packet[..count], &mut call) {
                    Ingest::Broken => abi::INVALID,
                    Ingest::More => 0,
                    Ingest::Reply => 1,
                    Ingest::Pending => mailbox::MUTATION_PENDING,
                }
            }
            mailbox::NEXT_PACKET => {
                if !session.resume_write(&mut call) {
                    return mailbox::MUTATION_PENDING;
                }
                let count = session.take(&mut packet);
                if count == 0 {
                    return if session.disconnected() {
                        mailbox::DISCONNECT
                    } else {
                        0
                    };
                }
                call.dispatch(mailbox::PUSH, &packet[..count], &mut [])
                    .map_or(abi::IO, |_| 1)
            }
            _ => abi::INVALID,
        },
        _ => abi::UNSUPPORTED,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
