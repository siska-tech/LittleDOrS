//! CPU-only PCM exchanges. Slot state on Core 0 owns all shared ranges.

use core::{
    cell::{Cell, RefCell},
    fmt::Write,
    mem::{align_of, size_of},
    sync::atomic::{AtomicU32, Ordering},
};

use critical_section::Mutex;
use embassy_rp::pac::SIO;
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_runtime::{
    Loaded,
    ipc::{Descriptor, Ring},
    lifecycle::Session,
};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, realtime as abi};

use crate::{realtime::now_us, target_shell::Output};

const SLOTS: usize = 8;
const REGION_ID: u32 = 1;
const PCM_WINDOW: usize = 64 * 1024;
const REGIONS: [(u32, u32); 1] = [(REGION_ID, PCM_WINDOW as u32)];
const IPC_WINDOW: usize = 8 * 1024;
const DOORBELL: u8 = 1;

fn notify() {
    cortex_m::asm::dmb();
    SIO.doorbell_out_set()
        .write(|bits| bits.set_doorbell_out_set(DOORBELL));
}

fn acknowledge_notification() {
    SIO.doorbell_in_clr()
        .write(|bits| bits.set_doorbell_in_clr(DOORBELL));
}

struct Transport {
    requests: Ring<SLOTS>,
    responses: Ring<SLOTS>,
}

static ACCEPTING: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" {
    static mut __ld_ipc_start: [u8; IPC_WINDOW];
    static mut __ld_pcm_start: [u8; PCM_WINDOW];
    static __ld_pcm_end: u8;
}

const _: () = assert!(size_of::<Transport>() <= IPC_WINDOW);
const _: () = assert!(SLOTS * abi::PCM_BYTES <= PCM_WINDOW);

fn exchange<T>(action: impl FnOnce(&Transport) -> T) -> T {
    // Callers have either the active Core 0 session or the Core 1 binding.
    // Each reference ends within the call and before post-ACK reinitialization.
    let pipe = (&raw const __ld_ipc_start).cast::<Transport>();
    action(unsafe { &*pipe })
}

struct Core1 {
    session: Session,
    image: Loaded,
    grant: Option<Descriptor>,
}

static WORKER: Mutex<RefCell<Option<Core1>>> = Mutex::new(RefCell::new(None));

pub fn bind(session: Session, image: Loaded) {
    critical_section::with(|cs| {
        *WORKER.borrow_ref_mut(cs) = Some(Core1 {
            session,
            image,
            grant: None,
        });
    });
}

pub fn unbind() {
    close();
    critical_section::with(|cs| *WORKER.borrow_ref_mut(cs) = None);
    acknowledge_notification();
}

fn slot(desc: Descriptor, session: Session) -> Result<usize, i32> {
    desc.validate(session, &REGIONS)?;
    let offset = desc.offset as usize;
    let index = offset / abi::PCM_BYTES;
    if desc.length != abi::PCM_BYTES as u32
        || !offset.is_multiple_of(abi::PCM_BYTES)
        || index >= SLOTS
        || desc.sequence > i32::MAX as u32
    {
        return Err(INVALID);
    }
    Ok(index)
}

pub fn dispatch(owner: u32, operation: u32, input: *const u8, bytes: u32) -> i32 {
    critical_section::with(|cs| {
        let mut worker = WORKER.borrow_ref_mut(cs);
        let Some(worker) = worker.as_mut().filter(|work| work.session.owner == owner) else {
            return INVALID;
        };
        match operation {
            abi::PCM_DISCOVER if bytes == 0 => abi::PCM_VERSION,
            abi::PCM_ACQUIRE if bytes == 0 => {
                if worker.grant.is_some()
                    || ACCEPTING.load(Ordering::Acquire) != worker.session.generation
                {
                    return BUSY;
                }
                // Only Core 1 pops requests and holds at most one grant.
                let Some(request) = exchange(|pipe| unsafe { pipe.requests.pop() }) else {
                    return BUSY;
                };
                acknowledge_notification();
                if slot(request, worker.session).is_err() {
                    return INVALID;
                }
                worker.grant = Some(request);
                request.sequence as i32
            }
            abi::PCM_COMMIT if bytes as usize == abi::PCM_BYTES => {
                let Some(mut completed) = worker.grant else {
                    return INVALID;
                };
                if !worker
                    .image
                    .allows_buffer(input.addr(), abi::PCM_BYTES, false)
                {
                    return INVALID;
                }
                // Core 0 reserved the extent until it consumes the response.
                // The source is exclusively within the executing module.
                unsafe {
                    let dest = (&raw mut __ld_pcm_start)
                        .cast::<u8>()
                        .add(completed.offset as usize);
                    core::ptr::copy_nonoverlapping(input, dest, abi::PCM_BYTES);
                }
                completed.ready_us = now_us();
                // Only Core 1 publishes responses. Publication releases PCM writes.
                if let Err(error) = exchange(|pipe| unsafe { pipe.responses.push(completed) }) {
                    return error;
                }
                worker.grant = None;
                notify();
                0
            }
            _ => INVALID,
        }
    })
}

struct Control {
    session: Option<Session>,
    slots: [Option<Descriptor>; SLOTS],
    issue: u32,
    expect: u32,
    underruns: u32,
    invalid: u32,
    mismatches: u32,
    response_peak: u32,
    request_peak: u32,
    publish_us: u32,
    latency_us: u32,
}

impl Control {
    const fn new() -> Self {
        Self {
            session: None,
            slots: [None; SLOTS],
            issue: 0,
            expect: 0,
            underruns: 0,
            invalid: 0,
            mismatches: 0,
            response_peak: 0,
            request_peak: 0,
            publish_us: 0,
            latency_us: 0,
        }
    }
}

static CONTROL: ThreadModeMutex<RefCell<Control>> =
    ThreadModeMutex::new(RefCell::new(Control::new()));

static SINK: ThreadModeMutex<Cell<Option<u32>>> = ThreadModeMutex::new(Cell::new(None));

pub fn retire_sink(owner: u32) {
    if SINK.borrow().get() == Some(owner) {
        SINK.borrow().set(None);
    }
}

/// Thread mode only. True while a Core 1 RT session accepts PCM requests in
/// the STANDARD profile, so a Core sink could be claimed.
#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
pub fn source_active() -> bool {
    !crate::load_arena::profile().expanded()
        && CONTROL
            .borrow()
            .borrow()
            .session
            .is_some_and(|session| ACCEPTING.load(Ordering::Acquire) == session.generation)
}

/// Thread mode only. True when no queued request awaits its response.
#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
pub fn sink_idle() -> bool {
    let control = CONTROL.borrow().borrow();
    control.issue == control.expect
}

pub fn sink_operation(operation: u32) -> bool {
    (abi::PCM_SINK_CLAIM..=abi::PCM_SINK_LEVEL).contains(&operation)
}

pub fn sink_dispatch(owner: u32, operation: u32, output: &mut [u8]) -> i32 {
    if crate::load_arena::profile().expanded() {
        return NO_RESOURCE;
    }
    let sink = SINK.borrow();
    if operation == abi::PCM_SINK_CLAIM && output.is_empty() {
        let control = CONTROL.borrow().borrow();
        if sink.get().is_some() || control.issue != control.expect || control.issue & 1 != 0 {
            return BUSY;
        }
        sink.set(Some(owner));
        return 0;
    }
    if sink.get() != Some(owner) {
        return INVALID;
    }
    let mut control = CONTROL.borrow().borrow_mut();
    let session = control
        .session
        .filter(|session| ACCEPTING.load(Ordering::Acquire) == session.generation);
    match (operation, output) {
        (abi::PCM_SINK_RELEASE, []) => {
            sink.set(None);
            0
        }
        (abi::PCM_SINK_GENERATION, [a, b, c, d]) => {
            [*a, *b, *c, *d] = session.map_or(0, |value| value.generation).to_le_bytes();
            0
        }
        (abi::PCM_SINK_LEVEL, [ready]) => {
            *ready = if session.is_some() {
                exchange(|pipe| pipe.responses.available() / 2) as u8
            } else {
                0
            };
            0
        }
        (abi::PCM_SINK_QUEUE, []) => {
            let Some(session) = session else {
                return NO_RESOURCE;
            };
            queue_batch::<2>(&mut control, session).map_or_else(|error| error, |_| 0)
        }
        (abi::PCM_SINK_READ, out) if out.len() == abi::PCM_PAIR_BYTES => {
            out.fill(0);
            let Some(session) = session else {
                return NO_RESOURCE;
            };
            receive_pair(&mut control, session, out)
        }
        _ => INVALID,
    }
}

pub fn open(session: Session) {
    let mut control = CONTROL.borrow().borrow_mut();
    assert!(control.session.is_none());
    let ipc = (&raw mut __ld_ipc_start).cast::<Transport>();
    let pcm = &raw mut __ld_pcm_start;
    assert_eq!(ipc.addr() % align_of::<Transport>(), 0);
    assert_eq!(ipc.addr() + IPC_WINDOW, pcm.addr());
    assert_eq!(pcm.addr() + PCM_WINDOW, (&raw const __ld_pcm_end).addr());
    // The initial session has not been published. A previous session, if any,
    // dropped all references before ACK and has already been retired.
    unsafe {
        ipc.write(Transport {
            requests: Ring::new(),
            responses: Ring::new(),
        })
    };
    *control = Control {
        session: Some(session),
        ..Control::new()
    };
    ACCEPTING.store(session.generation, Ordering::Release);
}

pub fn close() {
    ACCEPTING.store(0, Ordering::Release);
}

pub fn retired(session: Session) {
    let mut control = CONTROL.borrow().borrow_mut();
    if control.session == Some(session) {
        (control.request_peak, control.response_peak) =
            exchange(|pipe| (pipe.requests.peak(), pipe.responses.peak()));
        // Called only after exact-generation parking ACK and RT teardown.
        // No device in this profile can independently retain a PCM pointer.
        unsafe {
            (&raw mut __ld_pcm_start)
                .cast::<u8>()
                .write_bytes(0, SLOTS * abi::PCM_BYTES)
        };
        control.slots.fill(None);
        control.session = None;
        acknowledge_notification();
    }
}

fn queue(control: &mut Control, session: Session) -> Result<u32, i32> {
    queue_batch::<1>(control, session)
}

fn queue_batch<const COUNT: usize>(control: &mut Control, session: Session) -> Result<u32, i32> {
    if ACCEPTING.load(Ordering::Acquire) != session.generation {
        return Err(BUSY);
    }
    let mut free = control
        .slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.is_none());
    let mut indexes = [0; COUNT];
    for index in &mut indexes {
        *index = free.next().ok_or(BUSY)?.0;
    }
    let sequence = control.issue;
    let next = sequence.checked_add(COUNT as u32).ok_or(NO_RESOURCE)?;
    if next - 1 > i32::MAX as u32 {
        return Err(NO_RESOURCE);
    }
    let requests: [_; COUNT] = core::array::from_fn(|offset| Descriptor {
        region: REGION_ID,
        offset: (indexes[offset] * abi::PCM_BYTES) as u32,
        length: abi::PCM_BYTES as u32,
        owner: session.owner,
        generation: session.generation,
        sequence: sequence + offset as u32,
        issued_us: now_us(),
        ready_us: 0,
    });
    for (index, request) in indexes.into_iter().zip(requests) {
        control.slots[index] = Some(request);
    }
    if let Err(error) = exchange(|pipe| unsafe { pipe.requests.push_batch(requests) }) {
        for index in indexes {
            control.slots[index] = None;
        }
        return Err(error);
    }
    control.issue = next;
    notify();
    Ok(sequence)
}

fn receive_pair(control: &mut Control, session: Session, output: &mut [u8]) -> i32 {
    acknowledge_notification();
    let Some(replies) = exchange(|pipe| unsafe { pipe.responses.pop_batch::<2>() }) else {
        control.underruns = control.underruns.saturating_add(1);
        return BUSY;
    };
    let sequence = control.expect;
    let mut indexes = [0; 2];
    for (offset, reply) in replies.iter().copied().enumerate() {
        let request = Descriptor {
            ready_us: 0,
            ..reply
        };
        let Ok(index) = slot(reply, session) else {
            control.invalid = control.invalid.saturating_add(1);
            return INVALID;
        };
        if sequence & 1 != 0
            || request.sequence != sequence + offset as u32
            || control.slots[index] != Some(request)
        {
            control.invalid = control.invalid.saturating_add(1);
            return INVALID;
        }
        indexes[offset] = index;
    }
    // The pair is fully validated before copying, and its shared ownership
    // remains with the sink until both copies finish.
    for (offset, reply) in replies.iter().copied().enumerate() {
        unsafe {
            let source = (&raw const __ld_pcm_start)
                .cast::<u8>()
                .add(reply.offset as usize);
            core::ptr::copy_nonoverlapping(
                source,
                output[offset * abi::PCM_BYTES..].as_mut_ptr(),
                abi::PCM_BYTES,
            );
        }
        control.publish_us = control
            .publish_us
            .max(reply.ready_us.wrapping_sub(reply.issued_us));
        control.latency_us = control
            .latency_us
            .max(now_us().wrapping_sub(reply.issued_us));
    }
    for index in indexes {
        control.slots[index] = None;
    }
    control.expect += 2;
    sequence as i32
}

fn receive(
    control: &mut Control,
    session: Session,
    frame: &mut [u8; abi::PCM_BYTES],
) -> Option<u32> {
    frame.fill(0);
    acknowledge_notification();
    for _ in 0..SLOTS {
        // Only Core 0 pops responses. Acquire observes the PCM bytes.
        let Some(reply) = exchange(|pipe| unsafe { pipe.responses.pop() }) else {
            break;
        };
        let request = Descriptor {
            ready_us: 0,
            ..reply
        };
        let Ok(index) = slot(reply, session) else {
            control.invalid = control.invalid.saturating_add(1);
            continue;
        };
        if control.slots[index] != Some(request) || control.expect != request.sequence {
            control.invalid = control.invalid.saturating_add(1);
            continue;
        }
        unsafe {
            let src = (&raw const __ld_pcm_start)
                .cast::<u8>()
                .add(reply.offset as usize);
            core::ptr::copy_nonoverlapping(src, frame.as_mut_ptr(), abi::PCM_BYTES);
        }
        control.slots[index] = None;
        control.expect += 1;
        control.publish_us = control
            .publish_us
            .max(reply.ready_us.wrapping_sub(reply.issued_us));
        control.latency_us = control
            .latency_us
            .max(now_us().wrapping_sub(reply.issued_us));
        return Some(reply.sequence);
    }
    control.underruns = control.underruns.saturating_add(1);
    None
}

/// RTFILL and RTPCM queue and check the counting pattern of the WP4 test
/// module. The SD product does not carry that module, so it leaves them out.
pub const COMMANDS: &[&str] = if cfg!(feature = "stage1-sd") {
    &["RTPCMSTAT"]
} else {
    &["RTPCMSTAT", "RTFILL", "RTPCM"]
};

pub fn command(line: &str, session: Option<Session>, out: &mut Output<'_>) -> bool {
    let mut control = CONTROL.borrow().borrow_mut();
    if line.eq_ignore_ascii_case("RTPCMSTAT") {
        if control.session.is_some() {
            (control.request_peak, control.response_peak) =
                exchange(|pipe| (pipe.requests.peak(), pipe.responses.peak()));
        }
        let pending = control.slots.iter().flatten().count();
        let _ = writeln!(
            out,
            "PCM pending={pending} underrun={} invalid={} mismatches={} request_peak={} response_peak={} supply_us={} ipc_us={}\r",
            control.underruns,
            control.invalid,
            control.mismatches,
            control.request_peak,
            control.response_peak,
            control.publish_us,
            control.latency_us,
        );
    } else if !cfg!(feature = "stage1-sd")
        && (line.eq_ignore_ascii_case("RTFILL") || line.eq_ignore_ascii_case("RTPCM"))
    {
        let Some(session) = session.filter(|session| control.session == Some(*session)) else {
            let _ = writeln!(out, "Error: PCM inactive\r");
            return true;
        };
        if SINK.borrow().get().is_some() {
            let _ = writeln!(out, "Error: PCM sink owns the queue\r");
            return true;
        }
        if line.eq_ignore_ascii_case("RTFILL") {
            match queue(&mut control, session) {
                Ok(sequence) => {
                    let _ = writeln!(out, "PCM queued {sequence}\r");
                }
                Err(error) => {
                    let _ = writeln!(out, "Error: PCM queue {error}\r");
                }
            }
        } else {
            let mut frame = [0; abi::PCM_BYTES];
            match receive(&mut control, session, &mut frame) {
                Some(sequence) => {
                    let correct = frame.iter().enumerate().all(|(i, sample)| {
                        *sample == (sequence.wrapping_mul(17).wrapping_add(i as u32 * 3) as u8)
                    });
                    if !correct {
                        control.mismatches = control.mismatches.saturating_add(1);
                    }
                    let _ = writeln!(out, "PCM frame {sequence} match={correct}\r");
                }
                None => {
                    let _ = writeln!(
                        out,
                        "PCM silence {} bytes\r",
                        frame.iter().filter(|&&x| x == 0).count()
                    );
                }
            }
        }
    } else {
        return false;
    }
    true
}
