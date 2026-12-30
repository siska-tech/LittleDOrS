use embassy_time::{Duration, Instant, Timer};
use littledors_runtime::terminal::{Router, Transfer};
use littledors_sdk::{BUSY, terminal as wire};

use crate::{Cdc, PACKET_SIZE, hardware_resources};

pub(crate) const OWNER: u32 = u32::MAX - 1;
const CDC: u32 = 1;
const UART: u32 = 2;

pub struct Route {
    router: Router,
    id: u32,
    generation: u32,
    uart: Option<u32>,
}

impl Route {
    pub const fn new() -> Self {
        Self {
            router: Router::new(),
            id: CDC,
            generation: 0,
            uart: None,
        }
    }

    pub fn connect(&mut self) -> bool {
        let _ = self.router.set_online(
            UART,
            self.uart.is_none() && hardware_resources::console_uart_configured(),
        );
        self.router.set_online(CDC, true).is_ok() && self.select(CDC)
    }

    fn select(&mut self, id: u32) -> bool {
        let Ok(reply) = self
            .router
            .dispatch(OWNER, &wire::request(wire::SELECT, id, 0, 0))
        else {
            return false;
        };
        self.generation = u32::from_le_bytes(reply[..4].try_into().unwrap());
        self.id = id;
        true
    }

    pub fn switch_uart(&mut self) -> bool {
        if self.id != CDC || self.uart.is_some() || !cdc_in_idle() {
            return false;
        }
        let Ok(token) = hardware_resources::acquire_console_uart(OWNER) else {
            return false;
        };
        // The prior UART session is always quiescent when uart is None.
        if !self.select(UART) {
            if !hardware_resources::stop_console_uart(OWNER, token) {
                self.uart = Some(token);
                let _ = self.router.set_online(UART, false);
            }
            return false;
        }
        self.uart = Some(token);
        true
    }

    pub fn describe(&mut self, output: &mut impl core::fmt::Write) {
        for (id, name) in [(CDC, "CDC"), (UART, "UART")] {
            if let Ok(info) = self
                .router
                .dispatch(OWNER, &wire::request(wire::DESCRIBE, id, 0, 0))
            {
                let capabilities = u32::from_le_bytes(info[4..8].try_into().unwrap());
                let state = u32::from_le_bytes(info[8..12].try_into().unwrap());
                let selected = if self.id == id { " selected" } else { "" };
                let _ = writeln!(
                    output,
                    "{name} capabilities={capabilities:04X} state={state}{selected}\r"
                );
            }
        }
    }

    pub fn on_cdc(&self) -> bool {
        self.id == CDC
    }

    /// Called only after the old USB epoch has ended and its future was dropped.
    pub fn disconnect(&mut self) {
        let _ = self.router.set_online(CDC, false);
        self.router.retire(OWNER);
        if let Some(session) = self.router.stopping(CDC) {
            let usb = embassy_rp::pac::USB_DPRAM;
            let tx_enabled = usb.ep_in_control(1).read().enable();
            let rx_enabled = usb.ep_out_control(1).read().enable();
            let quiet = if tx_enabled && rx_enabled {
                // A new configuration has already reset both buffer controls.
                cdc_in_idle()
            } else {
                !tx_enabled && !rx_enabled
            };
            self.router.acknowledge_stop(CDC, session, quiet);
        }
    }

    pub async fn stop_uart(&mut self) {
        if self.id != UART {
            return;
        }
        self.router.retire(OWNER);
        if let Some(session) = self.router.stopping(UART) {
            let deadline = Instant::now() + Duration::from_millis(20);
            let quiet = loop {
                if self
                    .uart
                    .is_some_and(|token| hardware_resources::stop_console_uart(OWNER, token))
                {
                    self.uart = None;
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                Timer::after_micros(100).await;
            };
            self.router.acknowledge_stop(UART, session, quiet);
        }
    }

    fn start(&mut self, input: Option<&[u8]>) -> Option<(Transfer, [u8; PACKET_SIZE])> {
        let mut request = [0; wire::RESPONSE_BYTES];
        let bytes = input.unwrap_or(&[]);
        let (operation, limit) = if input.is_some() {
            (wire::WRITE, bytes.len())
        } else {
            (wire::READ, PACKET_SIZE)
        };
        request[..wire::HEADER].copy_from_slice(&wire::request(
            operation,
            self.id,
            self.generation,
            limit as u32,
        ));
        request[wire::HEADER..wire::HEADER + bytes.len()].copy_from_slice(bytes);
        self.router
            .dispatch(OWNER, &request[..wire::HEADER + bytes.len()])
            .ok()?;
        let (transfer, _, _, bytes) = self.router.start(self.id)?;
        Some((transfer, bytes))
    }

    fn finish(
        &mut self,
        transfer: Transfer,
        count: usize,
        input: &[u8],
    ) -> Option<[u8; wire::RESPONSE_BYTES]> {
        if !self.router.complete(transfer, count, input) {
            return None;
        }
        self.router
            .dispatch(
                OWNER,
                &wire::request(wire::POLL, self.id, self.generation, transfer.ticket),
            )
            .ok()
    }

    // The caller can race CDC against an independently sourced key. Keep the
    // Router untouched while that read is pending so dropping it leaves no slot.
    pub fn receive(&mut self, packet: &mut [u8]) -> Option<()> {
        if !packet.is_empty() {
            let (transfer, _) = self.start(None)?;
            let response = self.finish(transfer, packet.len(), packet)?;
            packet.copy_from_slice(&response[wire::HEADER..wire::HEADER + packet.len()]);
        }
        Some(())
    }

    pub async fn read_uart(&mut self, packet: &mut [u8]) -> Option<usize> {
        let token = self.uart?;
        let mut byte = [0];
        if !uart_byte(token, None, &mut byte).await {
            return None;
        }
        // A timer may cancel this read. Reserve the Router slot only after a
        // byte arrives, so cancellation never leaves a transfer outstanding.
        let (transfer, _) = self.start(None)?;
        let response = self.finish(transfer, 1, &byte)?;
        packet[0] = response[wire::HEADER];
        Some(1)
    }

    pub async fn write(&mut self, cdc: &mut Cdc<'_>, bytes: &[u8]) -> bool {
        let mut remaining = bytes;
        while !remaining.is_empty() {
            let take = remaining.len().min(PACKET_SIZE);
            let Some((transfer, packet)) = self.start(Some(&remaining[..take])) else {
                return false;
            };
            let length = if self.on_cdc() {
                if !cdc_write(cdc, &packet[..take]).await {
                    return false;
                }
                take
            } else {
                let Some(token) = self.uart else { return false };
                if !uart_byte(token, Some(packet[0]), &mut []).await {
                    return false;
                }
                1
            };
            if self.finish(transfer, length, &[]).is_none() {
                return false;
            }
            remaining = &remaining[length..];
        }
        !self.on_cdc() || !bytes.len().is_multiple_of(PACKET_SIZE) || cdc_write(cdc, &[]).await
    }
}

async fn cdc_write(cdc: &mut Cdc<'_>, bytes: &[u8]) -> bool {
    let write = cdc.write_packet(bytes);
    #[cfg(feature = "picocalc")]
    return embassy_time::with_timeout(Duration::from_millis(50), write)
        .await
        .is_ok_and(|result| result.is_ok());
    #[cfg(not(feature = "picocalc"))]
    write.await.is_ok()
}

fn cdc_in_idle() -> bool {
    // Both the standard and bridge CDC plans use IN endpoint 2.
    !embassy_rp::pac::USB_DPRAM
        .ep_in_buffer_control(2)
        .read()
        .available(0)
}

async fn uart_byte(token: u32, transmit: Option<u8>, output: &mut [u8]) -> bool {
    let deadline = if transmit.is_some() {
        (Instant::now() + Duration::from_millis(100)).as_micros()
    } else {
        u64::MAX
    };
    loop {
        match hardware_resources::poll_console_uart(OWNER, token, transmit, deadline, output) {
            0 => return true,
            BUSY => Timer::after_micros(100).await,
            _ => return false,
        }
    }
}
