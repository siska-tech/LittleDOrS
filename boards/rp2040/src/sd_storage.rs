use core::cell::{Cell, RefCell};

use embassy_rp::pac::{IO_BANK0, PADS_BANK0, SIO};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Instant;
use littledors_runtime::boot::service_id;
use littledors_storage::{
    DirEntry, Error, MountPoint, ReadOnlyVolume,
    ownership::{Lease, Owner, Ownership, State},
    sd::{
        self, Fat, SECTOR_BYTES, SdRead,
        spi::{SpiSd, Transport},
    },
};

use crate::hardware_resources::{self, Bus};

#[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
pub(crate) mod ime;
pub const SDCARD: u32 = service_id("sdcard.xsv");
pub const FATFS: u32 = service_id("fatfs.xsv");
pub const STORAGE: u32 = service_id("storage.xsv");

static CARD: ThreadModeMutex<RefCell<Option<SpiSd<Socket>>>> =
    ThreadModeMutex::new(RefCell::new(None));
static SOCKET: ThreadModeMutex<Cell<Option<Binding>>> = ThreadModeMutex::new(Cell::new(None));
static FAT: ThreadModeMutex<RefCell<Option<Fat<'static, Card>>>> =
    ThreadModeMutex::new(RefCell::new(None));
static RETRY_AT: ThreadModeMutex<Cell<u64>> = ThreadModeMutex::new(Cell::new(0));
static OWNER: ThreadModeMutex<RefCell<Ownership>> =
    ThreadModeMutex::new(RefCell::new(Ownership::new()));
static MSC_ENABLED: ThreadModeMutex<Cell<bool>> = ThreadModeMutex::new(Cell::new(false));
static USB_LEASE: ThreadModeMutex<Cell<Option<Lease>>> = ThreadModeMutex::new(Cell::new(None));
static RETURN_AT: ThreadModeMutex<Cell<u64>> = ThreadModeMutex::new(Cell::new(0));
const RETURN_TIMEOUT_MS: u64 = 1000;
#[cfg(feature = "stage1-sd")]
static MUTATION_DEADLINE: ThreadModeMutex<Cell<Option<u64>>> = ThreadModeMutex::new(Cell::new(None));
#[cfg(feature = "stage1-sd")]
static RW_BLOCKED: ThreadModeMutex<Cell<bool>> = ThreadModeMutex::new(Cell::new(false));

/// One change of the volume, some ten programs of the card. Slow cards took
/// more than 750 ms (D-26); the watchdog, fed just before, allows 2 s.
#[cfg(feature = "stage1-sd")]
const MUTATION_US: u64 = 1_500_000;

#[cfg(feature = "stage1-sd")]
pub(crate) fn bounded_io<T>(operation: impl FnOnce() -> T) -> T {
    bounded_io_with(350_000, operation)
}

#[cfg(feature = "stage1-sd")]
fn bounded_io_with<T>(micros: u64, operation: impl FnOnce() -> T) -> T {
    let deadline = Instant::now().as_micros().saturating_add(micros);
    let cell = MUTATION_DEADLINE.borrow();
    let previous = cell.get();
    cell.set(Some(previous.map_or(deadline, |previous| previous.min(deadline))));
    let result = operation();
    cell.set(previous);
    result
}

#[derive(Clone, Copy)]
struct Binding {
    owner: u32,
    bus_token: u32,
    detect_token: u32,
}

impl Binding {
    fn resources(self) -> Option<(Bus, usize)> {
        hardware_resources::sd_binding(self.owner, self.bus_token, self.detect_token)
    }
}

struct Socket {
    binding: Binding,
    generation: Cell<u32>,
    faulted: bool,
    #[cfg(feature = "stage4d-storage")]
    turn_resources: Option<(Bus, usize)>,
}

impl Socket {
    #[cfg_attr(not(feature = "stage4d-storage"), inline(always))]
    fn resources(&self) -> Option<(Bus, usize)> {
        #[cfg(feature = "stage4d-storage")]
        if let Some(resources) = self.turn_resources {
            return Some(resources);
        }
        self.binding.resources()
    }

    #[inline(always)]
    fn bus(&self) -> Result<Bus, sd::Error> {
        #[cfg(feature = "stage1-sd")]
        if MUTATION_DEADLINE.borrow().get().is_some_and(|deadline| self.now_us() >= deadline) {
            return Err(sd::Error::Timeout);
        }
        if self.faulted {
            return Err(sd::Error::Timeout);
        }
        self.resources().map(|(bus, _)| bus).ok_or(sd::Error::NoCard)
    }

    #[inline(always)]
    fn finish(&mut self, bus: Bus, status: i32) -> Result<(), sd::Error> {
        if status != 0 {
            bus.select(false);
            self.faulted = true;
            return Err(sd::Error::Timeout);
        }
        Ok(())
    }
}

impl Transport for Socket {
    #[cfg(feature = "stage4d-storage")]
    fn read_turn<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        // Binding changes and retirement run on Core0 outside this synchronous
        // slice. The detect pin, edge latch and timer are still sampled per byte.
        self.turn_resources = self.binding.resources();
        let result = f(self);
        self.turn_resources = None;
        result
    }

    fn present(&self) -> bool {
        !self.faulted
            && self.resources().is_some_and(|(_, pin)| {
                self.generation.get() != u32::MAX && (SIO.gpio_in(0).read() & (1 << pin) == 0)
            })
    }

    fn media_generation(&self) -> u32 {
        if let Some((_, pin)) = self.resources() {
            let raw = IO_BANK0.intr(pin / 8);
            if raw.read().edge_high(pin % 8) {
                raw.write(|w| w.set_edge_high(pin % 8, true));
                self.generation.set(self.generation.get().saturating_add(1));
            }
        }
        self.generation.get()
    }

    fn now_us(&self) -> u64 {
        Instant::now().as_micros()
    }

    fn select(&mut self, selected: bool) -> Result<(), sd::Error> {
        let (bus, _) = self.resources().ok_or(sd::Error::NoCard)?;
        bus.select(selected);
        Ok(())
    }

    fn exchange(&mut self, byte: u8) -> Result<u8, sd::Error> {
        let bus = self.bus()?;
        let mut input = 0;
        self.finish(bus, bus.exchange(byte, &mut input))?;
        Ok(input)
    }

    /// The detect pin is read before a burst of at most one sector (0.35 ms).
    /// The edge latch, checked after it, catches a card pulled meanwhile.
    fn receive(&mut self, out: &mut [u8]) -> Result<(), sd::Error> {
        if !self.present() {
            return Err(sd::Error::NoCard);
        }
        let bus = self.bus()?;
        self.finish(bus, bus.receive(out))
    }

    /// As `receive`: the detect pin before the burst, the edge latch after it.
    #[cfg(feature = "picocalc")]
    fn send(&mut self, data: &[u8]) -> Result<(), sd::Error> {
        if !self.present() {
            return Err(sd::Error::NoCard);
        }
        let bus = self.bus()?;
        self.finish(bus, bus.write(data))
    }

    fn set_frequency(&mut self, hz: u32) -> Result<(), sd::Error> {
        let (bus, _) = self.resources().ok_or(sd::Error::NoCard)?;
        match bus.frequency(hz) {
            0 => Ok(()),
            _ => Err(sd::Error::Io),
        }
    }
}

struct Card;
static BLOCK: Card = Card;

/// The card as the write path sees it too: one copy of the FAT code.
fn device() -> &'static dyn SdRead {
    &BLOCK
}

/// REQ-08: the FAT sector of the read mount, zero-initialized (.bss).
static FAT_CACHE: ThreadModeMutex<sd::FatCache> = ThreadModeMutex::new(sd::FatCache::new());

impl SdRead for Card {
    fn fat_cache(&self) -> Option<&sd::FatCache> {
        Some(FAT_CACHE.borrow())
    }

    fn media_valid(&self) -> bool {
        CARD.borrow()
            .borrow()
            .as_ref()
            .is_some_and(SdRead::media_valid)
    }

    fn sector_count(&self) -> u32 {
        CARD.borrow()
            .borrow()
            .as_ref()
            .map_or(0, SdRead::sector_count)
    }

    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), sd::Error> {
        CARD.borrow()
            .borrow()
            .as_ref()
            .ok_or(sd::Error::NoCard)?
            .read_sector(lba, out)
    }

    fn read_sectors(&self, lba: u32, out: &mut [u8]) -> Result<(), sd::Error> {
        CARD.borrow()
            .borrow()
            .as_ref()
            .ok_or(sd::Error::NoCard)?
            .read_sectors(lba, out)
    }
}

struct Volume;
static VOLUME: Volume = Volume;

impl ReadOnlyVolume for Volume {
    fn media_valid(&self) -> bool {
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        let ready = ime::vfs_ready();
        #[cfg(not(all(feature = "stage4b-ime", littledors_rp2350)))]
        let ready = OWNER.borrow().borrow().vfs_ready();
        ready && BLOCK.media_valid()
    }

    #[cfg(feature = "stage4d-storage")]
    fn read_ready(&self) -> Result<(), littledors_storage::VfsError> {
        // A cooperative CMD17 releases its lease at the next sector boundary.
        // Report contention as retryable without detaching the live mount.
        if OWNER.borrow().borrow().drained() {
            Ok(())
        } else {
            Err(littledors_storage::VfsError::Busy)
        }
    }

    fn stat(&self, path: &str) -> Result<DirEntry, Error> {
        let _lease = VfsLease::new()?;
        let fat = FAT.borrow().borrow();
        ReadOnlyVolume::stat(&fat.as_ref().ok_or(Error::Io)?.on(device()), path)
    }

    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error> {
        let _lease = VfsLease::new()?;
        let fat = FAT.borrow().borrow();
        ReadOnlyVolume::read_dir(&fat.as_ref().ok_or(Error::Io)?.on(device()), path, visit)
    }

    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, Error> {
        // A stateless read is a cursor read that starts unprimed.
        self.read_at_cursor(path, offset, output, &mut littledors_storage::ReadCursor::default())
    }

    fn read_at_cursor(
        &self,
        path: &str,
        offset: usize,
        output: &mut [u8],
        cursor: &mut littledors_storage::ReadCursor,
    ) -> Result<usize, Error> {
        let _lease = VfsLease::new()?;
        let fat = FAT.borrow().borrow();
        ReadOnlyVolume::read_at_cursor(&fat.as_ref().ok_or(Error::Io)?.on(device()), path, offset, output, cursor)
    }

    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    fn open_sd_stream(&self, path: &str) -> Result<sd::streaming::File, Error> {
        let _lease = VfsLease::new()?;
        let fat = FAT.borrow().borrow();
        ReadOnlyVolume::open_sd_stream(&fat.as_ref().ok_or(Error::Io)?.on(device()), path)
    }

    #[cfg(feature = "stage1-sd")]
    fn sd_writable(&self) -> bool {
        crate::load_arena::profile() == littledors_runtime::boot::MemoryProfile::General
            && !RW_BLOCKED.borrow().get() && self.media_valid()
            && SOCKET.borrow().get().is_some_and(|binding| binding.owner == STORAGE)
    }

    #[cfg(feature = "stage1-sd")]
    fn sd_mutate(&self, path: &str, operation: littledors_storage::SdMutation<'_>)
        -> Result<usize, littledors_storage::VfsError>
    {
        use littledors_storage::VfsError;
        if !self.sd_writable() {
            return Err(VfsError::ReadOnly);
        }
        #[cfg(feature = "stage4d-storage")]
        self.read_ready()?;
        let _lease = VfsLease::new()?;
        let mut card = CARD.borrow().borrow_mut();
        let card = card.as_mut().ok_or(Error::Io)?;
        // FAT mkdir and mirrored tables can require several sequential card
        // programs. The Core worker feeds the 2 s watchdog before this call.
        let result = bounded_io_with(MUTATION_US, || sd::fat_write::mutate(card, path, operation));
        // The read mount must not answer from a FAT sector the write changed.
        if let Some(fat) = FAT.borrow().borrow().as_ref() {
            fat.invalidate_fat_cache();
        }
        // NoSpace: nothing was written, the volume is as it was.
        if matches!(result, Err(VfsError::Filesystem(Error::Io | Error::Corrupt))) {
            RW_BLOCKED.borrow().set(true);
        }
        result
    }
}

struct VfsLease(Lease);

impl VfsLease {
    fn new() -> Result<Self, Error> {
        OWNER
            .borrow()
            .borrow_mut()
            .acquire(Owner::Vfs)
            .map(Self)
            .map_err(|_| Error::Io)
    }
}

impl Drop for VfsLease {
    fn drop(&mut self) {
        let _ = OWNER.borrow().borrow_mut().release(self.0);
    }
}

pub fn enable_msc() {
    MSC_ENABLED.borrow().set(true);
}

pub fn msc_enabled() -> bool {
    MSC_ENABLED.borrow().get()
}

pub fn ownership() -> (State, u32) {
    let owner = OWNER.borrow().borrow();
    (owner.state(), owner.generation())
}

fn synchronize() -> Result<(), sd::Error> {
    // The socket exposes no DMA path. sd_binding also rejects an outstanding
    // logical async SPI transaction on the same binding.
    CARD.borrow()
        .borrow()
        .as_ref()
        .ok_or(sd::Error::NoCard)?
        .synchronize()
}

pub fn export() -> Result<(), &'static str> {
    if !msc_enabled() {
        return Err("SD MSC disabled");
    }
    OWNER
        .borrow()
        .borrow_mut()
        .request_export()
        .map_err(|_| "SD is not VFS-owned")?;
    if !OWNER.borrow().borrow().drained()
        || crate::storage::with(|vfs| vfs.detach_volume(MountPoint::Sd)).is_err()
    {
        quarantine();
        return Err("SD detach failed");
    }
    FAT.borrow().replace(None);
    if synchronize().is_err() || OWNER.borrow().borrow_mut().exported().is_err() {
        quarantine();
        return Err("SD export failed");
    }
    Ok(())
}

fn quarantine() {
    OWNER.borrow().borrow_mut().quarantine();
    USB_LEASE.borrow().set(None);
    detach();
}

pub fn usb_disconnected() {
    OWNER.borrow().borrow_mut().disconnect();
    USB_LEASE.borrow().set(None);
}

pub fn usb_begin() {
    if !BLOCK.media_valid() {
        OWNER.borrow().borrow_mut().removed();
    }
    let lease = OWNER.borrow().borrow_mut().acquire(Owner::Msc).ok();
    USB_LEASE.borrow().set(lease);
}

pub fn usb_finish() {
    if let Some(lease) = USB_LEASE.borrow().replace(None) {
        let _ = OWNER.borrow().borrow_mut().release(lease);
    }
}

pub fn usb_sectors() -> u32 {
    if usb_active() && BLOCK.media_valid() {
        BLOCK.sector_count()
    } else {
        0
    }
}

fn usb_active() -> bool {
    USB_LEASE
        .borrow()
        .get()
        .is_some_and(|lease| OWNER.borrow().borrow().active(lease))
}

pub fn usb_read(offset: u64, out: &mut [u8]) -> Result<(), sd::Error> {
    if !usb_active() {
        return Err(sd::Error::NoCard);
    }
    let lba = u32::try_from(offset / SECTOR_BYTES as u64).map_err(|_| sd::Error::Io)?;
    let start = offset as usize % SECTOR_BYTES;
    let mut sector = [0; SECTOR_BYTES];
    if out.len() > SECTOR_BYTES - start {
        return Err(sd::Error::Io);
    }
    if let Err(error) = BLOCK.read_sector(lba, &mut sector) {
        quarantine();
        return Err(error);
    }
    out.copy_from_slice(&sector[start..start + out.len()]);
    Ok(())
}

pub fn usb_sync() -> Result<(), sd::Error> {
    let lease = USB_LEASE.borrow().get().ok_or(sd::Error::NoCard)?;
    if !usb_active() || synchronize().is_err() {
        quarantine();
        return Err(sd::Error::Io);
    }
    OWNER
        .borrow()
        .borrow_mut()
        .host_synchronized(lease)
        .map_err(|_| sd::Error::Io)
}

pub fn usb_eject() -> Result<(), sd::Error> {
    let lease = USB_LEASE.borrow().get().ok_or(sd::Error::NoCard)?;
    OWNER
        .borrow()
        .borrow_mut()
        .host_eject(lease)
        .map_err(|_| sd::Error::Io)?;
    RETURN_AT.borrow().set(Instant::now().as_millis());
    Ok(())
}

pub fn register(owner: u32, bus_token: u32, detect_token: u32) -> i32 {
    if SOCKET.borrow().get().is_some() {
        return littledors_sdk::BUSY;
    }
    let binding = Binding {
        owner,
        bus_token,
        detect_token,
    };
    let Some((_, pin)) = binding.resources() else {
        return littledors_sdk::NO_RESOURCE;
    };
    // Active-low mechanical card detect, with rising edges latched in IO_BANK0.
    PADS_BANK0.gpio(pin).modify(|w| w.set_pue(true));
    SOCKET.borrow().set(Some(binding));
    RETRY_AT.borrow().set(0);
    0
}

fn detach() {
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    let _ = ime::retire();
    let _ = crate::storage::with(|vfs| vfs.detach_volume(MountPoint::Sd));
    FAT.borrow().replace(None);
}

pub fn stopped(owner: u32) {
    if matches!(owner, SDCARD | FATFS | STORAGE) {
        OWNER.borrow().borrow_mut().removed();
        detach();
    }
    if matches!(owner, SDCARD | STORAGE) {
        SOCKET.borrow().set(None);
        CARD.borrow().replace(None);
    }
}

pub fn poll() -> i32 {
    let Some(binding) = SOCKET.borrow().get() else {
        return littledors_sdk::DEPENDENCY;
    };
    let state = OWNER.borrow().borrow().state();
    if matches!(state, State::MscOwned | State::ToVfs) && !BLOCK.media_valid() {
        quarantine();
        return 0;
    }
    if matches!(state, State::Quarantined | State::MscOwned) {
        return 0;
    }
    if state == State::ToVfs {
        let expired = Instant::now()
            .as_millis()
            .saturating_sub(RETURN_AT.borrow().get())
            >= RETURN_TIMEOUT_MS;
        let drained = OWNER.borrow().borrow().drained();
        if expired || (drained && (synchronize().is_err() || mount_card().is_err())) {
            quarantine();
        }
        return 0;
    }
    if BLOCK.media_valid() && FAT.borrow().borrow().is_some() {
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        ime::turn();
        return 0;
    }
    OWNER.borrow().borrow_mut().removed();
    detach();
    let now = Instant::now().as_millis();
    if now < RETRY_AT.borrow().get() {
        return 0;
    }
    let Some((bus, pin)) = binding.resources() else {
        return littledors_sdk::NO_RESOURCE;
    };
    CARD.borrow().replace(None);
    if SIO.gpio_in(0).read() & (1 << pin) != 0 {
        return 0;
    }
    RETRY_AT.borrow().set(now + 1000);
    // Establish a fresh bus after a failed command or a physical media change.
    bus.shutdown();
    bus.initialize();
    let socket = Socket {
        binding,
        generation: Cell::new(0),
        faulted: false,
        #[cfg(feature = "stage4d-storage")]
        turn_resources: None,
    };
    let Ok(card) = SpiSd::initialize(socket) else {
        return 0;
    };
    CARD.borrow().replace(Some(card));
    if mount_card().is_err() {
        detach();
    }
    0
}

fn mount_card() -> Result<(), ()> {
    let owner = SOCKET.borrow().get().ok_or(())?.owner;
    let fat = Fat::mount(device()).map_err(|_| ())?;
    FAT.borrow().replace(Some(fat.on(&BLOCK)));
    // VFS requires a valid root during registration. No other task runs
    // between publication and registration on this synchronous Core 0 path.
    OWNER.borrow().borrow_mut().mounted().map_err(|_| ())?;
    if crate::storage::with(|vfs| vfs.mount_owned_volume(owner, MountPoint::Sd, &VOLUME)).is_err()
    {
        quarantine();
        return Err(());
    }
    #[cfg(feature = "stage1-sd")]
    {
        // A card that was left in the middle of a write is read-only from the
        // start, so that applications can say so before the user has typed.
        // Synchronizing changes nothing; it only looks at the volume.
        let mut card = CARD.borrow().borrow_mut();
        let clean = card.as_mut().is_some_and(|card| {
            bounded_io_with(MUTATION_US, || sd::fat_write::mutate(card, "/data", littledors_storage::SdMutation::Sync)).is_ok()
        });
        RW_BLOCKED.borrow().set(!clean);
    }
    Ok(())
}
