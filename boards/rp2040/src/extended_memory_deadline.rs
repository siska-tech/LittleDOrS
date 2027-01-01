//! RP2350 PIO1 slave-select supervisor. SM0 owns data/SCK. SM1 alone writes CE#.
use super::*;
use embassy_rp::pac::pio::vals::{ExecctrlStatusN, ExecctrlStatusSel};

const GUARD: usize = 1;
const GUARD_BASE: u8 = 16;
const START: u16 = 4;
const ACK: u16 = 5;
const DONE: u16 = 6;
const FAULT: u16 = 7;
const FLAGS: u8 = 0xf0;
const IRQ: u16 = 0xc000;
const WAIT_IRQ: u16 = 0x20c0;
const HIGH: u16 = 0x1000; // SM0 mandatory 1-bit SCK side-set
const GUARD_CLOCK_LOW: u16 = 0x1000; // SM1 optional 1-bit side-set enable, SCK = 0
const NOP: u16 = 0xa042;
const JUMP_X: u16 = 0x0040;
const JUMP_Y: u16 = 0x0080;
const SET_DIRECTIONS: u16 = 0xe080;
const OUT_X: u16 = 0x6020;
const OUT_Y: u16 = 0x6040;
const OUT_PINS: u16 = 0x6000;
const IN_PINS: u16 = 0x4000;
const OUT_NULL: u16 = 0x6060;
const LOCKED_LOW_CYCLES: u32 = 6;
const POLL_CYCLES: u32 = 3;

fn polls(hz: u32) -> u32 {
    (hz / 1_000_000 * 29 / 10 - LOCKED_LOW_CYCLES) / POLL_CYCLES
}

pub(super) fn burst_sys_cycles(hz: u32) -> u32 {
    polls(hz) * POLL_CYCLES + LOCKED_LOW_CYCLES - 12
}

// Slots 16..30. Once CE# falls, no instruction on the deadline path can stall.
// The only WAIT before a transaction sees CE# high. The fault WAIT stalls
// permanently after raising CE#. SM1 clamps SCK on each of four successive
// cycles before raising CE#, overriding a simultaneous write by SM0.
const GUARD_PROGRAM: [u16; 15] = [
    WAIT_IRQ | START,                    // 16 wait 1 irq START
    0xa026,                              // 17 mov x, isr (preloaded count)
    0xe000,                              // 18 set pins, 0 (CE# low, SCK low)
    IRQ | ACK,                           // 19 irq ACK
    0xa045,                              // 20 mov y, status
    JUMP_Y | 29,                         // 21 jmp y--, normal
    JUMP_X | 20,                         // 22 jmp x--, poll
    NOP | GUARD_CLOCK_LOW,               // 23 clamp SCK low
    NOP | GUARD_CLOCK_LOW,               // 24 clamp SCK low
    NOP | GUARD_CLOCK_LOW,               // 25 clamp SCK low
    IRQ | FAULT | GUARD_CLOCK_LOW,       // 26 latch fault before raising CE#
    0xe001,                              // 27 set pins, 1
    WAIT_IRQ & !0x80 | FAULT,            // 28 wait 0 irq FAULT
    0xe701,                              // 29 set pins, 1 [7]
    IRQ | 0x40 | DONE,                   // 30 irq clear DONE, wrap
];

const READ: [u16; 14] = [
    OUT_X, OUT_Y, IRQ | START, WAIT_IRQ | ACK, SET_DIRECTIONS | 15,
    OUT_PINS | 4, JUMP_X | 5 | HIGH, SET_DIRECTIONS | HIGH,
    OUT_NULL | 8, NOP | HIGH, IN_PINS | 4, JUMP_Y | 10 | HIGH,
    NOP | 0x200, IRQ | DONE,
];

const READ_HS: [u16; 15] = [
    OUT_X, OUT_Y, IRQ | START, WAIT_IRQ | ACK, SET_DIRECTIONS | 15,
    OUT_PINS | 4, JUMP_X | 5 | HIGH, SET_DIRECTIONS | HIGH,
    OUT_NULL | 8, NOP | HIGH, NOP, IN_PINS | 4 | HIGH, JUMP_Y | 11,
    NOP | 0x200, IRQ | DONE,
];

const WRITE_PROGRAM: [u16; 9] = [
    OUT_X, IRQ | START, WAIT_IRQ | ACK, SET_DIRECTIONS | 15,
    OUT_PINS | 4, JUMP_X | 4 | HIGH, NOP | 0x200, IRQ | DONE,
    OUT_NULL,
];

const BOOT_ID: [u16; 14] = [
    OUT_X, 0xe057, IRQ | START, WAIT_IRQ | ACK, SET_DIRECTIONS | 1,
    OUT_PINS | 1, JUMP_X | 5 | HIGH, SET_DIRECTIONS, NOP | HIGH,
    IN_PINS | 1, JUMP_Y | 9 | HIGH, NOP | 0x200, IRQ | DONE, 13,
];

const fn boot_write(width: u16) -> [u16; 10] {
    let dirs = (1 << width) - 1;
    [
        OUT_X, IRQ | START, WAIT_IRQ | ACK, SET_DIRECTIONS | dirs,
        OUT_PINS | width, JUMP_X | 4 | HIGH, SET_DIRECTIONS,
        NOP | 0x200, IRQ | DONE, 9,
    ]
}

const BOOT_SPI: [u16; 10] = boot_write(1);
const BOOT_QPI: [u16; 10] = boot_write(4);

const _: () = assert!(READ_HS.len() <= GUARD_BASE as usize);
static LOADED: ThreadModeMutex<Cell<u8>> = ThreadModeMutex::new(Cell::new(0));

fn load(id: u8, words: &[u16]) {
    if LOADED.borrow().replace(id) == id && id != 0 {
        return;
    }
    debug_assert_eq!(PIO1.ctrl().read().sm_enable() & 1, 0);
    for (index, &word) in words.iter().enumerate() {
        PIO1.instr_mem(index).write(|w| w.set_instr_mem(word));
    }
}

pub(super) fn read_profile(p: ClockProfile) -> (u8, u8) {
    if p.hs_read() {
        load(2, &READ_HS);
        (0, READ_HS.len() as u8)
    } else {
        load(1, &READ);
        (0, READ.len() as u8)
    }
}

pub(super) fn write_program(partial: bool) -> u8 {
    load(3, &WRITE_PROGRAM);
    8 + u8::from(partial)
}

pub(super) fn configure() {
    LOADED.borrow().set(0);
    let sm = PIO1.sm(GUARD);
    // A previously released SM may still contain FIFO data. Configure the
    // counter from exactly one word, never the previous owner's queue.
    PIO1.ctrl().modify(|w| {
        w.set_sm_restart(1 << GUARD);
        w.set_clkdiv_restart(1 << GUARD);
    });
    sm.shiftctrl().write(|w| w.set_fjoin_rx(true));
    sm.shiftctrl().write_value(Default::default());
    for (index, &word) in GUARD_PROGRAM.iter().enumerate() {
        PIO1.instr_mem(GUARD_BASE as usize + index).write(|w| w.set_instr_mem(word));
    }
    sm.clkdiv().write(|w| w.set_int(1));
    sm.execctrl().write(|w| {
        w.set_side_en(true);
        w.set_wrap_bottom(GUARD_BASE);
        w.set_wrap_top(GUARD_BASE + GUARD_PROGRAM.len() as u8 - 1);
        w.set_status_sel(ExecctrlStatusSel::from_bits(2));
        w.set_status_n(ExecctrlStatusN::from_bits(DONE as u8));
    });
    sm.pinctrl().write(|w| {
        w.set_set_base(CS as u8);
        w.set_set_count(2);
        w.set_sideset_base(SCK as u8);
        w.set_sideset_count(2);
    });
    PIO1.txf(GUARD).write_value(polls(embassy_rp::clocks::clk_sys_freq()) - 1);
    // Once enabled, SM1 neither pushes nor pulls. This preload occurs
    // with the SM disabled and CE# still owned and held high by SIO.
    for word in [0xe001, SET_DIRECTIONS | 3, 0x80a0, 0xa0c7, GUARD_BASE as u16] {
        sm.instr().write(|w| w.set_instr(word));
    }
    PIO1.irq().write(|w| w.set_irq(FLAGS));
    PIO1.ctrl().modify(|w| w.set_sm_enable(w.sm_enable() | (1 << GUARD)));
}

#[inline(always)]
pub(super) fn faulted() -> bool {
    PIO1.irq().read().irq() & (1 << FAULT) != 0
}

#[inline(always)]
pub(super) fn idle() -> bool {
    PIO1.sm(GUARD).addr().read().addr() == GUARD_BASE
        && PIO1.irq().read().irq() & (1 << START) == 0
}

pub(super) fn settle() {
    enable(false);
    execute(JUMP_START); // Force SCK low even if SM0 stopped on a high half-cycle.
    // If START was already posted, let the autonomous supervisor time it out.
    // A fault keeps the flag set until teardown or the next initialization.
    while !(idle() || faulted())
        || PIO1.dbg_padout().read() & ((1 << CS) | (1 << SCK)) != 1 << CS
    {}
}

pub(super) fn stop() {
    settle();
    PIO1.ctrl().modify(|w| w.set_sm_enable(w.sm_enable() & !(1 << GUARD)));
    PIO1.irq().write(|w| w.set_irq(FLAGS));
}

// Initial SPI commands also use the supervisor. TX is fully preloaded; 3
// returned bytes fit in the RX FIFO, so no DMA or CPU service is needed.
#[inline(never)]
pub(super) fn boot_command(command: u8, quad: bool, id: bool) -> Result<[u8; 3], Fault> {
    let (program, clocks): (&[u16], u32) = if quad {
        (&BOOT_QPI, 2)
    } else if id {
        (&BOOT_ID, 32)
    } else {
        (&BOOT_SPI, 8)
    };
    let len = program.len();
    load(0, program);
    reset_sm(0, len as u8);
    set_clkdiv(2, 192); // 22.73–27.27 MHz, below the 33 MHz SPI Read ID limit.
    PIO1.sm(SM).pinctrl().modify(|w| w.set_in_base(DATA as u8 + 1));
    PIO1.sm(SM).shiftctrl().modify(|w| w.set_push_thresh(24));
    PIO1.txf(SM).write_value(clocks - 1);
    PIO1.txf(SM).write_value(u32::from(command) << 24);
    enable(true);
    let mut bytes = [0; 3];
    let start = now();
    while !faulted() && now().wrapping_sub(start) <= DMA_TIMEOUT_US {
        if PIO1.sm(SM).addr().read().addr() == len as u8 - 1
            && PIO1.fstat().read().txempty() & 1 != 0 && idle()
        {
            if id {
                if PIO1.fstat().read().rxempty() & 1 != 0 {
                    return Err(UNCERTAIN);
                }
                let word = PIO1.rxf(SM).read().to_be_bytes();
                bytes.copy_from_slice(&word[1..]);
            }
            reset_sm(0, len as u8);
            PIO1.sm(SM).pinctrl().modify(|w| w.set_in_base(DATA as u8));
            PIO1.sm(SM).shiftctrl().modify(|w| w.set_push_thresh(8));
            return Ok(bytes);
        }
    }
    settle();
    Err(UNCERTAIN)
}
