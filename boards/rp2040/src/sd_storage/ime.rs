//! RP2350 qualification wiring for the JP owner's single SD READ worker.

use core::{
    cell::{Cell, RefCell},
    task::Poll,
};

use littledors_runtime::Loaded;
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND, ime as wire};
use littledors_storage::{
    VfsError,
    sd_read::{Binding, Error as ReadError, Ticket, Worker},
};

use super::{CARD, Instant, OWNER, ThreadModeMutex};

const DICTIONARY: &str = "/sd/ime.clp";
const READ_TIMEOUT_US: u64 = 250_000;

/// Sectors of the dictionary kept while the engine runs (32 KiB, borrowed from
/// the load Arena). Without the memory the one-sector worker serves the reads.
#[cfg(feature = "stage4d-storage")]
const CACHE_SECTORS: usize = 64;
/// What has to stay free for a module loaded beside the engine.
#[cfg(feature = "stage4d-storage")]
const ARENA_SPARE: usize = 64 * 1024;
/// How long one call into the engine may keep reading. Then it is told BUSY
/// and the foreground gets its turn: keys, display, audio, watchdog.
#[cfg(feature = "stage4d-storage")]
const TURN_US: u64 = 16_000;

#[cfg(feature = "stage4d-storage")]
struct Cached {
    ring: littledors_storage::sd_read::Cache<CACHE_SECTORS>,
    memory: littledors_runtime::arena::Allocation,
    /// First BUSY answer of the storage for the read in progress.
    waiting: Option<u64>,
    /// The turn in which the card and the binding were last found valid.
    checked: u64,
}

#[cfg(feature = "stage4d-storage")]
static TURN_END: ThreadModeMutex<Cell<u64>> = ThreadModeMutex::new(Cell::new(0));

/// The supervisor is about to enter the engine.
pub(crate) fn begin_turn() {
    #[cfg(feature = "stage4d-storage")]
    TURN_END.borrow().set(Instant::now().as_micros() + TURN_US);
}

#[cfg(feature = "stage4d-storage")]
impl Cached {
    /// Found valid in this very turn. Once is enough for what is in memory:
    /// nothing else runs in the foreground meanwhile, and a turn is 16 ms.
    /// The card itself is never read unchecked.
    fn fresh(&self, now: u64) -> bool {
        let turn = TURN_END.borrow().get();
        self.checked == turn && now < turn
    }

    fn read(&mut self, binding: &Binding, offset: u32, out: &mut [u8]) -> i32 {
        let now = Instant::now().as_micros();
        let turn = TURN_END.borrow().get();
        if now >= turn {
            return BUSY;
        }
        // The extent belongs to this reader until `retire`; nothing else
        // holds a reference into it.
        let memory = unsafe {
            core::slice::from_raw_parts_mut(self.memory.base() as *mut u8, self.memory.bytes())
        };
        if self.fresh(now)
            && let Some(n) = self.ring.held(binding, memory, offset, out)
        {
            return n as i32;
        }
        let result = crate::storage::with(|vfs| {
            binding.check(vfs, &OWNER.borrow().borrow())?;
            self.checked = turn;
            self.ring.read(vfs, binding, memory, offset, out)
        });
        match result {
            Ok(n) => {
                self.waiting = None;
                n as i32
            }
            // Another owner, such as USBFILE, holds the card for the moment.
            Err(VfsError::Busy) => {
                let since = *self.waiting.get_or_insert(now);
                if now - since < READ_TIMEOUT_US {
                    return BUSY;
                }
                self.waiting = None;
                wire::SD_TIMED_OUT
            }
            Err(_) => IO,
        }
    }
}

#[cfg(all(feature = "stage4d-storage", not(feature = "stage4d-spi-sweep")))]
// Complete a full 512 B SD sector (~0.35 ms at 12 MHz SPI) in a single turn
// instead of splitting one sector across 9 turns (64 B each).
const SPI_EXCHANGES: usize = 544;

// Isolates SPI quantum in the product-model overlap comparison.
#[cfg(feature = "stage4d-spi-sweep")]
const SPI_EXCHANGES: usize = match env!("LITTLEDORS_STAGE4D_SPI_BUDGET").as_bytes() {
    b"32" => 32,
    b"64" => 64,
    b"128" => 128,
    b"256" => 256,
    b"512" => 512,
    _ => panic!("unsupported Stage 4D SPI qualification budget"),
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Read {
    mount: u64,
    offset: u32,
    len: u32,
}

struct Reader {
    worker: Worker,
    request: Option<(Read, Ticket)>,
    linked: bool,
    #[cfg(feature = "stage4d-storage")]
    cached: Option<Cached>,
}

static READER: ThreadModeMutex<RefCell<Option<Reader>>> = ThreadModeMutex::new(RefCell::new(None));
// VFS refresh queries Volume::media_valid during a Storage worker turn. That
// query must read the worker's snapshot when the arbiter is mutably borrowed.
static TURN_READY: ThreadModeMutex<Cell<Option<bool>>> = ThreadModeMutex::new(Cell::new(None));

#[cfg(feature = "stage4e-telemetry")]
struct ReadTelemetry {
    calls: u32,
    wait_sum_us: u64,
    wait_max_us: u32,
    start_us: u64,
}

#[cfg(feature = "stage4e-telemetry")]
static TELEMETRY: ThreadModeMutex<Cell<ReadTelemetry>> = ThreadModeMutex::new(Cell::new(ReadTelemetry {
    calls: 0,
    wait_sum_us: 0,
    wait_max_us: 0,
    start_us: 0,
}));

#[cfg(feature = "stage4e-telemetry")]
impl Copy for ReadTelemetry {}
#[cfg(feature = "stage4e-telemetry")]
impl Clone for ReadTelemetry {
    fn clone(&self) -> Self { *self }
}

#[cfg(feature = "stage4e-telemetry")]
pub(crate) fn take_telemetry() -> (u32, u32, u32, u64, u32) {
    let (sd, fat) = littledors_storage::sd_read::take_telemetry();
    let t = TELEMETRY.borrow().replace(ReadTelemetry {
        calls: 0,
        wait_sum_us: 0,
        wait_max_us: 0,
        start_us: 0,
    });
    (sd, fat, t.calls, t.wait_sum_us, t.wait_max_us)
}

pub(super) fn vfs_ready() -> bool {
    TURN_READY
        .borrow()
        .get()
        .unwrap_or_else(|| OWNER.borrow().borrow().vfs_ready())
}

fn with_owner<T>(f: impl FnOnce(&mut littledors_storage::ownership::Ownership) -> T) -> T {
    let mut owner = OWNER.borrow().borrow_mut();
    TURN_READY.borrow().set(Some(owner.vfs_ready()));
    let result = f(&mut owner);
    TURN_READY.borrow().set(None);
    result
}

pub(crate) fn available() -> bool {
    vfs_ready() && crate::storage::with(|vfs| vfs.stat(DICTIONARY)).is_ok()
}

pub(crate) fn open() -> Result<(), VfsError> {
    if READER.borrow().borrow().is_some() {
        return Err(VfsError::Busy);
    }
    let epoch = {
        let owner = OWNER.borrow().borrow();
        if !owner.vfs_ready() {
            return Err(VfsError::NotMounted);
        }
        owner.generation()
    };
    let binding = crate::storage::with(|vfs| {
        let handle = vfs.open_owned(wire::JP_SERVICE, DICTIONARY)?;
        let token = littledors_storage::Vfs::token(handle);
        match Binding::at_epoch(vfs, epoch, wire::JP_SERVICE, token).and_then(|binding| {
            binding.check(vfs, &OWNER.borrow().borrow())?;
            Ok(binding)
        }) {
            Ok(binding) => Ok(binding),
            Err(error) => {
                let _ = vfs.close(handle);
                Err(error)
            }
        }
    })?;
    // From here on every write to the dictionary's sectors is noticed.
    let place = super::VfsLease::new().ok().and_then(|_lease| {
        let fat = super::FAT.borrow().borrow();
        binding.place(&fat.as_ref()?.on(super::device())).ok()
    });
    if let Some(card) = CARD.borrow().borrow().as_ref() {
        card.watch(place.unwrap_or_default());
    }
    READER.borrow().replace(Some(Reader {
        #[cfg(not(feature = "stage4d-storage"))]
        worker: Worker::new(binding),
        #[cfg(feature = "stage4d-storage")]
        worker: Worker::with_options(binding, littledors_storage::sd_read::ReadOptions {
            cache_data: true,
            index_clusters: true,
            fat_links: 32,
            spi_exchanges: SPI_EXCHANGES,
        }),
        request: None,
        linked: false,
        #[cfg(feature = "stage4d-storage")]
        cached: crate::load_arena::borrow(CACHE_SECTORS * 512, ARENA_SPARE).map(|memory| Cached {
            ring: littledors_storage::sd_read::Cache::new(),
            memory,
            waiting: None,
            checked: 0,
        }),
    }));
    Ok(())
}

pub(crate) fn linked() -> bool {
    READER
        .borrow()
        .borrow()
        .as_ref()
        .is_some_and(|reader| reader.linked)
}

pub(crate) fn current() -> bool {
    crate::storage::with(|vfs| {
        let reader = READER.borrow().borrow();
        let reader = reader.as_ref().ok_or(VfsError::Stale)?;
        reader.worker.binding().check(vfs, &OWNER.borrow().borrow())
    })
    .is_ok()
}

#[cfg(feature = "stage4d-event-worker")]
static READ_READY: embassy_sync::signal::Signal<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    (),
> = embassy_sync::signal::Signal::new();

#[cfg(feature = "stage4d-event-worker")]
#[embassy_executor::task]
pub(crate) async fn event_worker() {
    loop {
        READ_READY.wait().await;
        while READER.borrow().borrow().as_ref().is_some_and(|reader| reader.worker.pending())
            && CARD.borrow().borrow().is_some()
        {
            turn();
            embassy_futures::yield_now().await;
        }
    }
}

pub(crate) fn turn() {
    let mut reader = READER.borrow().borrow_mut();
    let Some(reader) = reader.as_mut().filter(|reader| reader.request.is_some()) else {
        return;
    };
    let card = CARD.borrow().borrow();
    if let Some(card) = card.as_ref() {
        let _ = crate::storage::with(|vfs| {
            let now = Instant::now().as_micros();
            with_owner(|owner| reader.worker.step(vfs, owner, card, now));
            Ok(())
        });
    }
}

pub(crate) fn retire() -> Result<(), VfsError> {
    let reader = READER.borrow().replace(None);
    if let Some(reader) = reader {
        #[cfg(feature = "stage4d-storage")]
        if let Some(cached) = &reader.cached {
            let _ = crate::load_arena::reclaim(cached.memory, true);
        }
        let card = CARD.borrow().borrow();
        crate::storage::with(|vfs| {
            if let Some(card) = card.as_ref() {
                with_owner(|owner| reader.worker.retire(vfs, owner, card))
            } else {
                vfs.release_owner(wire::JP_SERVICE);
                Ok(())
            }
        })?;
    }
    Ok(())
}

fn status(error: ReadError) -> i32 {
    match error {
        ReadError::Busy => BUSY,
        ReadError::Range => INVALID,
        ReadError::Stale | ReadError::Storage(_) => IO,
        ReadError::Timeout => wire::SD_TIMED_OUT,
    }
}

/// The record of the verified dictionary: see `wire::SD_VERIFIED`.
fn verified(image: Loaded, input: *const u8, n: usize, output: *mut u8, cap: usize) -> i32 {
    let card = CARD.borrow().borrow();
    let Some(card) = card.as_ref().filter(|_| vfs_ready()) else {
        return NOT_FOUND;
    };
    match (n, cap) {
        (0, 0) => {
            card.watch(Default::default());
            0
        }
        (16, 0) if image.allows_buffer(input.addr(), n, false) => {
            let receipt = unsafe { input.cast::<[u32; 4]>().read_unaligned() };
            if card.certify(receipt) { 0 } else { NOT_FOUND }
        }
        (0, 16) if image.allows_buffer(output.addr(), cap, true) => match card.receipt() {
            Some(receipt) => {
                unsafe { output.cast::<[u32; 4]>().write_unaligned(receipt) };
                16
            }
            None => NOT_FOUND,
        },
        _ => INVALID,
    }
}

pub(crate) fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    n: usize,
    output: *mut u8,
    cap: usize,
) -> i32 {
    let mut reader = READER.borrow().borrow_mut();
    let Some(reader) = reader.as_mut() else {
        // Storage may already have drained the reader on media detach.
        return if operation == wire::SD_CANCEL && n == 0 && cap == 0 {
            0
        } else {
            NOT_FOUND
        };
    };
    match operation {
        wire::SD_MEDIA if n == 0 && cap == 12 && image.allows_buffer(output.addr(), cap, true) => {
            // The engine asks before every block it touches.
            #[cfg(feature = "stage4d-storage")]
            let fresh = reader
                .cached
                .as_ref()
                .is_some_and(|cached| cached.fresh(Instant::now().as_micros()));
            #[cfg(not(feature = "stage4d-storage"))]
            let fresh = false;
            if !fresh {
                let checked = crate::storage::with(|vfs| {
                    reader.worker.binding().check(vfs, &OWNER.borrow().borrow())
                });
                if checked.is_err() {
                    return IO;
                }
                #[cfg(feature = "stage4d-storage")]
                if let Some(cached) = &mut reader.cached {
                    cached.checked = TURN_END.borrow().get();
                }
            }
            let (size, mount) = reader.worker.binding().media();
            reader.linked = true;
            let out = unsafe { core::slice::from_raw_parts_mut(output, cap) };
            out[..4].copy_from_slice(&size.to_le_bytes());
            out[4..].copy_from_slice(&mount.to_le_bytes());
            12
        }
        wire::SD_READ
            if n == 16
                && (1..=512).contains(&cap)
                && image.allows_buffer(input.addr(), n, false)
                && image.allows_buffer(output.addr(), cap, true) =>
        {
            let request = {
                let bytes = unsafe { core::slice::from_raw_parts(input, n) };
                Read {
                    mount: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                    offset: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
                    len: u32::from_le_bytes(bytes[12..].try_into().unwrap()),
                }
            };
            if request.len as usize != cap || request.mount != reader.worker.binding().media().1 {
                return INVALID;
            }
            #[cfg(feature = "stage4d-storage")]
            if let Some(cached) = &mut reader.cached {
                let out = unsafe { core::slice::from_raw_parts_mut(output, cap) };
                return cached.read(reader.worker.binding(), request.offset, out);
            }
            crate::storage::with(|vfs| {
                let now = Instant::now().as_micros();
                let owner = OWNER.borrow().borrow();
                if let Some((pending, ticket)) = reader.request {
                    if request != pending {
                        return Ok(BUSY);
                    }
                    let out = unsafe { core::slice::from_raw_parts_mut(output, cap) };
                    return Ok(match reader.worker.take(vfs, &owner, ticket, now, out) {
                        Poll::Pending => BUSY,
                        Poll::Ready(result) => {
                            reader.request = None;
                            #[cfg(feature = "stage4e-telemetry")]
                            {
                                let mut t = TELEMETRY.borrow().get();
                                let dt = now.saturating_sub(t.start_us);
                                t.calls = t.calls.wrapping_add(1);
                                t.wait_sum_us = t.wait_sum_us.wrapping_add(dt);
                                let dt32 = dt.min(u32::MAX as u64) as u32;
                                if dt32 > t.wait_max_us {
                                    t.wait_max_us = dt32;
                                }
                                TELEMETRY.borrow().set(t);
                            }
                            result.map(|bytes| bytes as i32).unwrap_or_else(status)
                        }
                    });
                }
                Ok(
                    match reader.worker.submit(
                        vfs,
                        &owner,
                        request.offset,
                        cap,
                        now,
                        now.saturating_add(READ_TIMEOUT_US),
                    ) {
                        Ok(ticket) => {
                            reader.request = Some((request, ticket));
                            #[cfg(feature = "stage4e-telemetry")]
                            {
                                let mut t = TELEMETRY.borrow().get();
                                t.start_us = now;
                                TELEMETRY.borrow().set(t);
                            }
                            #[cfg(feature = "stage4d-event-worker")]
                            READ_READY.signal(());
                            BUSY
                        }
                        Err(error) => status(error),
                    },
                )
            })
            .unwrap_or(IO)
        }
        wire::SD_VERIFIED => verified(image, input, n, output, cap),
        wire::SD_CANCEL if n == 0 && cap == 0 => {
            #[cfg(feature = "stage4d-storage")]
            if let Some(cached) = &mut reader.cached {
                cached.waiting = None;
            }
            if let Some((_, ticket)) = reader.request.take() {
                let card = CARD.borrow().borrow();
                let Some(card) = card.as_ref() else { return IO };
                return with_owner(|owner| reader.worker.cancel(owner, card, ticket))
                    .map(|()| 0)
                    .unwrap_or_else(status);
            }
            0
        }
        _ => INVALID,
    }
}
