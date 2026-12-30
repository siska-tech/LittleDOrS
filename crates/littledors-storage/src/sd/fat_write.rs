//! Bounded FAT16/FAT32 access on an exclusively borrowed SD device.

use core::{cell::Cell, ops::Range};

use fatfs::{FileSystem, FsOptions, IoBase, IoError, Read, Seek, SeekFrom, Write};

use super::{Error, Fat, SECTOR_BYTES, SdRead, SdWrite};

pub use fatfs::{Error as FatError, Read as FileRead, Seek as FileSeek, Write as FileWrite};

/// The lookups before a write share the code of the read mount.
fn mount(device: &dyn SdRead) -> Result<Fat<'_, dyn SdRead + '_>, Error> {
    Fat::mount(device)
}

/// Process an individual VFS operation with exclusive device ownership.
pub fn mutate(
    device: &mut impl SdWrite,
    path: &str,
    operation: crate::SdMutation<'_>,
) -> Result<usize, crate::VfsError> {
    use crate::{OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_TRUNCATE, SdMutation};
    let found = mount(device).and_then(|fat| {
        let entry = fat.stat(path)?;
        Ok((entry, fat.cluster_lba(entry.cluster).ok()))
    });
    let existing = match found {
        Ok((entry, first)) => {
            let keeps = match operation {
                SdMutation::Open(flags) => flags & OPEN_TRUNCATE == 0,
                SdMutation::Sync => true,
                _ => false,
            };
            if let Some(lba) = first.filter(|_| !keeps) {
                device.changing(lba);
            }
            Some(entry)
        }
        Err(Error::NotFound) => None,
        Err(error) => return Err(map_error(FatError::Io(error))),
    };
    let path = path
        .strip_prefix('/')
        .filter(|path| !path.is_empty())
        .ok_or(crate::Error::InvalidPath)?;
    if let SdMutation::Open(flags) = operation {
        match existing {
            Some(entry) if entry.directory => return Err(crate::Error::IsDir.into()),
            Some(_) if flags & OPEN_EXCLUSIVE != 0 => {
                return Err(crate::Error::AlreadyExists.into());
            }
            Some(entry) if flags & OPEN_TRUNCATE == 0 => {
                return edit(device, |_| Ok(entry.size as usize)).map_err(map_error);
            }
            None if flags & OPEN_CREATE == 0 => return Err(crate::Error::NotFound.into()),
            _ => {}
        }
    }
    if let SdMutation::RenameNoReplace(next) = operation {
        if existing.is_some_and(|entry| entry.directory) {
            return Err(crate::Error::IsDir.into());
        }
        match mount(device).and_then(|fat| fat.stat(next)) {
            Ok(_) => return Err(crate::Error::AlreadyExists.into()),
            Err(Error::NotFound) => {}
            Err(error) => return Err(map_error(FatError::Io(error))),
        }
    }
    edit(device, |fs| {
        let root = fs.root_dir();
        match operation {
            SdMutation::Open(flags) => {
                let mut file = root.create_file(path)?;
                if flags & OPEN_TRUNCATE != 0 {
                    file.truncate()?;
                }
                file.flush()?;
            }
            SdMutation::WriteAt { offset, bytes } => {
                let mut file = root.open_file(path)?;
                if file.seek(SeekFrom::Start(offset as u64))? != offset as u64 {
                    return Err(FatError::InvalidInput);
                }
                file.write_all(bytes)?;
                file.flush()?;
                return Ok(bytes.len());
            }
            SdMutation::Truncate(size) => {
                let mut file = root.open_file(path)?;
                if file.seek(SeekFrom::Start(size as u64))? != size as u64 {
                    return Err(FatError::InvalidInput);
                }
                file.truncate()?;
                file.flush()?;
            }
            SdMutation::Sync => {}
            SdMutation::Mkdir => {
                if existing.is_some() {
                    return Err(FatError::AlreadyExists);
                }
                root.create_dir(path)?;
            }
            SdMutation::Remove => root.remove(path)?,
            SdMutation::RenameNoReplace(next) => {
                root.rename(path, &root, next.trim_start_matches('/'))?;
            }
        }
        Ok(0)
    })
    .map_err(map_error)
}

fn map_error(error: FatError<Error>) -> crate::VfsError {
    use crate::Error as V;
    match error {
        FatError::AlreadyExists => V::AlreadyExists,
        FatError::DirectoryIsNotEmpty => V::NotEmpty,
        FatError::NotFound | FatError::Io(Error::NotFound) => V::NotFound,
        FatError::NotEnoughSpace => V::NoSpace,
        FatError::CorruptedFileSystem | FatError::Io(Error::Corrupt) => V::Corrupt,
        FatError::InvalidInput
        | FatError::InvalidFileNameLength
        | FatError::UnsupportedFileNameCharacter
        | FatError::Io(Error::InvalidPath) => V::InvalidPath,
        _ => V::Io,
    }
    .into()
}

/// Runs a FAT operation and checks that filesystem updates and the device have
/// synchronized. A failure after writes have started must be treated as an
/// uncertain result. FAT metadata operations can span several sectors.
pub fn edit<D: SdWrite, R>(
    device: &mut D,
    operation: impl FnOnce(&FileSystem<&mut Partition<'_, D>>) -> Result<R, FatError<Error>>,
) -> Result<R, FatError<Error>> {
    let volume = mount(device)?;
    let status_offset = if volume.is_fat32() { 0x41 } else { 0x25 };
    let bounds = volume.bounds;
    let failed = Cell::new(false);
    let mut disk = Partition {
        device,
        failed: &failed,
        bounds,
        position: 0,
        sector: [0; SECTOR_BYTES],
        cached: None,
        cache_dirty: false,
        status_offset,
        dirty: false,
        changed: false,
    };
    let fs = FileSystem::new(&mut disk, FsOptions::new())?;
    let flags = fs.read_status_flags()?;
    if flags.dirty() || flags.io_error() {
        // Block writes from the library's destructor as well.
        failed.set(true);
        return Err(FatError::CorruptedFileSystem);
    }
    let result = operation(&fs);
    if result.is_err() {
        failed.set(true);
        drop(fs);
        if disk.dirty && matches!(result, Err(FatError::NotEnoughSpace)) {
            if disk.changed {
                // Full in the middle of an operation: the mark stays.
                return Err(FatError::CorruptedFileSystem);
            }
            // The mark of this very operation is all that reached the card.
            failed.set(false);
            disk.cached = None;
            disk.cache_dirty = false;
            disk.finish()?;
        }
        return result;
    }
    fs.unmount()?;
    disk.finish()?;
    result
}

pub struct Partition<'a, D> {
    device: &'a mut D,
    failed: &'a Cell<bool>,
    bounds: Range<u32>,
    position: u64,
    sector: [u8; SECTOR_BYTES],
    cached: Option<u32>,
    cache_dirty: bool,
    status_offset: usize,
    dirty: bool,
    /// Something besides the sector with the dirty mark was written.
    changed: bool,
}

impl IoError for Error {
    fn is_interrupted(&self) -> bool {
        false
    }

    fn new_unexpected_eof_error() -> Self {
        Self::Corrupt
    }

    fn new_write_zero_error() -> Self {
        Self::Io
    }
}

impl<D: SdWrite> Partition<'_, D> {
    fn len(&self) -> u64 {
        u64::from(self.bounds.end - self.bounds.start) * SECTOR_BYTES as u64
    }

    fn check(&self) -> Result<(), Error> {
        if !self.device.media_valid() {
            self.failed.set(true);
            return Err(Error::NoCard);
        }
        if self.failed.get() {
            return Err(Error::Io);
        }
        Ok(())
    }

    fn location(&self, count: usize) -> (u32, usize, usize) {
        let lba = self.bounds.start + (self.position / SECTOR_BYTES as u64) as u32;
        let offset = (self.position % SECTOR_BYTES as u64) as usize;
        let count = if lba == self.bounds.end {
            0
        } else {
            count.min(SECTOR_BYTES - offset)
        };
        (lba, offset, count)
    }

    fn cache(&mut self, lba: u32) -> Result<(), Error> {
        if self.cached != Some(lba) {
            self.flush_cached()?;
            let result = self.device.read_sector(lba, &mut self.sector);
            self.failed.set(result.is_err());
            result?;
            self.cached = Some(lba);
        }
        Ok(())
    }

    fn persist(&mut self, lba: u32) -> Result<(), Error> {
        let result = self.device.write_sector(lba, &self.sector);
        self.failed.set(result.is_err());
        result?;
        self.cached = Some(lba);
        self.cache_dirty = false;
        Ok(())
    }

    fn flush_cached(&mut self) -> Result<(), Error> {
        if self.cache_dirty {
            let lba = self.cached.ok_or(Error::Io)?;
            self.persist(lba)?;
        }
        Ok(())
    }

    fn start_write(&mut self) -> Result<(), Error> {
        if !self.dirty {
            self.cache(self.bounds.start)?;
            self.sector[self.status_offset] |= 1;
            self.persist(self.bounds.start)?;
            self.flush()?;
            self.dirty = true;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Error> {
        self.flush()?;
        if self.dirty {
            self.cache(self.bounds.start)?;
            self.sector[self.status_offset] &= !1;
            self.persist(self.bounds.start)?;
            self.flush()?;
        }
        Ok(())
    }
}

impl<D> IoBase for Partition<'_, D> {
    type Error = Error;
}

impl<D: SdWrite> Read for Partition<'_, D> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.check()?;
        let (lba, offset, count) = self.location(out.len());
        if count != 0 {
            self.cache(lba)?;
            out[..count].copy_from_slice(&self.sector[offset..offset + count]);
            self.position += count as u64;
        }
        Ok(count)
    }
}

impl<D: SdWrite> Write for Partition<'_, D> {
    fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
        self.check()?;
        let (lba, offset, count) = self.location(data.len());
        if count != 0 {
            self.start_write()?;
            if count != SECTOR_BYTES {
                self.cache(lba)?;
            } else if self.cached != Some(lba) {
                self.flush_cached()?;
            }
            self.sector[offset..offset + count].copy_from_slice(&data[..count]);
            if lba == self.bounds.start {
                // Keep the on-disk dirty marker through the library's unmount.
                self.sector[self.status_offset] |= 1;
            } else {
                self.changed = true;
            }
            self.cached = Some(lba);
            self.cache_dirty = true;
            self.position += count as u64;
        }
        Ok(count)
    }

    /// A new directory's cluster: whole sectors, so none needs to be read.
    fn write_zeros(&mut self, len: u64) -> Result<(), Error> {
        self.check()?;
        let sector = SECTOR_BYTES as u64;
        if !self.position.is_multiple_of(sector) || !len.is_multiple_of(sector) {
            return Err(Error::Corrupt);
        }
        // Never the first sector, which holds the dirty mark.
        if self.position == 0 || len > self.len() - self.position {
            return Err(Error::Corrupt);
        }
        if len != 0 {
            self.start_write()?;
            self.flush_cached()?;
            self.cached = None;
            self.changed = true;
            let lba = self.bounds.start + (self.position / sector) as u32;
            let result = self.device.write_zeros(lba, (len / sector) as u32);
            self.failed.set(result.is_err());
            result?;
            self.position += len;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.check()?;
        self.flush_cached()?;
        let result = self.device.sync();
        self.failed.set(result.is_err());
        result
    }
}

impl<D: SdWrite> IoBase for &mut Partition<'_, D> {
    type Error = Error;
}

impl<D: SdWrite> Read for &mut Partition<'_, D> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        (*self).read(out)
    }
}

impl<D: SdWrite> Write for &mut Partition<'_, D> {
    fn write(&mut self, data: &[u8]) -> Result<usize, Error> {
        (*self).write(data)
    }

    fn write_zeros(&mut self, len: u64) -> Result<(), Error> {
        (*self).write_zeros(len)
    }

    fn flush(&mut self) -> Result<(), Error> {
        (*self).flush()
    }
}

impl<D: SdWrite> Seek for &mut Partition<'_, D> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, Error> {
        (*self).seek(position)
    }
}

impl<D: SdWrite> Seek for Partition<'_, D> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, Error> {
        let next = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.len().checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        };
        self.position = next
            .filter(|&offset| offset <= self.len())
            .ok_or(Error::Corrupt)?;
        Ok(self.position)
    }
}
