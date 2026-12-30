//! Phase 11 M5 Entry — Power Management Host Model Qualification Tests.
//!
//! Verifies state transitions, multi-service contention, missed-wake prevention
//! (pre-idle recheck), deadline aggregation, Flash Arbiter & Core1 pause
//! interlocks, unquiescable Fail-Closed handling, and STOP/DEINIT constraint
//! release. Real hardware current/latency remain `HW-PENDING`.

use m5_power_svc::{
    CoreSnapshot, DomainMask, PowerLease, PowerPolicy, PowerQuiesceHook, PowerState, SleepRefusal,
    WakeSources,
};
use netdev::contract::{Error, Result, Session};

struct MockQuiesce {
    fail: bool,
    quiesced: u32,
    resumed: u32,
}

impl PowerQuiesceHook for MockQuiesce {
    fn quiesce_for_sleep(&mut self, _target: PowerState) -> Result<()> {
        if self.fail {
            return Err(Error::WouldBlock);
        }
        self.quiesced += 1;
        Ok(())
    }
    fn resume_from_sleep(&mut self) {
        self.resumed += 1;
    }
}

#[test]
fn t_m5_deadlines_contention_tickless_idle_and_stop_release() {
    let mut pol: PowerPolicy<6> = PowerPolicy::new();
    pol.set_desired_state(PowerState::LightSleep);

    let wifi = Session { owner: 1, generation: 1 };
    let ble = Session { owner: 2, generation: 1 };
    let epaper = Session { owner: 3, generation: 1 };

    // Register Wi-Fi (deadline 20 ms), BLE (deadline 10 ms), e-paper update busy!
    pol.update_lease(PowerLease {
        session: wifi,
        constraints: DomainMask(DomainMask::WIFI_POWER_SAVE),
        required_wakes: WakeSources(WakeSources::WIFI_HOST_WAKE),
        next_deadline_us: Some(20_000),
        wifi_ps_allowed: true,
        ble_interval_ms: None,
        quiesced: false,
    })
    .unwrap();
    pol.update_lease(PowerLease {
        session: ble,
        constraints: DomainMask(DomainMask::BLE_CONN_INTERVAL),
        required_wakes: WakeSources(WakeSources::BLE_EVENT),
        next_deadline_us: Some(10_000),
        wifi_ps_allowed: true,
        ble_interval_ms: Some(100),
        quiesced: false,
    })
    .unwrap();
    pol.update_lease(PowerLease {
        session: epaper,
        constraints: DomainMask(DomainMask::EPAPER_UPDATE_WAIT),
        required_wakes: WakeSources::NONE,
        next_deadline_us: Some(50_000),
        wifi_ps_allowed: true,
        ble_interval_ms: None,
        quiesced: false,
    })
    .unwrap();

    let mut snap = CoreSnapshot {
        now_us: 1_000,
        exit_margin_us: 500,
        core_max_state: PowerState::LightSleep,
        armed_wakes: WakeSources(
            WakeSources::RTC_TIMER
                | WakeSources::GPIO
                | WakeSources::WIFI_HOST_WAKE
                | WakeSources::BLE_EVENT,
        ),
        ..CoreSnapshot::default()
    };

    // 1. e-paper update blocks LightSleep cleanly!
    assert_eq!(
        pol.prepare(snap),
        Err(SleepRefusal::BlockedBy(DomainMask(DomainMask::EPAPER_UPDATE_WAIT)))
    );

    // 2. Release e-paper constraint (STOP/DEINIT) -> earliest deadline is BLE 10,000 us
    //    => tickless wake alarm = 10,000 - 500 = 9,500 us!
    pol.release_service(epaper).unwrap();
    assert_eq!(pol.active_lease_count(), 2);
    let mut hook = MockQuiesce { fail: false, quiesced: 0, resumed: 0 };
    let plan = pol.run_idle_cycle(snap, snap, &mut hook).unwrap();
    assert_eq!(plan.target_state, PowerState::LightSleep);
    assert_eq!(plan.wake_alarm_us, Some(9_500));
    assert!(plan.wifi_ps_enter);
    assert_eq!(plan.ble_relaxed_interval_ms, Some(100));
    assert_eq!((hook.quiesced, hook.resumed), (1, 1));
    assert_eq!(pol.current_state(), PowerState::Active);

    // 3. Deadline too close (now >= deadline - exit_margin) -> refused!
    snap.now_us = 9_600;
    assert_eq!(pol.prepare(snap), Err(SleepRefusal::DeadlineTooClose));

    // 4. Missing required wake source (BLE_EVENT unarmed) -> refused!
    snap.now_us = 1_000;
    snap.armed_wakes = WakeSources(WakeSources::RTC_TIMER | WakeSources::WIFI_HOST_WAKE);
    assert_eq!(
        pol.prepare(snap),
        Err(SleepRefusal::MissingWakeSource(WakeSources(WakeSources::BLE_EVENT)))
    );

    // 5. Stale generation release refused.
    assert_eq!(
        pol.release_service(Session { owner: 1, generation: 99 }),
        Err(Error::Stale)
    );
    pol.release_service(wifi).unwrap();
    pol.release_service(ble).unwrap();
    assert_eq!(pol.active_lease_count(), 0);
}

#[test]
fn t_m5_missed_wake_recheck_flash_arbiter_core1_and_fail_closed() {
    let mut pol: PowerPolicy<4> = PowerPolicy::new();
    pol.set_desired_state(PowerState::LightSleep);
    let mut hook = MockQuiesce { fail: false, quiesced: 0, resumed: 0 };

    let snap = CoreSnapshot {
        now_us: 1_000,
        exit_margin_us: 500,
        core_max_state: PowerState::LightSleep,
        core1_paused: true,
        flash_window_active: false,
        revision: 10,
        ..CoreSnapshot::default()
    };

    // 1. Flash Arbiter window active -> ALWAYS refused (even if retained mask tries to include it).
    let mut flash_snap = snap;
    flash_snap.flash_window_active = true;
    flash_snap.retained_in_light_sleep = DomainMask(0xFFFF);
    assert_eq!(pol.prepare(flash_snap), Err(SleepRefusal::FlashWindowActive));

    // 2. Core1 running -> LightSleep refused until Core1 is paused.
    let mut core1_snap = snap;
    core1_snap.core1_paused = false;
    assert_eq!(pol.prepare(core1_snap), Err(SleepRefusal::Core1Active));

    // 3. Missed-wake prevention: an interrupt sets `wake_pending` between
    //    `prepare` and WFI -> `run_idle_cycle` recheck catches it, aborts sleep,
    //    and resumes quiesced services!
    let mut race_snap = snap;
    race_snap.wake_pending = true;
    race_snap.revision = 11;
    assert_eq!(
        pol.run_idle_cycle(snap, race_snap, &mut hook),
        Err(SleepRefusal::SnapshotChanged)
    );
    assert_eq!(pol.stats_recheck_aborts, 1);
    assert_eq!((hook.quiesced, hook.resumed), (1, 1));

    // 4. Unquiescable service -> Fail-Closed (`uncertain_latched = true`), blocks
    //    all subsequent sleep entries until explicitly recovered!
    hook.fail = true;
    assert_eq!(
        pol.run_idle_cycle(snap, snap, &mut hook),
        Err(SleepRefusal::ServiceQuiesceFailed)
    );
    assert!(pol.is_uncertain());
    hook.fail = false;
    assert_eq!(pol.prepare(snap), Err(SleepRefusal::UncertainFailClosed));
    // After recovery confirmation, sleep works again.
    pol.clear_uncertain();
    assert!(pol.run_idle_cycle(snap, snap, &mut hook).is_ok());
}
