use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, input::*};

#[derive(Default)]
struct FocusState {
    generation: u32,
    source_generation: u32,
    active: bool,
    available: bool,
    connected: bool,
    reset: bool,
    pending: u32,
    draining: bool,
    legacy: u8,
}

// Both callers run synchronously on Core 0, in the single foreground
// supervisor or its borrowed ABI callback. No worker/IRQ accesses the
// stream and a borrow never covers a call into an XAP or XSV.
static mut FOCUS: FocusState = FocusState {
    generation: 0,
    source_generation: 0,
    active: false,
    available: false,
    connected: false,
    reset: false,
    pending: 0,
    draining: false,
    legacy: 0,
};

#[inline(always)]
fn with<T>(f: impl FnOnce(&mut FocusState) -> T) -> T {
    unsafe { f(&mut *core::ptr::addr_of_mut!(FOCUS)) }
}

fn source() -> u8 {
    if cfg!(feature = "picocalc") {
        PICOCALC
    } else if cfg!(feature = "kagura-display") {
        KHD1
    } else if crate::hardware_resources::input_route()
        == littledors_runtime::io_map::InputRoute::Shell
    {
        USB
    } else {
        0
    }
}

pub fn active() -> bool {
    with(|state| state.active)
}

#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
pub fn owns(token: u32) -> bool {
    with(|state| state.active && state.generation == token)
}

#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
pub fn legacy_key(key: u8) {
    with(|state| state.legacy = key);
}

#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
pub fn take_legacy_key() -> u8 {
    with(|state| core::mem::take(&mut state.legacy))
}

fn relinquish(state: &mut FocusState) {
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if state.active {
        crate::ime_product::expire();
    }
    #[cfg(all(
        feature = "pio-usb-host",
        not(any(feature = "picocalc", feature = "kagura-display"))
    ))]
    if state.active {
        crate::usb_host::events(|queue| queue.reset_stream());
    }
    state.active = false;
}

pub fn lifecycle(available: bool) {
    with(|state| {
        relinquish(state);
        state.available = available;
        state.legacy = 0;
    });
}

#[inline(never)]
pub unsafe fn dispatch(
    image: littledors_runtime::Loaded,
    op: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let source = source();
    if source == 0 {
        return UNSUPPORTED;
    }
    let (n, m) = match op {
        DISCOVER => (0, 8),
        ACQUIRE => (0, 4),
        POLL => (4, 16),
        RELEASE => (4, 0),
        _ => return INVALID,
    };
    if input_len as usize != n
        || output_len as usize != m
        || n != 0 && !image.allows_buffer(input.addr(), n, false)
        || m != 0 && !image.allows_buffer(output.addr(), m, true)
        || n != 0 && m != 0 && input.addr() < output.addr() + m && output.addr() < input.addr() + n
    {
        return INVALID;
    }
    let token = if n == 0 {
        0
    } else {
        unsafe { input.cast::<u32>().read_unaligned().to_le() }
    };
    if op == DISCOVER {
        let mut caps = [1, 0, 16, 1 << (source - 1), 0, 0, 0, 0];
        caps[3 + source as usize] = if source == PICOCALC { 30 } else { 25 };
        unsafe { output.copy_from_nonoverlapping(caps.as_ptr(), 8) };
        return 8;
    }
    with(|state| {
        if !state.available {
            return INVALID;
        }
        if op == ACQUIRE {
            if state.active {
                return BUSY;
            }
            let Some(generation) = state.generation.checked_add(1) else {
                return NO_RESOURCE;
            };
            *state = FocusState {
                generation,
                source_generation: state.source_generation,
                active: true,
                available: true,
                reset: true,
                draining: source == PICOCALC,
                ..FocusState::default()
            };
            #[cfg(feature = "pio-usb-host")]
            if source == USB {
                crate::usb_host::clear_raw_keys();
            }
            #[cfg(feature = "kagura-display")]
            crate::hd_host::begin_focus();
            unsafe { output.cast::<u32>().write_unaligned(generation.to_le()) };
            return 4;
        }
        if !state.active || state.generation != token {
            return INVALID;
        }
        if op == RELEASE {
            relinquish(state);
            return 0;
        }
        let mut event = if core::mem::take(&mut state.reset) {
            u32::from(RESET)
        } else {
            core::mem::take(&mut state.pending)
        };
        if event == 0 {
            return 0;
        }
        let mut generation = state.source_generation;
        let mut source = source;
        match event as u8 {
            RESET => {
                state.connected = false;
                generation = 0;
                source = 0;
            }
            DISCONNECT => {
                if !core::mem::replace(&mut state.connected, false) {
                    return 0;
                }
            }
            _ if !state.connected => {
                let Some(next) = generation.checked_add(1) else {
                    return NO_RESOURCE;
                };
                generation = next;
                state.source_generation = next;
                state.connected = true;
                if event as u8 != CONNECT {
                    state.pending = event;
                    event = (event & 0x00ff0000) | u32::from(CONNECT);
                }
            }
            _ => {}
        }
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        if matches!(event as u8, RESET | DISCONNECT) {
            crate::ime_product::expire();
        }
        let header = u32::from_le_bytes([1, 0, event as u8, source]);
        let data = ((event >> 8) & 255) | (event & 0xffff0000);
        // Payload packs the kind in byte 0, an 8-bit code in byte 1,
        // modifiers in byte 2 and flags in byte 3.
        unsafe {
            output.cast::<u32>().write_unaligned(header.to_le());
            output
                .add(4)
                .cast::<u32>()
                .write_unaligned(generation.to_le());
            output.add(8).cast::<u32>().write_unaligned(token.to_le());
            output.add(12).cast::<u32>().write_unaligned(data.to_le());
        }
        16
    })
}

pub fn pack(kind: u8, code: u8, modifiers: u8, flags: u8) -> u32 {
    u32::from_le_bytes([kind, code, modifiers, flags])
}

/// Returns None when the old foreground byte path should run. The boolean is
/// the reserved local Ctrl+C escape, independent of focus ownership.
pub fn turn(read: impl FnOnce() -> (u32, bool)) -> Option<bool> {
    if !active() {
        return None;
    }
    let (event, cancel) = read();
    #[cfg(all(feature = "remote-maintenance", any(feature = "picocalc", feature = "kagura-display")))]
    if crate::system_menu::open() || crate::maintenance::pending() {
        return Some(true);
    }
    if event != 0 {
        with(|state| {
            if state.draining {
                // The PicoCalc FIFO has no snapshot or generation. A completed
                // empty read is the first trustworthy baseline after handoff.
                if matches!(event as u8, CONNECT | RESET) || (event >> 24) as u8 & TRANSLATED != 0 {
                    state.draining = false;
                } else {
                    return;
                }
            }
            if event as u8 != CONNECT || state.pending == 0 && !state.connected {
                state.pending = if state.pending == 0 {
                    event
                } else {
                    u32::from(RESET)
                };
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if matches!(state.pending as u8, RESET | DISCONNECT) {
                    crate::ime_product::expire();
                }
            }
        });
    }
    Some(cancel)
}

/// The cooperative frontend can spend several turns composing or drawing.
/// Leave the next event in the device queue until the current one is polled.
#[cfg(all(feature = "interactive-console", any(feature = "picocalc", feature = "kagura-display")))]
pub fn interactive_turn(read: impl FnOnce() -> (u32, bool)) -> Option<bool> {
    if with(|state| state.active && state.pending != 0) {
        return Some(false);
    }
    turn(read)
}
