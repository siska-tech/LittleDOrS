//! LFS-7.1: the Core Flash Arbiter on target (`littledors_runtime::flash_arbiter`).
//!
//! The single owner of program/erase permission for the boot flash. Every
//! flash user registers its range as a client. Today the only client is the
//! LittleFS partition, served by `littlefs_service`. All calls run on Core 0
//! in thread mode (shell and executor tasks), which [`ThreadModeMutex`]
//! enforces.
//!
//! The Core 1 handshake uses [`CORE1_GATE`]. The realtime worker
//! (`realtime.rs`, RP2350) brings it online when Core 1 boots and
//! acknowledges at its safe points. Before RTSTART, Core 1 is in the boot
//! ROM and the gate stays offline.
//!
//! Whether Core 1 may be paused at all, the board decides from the HAL:
//! `embassy_rp::multicore::PAUSE_HANDLER_IN_RAM`. That constant is true only
//! for the patched RP2350 build (U1). The ELF check
//! `scripts/lfs7/core1_pause_check.py` must PASS on the release image.

use core::cell::RefCell;

use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
pub use littledors_runtime::flash_arbiter::WindowKind;
use littledors_runtime::flash_arbiter::{
    Arbiter, Board, Client, ClientId, Clock, Core1Gate, Counters, Fault, Part, Policy, Refusal,
};

/// Shared with Core 1 (atomics only).
pub static CORE1_GATE: Core1Gate = Core1Gate::new();

const BOARD: Board = Board {
    core1_pause_in_sram: embassy_rp::multicore::PAUSE_HANDLER_IN_RAM,
    // The worker reaches a safe point between realtime steps. A step that
    // takes longer than this makes the window time out (refused, no fault).
    core1_deadline_us: 100_000,
};

/// Worst case of the JEDEC READ ID hold: XIP exit, a 4-byte direct-mode
/// exchange and XIP re-entry. That is a few microseconds; 100 us leaves a
/// margin.
#[cfg(littledors_rp2350)]
const JEDEC_HOLD_US: u32 = 100;

/// Parts whose program and erase timing the Core accepts (datasheet
/// maxima). Only identified parts are listed.
#[cfg(not(littledors_rp2350))]
const ALLOWED: [Part; 1] = [Part {
    // Pico: Winbond W25Q16JV (EF 40 15). 256-byte pages, 4 KiB sectors,
    // tPP <= 3 ms, tSE <= 400 ms (W25Q16JV datasheet).
    jedec: 0x00ef_4015,
    bytes: 2 * 1024 * 1024,
    timing: littledors_runtime::flash_arbiter::Timing {
        program_us: 3_000,
        erase_us: 400_000,
    },
}];
/// Pico 2: Winbond W25Q32RV, 4 MB (Pico 2 datasheet ch. 1 and 2). The JEDEC ID and
/// the program/erase maxima are not yet confirmed from the W25Q32RV
/// datasheet. The W25Q32JV values (EF 40 16, tPP <= 3 ms, tSE <= 400 ms)
/// are not assumed to apply. Empty until then: the probe reports the ID,
/// and writes stay refused (`PartNotAllowed`).
#[cfg(littledors_rp2350)]
const ALLOWED: [Part; 0] = [];

/// Only RP2350 LittleDOʳS starts Core 1 (`realtime.rs`). On RP2040 the
/// arbiter is built without the handshake.
const CORE1: bool = cfg!(littledors_rp2350);

/// The LittleFS partition (ADR 0010 layout table), the only client today.
const LITTLEFS: ClientId = ClientId::slot(0);

struct Core {
    arbiter: Arbiter<'static, 1, CORE1>,
}

// The client table is checked at build time (`with_clients`).
static CORE: ThreadModeMutex<RefCell<Core>> = ThreadModeMutex::new(RefCell::new(Core {
    arbiter: Arbiter::with_clients(
        BOARD,
        &CORE1_GATE,
        [Client {
            name: "LITTLEFS",
            start: littledors_storage::FLASH_OFFSET,
            end: littledors_storage::FLASH_OFFSET + littledors_storage::LAYOUT.fs_bytes(),
        }],
    ),
}));

/// One request to the arbiter. Every caller goes through [`request`], so
/// the borrow (thread-mode check, `RefCell` flag) exists once in the image.
#[derive(Clone, Copy)]
enum Request {
    #[cfg(littledors_rp2350)]
    Hold,
    #[cfg(littledors_rp2350)]
    Release,
    Identify(u32),
    Policy(Policy),
    Begin(WindowKind),
    Check(WindowKind, u32, u32),
    Fail,
    End,
}

#[inline(never)]
fn request(request: Request) -> Result<(), Refusal> {
    #[cfg(feature = "immutable-assets")]
    if matches!(request, Request::Begin(_) | Request::Hold) && crate::immutable_assets::active() {
        return Err(Refusal::ReadOnly);
    }
    let mut core = CORE.borrow().borrow_mut();
    let core = &mut *core;
    match request {
        #[cfg(littledors_rp2350)]
        Request::Hold => core.arbiter.hold_core1(JEDEC_HOLD_US, &mut Now),
        #[cfg(littledors_rp2350)]
        Request::Release => {
            core.arbiter.release_core1();
            Ok(())
        }
        Request::Identify(id) => core
            .arbiter
            .identify(id, &ALLOWED)
            .map(|_| ())
            .ok_or(Refusal::PartNotAllowed),
        Request::Policy(policy) => {
            core.arbiter.set_policy(policy);
            Ok(())
        }
        Request::Begin(kind) => core.arbiter.begin(LITTLEFS, kind, &mut Now),
        Request::Check(kind, offset, len) => core.arbiter.check_active(kind, offset, len),
        Request::Fail => {
            core.arbiter.fail();
            Ok(())
        }
        Request::End => {
            core.arbiter.end();
            Ok(())
        }
    }
}

/// A snapshot for status lines and the write grant.
#[derive(Clone, Copy)]
pub struct Status {
    pub maintenance: bool,
    pub part_allowed: bool,
    pub fault: Option<Fault>,
    pub counters: Counters,
}

#[cfg(feature = "remote-maintenance")]
pub fn maintenance_idle() -> bool {
    let core = CORE.borrow().borrow();
    core.arbiter.policy() != Policy::Maintenance && !core.arbiter.is_active()
}

pub fn status() -> Status {
    let core = CORE.borrow().borrow();
    Status {
        maintenance: core.arbiter.policy() == Policy::Maintenance,
        part_allowed: core.arbiter.part().is_some(),
        fault: core.arbiter.fault(),
        counters: core.arbiter.counters(),
    }
}

/// Microsecond clock. While waiting it signals an event (SEV), so a Core 1
/// sleeping in WFE wakes and reaches its safe point.
struct Now;

impl Clock for Now {
    fn now_us(&mut self) -> u32 {
        Instant::now().as_micros() as u32
    }
    fn relax(&mut self) {
        cortex_m::asm::sev();
    }
}

/// Run a JEDEC READ ID with Core 1 held, then record the part. `read`
/// returns 0 on failure. Returns the ID read (0 if the hold was refused).
pub fn probe(read: impl FnOnce() -> u32) -> u32 {
    // Without Core 1 (RP2040) there is nothing to hold.
    #[cfg(littledors_rp2350)]
    let id = match request(Request::Hold) {
        Ok(()) => {
            let id = read() & 0x00ff_ffff;
            let _ = request(Request::Release);
            id
        }
        Err(_) => 0,
    };
    #[cfg(not(littledors_rp2350))]
    let id = read() & 0x00ff_ffff;
    let _ = request(Request::Identify(id));
    id
}

pub fn set_maintenance(enable: bool) {
    let policy = if enable {
        Policy::Maintenance
    } else {
        Policy::ReadOnly
    };
    let _ = request(Request::Policy(policy));
}

/// Open the LittleFS client's window of `kind` (session API).
pub fn begin_littlefs(kind: WindowKind) -> Result<(), Refusal> {
    #[cfg(feature = "experimental-net-abi")]
    if !crate::net_core_abi::quiesce_for_flash() {
        return Err(Refusal::Core1Timeout);
    }
    let res = request(Request::Begin(kind));
    #[cfg(feature = "experimental-net-abi")]
    if res.is_err() {
        crate::net_core_abi::resume_after_flash();
    }
    res
}

/// Inside the window: may this command run? A refusal latches a fault.
pub fn check(kind: WindowKind, offset: u32, len: u32) -> Result<(), Refusal> {
    request(Request::Check(kind, offset, len))
}

/// The flash routine failed: writes stay refused until reset.
pub fn fail() {
    let _ = request(Request::Fail);
}

pub fn end() {
    let _ = request(Request::End);
    #[cfg(feature = "experimental-net-abi")]
    crate::net_core_abi::resume_after_flash();
}
