//! Embassy bindings for the read-only MSC device.

use core::{
    cell::{Cell, RefCell},
    future::poll_fn,
    task::{Poll, Waker},
};

use embassy_futures::select::{Either, select};
use embassy_rp::pac;
use embassy_time::Timer;
use embassy_usb::{
    Builder, Handler,
    control::{InResponse, OutResponse, Recipient, Request, RequestType},
    driver::{
        self, Bus, EndpointAddress, EndpointAllocError, EndpointIn, EndpointOut, EndpointType,
        Event, Unsupported,
    },
};
use littledors_storage::{FLASH_OFFSET, IMAGE_SIZE};
use littledors_usb::{
    Setup,
    bridge::MscEndpoints,
    msc::{Bot, Control, Endpoint, In, Out, PACKET_BYTES, ReadError, ReadOnlyDisk, SECTOR_BYTES},
};

const STALL_IN: u8 = 1;
const STALL_OUT: u8 = 2;

#[derive(Default)]
struct Notify {
    waker: RefCell<Option<Waker>>,
}

impl Notify {
    async fn until(&self, ready: impl Fn() -> bool) {
        poll_fn(|cx| {
            if ready() {
                return Poll::Ready(());
            }
            self.waker.replace(Some(cx.waker().clone()));
            Poll::Pending
        })
        .await;
    }

    fn wake(&self) {
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Shared by futures polled by the same executor task. USB IRQs wake the
/// underlying driver; they never borrow or mutate this link.
pub(crate) struct Link {
    endpoints: Option<MscEndpoints>,
    bot: RefCell<Bot>,
    configured: Cell<bool>,
    epoch: Cell<u32>,
    revision: Cell<u32>,
    stall: Cell<u8>,
    activity: Notify,
    bus: Notify,
    session: Notify,
    session_epoch: Cell<u32>,
}

impl Link {
    pub(crate) fn new(endpoints: Option<MscEndpoints>) -> Self {
        Self {
            endpoints,
            bot: RefCell::new(Bot::default()),
            configured: Cell::new(false),
            epoch: Cell::new(0),
            revision: Cell::new(0),
            stall: Cell::new(0),
            activity: Notify::default(),
            bus: Notify::default(),
            session: Notify::default(),
            session_epoch: Cell::new(0),
        }
    }

    fn configured(&self, enabled: bool) {
        if self.configured.get() && crate::sd_storage::msc_enabled() {
            crate::sd_storage::usb_disconnected();
        }
        self.configured.set(enabled);
        self.session_epoch
            .set(self.session_epoch.get().wrapping_add(1));
        self.session.wake();
        self.stall.set(0);
        self.bot.borrow_mut().bus_reset();
        self.reset_io();
    }

    pub(crate) async fn wait_session(&self) -> u32 {
        self.session.until(|| self.configured.get()).await;
        self.session_epoch.get()
    }

    pub(crate) async fn session_ended(&self, epoch: u32) {
        self.session
            .until(|| self.session_epoch.get() != epoch)
            .await;
    }

    fn reset_io(&self) {
        self.epoch.set(self.epoch.get().wrapping_add(1));
        self.changed();
    }

    fn changed(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        self.activity.wake();
    }

    fn request_stall(&self, directions: u8) {
        self.stall.set(self.stall.get() | directions);
        self.bus.wake();
    }

    fn clear_halt(&self, addr: EndpointAddress) -> Option<bool> {
        let endpoints = self.endpoints?;
        let (endpoint, bit) = if addr == EndpointAddress::from(endpoints.data_in) {
            (Endpoint::In, STALL_IN)
        } else if addr == EndpointAddress::from(endpoints.data_out) {
            (Endpoint::Out, STALL_OUT)
        } else {
            return None;
        };
        let cleared = self.bot.borrow_mut().clear_halt(endpoint);
        if cleared {
            self.stall.set(self.stall.get() & !bit);
            self.changed();
        }
        Some(cleared)
    }
}

/// Embassy's CDC class asks for implicit endpoint addresses. Pin those
/// addresses to the bridge plan so the advertised and reserved endpoints agree.
pub(crate) struct DeviceDriver<'d, D> {
    driver: D,
    link: &'d Link,
    #[cfg(feature = "usbfile")]
    cdc_endpoints: [bool; 3],
}

impl<'d, D> DeviceDriver<'d, D> {
    pub(crate) fn new(driver: D, link: &'d Link) -> Self {
        Self {
            driver,
            link,
            #[cfg(feature = "usbfile")]
            cdc_endpoints: [false; 3],
        }
    }

    #[cfg(feature = "usbfile")]
    fn cdc_address(&mut self, index: usize, first: u8, second: u8) -> EndpointAddress {
        let allocated = core::mem::replace(&mut self.cdc_endpoints[index], true);
        if allocated { second.into() } else { first.into() }
    }
}

impl<'d, D: driver::Driver<'d>> driver::Driver<'d> for DeviceDriver<'d, D> {
    type EndpointOut = D::EndpointOut;
    type EndpointIn = D::EndpointIn;
    type ControlPipe = D::ControlPipe;
    type Bus = DeviceBus<'d, D::Bus>;

    fn alloc_endpoint_out(
        &mut self,
        kind: EndpointType,
        address: Option<EndpointAddress>,
        size: u16,
        interval: u8,
    ) -> Result<Self::EndpointOut, EndpointAllocError> {
        #[cfg(feature = "usbfile")]
        let address = address.or_else(|| {
            (kind == EndpointType::Bulk).then(|| self.cdc_address(0, 0x02, 0x04))
        });
        #[cfg(not(feature = "usbfile"))]
        let address = address.or_else(|| (kind == EndpointType::Bulk).then(|| 0x02.into()));
        self.driver
            .alloc_endpoint_out(kind, address, size, interval)
    }

    fn alloc_endpoint_in(
        &mut self,
        kind: EndpointType,
        address: Option<EndpointAddress>,
        size: u16,
        interval: u8,
    ) -> Result<Self::EndpointIn, EndpointAllocError> {
        #[cfg(feature = "usbfile")]
        let address = address.or_else(|| match kind {
            EndpointType::Bulk => Some(self.cdc_address(1, 0x82, 0x84)),
            EndpointType::Interrupt => Some(self.cdc_address(2, 0x81, 0x85)),
            _ => None,
        });
        #[cfg(not(feature = "usbfile"))]
        let address = address.or(match kind {
            EndpointType::Bulk => Some(0x82.into()),
            EndpointType::Interrupt => Some(0x81.into()),
            _ => None,
        });
        self.driver.alloc_endpoint_in(kind, address, size, interval)
    }

    fn start(self, control_max_packet_size: u16) -> (Self::Bus, Self::ControlPipe) {
        let (bus, control) = self.driver.start(control_max_packet_size);
        (
            DeviceBus {
                bus,
                link: self.link,
            },
            control,
        )
    }
}

pub(crate) struct DeviceBus<'d, B> {
    bus: B,
    link: &'d Link,
}

impl<B: Bus> Bus for DeviceBus<'_, B> {
    async fn enable(&mut self) {
        self.bus.enable().await;
    }

    async fn disable(&mut self) {
        self.link.configured(false);
        self.bus.disable().await;
    }

    async fn poll(&mut self) -> Event {
        loop {
            match select(
                self.link.bus.until(|| self.link.stall.get() != 0),
                self.bus.poll(),
            )
            .await
            {
                Either::First(()) => {
                    let directions = self.link.stall.replace(0);
                    if let Some(ends) = self.link.endpoints {
                        if directions & STALL_IN != 0 {
                            self.bus.endpoint_set_stalled(ends.data_in.into(), true);
                        }
                        if directions & STALL_OUT != 0 {
                            self.bus.endpoint_set_stalled(ends.data_out.into(), true);
                        }
                    }
                }
                Either::Second(event) => return event,
            }
        }
    }

    fn endpoint_set_enabled(&mut self, address: EndpointAddress, enabled: bool) {
        self.bus.endpoint_set_enabled(address, enabled);
    }

    fn endpoint_set_stalled(&mut self, address: EndpointAddress, stalled: bool) {
        if !stalled {
            match self.link.clear_halt(address) {
                Some(false) => return,
                // On RP2040, clearing STALL alone leaves the current PID and
                // could retain a queued packet. Enable reinitializes DATA0.
                Some(true) if self.link.configured.get() => {
                    self.bus.endpoint_set_enabled(address, true);
                }
                _ => {}
            }
        }
        self.bus.endpoint_set_stalled(address, stalled);
    }

    fn endpoint_is_stalled(&mut self, address: EndpointAddress) -> bool {
        self.bus.endpoint_is_stalled(address)
    }

    fn force_reset(&mut self) -> Result<(), Unsupported> {
        self.bus.force_reset()
    }

    async fn remote_wakeup(&mut self) -> Result<(), Unsupported> {
        self.bus.remote_wakeup().await
    }
}

pub(crate) struct DeviceHandler<'d> {
    link: &'d Link,
}

impl<'d> DeviceHandler<'d> {
    pub(crate) fn new(link: &'d Link) -> Self {
        Self { link }
    }

    fn control(&self, request_type: u8, request: Request) -> Control {
        let Some(endpoints) = self.link.endpoints else {
            return Control::Unhandled;
        };
        if request.request_type != RequestType::Class || request.recipient != Recipient::Interface {
            return Control::Unhandled;
        }
        self.link.bot.borrow_mut().control(
            endpoints.interface,
            Setup {
                request_type,
                request: request.request,
                value: request.value,
                index: request.index,
                length: request.length,
            },
        )
    }
}

impl Handler for DeviceHandler<'_> {
    fn reset(&mut self) {
        self.link.configured(false);
    }

    fn configured(&mut self, configured: bool) {
        self.link.configured(configured);
    }

    fn enabled(&mut self, enabled: bool) {
        if !enabled {
            self.link.configured(false);
        }
    }

    fn control_out(&mut self, request: Request, _data: &[u8]) -> Option<OutResponse> {
        match self.control(0x21, request) {
            Control::Ack => {
                if crate::sd_storage::msc_enabled() {
                    crate::sd_storage::usb_disconnected();
                }
                self.link.reset_io();
                Some(OutResponse::Accepted)
            }
            Control::Unhandled => None,
            _ => Some(OutResponse::Rejected),
        }
    }

    fn control_in<'a>(&'a mut self, request: Request, buf: &'a mut [u8]) -> Option<InResponse<'a>> {
        match self.control(0xa1, request) {
            Control::MaxLun(lun) => {
                buf[0] = lun;
                Some(InResponse::Accepted(&buf[..1]))
            }
            Control::Unhandled => None,
            _ => Some(InResponse::Rejected),
        }
    }
}

pub(crate) struct MscClass<'d, I, O> {
    input: I,
    output: O,
    link: &'d Link,
    input_endpoint: usize,
}

impl<'d, I: EndpointIn, O: EndpointOut> MscClass<'d, I, O> {
    pub(crate) fn new<D>(
        builder: &mut Builder<'d, D>,
        link: &'d Link,
        endpoints: MscEndpoints,
    ) -> Self
    where
        D: driver::Driver<'d, EndpointIn = I, EndpointOut = O>,
    {
        let mut function = builder.function(8, 6, 0x50);
        let mut interface = function.interface();
        assert_eq!(u8::from(interface.interface_number()), endpoints.interface);
        let mut alt = interface.alt_setting(8, 6, 0x50, None);
        let input = alt.endpoint_bulk_in(Some(endpoints.data_in.into()), PACKET_BYTES as u16);
        let output = alt.endpoint_bulk_out(Some(endpoints.data_out.into()), PACKET_BYTES as u16);
        drop(function);
        Self {
            input,
            output,
            link,
            input_endpoint: usize::from(endpoints.data_in & 0x0f),
        }
    }

    pub(crate) async fn run(mut self) -> ! {
        let disk = SelectedDisk {
            sd: crate::sd_storage::msc_enabled(),
            admission: None,
        };
        let mut packet = [0; PACKET_BYTES];
        loop {
            self.link
                .activity
                .until(|| self.link.configured.get())
                .await;
            let epoch = self.link.epoch.get();
            let reset = || self.link.activity.until(|| self.link.epoch.get() != epoch);
            let ready = {
                let bot = self.link.bot.borrow();
                bot.ready_for_cbw() || bot.waiting_for_write()
            };
            if ready {
                let submission = SelectedDisk {
                    admission: disk.sd.then(crate::sd_storage::ownership),
                    ..disk
                };
                if let Either::Second(Ok(count)) =
                    select(reset(), self.output.read(&mut packet)).await
                {
                    let outcome = self
                        .link
                        .bot
                        .borrow_mut()
                        .receive(&packet[..count], &submission);
                    match outcome {
                        Out::StallBoth => self.link.request_stall(STALL_IN | STALL_OUT),
                        Out::StallOut => self.link.request_stall(STALL_OUT),
                        Out::Accepted | Out::Busy => {}
                    }
                }
                continue;
            }
            let csw = disk.sd && self.link.bot.borrow().next_is_status();
            let outcome = self.link.bot.borrow_mut().next_in(&mut packet, &disk);
            if let In::Packet(len) = outcome {
                let sent = select(reset(), self.input.write(&packet[..len])).await;
                if csw {
                    match sent {
                        Either::Second(Ok(())) => {
                            if let Either::Second(()) =
                                select(reset(), wait_packet_sent(self.input_endpoint)).await
                            {
                                disk.finish_command();
                            }
                        }
                        Either::Second(Err(_)) => crate::sd_storage::usb_disconnected(),
                        Either::First(()) => {}
                    }
                }
                continue;
            }

            let needs_halt = self.link.bot.borrow().in_halt_requested();
            if needs_halt {
                // EndpointIn::write completes once data is queued. Let any
                // previous short packet leave DPRAM before applying the halt.
                let flush = wait_packet_sent(self.input_endpoint);
                if let Either::First(()) = select(reset(), flush).await {
                    continue;
                }
                if !self.link.bot.borrow().in_halt_requested() {
                    continue;
                }
                self.link.request_stall(STALL_IN);
            }
            let revision = self.link.revision.get();
            self.link
                .activity
                .until(|| self.link.revision.get() != revision)
                .await;
        }
    }
}

async fn wait_packet_sent(endpoint: usize) {
    while pac::USB_DPRAM
        .ep_in_buffer_control(endpoint)
        .read()
        .available(0)
    {
        Timer::after_micros(125).await;
    }
}

struct LegacyDisk;

struct SelectedDisk {
    sd: bool,
    admission: Option<(littledors_storage::ownership::State, u32)>,
}

impl ReadOnlyDisk for SelectedDisk {
    fn sectors(&self) -> u32 {
        if self.sd {
            crate::sd_storage::usb_sectors()
        } else {
            LegacyDisk.sectors()
        }
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), ReadError> {
        if self.sd {
            crate::sd_storage::usb_read(offset, buffer).map_err(|_| ReadError)
        } else {
            LegacyDisk.read_at(offset, buffer)
        }
    }

    fn managed(&self) -> bool {
        self.sd
    }

    fn begin_command(&self) {
        if self.sd && self.admission == Some(crate::sd_storage::ownership()) {
            crate::sd_storage::usb_begin();
        }
    }

    fn finish_command(&self) {
        if self.sd {
            crate::sd_storage::usb_finish();
        }
    }

    fn synchronize(&self) -> Result<(), ReadError> {
        crate::sd_storage::usb_sync().map_err(|_| ReadError)
    }

    fn eject(&self) -> Result<(), ReadError> {
        crate::sd_storage::usb_eject().map_err(|_| ReadError)
    }
}

impl ReadOnlyDisk for LegacyDisk {
    fn sectors(&self) -> u32 {
        IMAGE_SIZE as u32 / SECTOR_BYTES
    }

    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), ReadError> {
        let offset = usize::try_from(offset).map_err(|_| ReadError)?;
        if offset
            .checked_add(buffer.len())
            .is_none_or(|end| end > IMAGE_SIZE)
        {
            return Err(ReadError);
        }
        let address = 0x1000_0000 + FLASH_OFFSET as usize + offset;
        for (index, byte) in buffer.iter_mut().enumerate() {
            // Both supported boards map the 2 MiB XIP flash here. The full
            // range was checked above; normal firmware performs no flash writes
            // or XIP-disable operation while this task owns the read-only disk.
            *byte = unsafe { ((address + index) as *const u8).read_volatile() };
        }
        Ok(())
    }
}
