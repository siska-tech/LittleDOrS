//! Exclusive UART0/GP0/GP1 development lease for XIAO and KAGURA.

pub const ACQUIRE: u32 = 0x0004_0000;
pub const RELEASE: u32 = 0x0004_0001;
pub const CLOCK: u32 = 0x0004_0002;
pub const UART_RX: u32 = 0x0004_0003;
pub const UART_TX: u32 = 0x0004_0004;
pub const BOOT_QUERY: u32 = 0x0004_0005;
pub const REQUEST: u32 = 0x0004_0006;
pub const HD_STEP: u32 = 0x0004_0007;

pub const SERVICE_PERIOD_US: u64 = 50;

#[cfg(not(feature = "kagura-dev"))]
pub fn dispatch(_: u32, _: u32, _: &[u8], _: &mut [u8]) -> i32 {
    littledors_sdk::UNSUPPORTED
}

#[cfg(feature = "kagura-dev")]
pub use hardware::{admit, dispatch, revoke};

#[cfg(not(feature = "kagura-dev"))]
pub fn revoke() {}

#[cfg(feature = "kagura-dev")]
#[path = "xlink_boot.rs"]
mod xlink_boot;
#[cfg(feature = "kagura-dev")]
#[path = "xlink_vfs.rs"]
mod xlink_vfs;

#[cfg(all(feature = "kagura-dev", feature = "pio-usb-host"))]
#[path = "xlink_hd.rs"]
mod xlink_hd;

#[cfg(feature = "kagura-dev")]
mod hardware {
    use core::cell::RefCell;

    use critical_section::Mutex;
    use embassy_rp::{
        Peri,
        gpio::{Input, Pull},
        pac::{IO_BANK0, PADS_BANK0, UART0 as UART},
        peripherals::{PIN_0, PIN_1, UART0},
        uart::{Blocking, Config, UartRx},
    };
    use embassy_time::{Duration, Instant, Timer};
    use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, UNSUPPORTED};
    use littledors_xlink::link::XIAO_FIFO;

    use super::{
        ACQUIRE, BOOT_QUERY, CLOCK, RELEASE, REQUEST, UART_RX, UART_TX, xlink_boot, xlink_vfs,
    };

    const RX_PIN: usize = 1;
    const TX_PIN: usize = 0;
    const QUALIFY_US: u64 = 5_000;
    const ADMISSION_BUDGET_US: u64 = 100_000;

    struct Lease {
        _rx_uart: UartRx<'static, Blocking>,
        _tx_pin: Peri<'static, PIN_0>,
        owner: Option<u32>,
        #[cfg(feature = "pio-usb-host")]
        hd: Option<super::xlink_hd::Bridge>,
    }

    static LEASE: Mutex<RefCell<Option<Lease>>> = Mutex::new(RefCell::new(None));

    /// Emergency recovery discards pending UART output and disables the pad.
    /// The lease cannot be reacquired without a new admission at reboot.
    pub fn revoke() {
        critical_section::with(|cs| {
            if let Some(lease) = LEASE.borrow_ref_mut(cs).take() {
                tx_enable(false);
                purge_input_fifo();
                drop(lease);
            }
        });
        xlink_boot::reset();
        xlink_vfs::end();
    }

    fn tx_enable(enabled: bool) {
        let mode = if enabled {
            embassy_rp::pac::io::vals::Oeover::NORMAL
        } else {
            embassy_rp::pac::io::vals::Oeover::DISABLE
        };
        IO_BANK0.gpio(TX_PIN).ctrl().modify(|w| w.set_oeover(mode));
    }

    /// Keep GP0 high impedance and qualify GP1 before preparing the lease.
    /// The raw GPIO falling-edge latch catches a low pulse between observations.
    pub async fn admit(
        uart: Peri<'static, UART0>,
        tx: Peri<'static, PIN_0>,
        mut rx: Peri<'static, PIN_1>,
    ) -> bool {
        tx_enable(false);
        let start = Instant::now().as_micros();
        let mut high = None;
        let mut qualified = false;
        {
            let pin = Input::new(rx.reborrow(), Pull::Down);
            let raw = IO_BANK0.intr(0);
            while Instant::now().as_micros() - start < ADMISSION_BUDGET_US {
                let now = Instant::now().as_micros();
                if raw.read().edge_low(RX_PIN) || pin.is_low() {
                    raw.write(|w| w.set_edge_low(RX_PIN, true));
                    high = None;
                } else if now - *high.get_or_insert(now) >= QUALIFY_US
                    && !raw.read().edge_low(RX_PIN)
                {
                    qualified = true;
                    break;
                }
                Timer::after(Duration::from_micros(50)).await;
            }
        }
        if !qualified {
            return false;
        }

        // RX-only HAL construction never touches GP0. Keep its output override
        // disabled while selecting UART function 2 and preparing pad state.
        let uart = UartRx::new_blocking(uart, rx, Config::default());
        PADS_BANK0.gpio(TX_PIN).modify(|w| {
            w.set_od(false);
            w.set_ie(true);
            w.set_pue(false);
            w.set_pde(false);
        });
        PADS_BANK0.gpio(RX_PIN).modify(|w| w.set_pde(true));
        IO_BANK0.gpio(TX_PIN).ctrl().modify(|w| w.set_funcsel(2));
        critical_section::with(|cs| {
            LEASE.borrow_ref_mut(cs).replace(Lease {
                _rx_uart: uart,
                _tx_pin: tx,
                owner: None,
                #[cfg(feature = "pio-usb-host")]
                hd: None,
            });
        });
        true
    }

    fn clear_errors() {
        UART.uartrsr().write_value(Default::default());
        UART.uarticr().write(|w| {
            w.set_oeic(true);
            w.set_beic(true);
            w.set_peic(true);
            w.set_feic(true);
        });
    }

    fn rx_fault() -> bool {
        let error = UART.uartris().read();
        error.oeris() || error.beris() || error.peris() || error.feris()
    }

    fn read_byte(output: &mut u8) -> i32 {
        if rx_fault() {
            clear_errors();
            return IO;
        }
        if UART.uartfr().read().rxfe() {
            return 0;
        }
        let data = UART.uartdr().read();
        if data.oe() || data.be() || data.pe() || data.fe() || rx_fault() {
            clear_errors();
            return IO;
        }
        *output = data.data();
        1
    }

    fn purge_input_fifo() {
        for _ in 0..XIAO_FIFO {
            if UART.uartfr().read().rxfe() {
                break;
            }
            let _ = UART.uartdr().read();
        }
        clear_errors();
    }

    /// Input and output are already validated against the active XSV's SRAM.
    /// Only the acquired context can touch registers. No UART interrupts or
    /// DMA may manipulate this UART, preserving ready-check/store ordering.
    pub fn dispatch(context: u32, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
        if context == 0 {
            return INVALID;
        }
        if operation == REQUEST {
            if crate::hardware_resources::input_hd() {
                return UNSUPPORTED;
            }
            let leased = critical_section::with(|cs| {
                LEASE
                    .borrow_ref(cs)
                    .as_ref()
                    .is_some_and(|lease| lease.owner == Some(context))
            });
            if !leased {
                return NO_RESOURCE;
            }
            if input == [2] && output.is_empty() {
                xlink_boot::reset();
                xlink_vfs::invalidate();
                return 0;
            }
            let Ok(output) = output.try_into() else {
                return INVALID;
            };
            return match input {
                [1, 0xb0, request @ ..] => xlink_vfs::dispatch(request, output),
                [0, 0x83 | 0x84, ..] => 0,
                [0, boot @ ..] => xlink_boot::dispatch(boot, output),
                _ => UNSUPPORTED,
            };
        }
        critical_section::with(|cs| {
            let mut lease = LEASE.borrow_ref_mut(cs);
            let Some(lease) = lease.as_mut() else {
                return NO_RESOURCE;
            };
            if operation == ACQUIRE {
                return match (input, output, lease.owner) {
                    ([1, profile], [], None)
                        if *profile == u8::from(crate::hardware_resources::input_hd()) =>
                    {
                        purge_input_fifo();
                        lease.owner = Some(context);
                        if *profile == 0 {
                            xlink_vfs::begin();
                        }
                        #[cfg(feature = "pio-usb-host")]
                        if *profile == 1 {
                            lease.hd = Some(super::xlink_hd::Bridge::new());
                        }
                        tx_enable(true);
                        0
                    }
                    ([1, 0], [], Some(_)) => BUSY,
                    _ => INVALID,
                };
            }
            if lease.owner != Some(context) {
                return NO_RESOURCE;
            }
            #[cfg(feature = "pio-usb-host")]
            if let Some(hd) = lease.hd.as_mut() {
                if operation == super::HD_STEP && input.is_empty() && output.is_empty() {
                    let mut write = |byte| {
                        if UART.uartfr().read().txff() {
                            return false;
                        }
                        UART.uartdr().write(|w| w.set_data(byte));
                        true
                    };
                    let now = Instant::now().as_millis();
                    if crate::usb_host::events(|queue| {
                        hd.step(now, Some(queue), read_byte, &mut write);
                    })
                    .is_none()
                    {
                        hd.step(now, None, read_byte, write);
                    }
                    return 0;
                }
                if operation != RELEASE {
                    return UNSUPPORTED;
                }
            }
            match (operation, input, output) {
                (RELEASE, [], []) => {
                    if UART.uartfr().read().busy() {
                        return BUSY;
                    }
                    tx_enable(false);
                    lease.owner = None;
                    #[cfg(feature = "pio-usb-host")]
                    {
                        lease.hd = None;
                    }
                    purge_input_fifo();
                    xlink_boot::reset();
                    xlink_vfs::end();
                    0
                }
                (CLOCK, [], bytes @ [_, _, _, _, _, _, _, _]) => {
                    bytes.copy_from_slice(&Instant::now().as_micros().to_le_bytes());
                    8
                }
                (UART_RX, [], [byte]) => read_byte(byte),
                (UART_TX, [byte], []) => {
                    if UART.uartfr().read().txff() {
                        return 0;
                    }
                    UART.uartdr().write(|w| w.set_data(*byte));
                    1
                }
                (BOOT_QUERY, [], []) => 0,
                (RELEASE | CLOCK | UART_RX | UART_TX | BOOT_QUERY, _, _) => INVALID,
                _ => UNSUPPORTED,
            }
        })
    }
}
