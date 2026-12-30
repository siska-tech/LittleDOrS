#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

use littledors_sdk::{Api, INVALID, STEP, extended_memory as wire};

const BLOCK: usize = 256;
const BYTES: u32 = 1024 * 1024;

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

fn crc(mut state: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        state ^= u32::from(byte);
        for _ in 0..8 {
            let polynomial = if state & 1 == 0 { 0 } else { 0xedb8_8320 };
            state = (state >> 1) ^ polynomial;
        }
    }
    state
}

#[cfg_attr(target_os = "none", unsafe(no_mangle))]
#[cfg_attr(target_os = "none", unsafe(link_section = ".text.module_entry"))]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, operation: u32, arg: u32) -> i32 {
    if operation != STEP {
        return 0;
    }
    let dispatch = unsafe { (*api).dispatch };
    let call = |op, input: &[u8], output: &mut [u8]| unsafe {
        dispatch(
            owner,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    };
    let mut version = [0; 2];
    let status = call(wire::DISCOVER, &[], &mut version);
    if status < 0 {
        return status;
    }
    if status != 2 || version != wire::VERSION {
        return INVALID;
    }

    let mut token = [0; 4];
    let mut request = [0; BLOCK + 8];
    request[..4].copy_from_slice(&BYTES.to_le_bytes());
    request[4..8].copy_from_slice(&(BLOCK as u32).to_le_bytes());
    let status = call(wire::ALLOCATE, &request[..8], &mut token);
    if status != 4 {
        return if status < 0 { status } else { INVALID };
    }
    request[..4].copy_from_slice(&token);

    let check = (|| {
        let mut state = 1u32;
        let mut expected = u32::MAX;
        let mut observed = u32::MAX;
        let mut reply = [0; BLOCK + 8];
        let first = if cfg!(target_os = "none") || arg != 0 {
            BYTES - 4096
        } else {
            0
        };
        for offset in (first..BYTES).step_by(BLOCK) {
            request[4..8].copy_from_slice(&offset.to_le_bytes());
            for byte in &mut request[8..] {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                *byte = (state >> 24) as u8;
            }
            expected = crc(expected, &request[8..]);
            if call(wire::WRITE, &request, &mut reply[..8]) != 8
                || word(&reply) != BLOCK as u32
                || word(&reply[4..]) != 0
            {
                return INVALID;
            }
        }
        for offset in (first..BYTES).step_by(BLOCK) {
            request[4..8].copy_from_slice(&offset.to_le_bytes());
            if call(wire::READ, &request[..8], &mut reply) != reply.len() as i32
                || word(&reply) != BLOCK as u32
                || word(&reply[4..]) != 0
            {
                return INVALID;
            }
            observed = crc(observed, &reply[8..]);
        }
        if observed == expected { 0 } else { INVALID }
    })();
    let release = call(wire::RELEASE, &token, &mut []);
    if check == 0 { release } else { check }
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
