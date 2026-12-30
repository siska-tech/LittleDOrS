use embassy_rp::pac::{IO_BANK0, RESETS, SIO, SPI0, SPI1, spi::Spi};
use embassy_time::Instant;
use littledors_runtime::{
    io_wait,
    resources::{Id, Leases},
};
use littledors_sdk::{
    BUSY, INVALID, IO,
    resource::{GPIO, SPI},
};

pub const MAX_HZ: u32 = 75_000_000;

#[derive(Clone, Copy)]
pub struct Bus {
    unit: u8,
    clock: u8,
    tx: u8,
    rx: u8,
    cs: u8,
}

impl Bus {
    pub fn from_claims<const N: usize>(leases: &Leases<N>, owner: u32, token: u32) -> Option<Self> {
        let mut claims = leases.binding_claims(owner, token);
        let [
            Id(SPI, unit),
            Id(GPIO, clock),
            Id(GPIO, tx),
            Id(GPIO, rx),
            Id(GPIO, cs),
        ] = core::array::from_fn(|_| claims.next().unwrap_or(Id(0, 0)))
        else {
            return None;
        };
        Some(Self {
            unit,
            clock,
            tx,
            rx,
            cs,
        })
    }

    pub(super) fn controller(self) -> Spi {
        if self.unit == 0 { SPI0 } else { SPI1 }
    }

    #[cfg_attr(not(feature = "picocalc"), allow(dead_code))]
    pub(super) fn unit(self) -> u8 {
        self.unit
    }

    /// Achieved SCK from the programmed dividers (0 while held in reset).
    pub fn actual_hz(self) -> u32 {
        if self.in_reset() {
            return 0;
        }
        let controller = self.controller();
        let prescaler = u32::from(controller.cpsr().read().cpsdvsr()).max(2);
        let post = u32::from(controller.cr0().read().scr()) + 1;
        embassy_rp::clocks::clk_peri_freq() / (prescaler * post)
    }

    pub fn initialize(self) {
        super::prepare_gpio(usize::from(self.cs));
        self.select(false);
        SIO.gpio_oe(0).value_set().write_value(1 << self.cs);
        let controller = self.controller();
        controller.imsc().write_value(Default::default());
        controller.dmacr().write_value(Default::default());
        let _ = self.frequency(400_000);
        for pin in [self.clock, self.tx, self.rx] {
            super::prepare_gpio(usize::from(pin));
            IO_BANK0
                .gpio(usize::from(pin))
                .ctrl()
                .write(|w| w.set_funcsel(1));
        }
    }

    /// Requests above 12 MHz exist only for explicitly selected M4.5 display
    /// profiles (25 and 37.5 MHz candidates); the result never exceeds `hz`.
    pub fn frequency(self, hz: u32) -> i32 {
        if !(100_000..=MAX_HZ).contains(&hz) {
            return INVALID;
        }
        if self.in_reset() {
            return IO;
        }
        let divisor = embassy_rp::clocks::clk_peri_freq().div_ceil(hz);
        // Smallest even prescaler for which SCR fits in 8 bits.
        let prescaler = divisor.div_ceil(512).max(1) * 2;
        let post = divisor.div_ceil(prescaler).max(1) - 1;
        let controller = self.controller();
        if controller.sr().read().bsy() {
            return IO;
        }
        controller.cr1().write(|w| w.set_sse(false));
        controller.cpsr().write(|w| w.set_cpsdvsr(prescaler as u8));
        controller.cr0().write(|w| {
            w.set_dss(7);
            w.set_scr(post as u8);
        });
        controller.cr1().write(|w| w.set_sse(true));
        0
    }

    #[cfg(all(feature = "psram-spi", not(littledors_rp2350)))]
    pub fn psram_transaction(self, tx: &[u8], rx: &mut [u8]) -> bool {
        // PL022 has an eight-entry TX and RX FIFO. Queue a complete frame
        // with IRQs masked, holding CE only for the bounded transaction.
        let count = tx.len() + rx.len();
        if count > 8 || self.in_reset() {
            return false;
        }
        critical_section::with(|_| {
            let controller = self.controller();
            let timer = embassy_rp::pac::TIMER.timerawl();
            let start = timer.read();
            let within_deadline = || timer.read().wrapping_sub(start) < 7;
            self.select(true);
            for byte in tx.iter().copied().chain(core::iter::repeat_n(0, rx.len())) {
                controller.dr().write(|w| w.set_data(u16::from(byte)));
            }
            let mut completed = 0;
            while completed < count {
                if controller.sr().read().rne() {
                    let byte = controller.dr().read().data() as u8;
                    if completed >= tx.len() {
                        rx[completed - tx.len()] = byte;
                    }
                    completed += 1;
                } else if !within_deadline() {
                    break;
                }
            }
            while completed == count && controller.sr().read().bsy() && within_deadline() {}
            self.select(false);
            completed == count && !controller.sr().read().bsy() && within_deadline()
        })
    }

    pub fn select(self, active: bool) {
        let register = SIO.gpio_out(0);
        if active {
            register.value_clr().write_value(1 << self.cs);
        } else {
            register.value_set().write_value(1 << self.cs);
        }
    }

    pub fn select_logical(self, active: bool) -> i32 {
        if self.in_reset() {
            let result = self.restore();
            if result != 0 {
                return result;
            }
        }
        self.select(active);
        0
    }

    pub(super) fn in_reset(self) -> bool {
        let reset = RESETS.reset().read();
        if self.unit == 0 {
            reset.spi0()
        } else {
            reset.spi1()
        }
    }

    pub fn exchange(self, send: u8, receive: &mut u8) -> i32 {
        let started = self.begin(send);
        if started != 0 {
            return started;
        }
        let deadline = Instant::now().as_micros() + 100;
        loop {
            let result = self.look(deadline, receive);
            if result != BUSY {
                return result;
            }
        }
    }

    /// Reads `out` with 0xff on MOSI, keeping the FIFOs filled. The 100 us
    /// limit of `exchange` applies to the time since the last byte.
    pub fn receive(self, out: &mut [u8]) -> i32 {
        struct Port(Spi);
        impl io_wait::Fifo for Port {
            const DEPTH: usize = 8;
            #[inline(always)]
            fn ready(&self) -> bool {
                self.0.sr().read().rne()
            }
            #[inline(always)]
            fn pop(&mut self) -> u8 {
                self.0.dr().read().data() as u8
            }
            #[inline(always)]
            fn push(&mut self) {
                self.0.dr().write(|w| w.set_data(0xff));
            }
            #[inline(always)]
            fn now_us(&self) -> u64 {
                Instant::now().as_micros()
            }
        }
        if self.in_reset() {
            return IO;
        }
        let status = self.controller().sr().read();
        if !status.tfe() || status.rne() || status.bsy() {
            return IO;
        }
        if !io_wait::receive(&mut Port(self.controller()), out, 100) {
            // Bytes are still queued. Nothing may use this controller before
            // the fresh initialization that follows a failed card.
            let _ = self.reset();
            return IO;
        }
        // The last byte is in before its clock period ends.
        let deadline = Instant::now().as_micros() + 100;
        loop {
            let idle = || !self.controller().sr().read().bsy();
            let result = if idle() {
                0
            } else {
                io_wait::not_ready(|| Instant::now().as_micros() >= deadline, idle)
            };
            if result != BUSY {
                return result;
            }
        }
    }

    #[cfg(feature = "picocalc")]
    pub fn write(self, bytes: &[u8]) -> i32 {
        if self.in_reset() {
            return IO;
        }
        let controller = self.controller();
        // 300 us without progress, on a clock read before the status: time
        // spent in an interrupt handler is not a stalled controller.
        let mut deadline = Instant::now().as_micros() + 300;
        let mut sent = 0;
        let mut received = 0;
        loop {
            let now = Instant::now().as_micros();
            let status = controller.sr().read();
            if status.rne() {
                let _ = controller.dr().read();
                received += 1;
                deadline = now + 300;
            } else if received == bytes.len() && !status.bsy() {
                return 0;
            } else if sent < bytes.len() && sent < received + 8 && status.tnf() {
                controller
                    .dr()
                    .write(|reg| reg.set_data(u16::from(bytes[sent])));
                sent += 1;
            } else if now >= deadline {
                return IO;
            }
        }
    }

    pub fn begin(self, send: u8) -> i32 {
        if self.in_reset() {
            return IO;
        }
        let controller = self.controller();
        if !controller.sr().read().tnf() {
            return IO;
        }
        controller.dr().write(|w| w.set_data(u16::from(send)));
        0
    }

    #[inline(always)]
    fn received(self) -> bool {
        let status = self.controller().sr().read();
        status.rne() && !status.bsy()
    }

    pub fn poll(self, deadline: u64, receive: &mut u8) -> i32 {
        self.look(deadline, receive)
    }

    /// Inlined into the wait loop of `exchange`, which runs for every byte.
    #[inline(always)]
    fn look(self, deadline: u64, receive: &mut u8) -> i32 {
        let result = if self.received() {
            0
        } else {
            io_wait::not_ready(
                || Instant::now().as_micros() >= deadline,
                || self.received(),
            )
        };
        if result == 0 {
            *receive = self.controller().dr().read().data() as u8;
        }
        result
    }

    pub fn reset(self) -> i32 {
        self.shutdown();
        let set_reset = |asserted| {
            RESETS.reset().modify(|reg| {
                if self.unit == 0 {
                    reg.set_spi0(asserted);
                } else {
                    reg.set_spi1(asserted);
                }
            });
        };
        set_reset(true);
        set_reset(false);
        let deadline = Instant::now().as_micros() + 100;
        loop {
            let ready = RESETS.reset_done().read();
            if if self.unit == 0 {
                ready.spi0()
            } else {
                ready.spi1()
            } {
                return 0;
            }
            if Instant::now().as_micros() >= deadline {
                set_reset(true);
                return IO;
            }
        }
    }

    pub fn restore(self) -> i32 {
        let result = self.reset();
        if result == 0 {
            self.initialize();
        }
        result
    }

    pub fn shutdown(self) {
        self.select(false);
        if !self.in_reset() {
            self.controller().cr1().write(|w| w.set_sse(false));
            for _ in 0..8 {
                if !self.controller().sr().read().rne() {
                    break;
                }
                let _ = self.controller().dr().read();
            }
        }
        for pin in [self.clock, self.tx, self.rx, self.cs] {
            super::reset_gpio(usize::from(pin));
        }
    }
}
