use core::cell::Cell;

use critical_section::Mutex;
use embassy_rp::pac::{I2C0, I2C1, IO_BANK0, PADS_BANK0, RESETS, SIO, i2c};
use embassy_time::Instant;
use littledors_runtime::resources::{Id, Leases};
use littledors_sdk::{BUSY, INVALID, IO, resource};

static NEEDS_IDLE: Mutex<Cell<u8>> = Mutex::new(Cell::new(0));

fn prepare(sda: u8, scl: u8) {
    for pin in [sda, scl].map(usize::from) {
        super::prepare_gpio(pin);
        PADS_BANK0.gpio(pin).modify(|reg| reg.set_schmitt(true));
        IO_BANK0.gpio(pin).ctrl().write(|reg| reg.set_funcsel(3));
    }
}

pub struct Bus {
    unit: u8,
    sda: u8,
    scl: u8,
}

impl Bus {
    pub fn from_claims<const N: usize>(leases: &Leases<N>, owner: u32, token: u32) -> Option<Self> {
        let mut claims = leases.binding_claims(owner, token);
        let Id(resource::I2C, unit) = claims.next()? else {
            return None;
        };
        let Id(resource::GPIO, sda) = claims.next()? else {
            return None;
        };
        let Id(resource::GPIO, scl) = claims.next()? else {
            return None;
        };
        Some(Self { unit, sda, scl })
    }

    fn reset(&self, asserted: bool) {
        RESETS.reset().modify(|reg| {
            if self.unit == 0 {
                reg.set_i2c0(asserted);
            } else {
                reg.set_i2c1(asserted);
            }
        });
    }

    fn isolate(&self) {
        super::reset_gpio(usize::from(self.sda));
        super::reset_gpio(usize::from(self.scl));
        self.reset(true);
    }

    fn recover_lines(&self) -> bool {
        let bit = 1 << self.unit;
        critical_section::with(|cs| {
            let faults = NEEDS_IDLE.borrow(cs);
            if faults.get() & bit == 0 {
                return true;
            }
            // Observe the externally pulled-up lines as inputs. Never clock
            // a potentially active slave or reconnect an unproven controller.
            for pin in [self.sda, self.scl] {
                super::prepare_gpio(usize::from(pin));
            }
            let mask = (1 << self.sda) | (1 << self.scl);
            // Require one Standard-mode bus-free interval before retrying.
            let deadline = Instant::now().as_micros() + 5;
            let idle = loop {
                if SIO.gpio_in(0).read() & mask != mask {
                    break false;
                }
                if Instant::now().as_micros() >= deadline {
                    break true;
                }
            };
            self.isolate();
            if idle {
                faults.set(faults.get() & !bit);
            }
            idle
        })
    }

    pub fn shutdown(&self) -> i32 {
        let reset = RESETS.reset().read();
        let in_reset = if self.unit == 0 {
            reset.i2c0()
        } else {
            reset.i2c1()
        };
        let mut result = 0;
        if !in_reset {
            let controller = self.controller();
            let status = controller.ic_status().read();
            if controller.ic_enable().read().enable() && (status.mst_activity() || !status.tfe()) {
                controller.ic_enable().modify(|reg| reg.set_abort(true));
                let deadline = Instant::now().as_micros() + 100;
                while controller.ic_enable().read().abort()
                    || controller.ic_status().read().mst_activity()
                {
                    if Instant::now().as_micros() >= deadline {
                        critical_section::with(|cs| {
                            let faults = NEEDS_IDLE.borrow(cs);
                            faults.set(faults.get() | (1 << self.unit));
                        });
                        result = IO;
                        break;
                    }
                }
            }
        }
        self.isolate();
        result
    }

    pub fn begin(&self, address: u8, write: &[u8], read: usize, slow: bool) -> i32 {
        if !(0x08..=0x77).contains(&address)
            || write.len() > 8
            || read > 4
            || write.len() + read == 0
        {
            return INVALID;
        }
        if !self.recover_lines() {
            return IO;
        }
        self.isolate();
        self.reset(false);
        let deadline = Instant::now().as_micros() + 100;
        while {
            let ready = RESETS.reset_done().read();
            !(if self.unit == 0 {
                ready.i2c0()
            } else {
                ready.i2c1()
            })
        } {
            if Instant::now().as_micros() >= deadline {
                self.isolate();
                return IO;
            }
        }

        let controller = self.controller();
        controller.ic_enable().write_value(Default::default());
        let _ = controller.ic_clr_intr().read();
        let clock = embassy_rp::clocks::clk_sys_freq();
        let period = clock.div_ceil(if slow { 10_000 } else { 100_000 });
        let low = period * 3 / 5;
        controller.ic_con().write(|reg| {
            reg.set_master_mode(true);
            reg.set_ic_slave_disable(true);
            reg.set_ic_restart_en(true);
            reg.set_speed(if slow {
                i2c::vals::Speed::STANDARD
            } else {
                i2c::vals::Speed::FAST
            });
        });
        controller.ic_intr_mask().write_value(Default::default());
        controller
            .ic_fs_scl_lcnt()
            .write(|reg| reg.set_ic_fs_scl_lcnt(low as u16));
        controller
            .ic_fs_scl_hcnt()
            .write(|reg| reg.set_ic_fs_scl_hcnt((period - low) as u16));
        if slow {
            controller
                .ic_ss_scl_lcnt()
                .write(|reg| reg.set_ic_ss_scl_lcnt(low as u16));
            controller
                .ic_ss_scl_hcnt()
                .write(|reg| reg.set_ic_ss_scl_hcnt((period - low) as u16));
        }
        controller
            .ic_fs_spklen()
            .write(|reg| reg.set_ic_fs_spklen(1));
        controller
            .ic_sda_hold()
            .write(|reg| reg.set_ic_sda_tx_hold((clock / 3_000_000 + 1) as u16));
        controller
            .ic_tar()
            .write(|reg| reg.set_ic_tar(u16::from(address)));
        prepare(self.sda, self.scl);
        controller.ic_enable().write(|reg| reg.set_enable(true));

        // At most twelve commands fit in the sixteen-word hardware TX FIFO.
        for (index, &byte) in write.iter().enumerate() {
            controller.ic_data_cmd().write(|reg| {
                reg.set_dat(byte);
                reg.set_stop(read == 0 && index + 1 == write.len());
            });
        }
        for index in 0..read {
            controller.ic_data_cmd().write(|reg| {
                reg.set_cmd(true);
                reg.set_restart(index == 0 && !write.is_empty());
                reg.set_stop(index + 1 == read);
            });
        }
        0
    }

    fn controller(&self) -> i2c::I2c {
        if self.unit == 0 { I2C0 } else { I2C1 }
    }

    pub fn poll(&self, deadline: u64, read: &mut [u8]) -> i32 {
        let controller = self.controller();
        let status = controller.ic_raw_intr_stat().read();
        if !status.tx_abrt()
            && status.stop_det()
            && !controller.ic_status().read().mst_activity()
            && usize::from(controller.ic_rxflr().read().rxflr()) == read.len()
        {
            for byte in read {
                *byte = controller.ic_data_cmd().read().dat();
            }
            self.isolate();
            0
        } else if status.tx_abrt() || Instant::now().as_micros() >= deadline {
            let _ = self.shutdown();
            IO
        } else {
            BUSY
        }
    }
}
