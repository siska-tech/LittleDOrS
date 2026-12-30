use embassy_rp::pac::{IO_BANK0, RESETS, UART1};
use embassy_time::Instant;
use littledors_runtime::resources::{Id, Leases};
use littledors_sdk::{BUSY, INVALID, IO, resource};

pub fn prepare(tx: u8, rx: u8) -> i32 {
    RESETS.reset().modify(|reg| reg.set_uart1(true));
    RESETS.reset().modify(|reg| reg.set_uart1(false));
    let deadline = Instant::now().as_micros() + 100;
    while !RESETS.reset_done().read().uart1() {
        if Instant::now().as_micros() >= deadline {
            RESETS.reset().modify(|reg| reg.set_uart1(true));
            return IO;
        }
    }
    UART1.uartcr().write_value(Default::default());
    let divider = (4 * embassy_rp::clocks::clk_peri_freq() + 57_600) / 115_200;
    UART1
        .uartibrd()
        .write(|reg| reg.set_baud_divint((divider / 64) as u16));
    UART1
        .uartfbrd()
        .write(|reg| reg.set_baud_divfrac((divider % 64) as u8));
    UART1.uartlcr_h().write(|reg| {
        reg.set_wlen(3);
        reg.set_fen(true);
    });
    // Publish the new pin mux only after the RX FIFO is empty. Bound the
    // drain by the RP UART FIFO depth and keep the port isolated on failure.
    for _ in 0..32 {
        if UART1.uartfr().read().rxfe() {
            break;
        }
        let _ = UART1.uartdr().read();
    }
    if !UART1.uartfr().read().rxfe() {
        RESETS.reset().modify(|reg| reg.set_uart1(true));
        return IO;
    }
    UART1.uartrsr().write_value(Default::default());
    UART1.uartcr().write(|reg| {
        reg.set_uarten(true);
        reg.set_txe(true);
        reg.set_rxe(true);
    });
    for pin in [tx, rx].map(usize::from) {
        super::prepare_gpio(pin);
        IO_BANK0.gpio(pin).ctrl().write(|reg| reg.set_funcsel(2));
    }
    0
}

pub struct Port {
    tx: u8,
    rx: u8,
}

impl Port {
    pub fn from_claims<const N: usize>(leases: &Leases<N>, owner: u32, token: u32) -> Option<Self> {
        let mut claims = leases.binding_claims(owner, token);
        let Id(resource::UART, 1) = claims.next()? else {
            return None;
        };
        let Id(resource::GPIO, tx) = claims.next()? else {
            return None;
        };
        let Id(resource::GPIO, rx) = claims.next()? else {
            return None;
        };
        Some(Self { tx, rx })
    }

    pub fn shutdown(&self) {
        super::reset_gpio(usize::from(self.tx));
        super::reset_gpio(usize::from(self.rx));
        RESETS.reset().modify(|reg| reg.set_uart1(true));
    }

    #[cfg(feature = "console-integration")]
    pub fn stop_console(&self) -> bool {
        // A software request or FIFO admission does not prove TX line idle.
        if !RESETS.reset().read().uart1() {
            let flags = UART1.uartfr().read();
            if flags.busy() || !flags.txfe() {
                return false;
            }
            RESETS.reset().modify(|reg| reg.set_uart1(true));
        }
        if RESETS.reset_done().read().uart1() {
            return false;
        }
        super::reset_gpio(usize::from(self.tx));
        super::reset_gpio(usize::from(self.rx));
        true
    }

    pub fn poll(&self, transmit: Option<u8>, deadline: u64, out: &mut [u8]) -> i32 {
        if Instant::now().as_micros() >= deadline {
            return IO;
        }
        let status = UART1.uartfr().read();
        match (transmit, out) {
            (Some(byte), []) if !status.txff() => {
                UART1.uartdr().write(|reg| reg.set_data(byte));
                0
            }
            (None, [byte]) if !status.rxfe() => {
                let data = UART1.uartdr().read();
                if data.oe() || data.fe() || data.pe() || data.be() {
                    UART1.uartrsr().write_value(Default::default());
                    return IO;
                }
                *byte = data.data();
                0
            }
            (Some(_), []) | (None, [_]) => BUSY,
            _ => INVALID,
        }
    }
}
