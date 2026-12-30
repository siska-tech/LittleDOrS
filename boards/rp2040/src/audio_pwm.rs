//! PicoCalc PWM audio backend (RP2040 and RP2350 Arm).
//!
//! Adapted from the KotoOS `koto-pico` PicoCalc audio pattern (a4bf729d, MIT):
//! PWM slice 5 drives GP26 (A, left) and GP27 (B, right); a DMA timer paces one
//! 32-bit compare word per sample into the slice CC register, so sample timing
//! never depends on CPU scheduling. Unlike KotoOS, no Core 1 worker fills the
//! ring: two chained channels play two 1 KiB halves, and DMA_IRQ_1 on Core 0
//! refills the half that just finished from the Audio supervisor. The read
//! ring wraps inside each half, so a late refill repeats a half instead of
//! reading beyond it. An empty Audio ring produces the midpoint (silence).
//!
//! The five members (two pins, the slice, two channels) are one composite
//! lease owned by the Core. Teardown disables the interrupt, breaks the chain,
//! aborts both channels and proves they are idle before any member returns.
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_rp::{
    interrupt::{self, InterruptExt, typelevel},
    pac::{
        self, DMA, IO_BANK0, PADS_BANK0, PWM,
        dma::vals::{DataSize, TreqSel},
    },
};
use littledors_runtime::resources::{CompositeDriver, Id};
use littledors_sdk::{BUSY, resource};

pub const HALF_FRAMES: usize = 256;
const PINS: [usize; 2] = [26, 27];
const SLICE: usize = 5;
const CHANNELS: [usize; 2] = [10, 11];
const MASK: u32 = (1 << CHANNELS[0]) | (1 << CHANNELS[1]);
const PACER: usize = 3;
const TOP: u16 = 250;
const DIVIDER: u8 = 6;
const MIDPOINT: u32 = (TOP as u32 / 2) | ((TOP as u32 / 2) << 16);
const CHUNK: usize = 32;
const IDS: [Id; 5] = [
    Id(resource::GPIO, PINS[0] as u8),
    Id(resource::GPIO, PINS[1] as u8),
    Id(resource::PWM, SLICE as u8),
    Id(resource::DMA, CHANNELS[0] as u8),
    Id(resource::DMA, CHANNELS[1] as u8),
];

#[repr(C, align(1024))]
struct Half([u32; HALF_FRAMES]);

// Read only by the two DMA channels and written only by `open` (before the
// channels start) or `refill` (from the interrupt after its half completed).
// Zero-initialised so it lives in .bss; `open` fills it with the midpoint.
static mut HALVES: [Half; 2] = [Half([0; HALF_FRAMES]), Half([0; HALF_FRAMES])];
static RUNNING: AtomicBool = AtomicBool::new(false);

struct AudioIrq;

impl typelevel::Handler<typelevel::DMA_IRQ_1> for AudioIrq {
    unsafe fn on_interrupt() {
        let status = DMA.ints(1).read() & MASK;
        DMA.ints(1).write_value(status);
        if !RUNNING.load(Ordering::Acquire) {
            return;
        }
        for (half, channel) in CHANNELS.into_iter().enumerate() {
            if status & (1 << channel) != 0 {
                refill(half);
            }
        }
    }
}

embassy_rp::bind_interrupts!(struct Irqs {
    DMA_IRQ_1 => AudioIrq;
});

fn duty(sample: i16) -> u32 {
    let centre = i32::from(TOP / 2);
    let scaled = i32::from(sample) * i32::from(TOP - 2) / (2 * i32::from(i16::MAX));
    (centre + scaled).clamp(1, i32::from(TOP) - 1) as u32
}

fn refill(half: usize) {
    let base = unsafe { (&raw mut HALVES[half].0).cast::<u32>() };
    let mut frames = [[0i16; 2]; CHUNK];
    for start in (0..HALF_FRAMES).step_by(CHUNK) {
        crate::audio_abi::access(|audio| audio.pull(&mut frames));
        for (offset, [left, right]) in frames.iter().enumerate() {
            // The channel that reads this half has completed and is idle.
            unsafe {
                base.add(start + offset)
                    .write_volatile(duty(*left) | (duty(*right) << 16))
            };
        }
    }
}

fn control(index: usize, enable: bool) -> u32 {
    let mut ctrl = pac::dma::regs::CtrlTrig(0);
    ctrl.set_en(enable);
    ctrl.set_data_size(DataSize::SIZE_WORD);
    ctrl.set_incr_read(true);
    ctrl.set_incr_write(false);
    // Wrap reads inside the 1 KiB half.
    ctrl.set_ring_size(10);
    ctrl.set_ring_sel(false);
    ctrl.set_chain_to(if enable {
        CHANNELS[1 - index]
    } else {
        CHANNELS[index]
    } as u8);
    ctrl.set_treq_sel(TreqSel::TIMER3);
    ctrl.0
}

fn set_count(channel: pac::dma::Channel, count: u32) {
    #[cfg(not(littledors_rp2350))]
    channel.trans_count().write_value(count);
    #[cfg(littledors_rp2350)]
    channel.trans_count().write(|w| w.set_count(count));
}

fn busy(channel: usize) -> bool {
    DMA.ch(channel).ctrl_trig().read().busy()
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

struct Driver {
    stopped: bool,
    quiet: bool,
}

impl CompositeDriver for Driver {
    fn prepare(&mut self, _: u32, id: Id) -> Result<(), i32> {
        match id {
            Id(resource::GPIO, pin) => {
                let pin = usize::from(pin);
                PADS_BANK0.gpio(pin).modify(|w| {
                    #[cfg(littledors_rp2350)]
                    w.set_iso(false);
                    w.set_ie(false);
                    w.set_od(false);
                    w.set_pue(false);
                    w.set_pde(false);
                });
                // Function 4 is PWM on both RP2040 and RP2350.
                IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(4));
            }
            Id(resource::PWM, slice) => {
                let slice = PWM.ch(usize::from(slice));
                slice.csr().write_value(Default::default());
                slice.div().write(|w| w.set_int(DIVIDER));
                slice.top().write(|w| w.set_top(TOP));
                slice.cc().write_value(pac::pwm::regs::ChCc(MIDPOINT));
                slice.ctr().write(|w| w.set_ctr(0));
                slice.csr().write(|w| w.set_en(true));
            }
            Id(resource::DMA, channel) if busy(usize::from(channel)) => return Err(BUSY),
            _ => {}
        }
        Ok(())
    }

    fn quiesce(&mut self, _: u32, _: Id) -> bool {
        // The first member stops the whole engine; the rest reuse the result.
        if !self.stopped {
            self.quiet = stop_engine();
            self.stopped = true;
        }
        self.quiet
    }

    fn release(&mut self, _: u32, id: Id) {
        if let Id(resource::GPIO, pin) = id {
            crate::hardware_resources::reset_gpio(usize::from(pin));
        }
    }
}

/// Reserve and start the output. The ring is consumed only while a session
/// plays; otherwise the halves carry silence.
pub fn open() -> Result<u32, i32> {
    let mut driver = Driver {
        stopped: false,
        quiet: false,
    };
    let token = crate::hardware_resources::acquire_audio(&IDS, &mut driver)?;
    let sys = embassy_rp::clocks::clk_sys_freq();
    let rate = crate::audio_abi::RATE;
    let (mut x, mut y) = (rate / gcd(sys, rate), sys / gcd(sys, rate));
    while y > u32::from(u16::MAX) {
        x = (x / 2).max(1);
        y /= 2;
    }
    DMA.timer(PACER).write(|w| {
        w.set_x(x as u16);
        w.set_y(y as u16);
    });
    for (index, channel) in CHANNELS.into_iter().enumerate() {
        // No channel runs yet, so the halves are exclusively Core-owned.
        unsafe { (*(&raw mut HALVES[index])).0.fill(MIDPOINT) };
        let regs = DMA.ch(channel);
        let half = unsafe { &raw const HALVES[index] };
        regs.read_addr().write_value(half.addr() as u32);
        regs.write_addr()
            .write_value(PWM.ch(SLICE).cc().as_ptr().addr() as u32);
        set_count(regs, HALF_FRAMES as u32);
        regs.al1_ctrl().write_value(control(index, true));
    }
    DMA.ints(1).write_value(MASK);
    DMA.inte(1).modify(|bits| *bits |= MASK);
    interrupt::DMA_IRQ_1.set_priority(interrupt::Priority::P3);
    RUNNING.store(true, Ordering::Release);
    unsafe { interrupt::DMA_IRQ_1.enable() };
    DMA.multi_chan_trigger()
        .write_value(pac::dma::regs::MultiChanTrigger(1 << CHANNELS[0]));
    let _ = Irqs;
    Ok(token)
}

/// Quiesce and return the composite lease. False keeps it quarantined.
pub fn close(token: u32) -> bool {
    let mut driver = Driver {
        stopped: false,
        quiet: false,
    };
    crate::hardware_resources::stop_audio(token, &mut driver) == 0
}

/// Recovery path before a watchdog reset: stop the engine, ignore the result.
pub fn emergency_stop() -> bool {
    stop_engine()
}

fn stop_engine() -> bool {
    RUNNING.store(false, Ordering::Release);
    // RP2040-E13: a channel can raise its interrupt after an abort, so the
    // interrupt is disabled first and its status cleared after the abort.
    DMA.inte(1).modify(|bits| *bits &= !MASK);
    interrupt::DMA_IRQ_1.disable();
    for (index, channel) in CHANNELS.into_iter().enumerate() {
        // Disabled and self-chained: neither channel can restart the other.
        DMA.ch(channel)
            .al1_ctrl()
            .write_value(control(index, false));
    }
    DMA.chan_abort()
        .write_value(pac::dma::regs::ChanAbort(MASK));
    let start = embassy_time::Instant::now();
    let mut idle = false;
    while start.elapsed() < embassy_time::Duration::from_millis(2) {
        if DMA.chan_abort().read().0 & MASK == 0 && !busy(CHANNELS[0]) && !busy(CHANNELS[1]) {
            idle = true;
            break;
        }
    }
    DMA.ints(1).write_value(MASK);
    interrupt::DMA_IRQ_1.unpend();
    let slice = PWM.ch(SLICE);
    slice.cc().write_value(pac::pwm::regs::ChCc(MIDPOINT));
    slice.csr().write_value(Default::default());
    idle && !interrupt::DMA_IRQ_1.is_enabled() && !interrupt::DMA_IRQ_1.is_pending()
}
