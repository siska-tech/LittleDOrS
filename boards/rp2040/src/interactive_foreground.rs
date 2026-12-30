//! A single foreground lease driven by the caller's Embassy task.
use super::*;
#[cfg(feature = "foreground-wait")]
use embassy_futures::select::{Either, select};
#[cfg(feature = "foreground-wait")]
use embassy_time::Timer;
use littledors_runtime::arena::Allocation;
#[cfg(feature = "foreground-wait")]
use littledors_runtime::foreground::{Action, Supervisor};

#[cfg(feature = "foreground-wait")]
pub(crate) enum Transfer<'a> {
    Read(&'a mut [u8; 64]),
    Write(&'a [u8]),
}

pub(crate) enum Mode {
    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    Editor,
    Child,
    #[cfg(feature = "foreground-wait")]
    Wait,
}

enum Exit {
    InitFailed,
    Completed,
    Interrupted,
}

pub(crate) struct Session<'a> {
    image: Loaded,
    arena: Option<Allocation>,
    console: &'a Console,
    live: bool,
    editor: bool,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_turns: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_step_us: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_kbd_us: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_ime_us: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_aud_us: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_disp_us: u32,
    #[cfg(feature = "picocalc")]
    pub(crate) prof_sub_us: u32,
    #[cfg(feature = "stage4e-telemetry")]
    pub(crate) prof_turn_max_us: u32,
    #[cfg(feature = "picocalc")]
    last_housekeeping: u64,
}

impl<'a> Session<'a> {
    pub(crate) fn start(
        path: &str,
        console: &'a Console,
        mode: Mode,
    ) -> Result<Self, &'static [u8]> {
        if critical_section::with(|cs| {
            let log = LOG_OUTPUT.borrow_ref(cs);
            log.quarantined || log.image.is_some()
        }) {
            return Err(b"recovery=app-cleanup\r\n");
        }
        use crate::capsule::{Failure, open};
        let mut arena = None;
        let image = open(path, Kind::App, |capsule| {
            if capsule.requires_arena()
                || crate::load_arena::prefer(capsule.plan.relocatable, capsule.plan.ram, APP_BYTES)
            {
                let (image, lease) = capsule.arena()?;
                arena = Some(lease);
                Ok(image)
            } else {
                capsule.fixed(APP_BASE, APP_BYTES)
            }
        })
        .map_err(|error| -> &'static [u8] {
            match error {
                Failure::Open(VfsError::Filesystem(StorageError::NotFound)) => {
                    b"native=hello-missing\r\n"
                }
                Failure::Open(_) | Failure::Module(Error::Read) => b"recovery=hello-read\r\n",
                Failure::Module(Error::Abi) => b"recovery=hello-abi\r\n",
                Failure::Module(Error::NoMemory) => b"recovery=hello-memory\r\n",
                Failure::Module(Error::Address) => b"recovery=hello-load\r\n",
                Failure::Module(_) => b"recovery=hello-format\r\n",
            }
        })?;
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        let editor = matches!(mode, Mode::Editor);
        #[cfg(not(any(feature = "picocalc", feature = "kagura-display")))]
        let editor = false;
        let mut session = Self {
            image,
            arena,
            console,
            live: true,
            editor,
            #[cfg(feature = "picocalc")]
            prof_turns: 0,
            #[cfg(feature = "picocalc")]
            prof_step_us: 0,
            #[cfg(feature = "picocalc")]
            prof_kbd_us: 0,
            #[cfg(feature = "picocalc")]
            prof_ime_us: 0,
            #[cfg(feature = "picocalc")]
            prof_aud_us: 0,
            #[cfg(feature = "picocalc")]
            prof_disp_us: 0,
            #[cfg(feature = "picocalc")]
            prof_sub_us: 0,
            #[cfg(feature = "stage4e-telemetry")]
            prof_turn_max_us: 0,
            #[cfg(feature = "picocalc")]
            last_housekeeping: 0,
        };
        #[cfg(feature = "picocalc")]
        crate::hardware_resources::spi_stream_prof_reset();
        critical_section::with(|cs| {
            let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
            log.image = Some(image);
            log.initializing = true;
            log.len = 0;
            log.request = None;
            log.console = matches!(mode, Mode::Child);
            log.legacy_commands = false;
            log.inventory_view = (console as *const Console).expose_provenance();
        });
        #[cfg(feature = "device-reference")]
        crate::device_abi::detect(Some(console));
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            all(feature = "display-reference", not(littledors_rp2350))
        ))]
        crate::display_abi::detect(Some(console));
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        crate::audio_abi::detect(Some(console));
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            feature = "pio-usb-host"
        ))]
        crate::input_abi::lifecycle(true);
        let result = session.call(INIT, 0);
        critical_section::with(|cs| LOG_OUTPUT.borrow_ref_mut(cs).initializing = false);
        if result != 0 {
            return Err(if session.retire(Exit::InitFailed) {
                b"recovery=hello-exit\r\n"
            } else {
                b"recovery=app-cleanup\r\n"
            });
        }
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        crate::feed_foreground_watchdog();
        Ok(session)
    }

    fn call(&self, op: u32, value: u32) -> i32 {
        unsafe { invoke(self.image, &API, LOG_CONTEXT, op, value) }
    }

    pub(crate) fn step(&mut self, argument: u32) -> i32 {
        #[cfg(feature = "picocalc")]
        let t0 = embassy_time::Instant::now().as_micros();
        let result = self.call(STEP, argument);
        #[cfg(feature = "picocalc")]
        {
            self.prof_step_us = self
                .prof_step_us
                .wrapping_add(embassy_time::Instant::now().as_micros().saturating_sub(t0) as u32);
        }
        if result != CONTINUE {
            return result;
        }
        if self.service_turn() == Err(CANCELLED) {
            CANCELLED
        } else {
            CONTINUE
        }
    }

    fn service_turn(&mut self) -> Result<(), i32> {
        #[cfg(feature = "stage4e-telemetry")]
        let turn_start = embassy_time::Instant::now().as_micros();
        let res = self.service_turn_inner();
        #[cfg(feature = "stage4e-telemetry")]
        {
            let dt = embassy_time::Instant::now().as_micros().saturating_sub(turn_start).min(u32::MAX as u64) as u32;
            if dt > self.prof_turn_max_us {
                self.prof_turn_max_us = dt;
            }
        }
        res
    }

    fn service_turn_inner(&mut self) -> Result<(), i32> {
        // Storage's timer event runs on the slow heartbeat. A foreground
        // dictionary read needs bounded SPI progress between Editor steps.
        #[cfg(all(
            feature = "stage4b-ime",
            littledors_rp2350,
            not(feature = "stage4d-event-worker")
        ))]
        crate::sd_storage::ime::turn();
        #[cfg(feature = "picocalc")]
        let housekeeping_due = {
            self.prof_turns = self.prof_turns.wrapping_add(1);
            let now = embassy_time::Instant::now().as_micros();
            if now.wrapping_sub(self.last_housekeeping) >= 2_000 {
                self.last_housekeeping = now;
                true
            } else {
                false
            }
        };
        #[cfg(not(feature = "picocalc"))]
        let housekeeping_due = true;
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        if !housekeeping_due && crate::ime_product::busy() {
            #[cfg(feature = "picocalc")]
            let t1 = embassy_time::Instant::now().as_micros();
            crate::ime_product::turn(Some(self.console));
            #[cfg(feature = "picocalc")]
            {
                let t2 = embassy_time::Instant::now().as_micros();
                self.prof_ime_us = self.prof_ime_us.wrapping_add(t2.saturating_sub(t1) as u32);
            }
        }
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        if housekeeping_due {
            crate::feed_foreground_watchdog();
            #[cfg(feature = "picocalc")]
            let t0 = embassy_time::Instant::now().as_micros();
            let cancel = match crate::input_abi::interactive_turn(|| {
                crate::picocalc_console::raw_key(self.console)
            }) {
                Some(cancel) => cancel,
                None => {
                    let key = crate::picocalc_console::foreground_key(self.console).unwrap_or(0);
                    crate::input_abi::legacy_key(key);
                    key == 3
                }
            };
            #[cfg(feature = "picocalc")]
            let t1 = embassy_time::Instant::now().as_micros();
            if cancel {
                return Err(CANCELLED);
            }
            crate::ime_product::turn(Some(self.console));
            #[cfg(feature = "picocalc")]
            let t2 = embassy_time::Instant::now().as_micros();
            crate::audio_abi::turn(Some(self.console));
            #[cfg(feature = "picocalc")]
            {
                let t3 = embassy_time::Instant::now().as_micros();
                self.prof_kbd_us = self.prof_kbd_us.wrapping_add(t1.saturating_sub(t0) as u32);
                self.prof_ime_us = self.prof_ime_us.wrapping_add(t2.saturating_sub(t1) as u32);
                self.prof_aud_us = self.prof_aud_us.wrapping_add(t3.saturating_sub(t2) as u32);
            }
        }
        #[cfg(all(
            feature = "pio-usb-host",
            not(any(feature = "picocalc", feature = "kagura-display"))
        ))]
        if crate::input_abi::turn(crate::usb_host::raw_key) == Some(true) {
            return Err(CANCELLED);
        }
        #[cfg(feature = "device-reference")]
        crate::device_abi::turn(Some(self.console));
        #[cfg(feature = "console-reference")]
        crate::terminal_abi::turn();
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            all(feature = "display-reference", not(littledors_rp2350))
        ))]
        {
            #[cfg(feature = "picocalc")]
            let td = embassy_time::Instant::now().as_micros();
            crate::display_abi::turn(Some(self.console));
            #[cfg(feature = "picocalc")]
            {
                self.prof_disp_us = self
                    .prof_disp_us
                    .wrapping_add(embassy_time::Instant::now().as_micros().saturating_sub(td) as u32);
            }
        }
        if !housekeeping_due {
            return Ok(());
        }
        #[cfg(feature = "picocalc")]
        let ts = embassy_time::Instant::now().as_micros();
        #[cfg(feature = "foreground-wait")]
        let res = self.console.check_services();
        #[cfg(not(feature = "foreground-wait"))]
        let res = {
            self.console.poll_services();
            Ok(())
        };
        #[cfg(feature = "picocalc")]
        {
            self.prof_sub_us = self
                .prof_sub_us
                .wrapping_add(embassy_time::Instant::now().as_micros().saturating_sub(ts) as u32);
        }
        res
    }

    #[cfg(feature = "foreground-wait")]
    fn take_output(&self) -> ([u8; LOG_BYTES], usize) {
        critical_section::with(|cs| {
            let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
            (log.bytes, core::mem::take(&mut log.len))
        })
    }

    /// A suspended XAP retains this Session while the transport and timer wait
    /// on the Embassy task. Only a completed STEP/EVENT can start that wait.
    #[cfg(feature = "foreground-wait")]
    pub(crate) async fn run_wait(
        &mut self,
        transfer: &mut impl for<'io> AsyncFnMut(Transfer<'io>) -> Option<usize>,
    ) -> i32 {
        let status = self.call(STEP, 0);
        self.wait(status, transfer).await
    }

    /// RUNWAIT from a STEP/EVENT status that has already returned: the
    /// lifecycle slot enters here when a home-launched app first suspends,
    /// so both callers share this one supervisor loop.
    #[cfg(feature = "foreground-wait")]
    pub(crate) async fn wait(
        &mut self,
        mut status: i32,
        transfer: &mut impl for<'io> AsyncFnMut(Transfer<'io>) -> Option<usize>,
    ) -> i32 {
        use littledors_sdk::foreground::POLL_EVENT;

        let mut bytes = [0; 64];
        let (mut next, mut end) = (0, 0);
        let mut supervisor = Supervisor::default();
        loop {
            let (output, len) = self.take_output();
            if len != 0 && transfer(Transfer::Write(&output[..len])).await != Some(len) {
                return CANCELLED;
            }
            let action = supervisor.returned(status);
            if let Action::Retire(result) = action {
                return result;
            }
            if let Err(status) = self.service_turn() {
                return status;
            }
            if action == Action::Step {
                embassy_futures::yield_now().await;
                status = self.call(STEP, 0);
                continue;
            }
            if next == end {
                match select(
                    transfer(Transfer::Read(&mut bytes)),
                    Timer::after_millis(20),
                )
                .await
                {
                    Either::First(Some(len)) if len != 0 && len <= bytes.len() => {
                        next = 0;
                        end = len;
                    }
                    Either::First(Some(0)) | Either::Second(()) => {}
                    Either::First(_) => return CANCELLED,
                }
            }
            let value = if next < end {
                let byte = bytes[next];
                next += 1;
                if byte == 3 {
                    return CANCELLED;
                }
                u32::from(byte)
            } else {
                POLL_EVENT
            };
            status = self.call(EVENT, value);
        }
    }

    pub(crate) fn finish(
        mut self,
        status: i32,
        mut receive: impl FnMut(&[u8]),
    ) -> (&'static [u8], Option<Request>) {
        let exit = if status == 0 {
            Exit::Completed
        } else {
            Exit::Interrupted
        };
        let quiet = self.retire(exit);
        let (bytes, length, request) = critical_section::with(|cs| {
            let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
            let request = log.request.take();
            (log.bytes, core::mem::take(&mut log.len), request)
        });
        if !quiet {
            return (b"recovery=app-cleanup\r\n", None);
        }
        if status == 0 {
            receive(&bytes[..length]);
            if !self.editor && length != 0 && bytes[length - 1] != b'\n' {
                receive(b"\r\n");
            }
            (b"native=hello-ok\r\n", request)
        } else if status == CANCELLED {
            (b"native=app-cancelled\r\n", None)
        } else {
            (b"recovery=hello-exit\r\n", None)
        }
    }

    fn retire(&mut self, exit: Exit) -> bool {
        self.live = false;
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            feature = "pio-usb-host"
        ))]
        crate::input_abi::lifecycle(false);
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        {
            if self.editor && matches!(exit, Exit::Completed) {
                crate::ime_product::prefer(crate::ime_product::engine_id());
            }
            crate::ime_product::clear();
        }
        // INIT failure requires DEINIT of partially initialized state. STOP
        // belongs to a live foreground session and may reject an inactive one.
        let stopped =
            !matches!(exit, Exit::Interrupted) || matches!(self.call(STOP, 0), 0 | CANCELLED);
        let deinit = stopped && self.call(DEINIT, 0) == 0;
        #[cfg(feature = "device-reference")]
        crate::device_abi::retire(LOG_CONTEXT, Some(self.console));
        #[cfg(feature = "console-reference")]
        crate::terminal_abi::retire(LOG_CONTEXT);
        #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
        crate::audio_abi::retire(LOG_CONTEXT, Some(self.console));
        #[cfg(any(
            feature = "picocalc",
            feature = "kagura-display",
            all(feature = "display-reference", not(littledors_rp2350))
        ))]
        crate::display_abi::retire(LOG_CONTEXT, Some(self.console));
        let vfs = crate::vfs_abi::try_retire(crate::vfs_abi::Slot::App, self.image).is_ok();
        let dma = crate::hardware_resources::retire(LOG_CONTEXT);
        let quiet = stopped && deinit && vfs && dma;
        #[cfg(feature = "immutable-assets")]
        crate::immutable_assets::retire(quiet);
        #[cfg(littledors_extended)]
        crate::extended_memory::retire(self.image, quiet);
        #[cfg(littledors_rp2350)]
        let quiet = crate::capsule::retire_xip(self.image, quiet).is_ok() && quiet;
        let quiet = self.arena.map_or(quiet, |arena| {
            crate::load_arena::reclaim(arena, quiet).is_ok() && quiet
        });
        if quiet && self.arena.is_none() && self.image.base == APP_BASE {
            unsafe { (APP_BASE as *mut u8).write_bytes(0, self.image.bytes) };
        }
        #[cfg(feature = "heap-profile")]
        if self.arena.is_none() {
            crate::memory_inventory::retired(self.image, quiet);
        }
        critical_section::with(|cs| {
            let mut log = LOG_OUTPUT.borrow_ref_mut(cs);
            log.image = None;
            log.inventory_view = 0;
            log.quarantined = !quiet;
        });
        quiet
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.live {
            self.retire(Exit::Interrupted);
        }
    }
}
