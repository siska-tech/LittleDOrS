//! Phase 8 M4.6: PicoCalc onboard QPI PSRAM as the EXTENDED memory backend.
//!
//! ClockworkPi Mainboard V2.0: ESP-PSRAM64H (8 MiB), SIO0-3 on GP2-5, CS on
//! GP20, SCK on GP21. SCK is not an SPI pin, so the bus runs on PIO1 SM0. The
//! transfer method follows KotoOS `koto-psram` (MIT OR Apache-2.0, read-only
//! reference a4bf729): idempotent init (QPI exit, ID in SPI mode, QPI enter),
//! QPI fast read 0xEB with six wait cycles, QPI write 0x38, the
//! `PICOCALC_SAFE` dividers (read 4, write 2), MSB-first nibbles sampled on
//! the rising edge, and the bus released while SCK is high after the last
//! wait cycle. Writes are packed four bytes per FIFO word and every
//! transaction ends on PIO with chip select high and a completion word.
//!
//! The device is volatile and reached only through bounded transfers; no
//! pointer, XIP window, DMA or IRQ is exposed or used. Flash XIP and QMI are
//! not touched. All members (six GPIOs, PIO1 instruction memory, PIO1 SM0) are
//! one Resource Lease composite owned by the Core.

use core::cell::{Cell, RefCell};

use embassy_rp::pac::{IO_BANK0, PADS_BANK0, PIO1, RESETS, SIO};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
use littledors_runtime::{
    Loaded,
    extended_memory::{Backend, ExtendedMemory, Fault},
    resources::{Capability, CompositeDriver, Id},
};
use littledors_sdk::{
    BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, extended_memory as wire, resource::*,
};

use crate::hardware_resources;

/// Verified configuration: 8 MiB, cross-checked against the ID density bits.
const CAPACITY: u32 = 8 * 1024 * 1024;
/// Transactions never cross a 1 KiB device page.
const PAGE: u32 = 1024;
/// ESP-PSRAM64H v1.1 Table 10-5: CE# low pulse width tCEM is 8 us maximum;
/// a longer CE# low blocks the device's internal refresh. Chip select time
/// per transaction, PIO cycles (see PROGRAM): a write of n bytes is 33 + 8n
/// at divider 2, a read is 62 + 8n at divider 4. At the lowest supported
/// clk_sys (125 MHz) a 32 B write is 4.62 us and a 16 B read 6.08 us, with
/// interrupts masked and the FIFO preloaded so the state machine does not
/// stall while CS is low.
/// KotoOS `PICOCALC_SAFE` uses 256 B (about 33 / 68 us): experimental only.
const WRITE_CHUNK: usize = 32;
const READ_CHUNK: usize = 16;
const MIN_SYS_HZ: u32 = 125_000_000;
const SLOTS: usize = 16;
const MAX_TRANSFER: usize = 4096;
const EPOCH_BUDGET_US: u64 = 1_750_000;
/// A chunk whose FIFOs have not moved within this many status polls has a
/// stalled state machine: it is stopped (CS high) and reported uncertain. A
/// good chunk needs at most about 130 polls (760 cycles of CS low); interrupts
/// are masked meanwhile, so this also bounds the masked time in the fault
/// case (a poll is about 8 cycles: about 65 us at 125 MHz).
const CHUNK_POLL_LIMIT: u32 = 1024;

const DATA: usize = 2;
const CS: usize = 20;
const SCK: usize = 21;
const SM: usize = 0;
const FUNC_SIO: u8 = 5;
const FUNC_PIO1: u8 = 7;
const READ_DIVIDER: u16 = 4;
const WRITE_DIVIDER: u16 = 2;

const ENTER_QPI: u8 = 0x35;
const EXIT_QPI: u8 = 0xf5;
const RESET_ENABLE: u8 = 0x66;
const RESET: u8 = 0x99;
const READ_ID: u8 = 0x9f;
const FAST_READ_QPI: u8 = 0xeb;
const WRITE_QPI: u8 = 0x38;
/// Six wait cycles of 0xEB, carried as three driven zero bytes (KotoOS).
const WAIT_BYTES: usize = 3;

const IDS: [Id; 8] = [
    Id(GPIO, 2),
    Id(GPIO, 3),
    Id(GPIO, 4),
    Id(GPIO, 5),
    Id(GPIO, 20),
    Id(GPIO, 21),
    Id(PIO_INSTRUCTIONS, 1),
    Id(PIO_SM, 4),
];
/// Board policy: only the Core EXTENDED backend may hold these members.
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

// Mandatory two-bit side-set: bit 0 = CS (GP20), bit 1 = SCK (GP21).
// x = output nibbles - 1, y = input nibbles (0 for a write). Output data is
// autopulled 32 bits MSB first; input is autopushed one byte per RX word.
// The final PUSH is the completion word, written after CS is high.
const PROGRAM: [u16; 15] = [
    0x88a0, //  0: pull block          side CS
    0x6820, //  1: out x, 32           side CS
    0x88a0, //  2: pull block          side CS
    0x6840, //  3: out y, 32           side CS
    0xe88f, //  4: set pindirs, 15     side CS
    0x6104, //  5: out pins, 4         side 0      [1]
    0x1145, //  6: jmp x--, 5          side SCK    [1]
    0x106d, //  7: jmp !y, 13          side SCK
    0x1089, //  8: jmp y--, 9          side SCK    (y = input nibbles - 1)
    0xf180, //  9: set pindirs, 0      side SCK    [1]  release while SCK high
    0xa142, // 10: nop                 side 0      [1]  device drives nibble
    0x5104, // 11: in pins, 4          side SCK    [1]  sample on rising edge
    0x018b, // 12: jmp y--, 11         side 0      [1]
    0xe880, // 13: set pindirs, 0      side CS          deselect, bus released
    0x8820, // 14: push block          side CS          completion word
];
const IDLE_PINS: u16 = 0xe801; // set pins, 1 side CS (exec with set base CS)
const IDLE_DIRS: u16 = 0xe883; // set pindirs, 3 side CS
const RELEASE_DATA: u16 = 0xe880; // set pindirs, 0 side CS
const JUMP_START: u16 = 0x0800; // jmp 0 side CS

const QUIET: Fault = Fault {
    completed: 0,
    quiet: true,
};
const UNCERTAIN: Fault = Fault {
    completed: 0,
    quiet: false,
};

struct PioPsram {
    token: u32,
    claimed: bool,
}

type Manager = ExtendedMemory<PioPsram, SLOTS>;
pub const METADATA_BYTES: u32 = core::mem::size_of::<Option<Manager>>() as u32;
static MEMORY: ThreadModeMutex<RefCell<Option<Manager>>> = ThreadModeMutex::new(RefCell::new(None));
static WATCHDOG_EPOCH: ThreadModeMutex<Cell<u64>> = ThreadModeMutex::new(Cell::new(0));
static DETECTED: ThreadModeMutex<Cell<bool>> = ThreadModeMutex::new(Cell::new(false));

fn now() -> u64 {
    Instant::now().as_micros()
}

pub fn watchdog_epoch() {
    WATCHDOG_EPOCH.borrow().set(now());
}

/// Transfers stop while the hardware watchdog has less than this left.
const WATCHDOG_MARGIN_US: u32 = 250_000;

/// The transfer budget follows the hardware watchdog itself when it runs: a
/// PicoCalc foreground XAP STEP reloads it without the heartbeat epoch, so
/// each STEP gets a fresh window. Before the watchdog starts, the epoch
/// budget applies, as for the SPI backend.
fn budget_spent(epoch: u64) -> bool {
    let ctrl = embassy_rp::pac::WATCHDOG.ctrl().read();
    if !ctrl.enable() {
        return now().wrapping_sub(epoch) >= EPOCH_BUDGET_US;
    }
    // RP2040-E1 decrements the counter twice per microsecond tick.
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

/// Emergency stop before a watchdog reset: no transfer is in flight outside a
/// dispatch, so stopping the state machine leaves chip select high.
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

pub unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let mut state = MEMORY.borrow().borrow_mut();
    let Some(manager) = state.as_mut().filter(|_| DETECTED.borrow().get()) else {
        return UNSUPPORTED;
    };
    if manager.info().capabilities == 0 && operation != wire::INFO {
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
        unsafe { core::slice::from_raw_parts(input, input_len) }
    };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    let span = match (operation, input) {
        (wire::READ, _) => output.len().saturating_sub(wire::TRANSFER_HEADER),
        (wire::WRITE, _) => input.len().saturating_sub(8),
        _ => 0,
    };
    // FILL and the ALLOCATE zeroing are bounded by the watchdog budget only.
    if span > MAX_TRANSFER {
        return NO_RESOURCE;
    }
    manager.dispatch(image.base, operation, input, output)
}

// ---------------------------------------------------------------------------
// Resource Lease members.

struct Driver {
    programmed: bool,
    configured: bool,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
        match id {
            Id(GPIO, pin) => {
                let pin = usize::from(pin);
                hardware_resources::prepare_psram_gpio(pin);
                PADS_BANK0.gpio(pin).modify(|w| {
                    w.set_schmitt(true);
                    w.set_slewfast(true);
                    w.set_drive(embassy_rp::pac::pads::vals::Drive::_8M_A);
                });
                // Deselected with SCK low before any device access.
                if pin == CS {
                    SIO.gpio_out(0).value_set().write_value(1 << CS);
                    SIO.gpio_oe(0).value_set().write_value(1 << CS);
                } else if pin == SCK {
                    SIO.gpio_out(0).value_clr().write_value(1 << SCK);
                    SIO.gpio_oe(0).value_set().write_value(1 << SCK);
                }
            }
            Id(PIO_INSTRUCTIONS, 1) => {
                if !RESETS.reset_done().read().pio1() || PIO1.ctrl().read().sm_enable() & 1 != 0 {
                    return Err(BUSY);
                }
                #[cfg(littledors_rp2350)]
                PIO1.gpiobase().write_value(Default::default());
                for (index, &opcode) in PROGRAM.iter().enumerate() {
                    PIO1.instr_mem(index).write(|w| w.set_instr_mem(opcode));
                }
                self.programmed = true;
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
            Id(PIO_SM, _) if self.configured => quiesce_sm(),
            _ => true,
        }
    }

    fn release(&mut self, _: u32, id: Id) {
        match id {
            Id(GPIO, pin) => {
                let pin = usize::from(pin);
                hardware_resources::reset_gpio(pin);
                // The returned chip select keeps a weak pull-up so a floating
                // line cannot select the device.
                if pin == CS {
                    PADS_BANK0.gpio(pin).modify(|w| w.set_pue(true));
                }
            }
            Id(PIO_INSTRUCTIONS, 1) if self.programmed => {
                for index in 0..PROGRAM.len() {
                    PIO1.instr_mem(index).write(|w| w.set_instr_mem(0));
                }
            }
            _ => {}
        }
    }
}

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

fn set_divider(divider: u16) {
    PIO1.sm(SM).clkdiv().write(|w| {
        w.set_int(divider);
        w.set_frac(0);
    });
}

fn drain_fifos() {
    let sm = PIO1.sm(SM);
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(true));
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(false));
}

/// Stopped state machine at address 0 with empty FIFOs and shift counters.
fn reset_sm() {
    enable(false);
    drain_fifos();
    PIO1.ctrl().modify(|w| {
        w.set_sm_restart(1);
        w.set_clkdiv_restart(1);
    });
    execute(RELEASE_DATA);
    execute(JUMP_START);
}

fn configure() {
    let sm = PIO1.sm(SM);
    enable(false);
    set_divider(WRITE_DIVIDER);
    sm.execctrl().write(|w| {
        w.set_side_en(false);
        w.set_wrap_bottom(0);
        w.set_wrap_top((PROGRAM.len() - 1) as u8);
    });
    sm.shiftctrl().write(|w| {
        w.set_autopull(true);
        w.set_pull_thresh(0); // 32 bits
        w.set_out_shiftdir(false); // MSB first
        w.set_autopush(true);
        w.set_push_thresh(8);
        w.set_in_shiftdir(false);
        #[cfg(littledors_rp2350)]
        w.set_in_count(4);
    });
    // Drive CS high and SCK low as PIO outputs before the pins switch over.
    sm.pinctrl().write(|w| {
        w.set_set_base(CS as u8);
        w.set_set_count(2);
        w.set_sideset_base(CS as u8);
        w.set_sideset_count(2);
    });
    execute(IDLE_PINS);
    execute(IDLE_DIRS);
    sm.pinctrl().write(|w| {
        w.set_in_base(DATA as u8);
        w.set_out_base(DATA as u8);
        w.set_out_count(4);
        w.set_set_base(DATA as u8);
        w.set_set_count(4);
        w.set_sideset_base(CS as u8);
        w.set_sideset_count(2);
    });
    // KotoOS bypasses the input synchronizers on the data pins.
    PIO1.input_sync_bypass()
        .modify(|value| *value |= 0xf << DATA);
    reset_sm();
}

fn quiesce_sm() -> bool {
    reset_sm();
    PIO1.input_sync_bypass()
        .modify(|value| *value &= !(0xf << DATA));
    let state = PIO1.fstat().read();
    PIO1.ctrl().read().sm_enable() & 1 == 0
        && state.txempty() & 1 != 0
        && state.rxempty() & 1 != 0
        && PIO1.dbg_padoe().read() & (0xf << DATA) == 0
}

// ---------------------------------------------------------------------------
// SPI-mode initialization on SIO (pins are SIO until the device is in QPI).

#[inline(always)]
fn pin_level(pin: usize, high: bool) {
    let out = SIO.gpio_out(0);
    if high {
        out.value_set().write_value(1 << pin);
    } else {
        out.value_clr().write_value(1 << pin);
    }
}

fn half_period() {
    // QPI exit only. Each SIO store is at least one 6.7 ns cycle, above
    // tSP / tHD (2 ns); no extra delay keeps CE# low short (tCEM).
    cortex_m::asm::nop();
}

#[inline(always)]
fn data_dirs(mask: u32) {
    SIO.gpio_oe(0).value_clr().write_value(0xf << DATA);
    SIO.gpio_oe(0).value_set().write_value(mask << DATA);
}

/// One SPI-mode command: MOSI is SIO0 (GP2), MISO is SIO1 (GP3). Interrupts
/// are masked while CE# is low, and the code runs from SRAM so that no XIP
/// cache miss can stretch CE# low (tCEM).
#[inline(never)]
#[unsafe(link_section = ".data.psram_cs_low")]
fn spi_command(tx: &[u8], rx: &mut [u8]) {
    cortex_m::interrupt::free(|_| spi_command_masked(tx, rx));
}

#[inline(always)]
fn spi_command_masked(tx: &[u8], rx: &mut [u8]) {
    let out = SIO.gpio_out(0);
    let (mosi, sck, miso) = (1 << DATA, 1 << SCK, 1 << (DATA + 1));
    data_dirs(0b0001);
    pin_level(CS, false);
    // Send, then receive: the device ignores MISO-phase MOSI and does not
    // drive MISO while it receives, so each phase moves only its own pin.
    // SCK stays high for two stores or more (above 0.45 tCLK of 7 ns).
    // Bits are unrolled: the 56-clock Read ID takes about 620 cycles.
    let send = |high: bool| {
        // MOSI one store before the rising edge (tSP 2 ns).
        if high {
            out.value_set().write_value(mosi);
        } else {
            out.value_clr().write_value(mosi);
        }
        out.value_set().write_value(sck);
        cortex_m::asm::nop();
        out.value_clr().write_value(sck);
    };
    for &byte in tx {
        send(byte & 0x80 != 0);
        send(byte & 0x40 != 0);
        send(byte & 0x20 != 0);
        send(byte & 0x10 != 0);
        send(byte & 0x08 != 0);
        send(byte & 0x04 != 0);
        send(byte & 0x02 != 0);
        send(byte & 0x01 != 0);
    }
    out.value_clr().write_value(mosi);
    let receive = |input: u32| {
        // MISO changed on the previous falling edge (tACLK 6 ns).
        out.value_set().write_value(sck);
        cortex_m::asm::nop();
        let bit = (SIO.gpio_in(0).read() & miso) >> (DATA + 1);
        out.value_clr().write_value(sck);
        input << 1 | bit
    };
    for slot in rx.iter_mut() {
        let mut input = receive(0);
        for _ in 0..7 {
            input = receive(input);
        }
        *slot = input as u8;
    }
    // tCHD (20 ns) before CE# rises, tCPH (50 ns) before the next command.
    cortex_m::asm::delay(4);
    pin_level(CS, true);
    data_dirs(0);
    cortex_m::asm::delay(8);
}

/// One QPI-mode command byte (used only to leave QPI if a warm reset left
/// the device there; two clocks are ignored by a device in SPI mode).
fn qpi_command(byte: u8) {
    cortex_m::interrupt::free(|_| qpi_command_masked(byte));
}

fn qpi_command_masked(byte: u8) {
    data_dirs(0b1111);
    pin_level(CS, false);
    half_period();
    for nibble in [byte >> 4, byte & 15] {
        SIO.gpio_out(0).value_clr().write_value(0xf << DATA);
        SIO.gpio_out(0)
            .value_set()
            .write_value(u32::from(nibble) << DATA);
        half_period();
        pin_level(SCK, true);
        half_period();
        pin_level(SCK, false);
    }
    half_period();
    pin_level(CS, true);
    data_dirs(0);
    half_period();
}

/// Same identity test as the M6 APS6404L backend: AP Memory MFID, KGD pass,
/// 64 Mbit density (ESP-PSRAM64H is the same die family).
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
// QPI transactions on PIO1.

/// Bytes after the header, KotoOS order: command, 24-bit address, MSB first.
fn header(command: u8, address: u32) -> u32 {
    u32::from(command) << 24 | (address & 0x00ff_ffff)
}

#[inline(always)]
fn push(word: u32) {
    PIO1.txf(SM).write_value(word);
}

/// Runs one transaction. `write` supplies the payload for 0x38; otherwise
/// `read` receives the payload of 0xEB. Ok means chip select is high again.
fn transaction(address: u32, write: Option<&[u8]>, read: &mut [u8]) -> Result<(), ()> {
    let (command, out_bytes, in_bytes) = match write {
        Some(data) => (WRITE_QPI, 4 + data.len(), 0),
        None => (FAST_READ_QPI, 4 + WAIT_BYTES, read.len()),
    };
    set_divider(if write.is_some() {
        WRITE_DIVIDER
    } else {
        READ_DIVIDER
    });
    PIO1.ctrl().modify(|w| w.set_clkdiv_restart(1));
    // Payload words are built before CS goes low: the masked loop only moves
    // words between memory and the FIFOs.
    let payload = write.unwrap_or(&[]);
    debug_assert!(payload.len() <= WRITE_CHUNK);
    let mut words = [0u32; WRITE_CHUNK / 4];
    for (word, bytes) in words.iter_mut().zip(payload.chunks(4)) {
        let mut be = [0; 4];
        be[..bytes.len()].copy_from_slice(bytes);
        *word = u32::from_be_bytes(be);
    }
    let count = payload.len().div_ceil(4).min(words.len());
    // Preload the 4-word TX FIFO while the state machine is stopped: counts,
    // header and the wait word (read) or first payload word (write). CS goes
    // low only after the header is in the OSR, never waiting on the CPU.
    push(out_bytes as u32 * 2 - 1);
    push(in_bytes as u32 * 2);
    push(header(command, address));
    push(words[0]);
    let rest = &words[count.min(1)..count];
    let result = masked_transfer(rest, read);
    if result.is_err() {
        reset_sm();
        return result;
    }
    enable(false);
    Ok(())
}

/// The CS-low part of a transaction: interrupts masked, code in SRAM (no XIP
/// cache miss while CS is low). Polls of the FIFO status are counted, not
/// timed: past `CHUNK_POLL_LIMIT` the state machine is taken as stalled.
#[inline(never)]
#[unsafe(link_section = ".data.psram_cs_low")]
fn masked_transfer(words: &[u32], read: &mut [u8]) -> Result<(), ()> {
    cortex_m::interrupt::free(|_| masked_transfer_inner(words, read))
}

#[inline(always)]
fn masked_transfer_inner(words: &[u32], read: &mut [u8]) -> Result<(), ()> {
    let mut polls = CHUNK_POLL_LIMIT;
    enable(true);
    for &word in words {
        while PIO1.fstat().read().txfull() & (1 << SM) != 0 {
            polls -= 1;
            if polls == 0 {
                return Err(());
            }
        }
        push(word);
    }
    // `in_bytes` data words, then the completion word (CS already high).
    for index in 0..=read.len() {
        while PIO1.fstat().read().rxempty() & (1 << SM) != 0 {
            polls -= 1;
            if polls == 0 {
                return Err(());
            }
        }
        let word = PIO1.rxf(SM).read();
        if let Some(slot) = read.get_mut(index) {
            *slot = word as u8;
        }
    }
    Ok(())
}

impl PioPsram {
    fn transfer(
        &mut self,
        offset: u32,
        len: usize,
        limit: usize,
        mut chunk: impl FnMut(u32, usize, usize) -> Result<(), ()>,
    ) -> Result<(), Fault> {
        if !self.claimed || len > CAPACITY as usize || offset > CAPACITY - len as u32 {
            return Err(QUIET);
        }
        let epoch = WATCHDOG_EPOCH.borrow().get();
        let mut completed = 0;
        while completed < len {
            if budget_spent(epoch) {
                return Err(Fault { completed, ..QUIET });
            }
            let address = offset + completed as u32;
            let in_page = (PAGE - address % PAGE) as usize;
            let count = (len - completed).min(in_page).min(limit);
            if chunk(address, completed, count).is_err() {
                // The state machine was stopped with CS high, but the bytes of
                // this chunk on the device are uncertain.
                return Err(Fault {
                    completed,
                    ..UNCERTAIN
                });
            }
            completed += count;
        }
        Ok(())
    }
}

impl Backend for PioPsram {
    fn start(&mut self) -> Result<u32, Fault> {
        // The chunk sizes keep CE# within tCEM only at this clock or faster.
        if embassy_rp::clocks::clk_sys_freq() < MIN_SYS_HZ {
            return Err(QUIET);
        }
        if !self.claimed {
            let mut driver = Driver {
                programmed: false,
                configured: false,
            };
            self.token = hardware_resources::acquire_psram(&CATALOG, &IDS, &mut driver)
                .map_err(|_| QUIET)?;
            self.claimed = true;
        }
        select_pio(false);
        // Power-up standby (150 us), then leave QPI, reset and identify.
        let start = now();
        while now() - start < 200 {
            core::hint::spin_loop();
        }
        qpi_command(EXIT_QPI);
        spi_command(&[RESET_ENABLE], &mut []);
        spi_command(&[RESET], &mut []);
        cortex_m::asm::delay(1_000);
        let mut id = [0; 3];
        spi_command(&[READ_ID, 0, 0, 0], &mut id);
        if !identity_ok(id) {
            return Err(QUIET);
        }
        spi_command(&[ENTER_QPI], &mut []);
        // PIO already drives CS high and SCK low; switch the pins over.
        select_pio(true);
        Ok(CAPACITY)
    }

    fn stop(&mut self) -> bool {
        if self.claimed {
            let mut driver = Driver {
                programmed: true,
                configured: true,
            };
            self.claimed = hardware_resources::stop_psram(self.token, &mut driver) != 0;
        }
        !self.claimed
    }

    fn read(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault> {
        self.transfer(offset, output.len(), READ_CHUNK, |address, start, count| {
            transaction(address, None, &mut output[start..start + count])
        })
    }

    fn write(&mut self, offset: u32, input: &[u8]) -> Result<(), Fault> {
        self.transfer(offset, input.len(), WRITE_CHUNK, |address, start, count| {
            transaction(address, Some(&input[start..start + count]), &mut [])
        })
    }
}
