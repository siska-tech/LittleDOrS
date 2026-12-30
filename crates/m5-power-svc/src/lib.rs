//! LittleDOʳS Phase 11 M5 Entry — `POWER.XSV` Power Management Architecture.
//!
//! Separates **Core mechanism** (hardware WFI/WFE, clocks, Flash Arbiter,
//! Core1 pause gate, lease truth) from **`POWER.XSV` policy** (sleep
//! constraints / power leases, wake source registry, deadline aggregation,
//! tickless idle planning, comm service quiesce/resume contract, fail-closed
//! handling, and pre-idle recheck).
//!
//! Real hardware current, sleep duration, and wake latency measurements remain
//! strictly `HW-PENDING`; this module models and qualifies deterministic state
//! transitions and safety invariants only.

#![no_std]
#![forbid(unsafe_code)]

use netdev::contract::{Error, Result, Session};

/// Target sleep / power depth (Core enforces architectural ceiling).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum PowerState {
    Active = 0,
    CpuIdle = 1,
    LightSleep = 2,
    DeepSleep = 3,
}

/// Bitflags covering all 12 Phase 11 M5 power management domains.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DomainMask(pub u16);

impl DomainMask {
    pub const NONE: Self = Self(0);
    pub const CPU_IDLE: u16 = 1 << 0;
    pub const CLOCK_SCALE: u16 = 1 << 1;
    pub const PERIPH_CLOCK_GATE: u16 = 1 << 2;
    pub const WIFI_POWER_SAVE: u16 = 1 << 3;
    pub const BLE_CONN_INTERVAL: u16 = 1 << 4;
    pub const UART_STANDBY: u16 = 1 << 5;
    pub const USB_STANDBY: u16 = 1 << 6;
    pub const GPIO_WAKE: u16 = 1 << 7;
    pub const RTC_TIMER_WAKE: u16 = 1 << 8;
    pub const DMA_PIO_ACTIVE: u16 = 1 << 9;
    pub const FLASH_XIP_ACTIVE: u16 = 1 << 10;
    pub const DISPLAY_IDLE: u16 = 1 << 11;
    pub const EPAPER_UPDATE_WAIT: u16 = 1 << 12;
    /// Core1 active (RP2350 dual-core) — prevents deep sleep until paused.
    pub const CORE1_ACTIVE: u16 = 1 << 13;
    /// Flash Arbiter erase/program window — NEVER maskable by retained bits!
    pub const FLASH_WINDOW: u16 = 1 << 14;
    /// Unquiescable / faulted service — NEVER maskable (Fail-Closed)!
    pub const UNCERTAIN: u16 = 1 << 15;

    pub const fn with(self, bit: u16) -> Self {
        Self(self.0 | bit)
    }

    pub const fn contains(self, bit: u16) -> bool {
        (self.0 & bit) != 0
    }
}

/// Registered wake sources that can exit tickless idle / sleep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WakeSources(pub u8);

impl WakeSources {
    pub const NONE: Self = Self(0);
    pub const RTC_TIMER: u8 = 1 << 0;
    pub const GPIO: u8 = 1 << 1;
    pub const UART_RX: u8 = 1 << 2;
    pub const WIFI_HOST_WAKE: u8 = 1 << 3;
    pub const BLE_EVENT: u8 = 1 << 4;
    pub const USB_RESUME: u8 = 1 << 5;

    pub const fn with(self, bit: u8) -> Self {
        Self(self.0 | bit)
    }

    pub const fn contains(self, bit: u8) -> bool {
        (self.0 & bit) != 0
    }
}

/// Core-trusted hardware snapshot sampled immediately before and after arming
/// the wake alarm (pre-idle recheck prevents missed wakes!).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreSnapshot {
    pub now_us: u64,
    pub exit_margin_us: u64,
    pub executor_ready: bool,
    pub wake_pending: bool,
    pub flash_window_active: bool,
    pub core1_paused: bool,
    pub core_max_state: PowerState,
    pub retained_in_idle: DomainMask,
    pub retained_in_light_sleep: DomainMask,
    pub armed_wakes: WakeSources,
    pub revision: u32,
}

impl Default for CoreSnapshot {
    fn default() -> Self {
        Self {
            now_us: 0,
            exit_margin_us: 500,
            executor_ready: false,
            wake_pending: false,
            flash_window_active: false,
            core1_paused: true,
            core_max_state: PowerState::CpuIdle,
            retained_in_idle: DomainMask(
                DomainMask::DMA_PIO_ACTIVE
                    | DomainMask::FLASH_XIP_ACTIVE
                    | DomainMask::UART_STANDBY
                    | DomainMask::USB_STANDBY
                    | DomainMask::DISPLAY_IDLE
                    | DomainMask::EPAPER_UPDATE_WAIT
                    | DomainMask::WIFI_POWER_SAVE
                    | DomainMask::BLE_CONN_INTERVAL,
            ),
            retained_in_light_sleep: DomainMask(
                DomainMask::WIFI_POWER_SAVE | DomainMask::BLE_CONN_INTERVAL,
            ),
            armed_wakes: WakeSources(WakeSources::RTC_TIMER | WakeSources::GPIO),
            revision: 0,
        }
    }
}

/// Per-service power lease held inside `PowerPolicy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerLease {
    pub session: Session,
    pub constraints: DomainMask,
    pub required_wakes: WakeSources,
    pub next_deadline_us: Option<u64>,
    pub wifi_ps_allowed: bool,
    pub ble_interval_ms: Option<u16>,
    pub quiesced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepRefusal {
    ActiveRequested,
    ExecutorReady,
    WakePending,
    FlashWindowActive,
    Core1Active,
    UncertainFailClosed,
    BlockedBy(DomainMask),
    MissingWakeSource(WakeSources),
    DeadlineTooClose,
    ServiceQuiesceFailed,
    SnapshotChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TicklessPlan {
    pub target_state: PowerState,
    pub wake_alarm_us: Option<u64>,
    pub peripheral_gate_mask: DomainMask,
    pub wifi_ps_enter: bool,
    pub ble_relaxed_interval_ms: Option<u16>,
    pub snapshot_revision: u32,
}

/// Communication / device quiesce hook invoked by `POWER.XSV` before deeper
/// sleep transitions. Returning `Err(_)` latches `UNCERTAIN` (Fail-Closed).
pub trait PowerQuiesceHook {
    fn quiesce_for_sleep(&mut self, target: PowerState) -> Result<()>;
    fn resume_from_sleep(&mut self);
}

/// `POWER.XSV` policy engine with fixed-capacity service lease table (`N`).
pub struct PowerPolicy<const N: usize> {
    leases: [Option<PowerLease>; N],
    desired_state: PowerState,
    current_state: PowerState,
    uncertain_latched: bool,
    pub stats_idle_entered: u32,
    pub stats_recheck_aborts: u32,
    pub stats_fail_closed: u32,
}

impl<const N: usize> Default for PowerPolicy<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> PowerPolicy<N> {
    pub const fn new() -> Self {
        Self {
            leases: [None; N],
            desired_state: PowerState::CpuIdle,
            current_state: PowerState::Active,
            uncertain_latched: false,
            stats_idle_entered: 0,
            stats_recheck_aborts: 0,
            stats_fail_closed: 0,
        }
    }

    pub const fn current_state(&self) -> PowerState {
        self.current_state
    }

    pub const fn is_uncertain(&self) -> bool {
        self.uncertain_latched
    }

    pub fn set_desired_state(&mut self, state: PowerState) {
        self.desired_state = state;
    }

    /// Clear `uncertain_latched` only after Core confirms all services are recovered.
    pub fn clear_uncertain(&mut self) {
        self.uncertain_latched = false;
    }

    /// Acquire or update a service's power lease (generation-checked).
    pub fn update_lease(&mut self, lease: PowerLease) -> Result<()> {
        if let Some(slot) = self
            .leases
            .iter_mut()
            .find(|s| s.is_some_and(|l| l.session.owner == lease.session.owner))
        {
            if let Some(old) = slot
                && lease.session.generation < old.session.generation
            {
                return Err(Error::Stale);
            }
            *slot = Some(lease);
            return Ok(());
        }
        let empty = self
            .leases
            .iter_mut()
            .find(|s| s.is_none())
            .ok_or(Error::NoResource)?;
        *empty = Some(lease);
        Ok(())
    }

    /// Release all constraints held by a service on `STOP` / `DEINIT`.
    pub fn release_service(&mut self, session: Session) -> Result<()> {
        for slot in &mut self.leases {
            if let Some(l) = slot
                && l.session.owner == session.owner
            {
                if l.session.generation != session.generation {
                    return Err(Error::Stale);
                }
                *slot = None;
                return Ok(());
            }
        }
        Err(Error::NotFound)
    }

    pub fn active_lease_count(&self) -> usize {
        self.leases.iter().filter(|s| s.is_some()).count()
    }

    /// Aggregate constraints, wake sources, and earliest deadline across all leases.
    pub fn aggregate(&self) -> (DomainMask, WakeSources, Option<u64>, bool, Option<u16>) {
        let mut mask = DomainMask::NONE;
        let mut wakes = WakeSources::NONE;
        let mut earliest: Option<u64> = None;
        let mut wifi_ps = true;
        let mut ble_int: Option<u16> = None;

        if self.uncertain_latched {
            mask = mask.with(DomainMask::UNCERTAIN);
        }
        for l in self.leases.iter().flatten() {
            mask = DomainMask(mask.0 | l.constraints.0);
            wakes = WakeSources(wakes.0 | l.required_wakes.0);
            if let Some(d) = l.next_deadline_us {
                earliest = Some(earliest.map_or(d, |cur| cur.min(d)));
            }
            if !l.wifi_ps_allowed {
                wifi_ps = false;
            }
            if let Some(ms) = l.ble_interval_ms {
                ble_int = Some(ble_int.map_or(ms, |cur| cur.min(ms)));
            }
        }
        (mask, wakes, earliest, wifi_ps, ble_int)
    }

    /// Plan a tickless idle / sleep entry from a trusted `CoreSnapshot`.
    pub fn prepare(&mut self, snap: CoreSnapshot) -> core::result::Result<TicklessPlan, SleepRefusal> {
        let target = if self.desired_state > snap.core_max_state {
            snap.core_max_state
        } else {
            self.desired_state
        };
        if target == PowerState::Active {
            return Err(SleepRefusal::ActiveRequested);
        }
        if snap.executor_ready {
            return Err(SleepRefusal::ExecutorReady);
        }
        if snap.wake_pending {
            return Err(SleepRefusal::WakePending);
        }
        if snap.flash_window_active {
            return Err(SleepRefusal::FlashWindowActive);
        }

        let (mut req_mask, req_wakes, earliest_deadline, wifi_ps, ble_int) = self.aggregate();
        if !snap.core1_paused && target >= PowerState::LightSleep {
            return Err(SleepRefusal::Core1Active);
        }
        if req_mask.contains(DomainMask::UNCERTAIN) {
            self.stats_fail_closed = self.stats_fail_closed.saturating_add(1);
            return Err(SleepRefusal::UncertainFailClosed);
        }
        if req_mask.contains(DomainMask::FLASH_WINDOW) {
            return Err(SleepRefusal::FlashWindowActive);
        }

        // Neither FLASH_WINDOW nor UNCERTAIN can ever be masked by retained bits.
        let un_maskable = DomainMask::FLASH_WINDOW | DomainMask::UNCERTAIN;
        let retained = match target {
            PowerState::CpuIdle => DomainMask(snap.retained_in_idle.0 & !un_maskable),
            PowerState::LightSleep => DomainMask(snap.retained_in_light_sleep.0 & !un_maskable),
            PowerState::DeepSleep => DomainMask::NONE,
            PowerState::Active => DomainMask::NONE,
        };
        if !snap.core1_paused {
            req_mask = req_mask.with(DomainMask::CORE1_ACTIVE);
        }
        let blocking = DomainMask(req_mask.0 & !retained.0);
        // Core1 active is allowed during CpuIdle on Core0 if retained or Core0 WFI only.
        let effective_blocking = if target == PowerState::CpuIdle {
            DomainMask(blocking.0 & !DomainMask::CORE1_ACTIVE)
        } else {
            blocking
        };
        if effective_blocking != DomainMask::NONE {
            return Err(SleepRefusal::BlockedBy(effective_blocking));
        }

        // Verify all required wake sources (plus RTC_TIMER if a deadline exists) are armed.
        let mut need_wakes = req_wakes;
        if earliest_deadline.is_some() {
            need_wakes = need_wakes.with(WakeSources::RTC_TIMER);
        }
        let missing_wakes = WakeSources(need_wakes.0 & !snap.armed_wakes.0);
        if missing_wakes != WakeSources::NONE {
            return Err(SleepRefusal::MissingWakeSource(missing_wakes));
        }

        // Compute tickless wake alarm = earliest_deadline - exit_margin.
        let wake_alarm_us = match earliest_deadline {
            Some(dl) => {
                let Some(alarm) = dl.checked_sub(snap.exit_margin_us) else {
                    return Err(SleepRefusal::DeadlineTooClose);
                };
                if snap.now_us >= alarm {
                    return Err(SleepRefusal::DeadlineTooClose);
                }
                Some(alarm)
            }
            None => None,
        };

        // Peripherals NOT currently constrained may be clock-gated.
        let gateable = DomainMask(
            (DomainMask::UART_STANDBY | DomainMask::USB_STANDBY | DomainMask::DISPLAY_IDLE)
                & !req_mask.0,
        );

        Ok(TicklessPlan {
            target_state: target,
            wake_alarm_us,
            peripheral_gate_mask: gateable,
            wifi_ps_enter: wifi_ps && target >= PowerState::CpuIdle,
            ble_relaxed_interval_ms: ble_int,
            snapshot_revision: snap.revision,
        })
    }

    /// Execute full guarded transition: prepare -> quiesce hook (if LightSleep+)
    /// -> pre-idle recheck (prevents missed wake!) -> enter -> resume -> Active.
    pub fn run_idle_cycle<H: PowerQuiesceHook>(
        &mut self,
        initial: CoreSnapshot,
        recheck_snap: CoreSnapshot,
        hook: &mut H,
    ) -> core::result::Result<TicklessPlan, SleepRefusal> {
        let plan = self.prepare(initial)?;

        if plan.target_state >= PowerState::LightSleep
            && hook.quiesce_for_sleep(plan.target_state).is_err()
        {
            self.uncertain_latched = true;
            self.stats_fail_closed = self.stats_fail_closed.saturating_add(1);
            return Err(SleepRefusal::ServiceQuiesceFailed);
        }

        // Pre-idle recheck right after arming wake alarm (before WFI/WFE!).
        if recheck_snap.revision != plan.snapshot_revision
            || recheck_snap.wake_pending
            || recheck_snap.executor_ready
            || recheck_snap.flash_window_active
        {
            self.stats_recheck_aborts = self.stats_recheck_aborts.saturating_add(1);
            if plan.target_state >= PowerState::LightSleep {
                hook.resume_from_sleep();
            }
            return Err(SleepRefusal::SnapshotChanged);
        }
        let verified = self.prepare(recheck_snap)?;
        if verified.target_state != plan.target_state || verified.wake_alarm_us != plan.wake_alarm_us
        {
            self.stats_recheck_aborts = self.stats_recheck_aborts.saturating_add(1);
            if plan.target_state >= PowerState::LightSleep {
                hook.resume_from_sleep();
            }
            return Err(SleepRefusal::SnapshotChanged);
        }

        // Simulated architectural sleep entry & wake resume.
        self.current_state = plan.target_state;
        self.stats_idle_entered = self.stats_idle_entered.saturating_add(1);
        if plan.target_state >= PowerState::LightSleep {
            hook.resume_from_sleep();
        }
        self.current_state = PowerState::Active;
        Ok(plan)
    }
}
