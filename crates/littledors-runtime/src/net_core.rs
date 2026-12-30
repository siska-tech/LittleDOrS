//! Phase 11 M1.5 experimental Core ABI primitives (Proposals P1 & P3).
//!
//! Hardware-independent `#![no_std]` state machines for:
//! - **Proposal P1 (`GSPI-PORT-ABI`, `0x000E_0000..=0x000E_0006`)**: async
//!   ticketed gSPI transactions with Core-owned staging, 20 ms hardware
//!   timeout, Flash Arbiter `BusyFlash` gate, `WL_HOST_WAKE` IRQ latch,
//!   `WL_ON` power sequencing, `LDW1` read-only bundle descriptor, and
//!   composite `Resource Lease` (`GPIO 23/24/25/29 + PIO0 + DMA + IRQ`).
//! - **Proposal P3 (UART Error Contract & RX Ring, `0x000E_0010..=0x000E_0011`)**:
//!   Core-owned IRQ-fed RX ring distinguishing clean idle (`0` bytes, no error
//!   flags) from PL011 line errors (`OE`/`FE`/`PE`/`BE`) and ring overruns,
//!   preserving ABI 1.0 `io::UART_SUBMIT`/`BUS_POLL` unchanged.
//!
//! Dead-stripped by LTO in all 22 frozen product profiles and 6 Phase 9.5
//! experiment Cores (0 B Flash / 0 B SRAM delta when experimental features
//! are off).

use crate::resources::{Capability, CompositeDriver, Id, Leases};
use littledors_sdk::{
    BUSY, INVALID, IO, NO_RESOURCE, UNSUPPORTED,
    resource::{DMA, EXCLUSIVE, GPIO, IRQ, PIO_INSTRUCTIONS, PIO_SM},
};

/// Proposal P1 `GSPI-PORT-ABI` experimental operation namespace (`0x000E_0000`).
pub mod gspi_op {
    pub const DISCOVER: u32 = 0x000e_0000;
    pub const SUBMIT: u32 = 0x000e_0001;
    pub const POLL: u32 = 0x000e_0002;
    pub const ABORT: u32 = 0x000e_0003;
    pub const EVENT: u32 = 0x000e_0004;
    pub const POWER: u32 = 0x000e_0005;
    pub const BUNDLE: u32 = 0x000e_0006;

    pub const fn applies(op: u32) -> bool {
        op >= DISCOVER && op <= BUNDLE
    }
}

/// Proposal P3 UART RX Ring & Error Contract experimental operations (`0x000E_0010`).
pub mod uart_p3_op {
    /// Read up to `output.len() - 4` bytes from the Core UART RX ring.
    /// Output layout: `[flags: u16 LE][overrun_delta: u16 LE][rx_bytes...]`.
    /// Return value: number of RX bytes written (`>= 0`, `0` with `flags == 0`
    /// means clean idle — distinct from line errors or overruns!).
    pub const RING_READ: u32 = 0x000e_0010;
    /// Query ring occupancy and latched error flags without draining data.
    /// Output layout: `[pending_bytes: u16 LE][flags: u16 LE][total_overruns: u32 LE]`.
    pub const RING_STATUS: u32 = 0x000e_0011;

    pub const fn applies(op: u32) -> bool {
        op == RING_READ || op == RING_STATUS
    }
}

/// Proposal P1 hardware timeout ceiling per gSPI transfer (20 ms).
pub const GSPI_TIMEOUT_US: u64 = 20_000;
/// Proposal P1 maximum transfer words (512 x 32-bit = 2,048 B).
pub const GSPI_MAX_WORDS: usize = 512;
/// Proposal P1 ABI version (`[1, 1]`).
pub const GSPI_VERSION: [u8; 2] = [1, 1];

/// Composite resource set owned by Core for CYW43439 gSPI on Pico W / Pico 2 W.
pub const CYW43_GSPI_RESOURCES: [Id; 8] = [
    Id(GPIO, 23),            // WL_ON
    Id(GPIO, 24),            // DIO / WL_HOST_WAKE
    Id(GPIO, 25),            // CS
    Id(GPIO, 29),            // CLK
    Id(PIO_INSTRUCTIONS, 0), // PIO0 instruction memory
    Id(PIO_SM, 0),           // PIO0 SM0
    Id(DMA, 0),              // 1 DMA channel
    Id(IRQ, 7),              // PIO0_IRQ_0
];

/// Build the board capability catalog entries for CYW43439 gSPI.
pub const fn cyw43_gspi_catalog(owners: &'static [u32]) -> [Capability; 8] {
    [
        Capability { id: CYW43_GSPI_RESOURCES[0], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[1], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[2], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[3], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[4], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[5], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[6], modes: EXCLUSIVE, owners },
        Capability { id: CYW43_GSPI_RESOURCES[7], modes: EXCLUSIVE, owners },
    ]
}

/// Hardware backend contract implemented by the board HAL (or host model).
/// Core stages TX/RX bytes inside `GspiPort` so XSV SRAM is never passed to DMA.
pub trait GspiHardware {
    /// Start an async gSPI transfer using Core-owned `tx_words` and expecting
    /// `rx_words` back.
    fn start(&mut self, tx_words: &[u32], rx_words: usize) -> Result<(), i32>;
    /// Poll transfer completion: `Ok(Some(status_word))` when complete (filling
    /// `rx_out`), `Ok(None)` if still in flight, `Err(code)` on bus fault.
    fn poll(&mut self, rx_out: &mut [u32]) -> Result<Option<u32>, i32>;
    /// Abort DMA + PIO SM and confirm hardware quiescence (`true` = quiet).
    fn abort_and_quiesce(&mut self) -> bool;
    /// Drive `WL_ON` (`false` keeps CYW43439 strap conditions: DIO=Low, CS=High).
    fn set_power(&mut self, on: bool) -> Result<(), i32>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InFlight {
    ticket: u32,
    deadline_us: u64,
    rx_words: usize,
}

/// Core-owned Proposal P1 gSPI supervisor state.
pub struct GspiSupervisor {
    owner: Option<u32>,
    lease_token: u32,
    ticket_seq: u32,
    in_flight: Option<InFlight>,
    wake_events: u16,
    power_on: bool,
    flash_busy: bool,
    quarantined: bool,
    bundle: Option<(u32, u32)>,
    /// Core-owned DMA staging buffer (2,048 B); XSV SRAM is never handed to DMA.
    staging: [u32; GSPI_MAX_WORDS],
}

impl Default for GspiSupervisor {
    fn default() -> Self {
        Self::new(None)
    }
}

impl GspiSupervisor {
    pub const fn new(bundle: Option<(u32, u32)>) -> Self {
        Self {
            owner: None,
            lease_token: 0,
            ticket_seq: 0,
            in_flight: None,
            wake_events: 0,
            power_on: false,
            flash_busy: false,
            quarantined: false,
            bundle,
            staging: [0u32; GSPI_MAX_WORDS],
        }
    }

    pub const fn is_quarantined(&self) -> bool {
        self.quarantined
    }

    pub const fn has_in_flight(&self) -> bool {
        self.in_flight.is_some()
    }

    pub const fn owner(&self) -> Option<u32> {
        self.owner
    }

    pub const fn power_on(&self) -> bool {
        self.power_on
    }

    /// Latch a `WL_HOST_WAKE` rising-edge IRQ from Core IRQ context.
    pub fn record_wake_irq(&mut self) {
        self.wake_events = self.wake_events.saturating_add(1);
    }

    /// Flash Arbiter gate: while `true`, `SUBMIT` returns `BUSY` (`BusyFlash`).
    pub fn set_flash_busy(&mut self, busy: bool) {
        self.flash_busy = busy;
    }

    /// Quiesce gSPI before a Flash Arbiter window or service `STOP`.
    /// Returns `false` if DMA/PIO cannot be confirmed quiet (latches quarantine).
    pub fn quiesce_for_flash(&mut self, hw: &mut impl GspiHardware) -> bool {
        if self.quarantined {
            return false;
        }
        if self.in_flight.is_some() {
            if !hw.abort_and_quiesce() {
                self.quarantined = true;
                return false;
            }
            self.in_flight = None;
        }
        self.flash_busy = true;
        true
    }

    /// Release Flash Arbiter gate after the Flash window closes.
    pub fn resume_after_flash(&mut self) {
        self.flash_busy = false;
    }

    /// Dispatch a Proposal P1 operation (`0x000E_0000..=0x000E_0006`).
    /// `in_init` MUST be `true` only during service `INIT` phase.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch<const N: usize>(
        &mut self,
        owner: u32,
        in_init: bool,
        now_us: u64,
        operation: u32,
        input: &[u8],
        output: &mut [u8],
        leases: &mut Leases<N>,
        catalog: &[Capability],
        composite_driver: &mut impl CompositeDriver,
        hw: &mut impl GspiHardware,
    ) -> i32 {
        if self.quarantined {
            return BUSY;
        }
        match operation {
            gspi_op::DISCOVER => {
                if !in_init || input != GSPI_VERSION || !output.is_empty() {
                    return INVALID;
                }
                if self.owner.is_some() {
                    return BUSY;
                }
                match leases.acquire_composite(catalog, owner, &CYW43_GSPI_RESOURCES, composite_driver) {
                    Ok(token) => {
                        self.owner = Some(owner);
                        self.lease_token = token;
                        self.wake_events = 0;
                        0
                    }
                    Err(e) => e,
                }
            }
            gspi_op::SUBMIT => {
                if self.owner != Some(owner) {
                    return INVALID;
                }
                if self.flash_busy || self.in_flight.is_some() {
                    return BUSY;
                }
                if output.len() != 4 || input.len() < 4 || !input.len().is_multiple_of(4) {
                    return INVALID;
                }
                let tx_words = input.len() / 4;
                if tx_words > GSPI_MAX_WORDS {
                    return INVALID;
                }
                for (i, chunk) in input.chunks_exact(4).enumerate() {
                    self.staging[i] = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }
                let cmd = self.staging[0];
                let is_write = (cmd >> 31) != 0;
                let func = (cmd >> 28) & 0b11;
                let byte_len = (cmd & 0x7ff) as usize;
                let rx_words = if is_write {
                    0
                } else {
                    let payload_words = byte_len.div_ceil(4).max(1);
                    let delay_words = usize::from(func == 1);
                    (payload_words + delay_words).min(GSPI_MAX_WORDS)
                };
                if let Err(e) = hw.start(&self.staging[..tx_words], rx_words) {
                    return e;
                }
                self.ticket_seq = self.ticket_seq.wrapping_add(1).max(1);
                let ticket = self.ticket_seq;
                self.in_flight = Some(InFlight {
                    ticket,
                    deadline_us: now_us.saturating_add(GSPI_TIMEOUT_US),
                    rx_words,
                });
                output.copy_from_slice(&ticket.to_le_bytes());
                0
            }
            gspi_op::POLL => {
                if self.owner != Some(owner) || input.len() != 4 || !output.len().is_multiple_of(4) {
                    return INVALID;
                }
                let ticket = u32::from_le_bytes([input[0], input[1], input[2], input[3]]);
                let Some(flight) = self.in_flight else {
                    return INVALID;
                };
                if flight.ticket != ticket {
                    return INVALID;
                }
                if now_us >= flight.deadline_us {
                    self.in_flight = None;
                    if !hw.abort_and_quiesce() {
                        self.quarantined = true;
                    }
                    return IO;
                }
                let want_words = (output.len() / 4).min(flight.rx_words);
                match hw.poll(&mut self.staging[..want_words]) {
                    Ok(None) => BUSY,
                    Ok(Some(status)) => {
                        for (i, dst) in output.chunks_exact_mut(4).take(want_words).enumerate() {
                            dst.copy_from_slice(&self.staging[i].to_le_bytes());
                        }
                        self.in_flight = None;
                        (status & 0x7fff_ffff) as i32
                    }
                    Err(e) => {
                        self.in_flight = None;
                        e
                    }
                }
            }
            gspi_op::ABORT => {
                if self.owner != Some(owner) || input.len() != 4 || !output.is_empty() {
                    return INVALID;
                }
                let ticket = u32::from_le_bytes([input[0], input[1], input[2], input[3]]);
                if let Some(flight) = self.in_flight
                    && flight.ticket != ticket
                {
                    return INVALID;
                }
                if !hw.abort_and_quiesce() {
                    self.quarantined = true;
                    return IO;
                }
                self.in_flight = None;
                0
            }
            gspi_op::EVENT => {
                if self.owner != Some(owner) || !input.is_empty() || !output.is_empty() {
                    return INVALID;
                }
                if self.wake_events > 0 {
                    self.wake_events -= 1;
                    0
                } else {
                    BUSY
                }
            }
            gspi_op::POWER => {
                if self.owner != Some(owner) || input.len() != 1 || !output.is_empty() {
                    return INVALID;
                }
                let on = match input[0] {
                    0 => false,
                    1 => true,
                    _ => return INVALID,
                };
                if !on && self.in_flight.is_some() {
                    return BUSY;
                }
                match hw.set_power(on) {
                    Ok(()) => {
                        self.power_on = on;
                        0
                    }
                    Err(e) => e,
                }
            }
            gspi_op::BUNDLE => {
                if self.owner != Some(owner) || output.len() != 8 {
                    return INVALID;
                }
                let Some((addr, len)) = self.bundle else {
                    return NO_RESOURCE;
                };
                output[0..4].copy_from_slice(&addr.to_le_bytes());
                output[4..8].copy_from_slice(&len.to_le_bytes());
                0
            }
            _ => UNSUPPORTED,
        }
    }

    /// Graceful STOP / DEINIT teardown in strict order:
    /// abort DMA/PIO -> clear IRQ pending -> WL_ON off -> release composite lease.
    pub fn stop_owner<const N: usize>(
        &mut self,
        owner: u32,
        leases: &mut Leases<N>,
        composite_driver: &mut impl CompositeDriver,
        hw: &mut impl GspiHardware,
    ) -> i32 {
        if self.owner != Some(owner) {
            return 0;
        }
        if !hw.abort_and_quiesce() {
            self.quarantined = true;
            return BUSY;
        }
        self.in_flight = None;
        self.wake_events = 0;
        let _ = hw.set_power(false);
        self.power_on = false;
        let rc = leases.stop_composite(owner, self.lease_token, composite_driver);
        if rc != 0 {
            self.quarantined = true;
            return BUSY;
        }
        self.owner = None;
        self.lease_token = 0;
        self.staging.fill(0);
        0
    }
}

// ---------------------------------------------------------------------------
// Proposal P3: UART RX Ring & Explicit Error Contract
// ---------------------------------------------------------------------------

/// Error flags bitmask for Proposal P3 UART Error Contract.
pub mod uart_err {
    /// Clean idle: no error flags set (0 bytes read means clean idle timeout).
    pub const NONE: u16 = 0;
    /// Hardware PL011 RX FIFO overrun (`OE`).
    pub const HW_OVERRUN: u16 = 1 << 0;
    /// Framing error (`FE`).
    pub const FRAMING: u16 = 1 << 1;
    /// Parity error (`PE`).
    pub const PARITY: u16 = 1 << 2;
    /// Break condition (`BE`).
    pub const BREAK: u16 = 1 << 3;
    /// Core software RX ring full (byte dropped in IRQ).
    pub const RING_OVERRUN: u16 = 1 << 4;
}

/// Core-owned UART RX ring buffer (Proposal P3).
///
/// At 115,200 bps (11,520 B/s), a 256-byte ring absorbs **22.2 ms** of STEP
/// latency (8x deeper than the 32-byte PL011 hardware FIFO's 2.78 ms window),
/// and reports hardware/software line errors independently from clean idle.
pub struct UartRxRing<const CAP: usize = 256> {
    buf: [u8; CAP],
    head: usize,
    tail: usize,
    count: usize,
    flags: u16,
    overruns_since_read: u16,
    total_overruns: u32,
}

impl<const CAP: usize> Default for UartRxRing<CAP> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const CAP: usize> UartRxRing<CAP> {
    pub const fn new() -> Self {
        assert!(CAP >= 16 && CAP <= 4096);
        Self {
            buf: [0u8; CAP],
            head: 0,
            tail: 0,
            count: 0,
            flags: uart_err::NONE,
            overruns_since_read: 0,
            total_overruns: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub const fn total_overruns(&self) -> u32 {
        self.total_overruns
    }

    /// Push a byte received by UART1 IRQ along with PL011 status error bits
    /// (`uart_err::HW_OVERRUN | FRAMING | PARITY | BREAK`).
    pub fn push_from_irq(&mut self, byte: u8, hw_err_flags: u16) {
        if hw_err_flags != 0 {
            self.flags |= hw_err_flags;
            if hw_err_flags & uart_err::HW_OVERRUN != 0 {
                self.overruns_since_read = self.overruns_since_read.saturating_add(1);
                self.total_overruns = self.total_overruns.saturating_add(1);
            }
            // Do not enqueue corrupted bytes on FE/PE/BE.
            if hw_err_flags & (uart_err::FRAMING | uart_err::PARITY | uart_err::BREAK) != 0 {
                return;
            }
        }
        if self.count == CAP {
            self.flags |= uart_err::RING_OVERRUN;
            self.overruns_since_read = self.overruns_since_read.saturating_add(1);
            self.total_overruns = self.total_overruns.saturating_add(1);
            return;
        }
        self.buf[self.tail] = byte;
        self.tail = (self.tail + 1) % CAP;
        self.count += 1;
    }

    /// Clear all buffered bytes and latched error state (called on UART reset / STOP).
    pub fn clear(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.count = 0;
        self.flags = uart_err::NONE;
        self.overruns_since_read = 0;
        self.buf.fill(0);
    }

    /// Dispatch Proposal P3 `RING_READ` or `RING_STATUS`.
    pub fn dispatch(&mut self, op: u32, output: &mut [u8]) -> i32 {
        match op {
            uart_p3_op::RING_READ => {
                if output.len() < 4 {
                    return INVALID;
                }
                let flags = self.flags;
                let overruns = self.overruns_since_read;
                self.flags = uart_err::NONE;
                self.overruns_since_read = 0;
                output[0..2].copy_from_slice(&flags.to_le_bytes());
                output[2..4].copy_from_slice(&overruns.to_le_bytes());
                let max_data = output.len() - 4;
                let n = self.count.min(max_data);
                for dst in &mut output[4..4 + n] {
                    *dst = self.buf[self.head];
                    self.head = (self.head + 1) % CAP;
                    self.count -= 1;
                }
                n as i32
            }
            uart_p3_op::RING_STATUS => {
                if output.len() != 8 {
                    return INVALID;
                }
                output[0..2].copy_from_slice(&(self.count as u16).to_le_bytes());
                output[2..4].copy_from_slice(&self.flags.to_le_bytes());
                output[4..8].copy_from_slice(&self.total_overruns.to_le_bytes());
                0
            }
            _ => UNSUPPORTED,
        }
    }
}
