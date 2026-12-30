//! Core 0 supervisor and CPU-only Core 1 execution profile.

use core::{
    cell::RefCell,
    fmt::Write,
    mem::size_of,
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
};

use cortex_m::asm;
use critical_section::Mutex;
use embassy_rp::{
    Peri,
    multicore::{Stack, spawn_core1},
    pac::SIO,
    peripherals::CORE1,
};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
use littledors_runtime::{
    Kind, Loaded,
    arena::Allocation,
    boot::{BootConfig, service_id},
    invoke,
    lifecycle::{Lifecycle, Session, State},
};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api, DEINIT, INIT, INVALID, START, STEP, STOP, UNSUPPORTED,
    realtime as abi,
};

use crate::{load_arena, native_services, target_shell::Output};

const STACK_BYTES: usize = 15 * 1024;
const GUARD_BYTES: usize = 1024;
const GUARD: u8 = 0xa5;
const DEADLINE_US: u32 = 100_000;
/// LFS-7.1: the flash pause (Core 1 held, then paused in the SRAM FIFO
/// handler) that a running realtime module tolerates between two steps.
/// Modules declare no pause budget yet, so the Core assumes none: every
/// program/erase window is refused (`Core1Tolerance`) while a module runs.
/// An idle worker tolerates any pause.
const STEP_PAUSE_TOLERANCE_US: u32 = 0;

unsafe extern "C" {
    static mut __ld_core1_guard_start: [u8; GUARD_BYTES];
    static mut __ld_core1_stack_bottom: Stack<STACK_BYTES>;
    static __ld_core1_stack_top: u8;
}

#[derive(Clone, Copy)]
struct Work {
    session: Session,
    image: Loaded,
}

struct Active {
    work: Work,
    allocation: Allocation,
}

struct Supervisor {
    core: Option<Peri<'static, CORE1>>,
    lifecycle: Lifecycle,
    active: Option<Active>,
    stop_us: u32,
}

static SUPERVISOR: ThreadModeMutex<RefCell<Supervisor>> =
    ThreadModeMutex::new(RefCell::new(Supervisor {
        core: None,
        lifecycle: Lifecycle::new(),
        active: None,
        stop_us: 0,
    }));
static WORK: Mutex<RefCell<Option<Work>>> = Mutex::new(RefCell::new(None));
static BOOTED: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicU32 = AtomicU32::new(0);
static STOPPING: AtomicU32 = AtomicU32::new(0);
static PARKED: AtomicU32 = AtomicU32::new(0);
static RESULT: AtomicI32 = AtomicI32::new(0);
static STEPS: AtomicU32 = AtomicU32::new(0);
static MSP_BYTES: AtomicU32 = AtomicU32::new(0);
static GUARD_OK: AtomicBool = AtomicBool::new(false);

pub fn register(core: Peri<'static, CORE1>) {
    SUPERVISOR.borrow().borrow_mut().core = Some(core);
}

unsafe extern "C" fn dispatch(
    context: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    _: *mut u8,
    output_len: u32,
) -> i32 {
    if context == 0 || output_len != 0 {
        return INVALID;
    }
    if matches!(
        operation,
        abi::PCM_DISCOVER | abi::PCM_ACQUIRE | abi::PCM_COMMIT
    ) {
        return if SIO.cpuid().read() == 1 {
            crate::pcm::dispatch(context, operation, input, input_len)
        } else {
            UNSUPPORTED
        };
    }
    if input_len != 0 {
        return INVALID;
    }
    match operation {
        abi::CORE => SIO.cpuid().read() as i32,
        abi::DISCOVER => abi::VERSION,
        _ => UNSUPPORTED,
    }
}

static API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch,
};

fn call(work: Work, operation: u32) -> i32 {
    // The supervisor retains the image and prevents both CPU cores from
    // entering it concurrently. Only the restricted RT table is supplied.
    unsafe { invoke(work.image, &API, work.session.owner, operation, 0) }
}

fn guard_intact() -> bool {
    let guard = (&raw const __ld_core1_guard_start).cast::<u8>();
    (0..GUARD_BYTES).all(|offset| unsafe { guard.add(offset).read_volatile() == GUARD })
}

/// LFS-7.1: a Core 1 safe point. If Core 0 asked for a flash window,
/// acknowledge it with `tolerance_us` and wait, interrupts enabled, until
/// Core 0 releases it. While XIP is off, the HAL's FIFO interrupt keeps
/// Core 1 inside the SRAM-resident pause handler (embassy-rp U1).
fn safe_point(tolerance_us: u32) {
    let gate = &crate::flash_core::CORE1_GATE;
    if let Some(generation) = gate.safe_point(tolerance_us) {
        while gate.held(generation) {
            asm::nop();
        }
    }
}

fn worker() -> ! {
    assert_eq!(SIO.cpuid().read(), 1);
    let top = (&raw const __ld_core1_stack_top).addr() as u32;
    // Online before BOOTED: from here on every flash window handshakes.
    crate::flash_core::CORE1_GATE.core1_online();
    BOOTED.store(true, Ordering::Release);
    loop {
        let Some(work) = critical_section::with(|cs| WORK.borrow_ref_mut(cs).take()) else {
            // Idle: no realtime work to disturb. Core 0 signals an event
            // while it waits for the acknowledgement, which ends the `wfe`.
            safe_point(u32::MAX);
            asm::wfe();
            continue;
        };
        let generation = work.session.generation;
        crate::pcm::bind(work.session, work.image);
        STARTED.store(generation, Ordering::Release);
        let result = loop {
            if STOPPING.load(Ordering::Acquire) == generation {
                break 0;
            }
            safe_point(STEP_PAUSE_TOLERANCE_US);
            MSP_BYTES.fetch_max(
                top.saturating_sub(cortex_m::register::msp::read()),
                Ordering::Relaxed,
            );
            let status = call(work, STEP);
            if status != 0 {
                break status;
            }
            STEPS.fetch_add(1, Ordering::Relaxed);
        };
        RESULT.store(result, Ordering::Relaxed);
        GUARD_OK.store(guard_intact(), Ordering::Relaxed);
        crate::pcm::unbind();
        // All image/PSP accesses by the worker end before this release. The
        // parked supervisor thread still owns its separate, permanent MSP.
        PARKED.store(generation, Ordering::Release);
    }
}

pub(crate) fn now_us() -> u32 {
    Instant::now().as_micros() as u32
}

fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
    let start = now_us();
    while !ready() {
        // The wait is much shorter than the low timer word's wrap period.
        if now_us().wrapping_sub(start) >= DEADLINE_US {
            return false;
        }
        asm::nop();
    }
    true
}

impl Supervisor {
    fn boot_worker(&mut self) -> Result<(), &'static str> {
        if let Some(core) = self.core.take() {
            let guard = (&raw mut __ld_core1_guard_start).cast::<u8>();
            let stack = &raw mut __ld_core1_stack_bottom;
            let top = &raw const __ld_core1_stack_top;
            assert_eq!(guard.addr() + GUARD_BYTES, stack.addr());
            assert_eq!(stack.addr() + STACK_BYTES, top.addr());
            // The linker excludes both ranges from Core 0 and module SRAM.
            // The unique HAL token transfers the stack once for this boot.
            unsafe {
                guard.write_bytes(GUARD, GUARD_BYTES);
                stack.write_bytes(0, 1);
                spawn_core1(core, &mut *stack, worker);
            }
        }
        wait_until(|| BOOTED.load(Ordering::Acquire))
            .then_some(())
            .ok_or("RT boot timeout")
    }

    fn start(&mut self) -> Result<(), &'static str> {
        if load_arena::profile().expanded() {
            return Err("RT requires STANDARD memory profile");
        }
        if self.active.is_some() {
            return Err("RT already active or quarantined");
        }
        let mut config_bytes = [0; 4096];
        let config = BootConfig::parse(
            native_services::read_bounded("/CONFIG.SYS", &mut config_bytes)
                .map_err(|_| "RT config read")?,
        )
        .map_err(|_| "RT config format")?;
        let path = config.realtime.ok_or("RT missing REALTIME manifest")?;
        let (image, allocation) = crate::capsule::open(path, Kind::Service, |capsule| {
            if capsule.requires_arena() {
                return Err(littledors_runtime::Error::Format);
            }
            capsule.arena()
        })
        .map_err(|_| "RT module or arena")?;
        if let Err(error) = self.boot_worker() {
            let _ = load_arena::reclaim(allocation, true);
            return Err(error);
        }
        let owner = service_id(path.rsplit('/').next().unwrap_or(path));
        #[cfg(feature = "console-integration")]
        if owner == crate::console_transport::OWNER {
            let _ = load_arena::reclaim(allocation, true);
            return Err("RT owner reserved");
        }
        let Ok(session) = self.lifecycle.begin(owner) else {
            let _ = load_arena::reclaim(allocation, true);
            return Err("RT generation unavailable");
        };
        let work = Work { session, image };
        self.active = Some(Active { work, allocation });
        if call(work, INIT) != 0 {
            self.cleanup(work, false)?;
            return Err("RT INIT failed");
        }
        if call(work, START) != 0 {
            self.cleanup(work, true)?;
            return Err("RT START failed");
        }
        STEPS.store(0, Ordering::Relaxed);
        MSP_BYTES.store(0, Ordering::Relaxed);
        RESULT.store(0, Ordering::Relaxed);
        GUARD_OK.store(false, Ordering::Relaxed);
        crate::pcm::open(session);
        critical_section::with(|cs| *WORK.borrow_ref_mut(cs) = Some(work));
        asm::sev();
        if !wait_until(|| STARTED.load(Ordering::Acquire) == session.generation) {
            crate::pcm::close();
            STOPPING.store(session.generation, Ordering::Release);
            self.quarantine(session);
            return Err("RT start timeout");
        }
        assert!(self.lifecycle.ready(session));
        Ok(())
    }

    fn quarantine(&mut self, session: Session) {
        let extent = self.active.as_ref().unwrap().allocation;
        let _ = load_arena::reclaim(extent, false);
        self.lifecycle.stop(session);
        assert!(self.lifecycle.stopped(session, false));
    }

    fn cleanup(&mut self, work: Work, stop: bool) -> Result<(), &'static str> {
        self.lifecycle.stop(work.session);
        // This profile grants no IRQ/DMA/PIO resources. No Core driver can
        // retain its buffers, and the worker is parked or was never published.
        let quiet = (!stop || call(work, STOP) == 0) && call(work, DEINIT) == 0;
        let extent = self.active.as_ref().unwrap().allocation;
        let clean = load_arena::reclaim(extent, quiet).is_ok();
        assert!(self.lifecycle.stopped(work.session, clean));
        if clean {
            crate::pcm::retired(work.session);
            self.active = None;
            Ok(())
        } else {
            Err("RT teardown quarantined")
        }
    }

    fn stop(&mut self) -> Result<(), &'static str> {
        let Some(active) = &self.active else {
            return Err("RT inactive");
        };
        let work = active.work;
        if self.lifecycle.state() != State::Running(work.session) {
            return Err("RT quarantined");
        }
        crate::pcm::close();
        STOPPING.store(work.session.generation, Ordering::Release);
        let start = now_us();
        let parked = wait_until(|| PARKED.load(Ordering::Acquire) == work.session.generation);
        self.stop_us = now_us().wrapping_sub(start);
        if !parked || !GUARD_OK.load(Ordering::Relaxed) {
            self.quarantine(work.session);
            return Err("RT stop unconfirmed; quarantined");
        }
        self.cleanup(work, true)
    }
}

#[cfg(feature = "remote-maintenance")]
pub(crate) fn stop_for_maintenance() -> bool {
    let mut supervisor = SUPERVISOR.borrow().borrow_mut();
    supervisor.active.is_none() || supervisor.stop().is_ok()
}

pub fn command(line: &str, out: &mut Output<'_>) -> bool {
    enum Command {
        Start,
        Stop,
        Status,
    }
    let command = if line.eq_ignore_ascii_case("RTSTART") {
        Command::Start
    } else if line.eq_ignore_ascii_case("RTSTOP") {
        Command::Stop
    } else if line.eq_ignore_ascii_case("RTSTATUS") {
        Command::Status
    } else if crate::pcm::COMMANDS
        .iter()
        .any(|name| line.eq_ignore_ascii_case(name))
    {
        let session = match SUPERVISOR.borrow().borrow().lifecycle.state() {
            State::Running(session) => Some(session),
            _ => None,
        };
        return crate::pcm::command(line, session, out);
    } else {
        return false;
    };
    let mut supervisor = SUPERVISOR.borrow().borrow_mut();
    let result = match command {
        Command::Start => supervisor.start().map(|()| "RT started"),
        Command::Stop => supervisor.stop().map(|()| "RT stopped"),
        Command::Status => {
            let _ = writeln!(
                out,
                "RT {:?} steps={} result={} msp_sample={} guard={} stop_us={}\r",
                supervisor.lifecycle.state(),
                STEPS.load(Ordering::Relaxed),
                RESULT.load(Ordering::Relaxed),
                MSP_BYTES.load(Ordering::Relaxed),
                GUARD_OK.load(Ordering::Relaxed),
                supervisor.stop_us,
            );
            return true;
        }
    };
    let _ = match result {
        Ok(status) => writeln!(out, "{status}\r"),
        Err(error) => writeln!(out, "Error: {error}\r"),
    };
    true
}
