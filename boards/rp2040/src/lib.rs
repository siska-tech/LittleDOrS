#![no_std]
#![cfg(all(target_arch = "arm", target_os = "none"))]

#[cfg(all(feature = "picocalc", feature = "kagura-display"))]
compile_error!("PicoCalc and KAGURA-HD use conflicting display and input pins");

#[cfg(all(feature = "maintenance-safe-first", feature = "core-512k"))]
compile_error!("Safe-first qualification requires the 256 KiB Core layout");

#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
mod audio_abi;
#[cfg(feature = "picocalc")]
mod audio_pwm;
mod capsule;
#[cfg(feature = "stage1-upload")]
mod sd_packages;
#[cfg(feature = "console-integration")]
mod console_transport;
#[cfg(feature = "device-reference")]
mod device_abi;
#[cfg(any(
    feature = "picocalc",
    feature = "kagura-display",
    all(feature = "display-reference", not(littledors_rp2350))
))]
mod display_abi;
mod extended_memory;
// LFS-7.1: the Core Flash Arbiter (LittleFS service) and the Core 1 gate
// (realtime worker). A legacy read-only RP2350 build only uses the gate.
#[cfg(any(littledors_rp2350, not(any(feature = "legacy-ro-mount", feature = "independent-littlefs"))))]
#[cfg_attr(any(feature = "legacy-ro-mount", feature = "independent-littlefs"), allow(dead_code))]
mod flash_core;
mod hardware_resources;
#[cfg(feature = "remote-maintenance")]
mod maintenance;
#[cfg(all(feature = "remote-maintenance", any(feature = "picocalc", feature = "kagura-display")))]
mod system_menu;
#[cfg(any(feature = "hd-host-legacy", feature = "kagura-display"))]
pub mod hd_host;
#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
mod ime_product;
#[cfg(any(
    feature = "picocalc",
    feature = "kagura-display",
    feature = "pio-usb-host"
))]
mod input_abi;
mod inventory_abi;
mod kernel_dispatch;
#[cfg(feature = "app-lifecycle")]
mod launch_abi;
#[cfg(not(any(feature = "legacy-ro-mount", feature = "independent-littlefs")))]
mod littlefs_service;
#[cfg(not(any(feature = "legacy-ro-mount", feature = "independent-littlefs")))]
mod littlefs_shell;
mod load_arena;
#[cfg(feature = "heap-profile")]
mod memory_inventory;
mod native_probe;
mod native_services;
#[cfg(littledors_rp2350)]
mod pcm;
#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
mod picocalc_console;
#[cfg(littledors_rp2350)]
mod realtime;
mod sd_storage;
mod shell_abi;
mod storage;
mod storage_heap;
mod target_shell;
#[cfg(feature = "console-reference")]
mod terminal_abi;
mod usb_device;
#[cfg(feature = "usbfile")]
mod usbfile;
#[cfg(feature = "pio-usb-host")]
pub mod usb_host;
#[cfg(feature = "pico-w-hw")]
mod pico_w_hw7;
mod vfs_abi;
#[cfg(feature = "immutable-assets")]
mod immutable_assets;
pub mod xlink_transport;

use embassy_executor::Spawner;
use embassy_rp::{
    Peri, bind_interrupts,
    gpio::Output,
    peripherals::{FLASH, USB, WATCHDOG},
    uart::{Blocking, UartTx},
    usb::{Driver, InterruptHandler},
    watchdog::{ResetReason, Watchdog},
};
#[cfg(any(feature = "picocalc", feature = "kagura-display"))]
use embassy_time::Timer;
use embassy_time::{Duration, Instant, Ticker};
use embassy_usb::{
    Builder, Config,
    class::cdc_acm::{CdcAcmClass, State},
};
use target_shell::{Console, Output as ShellOutput, RESPONSE_BYTES};

bind_interrupts!(struct UsbIrqs {
    USBCTRL_IRQ => InterruptHandler<USB>;
});

fn diagnostic(uart: &mut Option<UartTx<'static, Blocking>>, bytes: &[u8]) {
    if let Some(uart) = uart {
        let _ = uart.blocking_write(bytes);
    }
}

const PACKET_SIZE: usize = 64;
const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(2);

/// Foreground XAP steps run synchronously on the heartbeat's executor.
#[cfg(any(feature = "picocalc", feature = "kagura-display", feature = "independent-lfs-qualification"))]
fn feed_foreground_watchdog() {
    let micros = WATCHDOG_TIMEOUT.as_micros() as u32;
    // RP2040-E1 decrements the counter twice per tick.
    let ticks = if cfg!(littledors_rp2350) {
        micros
    } else {
        micros * 2
    };
    use embassy_rp::pac::{WATCHDOG, watchdog::regs::Load};
    WATCHDOG.load().write_value(Load(ticks));
}

#[cfg(littledors_rp2350)]
pub fn register_realtime_core(core: Peri<'static, embassy_rp::peripherals::CORE1>) {
    realtime::register(core);
}

/// LFS-6 (ADR 0009, D8): the XIP LittleFS volume has exactly one root.
/// By default the LITTLEFS.XSV service mounts it (boot read-only, never
/// formats); `legacy-ro-mount` restores the old read-only image root.
#[cfg(not(any(feature = "legacy-ro-mount", feature = "independent-littlefs")))]
async fn mount_root(
    spawner: Spawner,
    flash: Peri<'static, FLASH>,
) -> Result<(), littledors_storage::VfsError> {
    littlefs_service::start(spawner, flash).await
}

#[cfg(feature = "legacy-ro-mount")]
async fn mount_root(
    _spawner: Spawner,
    _flash: Peri<'static, FLASH>,
) -> Result<(), littledors_storage::VfsError> {
    storage::mount_legacy_storage()
}

pub async fn boot(
    spawner: Spawner,
    usb: Peri<'static, USB>,
    watchdog: Peri<'static, WATCHDOG>,
    flash: Peri<'static, FLASH>,
    led: Option<Output<'static>>,
    mut uart: Option<UartTx<'static, Blocking>>,
    board: &'static str,
) -> ! {
    let mut watchdog = Watchdog::new(watchdog);
    #[cfg(feature = "pico-w-hw")]
    let reason = {
        const CLEAN_REBOOT_COOKIE: u32 = 0x4C44_5242; // "LDRB"
        let cookie = embassy_rp::pac::WATCHDOG.scratch0().read();
        embassy_rp::pac::WATCHDOG.scratch0().write_value(0);
        if cookie == CLEAN_REBOOT_COOKIE {
            None
        } else {
            watchdog.reset_reason()
        }
    };
    #[cfg(not(feature = "pico-w-hw"))]
    let reason = watchdog.reset_reason();
    #[cfg(feature = "remote-maintenance")]
    let (reason, safe) = maintenance::boot_mode(reason);
    #[cfg(not(feature = "remote-maintenance"))]
    let safe = false;
    let reset = match reason {
        Some(ResetReason::Forced) => b"reset=watchdog-forced\r\n".as_slice(),
        Some(ResetReason::TimedOut) => b"reset=watchdog-timeout\r\n".as_slice(),
        None => b"reset=other\r\n".as_slice(),
    };
    #[cfg(littledors_extended)]
    extended_memory::watchdog_epoch();
    #[cfg(all(feature = "remote-maintenance", littledors_rp2350))]
    maintenance::mark_watchdog_enabled();
    watchdog.start(WATCHDOG_TIMEOUT);
    diagnostic(&mut uart, "LittleDOʳS ".as_bytes());
    diagnostic(&mut uart, board.as_bytes());
    diagnostic(&mut uart, b"\r\n");
    diagnostic(&mut uart, reset);

    let mut services = None;
    let mut shell = None;
    #[allow(unused_mut)]
    let mut status: &[u8] = if cfg!(feature = "maintenance-safe-first") {
        b"recovery=safe-first; storage=skipped\r\n"
    } else if safe {
        b"recovery=safe; storage=skipped\r\n"
    } else if reason.is_some() {
        b"recovery=watchdog; storage=skipped\r\n"
    } else if mount_root(spawner, flash).await.is_ok() {
        #[cfg(feature = "independent-lfs-qualification")]
        diagnostic(&mut uart, b"lfs-lifecycle=25/25\r\n");
        #[cfg(feature = "independent-littlefs")]
        diagnostic(&mut uart, independent_littlefs::diagnostic());
        diagnostic(&mut uart, b"storage=mounted-ro\r\n");
        let io_board = if board == "XIAO RP2040" {
            littledors_runtime::io_map::Board::Xiao
        } else {
            littledors_runtime::io_map::Board::Pico
        };
        match hardware_resources::load(io_board).and_then(|()| {
            #[cfg(littledors_extended)]
            extended_memory::initialize();
            native_services::Services::boot()
        }) {
            Ok(staged) => {
                if let Some(staged) = staged {
                    diagnostic(&mut uart, b"services=running=");
                    diagnostic(&mut uart, &[b'0' + staged.count() as u8]);
                    diagnostic(&mut uart, b"\r\n");
                    let mut console = Console::new(
                        board,
                        staged.shell(),
                        staged.native_shell(),
                        staged.snapshots(),
                    );
                    #[cfg(feature = "usbfile-on-demand")]
                    {
                        console.deferred_usbfile = staged.deferred_usbfile;
                    }
                    #[cfg(feature = "usbfile-qualification")]
                    if let Some(deferred) = staged.deferred_usbfile {
                        usbfile::qualification::run(deferred);
                    }
                    let mut script = [0; 4096];
                    if let Ok(bytes) = native_services::read_bounded("/AUTOEXEC.BAT", &mut script)
                        && let Ok(script) = core::str::from_utf8(bytes)
                    {
                        let mut buffer = [0; RESPONSE_BYTES];
                        for line in script.lines() {
                            let mut output = ShellOutput::new(&mut buffer);
                            console.execute(line, &mut output, true);
                            diagnostic(&mut uart, output.bytes());
                            #[cfg(littledors_extended)]
                            extended_memory::watchdog_epoch();
                            watchdog.feed(WATCHDOG_TIMEOUT);
                        }
                    }
                    shell = Some(console);
                    services = Some(staged);
                }
                native_probe::run_hello(|bytes| diagnostic(&mut uart, bytes))
            }
            Err(recovery) => recovery,
        }
    } else {
        #[cfg(feature = "independent-littlefs")]
        diagnostic(&mut uart, independent_littlefs::diagnostic());
        b"recovery=mount; storage=unavailable\r\n"
    };
    diagnostic(&mut uart, status);

    #[cfg(littledors_residual_fixture)]
    diagnostic(&mut uart, hardware_resources::residual_fixture::run().await);

    let usb_plan = services
        .as_ref()
        .and_then(native_services::Services::usb_plan);
    #[cfg(not(feature = "pio-usb-host"))]
    let hid_running = false;
    #[cfg(feature = "pio-usb-host")]
    let hid_control = services
        .as_ref()
        .and_then(native_services::Services::hid_owner)
        .filter(|_| usb_plan.is_some_and(littledors_usb::bridge::Plan::hid_host))
        .map(|owner| usb_host::Control::new(spawner, owner, hardware_resources::hid_swapped()));
    #[cfg(feature = "pio-usb-host")]
    {
        #[cfg(feature = "usb-host-lifecycle-test")]
        if let Some(owner) = services
            .as_ref()
            .and_then(native_services::Services::hid_owner)
            && hid_control.is_some()
        {
            diagnostic(
                &mut uart,
                usb_host::verify_restart(spawner, owner, hardware_resources::hid_swapped()).await,
            );
        }
    }
    #[cfg(feature = "pio-usb-host")]
    let hid_running = if let Some(control) = hid_control {
        let running = control.start().await.is_ok();
        if !running {
            status = b"recovery=usb-host-start\r\n";
            diagnostic(&mut uart, status);
        }
        running
    } else {
        false
    };
    #[cfg(feature = "remote-maintenance")]
    maintenance::allow(usb_plan.is_none_or(|plan| plan.msc().is_none()) && !hid_running);
    spawner.spawn(heartbeat(led, watchdog, services).unwrap());
    #[cfg(feature = "stage4d-event-worker")]
    spawner.spawn(sd_storage::ime::event_worker().unwrap());
    let hid_only =
        hid_running && usb_plan.is_some_and(|plan| plan.cdc().is_none() && plan.msc().is_none());
    if !hid_only {
        spawner.spawn(
            usb_console(
                usb,
                reset,
                status,
                shell,
                usb_plan,
                #[cfg(feature = "pio-usb-host")]
                hid_control,
            )
            .unwrap(),
        );
    }
    core::future::pending().await
}

/// Raised when a program has queued an SD mutation for the heartbeat task,
/// which runs it on the Core stack.
#[cfg(feature = "stage1-sd")]
static SD_REQUEST: embassy_sync::signal::Signal<
    embassy_sync::blocking_mutex::raw::ThreadModeRawMutex,
    (),
> = embassy_sync::signal::Signal::new();

#[embassy_executor::task]
async fn heartbeat(
    mut led: Option<Output<'static>>,
    mut watchdog: Watchdog,
    mut services: Option<native_services::Services>,
) -> ! {
    let xlink = services
        .as_ref()
        .is_some_and(native_services::Services::has_xlink);
    let subscribed = services
        .as_ref()
        .is_some_and(native_services::Services::has_subscribers);
    let period = Duration::from_millis(250);
    let service_period = Duration::from_millis(1);
    let mut ticker = Ticker::every(if xlink {
        Duration::from_micros(xlink_transport::SERVICE_PERIOD_US)
    } else if subscribed {
        service_period
    } else {
        period
    });
    let mut next_housekeeping = Instant::now() + period;
    let mut next_service = Instant::now();
    let mut tick = 0u64;
    loop {
        // An SD request also starts a turn: waiting for the tick made every
        // 512 B of a save take a whole period. The tick is polled first, so
        // a long run of requests cannot hold back the housekeeping below.
        #[cfg(feature = "stage1-sd")]
        let ticked = matches!(
            embassy_futures::select::select(ticker.next(), SD_REQUEST.wait()).await,
            embassy_futures::select::Either::First(())
        );
        #[cfg(not(feature = "stage1-sd"))]
        ticker.next().await;
        #[cfg(feature = "remote-maintenance")]
        if maintenance::pending() {
            maintenance::complete(&mut watchdog, services.as_mut()).await;
        }
        #[cfg(feature = "stage1-sd")]
        {
            let _ = storage::with(|vfs| {
                if vfs.mutation_pending() {
                    watchdog.feed(WATCHDOG_TIMEOUT);
                    vfs.service_sd();
                }
                Ok(())
            });
            if !ticked {
                continue;
            }
        }
        if xlink
            && services
                .as_ref()
                .is_some_and(|services| !services.poll_xlink())
        {
            recover(&mut watchdog, services.as_ref()).await;
        }
        let now = Instant::now();
        if subscribed && now >= next_service {
            // Do not replay missed steps as an unbounded burst.
            next_service = now + service_period;
            if let Some(active) = services.as_mut()
                && !active.poll_subscribers()
            {
                // A device may need its own protocol STOP while its buses
                // remain available. Failed teardown leaves leases reserved.
                active.stop_after_step_failure();
                recover(&mut watchdog, services.as_ref()).await;
            }
        }
        if (xlink || subscribed) && now < next_housekeeping {
            continue;
        }
        next_housekeeping = now + period;
        tick = tick.saturating_add(1);
        if services
            .as_mut()
            .is_some_and(|services| !services.tick(tick))
        {
            recover(&mut watchdog, services.as_ref()).await;
        }
        if let Some(led) = led.as_mut() {
            led.toggle();
        }
        #[cfg(littledors_extended)]
        extended_memory::watchdog_epoch();
        watchdog.feed(WATCHDOG_TIMEOUT);
    }
}

async fn recover(watchdog: &mut Watchdog, services: Option<&native_services::Services>) -> ! {
    native_services::begin_recovery();
    xlink_transport::revoke();
    #[cfg(feature = "independent-littlefs")]
    independent_littlefs::retire();
    #[cfg(feature = "pio-usb-host")]
    if let Some(owner) = services.and_then(native_services::Services::hid_owner)
        && usb_host::stop_owner(owner, false)
    {
        usb_host::wait_for_state(littledors_runtime::lifecycle::State::Quiescent).await;
    }
    #[cfg(not(feature = "pio-usb-host"))]
    let _ = services;
    hardware_resources::disable();
    watchdog.trigger_reset();
    core::future::pending().await
}

#[cfg(all(feature = "independent-littlefs", any(feature = "legacy-ro-mount", feature = "core-512k")))]
compile_error!("Independent LittleFS requires the experimental 256 KiB non-legacy root");

#[cfg(feature = "independent-littlefs")]
mod independent_littlefs;

#[cfg(feature = "independent-littlefs")]
async fn mount_root(
    _spawner: Spawner,
    _flash: Peri<'static, FLASH>,
) -> Result<(), littledors_storage::VfsError> {
    #[cfg(feature = "independent-lfs-qualification")]
    independent_littlefs::qualify(feed_foreground_watchdog)?;
    independent_littlefs::start()
}

#[embassy_executor::task]
async fn usb_console(
    usb: Peri<'static, USB>,
    reset: &'static [u8],
    status: &'static [u8],
    mut shell: Option<Console>,
    plan: Option<littledors_usb::bridge::Plan>,
    #[cfg(feature = "pio-usb-host")] hid_control: Option<usb_host::Control>,
) -> ! {
    // Embassy example IDs, for bench builds only.
    #[cfg(feature = "usbfile")]
    let worker = shell.as_ref().and_then(Console::usbfile_worker).filter(|_| {
        plan.is_none_or(|p| p.msc().is_none() || p.cdc().is_some())
    });
    #[cfg(feature = "usbfile")]
    let product_id = if worker.is_some() { 0xcaff } else { 0xcafe };
    #[cfg(not(feature = "usbfile"))]
    let product_id = 0xcafe;
    let mut config = Config::new(0xc0de, product_id);
    config.product = Some("LittleDOʳS");
    config.max_packet_size_0 = PACKET_SIZE as u8;
    let mut config_desc = [0; if cfg!(feature = "remote-maintenance") { 216 } else if cfg!(feature = "usbfile") { 192 } else { 128 }];
    let mut bos_desc = [0; 64];
    #[cfg(feature = "remote-maintenance")]
    let mut msos = [0; 192];
    #[cfg(feature = "remote-maintenance")]
    let mut reset_interface = maintenance::ResetInterface(0);
    let mut control = [0; PACKET_SIZE];
    let mut state = State::new();
    #[cfg(feature = "usbfile")]
    let mut file_state = State::new();
    let endpoints = plan.and_then(|plan| plan.msc());
    let link = usb_device::Link::new(endpoints);
    let mut handler = usb_device::DeviceHandler::new(&link);
    let mut builder = Builder::new(
        usb_device::DeviceDriver::new(Driver::new(usb, UsbIrqs), &link),
        config,
        &mut config_desc,
        &mut bos_desc,
        #[cfg(not(feature = "remote-maintenance"))]
        &mut [],
        #[cfg(feature = "remote-maintenance")]
        &mut msos,
        &mut control,
    );
    let mut cdc = (endpoints.is_none() || plan.is_some_and(|plan| plan.cdc().is_some()))
        .then(|| CdcAcmClass::new(&mut builder, &mut state, PACKET_SIZE as u16));
    let msc = endpoints.map(|endpoints| usb_device::MscClass::new(&mut builder, &link, endpoints));
    #[cfg(feature = "usbfile")]
    let file_cdc = worker.map(|worker| {
        (CdcAcmClass::new(&mut builder, &mut file_state, PACKET_SIZE as u16), worker)
    });
    #[cfg(feature = "remote-maintenance")]
    if endpoints.is_none() {
        builder.msos_descriptor(0x0603_0000, 0x20);
        let mut function = builder.function(0xff, 0, 1);
        use embassy_usb::msos::{CompatibleIdFeatureDescriptor, PropertyData, RegistryPropertyFeatureDescriptor};
        function.msos_feature(CompatibleIdFeatureDescriptor::new("WINUSB", ""));
        function.msos_feature(RegistryPropertyFeatureDescriptor::new(
            "DeviceInterfaceGUIDs",
            PropertyData::RegMultiSz(&["{bc7398c1-73cd-4cb7-98b8-913a8fca7bf6}"]),
        ));
        let mut interface = function.interface();
        reset_interface.0 = interface.interface_number().into();
        interface.alt_setting(0xff, 0, 1, None);
        drop(function);
        builder.handler(&mut reset_interface);
    }
    builder.handler(&mut handler);
    let mut device = builder.build();
    #[cfg(feature = "console-integration")]
    let mut route = console_transport::Route::new();
    let console = async {
        let Some(cdc) = cdc.as_mut() else {
            return core::future::pending::<()>().await;
        };
        let mut packet = [0; PACKET_SIZE];
        #[cfg(all(not(feature = "interactive-console"), any(feature = "picocalc", feature = "kagura-display")))]
        let mut local = picocalc_console::Local::new(shell.as_ref());
        loop {
            #[cfg(all(not(feature = "interactive-console"), any(feature = "picocalc", feature = "kagura-display")))]
            let epoch = loop {
                use embassy_futures::select::{Either, select};
                let connected = async {
                    let epoch = link.wait_session().await;
                    cdc.wait_connection().await;
                    if cdc.dtr() {
                        epoch
                    } else {
                        core::future::pending().await
                    }
                };
                match select(connected, Timer::after_millis(1)).await {
                    Either::First(epoch) => break epoch,
                    Either::Second(()) => {
                        if let Some(shell) = shell.as_mut() {
                            local.turn(shell);
                        }
                    }
                }
            };
            #[cfg(all(not(feature = "maintenance-safe-first"), feature = "interactive-console", any(feature = "picocalc", feature = "kagura-display")))]
            let epoch = {
                use embassy_futures::select::{Either, select};
                let connected = async {
                    let epoch = link.wait_session().await;
                    cdc.wait_connection().await;
                    while !cdc.dtr() {
                        if link.wait_session().await != epoch {
                            return None;
                        }
                        Timer::after_millis(1).await;
                    }
                    Some(epoch)
                };
                let local = async {
                    if let Some(shell) = shell.as_mut() {
                        picocalc_console::interactive(shell).await;
                    }
                    core::future::pending::<()>().await
                };
                let Either::First(Some(epoch)) = select(connected, local).await else { continue };
                epoch
            };
            // The dedicated qualification image uses the headless CDC flow.
            #[cfg(any(feature = "maintenance-safe-first", not(any(feature = "picocalc", feature = "kagura-display"))))]
            let epoch = link.wait_session().await;
            let session = async {
                #[cfg(any(feature = "maintenance-safe-first", not(any(feature = "picocalc", feature = "kagura-display"))))]
                cdc.wait_connection().await;
                #[cfg(feature = "console-integration")]
                if shell.is_some() && !route.connect() {
                    return;
                }
                let greeting = async {
                    cdc.write_packet("LittleDOʳS USB CDC\r\n".as_bytes())
                        .await
                        .is_ok()
                        && cdc.write_packet(reset).await.is_ok()
                        && cdc.write_packet(status).await.is_ok()
                };
                #[cfg(all(not(feature = "maintenance-safe-first"), any(feature = "picocalc", feature = "kagura-display")))]
                let greeted = embassy_time::with_timeout(Duration::from_millis(50), greeting)
                    .await
                    .unwrap_or(false);
                #[cfg(any(feature = "maintenance-safe-first", not(any(feature = "picocalc", feature = "kagura-display"))))]
                let greeted = greeting.await;
                if !greeted {
                    // A host may leave the initial IN packet unread and send
                    // a command as its first I/O. Keep servicing OUT in the
                    // live configuration instead of parking until USB reset.
                    if !cdc.dtr() {
                        return;
                    }
                }
                if let Some(shell) = shell.as_mut() {
                    shell_session(
                        cdc,
                        shell,
                        #[cfg(feature = "console-integration")]
                        &mut route,
                        #[cfg(feature = "pio-usb-host")]
                        hid_control,
                    )
                    .await;
                    return;
                }
                #[cfg(feature = "remote-maintenance")]
                {
                    let mut commands = maintenance::Console::new();
                    let mut line = [0u8; 32];
                    let mut len = 0;
                    let mut overflow = false;
                    while let Ok(length) = cdc.read_packet(&mut packet).await {
                        for &byte in &packet[..length] {
                            if matches!(byte, b'\r' | b'\n') {
                                if len != 0 && !overflow {
                                    let reply = core::str::from_utf8(&line[..len]).ok()
                                        .and_then(|line| commands.command(line));
                                    let _ = cdc.write_packet(reply.unwrap_or(b"REBOOT | REBOOT SAFE | BOOTSEL\r\n")).await;
                                } else if overflow {
                                    commands = maintenance::Console::new();
                                }
                                len = 0;
                                overflow = false;
                            } else if let Some(slot) = line.get_mut(len) {
                                *slot = byte;
                                len += 1;
                            } else {
                                overflow = true;
                            }
                        }
                    }
                }
                #[cfg(all(feature = "pico-w-hw", not(feature = "remote-maintenance")))]
                {
                    let mut cmd_buf = [0u8; 64];
                    let mut cmd_len = 0usize;
                    while let Ok(length) = cdc.read_packet(&mut packet).await {
                        if cdc.write_packet(&packet[..length]).await.is_err() {
                            return;
                        }
                        if length == PACKET_SIZE && cdc.write_packet(&[]).await.is_err() {
                            return;
                        }
                        for &b in &packet[..length] {
                            if b == b'\r' || b == b'\n' {
                                if let Ok(s) = core::str::from_utf8(&cmd_buf[..cmd_len]) {
                                    let s = s.trim();
                                    if s.eq_ignore_ascii_case("PEEK") {
                                        let hdr = unsafe { core::slice::from_raw_parts(0x1004_0000 as *const u8, 32) };
                                        let mut msg = [0u8; 96];
                                        let mut pos = 0;
                                        for &x in hdr {
                                            msg[pos] = b"0123456789abcdef"[(x >> 4) as usize];
                                            msg[pos + 1] = b"0123456789abcdef"[(x & 0xf) as usize];
                                            pos += 2;
                                        }
                                        msg[pos] = b'\r';
                                        msg[pos + 1] = b'\n';
                                        let _ = send_response(cdc, &msg[..pos + 2]).await;
                                    } else if s.eq_ignore_ascii_case("HW7") {
                                        let mut out_buf = [0u8; RESPONSE_BYTES];
                                        let mut out = ShellOutput::new(&mut out_buf);
                                        pico_w_hw7::run(&mut out);
                                        let _ = send_response(cdc, out.bytes()).await;
                                    } else if s.eq_ignore_ascii_case("BOOTSEL") {
                                        let _ = cdc.write_packet(b"\r\nentering BOOTSEL...\r\n").await;
                                        embassy_time::Timer::after_millis(80).await;
                                        embassy_rp::rom_data::reset_to_usb_boot(0, 0);
                                    } else if s.eq_ignore_ascii_case("REBOOT") {
                                        let _ = cdc.write_packet(b"\r\nrebooting...\r\n").await;
                                        embassy_time::Timer::after_millis(80).await;
                                        embassy_rp::pac::WATCHDOG.scratch0().write_value(0x4C44_5242);
                                        cortex_m::peripheral::SCB::sys_reset();
                                    } else if s.eq_ignore_ascii_case("WDTFAULT") {
                                        let _ = cdc.write_packet(b"\r\ntriggering watchdog...\r\n").await;
                                        embassy_time::Timer::after_millis(80).await;
                                        cortex_m::interrupt::disable();
                                        loop {
                                            core::hint::spin_loop();
                                        }
                                    }
                                }
                                cmd_len = 0;
                            } else if cmd_len < cmd_buf.len() {
                                cmd_buf[cmd_len] = b;
                                cmd_len += 1;
                            }
                        }
                    }
                }
                #[cfg(not(any(feature = "pico-w-hw", feature = "remote-maintenance")))]
                while let Ok(length) = cdc.read_packet(&mut packet).await {
                    if cdc.write_packet(&packet[..length]).await.is_err() {
                        return;
                    }
                    // A full-size packet requires a ZLP to terminate the USB transfer.
                    if length == PACKET_SIZE && cdc.write_packet(&[]).await.is_err() {
                        return;
                    }
                }
            };
            // The RP USB OUT future can remain armed after endpoint disable.
            // Cancel the entire CDC session when the device configuration ends.
            embassy_futures::select::select(link.session_ended(epoch), session).await;
            #[cfg(feature = "console-integration")]
            route.stop_uart().await;
            #[cfg(all(not(feature = "interactive-console"), any(feature = "picocalc", feature = "kagura-display")))]
            loop {
                use embassy_futures::select::{Either, select};
                match select(link.session_ended(epoch), Timer::after_millis(1)).await {
                    Either::First(()) => break,
                    Either::Second(()) => {
                        if let Some(shell) = shell.as_mut() {
                            local.turn(shell);
                        }
                    }
                }
            }
            #[cfg(all(feature = "interactive-console", any(feature = "picocalc", feature = "kagura-display")))]
            link.session_ended(epoch).await;
            #[cfg(not(any(feature = "picocalc", feature = "kagura-display")))]
            link.session_ended(epoch).await;
            #[cfg(feature = "console-integration")]
            route.disconnect();
        }
    };
    let storage = async {
        if let Some(msc) = msc {
            msc.run().await;
        }
        core::future::pending::<()>().await
    };
    #[cfg(feature = "usbfile")]
    let storage = embassy_futures::join::join(storage, async {
        if let Some((cdc, worker)) = file_cdc {
            usbfile::run(cdc, &link, worker).await;
        }
        core::future::pending::<()>().await;
    });
    embassy_futures::join::join3(device.run(), console, storage)
        .await
        .0
}

type Cdc<'d> = CdcAcmClass<'d, usb_device::DeviceDriver<'d, Driver<'d, USB>>>;

#[cfg(not(feature = "console-integration"))]
async fn send_response<'d>(cdc: &mut Cdc<'d>, response: &[u8]) -> bool {
    for packet in response.chunks(PACKET_SIZE) {
        if cdc.write_packet(packet).await.is_err() {
            return false;
        }
    }
    !response.len().is_multiple_of(PACKET_SIZE) || cdc.write_packet(&[]).await.is_ok()
}

#[cfg(feature = "pio-usb-host")]
fn hid_command(line: &str) -> Option<bool> {
    let mut words = line.split_ascii_whitespace();
    if !words.next()?.eq_ignore_ascii_case("SERVICES")
        || !words.next()?.eq_ignore_ascii_case("USBHID")
    {
        return None;
    }
    let action = words.next()?;
    if words.next().is_some() {
        return None;
    }
    if action.eq_ignore_ascii_case("START") {
        Some(true)
    } else if action.eq_ignore_ascii_case("STOP") {
        Some(false)
    } else {
        None
    }
}

async fn shell_session<'d>(
    cdc: &mut Cdc<'d>,
    shell: &mut Console,
    #[cfg(feature = "console-integration")] route: &mut console_transport::Route,
    #[cfg(feature = "pio-usb-host")] hid_control: Option<usb_host::Control>,
) {
    let mut packet = [0; PACKET_SIZE];
    let mut line = [0; 256];
    let mut len = 0;
    let mut overflow = false;
    let mut last_was_cr = false;
    #[cfg(feature = "remote-maintenance")]
    let mut maintenance_commands = maintenance::Console::new();
    #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
    let mut from_local = false;
    let mut buffer = [0; RESPONSE_BYTES];
    let mut response = ShellOutput::new(&mut buffer);
    shell.prompt(&mut response);
    #[cfg(all(
        feature = "display-shell",
        not(any(feature = "picocalc", feature = "kagura-display"))
    ))]
    crate::display_abi::mirror(shell, response.bytes(), true);
    #[cfg(feature = "console-integration")]
    let delivered = route.write(cdc, response.bytes()).await;
    #[cfg(not(feature = "console-integration"))]
    let delivered = send_response(cdc, response.bytes()).await;
    if !delivered {
        return;
    }
    #[cfg(feature = "pio-usb-host")]
    let mut keys = usb_host::ShellKeys::new();
    #[cfg_attr(not(feature = "console-integration"), allow(unused_labels))]
    'packets: loop {
        let cdc_input = async {
            #[cfg(all(not(feature = "interactive-console"), any(feature = "picocalc", feature = "kagura-display")))]
            let (read, local_key) = {
                use embassy_futures::select::{Either, select};
                loop {
                    match select(cdc.read_packet(&mut packet), Timer::after_millis(1)).await {
                        Either::First(read) => break (read, false),
                        Either::Second(()) => {
                            if let Some(byte) = picocalc_console::key(shell) {
                                packet[0] = byte;
                                break (Ok(1), true);
                            }
                        }
                    }
                }
            };
            #[cfg(all(feature = "interactive-console", any(feature = "picocalc", feature = "kagura-display")))]
            let (read, local_key) = (cdc.read_packet(&mut packet).await, false);
            #[cfg(feature = "pio-usb-host")]
            let (read, local_key) = if hardware_resources::input_route()
                == littledors_runtime::io_map::InputRoute::Shell
            {
                use embassy_futures::select::{Either, select};
                match select(cdc.read_packet(&mut packet), keys.next()).await {
                    Either::First(read) => (read, false),
                    Either::Second(byte) => {
                        packet[0] = byte;
                        (Ok(1), true)
                    }
                }
            } else {
                (cdc.read_packet(&mut packet).await, false)
            };
            #[cfg(all(
                not(feature = "pio-usb-host"),
                not(feature = "hd-host-legacy"),
                not(any(feature = "picocalc", feature = "kagura-display"))
            ))]
            let (read, local_key) = (cdc.read_packet(&mut packet).await, false);
            #[cfg(all(feature = "hd-host-legacy", not(feature = "kagura-display")))]
            let (read, local_key) = {
                use embassy_futures::select::{Either, select};
                match select(cdc.read_packet(&mut packet), hd_host::next()).await {
                    Either::First(read) => (read, false),
                    Either::Second(byte) => {
                        packet[0] = byte;
                        (Ok(1), true)
                    }
                }
            };
            (read.ok(), local_key)
        };
        #[cfg(all(feature = "console-integration", not(feature = "interactive-console")))]
        let (read, local_key) = if route.on_cdc() {
            cdc_input.await
        } else {
            drop(cdc_input);
            (route.read_uart(&mut packet).await, false)
        };
        #[cfg(all(feature = "console-integration", feature = "interactive-console"))]
        let (read, local_key) = if route.on_cdc() {
            with_console_services(cdc_input, shell).await
        } else {
            drop(cdc_input);
            (with_console_services(route.read_uart(&mut packet), shell).await, false)
        };
        #[cfg(all(not(feature = "console-integration"), feature = "interactive-console"))]
        let (read, local_key) = with_console_services(cdc_input, shell).await;
        #[cfg(all(not(feature = "console-integration"), not(feature = "interactive-console")))]
        let (read, local_key) = cdc_input.await;
        let Some(count) = read else { break };
        #[cfg(feature = "console-integration")]
        if route.on_cdc() && !local_key && route.receive(&mut packet[..count]).is_none() {
            return;
        }

        #[cfg(feature = "foreground-wait")]
        let mut consumed_by_app = false;
        #[allow(unused_variables)]
        for (packet_index, &byte) in packet[..count].iter().enumerate() {
            if byte == b'\n' && last_was_cr {
                last_was_cr = false;
                continue;
            }
            last_was_cr = byte == b'\r';
            if byte == b'\r' || byte == b'\n' {
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                crate::display_abi::mirror(shell, b"\r\n", false);
                let mut response = ShellOutput::new(&mut buffer);
                use core::fmt::Write as _;
                #[cfg(feature = "remote-maintenance")]
                if maintenance::pending() { return; }
                let result = core::str::from_utf8(&line[..len]);
                #[cfg(feature = "remote-maintenance")]
                let maintenance_reply = if overflow {
                    maintenance_commands = maintenance::Console::new();
                    None
                } else {
                    result.as_ref().ok().and_then(|input| maintenance_commands.command(input))
                };
                match result {
                    #[cfg(feature = "remote-maintenance")]
                    Ok(_) if let Some(reply) = maintenance_reply => {
                        let _ = response.push(reply);
                    }
                    #[cfg(feature = "pico-w-hw")]
                    Ok(input) if !overflow && input.trim().eq_ignore_ascii_case("BOOTSEL") => {
                        let _ = send_response(cdc, b"entering BOOTSEL...\r\n").await;
                        embassy_time::Timer::after_millis(80).await;
                        embassy_rp::rom_data::reset_to_usb_boot(0, 0);
                    }
                    #[cfg(feature = "pico-w-hw")]
                    Ok(input) if !overflow && input.trim().eq_ignore_ascii_case("WDTFAULT") => {
                        let _ = send_response(cdc, b"triggering watchdog...\r\n").await;
                        embassy_time::Timer::after_millis(80).await;
                        cortex_m::interrupt::disable();
                        loop {
                            core::hint::spin_loop();
                        }
                    }
                    #[cfg(feature = "pico-w-hw")]
                    Ok(input) if !overflow && input.trim().eq_ignore_ascii_case("HW7") => {
                        pico_w_hw7::run(&mut response);
                    }
                    #[cfg(feature = "pico-w-hw")]
                    Ok(input)
                        if !overflow
                            && (input.trim().eq_ignore_ascii_case("SYSINFO")
                                || input.trim().len() >= 3 && input.trim()[..3].eq_ignore_ascii_case("LFS")
                                || input.trim().len() >= 2 && input.trim()[..2].eq_ignore_ascii_case("MD")) =>
                    {
                        shell.execute_builtin(input, &mut response);
                    }
                    #[cfg(feature = "pico-w-hw")]
                    Ok(input) if !overflow && input.trim().eq_ignore_ascii_case("REBOOT") => {
                        let _ = send_response(cdc, b"rebooting...\r\n").await;
                        embassy_time::Timer::after_millis(80).await;
                        embassy_rp::pac::WATCHDOG.scratch0().write_value(0x4C44_5242);
                        cortex_m::peripheral::SCB::sys_reset();
                    }
                    #[cfg(feature = "console-integration")]
                    Ok(input) if !overflow && input.eq_ignore_ascii_case("CONSOLE") => {
                        route.describe(&mut response);
                    }
                    #[cfg(feature = "console-integration")]
                    Ok(input) if !overflow && input.eq_ignore_ascii_case("CONSOLE UART") => {
                        #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                        let local_key = local_key || from_local;
                        if local_key || !route.switch_uart() {
                            let _ = response.write_str("Console unavailable\r\n");
                        } else {
                            len = 0;
                            last_was_cr = false;
                            #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                            {
                                from_local = false;
                            }
                            let _ = response.write_str("Console UART\r\n");
                            shell.prompt(&mut response);
                            #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
                            crate::display_abi::mirror(shell, response.bytes(), true);
                            if !route.write(cdc, response.bytes()).await {
                                return;
                            }
                            continue 'packets;
                        }
                    }
                    #[cfg(feature = "foreground-wait")]
                    Ok(input) if !overflow && Console::wait_path(input).is_some() => {
                        use native_probe::interactive::Transfer;
                        let path = Console::wait_path(input).unwrap_or_default();
                        let mut tail = &packet[packet_index + 1..count];
                        let mut skip_lf = byte == b'\r';
                        let mut transfer = async |operation: Transfer<'_>| {
                            match operation {
                                Transfer::Read(buffer) => {
                                    let len = if !tail.is_empty() {
                                        let len = tail.len();
                                        buffer[..len].copy_from_slice(tail);
                                        tail = &[];
                                        len
                                    } else {
                                        #[cfg(feature = "console-integration")]
                                        {
                                            if route.on_cdc() {
                                                let len = cdc.read_packet(buffer).await.ok()?;
                                                route.receive(&mut buffer[..len])?;
                                                len
                                            } else {
                                                route.read_uart(buffer).await?
                                            }
                                        }
                                        #[cfg(not(feature = "console-integration"))]
                                        cdc.read_packet(buffer).await.ok()?
                                    };
                                    if len != 0 && core::mem::take(&mut skip_lf) && buffer[0] == b'\n' {
                                        buffer.copy_within(1..len, 0);
                                        Some(len - 1)
                                    } else {
                                        Some(len)
                                    }
                                }
                                Transfer::Write(bytes) => {
                                    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                                    crate::display_abi::mirror(shell, bytes, false);
                                    #[cfg(feature = "console-integration")]
                                    let sent = route.write(cdc, bytes).await;
                                    #[cfg(not(feature = "console-integration"))]
                                    let sent = send_response(cdc, bytes).await;
                                    sent.then_some(bytes.len())
                                }
                            }
                        };
                        shell.wait_app(path, &mut response, &mut transfer).await;
                        last_was_cr = false;
                        consumed_by_app = true;
                    }
                    Ok(input) if !overflow => {
                        #[cfg(feature = "pio-usb-host")]
                        if let Some(control) = hid_control
                            && let Some(start_requested) = hid_command(input)
                        {
                            let message = if local_key || from_local {
                                "Error: USBHID management requires CDC\r\n"
                            } else {
                                control.command(start_requested).await
                            };
                            let _ = response.write_str(message);
                        } else {
                            #[cfg(not(feature = "interactive-console"))]
                            shell.execute(input, &mut response, false);
                            #[cfg(feature = "interactive-console")]
                            shell.cooperative(input, &mut response).await;
                        }
                        #[cfg(all(not(feature = "pio-usb-host"), not(feature = "interactive-console")))]
                        shell.execute(input, &mut response, false);
                        #[cfg(all(not(feature = "pio-usb-host"), feature = "interactive-console"))]
                        shell.cooperative(input, &mut response).await;
                    }
                    _ => {
                        let _ = response.write_str("Error: line limit or encoding\r\n");
                    }
                }
                len = 0;
                overflow = false;
                #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                {
                    from_local = false;
                }
                shell.prompt(&mut response);
                #[cfg(any(feature = "display-shell", feature = "kagura-display"))]
                crate::display_abi::mirror(shell, response.bytes(), false);
                // Give device.run() a turn to observe a reset latched during STEP.
                #[cfg(feature = "console-integration")]
                embassy_futures::yield_now().await;
                #[cfg(feature = "console-integration")]
                let delivered = route.write(cdc, response.bytes()).await;
                #[cfg(not(feature = "console-integration"))]
                let delivered = send_response(cdc, response.bytes()).await;
                if !delivered {
                    return;
                }
                #[cfg(feature = "foreground-wait")]
                if consumed_by_app {
                    break;
                }
            } else if (local_key || cfg!(feature = "interactive-console"))
                && (byte == 8 || cfg!(feature = "interactive-console") && byte == 127)
            {
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if len != 0 {
                    crate::display_abi::mirror(shell, &[8], false);
                }
                #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                {
                    from_local |= len != 0;
                }
                len = len.saturating_sub(1);
                #[cfg(feature = "interactive-console")]
                while len != 0 && line[len] & 0xc0 == 0x80 {
                    len -= 1;
                }
            } else if (local_key || cfg!(feature = "interactive-console")) && byte == 3 {
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                picocalc_console::prompt(shell, b"^C\r\n");
                len = 0;
                overflow = false;
                #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                {
                    from_local = false;
                }
            } else if cfg!(feature = "kagura-display") && local_key && byte == 27 {
                continue;
            } else if len < line.len() {
                #[cfg(any(feature = "pio-usb-host", feature = "console-integration"))]
                {
                    from_local |= local_key;
                }
                line[len] = byte;
                len += 1;
                #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
                if byte.is_ascii_graphic() || byte == b' ' {
                    crate::display_abi::mirror(shell, &[byte], false);
                }
            } else {
                overflow = true;
            }
        }
    }
}

#[cfg(feature = "interactive-console")]
async fn with_console_services<T>(input: impl core::future::Future<Output = T>, shell: &Console) -> T {
    use embassy_futures::select::{Either, select};
    let pump = async {
        loop {
            embassy_time::Timer::after_millis(1).await;
            shell.poll_services();
        }
    };
    match select(input, pump).await {
        Either::First(value) => value,
        Either::Second(value) => match value {},
    }
}

#[cfg(feature = "experimental-net-abi")]
mod net_core_abi;
