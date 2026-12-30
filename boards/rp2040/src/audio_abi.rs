//! Audio 1.0 supervisor for the foreground module.
//!
//! The Core owns the PCM ring. PicoCalc drains it from a DMA interrupt into a
//! PWM pair (`audio_pwm`); KAGURA-HD drains it through the registered KAGURAHD
//! service, which streams 48 kHz pairs into the KFB1 PCM lanes. On RP2350 the
//! Core can also feed the ring from the Core 1 RT FMSYNTH PCM sink.
use core::cell::{Cell, RefCell};

use critical_section::Mutex;
use littledors_runtime::{Loaded, audio::Audio, boot::service_id, lifecycle::State};
#[cfg(any(feature = "picocalc", littledors_rp2350))]
use littledors_sdk::BUSY;
use littledors_sdk::{
    INVALID, UNSUPPORTED,
    audio::{self as wire, Backend, Caps},
};

use crate::target_shell::Console;

/// Fixed ring: RP2040 keeps 4096 samples (128 ms of 16 kHz stereo) in Core
/// static SRAM; RP2350 doubles it. Neither uses the RP2350 64 KiB PCM window.
#[cfg(not(littledors_rp2350))]
pub const RING_SAMPLES: usize = 4096;
#[cfg(littledors_rp2350)]
pub const RING_SAMPLES: usize = 8192;
pub const RATE: u32 = 16_000;
/// Lease owner for Core-held audio resources (never a module name).
#[cfg(any(feature = "picocalc", littledors_rp2350))]
pub const OWNER: u32 = service_id("audio.core");

const NONE: Caps = Caps {
    backend: Backend::None,
    rate: RATE,
    ring_frames: (RING_SAMPLES / 2) as u32,
    channels: 2,
    voices: 0,
    output_bits: 0,
    flags: 0,
    device_rate: 0,
    latency_frames: 0,
};

#[derive(Clone, Copy, PartialEq)]
#[cfg_attr(not(feature = "kagura-display"), allow(dead_code))]
enum Window {
    Closed,
    Turn,
    Stop,
}

#[cfg_attr(not(feature = "kagura-display"), allow(dead_code))]
struct Supervisor {
    audio: Audio<'static>,
    detected: bool,
    window: Window,
    acknowledged: bool,
    reported_underruns: u32,
    #[cfg(feature = "picocalc")]
    backend_token: Option<u32>,
    #[cfg(littledors_rp2350)]
    fm_claimed: bool,
}

// Zero-initialised, so the ring lives in .bss and costs no Flash.
static mut RING: [i16; RING_SAMPLES] = [0; RING_SAMPLES];
static SUPERVISOR: Mutex<RefCell<Option<Supervisor>>> = Mutex::new(RefCell::new(None));

/// Runs once, inside the critical section that stores the result, so the ring
/// is borrowed exactly once for the life of the firmware.
fn supervisor() -> Supervisor {
    Supervisor {
        audio: Audio::new(unsafe { &mut *(&raw mut RING) }, NONE),
        detected: false,
        window: Window::Closed,
        acknowledged: false,
        reported_underruns: 0,
        #[cfg(feature = "picocalc")]
        backend_token: None,
        #[cfg(littledors_rp2350)]
        fm_claimed: false,
    }
}
static LAST_TURN_US: Mutex<Cell<u32>> = Mutex::new(Cell::new(0));

pub(crate) fn access<R>(f: impl FnOnce(&mut Audio<'static>) -> R) -> R {
    critical_section::with(|cs| {
        f(&mut SUPERVISOR
            .borrow_ref_mut(cs)
            .get_or_insert_with(supervisor)
            .audio)
    })
}

fn with<R>(f: impl FnOnce(&mut Supervisor) -> R) -> R {
    critical_section::with(|cs| f(SUPERVISOR.borrow_ref_mut(cs).get_or_insert_with(supervisor)))
}

#[cfg(any(feature = "kagura-display", littledors_rp2350))]
fn now_us() -> u32 {
    embassy_time::Instant::now().as_micros() as u32
}

/// The registered KFB1 backend service (the KAGURA-HD GPU/Display capsule).
#[cfg(feature = "kagura-display")]
pub fn backend_id() -> u32 {
    service_id("kagurahd.xsv")
}

fn fm_available() -> bool {
    #[cfg(littledors_rp2350)]
    {
        crate::pcm::source_active()
    }
    #[cfg(not(littledors_rp2350))]
    false
}

fn base_flags() -> u8 {
    wire::CAP_PCM
        | wire::CAP_VOLUME
        | wire::CAP_STEREO
        | if fm_available() { wire::CAP_FM } else { 0 }
}

const VOICES: u8 = if cfg!(littledors_rp2350) { 6 } else { 4 };

/// Called before each foreground launch. Only an idle supervisor changes.
pub fn detect(console: Option<&Console>) {
    #[cfg(feature = "picocalc")]
    let caps = {
        let _ = console;
        Some(Caps {
            backend: Backend::Pwm,
            output_bits: 8,
            flags: base_flags(),
            device_rate: RATE,
            latency_frames: 2 * crate::audio_pwm::HALF_FRAMES as u32,
            voices: VOICES,
            ..NONE
        })
    };
    #[cfg(not(feature = "picocalc"))]
    let caps = {
        #[cfg(feature = "kagura-display")]
        let probe = console.and_then(|c| c.device_service(backend_id(), wire::WORKER_PROBE));
        #[cfg(not(feature = "kagura-display"))]
        let probe: Option<i32> = None;
        (probe == Some(wire::WORKER_KFB1)).then_some(Caps {
            backend: Backend::Kfb1,
            output_bits: 8,
            flags: base_flags(),
            device_rate: 3 * RATE,
            // Two 4096-frame FPGA halves at 48 kHz, in 16 kHz frames.
            latency_frames: 2 * 4096 / 3,
            voices: VOICES,
            ..NONE
        })
    };
    with(|s| {
        if matches!(s.audio.state(), State::Unloaded | State::Quiescent)
            && s.audio.set_capabilities(caps.unwrap_or(NONE)).is_ok()
        {
            s.detected = caps.is_some();
        }
    });
}

/// Called only from the authenticated foreground frame.
pub unsafe fn dispatch(
    image: Loaded,
    owner: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
    console: Option<&Console>,
) -> i32 {
    let (a, b) = (input.addr(), output.addr());
    let (n, m) = (input_len as usize, wire::RESPONSE);
    let (Some(a_end), Some(b_end)) = (a.checked_add(n), b.checked_add(m)) else {
        return INVALID;
    };
    if !(wire::HEADER..=wire::HEADER + wire::MAX_WRITE).contains(&n)
        || output_len as usize != m
        || !image.allows_buffer(a, n, false)
        || !image.allows_buffer(b, m, true)
        || (a < b_end && b < a_end)
    {
        return INVALID;
    }
    let request = unsafe { core::slice::from_raw_parts(input, n) };
    if !with(|s| s.detected) {
        return UNSUPPORTED;
    }
    let op = request[2];
    if op == wire::ACQUIRE {
        // A session is created only with its backend reservation in place.
        let source = request[13];
        if let Err(error) = open_backend(source) {
            return error;
        }
    }
    pump();
    let mut response = [0; wire::RESPONSE];
    let result = access(|audio| audio.dispatch(owner, request, &mut response));
    if op == wire::ACQUIRE && result.is_err() {
        close_backend();
    }
    // The PWM backend stops synchronously in Core. The KFB1 service is never
    // invoked from inside a foreground dispatch frame; the next turn (or the
    // owner teardown) completes its stop window.
    #[cfg(feature = "picocalc")]
    if result.is_ok() && op == wire::RELEASE {
        finish_stop(console);
    }
    #[cfg(not(feature = "picocalc"))]
    let _ = console;
    match result {
        Ok(()) => {
            unsafe { response.as_ptr().copy_to_nonoverlapping(output, m) };
            0
        }
        Err(status) => status,
    }
}

fn open_backend(source: u8) -> Result<(), i32> {
    if source == wire::SOURCE_FM {
        #[cfg(littledors_rp2350)]
        {
            let claimed =
                crate::pcm::sink_dispatch(OWNER, littledors_sdk::realtime::PCM_SINK_CLAIM, &mut []);
            if claimed != 0 {
                return Err(claimed);
            }
            with(|s| s.fm_claimed = true);
        }
        #[cfg(not(littledors_rp2350))]
        return Err(UNSUPPORTED);
    }
    #[cfg(feature = "picocalc")]
    {
        if with(|s| s.backend_token.is_some()) {
            return Err(BUSY);
        }
        match crate::audio_pwm::open() {
            Ok(token) => with(|s| s.backend_token = Some(token)),
            Err(error) => {
                release_fm();
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Undo a reservation made for an ACQUIRE that did not create a session.
fn close_backend() {
    release_fm();
    #[cfg(feature = "picocalc")]
    if let Some(token) = with(|s| s.backend_token.take()) {
        // The ring has no session, so the interrupt already outputs silence.
        if !crate::audio_pwm::close(token) {
            with(|s| s.backend_token = Some(token));
        }
    }
}

fn release_fm() {
    #[cfg(littledors_rp2350)]
    if with(|s| core::mem::take(&mut s.fm_claimed)) {
        drain_fm();
        crate::pcm::sink_dispatch(OWNER, littledors_sdk::realtime::PCM_SINK_RELEASE, &mut []);
    }
}

/// Consume outstanding Core 1 pairs so the sink can be claimed again.
#[cfg(littledors_rp2350)]
fn drain_fm() {
    use littledors_sdk::realtime as rt;
    let start = now_us();
    let mut pair = [0; rt::PCM_PAIR_BYTES];
    while now_us().wrapping_sub(start) < 50_000 {
        match crate::pcm::sink_dispatch(OWNER, rt::PCM_SINK_READ, &mut pair) {
            sequence if sequence >= 0 => {}
            BUSY if crate::pcm::sink_idle() => return,
            BUSY => {}
            _ => return,
        }
    }
}

/// Move Core 1 FM pairs into the ring (thread mode only).
pub fn pump() {
    #[cfg(littledors_rp2350)]
    {
        use littledors_sdk::realtime as rt;
        if !with(|s| s.fm_claimed) || access(|a| a.playing_generation() == 0) {
            return;
        }
        let mut pair = [0; rt::PCM_PAIR_BYTES];
        for _ in 0..4 {
            let queued = crate::pcm::sink_dispatch(OWNER, rt::PCM_SINK_QUEUE, &mut []);
            if queued != 0 && queued != BUSY {
                access(|a| a.fault(queued));
                return;
            }
            if access(|a| a.free_frames()) < rt::PCM_BYTES / 3 + 1 {
                return;
            }
            match crate::pcm::sink_dispatch(OWNER, rt::PCM_SINK_READ, &mut pair) {
                sequence if sequence >= 0 => {
                    access(|a| a.push_fm(&pair));
                }
                BUSY => return,
                error => {
                    access(|a| a.fault(error));
                    return;
                }
            }
        }
    }
}

/// Between foreground STEPs: FM pump and the KFB1 worker turn.
pub fn turn(console: Option<&Console>) {
    pump();
    if with(|s| s.audio.stopping().is_some()) {
        finish_stop(console);
        return;
    }
    #[cfg(feature = "kagura-display")]
    {
        if with(|s| s.audio.source().is_none()) {
            return;
        }
        let now = now_us();
        let due = critical_section::with(|cs| {
            let last = LAST_TURN_US.borrow(cs);
            if now.wrapping_sub(last.get()) < 1000 {
                return false;
            }
            last.set(now);
            true
        });
        if !due {
            return;
        }
        with(|s| s.window = Window::Turn);
        let result = console.and_then(|c| c.device_service(backend_id(), wire::WORKER_TURN));
        with(|s| {
            s.window = Window::Closed;
            if result != Some(0) {
                s.audio.fault(result.unwrap_or(littledors_sdk::IO));
            }
        });
    }
    #[cfg(not(feature = "kagura-display"))]
    let _ = (console, &LAST_TURN_US);
}

/// Owner teardown: silence first, then prove the backend quiet.
pub fn retire(owner: u32, console: Option<&Console>) {
    if access(|a| a.retire(owner)).is_some() || with(|s| s.audio.stopping().is_some()) {
        finish_stop(console);
    }
}

fn finish_stop(console: Option<&Console>) {
    let Some(generation) = with(|s| s.audio.stopping()) else {
        return;
    };
    release_fm();
    #[cfg(feature = "picocalc")]
    let quiet = {
        let _ = console;
        match with(|s| s.backend_token) {
            Some(token) => {
                let quiet = crate::audio_pwm::close(token);
                if quiet {
                    with(|s| s.backend_token = None);
                }
                quiet
            }
            None => true,
        }
    };
    #[cfg(feature = "kagura-display")]
    let quiet = {
        // The KFB1 stream needs its STOP handshake (up to 300 ms in the
        // FPGA). Each attempt is one bounded IPC call.
        let limit = embassy_time::Instant::now() + embassy_time::Duration::from_millis(400);
        let mut quiet = false;
        for _ in 0..4 {
            if embassy_time::Instant::now() >= limit {
                break;
            }
            with(|s| {
                s.window = Window::Stop;
                s.acknowledged = false;
            });
            let result = console.and_then(|c| c.device_service(backend_id(), wire::WORKER_STOP));
            if with(|s| s.acknowledged) && result == Some(0) {
                quiet = true;
                break;
            }
        }
        with(|s| s.window = Window::Closed);
        quiet
    };
    #[cfg(not(any(feature = "picocalc", feature = "kagura-display")))]
    let quiet = {
        let _ = console;
        true
    };
    with(|s| {
        s.reported_underruns = 0;
        let _ = s.audio.stopped(generation, || quiet);
    });
}

/// Registry teardown of the KFB1 service: the route is gone, so a running or
/// stopping session cannot prove quiescence and is quarantined.
#[cfg(feature = "kagura-display")]
pub fn detach() {
    with(|s| {
        s.detected = false;
        s.audio.set_online(false);
        if let Some(generation) = s.audio.stopping() {
            let _ = s.audio.stopped(generation, || false);
        }
    });
}

/// Called only from the authenticated KFB1 service IPC frame.
#[cfg(feature = "kagura-display")]
pub unsafe fn worker(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (n, m) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), n, false) || !image.allows_buffer(output.addr(), m, true)
    {
        return INVALID;
    }
    with(|s| match (operation, n, m, s.window) {
        (wire::WORKER_GENERATION, 0, 4, Window::Turn | Window::Stop) => {
            let generation = s.audio.playing_generation().to_le_bytes();
            unsafe { generation.as_ptr().copy_to_nonoverlapping(output, 4) };
            0
        }
        (wire::WORKER_PULL, 0, wire::WORKER_PAIR_BYTES, Window::Turn) => {
            let mut pair = [0; wire::WORKER_PAIR_BYTES];
            let result = s.audio.pull_s8_triple(&mut pair);
            unsafe { pair.as_ptr().copy_to_nonoverlapping(output, m) };
            match result {
                Ok(generation) => generation as i32 & i32::MAX,
                Err(error) => error,
            }
        }
        (wire::WORKER_REPORT, 16, 0, Window::Turn | Window::Stop) => {
            let bytes = unsafe { core::slice::from_raw_parts(input, 16) };
            let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            let (generation, underruns, error) = (word(0), word(4), word(12) as i32);
            if generation != 0 && generation == s.audio.playing_generation() {
                // The worker restarts its count whenever it re-primes.
                let delta = underruns
                    .checked_sub(s.reported_underruns)
                    .unwrap_or(underruns);
                s.reported_underruns = underruns;
                s.audio.report_underruns(delta);
                if error != 0 {
                    s.audio.fault(error);
                }
            }
            0
        }
        (wire::WORKER_ACK, 0, 0, Window::Stop) if !s.acknowledged => {
            s.acknowledged = true;
            0
        }
        _ => INVALID,
    })
}
