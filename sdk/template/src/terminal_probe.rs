use littledors_sdk::{Api, BUSY, CONTINUE, INVALID, IO, LOG, STEP, UNSUPPORTED, terminal as w};

pub fn entry(api: &Api, context: u32, operation: u32) -> i32 {
    static mut STATE: (u32, u32, u32) = (0, 0, 0);
    if operation != STEP {
        return 0;
    }
    let (stage, generation, ticket) = unsafe { *(&raw const STATE) };
    let mut response = [0; w::RESPONSE_BYTES];
    let mut disconnected = false;
    let mut call = |op, id, epoch, arg, bytes: &[u8]| {
        let mut request = [0; w::RESPONSE_BYTES];
        request[..w::HEADER].copy_from_slice(&w::request(op, id, epoch, arg));
        request[w::HEADER..w::HEADER + bytes.len()].copy_from_slice(bytes);
        let status = unsafe {
            (api.dispatch)(
                context,
                w::DISPATCH,
                request.as_ptr(),
                (w::HEADER + bytes.len()) as u32,
                response.as_mut_ptr(),
                w::RESPONSE_BYTES as u32,
            )
        };
        disconnected |= status == IO;
        let word = |offset| u32::from_le_bytes(response[offset..offset + 4].try_into().unwrap());
        (
            status,
            word(0),
            word(4),
            response[w::HEADER..w::HEADER + 4] == *b"hell",
        )
    };
    let result = (|| {
        let next = match stage {
            0 => {
                let (status, id, caps, _) = call(w::ENUMERATE, 0, 0, 0, &[]);
                if status == UNSUPPORTED {
                    return report(api, context, b"Terminal absent PASS");
                }
                let needed = w::CAP_READ | w::CAP_WRITE | w::CAP_ASYNC;
                if status != 0
                    || caps & needed != needed
                    || id != 1
                    || call(w::SIZE, id, 0, 0, &[]).0 != UNSUPPORTED
                {
                    return INVALID;
                }
                let (0, generation, _, _) = call(w::SELECT, id, 0, 0, &[]) else {
                    return INVALID;
                };
                let (0, ticket, _, _) = call(w::WRITE, id, generation, 5, b"hello") else {
                    return INVALID;
                };
                if call(w::POLL, id, generation, ticket, &[]).0 != BUSY {
                    return INVALID;
                }
                (1, generation, ticket)
            }
            1 => {
                if !matches!(
                    call(w::POLL, 1, generation, ticket, &[]),
                    (0, w::COMPLETE, 4, _)
                ) {
                    return INVALID;
                }
                // The first four bytes are committed. Submit only the untransferred suffix.
                let (0, ticket, _, _) = call(w::WRITE, 1, generation, 1, b"o") else {
                    return INVALID;
                };
                (2, generation, ticket)
            }
            2 => {
                if !matches!(
                    call(w::POLL, 1, generation, ticket, &[]),
                    (0, w::COMPLETE, 1, _)
                ) {
                    return INVALID;
                }
                let (0, ticket, _, _) = call(w::READ, 1, generation, 4, &[]) else {
                    return INVALID;
                };
                (3, generation, ticket)
            }
            3 => {
                if call(w::POLL, 1, generation, ticket, &[]) != (0, w::COMPLETE, 4, true)
                    || call(w::RELEASE, 1, generation, 0, &[]).0 != 0
                {
                    return INVALID;
                }
                (4, generation, 0)
            }
            4 => {
                let (0, new, _, _) = call(w::SELECT, 1, 0, 0, &[]) else {
                    return INVALID;
                };
                if new == generation || call(w::READ, 1, generation, 1, &[]).0 != INVALID {
                    return INVALID;
                }
                return report(api, context, b"Terminal Rust PASS");
            }
            _ => return INVALID,
        };
        unsafe { *(&raw mut STATE) = next };
        CONTINUE
    })();
    if disconnected {
        return report(api, context, b"Terminal disconnected");
    }
    result
}

fn report(api: &Api, context: u32, message: &[u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            context,
            LOG,
            message.as_ptr(),
            message.len() as u32,
            core::ptr::null_mut(),
            0,
        )
    }
}
