use core::cell::RefCell;
use critical_section::Mutex;
use littledors_runtime::{Loaded, boot::service_id, display::Display, lifecycle::State};
use littledors_sdk::{
    BUSY, INVALID, IO, UNSUPPORTED,
    display::{self as wire, Caps, Fence, Format, Outcome},
};

use crate::target_shell::Console;

const fn caps(format: Format, width: u16, height: u16, partial: bool) -> Caps {
    Caps {
        format,
        width,
        height,
        cell_pixels: None,
        max_bytes: wire::MAX_TRANSFER as u16,
        partial,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Window {
    Closed,
    Work,
    Stop(u32),
    #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
    Terminal,
}

struct Supervisor {
    display: Display,
    window: Window,
    pending: Option<Fence>,
    pulled: bool,
    acknowledged: bool,
    selected: Option<Format>,
    detached: bool,
    /// An application has used the display since [take_used].
    #[cfg(feature = "app-lifecycle")]
    used: bool,
    #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
    text: [u8; 64],
    #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
    text_len: usize,
    #[cfg(feature = "picocalc")]
    last_rect: Option<[u16; 4]>,
    #[cfg(feature = "picocalc")]
    fast_row: Option<[u16; 3]>,
    #[cfg(feature = "picocalc")]
    fast_ticket: u32,
    #[cfg(feature = "picocalc")]
    fast_done: Option<(u32, u32, u32)>,
}

static SUPERVISOR: Mutex<RefCell<Supervisor>> = Mutex::new(RefCell::new(Supervisor {
    display: Display::new(1, caps(Format::AsciiCell, 16, 2, true)),
    window: Window::Closed,
    pending: None,
    pulled: false,
    acknowledged: false,
    selected: None,
    detached: false,
    #[cfg(feature = "app-lifecycle")]
    used: false,
    #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
    text: [0; 64],
    #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
    text_len: 0,
    #[cfg(feature = "picocalc")]
    last_rect: None,
    #[cfg(feature = "picocalc")]
    fast_row: None,
    #[cfg(feature = "picocalc")]
    fast_ticket: 0x8000_0000,
    #[cfg(feature = "picocalc")]
    fast_done: None,
}));

fn access<R>(f: impl FnOnce(&mut Supervisor) -> R) -> R {
    critical_section::with(|cs| f(&mut SUPERVISOR.borrow_ref_mut(cs)))
}

pub fn backend_id() -> u32 {
    if cfg!(feature = "kagura-display") {
        service_id("kagurahd.xsv")
    } else {
        service_id("v-display.xsv")
    }
}

fn call(console: Option<&Console>, command: u32) -> Option<i32> {
    console?.device_service(backend_id(), command)
}

pub fn detect(console: Option<&Console>) {
    if access(|s| s.selected.is_some() || s.detached) {
        return;
    }
    let (format, caps) = match call(console, wire::WORKER_PROBE) {
        Some(wire::WORKER_CELL) => (Format::AsciiCell, caps(Format::AsciiCell, 16, 2, true)),
        Some(wire::WORKER_MONO) => (Format::Mono1, caps(Format::Mono1, 128, 64, true)),
        Some(wire::WORKER_RGB_FIXTURE) => (Format::Rgb565, caps(Format::Rgb565, 48, 12, true)),
        #[cfg(feature = "picocalc")]
        Some(wire::WORKER_PICOCALC_RGB) => (Format::Rgb565, caps(Format::Rgb565, 320, 320, true)),
        #[cfg(feature = "kagura-display")]
        Some(wire::WORKER_KAGURA_INDEX) => (Format::Index4, caps(Format::Index4, 640, 360, true)),
        _ => return,
    };
    access(|s| {
        s.display = Display::new(1, caps);
        s.selected = Some(format);
    });
}

pub fn turn(console: Option<&Console>) {
    if let Some(generation) = access(|s| match s.display.state() {
        State::Stopping(session) => Some(session.generation),
        _ => None,
    }) {
        finish_stop(console, generation);
        return;
    }
    if !access(|s| {
        s.selected.is_some() && !s.detached && matches!(s.display.state(), State::Running(_))
    }) {
        return;
    }
    access(|s| {
        s.window = Window::Work;
        s.pulled = false;
    });
    let result = call(console, wire::WORKER_TURN);
    let stop = access(|s| {
        s.window = Window::Closed;
        if result == Some(0) && s.pulled {
            return None;
        }
        if s.pulled
            && let Some(fence) = s.pending
        {
            let outcome = match result {
                Some(1) => Some(Outcome::Complete),
                Some(2) => Some(Outcome::Cancelled),
                Some(3) => Some(Outcome::Failed),
                _ => None,
            };
            if let Some(outcome) = outcome
                && s.display.complete(fence, outcome).is_ok()
            {
                s.pending = None;
                #[cfg(feature = "picocalc")]
                {
                    if outcome == Outcome::Complete
                        && fence.kind == wire::Kind::Transfer
                        && let Some([x, y, w, 1]) = s.last_rect.take()
                        && crate::hardware_resources::spi_stream_direct_ready()
                    {
                        s.fast_row = Some([x, y.saturating_add(1), w]);
                    } else {
                        s.last_rect = None;
                        s.fast_row = None;
                    }
                }
                return None;
            }
        }
        #[cfg(feature = "picocalc")]
        {
            s.last_rect = None;
            s.fast_row = None;
            s.fast_done = None;
        }
        if let State::Running(session) = s.display.state() {
            return s.display.retire(session.owner);
        }
        None
    });
    if let Some(handle) = stop {
        finish_stop(console, handle.generation);
    }
}

fn finish_stop(console: Option<&Console>, generation: u32) {
    access(|s| {
        s.window = Window::Stop(generation);
        s.pulled = false;
        #[cfg(feature = "picocalc")]
        {
            s.last_rect = None;
            s.fast_row = None;
            s.fast_done = None;
        }
    });
    // At most four cooperative invocations. Each fixture invocation has a
    // fixed instruction bound. A trusted module that never returns requires
    // the existing hardware watchdog; no synchronous preemption is claimed.
    let limit = embassy_time::Instant::now() + embassy_time::Duration::from_millis(20);
    let mut quiet = false;
    for _ in 0..4 {
        if embassy_time::Instant::now() >= limit {
            break;
        }
        access(|s| {
            s.pulled = false;
            s.acknowledged = false;
        });
        let result = call(console, wire::WORKER_STOP);
        if access(|s| s.acknowledged) && result == Some(0) && embassy_time::Instant::now() < limit {
            quiet = true;
            break;
        }
    }
    access(|s| {
        s.window = Window::Closed;
        if let State::Stopping(session) = s.display.state()
            && session.generation == generation
        {
            let handle = wire::Handle {
                display: 1,
                owner: session.owner,
                generation,
            };
            if s.display.stopped(handle, || quiet).is_ok() {
                s.pending = None;
            }
        }
    });
}

pub fn retire(owner: u32, console: Option<&Console>) {
    if let Some(handle) = access(|s| s.display.retire(owner)) {
        finish_stop(console, handle.generation);
    } else {
        turn(console);
    }
}

/// Registry teardown invalidates the route before issuing STOP or DEINIT.
pub fn detach() {
    access(|s| {
        s.detached = true;
        #[cfg(feature = "picocalc")]
        {
            s.last_rect = None;
            s.fast_row = None;
            s.fast_done = None;
        }
        s.display.connection(false);
        if let State::Stopping(session) = s.display.state() {
            let handle = wire::Handle {
                display: 1,
                owner: session.owner,
                generation: session.generation,
            };
            // The fixed fixture owns no peripheral lease. Without the active
            // generation's quiet response the supervisor holds its staging.
            let _ = s.display.stopped(handle, || false);
        }
    });
}

/// Mirror finalized Native Shell output through a separate bounded XSV window.
#[cfg(any(feature = "display-shell", feature = "kagura-display"))]
pub fn mirror(console: &Console, text: &[u8], reset: bool) {
    detect(Some(console));
    // An application that gives the display back (STOP) and prints in the same
    // turn leaves the session Stopping until the next display turn. Finish the
    // stop here: the text would be dropped, and the pixels of the application
    // would stay on the screen under the terminal.
    if let Some(generation) = access(|s| match s.display.state() {
        State::Stopping(session) if !s.detached && s.window == Window::Closed => {
            Some(session.generation)
        }
        _ => None,
    }) {
        finish_stop(Some(console), generation);
    }
    if !access(|s| {
        (s.selected == Some(Format::AsciiCell)
            || (cfg!(feature = "picocalc") && s.selected == Some(Format::Rgb565))
            || (cfg!(feature = "kagura-display") && s.selected == Some(Format::Index4)))
            && !s.detached
            && matches!(s.display.state(), State::Unloaded | State::Quiescent)
    }) {
        return;
    }
    #[cfg(feature = "kagura-display")]
    let (text, reset) = if let Some(clear) = text.windows(7).rposition(|w| w == b"\x1b[2J\x1b[H") {
        (&text[clear + 7..], true)
    } else {
        (text, reset)
    };
    let reset = reset.then_some([].as_slice());
    for chunk in reset.into_iter().chain(text.chunks(64)) {
        access(|s| {
            s.window = Window::Terminal;
            s.pulled = false;
            s.text[..chunk.len()].copy_from_slice(chunk);
            s.text_len = chunk.len();
        });
        let result = call(Some(console), wire::WORKER_TERMINAL);
        access(|s| s.window = Window::Closed);
        if result != Some(0) {
            return;
        }
    }
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    if access(|s| matches!(s.selected, Some(Format::Rgb565 | Format::Index4))) {
        let _ = call(Some(console), wire::WORKER_TERMINAL_FLUSH);
    }
}

/// Called only from the authenticated foreground frame.
pub unsafe fn dispatch(
    image: Loaded,
    owner: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (a, b) = (input.addr(), output.addr());
    let (n, m) = (input_len as usize, wire::RESPONSE);
    let (Some(a_end), Some(b_end)) = (a.checked_add(n), b.checked_add(m)) else {
        return INVALID;
    };
    if !(wire::HEADER..=wire::HEADER + wire::MAX_TRANSFER).contains(&n)
        || output_len as usize != m
        || !image.allows_buffer(a, n, false)
        || !image.allows_buffer(b, m, true)
        || (a < b_end && b < a_end)
    {
        return INVALID;
    }
    let request = unsafe { core::slice::from_raw_parts(input, n) };
    let mut response = [0; wire::RESPONSE];
    #[cfg(feature = "picocalc")]
    if n >= wire::HEADER && request[..2] == wire::VERSION {
        let op = request[2];
        let tag = request[3];
        let word = |i: usize| u32::from_le_bytes(request[i..i + 4].try_into().unwrap());
        let half = |i: usize| u16::from_le_bytes([request[i], request[i + 1]]);
        if op == wire::POLL && n == wire::HEADER && tag == wire::Kind::Transfer as u8 {
            let generation = word(4);
            let ticket = word(8);
            if access(|s| {
                if s.fast_done == Some((owner, generation, ticket)) {
                    s.fast_done = None;
                    true
                } else {
                    false
                }
            }) {
                response[..4].copy_from_slice(&[
                    wire::VERSION[0],
                    wire::VERSION[1],
                    wire::POLL,
                    Outcome::Complete as u8,
                ]);
                unsafe { response.as_ptr().copy_to_nonoverlapping(output, m) };
                return 0;
            }
        } else if op == wire::TRANSFER && tag == Format::Rgb565 as u8 && word(8) == 0 {
            let generation = word(4);
            let (x, y, w, h) = (half(12), half(14), half(16), half(18));
            let stride = word(20) as usize;
            let body = &request[wire::HEADER..];
            if h == 1
                && w != 0
                && y < 320
                && stride == usize::from(w) * 2
                && body.len() == stride
                && access(|s| {
                    s.selected == Some(Format::Rgb565)
                        && !s.detached
                        && s.pending.is_none()
                        && s.fast_done.is_none()
                        && s.fast_row == Some([x, y, w])
                        && matches!(
                            s.display.state(),
                            State::Running(session)
                                if session.owner == owner && session.generation == generation
                        )
                })
            {
                let status = crate::hardware_resources::spi_stream_direct(body);
                if status == 0 {
                    let ticket = access(|s| {
                        s.fast_row = Some([x, y.saturating_add(1), w]);
                        s.fast_ticket = (s.fast_ticket.wrapping_add(1)) | 0x8000_0000;
                        s.fast_done = Some((owner, generation, s.fast_ticket));
                        s.fast_ticket
                    });
                    response[..4].copy_from_slice(&[
                        wire::VERSION[0],
                        wire::VERSION[1],
                        wire::TRANSFER,
                        wire::Kind::Transfer as u8,
                    ]);
                    response[4..8].copy_from_slice(&ticket.to_le_bytes());
                    unsafe { response.as_ptr().copy_to_nonoverlapping(output, m) };
                    return 0;
                }
                access(|s| {
                    s.fast_row = None;
                    s.fast_done = None;
                });
                return status;
            }
        }
    }
    let result = access(|s| {
        if s.selected.is_none() {
            return Err(UNSUPPORTED);
        }
        if s.detached {
            return Err(IO);
        }
        #[cfg(feature = "picocalc")]
        if request.len() >= 3 && request[2] != wire::POLL && request[2] != wire::QUERY {
            s.fast_row = None;
            s.fast_done = None;
        }
        #[cfg(feature = "app-lifecycle")]
        {
            s.used = true;
        }
        s.display.dispatch(owner, request, &mut response)
    });
    match result {
        Ok(()) => {
            unsafe { response.as_ptr().copy_to_nonoverlapping(output, m) };
            0
        }
        Err(status) => status,
    }
}

#[cfg(feature = "app-lifecycle")]
pub fn take_used() -> bool {
    access(|s| core::mem::take(&mut s.used))
}

/// Only an authenticated worker in the active stop window can acknowledge it.
pub unsafe fn acknowledge(image: Loaded, input: *const u8, len: u32, output_len: u32) -> i32 {
    if len != 4 || output_len != 0 || !image.allows_buffer(input.addr(), 4, false) {
        return INVALID;
    }
    let generation = u32::from_le_bytes(unsafe { input.cast::<[u8; 4]>().read() });
    access(|s| {
        if s.window != Window::Stop(generation) || !s.pulled || s.acknowledged {
            return INVALID;
        }
        s.acknowledged = true;
        0
    })
}

/// Called only from the authenticated Display XSV IPC frame.
pub unsafe fn worker(image: Loaded, output: *mut u8, output_len: u32) -> i32 {
    let len = output_len as usize;
    if !matches!(len, 4 | 64 | wire::WORKER_BYTES) || !image.allows_buffer(output.addr(), len, true)
    {
        return INVALID;
    }
    access(|s| {
        if s.pulled {
            return BUSY;
        }
        match (s.window, len) {
            (Window::Stop(generation), 4) => {
                s.pulled = true;
                let bytes = generation.to_le_bytes();
                unsafe { bytes.as_ptr().copy_to_nonoverlapping(output, 4) };
                4
            }
            #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
            (Window::Terminal, 64) => {
                s.pulled = true;
                unsafe { s.text.as_ptr().copy_to_nonoverlapping(output, s.text_len) };
                s.text_len as i32
            }
            (Window::Work, wire::WORKER_BYTES) => {
                let dst = unsafe { core::slice::from_raw_parts_mut(output, len) };
                s.pulled = true;
                if let Some(fence) = s.pending {
                    dst[0] = u8::from(s.display.cancellation_requested(fence));
                    return 1;
                }
                let Some(work) = s.display.take_work() else {
                    return 0;
                };
                let header = wire::header(
                    match work.fence.kind {
                        wire::Kind::Transfer => wire::TRANSFER,
                        wire::Kind::Present => wire::PRESENT,
                        wire::Kind::Palette => wire::PALETTE_SET,
                    },
                    0,
                    work.fence.handle.generation,
                    work.fence.ticket,
                    work.rect,
                    work.stride,
                );
                dst[..wire::HEADER].copy_from_slice(&header);
                dst[wire::HEADER..wire::HEADER + work.bytes.len()].copy_from_slice(work.bytes);
                #[cfg(feature = "picocalc")]
                {
                    s.last_rect = if work.fence.kind == wire::Kind::Transfer {
                        Some([
                            work.rect.x,
                            work.rect.y,
                            work.rect.width,
                            work.rect.height,
                        ])
                    } else {
                        None
                    };
                }
                s.pending = Some(work.fence);
                (wire::HEADER + work.bytes.len()) as i32
            }
            _ => INVALID,
        }
    })
}
