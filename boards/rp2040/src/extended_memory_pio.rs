//! Production PicoCalc QPI PSRAM backend (Gate PS-C: PIO1 + Zero-Copy BSWAP DMA).
//!
//! ClockworkPi Mainboard V2.0: ESP-PSRAM64H class (8 MiB, 3.3 V QPI),
//! SIO0-3 on GP2-5, CS# on GP20, SCK on GP21 on PIO1 SM0 with DMA CH7/CH8.
//!
//! Profiles (150 MHz clk_sys stock):
//! - SAFE (`psram-safe`):       18.75 MHz R/W (clkdiv 4/4)
//! - PRODUCT (default):         37.50 MHz R/W (clkdiv 2/2)
//! - MIXED (`psram-mixed`):     37.50 MHz Read / 75.00 MHz Write (experimental, HW-PENDING)
//! - STRETCH (`psram-stretch`): 75.00 MHz R/W (clkdiv 1/1, experimental, HW-PENDING)
//! - FRAC50 (`psram-frac-50`):  50.00 MHz nominal (research only, Duty non-compliant)
//!
//! RP2350 uses a separate state machine to enforce CE# Low below 3 us at
//! 125–150 MHz clk_sys. The legacy RP2040 backend only sizes unstalled bursts.
//! - Never crosses 1 KiB device page; interrupts ENABLED during all DMA transfers (0 us IRQ mask)

use core::cell::{Cell, RefCell};
use core::sync::atomic::{Ordering, compiler_fence};

use embassy_rp::pac::{
    DMA, IO_BANK0, PADS_BANK0, PIO1, RESETS, SIO,
    dma::{
        regs::CtrlTrig,
        vals::{DataSize, TreqSel},
    },
};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
use littledors_runtime::{
    Loaded,
    extended_memory::{Backend, BackendCaps, BackendStats, ExtendedMemory, Fault},
    resources::{Capability, CompositeDriver, Id},
};
use littledors_sdk::{
    BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, extended_memory as wire, resource::*,
};

use crate::hardware_resources;

#[cfg(littledors_rp2350)]
#[path = "extended_memory_deadline.rs"]
mod deadline;

const CAPACITY: u32 = 8 * 1024 * 1024;
#[cfg(feature = "psram-auto")]
const SCRATCH: u32 = CAPACITY - 4096;
const PAGE: u32 = 1024;
const MIN_SYS_HZ: u32 = 125_000_000;
const SLOTS: usize = 16;
const MAX_TRANSFER: usize = 16 * 1024;
const EPOCH_BUDGET_US: u64 = 1_750_000;
const WATCHDOG_MARGIN_US: u32 = 250_000;
const DMA_TIMEOUT_US: u64 = 2_000;

const DATA: usize = 2;
const CS: usize = 20;
const SCK: usize = 21;
const SM: usize = 0;
const FUNC_SIO: u8 = 5;
const FUNC_PIO1: u8 = 7;

const DMA_CH_A: usize = 7; // Read: TX headers | Write/Fill: CTRL chain
const DMA_CH_B: usize = 8; // Read: RX payload | Write/Fill: DATA payload
const DREQ_PIO1_TX0: u8 = 8 + SM as u8;
const DREQ_PIO1_RX0: u8 = 12 + SM as u8;
const DREQ_PERMANENT: u8 = 0x3f;

const ENTER_QPI: u8 = 0x35;
const EXIT_QPI: u8 = 0xf5;
const RESET_ENABLE: u8 = 0x66;
const RESET: u8 = 0x99;
const READ_ID: u8 = 0x9f;
const FAST_READ_QPI: u8 = 0xeb;
const WRITE_QPI: u8 = 0x38;
const WAIT_BYTES: usize = 3;

#[derive(Clone, Copy)]
struct ClockProfile {
    id: u8,
    r_int: u8,
    w_int: u8,
}

const CLOCK_FRACTION: u8 = if cfg!(all(
    feature = "psram-frac-50",
    not(any(feature = "psram-safe", feature = "psram-stretch", feature = "psram-mixed", feature = "psram-auto"))
)) { 128 } else { 0 };

impl ClockProfile {
    #[cfg(any(littledors_rp2350, feature = "psram-auto"))]
    fn hs_read(self) -> bool {
        self.r_int == 1 && CLOCK_FRACTION == 0
    }
}

#[cfg(feature = "psram-auto")]
static AUTO_PROFILE: ThreadModeMutex<Cell<ClockProfile>> = ThreadModeMutex::new(Cell::new(
    ClockProfile { id: wire::PROFILE_SAFE as u8, r_int: 4, w_int: 4 },
));

#[inline(always)]
fn active_profile() -> ClockProfile {
    #[cfg(feature = "psram-auto")]
    {
        AUTO_PROFILE.borrow().get()
    }
    #[cfg(all(not(feature = "psram-auto"), feature = "psram-safe"))]
    {
        ClockProfile { id: wire::PROFILE_SAFE as u8, r_int: 4, w_int: 4 }
    }
    #[cfg(all(not(feature = "psram-auto"), not(feature = "psram-safe"), feature = "psram-stretch"))]
    {
        ClockProfile { id: wire::PROFILE_STRETCH as u8, r_int: 1, w_int: 1 }
    }
    #[cfg(all(not(feature = "psram-auto"), not(feature = "psram-safe"), not(feature = "psram-stretch"), feature = "psram-mixed"))]
    {
        ClockProfile { id: wire::PROFILE_STRETCH as u8, r_int: 2, w_int: 1 }
    }
    #[cfg(all(
        not(feature = "psram-auto"),
        not(feature = "psram-safe"),
        not(feature = "psram-stretch"),
        not(feature = "psram-mixed"),
        feature = "psram-frac-50"
    ))]
    {
        ClockProfile { id: wire::PROFILE_STRETCH as u8, r_int: 1, w_int: 1 }
    }
    #[cfg(all(
        not(feature = "psram-auto"),
        not(feature = "psram-safe"),
        not(feature = "psram-stretch"),
        not(feature = "psram-mixed"),
        not(feature = "psram-frac-50")
    ))]
    {
        ClockProfile { id: wire::PROFILE_PRODUCT as u8, r_int: 2, w_int: 2 }
    }
}

fn safe_chunk_bytes(clk_sys_hz: u32, div_int: u8, overhead_pio: u32) -> usize {
    #[cfg(littledors_rp2350)]
    let burst_cycles = deadline::burst_sys_cycles(clk_sys_hz);
    #[cfg(not(littledors_rp2350))]
    let burst_cycles = clk_sys_hz / 1_000_000 * 7;
    let max_pio = if CLOCK_FRACTION == 0 {
        burst_cycles >> div_int.trailing_zeros()
    } else {
        burst_cycles * 2 / 3
    };
    (((max_pio.saturating_sub(overhead_pio) / 4) as usize) & !7).clamp(8, 256)
}

fn nominal_sck_hz(clk_sys_hz: u32, div_int: u8) -> u32 {
    if CLOCK_FRACTION == 0 {
        clk_sys_hz >> (div_int.trailing_zeros() + 1)
    } else {
        clk_sys_hz / 3
    }
}

// ---------------------------------------------------------------------------
// PIO1 bidirectional programs. AUTO swaps read programs while the SM is idle.

const READ_ORIGIN: u8 = 0;
#[cfg(all(not(littledors_rp2350), not(feature = "psram-stretch")))]
const READ_PROGRAM: [u16; 12] = [
    0x6820,                            //  0: out x, 32        side CS
    0x6840,                            //  1: out y, 32        side CS
    0xe88f,                            //  2: set pindirs, 15  side CS
    0x6004,                            //  3: out pins, 4      side 0
    0x1040 | (READ_ORIGIN as u16 + 3), //  4: jmp x--, 3       side SCK
    0xf080,                            //  5: set pindirs, 0   side SCK
    0x6068,                            //  6: out null, 8      side 0
    0xb042,                            //  7: nop              side SCK
    0x4004,                            //  8: in pins, 4       side 0
    0x1080 | (READ_ORIGIN as u16 + 8), //  9: jmp y--, 8       side SCK
    0xa242,                            // 10: nop              side 0    [2] tCHD >= 20 ns @ 75 MHz
    0xac42,                            // 11: nop              side CS   [4] tCPH >= 53 ns @ 75 MHz
];
#[cfg(all(not(littledors_rp2350), feature = "psram-stretch"))]
const READ_PROGRAM: [u16; 13] = [
    0x6820,                            //  0: out x, 32        side CS
    0x6840,                            //  1: out y, 32        side CS
    0xe88f,                            //  2: set pindirs, 15  side CS
    0x6004,                            //  3: out pins, 4      side 0
    0x1040 | (READ_ORIGIN as u16 + 3), //  4: jmp x--, 3       side SCK
    0xf080,                            //  5: set pindirs, 0   side SCK
    0x6068,                            //  6: out null, 8      side 0
    0xb042,                            //  7: nop              side SCK
    0xa042,                            //  8: nop              side 0    (phase-shift +6.67 ns for 75 MHz)
    0x5004,                            //  9: in pins, 4       side SCK  (sample at t=13.33 ns after SCK rise)
    0x0080 | (READ_ORIGIN as u16 + 9), // 10: jmp y--, 9       side 0
    0xa242,                            // 11: nop              side 0    [2] tCHD >= 20 ns @ 75 MHz
    0xac42,                            // 12: nop              side CS   [4] tCPH >= 53 ns @ 75 MHz
];
#[cfg(all(not(littledors_rp2350), feature = "psram-auto"))]
const READ_HS_PROGRAM: [u16; 13] = [
    0x6820,                            //  0: out x, 32        side CS
    0x6840,                            //  1: out y, 32        side CS
    0xe88f,                            //  2: set pindirs, 15  side CS
    0x6004,                            //  3: out pins, 4      side 0
    0x1040 | (READ_ORIGIN as u16 + 3), //  4: jmp x--, 3       side SCK
    0xf080,                            //  5: set pindirs, 0   side SCK
    0x6068,                            //  6: out null, 8      side 0
    0xb042,                            //  7: nop              side SCK
    0xa042,                            //  8: nop              side 0
    0x5004,                            //  9: in pins, 4       side SCK
    0x0080 | (READ_ORIGIN as u16 + 9), // 10: jmp y--, 9       side 0
    0xa242,                            // 11: nop              side 0    [2]
    0xac42,                            // 12: nop              side CS   [4]
];
const READ_OVERHEAD_PIO: u32 = if cfg!(any(feature = "psram-stretch", feature = "psram-auto")) { 35 } else { 34 };

#[cfg(littledors_rp2350)]
const WRITE_ORIGIN: u8 = 0;
#[cfg(all(not(littledors_rp2350), not(feature = "psram-auto")))]
const WRITE_ORIGIN: u8 = READ_PROGRAM.len() as u8;
#[cfg(all(not(littledors_rp2350), feature = "psram-auto"))]
const WRITE_ORIGIN: u8 = READ_HS_PROGRAM.len() as u8;
#[cfg(not(littledors_rp2350))]
const WRITE_PROGRAM: [u16; 7] = [
    0x6820,                             // out x, 32       side CS
    0xe88f,                             // set pindirs, 15 side CS
    0x6004,                             // out pins, 4     side 0
    0x1040 | (WRITE_ORIGIN as u16 + 2), // jmp x--, +2     side SCK
    0xa242,                             // nop             side 0    [2] tCHD >= 20 ns @ 75 MHz
    0xed80,                             // set pindirs, 0  side CS   [5] tCPH >= 53 ns @ 75 MHz
    0x6860,                             // out null, 32   side CS (discard partial final word)
];
#[cfg(not(littledors_rp2350))]
const WRITE_ALIGNED_LEN: u8 = 6;
// Include the post-ACK direction change and keep room for the boundary
// between the command and its chained payload DMA descriptor.
const WRITE_OVERHEAD_PIO: u32 = if cfg!(littledors_rp2350) { 24 } else { 19 };

const TOTAL_PIO_INSTRS: usize = 32;

#[inline(always)]
fn read_prog_bounds(p: ClockProfile) -> (u8, u8) {
    #[cfg(littledors_rp2350)]
    {
        deadline::read_profile(p)
    }
    #[cfg(not(littledors_rp2350))]
    {
        #[cfg(feature = "psram-auto")]
        if p.hs_read() {
            return (READ_ORIGIN, READ_HS_PROGRAM.len() as u8);
        }
        let _ = p;
        (READ_ORIGIN, READ_PROGRAM.len() as u8)
    }
}
const MAX_READ_CHUNKS: usize = 36;  // 4 KiB multi-page Read in one DMA pass
const MAX_WRITE_CHUNKS: usize = 36; // 4 KiB multi-page Zero-Copy BSWAP Write/Fill in one DMA chain

#[cfg(not(littledors_rp2350))]
const IDLE_PINS: u16 = 0xe801;
#[cfg(not(littledors_rp2350))]
const IDLE_DIRS: u16 = 0xe883;
#[cfg(littledors_rp2350)]
const RELEASE_DATA: u16 = 0xe080;
#[cfg(not(littledors_rp2350))]
const RELEASE_DATA: u16 = 0xe880;
#[cfg(littledors_rp2350)]
const JUMP_START: u16 = 0;
#[cfg(not(littledors_rp2350))]
const JUMP_START: u16 = 0x0800;

const IDS: &[Id] = &[
    Id(GPIO, 2),
    Id(GPIO, 3),
    Id(GPIO, 4),
    Id(GPIO, 5),
    Id(GPIO, 20),
    Id(GPIO, 21),
    Id(PIO_INSTRUCTIONS, 1),
    #[cfg(littledors_rp2350)]
    Id(littledors_sdk::resource::DMA, DMA_CH_A as u8),
    #[cfg(littledors_rp2350)]
    Id(littledors_sdk::resource::DMA, DMA_CH_B as u8),
    #[cfg(littledors_rp2350)]
    Id(PIO_SM, 5),
    Id(PIO_SM, 4),
];
const CATALOG: [Capability; IDS.len()] = {
    let mut result = [Capability {
        id: Id(0, 0),
        modes: EXCLUSIVE,
        owners: &[hardware_resources::PSRAM_OWNER],
    }; IDS.len()];
    let mut i = 0;
    while i < IDS.len() {
        result[i].id = IDS[i];
        i += 1;
    }
    result
};

const QUIET: Fault = Fault { completed: 0, quiet: true };
const UNCERTAIN: Fault = Fault { completed: 0, quiet: false };

struct PioPsram {
    token: u32,
    claimed: bool,
    clk_sys_hz: u32,
    read_chunk: usize,
    write_chunk: usize,
    stats: BackendStats,
}

enum DmaCompletion {
    Read { destination_end: u32 },
    Write { descriptors_end: u32 },
}

type Manager = ExtendedMemory<PioPsram, SLOTS>;
pub const METADATA_BYTES: u32 = core::mem::size_of::<Option<Manager>>() as u32;
static MEMORY: ThreadModeMutex<RefCell<Option<Manager>>> = ThreadModeMutex::new(RefCell::new(None));
static WATCHDOG_EPOCH: ThreadModeMutex<Cell<u64>> = ThreadModeMutex::new(Cell::new(0));
static DETECTED: ThreadModeMutex<Cell<bool>> = ThreadModeMutex::new(Cell::new(false));
static RAW_CHIP_ID: ThreadModeMutex<Cell<[u8; 3]>> = ThreadModeMutex::new(Cell::new([0; 3]));

#[inline(always)]
fn now() -> u64 {
    Instant::now().as_micros()
}

pub fn watchdog_epoch() {
    WATCHDOG_EPOCH.borrow().set(now());
}

fn budget_spent(epoch: u64) -> bool {
    let ctrl = embassy_rp::pac::WATCHDOG.ctrl().read();
    if !ctrl.enable() {
        return now().wrapping_sub(epoch) >= EPOCH_BUDGET_US;
    }
    let remaining = ctrl.time() >> u32::from(!cfg!(littledors_rp2350));
    remaining < WATCHDOG_MARGIN_US
}

pub fn initialize() {
    let mut state = MEMORY.borrow().borrow_mut();
    if state.is_some() {
        return;
    }
    let backend = PioPsram {
        token: 0,
        claimed: false,
        clk_sys_hz: MIN_SYS_HZ,
        read_chunk: 96,
        write_chunk: 96,
        stats: BackendStats::default(),
    };
    let mut manager = ExtendedMemory::new(backend, CAPACITY).expect("PSRAM capacity");
    DETECTED.borrow().set(manager.start().is_ok());
    *state = Some(manager);
}

#[cfg(feature = "heap-profile")]
pub fn inventory() -> [u32; 10] {
    use core::mem::size_of;
    let state = MEMORY.borrow().borrow();
    let backend = size_of::<PioPsram>() as u32;
    let metadata = size_of::<Option<Manager>>() as u32 - backend;
    let Some(manager) = state.as_ref().filter(|_| DETECTED.borrow().get()) else {
        return [0, 0, 0, 0, 0, metadata, backend, 0, 0, 0];
    };
    let info = manager.info();
    let usage = info.accounting;
    [
        info.capacity,
        usage.allocated,
        usage.free.total,
        usage.free.largest,
        usage.quarantined,
        metadata,
        backend,
        littledors_runtime::extended_memory::STAGING_BYTES as u32,
        usage.allocated - usage.quarantined,
        manager.used_bytes(),
    ]
}

pub fn disable() {
    if let Ok(mut state) = MEMORY.borrow().try_borrow_mut()
        && let Some(manager) = state.as_mut()
    {
        manager.stop();
    }
}

pub fn summarize(summary: &mut littledors_sdk::memory_inventory::Summary) {
    use littledors_sdk::memory_inventory as inventory;
    summary.state = inventory::NOT_DETECTED;
    let state = MEMORY.borrow().borrow();
    let Some(manager) = state.as_ref().filter(|_| DETECTED.borrow().get()) else {
        return;
    };
    let info = manager.info();
    let accounting = info.accounting;
    summary.state = if info.capabilities != 0 {
        inventory::ONLINE
    } else if accounting.quarantined != 0 {
        inventory::ISOLATED
    } else {
        inventory::STOPPED
    };
    summary.capabilities = inventory::TRANSFER | inventory::VOLATILE;
    summary.physical = info.capacity;
    summary.reserved = accounting.allocated;
    summary.live = accounting.allocated - accounting.quarantined;
    summary.free = accounting.free.total;
    summary.largest = accounting.free.largest;
    summary.isolated = accounting.quarantined;
    summary.largest_allocatable = manager.largest_reservable(accounting);
    summary.requested = manager.used_bytes();
}

pub fn inventory_span(isolated: bool, index: usize) -> Option<(u32, u32)> {
    MEMORY
        .borrow()
        .borrow()
        .as_ref()
        .filter(|_| DETECTED.borrow().get())?
        .inventory_span(isolated, index)
}

pub fn retire(image: Loaded, quiet: bool) {
    if let Some(manager) = MEMORY.borrow().borrow_mut().as_mut() {
        manager.retire_owner(image.base, quiet);
    }
}

/// # Safety
/// FFI supervisor dispatch boundary converting `image.allows_buffer`-validated XAP pointers to slices.
pub unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if operation == wire::RAW_ID && input_len == 0 && output_len == 4 {
        if !image.allows_buffer(output.addr(), 4, true) {
            return INVALID;
        }
        let id = RAW_CHIP_ID.borrow().get();
        let state = MEMORY.borrow().borrow();
        let online = u8::from(state.as_ref().is_some_and(ExtendedMemory::is_online));
        // SAFETY: Validated 4-byte writable buffer inside caller XAP SRAM.
        unsafe { core::slice::from_raw_parts_mut(output, 4) }
            .copy_from_slice(&[id[0], id[1], id[2], online]);
        return 4;
    }
    let mut state = MEMORY.borrow().borrow_mut();
    let Some(manager) = state.as_mut().filter(|_| DETECTED.borrow().get()) else {
        return UNSUPPORTED;
    };
    if !manager.is_online()
        && !matches!(operation, wire::INFO | wire::CAPS | wire::STATS | wire::DISCOVER)
    {
        return UNSUPPORTED;
    }
    let (input_len, output_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (input_len != 0
            && output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    let input = if input_len == 0 {
        &[]
    } else {
        // SAFETY: Validated non-null, within caller XAP SRAM, non-overlapping with `output`.
        unsafe { core::slice::from_raw_parts(input, input_len) }
    };
    let output = if output_len == 0 {
        &mut []
    } else {
        // SAFETY: Validated writable within caller XAP SRAM and disjoint from `input`.
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    let span = match operation {
        wire::READ => output.len().saturating_sub(wire::TRANSFER_HEADER),
        wire::WRITE => input.len().saturating_sub(8),
        _ => 0,
    };
    if span > MAX_TRANSFER {
        return NO_RESOURCE;
    }
    manager.dispatch(image.base, operation, input, output)
}

// ---------------------------------------------------------------------------
// Resource Lease composite driver

struct Driver {
    programmed: bool,
    configured: bool,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
        match id {
            Id(GPIO, pin) => {
                let pin = usize::from(pin);
                if pin == CS && cfg!(littledors_rp2350) {
                    SIO.gpio_out(0).value_set().write_value(1 << CS);
                    SIO.gpio_oe(0).value_set().write_value(1 << CS);
                    IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(FUNC_SIO));
                } else {
                    hardware_resources::prepare_psram_gpio(pin);
                }
                PADS_BANK0.gpio(pin).modify(|w| {
                    // PS-F.2: Disable Schmitt input hysteresis on high-speed SIO0-3 to shave ~0.6 ns input delay;
                    // boost SCK drive strength to 12 mA for sharper rising edge (lower t_prop_out).
                    let is_data = (DATA..DATA + 4).contains(&pin);
                    w.set_schmitt(!(is_data && cfg!(any(feature = "psram-stretch", feature = "psram-auto"))));
                    w.set_slewfast(true);
                    w.set_pde(false);
                    #[cfg(littledors_rp2350)]
                    if pin == CS {
                        w.set_ie(true);
                        w.set_od(false);
                        w.set_pue(true);
                        w.set_iso(false);
                    }
                    w.set_drive(if pin == SCK {
                        embassy_rp::pac::pads::vals::Drive::_12M_A
                    } else {
                        embassy_rp::pac::pads::vals::Drive::_8M_A
                    });
                });
                if pin == CS && !cfg!(littledors_rp2350) {
                    SIO.gpio_out(0).value_set().write_value(1 << CS);
                    SIO.gpio_oe(0).value_set().write_value(1 << CS);
                } else if pin == SCK {
                    SIO.gpio_out(0).value_clr().write_value(1 << SCK);
                    SIO.gpio_oe(0).value_set().write_value(1 << SCK);
                }
            }
            Id(PIO_INSTRUCTIONS, 1) => {
                if !RESETS.reset_done().read().pio1() || PIO1.ctrl().read().sm_enable() != 0 {
                    return Err(BUSY);
                }
                #[cfg(littledors_rp2350)]
                PIO1.gpiobase().write_value(Default::default());
                #[cfg(not(littledors_rp2350))]
                {
                    for (i, &op) in READ_PROGRAM.iter().enumerate() {
                        PIO1.instr_mem(i).write(|w| w.set_instr_mem(op));
                    }
                    for (i, &op) in WRITE_PROGRAM.iter().enumerate() {
                        PIO1.instr_mem(WRITE_ORIGIN as usize + i).write(|w| w.set_instr_mem(op));
                    }
                }
                self.programmed = true;
            }
            #[cfg(littledors_rp2350)]
            Id(littledors_sdk::resource::DMA, channel)
                if DMA.ch(channel as usize).ctrl_trig().read().busy() => {
                return Err(BUSY);
            }
            Id(PIO_SM, 4) => {
                configure();
                self.configured = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn quiesce(&mut self, _: u32, id: Id) -> bool {
        match id {
            Id(PIO_SM, 4) if self.configured => quiesce_sm(),
            #[cfg(littledors_rp2350)]
            Id(PIO_SM, 5) if self.configured => {
                deadline::stop();
                select_pio(false);
                true
            }
            _ => true,
        }
    }

    fn release(&mut self, _: u32, id: Id) {
        match id {
            Id(GPIO, pin) => {
                let pin = usize::from(pin);
                if pin == CS && cfg!(littledors_rp2350) {
                    PADS_BANK0.gpio(pin).modify(|w| {
                        w.set_pde(false);
                        w.set_pue(true);
                    });
                    SIO.gpio_oe(0).value_clr().write_value(1 << CS);
                } else {
                    hardware_resources::reset_gpio(pin);
                    if pin == CS {
                        PADS_BANK0.gpio(pin).modify(|w| w.set_pue(true));
                    }
                }
            }
            Id(PIO_INSTRUCTIONS, 1) if self.programmed => {
                for index in 0..TOTAL_PIO_INSTRS {
                    PIO1.instr_mem(index).write(|w| w.set_instr_mem(0));
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// PIO1 & DMA low-level control

#[inline(always)]
fn execute(instr: u16) {
    PIO1.sm(SM).instr().write(|w| w.set_instr(instr));
}

#[inline(always)]
fn enable(enabled: bool) {
    PIO1.ctrl().modify(|w| {
        let old = w.sm_enable();
        w.set_sm_enable((old & !1) | u8::from(enabled));
    });
}

#[inline(never)]
fn set_clkdiv(int: u8, frac: u8) {
    PIO1.sm(SM).clkdiv().write(|w| {
        w.set_int(u16::from(int));
        w.set_frac(frac);
    });
}

#[inline(never)]
fn reset_sm(origin: u8, len: u8) {
    enable(false);
    let sm = PIO1.sm(SM);
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(true));
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(false));
    PIO1.ctrl().modify(|w| {
        w.set_sm_restart(1);
        w.set_clkdiv_restart(1);
    });
    sm.execctrl().modify(|w| {
        w.set_wrap_bottom(origin);
        w.set_wrap_top(origin + len - 1);
    });
    execute(RELEASE_DATA);
    execute(JUMP_START | u16::from(origin));
}

#[inline(never)]
fn configure() {
    let sm = PIO1.sm(SM);
    let p = active_profile();
    enable(false);
    set_clkdiv(p.r_int, CLOCK_FRACTION);
    sm.execctrl().write(|w| {
        w.set_side_en(false);
        w.set_wrap_bottom(READ_ORIGIN);
        w.set_wrap_top(READ_ORIGIN);
    });
    sm.shiftctrl().write(|w| {
        w.set_autopull(true);
        w.set_pull_thresh(0);
        w.set_out_shiftdir(false);
        w.set_autopush(true);
        w.set_push_thresh(8);
        w.set_in_shiftdir(false);
        #[cfg(littledors_rp2350)]
        w.set_in_count(4);
    });
    #[cfg(not(littledors_rp2350))]
    {
        sm.pinctrl().write(|w| {
            w.set_set_base(CS as u8);
            w.set_set_count(2);
            w.set_sideset_base(CS as u8);
            w.set_sideset_count(2);
        });
        execute(IDLE_PINS);
        execute(IDLE_DIRS);
    }
    sm.pinctrl().write(|w| {
        w.set_in_base(DATA as u8);
        w.set_out_base(DATA as u8);
        w.set_out_count(4);
        w.set_set_base(DATA as u8);
        w.set_set_count(4);
        if cfg!(littledors_rp2350) {
            w.set_sideset_base(SCK as u8);
            w.set_sideset_count(1);
        } else {
            w.set_sideset_base(CS as u8);
            w.set_sideset_count(2);
        }
    });
    PIO1.input_sync_bypass().modify(|v| *v |= 0xf << DATA);
    reset_sm(READ_ORIGIN, 1);
    #[cfg(littledors_rp2350)]
    deadline::configure();
}

#[inline(never)]
fn abort_dma_pair() {
    let mask = (1u32 << DMA_CH_A) | (1u32 << DMA_CH_B);
    for ch in [DMA_CH_A, DMA_CH_B] {
        DMA.ch(ch).ctrl_trig().modify(|w| {
            w.set_chain_to(ch as u8);
            w.set_en(false);
        });
    }
    DMA.chan_abort().write_value(embassy_rp::pac::dma::regs::ChanAbort(mask));
    while DMA.chan_abort().read().0 & mask != 0 {}
    while DMA.ch(DMA_CH_A).ctrl_trig().read().busy() || DMA.ch(DMA_CH_B).ctrl_trig().read().busy() {}
}

#[inline(never)]
fn quiesce_sm() -> bool {
    #[cfg(littledors_rp2350)]
    deadline::settle();
    abort_dma_pair();
    reset_sm(READ_ORIGIN, 1);
    PIO1.input_sync_bypass().modify(|v| *v &= !(0xf << DATA));
    let state = PIO1.fstat().read();
    PIO1.ctrl().read().sm_enable() & 1 == 0
        && state.txempty() & 1 != 0
        && state.rxempty() & 1 != 0
        && PIO1.dbg_padoe().read() & (0xf << DATA) == 0
}

// ---------------------------------------------------------------------------
// Fast SPI-mode boot init (CE# low < 5 us for 0x9F Read ID)

#[inline(always)]
#[cfg(not(littledors_rp2350))]
fn data_dirs(mask: u32) {
    SIO.gpio_oe(0).value_clr().write_value(0xf << DATA);
    SIO.gpio_oe(0).value_set().write_value(mask << DATA);
}

/// # Safety
/// Runs from SRAM (`.data.psram_cs_low`) with interrupts masked so XIP misses cannot stretch CE# low.
#[inline(never)]
#[unsafe(link_section = ".data.psram_cs_low")]
#[cfg(not(littledors_rp2350))]
fn spi_command(tx: &[u8], rx: &mut [u8]) {
    cortex_m::interrupt::free(|_| {
        let out_set = SIO.gpio_out(0).value_set();
        let out_clr = SIO.gpio_out(0).value_clr();
        let gpio_in = SIO.gpio_in(0);
        let (mosi, sck, cs_bit) = (1u32 << DATA, 1u32 << SCK, 1u32 << CS);

        data_dirs(0b0001);
        out_clr.write_value(cs_bit);
        for &byte in tx {
            let mut mask = 0x80u8;
            while mask != 0 {
                if byte & mask != 0 { out_set.write_value(mosi); } else { out_clr.write_value(mosi); }
                out_set.write_value(sck);
                out_clr.write_value(sck);
                mask >>= 1;
            }
        }
        out_clr.write_value(mosi);
        for slot in rx.iter_mut() {
            let mut acc = 0u32;
            let mut i = 0u32;
            while i < 8 {
                out_set.write_value(sck);
                acc = (acc << 1) | ((gpio_in.read() >> (DATA + 1)) & 1);
                out_clr.write_value(sck);
                i += 1;
            }
            *slot = acc as u8;
        }
        cortex_m::asm::delay(4);
        out_set.write_value(cs_bit);
        data_dirs(0);
        cortex_m::asm::delay(8);
    });
}

#[inline(never)]
#[unsafe(link_section = ".data.psram_cs_low")]
#[cfg(not(littledors_rp2350))]
fn qpi_command(byte: u8) {
    cortex_m::interrupt::free(|_| {
        let out_set = SIO.gpio_out(0).value_set();
        let out_clr = SIO.gpio_out(0).value_clr();
        data_dirs(0b1111);
        out_clr.write_value(1 << CS);
        cortex_m::asm::nop();
        for nibble in [byte >> 4, byte & 15] {
            out_clr.write_value(0xf << DATA);
            out_set.write_value(u32::from(nibble) << DATA);
            out_set.write_value(1 << SCK);
            cortex_m::asm::nop();
            out_clr.write_value(1 << SCK);
        }
        cortex_m::asm::delay(4);
        out_set.write_value(1 << CS);
        data_dirs(0);
        cortex_m::asm::delay(8);
    });
}

fn identity_ok(id: [u8; 3]) -> bool {
    id[0] == 0x0d && id[1] == 0x5d && (id[2] >> 5 == 2 || id[2] == 0x26)
}

fn select_pio(enabled: bool) {
    let function = if enabled { FUNC_PIO1 } else { FUNC_SIO };
    for pin in (DATA..DATA + 4).chain([CS, SCK]) {
        IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(function));
    }
}

// ---------------------------------------------------------------------------
// Bidirectional PIO + Zero-Copy BSWAP DMA Engine

#[inline(always)]
fn header(command: u8, address: u32) -> u32 {
    u32::from(command) << 24 | (address & 0x00ff_ffff)
}

#[inline(always)]
fn make_ctrl(
    size: DataSize,
    incr_read: bool,
    incr_write: bool,
    bswap: bool,
    chain_to: u8,
    treq: u8,
    ring_write_4: bool,
) -> u32 {
    let mut c = CtrlTrig(0);
    c.set_treq_sel(TreqSel::from(treq));
    c.set_data_size(size);
    c.set_incr_read(incr_read);
    c.set_incr_write(incr_write);
    c.set_bswap(bswap);
    c.set_chain_to(chain_to);
    c.set_irq_quiet(true);
    c.set_high_priority(true);
    if ring_write_4 {
        c.set_ring_sel(true);
        c.set_ring_size(4);
    }
    c.set_en(true);
    c.0
}

#[inline(never)]
fn start_dma(channel: usize, read: u32, write: u32, len: u32, ctrl: u32) {
    let ch = DMA.ch(channel);
    ch.read_addr().write_value(read);
    ch.write_addr().write_value(write);
    #[cfg(littledors_rp2350)]
    ch.trans_count().write(|w| w.set_count(len));
    #[cfg(not(littledors_rp2350))]
    ch.trans_count().write_value(len);
    compiler_fence(Ordering::SeqCst);
    cortex_m::asm::dsb();
    ch.ctrl_trig().write_value(CtrlTrig(ctrl));
}

impl PioPsram {
    #[cold]
    #[inline(never)]
    fn fail_dma(&mut self, origin: u8, len: u8) -> Result<(), ()> {
        self.stats.timeouts = self.stats.timeouts.saturating_add(1);
        self.stats.aborts = self.stats.aborts.saturating_add(1);
        self.stats.errors = self.stats.errors.saturating_add(1);
        #[cfg(littledors_rp2350)]
        deadline::settle();
        #[cfg(not(littledors_rp2350))]
        {
            enable(false);
            execute(RELEASE_DATA);
        }
        abort_dma_pair();
        reset_sm(origin, len);
        Err(())
    }

    fn read_multi(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault> {
        if !self.claimed || output.len() > CAPACITY as usize || offset > CAPACITY - output.len() as u32 {
            return Err(QUIET);
        }
        let p = active_profile();
        if p.r_int != p.w_int {
            set_clkdiv(p.r_int, CLOCK_FRACTION);
        }
        let epoch = WATCHDOG_EPOCH.borrow().get();
        let mut completed = 0usize;
        let mut words = [core::mem::MaybeUninit::<u32>::uninit(); MAX_READ_CHUNKS * 4];
        let chunk_limit = self.read_chunk;

        let rx_ctrl: u32 = make_ctrl(DataSize::SIZE_BYTE, false, true, false, DMA_CH_B as u8, DREQ_PIO1_RX0, false);
        let tx_ctrl: u32 = make_ctrl(DataSize::SIZE_WORD, true, false, false, DMA_CH_A as u8, DREQ_PIO1_TX0, false);

        while completed < output.len() {
            if budget_spent(epoch) {
                return Err(Fault { completed, ..QUIET });
            }
            let (mut count, mut batch_len, mut chunks) = (0usize, 0usize, 0usize);
            while completed + batch_len < output.len() && chunks < MAX_READ_CHUNKS {
                let addr = offset + (completed + batch_len) as u32;
                let in_page = (PAGE - addr % PAGE) as usize;
                let len = (output.len() - completed - batch_len).min(in_page).min(chunk_limit);
                words[count].write((4 + WAIT_BYTES) as u32 * 2 - 1);
                words[count + 1].write(len as u32 * 2 - 1);
                words[count + 2].write(header(FAST_READ_QPI, addr));
                words[count + 3].write(0);
                count += 4;
                batch_len += len;
                chunks += 1;
            }

            let (r_org, r_len) = read_prog_bounds(p);
            reset_sm(r_org, r_len);
            let destination = output[completed..].as_mut_ptr() as u32;
            start_dma(DMA_CH_B, PIO1.rxf(SM).as_ptr() as u32, destination, batch_len as u32, rx_ctrl);
            start_dma(DMA_CH_A, words.as_ptr() as u32, PIO1.txf(SM).as_ptr() as u32, count as u32, tx_ctrl);
            enable(true);

            let begun = now();
            let completion = DmaCompletion::Read { destination_end: destination + batch_len as u32 };
            if self.finish_dma(begun, r_org, r_len, completion).is_err() {
                return Err(Fault { completed, ..UNCERTAIN });
            }
            completed += batch_len;
        }
        Ok(())
    }

    fn run_write_chain(&mut self, descs: &[[u32; 4]], partial_word: bool) -> Result<(), ()> {
        let end_addr = descs.as_ptr_range().end as u32;
        let data_ch_base = DMA.ch(DMA_CH_B).read_addr().as_ptr() as u32;
        let ctrl_word: u32 = make_ctrl(DataSize::SIZE_WORD, true, true, false, DMA_CH_A as u8, DREQ_PERMANENT, true);

        #[cfg(littledors_rp2350)]
        let len = deadline::write_program(partial_word);
        #[cfg(not(littledors_rp2350))]
        let len = if partial_word { WRITE_PROGRAM.len() as u8 } else { WRITE_ALIGNED_LEN };
        reset_sm(WRITE_ORIGIN, len);
        enable(true);
        start_dma(DMA_CH_A, descs.as_ptr() as u32, data_ch_base, 4, ctrl_word);

        let begun = now();
        self.finish_dma(begun, WRITE_ORIGIN, len, DmaCompletion::Write { descriptors_end: end_addr })
    }

    #[inline(never)]
    fn finish_dma(&mut self, begun: u64, origin: u8, len: u8, completion: DmaCompletion) -> Result<(), ()> {
        loop {
            #[cfg(littledors_rp2350)]
            if deadline::faulted() {
                return self.fail_dma(origin, len);
            }
            let a = DMA.ch(DMA_CH_A).ctrl_trig().read();
            let b = DMA.ch(DMA_CH_B).ctrl_trig().read();
            if a.ahb_error() || b.ahb_error() || now().wrapping_sub(begun) > DMA_TIMEOUT_US {
                return self.fail_dma(origin, len);
            }
            if !a.busy() && !b.busy()
                && PIO1.fstat().read().txempty() & (1 << SM) != 0
                && PIO1.sm(SM).addr().read().addr() == origin
                && SIO.gpio_in(0).read() & (1 << CS) != 0
            {
                match completion {
                    DmaCompletion::Write { descriptors_end } => {
                        if DMA.ch(DMA_CH_A).read_addr().read() < descriptors_end {
                            continue;
                        }
                    }
                    DmaCompletion::Read { destination_end } => {
                        // CHAN_ABORT clears the transfer counter on RP2350.
                        // The destination pointer still detects a short Read.
                        if DMA.ch(DMA_CH_B).write_addr().read() != destination_end {
                            return self.fail_dma(origin, len);
                        }
                    }
                }
                #[cfg(littledors_rp2350)]
                {
                    if deadline::faulted() {
                        return self.fail_dma(origin, len);
                    }
                    if !deadline::idle() {
                        continue;
                    }
                }
                break;
            }
        }
        cortex_m::asm::dsb();
        compiler_fence(Ordering::SeqCst);
        reset_sm(origin, len);
        Ok(())
    }

    /// Zero-Copy 32-bit hardware BSWAP DMA Write / Constant-Source Fill (multi-page chain).
    fn write_or_fill(&mut self, offset: u32, input: Option<&[u8]>, total: usize, fill_val: u8) -> Result<(), Fault> {
        if !self.claimed || total > CAPACITY as usize || offset > CAPACITY - total as u32 {
            return Err(QUIET);
        }
        let p = active_profile();
        if p.r_int != p.w_int {
            set_clkdiv(p.w_int, CLOCK_FRACTION);
        }
        let txf = PIO1.txf(SM).as_ptr() as u32;
        let hdr_ctrl: u32 = make_ctrl(DataSize::SIZE_WORD, true, false, false, DMA_CH_A as u8, DREQ_PIO1_TX0, false);
        let bswap_ctrl: u32 = make_ctrl(DataSize::SIZE_WORD, true, false, true, DMA_CH_A as u8, DREQ_PIO1_TX0, false);
        let const_ctrl: u32 = make_ctrl(DataSize::SIZE_WORD, false, false, false, DMA_CH_A as u8, DREQ_PIO1_TX0, false);

        let epoch = WATCHDOG_EPOCH.borrow().get();
        let fill_word = u32::from_ne_bytes([fill_val; 4]);
        let limit = self.write_chunk;
        let mut completed = 0usize;

        while completed < total {
            if budget_spent(epoch) {
                return Err(Fault { completed, ..QUIET });
            }
            if let Some(src) = input && (src[completed..].as_ptr() as usize) & 3 != 0 {
                // Unaligned input pointer: pack one chunk (<= 256 B) into stack BE words.
                let addr = offset + completed as u32;
                let len = (total - completed).min((PAGE - addr % PAGE) as usize).min(limit);
                let mut packed = [0u32; 66];
                packed[0] = (4 + len) as u32 * 2 - 1;
                packed[1] = header(WRITE_QPI, addr);
                let mut w = 2usize;
                for c in src[completed..completed + len].chunks(4) {
                    let mut be = [0u8; 4];
                    be[..c.len()].copy_from_slice(c);
                    packed[w] = u32::from_be_bytes(be);
                    w += 1;
                }
                let descs = [[packed.as_ptr() as u32, txf, w as u32, hdr_ctrl], [0, 0, 0, 0]];
                if self.run_write_chain(&descs, len & 3 != 0).is_err() {
                    return Err(Fault { completed, ..UNCERTAIN });
                }
                completed += len;
                continue;
            }

            let mut headers = [core::mem::MaybeUninit::<[u32; 2]>::uninit(); MAX_WRITE_CHUNKS];
            let mut descs = [core::mem::MaybeUninit::<[u32; 4]>::uninit(); MAX_WRITE_CHUNKS * 2 + 2];
            let mut tail_word = core::mem::MaybeUninit::<u32>::uninit();
            let (mut d, mut chunk_idx, mut batch_len) = (0usize, 0usize, 0usize);

            while completed + batch_len < total && chunk_idx < MAX_WRITE_CHUNKS {
                let addr = offset + (completed + batch_len) as u32;
                let len = (total - completed - batch_len).min((PAGE - addr % PAGE) as usize).min(limit);
                // The partial-word epilogue must never see a prefetched header.
                if len & 3 != 0 && chunk_idx != 0 {
                    break;
                }
                headers[chunk_idx].write([(4 + len) as u32 * 2 - 1, header(WRITE_QPI, addr)]);
                descs[d].write([headers[chunk_idx].as_ptr() as u32, txf, 2, hdr_ctrl]);
                d += 1;

                if let Some(src) = input {
                    let full_words = len / 4;
                    if full_words > 0 {
                        descs[d].write([src[completed + batch_len..].as_ptr() as u32, txf, full_words as u32, bswap_ctrl]);
                        d += 1;
                    }
                    let tail = len & 3;
                    if tail != 0 {
                        let mut be = [0u8; 4];
                        let s = completed + batch_len + full_words * 4;
                        be[..tail].copy_from_slice(&src[s..s + tail]);
                        tail_word.write(u32::from_be_bytes(be));
                        descs[d].write([tail_word.as_ptr() as u32, txf, 1, hdr_ctrl]);
                        d += 1;
                    }
                } else {
                    descs[d].write([(&raw const fill_word) as u32, txf, len.div_ceil(4) as u32, const_ctrl]);
                    d += 1;
                }
                batch_len += len;
                chunk_idx += 1;
                if (len & 3) != 0 {
                    break;
                }
            }
            descs[d].write([0, 0, 0, 0]);
            d += 1;
            // Every increment of d follows initialization of that descriptor.
            // The caller does not expose the suffix or let DMA outlive this frame.
            let submitted = unsafe { core::slice::from_raw_parts(descs.as_ptr().cast(), d) };
            if self.run_write_chain(submitted, batch_len & 3 != 0).is_err() {
                return Err(Fault { completed, ..UNCERTAIN });
            }
            completed += batch_len;
        }
        Ok(())
    }

    #[cfg(feature = "psram-auto")]
    #[inline(never)]
    fn apply_auto_profile(&mut self, sys_hz: u32, p: ClockProfile) {
        #[cfg(not(littledors_rp2350))]
        if active_profile().hs_read() != p.hs_read() {
            let program: &[u16] = if p.hs_read() { &READ_HS_PROGRAM } else { &READ_PROGRAM };
            for (index, &instruction) in program.iter().enumerate() {
                PIO1.instr_mem(index).write(|w| w.set_instr_mem(instruction));
            }
        }
        AUTO_PROFILE.borrow().set(p);
        self.read_chunk = safe_chunk_bytes(sys_hz, p.r_int, READ_OVERHEAD_PIO);
        self.write_chunk = safe_chunk_bytes(sys_hz, p.w_int, WRITE_OVERHEAD_PIO);
        set_clkdiv(p.r_int, CLOCK_FRACTION);
    }

    #[cfg(feature = "psram-auto")]
    #[inline(never)]
    fn verify_auto_pair(&mut self, sys_hz: u32, w_prof: ClockProfile, r_prof: ClockProfile) -> Result<bool, Fault> {
        const OFFSETS: [u32; 3] = [SCRATCH, SCRATCH + 768, SCRATCH + 1920];
        #[repr(align(4))]
        struct Aligned([u8; 512]);
        let mut tx = Aligned([0; 512]);
        let mut rx = [0u8; 512];
        for pattern in [0x01, 0xfe, 0xaa, 0x55, 0] {
            if pattern == 0 {
                for (i, b) in tx.0.iter_mut().enumerate() {
                    *b = (i as u8).wrapping_mul(37) ^ 0xa5;
                }
            } else {
                tx.0.fill(pattern);
            }
            self.apply_auto_profile(sys_hz, w_prof);
            let first = tx.0[0];
            for (index, off) in OFFSETS.into_iter().enumerate() {
                tx.0[0] = first ^ index as u8;
                self.write_or_fill(off, Some(&tx.0), tx.0.len(), 0)?;
            }
            self.apply_auto_profile(sys_hz, r_prof);
            for (index, off) in OFFSETS.into_iter().enumerate() {
                tx.0[0] = first ^ index as u8;
                rx.fill(0x5c);
                self.read_multi(off, &mut rx)?;
                if rx != tx.0 { return Ok(false); }
            }
        }
        Ok(true)
    }

    #[cfg(feature = "psram-auto")]
    #[inline(never)]
    fn qualify_auto_profile(&mut self, sys_hz: u32) -> Result<(), Fault> {
        const SAFE_P: ClockProfile = ClockProfile { id: wire::PROFILE_SAFE as u8, r_int: 4, w_int: 4 };
        const PROD_P: ClockProfile = ClockProfile { id: wire::PROFILE_PRODUCT as u8, r_int: 2, w_int: 2 };
        const MIXED_P: ClockProfile = ClockProfile { id: wire::PROFILE_STRETCH as u8, r_int: 2, w_int: 1 };
        const STRETCH_P: ClockProfile = ClockProfile { id: wire::PROFILE_STRETCH as u8, r_int: 1, w_int: 1 };
        if !self.verify_auto_pair(sys_hz, SAFE_P, SAFE_P)? {
            return Err(QUIET);
        }
        let chosen = if self.verify_auto_pair(sys_hz, PROD_P, SAFE_P)? && self.verify_auto_pair(sys_hz, SAFE_P, PROD_P)? {
            let w75_ok = self.verify_auto_pair(sys_hz, MIXED_P, SAFE_P)?;
            let r75_ok = self.verify_auto_pair(sys_hz, SAFE_P, STRETCH_P)?;
            match (r75_ok, w75_ok) {
                (true, true) => STRETCH_P,
                (false, true) => MIXED_P,
                _ => PROD_P,
            }
        } else {
            SAFE_P
        };
        self.apply_auto_profile(sys_hz, SAFE_P);
        self.write_or_fill(SCRATCH, None, 4096, 0)?;
        self.apply_auto_profile(sys_hz, chosen);
        Ok(())
    }
}

impl Backend for PioPsram {
    fn start(&mut self) -> Result<u32, Fault> {
        let sys_hz = embassy_rp::clocks::clk_sys_freq();
        if !(MIN_SYS_HZ..=150_000_000).contains(&sys_hz) {
            return Err(QUIET);
        }
        let p = active_profile();
        self.clk_sys_hz = sys_hz;
        self.read_chunk = safe_chunk_bytes(sys_hz, p.r_int, READ_OVERHEAD_PIO);
        self.write_chunk = safe_chunk_bytes(sys_hz, p.w_int, WRITE_OVERHEAD_PIO);

        if !self.claimed {
            let mut driver = Driver { programmed: false, configured: false };
            self.token = hardware_resources::acquire_psram(&CATALOG, IDS, &mut driver).map_err(|_| QUIET)?;
            self.claimed = true;
        }
        let start = now();
        while now().wrapping_sub(start) < 200 {
            core::hint::spin_loop();
        }
        #[cfg(littledors_rp2350)]
        let id = {
            select_pio(true);
            deadline::boot_command(EXIT_QPI, true, false)?;
            deadline::boot_command(RESET_ENABLE, false, false)?;
            deadline::boot_command(RESET, false, false)?;
            cortex_m::asm::delay(1_000);
            deadline::boot_command(READ_ID, false, true)?
        };
        #[cfg(not(littledors_rp2350))]
        let id = {
            select_pio(false);
            qpi_command(EXIT_QPI);
            spi_command(&[RESET_ENABLE], &mut []);
            spi_command(&[RESET], &mut []);
            cortex_m::asm::delay(1_000);
            let mut id = [0; 3];
            spi_command(&[READ_ID, 0, 0, 0], &mut id);
            id
        };
        RAW_CHIP_ID.borrow().set(id);
        if !identity_ok(id) {
            return Err(QUIET);
        }
        #[cfg(littledors_rp2350)]
        {
            deadline::boot_command(ENTER_QPI, false, false)?;
            set_clkdiv(p.r_int, CLOCK_FRACTION);
        }
        #[cfg(not(littledors_rp2350))]
        {
            spi_command(&[ENTER_QPI], &mut []);
            select_pio(true);
        }
        #[cfg(feature = "psram-auto")]
        self.qualify_auto_profile(sys_hz)?;
        Ok(CAPACITY)
    }

    fn stop(&mut self) -> bool {
        if self.claimed {
            let mut driver = Driver { programmed: true, configured: true };
            self.claimed = hardware_resources::stop_psram(self.token, &mut driver) != 0;
        }
        !self.claimed
    }

    fn read(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault> {
        let res = self.read_multi(offset, output);
        if res.is_ok() {
            self.stats.reads = self.stats.reads.saturating_add(1);
            self.stats.read_kib = self.stats.read_kib.saturating_add((output.len() as u32).div_ceil(1024));
        }
        res
    }

    fn write(&mut self, offset: u32, input: &[u8]) -> Result<(), Fault> {
        let res = self.write_or_fill(offset, Some(input), input.len(), 0);
        if res.is_ok() {
            self.stats.writes = self.stats.writes.saturating_add(1);
            self.stats.write_kib = self.stats.write_kib.saturating_add((input.len() as u32).div_ceil(1024));
        }
        res
    }

    fn fill(&mut self, offset: u32, bytes: usize, value: u8) -> Result<(), Fault> {
        let res = self.write_or_fill(offset, None, bytes, value);
        if res.is_ok() {
            self.stats.fills = self.stats.fills.saturating_add(1);
            self.stats.write_kib = self.stats.write_kib.saturating_add((bytes as u32).div_ceil(1024));
        }
        res
    }

    fn caps(&self) -> BackendCaps {
        let p = active_profile();
        BackendCaps {
            flags: wire::CAN_READ | wire::CAN_WRITE | wire::CAN_DMA_READ | wire::CAN_DMA_WRITE | wire::CAN_COPY | wire::VOLATILE,
            max_transfer: MAX_TRANSFER as u32,
            min_alignment: 8,
            page_size: PAGE,
            profile: u32::from(p.id),
            sck_hz: nominal_sck_hz(self.clk_sys_hz, p.r_int),
            chunk_bytes: self.read_chunk as u32,
        }
    }

    fn stats(&self) -> BackendStats {
        self.stats
    }
}
