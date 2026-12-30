//! Information a provider can publish to the Phase 9.5 Power State Contract.
//! M1 publishes and tests it; the Core does not consume it yet (no POWER.XSV,
//! no new IPC). Names of `Constraint` mirror `littledors-runtime::power`.

use crate::contract::Link;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StopState {
    #[default]
    Running,
    Stopping,
    /// Every producer, DMA, PIO, UART and IRQ path of this owner is confirmed quiet.
    Quiet,
    /// Teardown could not be confirmed: resources stay quarantined.
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hints {
    pub link: Link,
    /// Earliest protocol deadline (modem reply, retry, frame expiry, driver timer).
    pub next_deadline: Option<u64>,
    pub tx_busy: bool,
    pub rx_busy: bool,
    pub dma_busy: bool,
    pub firmware_transfer: bool,
    pub resetting: bool,
    /// Work is ready now; an IDLE request must be refused.
    pub wake_request: bool,
    pub stop: StopState,
}

/// Bit positions follow `littledors_runtime::power::Constraint`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constraint {
    Dma = 0,
    Pio = 1,
    Serial = 5,
    FlashWindow = 6,
    XipExtent = 7,
    Uncertain = 10,
}

impl Hints {
    pub fn earliest(&mut self, deadline: u64) {
        self.next_deadline = Some(self.next_deadline.map_or(deadline, |d| d.min(deadline)));
    }

    /// Constraints this provider adds to the Core snapshot. `serial`/`pio`
    /// describe the transport the owner holds.
    pub fn constraints(&self, serial: bool, pio: bool, xip: bool) -> u16 {
        let mut bits = 0u16;
        let mut set = |c: Constraint| bits |= 1 << c as u16;
        if self.dma_busy || self.firmware_transfer {
            set(Constraint::Dma);
        }
        if pio && (self.tx_busy || self.rx_busy || self.firmware_transfer) {
            set(Constraint::Pio);
        }
        if serial && (self.tx_busy || self.rx_busy) {
            set(Constraint::Serial);
        }
        if self.firmware_transfer && xip {
            // Firmware is streamed out of a mapped extent: no Flash window.
            set(Constraint::FlashWindow);
            set(Constraint::XipExtent);
        }
        if self.resetting || matches!(self.stop, StopState::Stopping | StopState::Unconfirmed) {
            set(Constraint::Uncertain);
        }
        bits
    }

    /// IDLE is a candidate only without ready work, with a known wake path for
    /// the next deadline and nothing in flight that needs a running clock.
    pub fn idle_candidate(&self) -> bool {
        !self.wake_request
            && !self.dma_busy
            && !self.firmware_transfer
            && !self.resetting
            && !matches!(self.stop, StopState::Stopping | StopState::Unconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_transfer_blocks_idle_and_flash_window() {
        let mut hints = Hints::default();
        assert!(hints.idle_candidate());
        hints.firmware_transfer = true;
        let bits = hints.constraints(false, true, true);
        assert!(bits & (1 << Constraint::FlashWindow as u16) != 0);
        assert!(bits & (1 << Constraint::Pio as u16) != 0);
        assert!(!hints.idle_candidate());
        hints = Hints { stop: StopState::Unconfirmed, ..Hints::default() };
        assert!(hints.constraints(true, false, false) & (1 << Constraint::Uncertain as u16) != 0);
        hints = Hints::default();
        hints.earliest(50);
        hints.earliest(20);
        hints.earliest(90);
        assert_eq!(hints.next_deadline, Some(20));
    }
}
