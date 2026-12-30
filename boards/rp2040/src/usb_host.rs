use core::cell::RefCell;

use critical_section::Mutex;
use embassy_executor::Spawner;
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use embassy_rp::{
    Peri, bind_interrupts,
    interrupt::typelevel::{Interrupt, PIO0_IRQ_0},
    pac::{IO_BANK0, PADS_BANK0, RESETS},
    peripherals::{PIN_6, PIN_7, PIO0},
    pio::InterruptHandler,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::{Duration, Timer, with_timeout};
use embassy_usb_driver::{
    Direction, EndpointAddress, EndpointInfo, EndpointType,
    host::{DeviceEvent, UsbHostAllocator, UsbHostController, UsbPipe, pipe},
};
use embassy_usb_host::{
    BusRoute, BusState, class::hid::ReportDescriptor, handler::EnumerationInfo,
};
use littledors_runtime::lifecycle::{Lifecycle, Session, State};
use littledors_sdk::{INVALID, NO_RESOURCE};
use littledors_usb::hid::{Address, BootInterface, BootInterfaces, Event, Host, Input, Protocol};
use littledors_usb::input;
use rp_pio_usb_host::{Bus, Pulldown};

use defmt_rtt as _;

bind_interrupts!(struct HostIrq {
    PIO0_IRQ_0 => InterruptHandler<PIO0>;
});

struct Pins {
    pio: Peri<'static, PIO0>,
    dp: Peri<'static, PIN_6>,
    dm: Peri<'static, PIN_7>,
}

static PINS: Mutex<RefCell<Option<Pins>>> = Mutex::new(RefCell::new(None));
static LIFECYCLE: Mutex<RefCell<Lifecycle>> = Mutex::new(RefCell::new(Lifecycle::new()));
static START: Signal<CriticalSectionRawMutex, (Session, bool)> = Signal::new();
static STOP: Signal<CriticalSectionRawMutex, Session> = Signal::new();
static RETIRE: Mutex<RefCell<Option<Session>>> = Mutex::new(RefCell::new(None));
static INPUT: Mutex<RefCell<Option<Input>>> = Mutex::new(RefCell::new(None));
static EVENTS: Mutex<RefCell<Option<input::Queue>>> = Mutex::new(RefCell::new(None));

pub(crate) fn events<R>(use_queue: impl FnOnce(&mut input::Queue) -> R) -> Option<R> {
    critical_section::with(|cs| EVENTS.borrow_ref_mut(cs).as_mut().map(use_queue))
}

pub(crate) struct ShellKeys {
    keyboard: Option<u32>,
    modifiers: u8,
    caps: bool,
}

impl ShellKeys {
    pub(crate) fn new() -> Self {
        if crate::hardware_resources::input_route() == littledors_runtime::io_map::InputRoute::Shell
        {
            events(|queue| queue.reset_stream());
        }
        Self {
            keyboard: None,
            modifiers: 0,
            caps: false,
        }
    }

    pub(crate) async fn next(&mut self) -> u8 {
        loop {
            while let Some(event) = events(|queue| queue.pop()).flatten() {
                match event {
                    input::Event::Connected {
                        generation,
                        device: Protocol::Keyboard,
                    } => {
                        self.keyboard = Some(generation);
                        self.modifiers = 0;
                    }
                    input::Event::Disconnected {
                        device: Protocol::Keyboard,
                        ..
                    } => {
                        self.keyboard = None;
                        self.modifiers = 0;
                    }
                    input::Event::Overflow => {
                        self.keyboard = events(|queue| queue.keyboard_generation()).flatten();
                        self.modifiers = 0;
                        return 3;
                    }
                    input::Event::Modifiers { generation, state }
                        if self.keyboard == Some(generation) =>
                    {
                        self.modifiers = state;
                    }
                    input::Event::Key {
                        generation,
                        usage,
                        down: true,
                    } if self.keyboard == Some(generation) => {
                        if usage == 0x39 {
                            self.caps = !self.caps;
                        } else if usage == 6 && self.modifiers & 0x11 != 0 {
                            return 3;
                        } else if self.modifiers & 0x11 == 0 {
                            let byte = littledors_xlink::hd::jis_keycode(
                                usage,
                                self.modifiers & 0x22 != 0,
                                self.caps,
                            );
                            if matches!(byte, 8 | 13 | 32..=126) {
                                return byte;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Timer::after_millis(5).await;
        }
    }
}

pub fn reserve(pio: Peri<'static, PIO0>, dp: Peri<'static, PIN_6>, dm: Peri<'static, PIN_7>) {
    critical_section::with(|cs| {
        let mut pins = PINS.borrow_ref_mut(cs);
        assert!(pins.is_none());
        *pins = Some(Pins { pio, dp, dm });
    });
}

pub(crate) fn available() -> bool {
    critical_section::with(|cs| match LIFECYCLE.borrow_ref(cs).state() {
        State::Unloaded => PINS.borrow_ref(cs).is_some(),
        State::Quiescent => true,
        _ => false,
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Control {
    spawner: Spawner,
    owner: u32,
    swapped: bool,
}

impl Control {
    pub(crate) fn new(spawner: Spawner, owner: u32, swapped: bool) -> Self {
        Self {
            spawner,
            owner,
            swapped,
        }
    }

    pub(crate) async fn start(self) -> Result<Session, i32> {
        // A failed hardware INIT retires the class claims after quiescence.
        // Only the control built from the committed boot plan can renew them.
        if critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state() == State::Quiescent) {
            let status = crate::hardware_resources::hold_usb(self.owner, 1);
            if status != 0 {
                return Err(status);
            }
        }
        let session = start(self.spawner, self.owner, self.swapped)?;
        if wait_for_state(State::Running(session)).await {
            Ok(session)
        } else {
            stop_owner(self.owner, false);
            Err(littledors_sdk::IO)
        }
    }

    async fn stop(self) -> bool {
        if stop_owner(self.owner, false) {
            wait_for_state(State::Quiescent).await
        } else {
            critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state() == State::Quiescent)
        }
    }

    pub(crate) async fn command(self, start_requested: bool) -> &'static str {
        if start_requested {
            match self.start().await {
                Ok(_) => "USBHID running\r\n",
                Err(littledors_sdk::BUSY) => "Error: USBHID busy\r\n",
                Err(_) => "Error: USBHID start failed\r\n",
            }
        } else if self.stop().await {
            "USBHID stopped\r\n"
        } else {
            "Error: USBHID stop unconfirmed\r\n"
        }
    }
}

pub(crate) fn start(spawner: Spawner, owner: u32, swapped: bool) -> Result<Session, i32> {
    if !crate::hardware_resources::holds(
        owner,
        littledors_runtime::resources::Id(littledors_sdk::resource::USB, 1),
    ) {
        return Err(NO_RESOURCE);
    }
    let session = critical_section::with(|cs| {
        let mut lifecycle = LIFECYCLE.borrow_ref_mut(cs);
        if lifecycle.state() == State::Unloaded {
            if PINS.borrow_ref(cs).is_none() {
                return Err(NO_RESOURCE);
            }
            spawner.spawn(worker().map_err(|_| NO_RESOURCE)?);
        }
        lifecycle.begin(owner)
    })?;
    START.signal((session, swapped));
    Ok(session)
}

/// Close the software admission gate synchronously. The worker owns PIO until
/// it acknowledges STOP. DEINIT defers retirement of the pinned leases.
pub(crate) fn stop_owner(owner: u32, retire: bool) -> bool {
    critical_section::with(|cs| {
        let mut lifecycle = LIFECYCLE.borrow_ref_mut(cs);
        let session = match lifecycle.state() {
            State::Initializing(session) | State::Running(session) | State::Stopping(session)
                if session.owner == owner =>
            {
                session
            }
            State::Quarantined(session) if session.owner == owner => return true,
            _ => return false,
        };
        if retire {
            *RETIRE.borrow_ref_mut(cs) = Some(session);
        }
        if lifecycle.stop(session) {
            *INPUT.borrow_ref_mut(cs) = None;
            if let Some(queue) = EVENTS.borrow_ref_mut(cs).as_mut() {
                queue.disconnect_all();
                queue.reset_stream();
            }
            STOP.signal(session);
        }
        true
    })
}

pub(crate) fn read(selector: u32) -> i32 {
    critical_section::with(|cs| {
        INPUT
            .borrow_ref_mut(cs)
            .as_mut()
            .and_then(|input| input.read(selector))
            .unwrap_or(INVALID)
    })
}

fn publish(event: Option<Event>) {
    if let Some(event) = event {
        critical_section::with(|cs| {
            if let Some(input) = INPUT.borrow_ref_mut(cs).as_mut() {
                input.publish(event);
            }
        });
    }
}

fn disable_output() {
    PIO0_IRQ_0::disable();
    for pin in [6, 7] {
        PADS_BANK0.gpio(pin).modify(|pad| pad.set_od(true));
    }
}

#[embassy_executor::task]
async fn worker() {
    let Some(mut pins) = critical_section::with(|cs| PINS.borrow_ref_mut(cs).take()) else {
        return;
    };
    loop {
        let (session, swapped) = START.wait().await;
        let mut init_failed = false;
        if critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state())
            == State::Initializing(session)
        {
            RESETS.reset().modify(|r| r.set_pio0(false));
            let reset_ready = with_timeout(Duration::from_millis(1), async {
                while !RESETS.reset_done().read().pio0() {
                    Timer::after_micros(10).await;
                }
            })
            .await
            .is_ok();
            if !reset_ready {
                init_failed = true;
                stop_owner(session.owner, false);
            } else if critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state())
                == State::Initializing(session)
            {
                run_session(&mut pins, session, swapped).await;
            }
        }
        let stopped = STOP.wait().await;
        debug_assert_eq!(stopped, session);
        disable_output();
        for pin in [6, 7] {
            IO_BANK0.gpio(pin).ctrl().write(|ctrl| ctrl.set_funcsel(31));
        }
        RESETS.reset().modify(|r| r.set_pio0(true));
        let quiet = with_timeout(Duration::from_millis(1), async {
            while RESETS.reset_done().read().pio0() {
                Timer::after_micros(10).await;
            }
        })
        .await
        .is_ok()
            && [6, 7]
                .into_iter()
                .all(|pin| PADS_BANK0.gpio(pin).read().od());
        PIO0_IRQ_0::unpend();
        let retire = critical_section::with(|cs| {
            LIFECYCLE.borrow_ref_mut(cs).stopped(session, quiet);
            quiet && RETIRE.borrow_ref_mut(cs).take() == Some(session)
        });
        if retire {
            crate::hardware_resources::retire(session.owner);
        } else if quiet && init_failed {
            crate::hardware_resources::retire_hid_claims(session.owner);
        }
    }
}

async fn run_session(pins: &mut Pins, session: Session, swapped: bool) {
    disable_output();
    let bus = if swapped {
        Bus::new(
            pins.pio.reborrow(),
            pins.dm.reborrow(),
            pins.dp.reborrow(),
            HostIrq,
            Pulldown::External,
        )
    } else {
        Bus::new(
            pins.pio.reborrow(),
            pins.dp.reborrow(),
            pins.dm.reborrow(),
            HostIrq,
            Pulldown::External,
        )
    };
    critical_section::with(|cs| {
        LIFECYCLE.borrow_ref_mut(cs).ready(session);
        *INPUT.borrow_ref_mut(cs) = Some(Input::default());
        EVENTS
            .borrow_ref_mut(cs)
            .get_or_insert_with(input::Queue::default);
    });
    for pin in [6, 7] {
        PADS_BANK0.gpio(pin).modify(|pad| pad.set_od(false));
    }
    select(
        async {
            STOP.wait().await;
            // A cancelled upstream reset future may leave SE0 driven.
            disable_output();
            STOP.signal(session);
        },
        join(bus.idle_task(), root_port(&bus)),
    )
    .await;
}

#[cfg(feature = "usb-host-lifecycle-test")]
pub(crate) async fn verify_restart(spawner: Spawner, owner: u32, swapped: bool) -> &'static [u8] {
    const FAILED: &[u8] = b"usb-host-lifecycle=failed\r\n";
    let mut previous = None;
    for (index, polarity) in [swapped, swapped, !swapped, swapped]
        .into_iter()
        .enumerate()
    {
        let Ok(session) = start(spawner, owner, polarity) else {
            return FAILED;
        };
        if previous == Some(session) || start(spawner, owner, polarity) != Err(littledors_sdk::BUSY)
        {
            return FAILED;
        }
        if !wait_for_state(State::Running(session)).await {
            if available() && start(spawner, owner, polarity) == Err(NO_RESOURCE) {
                return b"usb-host-lifecycle=init-rolled-back\r\n";
            }
            return FAILED;
        }
        let pio = embassy_rp::pac::PIO0;
        let dp = if polarity { 7 } else { 6 };
        let retire = index == 2;
        if pio.sm(1).pinctrl().read().in_base() != dp
            || !stop_owner(owner, retire)
            || read(0) != INVALID
            || start(spawner, owner, polarity) != Err(littledors_sdk::BUSY)
        {
            return FAILED;
        }
        if !wait_for_state(State::Quiescent).await {
            if critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state())
                == State::Quarantined(session)
                && start(spawner, owner, polarity) == Err(littledors_sdk::BUSY)
            {
                return b"usb-host-lifecycle=quarantined\r\n";
            }
            return FAILED;
        }
        if retire
            && (start(spawner, owner, polarity) != Err(NO_RESOURCE)
                || crate::hardware_resources::hold_usb(owner, 1) != 0)
        {
            return FAILED;
        }
        previous = Some(session);
    }
    b"usb-host-lifecycle=ok\r\n"
}

pub(crate) async fn wait_for_state(state: State) -> bool {
    with_timeout(Duration::from_millis(20), async {
        while critical_section::with(|cs| LIFECYCLE.borrow_ref(cs).state()) != state {
            Timer::after_micros(50).await;
        }
    })
    .await
    .is_ok()
}

async fn root_port(bus: &Bus<'_, PIO0>) {
    let mut port = bus.controller();
    loop {
        let DeviceEvent::Connected(speed) = port.wait_for_device_event().await else {
            continue;
        };
        // Retry one failed enumeration or terminal pipe error on a new bus
        // reset. Ordinary idle HID NAKs are handled by the driver as polling.
        for attempt in 0..2 {
            if attempt != 0 {
                port.bus_reset().await;
            }
            let outcome =
                select(port.wait_for_device_event(), enumerate_and_poll(bus, speed)).await;
            // A cancelled polling future has no access to the input ring.
            // Publish release and discard old relative movement in every case.
            publish(Some(Event::Keyboard(Default::default())));
            publish(Some(Event::MouseReset));
            critical_section::with(|cs| {
                if let Some(events) = EVENTS.borrow_ref_mut(cs).as_mut() {
                    events.disconnect_all();
                }
            });
            if matches!(outcome, Either::First(_)) {
                break;
            }
            if attempt == 1 {
                // A device that keeps failing must be unplugged.
                let _ = port.wait_for_device_event().await;
            }
        }
    }
}

async fn enumerate_and_poll(bus: &Bus<'_, PIO0>, speed: embassy_usb_driver::Speed) {
    // A fresh address allocator on every root reset also handles errors
    // midway through enumeration after an address has been reserved.
    let state = BusState::new();
    let (_, handle) = embassy_usb_host::bus(bus.controller(), &state);
    let mut configuration = [0; 512];
    let Ok(Ok((device, length))) = with_timeout(
        Duration::from_millis(1500),
        handle.enumerate(BusRoute::Direct(speed), &mut configuration),
    )
    .await
    else {
        return;
    };
    let configuration = &configuration[..length];
    let Ok(interfaces) = BootInterfaces::select(configuration) else {
        return;
    };
    if interfaces.keyboard.is_none() && interfaces.mouse.is_none() {
        return;
    }
    let keyboard = poll_interface(&handle, &device, configuration, interfaces.keyboard);
    let mouse = poll_interface(&handle, &device, configuration, interfaces.mouse);
    select(keyboard, mouse).await;
}

async fn poll_interface<'d, A: UsbHostAllocator<'d>>(
    allocator: &A,
    device: &EnumerationInfo,
    configuration: &[u8],
    interface: Option<BootInterface>,
) {
    let Some(interface) = interface else {
        return core::future::pending().await;
    };
    if device.speed() == embassy_usb_driver::Speed::Low && interface.packet_size > 8 {
        return;
    }
    let device_address = device.device_address;
    let control_endpoint = EndpointInfo {
        addr: EndpointAddress::from_parts(0, Direction::In),
        ep_type: EndpointType::Control,
        max_packet_size: u16::from(device.device_desc.max_packet_size0),
        interval_ms: 0,
    };
    let Ok(mut control) =
        allocator.alloc_pipe::<pipe::Control, pipe::InOut>(device_address, &control_endpoint, None)
    else {
        return;
    };
    let Some(length) = interface
        .report_descriptor_length(configuration)
        .filter(|&size| (1..=256).contains(&size))
    else {
        return;
    };
    let [lo, hi] = length.to_le_bytes();
    let request = [0x81, 6, 0, 0x22, interface.number, 0, lo, hi];
    let mut descriptor = [0; 256];
    let Ok(Ok(read)) = with_timeout(
        Duration::from_millis(400),
        control.control_in(&request, &mut descriptor[..usize::from(length)]),
    )
    .await
    else {
        return;
    };
    if read != usize::from(length)
        || ReportDescriptor::<16>::parse(&descriptor[..read])
            .fields()
            .next()
            .is_none()
    {
        return;
    }
    if !matches!(
        with_timeout(
            Duration::from_millis(400),
            control.control_out(&interface.select_boot_protocol(), &[]),
        )
        .await,
        Ok(Ok(()))
    ) {
        return;
    }
    let endpoint = EndpointInfo {
        addr: EndpointAddress::from(interface.input_endpoint),
        ep_type: EndpointType::Interrupt,
        max_packet_size: u16::from(interface.packet_size),
        interval_ms: interface.interval_ms,
    };
    let Ok(mut input) =
        allocator.alloc_pipe::<pipe::Interrupt, pipe::In>(device_address, &endpoint, None)
    else {
        return;
    };
    let address = Address {
        device: device_address,
        interface: interface.number,
    };
    let mut host = Host::default();
    publish(host.attach(address, interface.protocol));
    let generation = critical_section::with(|cs| {
        EVENTS
            .borrow_ref_mut(cs)
            .as_mut()?
            .attach(interface.protocol)
    });
    let mut packet = [0; 64];
    while let Ok(read) = input
        .request_in(&mut packet[..usize::from(interface.packet_size)])
        .await
    {
        let event = host.report(address, &packet[..read]);
        if let (Some(generation), Some(event)) = (generation, event) {
            critical_section::with(|cs| {
                if let Some(events) = EVENTS.borrow_ref_mut(cs).as_mut() {
                    events.report(generation, event);
                }
            });
        }
        publish(event);
        Timer::after_millis(u64::from(interface.interval_ms)).await;
    }
}

pub(crate) fn clear_raw_keys() {
    use core::sync::atomic::Ordering::Relaxed;
    let modifiers = events(|queue| {
        queue.clear_transitions();
        queue
            .keyboard_snapshot()
            .map_or(0, |report| report.modifiers)
    })
    .unwrap_or(0);
    RAW_MODIFIERS.store(modifiers, Relaxed);
}

static RAW_MODIFIERS: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub(crate) fn raw_key() -> (u32, bool) {
    use crate::input_abi::pack;
    use core::sync::atomic::Ordering::Relaxed;
    use littledors_sdk::input::*;
    let event = events(|queue| {
        while let Some(event) = queue.pop_preserving_keyboard() {
            let modifiers = RAW_MODIFIERS.load(Relaxed);
            let current = queue.keyboard_generation();
            return match event {
                input::Event::Connected {
                    generation,
                    device: Protocol::Keyboard,
                } if current == Some(generation) => pack(CONNECT, 0, 0, 0),
                input::Event::Disconnected {
                    device: Protocol::Keyboard,
                    ..
                } => u32::from(DISCONNECT),
                input::Event::Modifiers { generation, state } if current == Some(generation) => {
                    RAW_MODIFIERS.store(state, Relaxed);
                    pack(MODIFIERS, 0, state, 0)
                }
                input::Event::Key {
                    generation,
                    usage,
                    down,
                } if current == Some(generation) => {
                    pack(KEY, usage, modifiers, USAGE | u8::from(down))
                }
                input::Event::Overflow => {
                    RAW_MODIFIERS.store(
                        queue
                            .keyboard_snapshot()
                            .map_or(0, |report| report.modifiers),
                        Relaxed,
                    );
                    u32::from(RESET)
                }
                _ => continue,
            };
        }
        0
    })
    .unwrap_or(0);
    (event, false)
}
