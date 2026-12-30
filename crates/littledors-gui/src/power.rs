//! A6 — Power-Aware GUI Coordinator integrating with `POWER.XSV` (`m5-power-svc`).
//!
//! Design guarantees:
//! - Event-driven redraw: 0 redraws when idle (eliminates periodic polling).
//! - Coordinates exclusively via `PowerLease` (`DISPLAY_IDLE` bit 11,
//!   `EPAPER_UPDATE_WAIT` bit 12, `WakeSources::GPIO` + `next_deadline_us`).
//! - Never touches CPU clock or radio hardware registers directly.
//! - Safely blocks `DEEP_SLEEP` and display power-cut during E-Paper updates.

use crate::backend::{EpdPanelProfile, EpdRamState, EpdUpdateMode, plan_epd_update};
use m5_power_svc::{DomainMask, PowerLease, PowerState, WakeSources};
use netdev::contract::Session;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiPowerPhase {
    ActiveDrawing,
    DisplayIdle,
    EpaperUpdateWait { deadline_us: u64 },
    DeepSleepEligible,
}

/// Power-aware GUI state machine & `POWER.XSV` lease generator.
#[derive(Clone, Copy, Debug)]
pub struct GuiPowerCoordinator {
    phase: GuiPowerPhase,
    epd_ram_state: EpdRamState,
    ghosting_counter: u8,
    ghosting_limit: u8,
    idle_since_us: u64,
    deep_sleep_timeout_us: u64,
    pub redraws_executed: u32,
    pub idle_ticks_suppressed: u32,
    pub epd_partial_updates: u32,
    pub epd_full_updates: u32,
    pub epd_ghosting_cleans: u32,
}

impl GuiPowerCoordinator {
    pub const fn new(epd_profile: Option<EpdPanelProfile>, deep_sleep_timeout_ms: u32) -> Self {
        let limit = match epd_profile {
            Some(p) => p.ghosting_clean_limit,
            None => 5,
        };
        Self {
            phase: GuiPowerPhase::DisplayIdle,
            epd_ram_state: EpdRamState::Unknown,
            ghosting_counter: 0,
            ghosting_limit: limit,
            idle_since_us: 0,
            deep_sleep_timeout_us: (deep_sleep_timeout_ms as u64) * 1_000,
            redraws_executed: 0,
            idle_ticks_suppressed: 0,
            epd_partial_updates: 0,
            epd_full_updates: 0,
            epd_ghosting_cleans: 0,
        }
    }

    pub const fn phase(&self) -> GuiPowerPhase {
        self.phase
    }

    pub const fn epd_ram_state(&self) -> EpdRamState {
        self.epd_ram_state
    }

    pub const fn ghosting_counter(&self) -> u8 {
        self.ghosting_counter
    }

    pub const fn needs_ghosting_clean(&self) -> bool {
        self.ghosting_counter >= self.ghosting_limit
    }

    /// Event-driven tick check: returns `false` when no dirty rect is pending,
    /// suppressing unnecessary redraws and allowing Tickless Idle.
    pub fn should_redraw(&mut self, has_dirty: bool, now_us: u64) -> bool {
        if matches!(self.phase, GuiPowerPhase::EpaperUpdateWait { .. }) {
            // Coalesce updates while EPD BUSY is asserted (typeahead!).
            self.idle_ticks_suppressed = self.idle_ticks_suppressed.saturating_add(1);
            return false;
        }
        if !has_dirty {
            self.idle_ticks_suppressed = self.idle_ticks_suppressed.saturating_add(1);
            if matches!(self.phase, GuiPowerPhase::DisplayIdle)
                && self.deep_sleep_timeout_us > 0
                && now_us.saturating_sub(self.idle_since_us) >= self.deep_sleep_timeout_us
            {
                self.phase = GuiPowerPhase::DeepSleepEligible;
            }
            return false;
        }
        self.phase = GuiPowerPhase::ActiveDrawing;
        self.redraws_executed = self.redraws_executed.saturating_add(1);
        true
    }

    pub fn plan_epd(&self, want_gray2: bool, partial_rect: bool) -> EpdUpdateMode {
        plan_epd_update(
            self.epd_ram_state,
            want_gray2,
            partial_rect,
            self.ghosting_counter,
            self.ghosting_limit,
        )
    }

    /// Enter `EPAPER_UPDATE_WAIT` while BUSY GPIO is asserted.
    pub fn begin_epaper_update(&mut self, now_us: u64, timeout_ms: u16, mode: EpdUpdateMode) {
        let deadline_us = now_us.saturating_add((timeout_ms as u64) * 1_000);
        self.phase = GuiPowerPhase::EpaperUpdateWait { deadline_us };
        match mode {
            EpdUpdateMode::Mono1Partial => {
                self.epd_partial_updates = self.epd_partial_updates.saturating_add(1);
                self.ghosting_counter = self.ghosting_counter.saturating_add(1);
                self.epd_ram_state = EpdRamState::Mono1Differential;
            }
            EpdUpdateMode::Mono1Full => {
                self.epd_full_updates = self.epd_full_updates.saturating_add(1);
                self.ghosting_counter = 0;
                self.epd_ram_state = EpdRamState::Mono1Differential;
            }
            EpdUpdateMode::Gray2Full => {
                self.epd_full_updates = self.epd_full_updates.saturating_add(1);
                self.ghosting_counter = 0;
                self.epd_ram_state = EpdRamState::Gray2Static;
            }
            EpdUpdateMode::GhostingCleanFull => {
                self.epd_ghosting_cleans = self.epd_ghosting_cleans.saturating_add(1);
                self.ghosting_counter = 0;
                self.epd_ram_state = EpdRamState::Mono1Differential;
            }
            EpdUpdateMode::None => {}
        }
    }

    /// Invoked on BUSY GPIO wake or transfer completion.
    pub fn complete_update_enter_idle(&mut self, now_us: u64) {
        self.phase = GuiPowerPhase::DisplayIdle;
        self.idle_since_us = now_us;
    }

    /// Notify coordinator that the panel lost RAM during Deep Sleep (e.g. SSD1677).
    pub fn on_wake_from_deep_sleep(&mut self, ram_retained: bool) {
        if !ram_retained {
            self.epd_ram_state = EpdRamState::LostAfterDeepSleep;
            self.ghosting_counter = 0;
        }
        self.phase = GuiPowerPhase::DisplayIdle;
    }

    /// Build a `POWER.XSV` `PowerLease` reflecting current GUI + Radio coordination.
    pub fn build_power_lease(
        &self,
        session: Session,
        radio_wifi_ps_allowed: bool,
        ble_interval_ms: Option<u16>,
    ) -> PowerLease {
        match self.phase {
            GuiPowerPhase::ActiveDrawing => PowerLease {
                session,
                // Active DMA/SPI transfer prevents LightSleep/DeepSleep.
                constraints: DomainMask(DomainMask::DMA_PIO_ACTIVE | DomainMask::FLASH_XIP_ACTIVE),
                required_wakes: WakeSources(WakeSources::GPIO),
                next_deadline_us: None,
                wifi_ps_allowed: false,
                ble_interval_ms: None,
                quiesced: false,
            },
            GuiPowerPhase::EpaperUpdateWait { deadline_us } => PowerLease {
                session,
                // Blocks DeepSleep and display power-cut; permits CpuIdle/LightSleep with BUSY GPIO + deadline.
                constraints: DomainMask(DomainMask::EPAPER_UPDATE_WAIT),
                required_wakes: WakeSources(WakeSources::GPIO | WakeSources::RTC_TIMER),
                next_deadline_us: Some(deadline_us),
                wifi_ps_allowed: radio_wifi_ps_allowed,
                ble_interval_ms,
                quiesced: false,
            },
            GuiPowerPhase::DisplayIdle => PowerLease {
                session,
                // DISPLAY_IDLE allows LightSleep (29.80 mW Radio OFF) or Radio Sleep (135.94 mW BLE / 225.96 mW Wi-Fi).
                constraints: DomainMask(DomainMask::DISPLAY_IDLE),
                required_wakes: WakeSources(WakeSources::GPIO),
                next_deadline_us: None,
                wifi_ps_allowed: radio_wifi_ps_allowed,
                ble_interval_ms,
                quiesced: true,
            },
            GuiPowerPhase::DeepSleepEligible => PowerLease {
                session,
                constraints: DomainMask::NONE,
                required_wakes: WakeSources(WakeSources::GPIO),
                next_deadline_us: None,
                wifi_ps_allowed: radio_wifi_ps_allowed,
                ble_interval_ms,
                quiesced: true,
            },
        }
    }

    /// Desired `PowerState` hint for `POWER.XSV` (Core still enforces architectural ceiling).
    pub const fn recommended_power_state(&self) -> PowerState {
        match self.phase {
            GuiPowerPhase::ActiveDrawing => PowerState::Active,
            GuiPowerPhase::EpaperUpdateWait { .. } => PowerState::CpuIdle,
            GuiPowerPhase::DisplayIdle => PowerState::LightSleep,
            GuiPowerPhase::DeepSleepEligible => PowerState::DeepSleep,
        }
    }
}
