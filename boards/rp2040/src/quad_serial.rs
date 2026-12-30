//! Board-owned quad serial controller. Device register protocols live in XSVs.

use core::cell::RefCell;
use critical_section::Mutex;
use embassy_rp::pac::{DMA as DMA_REGS, IO_BANK0, PADS_BANK0, PIO0, RESETS, SIO};
use embassy_time::Instant;
use littledors_runtime::resources::{Capability, CompositeDriver, Id};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, UNSUPPORTED, quad, resource::*};

const DATA: usize = 2;
const CLK: usize = 6;
const CS: usize = 7;
const SM: usize = 0;
const DMA_CHANNEL: usize = 0;
const IRQ_LINE: u8 = 0;
const CLOCK_HZ: u32 = 5_000_000;
const TRANSFER_US: u64 = 2_000;
const IDS: [Id; 11] = [
    Id(GPIO, 2),
    Id(GPIO, 3),
    Id(GPIO, 4),
    Id(GPIO, 5),
    Id(GPIO, 6),
    Id(GPIO, 7),
    Id(PIO_INSTRUCTIONS, 0),
    Id(PIO_SM, 0),
    Id(DMA, 0),
    Id(IRQ, IRQ_LINE),
    Id(LOGICAL_BUS, 0),
];
const CATALOG: [Capability; IDS.len()] = {
    let mut result = [Capability {
        id: Id(0, 0),
        modes: EXCLUSIVE,
        owners: &[],
    }; IDS.len()];
    let mut i = 0;
    while i < IDS.len() {
        result[i].id = IDS[i];
        i += 1;
    }
    result
};

// Adapted from kagura-hd c20395d software/midnight_terminal/vendor/kagura_host.pio,
// Apache-2.0. The absent BUSY wire is never sampled. Mandatory side-set uses
// SCK. Two half-cycles of six PIO cycles carry two MSB-first nibbles.
const PROGRAM: [u16; 12] = [
    0x80a0, // pull block, SCK low
    0x6061, // discard bit 31
    0x6041, // out y, 1: release bus after this byte
    0x6404, // out pins, 4 [4]
    0x4004, // in pins, 4
    0xb542, // nop side 1 [5]
    0x6404, // out pins, 4 [4]
    0x4004, // in pins, 4
    0xb542, // nop side 1 [5]
    0x0060, // jmp !y to pull
    0xe080, // set pindirs, 0
    0x0000, // jmp to pull
];

#[derive(Clone, Copy)]
struct Active {
    owner: u32,
    token: u32,
    fault: bool,
    prepared: bool,
    /// M4.5 CONFIGURE result. COMPAT keeps the M4.2 timing.
    timing: Timing,
}

/// CONFIGURE flags with the chip-select delays precomputed in CPU cycles, so
/// no transaction pays for a 64-bit division on a core without a divider.
#[derive(Clone, Copy)]
struct Timing {
    flags: u8,
    setup: u32,
    hold: u32,
}

const COMPAT: Timing = Timing {
    flags: 0,
    setup: 0,
    hold: 0,
};

fn cycles(ns: u32) -> u32 {
    (u64::from(embassy_rp::clocks::clk_sys_freq()) * u64::from(ns)).div_ceil(1_000_000_000) as u32
}

static ACTIVE: Mutex<RefCell<Option<Active>>> = Mutex::new(RefCell::new(None));

/// Write-only transactions at least this long use TX DMA when enabled.
const DMA_MIN: usize = 16;
const DMA_MAX: usize = 72;
// One PIO TX word per byte. Written only while DMA_CHANNEL is idle and read
// only by that channel inside one synchronous transaction.
static mut WORDS: [u32; DMA_MAX] = [0; DMA_MAX];

fn now() -> u64 {
    Instant::now().as_micros()
}

fn delay() {
    let until = now() + 1;
    while now() < until {
        core::hint::spin_loop();
    }
}

/// Chip-select setup, hold and idle. Compatibility: about 1 us each.
/// FAST_SELECT: the KAGURA-HD reference host's 250/40/250 ns.
fn pause(timing: Timing, hold: bool) {
    if timing.flags & quad::FAST_SELECT == 0 {
        delay();
    } else {
        cortex_m::asm::delay(if hold { timing.hold } else { timing.setup });
    }
}

/// PIO divider (8.8 fixed point) for 12 PIO cycles per SCK period.
fn divider(hz: u32) -> u32 {
    ((u64::from(embassy_rp::clocks::clk_sys_freq()) << 8).div_ceil(u64::from(hz) * 12)).max(256)
        as u32
}

fn achieved(div: u32) -> u32 {
    ((u64::from(embassy_rp::clocks::clk_sys_freq()) << 8) / (u64::from(div) * 12)) as u32
}

fn set_divider(div: u32) {
    PIO0.sm(SM).clkdiv().write(|w| {
        w.set_int((div >> 8) as u16);
        w.set_frac(div as u8);
    });
}

fn set_cs(inactive: bool) {
    let out = SIO.gpio_out(0);
    if inactive {
        out.value_set().write_value(1 << CS);
    } else {
        out.value_clr().write_value(1 << CS);
    }
}

fn execute(instr: u16) {
    PIO0.sm(SM).instr().write(|w| w.set_instr(instr));
}

fn enable(enabled: bool) {
    PIO0.ctrl().modify(|w| {
        let old = w.sm_enable();
        w.set_sm_enable((old & !1) | u8::from(enabled));
    });
}

fn data_out(enabled: bool) {
    execute(0xe080 | if enabled { 15 } else { 0 });
}

fn quiesce_sm() -> bool {
    enable(false);
    let sm = PIO0.sm(SM);
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(true));
    sm.shiftctrl().modify(|w| w.set_fjoin_rx(false));
    PIO0.ctrl().modify(|w| w.set_sm_restart(1));
    execute(0); // jump to pull, SCK low
    delay();
    set_cs(true);
    delay();
    data_out(false);
    let state = PIO0.fstat().read();
    PIO0.ctrl().read().sm_enable() & 1 == 0
        && state.txempty() & 1 != 0
        && state.rxempty() & 1 != 0
        && PIO0.dbg_padoe().read() & (15 << DATA) == 0
}

fn configure() {
    let sm = PIO0.sm(SM);
    set_divider(divider(CLOCK_HZ));
    sm.execctrl().write(|w| {
        w.set_wrap_bottom(0);
        w.set_wrap_top((PROGRAM.len() - 1) as u8);
    });
    sm.shiftctrl().write(|w| {
        w.set_autopush(true);
        w.set_push_thresh(8);
        #[cfg(littledors_rp2350)]
        w.set_in_count(4);
    });
    sm.pinctrl().write(|w| {
        w.set_in_base(DATA as u8);
        w.set_out_base(DATA as u8);
        w.set_out_count(4);
        w.set_set_base(CLK as u8);
        w.set_set_count(1);
        w.set_sideset_base(CLK as u8);
        w.set_sideset_count(1);
    });
    execute(0xe081); // set SCK direction to output with SCK low
    sm.pinctrl().modify(|w| {
        w.set_set_base(DATA as u8);
        w.set_set_count(4);
    });
    execute(0);
}

struct Driver {
    pio_programmed: bool,
    sm_configured: bool,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
        match id {
            Id(GPIO, pin) => {
                let pin = usize::from(pin);
                super::prepare_gpio(pin);
                let pads = PADS_BANK0.gpio(pin);
                pads.modify(|w| {
                    w.set_schmitt(pin < CLK);
                    w.set_slewfast(false);
                    w.set_drive(embassy_rp::pac::pads::vals::Drive::_2M_A);
                });
                if pin == CS {
                    set_cs(true);
                    SIO.gpio_oe(0).value_set().write_value(1 << CS);
                }
            }
            Id(PIO_INSTRUCTIONS, 0) => {
                if !RESETS.reset_done().read().pio0() || PIO0.ctrl().read().sm_enable() != 0 {
                    return Err(BUSY);
                }
                #[cfg(littledors_rp2350)]
                PIO0.gpiobase().write_value(Default::default());
                for (index, &opcode) in PROGRAM.iter().enumerate() {
                    PIO0.instr_mem(index).write(|w| w.set_instr_mem(opcode));
                }
                self.pio_programmed = true;
            }
            Id(PIO_SM, 0) => {
                configure();
                self.sm_configured = true;
            }
            Id(DMA, _) if !dma_quiet() => return Err(BUSY),
            Id(IRQ, _) if !irq_quiet() => return Err(BUSY),
            Id(LOGICAL_BUS, 0) => {
                for pin in DATA..=CLK {
                    IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(6));
                }
                delay();
            }
            _ => {}
        }
        Ok(())
    }

    fn quiesce(&mut self, _: u32, id: Id) -> bool {
        match id {
            Id(IRQ, _) => irq_quiet(),
            Id(DMA, _) => dma_quiet(),
            Id(PIO_SM, _) if self.sm_configured => quiesce_sm(),
            _ => true,
        }
    }

    fn release(&mut self, _: u32, id: Id) {
        if let Id(GPIO, pin) = id {
            super::reset_gpio(usize::from(pin));
        }
        if id == Id(PIO_INSTRUCTIONS, 0) && self.pio_programmed {
            for index in 0..PROGRAM.len() {
                PIO0.instr_mem(index).write(|w| w.set_instr_mem(0));
            }
        }
    }
}

fn irq_quiet() -> bool {
    !cortex_m::peripheral::NVIC::is_enabled(embassy_rp::pac::Interrupt::PIO0_IRQ_0)
        && !cortex_m::peripheral::NVIC::is_pending(embassy_rp::pac::Interrupt::PIO0_IRQ_0)
}

fn dma_quiet() -> bool {
    !DMA_REGS.ch(DMA_CHANNEL).ctrl_trig().read().busy()
}

pub(super) unsafe fn dispatch(
    image: littledors_runtime::Loaded,
    owner: u32,
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
) -> i32 {
    let input_limit = if op == quad::BATCH {
        8 + quad::BATCH_BYTES
    } else {
        72
    };
    if !(2..=input_limit).contains(&input_len)
        || output_len > 256
        || !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    // The active service exclusively owns both verified buffers.
    let input = unsafe { core::slice::from_raw_parts(input, input_len) };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    if input[..2] != quad::VERSION {
        return UNSUPPORTED;
    }
    match (op, &input[2..], output) {
        (quad::ACQUIRE, b"QUAD0", out) if out.len() == 4 => critical_section::with(|cs| {
            let mut active = ACTIVE.borrow_ref_mut(cs);
            if active.is_some() {
                return BUSY;
            }
            if super::dma_io::quarantined(cs, DMA_CHANNEL as u8) {
                return BUSY;
            }
            let mut leases = super::LEASES.borrow_ref_mut(cs);
            let mut driver = Driver {
                pio_programmed: false,
                sm_configured: false,
            };
            match leases.acquire_composite(&CATALOG, owner, &IDS, &mut driver) {
                Ok(token) => {
                    *active = Some(Active {
                        owner,
                        token,
                        fault: false,
                        prepared: true,
                        timing: COMPAT,
                    });
                    out.copy_from_slice(&token.to_le_bytes());
                    0
                }
                Err(error) => error,
            }
        }),
        (quad::CLOCK, [], out) if out.len() == 4 => {
            out.copy_from_slice(&((now() / 1_000) as u32).to_le_bytes());
            0
        }
        (quad::RELEASE, [a, b, c, d], []) => {
            let token = u32::from_le_bytes([*a, *b, *c, *d]);
            critical_section::with(|cs| {
                let mut active = ACTIVE.borrow_ref_mut(cs);
                let Some(state) = active.filter(|s| s.owner == owner && s.token == token) else {
                    return INVALID;
                };
                let mut driver = Driver {
                    pio_programmed: state.prepared,
                    sm_configured: state.prepared,
                };
                let mut leases = super::LEASES.borrow_ref_mut(cs);
                let result = leases.stop_composite(owner, token, &mut driver);
                if result == 0 {
                    *active = None;
                }
                result
            })
        }
        (quad::EXCHANGE, [a, b, c, d, dummy, tx @ ..], rx)
            if !tx.is_empty()
                && ((rx.is_empty() && *dummy == 0) || (!rx.is_empty() && *dummy <= 1)) =>
        {
            // Same shape as M4.4 so the unconfigured path costs what it did.
            let token = u32::from_le_bytes([*a, *b, *c, *d]);
            let mut timing = COMPAT;
            let allowed = critical_section::with(|cs| {
                let Some(state) = ACTIVE
                    .borrow_ref(cs)
                    .filter(|s| s.owner == owner && s.token == token && !s.fault)
                else {
                    return false;
                };
                timing = state.timing;
                super::LEASES
                    .borrow_ref(cs)
                    .composite_claims(owner, token)
                    .next()
                    .is_some()
            });
            if !allowed {
                return NO_RESOURCE;
            }
            let result = if timing.flags == 0 {
                exchange(tx, usize::from(*dummy), rx)
            } else {
                transaction(timing, tx, usize::from(*dummy), rx)
            };
            if result != 0 {
                latch(result);
            }
            result
        }
        (quad::CONFIGURE, [a, b, c, d, h0, h1, h2, h3, flags], out)
            if out.len() == 4 && *flags & !(quad::FAST_SELECT | quad::TX_DMA) == 0 =>
        {
            let token = u32::from_le_bytes([*a, *b, *c, *d]);
            let hz = u32::from_le_bytes([*h0, *h1, *h2, *h3]);
            if !(quad::MIN_HZ..=quad::MAX_HZ).contains(&hz) {
                return INVALID;
            }
            if authorized(owner, token).is_none() {
                return NO_RESOURCE;
            }
            // Between transactions the SM is stalled at PULL with CS high.
            let div = divider(hz);
            enable(false);
            set_divider(div);
            PIO0.ctrl().modify(|w| w.set_clkdiv_restart(1));
            critical_section::with(|cs| {
                if let Some(state) = ACTIVE.borrow_ref_mut(cs).as_mut() {
                    state.timing = Timing {
                        flags: *flags,
                        setup: cycles(250),
                        hold: cycles(40),
                    };
                }
            });
            out.copy_from_slice(&achieved(div).to_le_bytes());
            0
        }
        (quad::BATCH, [a, b, c, d, read, dummy, records @ ..], rx)
            if usize::from(*read) == rx.len()
                && *dummy <= u8::from(*read != 0)
                && !records.is_empty() =>
        {
            let token = u32::from_le_bytes([*a, *b, *c, *d]);
            // Validate the whole batch before the first chip select.
            let mut rest = records;
            let mut count = 0;
            while let [len, tail @ ..] = rest {
                let len = usize::from(*len);
                if len == 0 || len > tail.len() {
                    return INVALID;
                }
                rest = &tail[len..];
                count += 1;
            }
            let Some(timing) = authorized(owner, token) else {
                return NO_RESOURCE;
            };
            let mut rest = records;
            let mut index = 0;
            while let [len, tail @ ..] = rest {
                let (tx, next) = tail.split_at(usize::from(*len));
                index += 1;
                let result = if index == count && !rx.is_empty() {
                    transaction(timing, tx, usize::from(*dummy), rx)
                } else {
                    transaction(timing, tx, 0, &mut [])
                };
                if result != 0 {
                    return latch(result);
                }
                rest = next;
            }
            0
        }
        _ => INVALID,
    }
}

/// The active, unfaulted owner of `token`, with its CONFIGURE timing.
fn authorized(owner: u32, token: u32) -> Option<Timing> {
    critical_section::with(|cs| {
        let state = ACTIVE
            .borrow_ref(cs)
            .filter(|s| s.owner == owner && s.token == token && !s.fault)?;
        super::LEASES
            .borrow_ref(cs)
            .composite_claims(owner, token)
            .next()
            .map(|_| state.timing)
    })
}

/// An uncertain transaction is never retried: latch the controller fault.
fn latch(result: i32) -> i32 {
    if result != 0 {
        critical_section::with(|cs| {
            if let Some(state) = ACTIVE.borrow_ref_mut(cs).as_mut() {
                state.fault = true;
            }
        });
    }
    result
}

fn transaction(timing: Timing, tx: &[u8], dummy: usize, rx: &mut [u8]) -> i32 {
    if timing.flags == 0 {
        // Unconfigured: the M4.2/M4.4 transaction, byte for byte and loop for loop.
        exchange(tx, dummy, rx)
    } else if timing.flags & quad::TX_DMA != 0
        && rx.is_empty()
        && (DMA_MIN..=DMA_MAX).contains(&tx.len())
    {
        write_dma(timing, tx)
    } else {
        exchange_fast(timing, tx, dummy, rx)
    }
}

fn dma_abort() {
    let channel = DMA_REGS.ch(DMA_CHANNEL);
    let mut ctrl = embassy_rp::pac::dma::regs::CtrlTrig(0);
    ctrl.set_chain_to(DMA_CHANNEL as u8);
    channel.al1_ctrl().write_value(ctrl.0);
    DMA_REGS
        .chan_abort()
        .write_value(embassy_rp::pac::dma::regs::ChanAbort(1 << DMA_CHANNEL));
    let until = now() + 2_000;
    while (DMA_REGS.chan_abort().read().0 & (1 << DMA_CHANNEL) != 0 || !dma_quiet())
        && now() < until
    {}
}

/// Write-only transaction with TX DMA. The SM still autopushes every byte;
/// the CPU only drains and counts RX, so completion is detected exactly as in
/// the polled path (all bytes shifted, then TX empty with the SM at PULL).
fn write_dma(timing: Timing, tx: &[u8]) -> i32 {
    use embassy_rp::pac::dma::vals::{DataSize, TreqSel};
    let deadline = now() + TRANSFER_US;
    let words = (&raw mut WORDS).cast::<u32>();
    for (index, &byte) in tx.iter().enumerate() {
        unsafe { words.add(index).write_volatile(u32::from(byte) << 22) };
    }
    let channel = DMA_REGS.ch(DMA_CHANNEL);
    channel.ctrl_trig().write(|w| {
        w.set_read_error(true);
        w.set_write_error(true);
    });
    channel.read_addr().write_value(words.addr() as u32);
    channel
        .write_addr()
        .write_value(PIO0.txf(SM).as_ptr().addr() as u32);
    #[cfg(not(littledors_rp2350))]
    channel.trans_count().write_value(tx.len() as u32);
    #[cfg(littledors_rp2350)]
    channel
        .trans_count()
        .write(|w| w.set_count(tx.len() as u32));
    enable(false);
    data_out(true);
    enable(true);
    set_cs(false);
    pause(timing, false);
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
    cortex_m::asm::dmb();
    channel.ctrl_trig().write(|w| {
        w.set_chain_to(DMA_CHANNEL as u8);
        w.set_treq_sel(TreqSel::PIO0_TX0);
        w.set_data_size(DataSize::SIZE_WORD);
        w.set_incr_read(true);
        w.set_incr_write(false);
        w.set_irq_quiet(true);
        w.set_en(true);
    });
    let mut received = 0;
    let mut checks = 0u32;
    while received < tx.len() {
        if PIO0.fstat().read().rxempty() & 1 == 0 {
            let _ = PIO0.rxf(SM).read();
            received += 1;
        }
        checks = checks.wrapping_add(1);
        if checks & 31 == 0 && now() >= deadline {
            dma_abort();
            quiesce_sm();
            return IO;
        }
    }
    while PIO0.fstat().read().txempty() & 1 == 0 || PIO0.sm(SM).addr().read().addr() != 0 {
        if now() >= deadline {
            dma_abort();
            quiesce_sm();
            return IO;
        }
    }
    let status = channel.ctrl_trig().read();
    if status.busy() || status.ahb_error() {
        dma_abort();
        quiesce_sm();
        return IO;
    }
    pause(timing, true);
    set_cs(true);
    pause(timing, false);
    0
}

fn exchange_fast(timing: Timing, tx: &[u8], dummy: usize, rx: &mut [u8]) -> i32 {
    let deadline = now() + TRANSFER_US;
    enable(false);
    data_out(true);
    enable(true);
    set_cs(false);
    pause(timing, false);
    let head = tx.len() + dummy;
    let count = head + rx.len();
    let mut sent = 0;
    let mut received = 0;
    let mut checks = 0u32;
    while received < count {
        let state = PIO0.fstat().read();
        if sent < count && state.txfull() & 1 == 0 {
            let byte = tx.get(sent).copied().unwrap_or(0);
            let turnaround = !rx.is_empty() && sent + 1 == tx.len();
            PIO0.txf(SM)
                .write_value((u32::from(byte) << 22) | (u32::from(turnaround) << 30));
            sent += 1;
        }
        if state.rxempty() & 1 == 0 {
            let byte = PIO0.rxf(SM).read() as u8;
            if received >= head {
                rx[received - head] = byte;
            }
            received += 1;
        }
        // The timer is read every 32 passes (well inside 2 ms).
        checks = checks.wrapping_add(1);
        if checks & 31 == 0 && now() >= deadline {
            quiesce_sm();
            return IO;
        }
    }
    while PIO0.fstat().read().txempty() & 1 == 0 || PIO0.sm(SM).addr().read().addr() != 0 {
        if now() >= deadline {
            quiesce_sm();
            return IO;
        }
    }
    pause(timing, true);
    set_cs(true);
    pause(timing, false);
    0
}

/// The M4.2/M4.4 compatibility transaction, unchanged: about 1 us chip-select
/// setup, hold and idle, and a timer check on every pass. Kept out of line so
/// its byte loop compiles as in M4.4 (inlined, the RP2040 loop ran ~14%
/// slower in the CPU model).
#[inline(never)]
fn exchange(tx: &[u8], dummy: usize, rx: &mut [u8]) -> i32 {
    let deadline = now() + TRANSFER_US;
    enable(false);
    data_out(true);
    enable(true);
    set_cs(false);
    delay();
    let head = tx.len() + dummy;
    let count = head + rx.len();
    let mut sent = 0;
    let mut received = 0;
    while received < count {
        let state = PIO0.fstat().read();
        if sent < count && state.txfull() & 1 == 0 {
            let byte = tx.get(sent).copied().unwrap_or(0);
            let turnaround = !rx.is_empty() && sent + 1 == tx.len();
            PIO0.txf(SM)
                .write_value((u32::from(byte) << 22) | (u32::from(turnaround) << 30));
            sent += 1;
        }
        if state.rxempty() & 1 == 0 {
            let byte = PIO0.rxf(SM).read() as u8;
            if received >= head {
                rx[received - head] = byte;
            }
            received += 1;
        }
        if now() >= deadline {
            quiesce_sm();
            return IO;
        }
    }
    while PIO0.fstat().read().txempty() & 1 == 0 || PIO0.sm(SM).addr().read().addr() != 0 {
        if now() >= deadline {
            quiesce_sm();
            return IO;
        }
    }
    delay();
    set_cs(true);
    delay();
    0
}
