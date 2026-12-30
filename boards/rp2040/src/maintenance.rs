use core::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embassy_usb::{
    Handler,
    control::{OutResponse, Recipient, Request, RequestType},
};

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Action {
    Restart = 1,
    Safe = 2,
    Bootsel = 3,
}

// WATCHDOG scratch 0 is also the existing Pico W clean-reset handoff.
const CLEAN: u32 = 0x4c44_5242;
const SAFE: u32 = 0x4c44_5346;
#[cfg(littledors_rp2350)]
const WATCHDOG_NON_REBOOT_MAGIC: u32 = 0x6ab7_3121;
static REQUEST: AtomicU8 = AtomicU8::new(0);
static ALLOWED: AtomicBool = AtomicBool::new(false);

// A physical-console action or a CDC command must confirm before queueing.
// USB additionally requires an explicit, one-use, time-limited authorization.
pub struct Console {
    pending: Option<(Action, Instant)>,
}

impl Console {
    pub const fn new() -> Self {
        Self { pending: None }
    }

    pub fn command(&mut self, line: &str) -> Option<&'static [u8]> {
        let mut words = line.split_ascii_whitespace();
        let name = words.next()?;
        let action = if name.eq_ignore_ascii_case("REBOOT") {
            if words
                .clone()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("SAFE"))
            {
                words.next();
                Action::Safe
            } else {
                Action::Restart
            }
        } else if name.eq_ignore_ascii_case("BOOTSEL") {
            if words
                .clone()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("USB"))
            {
                words.next();
                if words
                    .next()
                    .is_some_and(|word| word.eq_ignore_ascii_case("CONFIRM"))
                    && words.next().is_none()
                    && self.pending.take().is_some_and(|(action, deadline)| {
                        action == Action::Bootsel && Instant::now() < deadline
                    })
                    && ALLOWED.load(Relaxed)
                    && !pending()
                {
                    RESET_GRANT
                        .lock(|grant| grant.set(Some(Instant::now() + Duration::from_secs(15))));
                    return Some(b"USB BOOTSEL armed for 15 seconds\r\n");
                }
                self.pending = None;
                return Some(b"Run BOOTSEL then BOOTSEL USB CONFIRM\r\n");
            }
            Action::Bootsel
        } else {
            // An intervening command disarms the confirmation.
            self.pending = None;
            return None;
        };
        let previous = self.pending.take();
        match (words.next(), words.next()) {
            (None, None) => {
                self.pending = Some((action, Instant::now() + Duration::from_secs(15)));
                Some(match action {
                    Action::Restart => b"Confirm with REBOOT CONFIRM\r\n",
                    Action::Safe => b"Confirm with REBOOT SAFE CONFIRM\r\n",
                    Action::Bootsel => b"Confirm with BOOTSEL CONFIRM or BOOTSEL USB CONFIRM\r\n",
                })
            }
            (Some(word), None)
                if word.eq_ignore_ascii_case("CONFIRM")
                    && previous.is_some_and(|(previous, deadline)| {
                        previous == action && Instant::now() < deadline
                    }) =>
            {
                Some(if queue(action) {
                    b"Maintenance accepted\r\n"
                } else {
                    b"Maintenance BUSY\r\n"
                })
            }
            _ => Some(b"Maintenance confirmation required\r\n"),
        }
    }
}

use core::cell::Cell;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
static RESET_GRANT: Mutex<CriticalSectionRawMutex, Cell<Option<Instant>>> =
    Mutex::new(Cell::new(None));

pub fn allow(enabled: bool) {
    ALLOWED.store(enabled, Relaxed);
}

pub fn pending() -> bool {
    REQUEST.load(Relaxed) != 0
}

pub(crate) fn queue(action: Action) -> bool {
    if !ALLOWED.load(Relaxed) || !flash_idle() {
        return false;
    }
    critical_section::with(|_| {
        if pending() {
            return false;
        }
        REQUEST.store(action as u8, Relaxed);
        true
    })
}

#[cfg(littledors_rp2350)]
pub fn mark_watchdog_enabled() {
    // Pico SDK watchdog_enable() uses this non-vector marker in scratch 4.
    embassy_rp::pac::WATCHDOG
        .scratch4()
        .write_value(WATCHDOG_NON_REBOOT_MAGIC);
}

pub fn boot_mode(
    reason: Option<embassy_rp::watchdog::ResetReason>,
) -> (Option<embassy_rp::watchdog::ResetReason>, bool) {
    let scratch = embassy_rp::pac::WATCHDOG.scratch0();
    let cookie = scratch.read();
    scratch.write_value(0);
    #[cfg(littledors_rp2350)]
    let reason = if matches!(reason, Some(embassy_rp::watchdog::ResetReason::TimedOut))
        && embassy_rp::pac::WATCHDOG.scratch4().read() == 0
    {
        // RP2350 ROM normal reboot (including from BOOTSEL) uses TIMER with
        // scratch 4 cleared. Our runtime marks its watchdog before arming it.
        None
    } else {
        reason
    };
    let forced = matches!(reason, Some(embassy_rp::watchdog::ResetReason::Forced));
    #[cfg(feature = "stage1-upload")]
    crate::sd_packages::consume_restart(forced && cookie == CLEAN);
    (
        if forced && cookie == CLEAN {
            None
        } else {
            reason
        },
        forced && cookie == SAFE,
    )
}

/// An independent ROM transition is only attempted after the software owners stop.
/// On failure the watchdog resets the chip into the minimal CDC boot.
pub async fn complete(
    watchdog: &mut embassy_rp::watchdog::Watchdog,
    services: Option<&mut crate::native_services::Services>,
) {
    let action = match REQUEST.load(Relaxed) {
        1 => Action::Restart,
        2 => Action::Safe,
        3 => Action::Bootsel,
        _ => return,
    };
    // Give the control status stage / CDC reply time to complete.
    Timer::after_millis(100).await;
    if !flash_idle() {
        REQUEST.store(0, Relaxed);
        return;
    }
    watchdog.feed(crate::WATCHDOG_TIMEOUT);
    crate::native_services::begin_recovery();
    crate::xlink_transport::revoke();
    #[cfg(any(
        feature = "picocalc",
        feature = "kagura-display",
        feature = "pio-usb-host"
    ))]
    crate::input_abi::lifecycle(false);
    // After this point an incomplete teardown always leads to Safe Mode.
    let scratch = embassy_rp::pac::WATCHDOG.scratch0();
    scratch.write_value(SAFE);
    let drained = with_timeout(Duration::from_millis(400), async {
        #[cfg(feature = "usbfile")]
        while crate::usbfile::maintenance_busy() {
            Timer::after_millis(2).await;
        }
        while !crate::native_probe::maintenance_idle()
            || !crate::storage::with(|vfs| Ok(!vfs.mutation_pending())).unwrap_or(false)
        {
            Timer::after_millis(2).await;
        }
    })
    .await
    .is_ok();
    #[cfg(littledors_rp2350)]
    let drained = crate::realtime::stop_for_maintenance() && drained;
    let stopped =
        drained && services.is_none_or(crate::native_services::Services::stop_for_maintenance);
    #[cfg(feature = "independent-littlefs")]
    crate::independent_littlefs::retire();
    let retired = stopped
        && crate::storage::with(|vfs| match vfs.unmount() {
            Ok(()) | Err(littledors_storage::VfsError::NotMounted) => Ok(true),
            Err(error) => Err(error),
        })
        .unwrap_or(false);
    let quiet = crate::hardware_resources::disable() && retired;
    #[cfg(littledors_xip)]
    let quiet = quiet && crate::capsule::flash_inventory().1 == 0;
    #[cfg(all(littledors_rp2350, feature = "immutable-assets"))]
    let quiet = quiet && !crate::immutable_assets::active();
    #[cfg(feature = "usbfile")]
    let quiet = quiet && !crate::usbfile::maintenance_fault();
    // A live Core 1 worker needs a full chip reset. BOOTSEL with a failed
    // shutdown is deferred to the resulting minimal CDC session.
    #[cfg(littledors_rp2350)]
    let quiet = quiet && !crate::flash_core::CORE1_GATE.is_online();
    if quiet && action == Action::Bootsel && flash_idle() {
        embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    }
    if quiet && action == Action::Restart && flash_idle() {
        #[cfg(feature = "stage1-upload")]
        crate::sd_packages::arm_restart();
        scratch.write_value(CLEAN);
    }
    watchdog.trigger_reset();
    core::future::pending::<()>().await;
}

fn flash_idle() -> bool {
    #[cfg(any(
        littledors_rp2350,
        not(any(feature = "legacy-ro-mount", feature = "independent-littlefs"))
    ))]
    if !crate::flash_core::maintenance_idle() {
        return false;
    }
    crate::storage::with(|vfs| Ok(!vfs.mutation_pending())).unwrap_or(false)
}

pub struct ResetInterface(pub u8);

impl Handler for ResetInterface {
    fn reset(&mut self) {
        RESET_GRANT.lock(|grant| grant.set(None));
    }

    fn configured(&mut self, configured: bool) {
        if !configured {
            RESET_GRANT.lock(|grant| grant.set(None));
        }
    }

    fn control_out(&mut self, req: Request, data: &[u8]) -> Option<OutResponse> {
        if req.recipient != Recipient::Interface
            || req.index != u16::from(self.0)
            || req.request_type != RequestType::Class
        {
            return None;
        }
        // picotool BOOTSEL with default interface and GPIO options.
        if req.request != 1 || req.value != 0 || req.length != 0 || !data.is_empty() {
            return Some(OutResponse::Rejected);
        }
        let armed =
            RESET_GRANT.lock(|grant| grant.take().is_some_and(|until| Instant::now() < until));
        Some(if armed && queue(Action::Bootsel) {
            OutResponse::Accepted
        } else {
            OutResponse::Rejected
        })
    }
}
