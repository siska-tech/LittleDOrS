//! LFS-7 WP-02: Core Flash Arbiter and the Core 1 quiescence handshake.
//!
//! Hardware-independent logic only (no register access, no `unsafe`). The
//! board supplies the clock and runs the actual flash routine between
//! [`Arbiter::open`] and [`Window::close`]; host tests drive both cores.
//!
//! The arbiter is Core infrastructure, not a LittleFS detail: every flash
//! user (the LittleFS service today; module installers or a settings store
//! later) registers a disjoint range as a [`Client`] and asks for one
//! [`Window`] per program or erase.
//!
//! A window is granted only when all of these hold, checked in this order:
//!
//! 1. no earlier window failed ([`Refusal::Faulted`], latched until reset);
//! 2. the Core policy is [`Policy::Maintenance`] (operator grant);
//! 3. the flash part was identified and is on the allow list;
//! 4. the request lies inside the client's own range, aligned to the
//!    page (program) or sector (erase);
//! 5. Core 1 cannot fetch from flash during the window: either it was never
//!    started, or the board declares its pause path SRAM-resident **and**
//!    Core 1 acknowledged a quiescence request at a safe point within the
//!    deadline **and** the window's worst-case duration fits the pause
//!    tolerance Core 1 declared with its acknowledgement.
//!
//! Handshake (two words shared by the cores, generation-numbered so a late
//! acknowledgement of a cancelled request is never mistaken for a fresh one):
//!
//! ```text
//! Core 0                          Core 1 (realtime worker)
//! request = g          ───────▶   safe_point(): request == g, ack != g
//!                                   tolerance = T; ack = g
//! wait ack == g (≤ deadline)       held(g): spin with IRQs enabled
//! run window (HAL pauses Core 1    (pause IRQ → SRAM handler while
//!   through its FIFO IRQ)            XIP is off)
//! request = 0          ───────▶   held(g) false: next STEP
//! ```
//!
//! Timeout: Core 0 withdraws the request (`request = 0`), refuses the window
//! and counts it. Core 1 never leaves `held` on its own: Core 0's watchdog
//! covers a Core 0 failure.
//!
//! Two ways to use a window (LFS-7.1):
//!
//! - [`Arbiter::open`] returns a [`Window`] guard for a caller that runs one
//!   routine on a known range and closes with its result;
//! - [`Arbiter::begin`] / [`Arbiter::check_active`] / [`Arbiter::fail`] /
//!   [`Arbiter::end`] serve an adapter whose window brackets a command it
//!   does not see (the `littlecore-littlefs-embassy` `FlashWindow`): the
//!   window is granted for the client and the kind, every command inside it
//!   is checked against the client's range, and a failed command latches
//!   the fault at once. A `begin` while a window is still active latches
//!   [`Fault::Abandoned`].
//!
//! [`Arbiter::hold_core1`] / [`Arbiter::release_core1`] hold Core 1 for a
//! flash command that changes nothing (JEDEC READ ID): only the handshake
//! and the tolerance apply, not policy, part or client.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Program page size of the supported NOR parts.
pub const PAGE_BYTES: u32 = 256;
/// Erase sector size of the supported NOR parts.
pub const SECTOR_BYTES: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// One page program (`offset` and `len` page-aligned, `len` = 256).
    Program,
    /// One sector erase (`offset` sector-aligned, `len` = 4096).
    Erase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    ReadOnly,
    Maintenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// An earlier window failed; writes stay refused until reset.
    Faulted,
    ReadOnly,
    /// No part identified, or its JEDEC ID is not allowed.
    PartNotAllowed,
    UnknownClient,
    Range,
    Alignment,
    /// Core 1 is running and its pause path is not SRAM-resident.
    Core1Unsafe,
    /// Core 1 did not reach a safe point before the deadline.
    Core1Timeout,
    /// The window's worst case exceeds the pause Core 1 tolerates.
    Core1Tolerance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The flash routine reported an error.
    Operation,
    /// A window was dropped without [`Window::close`], or a new one was
    /// begun while the previous one was still active.
    Abandoned,
}

/// Worst-case window durations for the identified part (datasheet maxima).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    pub program_us: u32,
    pub erase_us: u32,
}

/// A flash part on the allow list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    pub jedec: u32,
    pub bytes: u32,
    pub timing: Timing,
}

/// A flash user and the byte range (flash offsets) it owns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Client {
    pub name: &'static str,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientId(u8);

impl ClientId {
    /// The client in slot `slot` of [`Arbiter::with_clients`].
    pub const fn slot(slot: u8) -> Self {
        Self(slot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterError {
    Full,
    Empty,
    Unaligned,
    Overlap,
    OutsidePart,
}

/// Monotonic microsecond clock and a spin hint, supplied by the board.
pub trait Clock {
    fn now_us(&mut self) -> u32;
    fn relax(&mut self) {}
}

/// The handshake words shared by Core 0 and Core 1 (a `static`).
pub struct Core1Gate {
    online: AtomicBool,
    request: AtomicU32,
    ack: AtomicU32,
    tolerance_us: AtomicU32,
}

impl Default for Core1Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Core1Gate {
    pub const fn new() -> Self {
        Self {
            online: AtomicBool::new(false),
            request: AtomicU32::new(0),
            ack: AtomicU32::new(0),
            tolerance_us: AtomicU32::new(0),
        }
    }

    /// Core 1: the worker has started and will call [`Self::safe_point`].
    pub fn core1_online(&self) {
        self.online.store(true, Ordering::Release);
    }

    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    /// Core 1, at a point where it may be paused (between realtime steps,
    /// interrupts enabled). Acknowledges a pending request with the pause
    /// it tolerates now and returns its generation; the caller then spins
    /// while [`Self::held`] is true.
    pub fn safe_point(&self, tolerance_us: u32) -> Option<u32> {
        let request = self.request.load(Ordering::Acquire);
        if request == 0 || self.ack.load(Ordering::Relaxed) == request {
            return None;
        }
        self.tolerance_us.store(tolerance_us, Ordering::Relaxed);
        self.ack.store(request, Ordering::Release);
        Some(request)
    }

    /// Core 1: true while Core 0 still holds generation `generation`.
    pub fn held(&self, generation: u32) -> bool {
        self.request.load(Ordering::Acquire) == generation
    }

    fn post(&self, generation: u32) {
        self.request.store(generation, Ordering::Release);
    }

    fn acknowledged(&self, generation: u32) -> Option<u32> {
        (self.ack.load(Ordering::Acquire) == generation)
            .then(|| self.tolerance_us.load(Ordering::Relaxed))
    }

    fn withdraw(&self) {
        self.request.store(0, Ordering::Release);
    }
}

/// Counters for `LFS STATUS`-style diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub granted: u32,
    pub refused: u32,
    pub core1_timeouts: u32,
    pub faults: u32,
}

/// Board facts the arbiter cannot discover itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Board {
    /// The HAL's Core 1 pause path (IRQ vector target, handler and every
    /// instruction it runs while paused) is in SRAM. Established by the
    /// build (ELF check), never assumed.
    pub core1_pause_in_sram: bool,
    /// How long Core 0 waits for the Core 1 acknowledgement.
    pub core1_deadline_us: u32,
}

/// The Core Flash Arbiter. `N` is the number of client slots. `CORE1` is
/// false on a board that never starts Core 1 (RP2040 LittleDOʳS). There the
/// gate is never consulted, and the handshake code is not linked.
pub struct Arbiter<'g, const N: usize, const CORE1: bool = true> {
    clients: [Option<Client>; N],
    policy: Policy,
    part: Option<Part>,
    fault: Option<Fault>,
    board: Board,
    gate: &'g Core1Gate,
    generation: u32,
    counters: Counters,
    /// The session window (`begin` .. `end`) or Core 1 hold in progress.
    active: Option<Active>,
}

/// What a session window was granted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Active {
    /// `None` for a Core 1 hold without a client ([`Arbiter::hold_core1`]).
    grant: Option<(ClientId, WindowKind)>,
    held: Option<u32>,
}

impl<'g, const N: usize, const CORE1: bool> Arbiter<'g, N, CORE1> {
    pub const fn new(board: Board, gate: &'g Core1Gate) -> Self {
        Self {
            clients: [None; N],
            policy: Policy::ReadOnly,
            part: None,
            fault: None,
            board,
            gate,
            generation: 0,
            counters: Counters {
                granted: 0,
                refused: 0,
                core1_timeouts: 0,
                faults: 0,
            },
            active: None,
        }
    }

    /// Record the probed JEDEC ID. The part is accepted only if it is in
    /// `allowed`; otherwise (or for ID 0, a failed probe) none is set.
    pub fn identify(&mut self, jedec: u32, allowed: &[Part]) -> Option<Part> {
        self.part = allowed
            .iter()
            .copied()
            .find(|part| part.jedec == jedec && jedec != 0);
        self.part
    }

    pub fn part(&self) -> Option<Part> {
        self.part
    }

    /// An arbiter whose client table is fixed at build time: slot `i` is
    /// `ClientId::slot(i)`. The table is checked the way [`Self::register`]
    /// checks it (non-empty, sector-aligned, disjoint). In a `static`
    /// initializer a bad table is a compile error. The part bound is checked
    /// per command once the part is known.
    pub const fn with_clients(board: Board, gate: &'g Core1Gate, clients: [Client; N]) -> Self {
        let mut arbiter = Self::new(board, gate);
        let mut index = 0;
        while index < N {
            let client = clients[index];
            assert!(client.start < client.end, "empty client range");
            assert!(
                client.start.is_multiple_of(SECTOR_BYTES)
                    && client.end.is_multiple_of(SECTOR_BYTES),
                "client range not sector-aligned"
            );
            let mut other = 0;
            while other < index {
                let o = clients[other];
                assert!(
                    client.end <= o.start || o.end <= client.start,
                    "client ranges overlap"
                );
                other += 1;
            }
            arbiter.clients[index] = Some(client);
            index += 1;
        }
        arbiter
    }

    pub fn register(&mut self, client: Client) -> Result<ClientId, RegisterError> {
        if client.start >= client.end {
            return Err(RegisterError::Empty);
        }
        if !client.start.is_multiple_of(SECTOR_BYTES) || !client.end.is_multiple_of(SECTOR_BYTES) {
            return Err(RegisterError::Unaligned);
        }
        if let Some(part) = self.part
            && client.end > part.bytes
        {
            return Err(RegisterError::OutsidePart);
        }
        if self
            .clients
            .iter()
            .flatten()
            .any(|other| client.start < other.end && other.start < client.end)
        {
            return Err(RegisterError::Overlap);
        }
        let slot = self
            .clients
            .iter()
            .position(Option::is_none)
            .ok_or(RegisterError::Full)?;
        self.clients[slot] = Some(client);
        Ok(ClientId(slot as u8))
    }

    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }

    /// Ask for one window. On success Core 1 (if running) is held at a
    /// safe point until the returned [`Window`] is closed.
    pub fn open<C: Clock>(
        &mut self,
        client: ClientId,
        kind: WindowKind,
        offset: u32,
        len: u32,
        clock: &mut C,
    ) -> Result<Window<'_, 'g, N, CORE1>, Refusal> {
        self.abandon_active();
        match self.check(client, kind, offset, len, clock) {
            Ok(held) => {
                self.counters.granted = self.counters.granted.wrapping_add(1);
                Ok(Window {
                    arbiter: self,
                    held,
                    closed: false,
                })
            }
            Err(refusal) => {
                self.counters.refused = self.counters.refused.wrapping_add(1);
                Err(refusal)
            }
        }
    }

    fn check<C: Clock>(
        &mut self,
        client: ClientId,
        kind: WindowKind,
        offset: u32,
        len: u32,
        clock: &mut C,
    ) -> Result<Option<u32>, Refusal> {
        let worst_us = self.admit(client, kind)?;
        self.bounds(client, kind, offset, len)?;
        self.hold(worst_us, clock)
    }

    /// Fault, policy, part and client; returns the window's worst case.
    fn admit(&self, client: ClientId, kind: WindowKind) -> Result<u32, Refusal> {
        if self.fault.is_some() {
            return Err(Refusal::Faulted);
        }
        if self.policy != Policy::Maintenance {
            return Err(Refusal::ReadOnly);
        }
        let part = self.part.ok_or(Refusal::PartNotAllowed)?;
        self.owner(client)?;
        Ok(match kind {
            WindowKind::Program => part.timing.program_us,
            WindowKind::Erase => part.timing.erase_us,
        })
    }

    fn owner(&self, client: ClientId) -> Result<Client, Refusal> {
        self.clients
            .get(usize::from(client.0))
            .copied()
            .flatten()
            .ok_or(Refusal::UnknownClient)
    }

    /// Alignment to the kind's unit and containment in the client's range
    /// and the part.
    fn bounds(
        &self,
        client: ClientId,
        kind: WindowKind,
        offset: u32,
        len: u32,
    ) -> Result<(), Refusal> {
        let part = self.part.ok_or(Refusal::PartNotAllowed)?;
        let owner = self.owner(client)?;
        let unit = match kind {
            WindowKind::Program => PAGE_BYTES,
            WindowKind::Erase => SECTOR_BYTES,
        };
        if len != unit || !offset.is_multiple_of(unit) {
            return Err(Refusal::Alignment);
        }
        let end = offset.checked_add(len).ok_or(Refusal::Range)?;
        if offset < owner.start || end > owner.end || end > part.bytes {
            return Err(Refusal::Range);
        }
        Ok(())
    }

    /// The Core 1 handshake for a window of `worst_us`. `Ok(None)`: Core 1
    /// was never started. `Ok(Some(g))`: Core 1 is held at generation `g`.
    fn hold<C: Clock>(&mut self, worst_us: u32, clock: &mut C) -> Result<Option<u32>, Refusal> {
        if !CORE1 || !self.gate.is_online() {
            return Ok(None); // Core 1 never started: it runs from ROM only.
        }
        if !self.board.core1_pause_in_sram {
            return Err(Refusal::Core1Unsafe);
        }
        self.generation = self.generation.wrapping_add(1).max(1);
        let generation = self.generation;
        self.gate.post(generation);
        let start = clock.now_us();
        let tolerance = loop {
            if let Some(tolerance) = self.gate.acknowledged(generation) {
                break tolerance;
            }
            if clock.now_us().wrapping_sub(start) >= self.board.core1_deadline_us {
                self.gate.withdraw();
                self.counters.core1_timeouts = self.counters.core1_timeouts.wrapping_add(1);
                return Err(Refusal::Core1Timeout);
            }
            clock.relax();
        };
        if worst_us > tolerance {
            self.gate.withdraw();
            return Err(Refusal::Core1Tolerance);
        }
        Ok(Some(generation))
    }

    fn latch(&mut self, fault: Fault) {
        if self.fault.is_none() {
            self.fault = Some(fault);
        }
        self.counters.faults = self.counters.faults.wrapping_add(1);
    }

    /// A window or hold still active is abandoned: latch, release Core 1.
    fn abandon_active(&mut self) {
        if let Some(active) = self.active.take() {
            self.latch(Fault::Abandoned);
            if active.held.is_some() {
                self.gate.withdraw();
            }
        }
    }

    /// Session window: grant one `kind` window to `client` (every check of
    /// [`Self::open`] except the range, which [`Self::check_active`] applies
    /// to each command). Must be followed by [`Self::end`].
    pub fn begin<C: Clock>(
        &mut self,
        client: ClientId,
        kind: WindowKind,
        clock: &mut C,
    ) -> Result<(), Refusal> {
        self.abandon_active();
        let result = self
            .admit(client, kind)
            .and_then(|worst_us| self.hold(worst_us, clock));
        match result {
            Ok(held) => {
                self.counters.granted = self.counters.granted.wrapping_add(1);
                self.active = Some(Active {
                    grant: Some((client, kind)),
                    held,
                });
                Ok(())
            }
            Err(refusal) => {
                self.counters.refused = self.counters.refused.wrapping_add(1);
                Err(refusal)
            }
        }
    }

    /// Inside a session window: may this command run? A refusal here is an
    /// anomaly (the adapter asked for something the window does not cover)
    /// and latches [`Fault::Operation`].
    pub fn check_active(&mut self, kind: WindowKind, offset: u32, len: u32) -> Result<(), Refusal> {
        let result = match self.active {
            _ if self.fault.is_some() => Err(Refusal::Faulted),
            Some(Active {
                grant: Some((client, granted)),
                ..
            }) if granted == kind => self.bounds(client, kind, offset, len),
            _ => Err(Refusal::ReadOnly),
        };
        if result.is_err() {
            self.latch(Fault::Operation);
        }
        result
    }

    /// The command of the current window failed: latch [`Fault::Operation`]
    /// (every later window is refused until reset).
    pub fn fail(&mut self) {
        self.latch(Fault::Operation);
    }

    /// End the session window (or Core 1 hold): release Core 1.
    pub fn end(&mut self) {
        if let Some(active) = self.active.take()
            && active.held.is_some()
        {
            self.gate.withdraw();
        }
    }

    /// Hold Core 1 for a flash command that writes nothing and takes at most
    /// `worst_us` (JEDEC READ ID). Refused while faulted. Ends with
    /// [`Self::release_core1`].
    pub fn hold_core1<C: Clock>(&mut self, worst_us: u32, clock: &mut C) -> Result<(), Refusal> {
        self.abandon_active();
        if self.fault.is_some() {
            return Err(Refusal::Faulted);
        }
        let held = self.hold(worst_us, clock)?;
        self.active = Some(Active { grant: None, held });
        Ok(())
    }

    /// End a [`Self::hold_core1`].
    pub fn release_core1(&mut self) {
        self.end();
    }

    /// Whether a session window or Core 1 hold is active.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

/// One granted window. Run exactly one flash routine, then [`Self::close`]
/// with its result. Dropping it unclosed latches [`Fault::Abandoned`].
pub struct Window<'a, 'g, const N: usize, const CORE1: bool = true> {
    arbiter: &'a mut Arbiter<'g, N, CORE1>,
    held: Option<u32>,
    closed: bool,
}

impl<const N: usize, const CORE1: bool> Window<'_, '_, N, CORE1> {
    /// Whether Core 1 is being held for this window.
    pub fn holds_core1(&self) -> bool {
        self.held.is_some()
    }

    /// Release Core 1. A failed operation latches [`Fault::Operation`]:
    /// every later window is refused until reset.
    pub fn close<E>(mut self, result: Result<(), E>) -> Result<(), E> {
        self.closed = true;
        if result.is_err() {
            self.latch(Fault::Operation);
        }
        self.release();
        result
    }

    fn latch(&mut self, fault: Fault) {
        self.arbiter.latch(fault);
    }

    fn release(&mut self) {
        if self.held.take().is_some() {
            self.arbiter.gate.withdraw();
        }
    }
}

impl<const N: usize, const CORE1: bool> Drop for Window<'_, '_, N, CORE1> {
    fn drop(&mut self) {
        if !self.closed {
            self.latch(Fault::Abandoned);
            self.release();
        }
    }
}

/// Core 0 XIP / DMA service quiescence contract for Flash windows (Phase 11 TC2).
///
/// While a Flash `Program` (<= 3 ms) or `Erase` (<= 400 ms) executes from SRAM
/// with interrupts masked, XIP Flash reads and DMA/PIO bus engines touching
/// XIP-backed bundles (`LDW1`) or XIP service code (`LDX1`/`LDH1`) must be
/// confirmed quiescent before the window opens and resumed after it closes.
pub trait QuiesceHook {
    /// Request quiescence of active XIP/DMA services (e.g. `QuiesceForFlash` ->
    /// `GspiPort::abort_and_confirm_quiesced`). Returns `true` only when DMA/PIO
    /// and XIP consumers are confirmed idle. Returning `false` must fail closed
    /// and quarantine the offending service without modifying Flash.
    fn quiesce(&mut self, kind: WindowKind) -> bool;

    /// Resume previously quiesced services after the Flash window has closed and
    /// XIP is back online (`ResumeAfterFlash`).
    fn resume(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuiesceRefusal {
    /// Standard [`Arbiter`] policy, part, range, alignment, or Core 1 refusal.
    Arbiter(Refusal),
    /// A Core 0 XIP/DMA service could not confirm quiescence before the Flash
    /// window; Flash was not touched and the offending service must be quarantined.
    ServiceNotQuiet,
}

impl<'g, const N: usize, const CORE1: bool> Arbiter<'g, N, CORE1> {
    /// Run a Flash window only after confirming both Core 0 XIP/DMA service
    /// quiescence (`hook.quiesce`) and Core 1 / Arbiter admission (`self.open`).
    ///
    /// - If `hook.quiesce(kind)` returns `false`, the Flash window is refused
    ///   without touching Flash (`Err(QuiesceRefusal::ServiceNotQuiet)`) and
    ///   `hook.resume()` is NOT called (fail-closed quarantine).
    /// - If `self.open(...)` refuses the window after `hook.quiesce(kind)`
    ///   succeeded, `hook.resume()` is called immediately so the service
    ///   recovers losslessly.
    /// - Otherwise `op()` executes inside the granted window, `window.close`
    ///   records the Flash outcome, and `hook.resume()` restores the service.
    pub fn run_quiesced<C: Clock, H: QuiesceHook, E>(
        &mut self,
        client: ClientId,
        kind: WindowKind,
        offset: u32,
        len: u32,
        clock: &mut C,
        hook: &mut H,
        op: impl FnOnce() -> Result<(), E>,
    ) -> Result<Result<(), E>, QuiesceRefusal> {
        if !hook.quiesce(kind) {
            self.counters.refused = self.counters.refused.wrapping_add(1);
            return Err(QuiesceRefusal::ServiceNotQuiet);
        }
        let window = match self.open(client, kind, offset, len, clock) {
            Ok(window) => window,
            Err(refusal) => {
                hook.resume();
                return Err(QuiesceRefusal::Arbiter(refusal));
            }
        };
        let outcome = op();
        let closed = window.close(outcome);
        hook.resume();
        Ok(closed)
    }
}
