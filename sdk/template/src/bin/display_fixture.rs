#![no_std]
#![no_main]

use littledors_sdk::{Api, INVALID, display as w};

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }) else {
        return INVALID;
    };
    if !api.compatible(0) {
        return INVALID;
    }
    #[cfg(feature = "display-backend")]
    return backend::entry(api, owner, op, arg);
    #[cfg(not(feature = "display-backend"))]
    client::entry(api, owner, op, arg)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(feature = "display-backend")]
mod backend {
    use super::*;
    use littledors_sdk::{DEINIT, IO, IPC, STOP};

    const RGB: bool = cfg!(feature = "display-rgb");
    const MONO: bool = !RGB && cfg!(feature = "display-mono");
    const WIDTH: usize = if RGB {
        48
    } else if MONO {
        128
    } else {
        16
    };
    const HEIGHT: usize = if RGB {
        12
    } else if MONO {
        64
    } else {
        2
    };
    const BYTES_PER_PIXEL: usize = if RGB { 2 } else { 1 };
    const PITCH: usize = if MONO {
        WIDTH / 8
    } else {
        WIDTH * BYTES_PER_PIXEL
    };
    const SIZE: usize = PITCH * HEIGHT;
    static mut GRAM: [u8; SIZE] = [0; SIZE];
    #[unsafe(no_mangle)]
    static mut DISPLAY_VISIBLE: [u8; SIZE] = [0; SIZE];
    static mut PRESENT_RECT: [u16; 4] = [0; 4];
    static mut DELAY: u8 = 0;
    #[unsafe(no_mangle)]
    static mut DISPLAY_SCREEN: [u8; 32] = [b' '; 32];
    static mut CURSOR: (usize, usize, u8) = (0, 0, 0);

    fn terminal(bytes: &[u8]) {
        let screen = unsafe { (&raw mut DISPLAY_SCREEN).as_mut().unwrap() };
        let (x, y, esc) = unsafe { (&raw mut CURSOR).as_mut().unwrap() };
        let newline = |screen: &mut [u8; 32], x: &mut usize, y: &mut usize| {
            *x = 0;
            if *y == 0 {
                *y = 1;
            } else {
                screen.copy_within(16.., 0);
                screen[16..].fill(b' ');
            }
        };
        for &byte in bytes {
            *esc = match (*esc, byte) {
                (_, 27) => 1,
                (1, b'[') => 2,
                (2, b'2') => 3,
                (3, b'J') => {
                    screen.fill(b' ');
                    0
                }
                (2, b'H') => {
                    (*x, *y) = (0, 0);
                    0
                }
                (2..=4, 0x20..=0x3f) => 4,
                (0, b'\r') => {
                    *x = 0;
                    0
                }
                (0, b'\n') => {
                    newline(screen, x, y);
                    0
                }
                (0, 8) => {
                    *x = x.saturating_sub(1);
                    0
                }
                (0, b' '..=b'~') => {
                    if *x == 16 {
                        newline(screen, x, y);
                    }
                    screen[*y * 16 + *x] = byte;
                    *x += 1;
                    0
                }
                _ => 0,
            };
        }
    }

    fn pull(api: &Api, owner: u32, out: &mut [u8]) -> i32 {
        unsafe {
            (api.dispatch)(
                owner,
                w::WORKER,
                core::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as u32,
            )
        }
    }

    pub fn entry(api: &Api, owner: u32, op: u32, arg: u32) -> i32 {
        if matches!(op, STOP | DEINIT) {
            unsafe { (&raw mut DELAY).write(0) };
            return 0;
        }
        if op != IPC {
            return 0;
        }
        match arg {
            w::WORKER_PROBE => {
                if RGB {
                    w::WORKER_RGB_FIXTURE
                } else if MONO {
                    w::WORKER_MONO
                } else {
                    w::WORKER_CELL
                }
            }
            w::WORKER_TERMINAL if !MONO && !RGB => {
                let mut bytes = [0; 64];
                let count = pull(api, owner, &mut bytes);
                if count == 0 {
                    unsafe {
                        (&raw mut DISPLAY_SCREEN).write([b' '; 32]);
                        (&raw mut CURSOR).write((0, 0, 0));
                    }
                    return 0;
                }
                if !(1..=64).contains(&count) {
                    return IO;
                }
                terminal(&bytes[..count as usize]);
                0
            }
            w::WORKER_STOP => {
                let mut generation = [0; 4];
                if pull(api, owner, &mut generation) != 4 {
                    return IO;
                }
                if cfg!(feature = "display-stop-fault") {
                    generation[0] ^= 1;
                } else {
                    unsafe { (&raw mut DELAY).write(0) };
                }
                unsafe {
                    (api.dispatch)(
                        owner,
                        w::WORKER_ACK,
                        generation.as_ptr(),
                        4,
                        core::ptr::null_mut(),
                        0,
                    )
                }
            }
            w::WORKER_TURN => {
                let mut bytes = [0; w::WORKER_BYTES];
                let count = pull(api, owner, &mut bytes);
                let delay = unsafe { (&raw mut DELAY).as_mut().unwrap() };
                match count {
                    0 => 0,
                    1 if bytes[0] == 1 => {
                        *delay = 0;
                        2
                    }
                    1 if *delay > 1 => {
                        *delay -= 1;
                        0
                    }
                    1 if *delay == 1 => {
                        *delay = 0;
                        present();
                        1
                    }
                    n if (w::HEADER as i32..=w::WORKER_BYTES as i32).contains(&n) => {
                        if bytes[2] == w::PRESENT {
                            let area = area(&bytes);
                            if !valid_rect(area) {
                                return 3;
                            }
                            unsafe {
                                (&raw mut PRESENT_RECT).write(area);
                            }
                            *delay = 3;
                            return 0;
                        }
                        if bytes[2] != w::TRANSFER || !transfer(&bytes[..n as usize]) {
                            3
                        } else {
                            1
                        }
                    }
                    _ => 3,
                }
            }
            _ => INVALID,
        }
    }

    fn transfer(bytes: &[u8]) -> bool {
        let half = |i| usize::from(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
        let (x, y, width, height) = (half(12), half(14), half(16), half(18));
        let stride = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
        let row_len = if MONO {
            width.div_ceil(8)
        } else {
            width * BYTES_PER_PIXEL
        };
        if width == 0
            || height == 0
            || x + width > WIDTH
            || y + height > HEIGHT
            || stride < row_len
            || stride
                .checked_mul(height - 1)
                .and_then(|prefix| prefix.checked_add(w::HEADER + row_len))
                != Some(bytes.len())
        {
            return false;
        }
        let gram = unsafe { (&raw mut GRAM).as_mut().unwrap() };
        for row in 0..height {
            let start = w::HEADER + row * stride;
            let data = &bytes[start..start + row_len];
            let row_start = (y + row) * PITCH;
            if MONO {
                for dx in 0..width {
                    let target = x + dx;
                    let mask = 0x80 >> (target % 8);
                    let byte = &mut gram[row_start + target / 8];
                    *byte &= !mask;
                    if data[dx / 8] & (0x80 >> (dx % 8)) != 0 {
                        *byte |= mask;
                    }
                }
            } else {
                let start = row_start + x * BYTES_PER_PIXEL;
                gram[start..start + row_len].copy_from_slice(data);
            }
        }
        true
    }

    fn area(bytes: &[u8]) -> [u16; 4] {
        core::array::from_fn(|i| u16::from_le_bytes([bytes[12 + i * 2], bytes[13 + i * 2]]))
    }

    fn valid_rect(rect: [u16; 4]) -> bool {
        let [x, y, width, height] = rect.map(usize::from);
        width > 0 && height > 0 && x + width <= WIDTH && y + height <= HEIGHT
    }

    fn present() {
        let [x, y, width, height] = unsafe { (&raw const PRESENT_RECT).read() }.map(usize::from);
        let gram = unsafe { (&raw const GRAM).as_ref().unwrap() };
        let visible = unsafe { (&raw mut DISPLAY_VISIBLE).as_mut().unwrap() };
        for row in y..y + height {
            let base = row * PITCH;
            if MONO {
                for col in x..x + width {
                    let mask = 0x80 >> (col % 8);
                    let i = base + col / 8;
                    visible[i] = (visible[i] & !mask) | (gram[i] & mask);
                }
            } else {
                let range = base + x * BYTES_PER_PIXEL..base + (x + width) * BYTES_PER_PIXEL;
                visible[range.clone()].copy_from_slice(&gram[range]);
            }
        }
    }
}

#[cfg(not(feature = "display-backend"))]
mod client {
    use super::*;
    use littledors_sdk::{BUSY, CONTINUE, IO, LOG, NOT_FOUND, STEP};
    static mut STATE: [u32; 5] = [0; 5];

    pub fn entry(api: &Api, owner: u32, op: u32, _arg: u32) -> i32 {
        if op != STEP {
            return 0;
        }
        let state = unsafe { (&raw mut STATE).as_mut().unwrap() };
        let [stage, generation, ticket, tag, waits] = *state;
        let empty = w::Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        let call = |op, format, generation, ticket, rect, stride, data: &[u8]| {
            let mut bytes = [0; w::WORKER_BYTES];
            bytes[..w::HEADER]
                .copy_from_slice(&w::header(op, format, generation, ticket, rect, stride));
            bytes[w::HEADER..w::HEADER + data.len()].copy_from_slice(data);
            let mut out = [0; w::RESPONSE];
            let status = unsafe {
                (api.dispatch)(
                    owner,
                    w::DISPATCH,
                    bytes.as_ptr(),
                    (w::HEADER + data.len()) as u32,
                    out.as_mut_ptr(),
                    out.len() as u32,
                )
            };
            (status, out)
        };
        let word = |out: &[u8], at| u32::from_le_bytes(out[at..at + 4].try_into().unwrap());
        let mono = tag == w::Format::Mono1 as u32;
        let rect = if mono {
            w::Rect {
                x: 125,
                y: 0,
                width: 3,
                height: 1,
            }
        } else {
            w::Rect {
                x: 1,
                y: 0,
                width: 7,
                height: 1,
            }
        };
        let next = match stage {
            0 => {
                let (status, out) = call(w::QUERY, 0, 0, 0, empty, 0, &[]);
                if status != 0 || !matches!(out[3], 1 | 2) {
                    return IO;
                }
                state[3] = u32::from(out[3]);
                1
            }
            1 => {
                let (status, out) = call(w::ACQUIRE, 0, 0, 0, empty, 0, &[]);
                if status == BUSY {
                    return log(api, owner, b"Display quarantine PASS");
                }
                if status != 0 || word(&out, 4) != 1 {
                    return IO;
                }
                state[1] = word(&out, 8);
                if state[1] > 1 && call(w::POLL, 1, state[1] - 1, 1, empty, 0, &[]).0 != NOT_FOUND {
                    return IO;
                }
                if mono { 8 } else { 2 }
            }
            8 => {
                // Use the complete transport capacity for 40 packed rows.
                let rows = w::Rect {
                    x: 0,
                    y: 1,
                    width: 128,
                    height: 40,
                };
                let (status, out) = call(
                    w::TRANSFER,
                    tag as u8,
                    generation,
                    0,
                    rows,
                    16,
                    &[0; w::MAX_TRANSFER],
                );
                if status != 0 || out[3] != 1 {
                    return IO;
                }
                state[2] = word(&out, 4);
                9
            }
            9 => {
                let (status, out) = call(w::POLL, 1, generation, ticket, empty, 0, &[]);
                if status != 0 || out[3] != 1 {
                    return IO;
                }
                2
            }
            2 => {
                let bytes: &[u8] = if mono { &[0xbf] } else { b"DISPLAY" };
                let (status, out) = call(
                    w::TRANSFER,
                    tag as u8,
                    generation,
                    0,
                    rect,
                    bytes.len() as u32,
                    bytes,
                );
                if status != 0 || out[3] != 1 {
                    return IO;
                }
                state[2] = word(&out, 4);
                if call(w::PRESENT, 0, generation, 0, rect, 0, &[]).0 != BUSY {
                    return IO;
                }
                3
            }
            3 => {
                let (status, out) = call(w::POLL, 1, generation, ticket, empty, 0, &[]);
                if status != 0 || out[3] != 1 {
                    return IO;
                }
                let (status, out) = call(w::PRESENT, 0, generation, 0, rect, 0, &[]);
                if status != 0 || out[3] != 2 {
                    return IO;
                }
                state[2] = word(&out, 4);
                4
            }
            4 => {
                let (status, out) = call(w::POLL, 2, generation, ticket, empty, 0, &[]);
                if status != 0 || out[3] > 1 {
                    return IO;
                }
                if out[3] == 1 {
                    if waits == 0 {
                        return IO;
                    }
                    let (status, out) = call(w::PRESENT, 0, generation, 0, rect, 0, &[]);
                    if status != 0 {
                        return IO;
                    }
                    state[2] = word(&out, 4);
                    5
                } else {
                    state[4] += 1;
                    4
                }
            }
            5 => {
                if call(w::CANCEL, 2, generation, ticket, empty, 0, &[]).0 != 0 {
                    return IO;
                }
                6
            }
            6 => {
                let (status, out) = call(w::POLL, 2, generation, ticket, empty, 0, &[]);
                if status != 0 || out[3] != 2 {
                    return IO;
                }
                // Retire after the worker has begun one more Present.
                if call(w::PRESENT, 0, generation, 0, rect, 0, &[]).0 != 0 {
                    return IO;
                }
                7
            }
            7 => {
                return log(
                    api,
                    owner,
                    if mono {
                        b"Display MONO1 Rust PASS"
                    } else {
                        b"Display cell Rust PASS"
                    },
                );
            }
            _ => return INVALID,
        };
        state[0] = next;
        CONTINUE
    }

    fn log(api: &Api, owner: u32, bytes: &[u8]) -> i32 {
        unsafe {
            (api.dispatch)(
                owner,
                LOG,
                bytes.as_ptr(),
                bytes.len() as u32,
                core::ptr::null_mut(),
                0,
            )
        }
    }
}
