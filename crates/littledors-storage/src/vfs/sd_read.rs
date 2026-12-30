//! Single-slot positional SD READ worker for the qualification service.

use core::{ops::Range, task::Poll};
#[cfg(feature = "stage4e-telemetry")]
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[cfg(feature = "stage4e-telemetry")]
static SD_READ_COUNT: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "stage4e-telemetry")]
static FAT_READ_COUNT: AtomicU32 = AtomicU32::new(0);

#[cfg(feature = "stage4e-telemetry")]
pub fn take_telemetry() -> (u32, u32) {
    (SD_READ_COUNT.swap(0, Relaxed), FAT_READ_COUNT.swap(0, Relaxed))
}

use super::{FileId, MountPoint, Vfs, VfsError, Volume};
use crate::{
    ownership::{Lease, Owner, Ownership},
    sd::{self, SECTOR_BYTES, SdRead, spi, streaming as fat},
};

/// A read-only VFS handle bound to one SD mount and Storage ownership epoch.
/// The mount validates the card's detect generation. The unique read handle
/// pins the content version: FAT writers and directory mutations are excluded
/// while it is open, including USBFILE writes through VFS. Raw USB ownership
/// requires a new epoch and mount before VFS can read again.
pub struct Binding {
    owner: u32,
    id: FileId,
    mount: u64,
    epoch: u32,
    file: fat::File,
}

impl Binding {
    /// Opens the FAT cursor for an already-open, read-only VFS handle.
    pub fn new(
        vfs: &mut Vfs<'_>,
        storage: &Ownership,
        owner: u32,
        token: u64,
    ) -> Result<Self, VfsError> {
        if !storage.vfs_ready() {
            return Err(VfsError::Busy);
        }
        Self::at_epoch(vfs, storage.generation(), owner, token)
    }

    /// Identical binding for board code whose volume lookup itself borrows
    /// the arbiter. The caller snapshots a ready epoch and then rechecks it.
    pub fn at_epoch(
        vfs: &mut Vfs<'_>,
        epoch: u32,
        owner: u32,
        token: u64,
    ) -> Result<Self, VfsError> {
        let id = vfs.owned_file(owner, token)?;
        let mount = vfs.file_mount_generation(id)?;
        let file = vfs.files[id.slot].as_ref().ok_or(VfsError::InvalidHandle)?;
        if mount == 0 || file.writable || MountPoint::Sd.subpath(file.path.as_str()).is_none() {
            return Err(crate::Error::Unsupported.into());
        }
        let (Volume::Ro(volume), path) = vfs.route(file.path.as_str())? else {
            return Err(crate::Error::Unsupported.into());
        };
        let cursor = volume.open_sd_stream(path)?;
        if cursor.size() as usize != file.size || !volume.media_valid() {
            return Err(VfsError::Stale);
        }
        Ok(Self {
            owner,
            id,
            mount,
            epoch,
            file: cursor,
        })
    }

    /// Length and VFS generation for a positional reader.
    pub fn media(&self) -> (u32, u64) {
        (self.file.size(), self.mount)
    }

    /// Where the file lies, for the record of its verification.
    pub fn place<D: SdRead + ?Sized>(&self, fat: &sd::Fat<'_, D>) -> Result<sd::receipt::Place, sd::Error> {
        sd::receipt::Place::find(fat, &self.file, self.mount)
    }

    /// Tests whether this binding still names the mounted source. Call before
    /// accepting an IMJP acknowledgement or committing a candidate.
    pub fn check(&self, vfs: &mut Vfs<'_>, storage: &Ownership) -> Result<(), VfsError> {
        if storage.vfs_ready()
            && storage.generation() == self.epoch
            && vfs.owned_file(self.owner, Vfs::token(self.id)) == Ok(self.id)
            && vfs.file_mount_generation(self.id) == Ok(self.mount)
        {
            Ok(())
        } else {
            Err(VfsError::Stale)
        }
    }
}

/// A ticket for an outstanding positional READ.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    file: FileId,
    sequence: u64,
}

/// Failure of a queued READ.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Queue or Storage ownership is busy.
    Busy,
    /// The handle, card or mount is stale.
    Stale,
    /// The requested range is outside the file or the output is too short.
    Range,
    /// The deadline elapsed before the READ could be consumed.
    Timeout,
    /// The card or FAT data failed validation or I/O.
    Storage(sd::Error),
}

impl From<sd::Error> for Error {
    fn from(error: sd::Error) -> Self {
        match error {
            sd::Error::NoCard => Self::Stale,
            sd::Error::Timeout => Self::Timeout,
            other => Self::Storage(other),
        }
    }
}

/// Sectors in one read-ahead: 4 KiB, about 4 ms on the wire.
const AHEAD: usize = 8;
const VACANT: u16 = u16::MAX;

/// A ring of recently read sectors of one bound file, in memory lent by the
/// board. A dictionary search returns to the same few dozen sectors, and the
/// check at OPEN reads straight through, so runs of misses read ahead.
pub struct Cache<const N: usize> {
    tags: [u16; N],
    at: usize,
    follows: u32,
    run: usize,
}

impl<const N: usize> Default for Cache<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Cache<N> {
    /// Memory the board has to lend.
    pub const BYTES: usize = N * SECTOR_BYTES;

    /// An empty ring.
    pub const fn new() -> Self {
        assert!(N >= AHEAD);
        Self {
            tags: [VACANT; N],
            at: 0,
            follows: u32::MAX,
            run: 1,
        }
    }

    /// The answer to `read` when the ring holds the sector. It does not look
    /// at the card: the caller vouches for a recent `Binding::check`.
    pub fn held(
        &self,
        binding: &Binding,
        memory: &[u8],
        offset: u32,
        output: &mut [u8],
    ) -> Option<usize> {
        let sector = offset / SECTOR_BYTES as u32;
        let left = binding.file.size().checked_sub(offset)? as usize;
        let slot = self.tags.iter().position(|&tag| u32::from(tag) == sector)?;
        let start = offset as usize % SECTOR_BYTES;
        let len = output.len().min(SECTOR_BYTES - start).min(left);
        let held = memory.get(slot * SECTOR_BYTES + start..)?.get(..len)?;
        output[..len].copy_from_slice(held);
        Some(len)
    }

    /// Reads up to the end of the sector at `offset`, like the worker does.
    /// A failed fill leaves none of its sectors behind.
    pub fn read(
        &mut self,
        vfs: &mut Vfs<'_>,
        binding: &Binding,
        memory: &mut [u8],
        offset: u32,
        output: &mut [u8],
    ) -> Result<usize, VfsError> {
        let size = binding.file.size();
        let sector = offset / SECTOR_BYTES as u32;
        if offset >= size || memory.len() != Self::BYTES || size.div_ceil(SECTOR_BYTES as u32) >= u32::from(VACANT) {
            return Err(crate::Error::OutOfBounds.into());
        }
        if let Some(len) = self.held(binding, memory, offset, output) {
            return Ok(len);
        }
        self.run = if sector == self.follows { (self.run * 2).min(AHEAD) } else { 1 };
        let left = size.div_ceil(SECTOR_BYTES as u32) - sector;
        let count = self.run.min(left as usize);
        if self.at + count > N {
            self.at = 0;
        }
        let slot = self.at;
        self.tags[slot..slot + count].fill(VACANT);
        let start = sector * SECTOR_BYTES as u32;
        let bytes = (count * SECTOR_BYTES).min((size - start) as usize);
        let part = &mut memory[slot * SECTOR_BYTES..][..bytes];
        vfs.seek(binding.id, start as usize)?;
        if vfs.read(binding.id, part)? != bytes {
            return Err(crate::Error::Io.into());
        }
        for (at, tag) in self.tags[slot..slot + count].iter_mut().enumerate() {
            *tag = sector as u16 + at as u16;
        }
        self.at = (slot + count) % N;
        self.follows = sector + count as u32;
        self.held(binding, memory, offset, output).ok_or(crate::Error::Io.into())
    }
}

struct Active {
    lease: Lease,
    sector: fat::Piece,
    ticket: spi::Ticket,
}

struct Request {
    ticket: Ticket,
    deadline: u64,
    cursor: fat::Read,
    active: Option<Active>,
    done: Option<Result<Range<usize>, Error>>,
}

/// Independent limits for comparing positional SD workers.
#[derive(Clone, Copy)]
pub struct ReadOptions {
    /// Retain the most recent CRC-checked data sector in the output buffer.
    pub cache_data: bool,
    /// Build a sparse cluster index during mandatory FAT validation.
    pub index_clusters: bool,
    /// Maximum cached FAT entries visited per turn (clamped to 1..=32).
    pub fat_links: usize,
    /// Maximum SPI exchanges per data turn (clamped to 32..=512).
    pub spi_exchanges: usize,
}

impl ReadOptions {
    /// Stage 4C worker limits.
    pub const BASELINE: Self = Self {
        cache_data: false,
        index_clusters: false,
        fat_links: 1,
        spi_exchanges: spi::STEP_BYTES,
    };
}

/// Worker owns the request and payload through completion. Producer threads
/// enqueue and consume; only the Storage scheduling turn advances SPI.
pub struct Worker {
    binding: Binding,
    request: Option<Request>,
    sequence: u64,
    sector: [u8; SECTOR_BYTES],
    cached_fat: [u8; SECTOR_BYTES],
    fat_lba: Option<u32>,
    data_lba: Option<u32>,
    options: ReadOptions,
}

impl Worker {
    /// Creates a worker for one VFS handle.
    pub const fn new(binding: Binding) -> Self {
        Self::with_options(binding, ReadOptions::BASELINE)
    }

    /// Creates a worker with explicit cooperative limits.
    pub const fn with_options(mut binding: Binding, options: ReadOptions) -> Self {
        if options.index_clusters {
            binding.file.index_clusters();
        }
        Self {
            binding,
            request: None,
            sequence: 0,
            sector: [0; SECTOR_BYTES],
            cached_fat: [0; SECTOR_BYTES],
            fat_lba: None,
            data_lba: None,
            options,
        }
    }

    /// Returns the underlying handle binding for generation checks at delivery.
    pub const fn binding(&self) -> &Binding {
        &self.binding
    }

    /// Enqueues a read without seeking or reading from the filesystem.
    pub fn submit(
        &mut self,
        vfs: &mut Vfs<'_>,
        storage: &Ownership,
        offset: u32,
        len: usize,
        now: u64,
        deadline: u64,
    ) -> Result<Ticket, Error> {
        self.binding.check(vfs, storage).map_err(|_| Error::Stale)?;
        if self.request.is_some() {
            return Err(Error::Busy);
        }
        if now >= deadline {
            return Err(Error::Timeout);
        }
        if u64::from(offset) + (len.min(SECTOR_BYTES) as u64) > u64::from(self.binding.file.size())
        {
            return Err(Error::Range);
        }
        let cursor = self
            .binding
            .file
            .begin(offset, len.min(SECTOR_BYTES))
            .map_err(|_| Error::Range)?;
        self.sequence = self.sequence.checked_add(1).ok_or(Error::Busy)?;
        let ticket = Ticket {
            file: self.binding.id,
            sequence: self.sequence,
        };
        self.request = Some(Request {
            ticket,
            deadline,
            cursor,
            active: None,
            done: None,
        });
        Ok(ticket)
    }

    /// Whether the queued request still needs worker execution.
    pub fn pending(&self) -> bool {
        self.request.as_ref().is_some_and(|request| request.done.is_none())
    }

    /// Executes one bounded Storage turn. The existing arbiter protects SPI
    /// while a sector is in flight and releases it between consecutive sectors.
    pub fn step<T: spi::Transport>(
        &mut self,
        vfs: &mut Vfs<'_>,
        storage: &mut Ownership,
        card: &spi::SpiSd<T>,
        now: u64,
    ) {
        let Some(request) = &mut self.request else {
            return;
        };
        if request.done.is_some() {
            return;
        }
        let status = if self.binding.check(vfs, storage).is_err() || !card.media_valid() {
            Err(Error::Stale)
        } else if now >= request.deadline {
            Err(Error::Timeout)
        } else {
            Ok(())
        };
        if let Err(error) = status {
            let _ = release(card, storage, self.binding.epoch, request.active.take());
            request.done = Some(Err(error));
            return;
        }
        if let Some(active) = &request.active {
            if !storage.active(active.lease) {
                let _ = release(card, storage, self.binding.epoch, request.active.take());
                request.done = Some(Err(Error::Stale));
                return;
            }
            if card
                .step_sector_read_with_budget(active.ticket, self.options.spi_exchanges)
                .is_pending()
            {
                return;
            }
            let active = request.active.take().expect("active sector");
            let is_fat = active.sector.is_fat();
            #[cfg(feature = "stage4e-telemetry")]
            {
                SD_READ_COUNT.fetch_add(1, Relaxed);
                if is_fat {
                    FAT_READ_COUNT.fetch_add(1, Relaxed);
                }
            }
            let buffer = if is_fat {
                self.fat_lba = None;
                &mut self.cached_fat
            } else {
                self.data_lba = None;
                &mut self.sector
            };
            let Poll::Ready(result) = card.take_sector_read(active.ticket, buffer) else {
                let _ = release(card, storage, self.binding.epoch, Some(active));
                request.done = Some(Err(Error::Stale));
                return;
            };
            let released = storage.release(active.lease).map_err(|_| Error::Stale);
            let progress = result.map_err(Error::from).and(released).and_then(|()| {
                let result =
                    request
                        .cursor
                        .accept(&mut self.binding.file, active.sector, buffer)?;
                if is_fat {
                    self.fat_lba = Some(active.sector.lba);
                } else if self.options.cache_data {
                    self.data_lba = Some(active.sector.lba);
                }
                Ok(result)
            });
            match progress {
                Ok(Some(range)) => request.done = Some(Ok(range)),
                Ok(None) => {}
                Err(error) => request.done = Some(Err(error)),
            }
            return;
        }
        let mut links = self.options.fat_links.clamp(1, 32);
        loop {
            let sector = match request.cursor.next_sector(&self.binding.file) {
                Ok(sector) => sector,
                Err(error) => {
                    request.done = Some(Err(error.into()));
                    return;
                }
            };
            if !sector.is_fat() && self.data_lba == Some(sector.lba) {
                request.done = Some(
                    request
                        .cursor
                        .accept(&mut self.binding.file, sector, &self.sector)
                        .map_err(Error::from)
                        .and_then(|range| range.ok_or(Error::Storage(sd::Error::Corrupt))),
                );
                return;
            }
            if sector.is_fat() && self.fat_lba == Some(sector.lba) {
                if let Err(error) =
                    request
                        .cursor
                        .accept(&mut self.binding.file, sector, &self.cached_fat)
                {
                    request.done = Some(Err(error.into()));
                    return;
                }
                links -= 1;
                if links == 0 {
                    return;
                }
                continue;
            }
            let Ok(lease) = storage.acquire(Owner::Vfs) else {
                return;
            };
            match card.submit_sector_read(sector.lba, request.deadline) {
                Ok(ticket) => {
                    request.active = Some(Active {
                        lease,
                        sector,
                        ticket,
                    })
                }
                Err(error) => {
                    let _ = storage.release(lease);
                    request.done = Some(Err(error.into()));
                }
            }
            return;
        }
    }

    /// Consumes a completion only when its ticket, mount and deadline are
    /// current. On Pending no copy or acknowledgement is performed.
    pub fn take(
        &mut self,
        vfs: &mut Vfs<'_>,
        storage: &Ownership,
        ticket: Ticket,
        now: u64,
        output: &mut [u8],
    ) -> Poll<Result<usize, Error>> {
        let request = self
            .request
            .as_ref()
            .filter(|r| r.ticket == ticket)
            .ok_or(Error::Stale)?;
        let Some(result) = &request.done else {
            return Poll::Pending;
        };
        let status = if self.binding.check(vfs, storage).is_err() {
            Err(Error::Stale)
        } else if now >= request.deadline {
            Err(Error::Timeout)
        } else {
            result.clone()
        };
        self.request = None;
        let range = status?;
        output
            .get_mut(..range.len())
            .ok_or(Error::Range)?
            .copy_from_slice(&self.sector[range.clone()]);
        Poll::Ready(Ok(range.len()))
    }

    /// Cancels a request and drains its lease before relinquishing the handle.
    /// A completed but unconsumed payload is discarded too.
    pub fn cancel<T: spi::Transport>(
        &mut self,
        storage: &mut Ownership,
        card: &spi::SpiSd<T>,
        ticket: Ticket,
    ) -> Result<(), Error> {
        if !self
            .request
            .as_ref()
            .is_some_and(|request| request.ticket == ticket)
        {
            return Err(Error::Stale);
        }
        if let Some(request) = self.request.take() {
            release(card, storage, self.binding.epoch, request.active)?;
        }
        Ok(())
    }

    /// Drains pending I/O before returning the VFS handle. An already retired
    /// handle from a detached mount is also considered closed.
    pub fn retire<T: spi::Transport>(
        mut self,
        vfs: &mut Vfs<'_>,
        storage: &mut Ownership,
        card: &spi::SpiSd<T>,
    ) -> Result<(), VfsError> {
        let quiet = self.request.take().map_or(Ok(()), |request| {
            release(card, storage, self.binding.epoch, request.active)
        });
        let close = match vfs.close(self.binding.id) {
            Ok(()) | Err(VfsError::InvalidHandle) => Ok(()),
            Err(error) => Err(error),
        };
        quiet
            .map_err(|_| VfsError::Filesystem(crate::Error::Io))
            .and(close)
    }
}

fn release<T: spi::Transport>(
    card: &spi::SpiSd<T>,
    storage: &mut Ownership,
    epoch: u32,
    active: Option<Active>,
) -> Result<(), Error> {
    if let Some(active) = active {
        if storage.generation() == epoch {
            let result = card.cancel_sector_read(active.ticket);
            if result.is_err() {
                storage.quarantine();
            }
            if storage.active(active.lease) {
                let _ = storage.release(active.lease);
            }
            return result.map_err(Into::into);
        }
    }
    Ok(())
}
