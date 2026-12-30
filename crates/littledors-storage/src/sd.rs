use core::ops::ControlFlow;

use crate::{DirEntry, FileType, ReadCursor, ReadOnlyVolume};

pub mod spi;
#[cfg(feature = "sd-streaming")]
pub mod receipt;
#[cfg(feature = "sd-streaming")]
pub mod streaming;
#[cfg(feature = "sd-fat-write")]
pub mod fat_write;

pub const SECTOR_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Io,
    Unsupported,
    Corrupt,
    NotFound,
    NotDirectory,
    IsDirectory,
    InvalidPath,
    NoCard,
    Timeout,
}

/// Read-only SD image access at 512-byte logical sector boundaries.
pub trait SdRead {
    fn media_valid(&self) -> bool {
        true
    }

    fn sector_count(&self) -> u32;
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error>;

    /// Consecutive whole sectors. After an error `out` holds no result.
    fn read_sectors(&self, lba: u32, out: &mut [u8]) -> Result<(), Error> {
        for (at, sector) in out.as_chunks_mut().0.iter_mut().enumerate() {
            self.read_sector(lba.saturating_add(at as u32), sector)?;
        }
        Ok(())
    }

    /// A FAT sector cache for this card (REQ-08). A mount empties it.
    fn fat_cache(&self) -> Option<&FatCache> {
        None
    }
}

/// The last FAT sector read: one FAT16 sector maps 256 clusters, so a chain
/// walk rarely reads the card twice. All zero when empty (LBA 0 is the boot
/// sector, never a FAT sector), so a static one costs no initial data.
pub struct FatCache(core::cell::RefCell<FatSector>);

struct FatSector {
    lba: u32,
    bytes: [u8; SECTOR_BYTES],
}

impl FatCache {
    pub const fn new() -> Self {
        Self(core::cell::RefCell::new(FatSector { lba: 0, bytes: [0; SECTOR_BYTES] }))
    }

    /// Forget the sector (a write or another card).
    pub fn invalidate(&self) {
        self.0.borrow_mut().lba = 0;
    }
}

impl Default for FatCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Separate capability for writable media. Callers must own the medium
/// exclusively and stop mutations after an ambiguous failure.
pub trait SdWrite: SdRead {
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error>;
    /// Zeroes a run of sectors, as one transaction where the medium has one.
    fn write_zeros(&mut self, lba: u32, count: u32) -> Result<(), Error> {
        for lba in lba..lba.checked_add(count).ok_or(Error::Io)? {
            self.write_sector(lba, &[0; SECTOR_BYTES])?;
        }
        Ok(())
    }
    fn sync(&mut self) -> Result<(), Error>;
    /// The file whose first sector this is, is about to be changed, moved or
    /// removed, even if none of its own sectors is written.
    fn changing(&mut self, _lba: u32) {}
}

pub struct VirtualSd<'a> {
    image: &'a [u8],
    sectors: u32,
}

impl<'a> VirtualSd<'a> {
    pub fn new(image: &'a [u8]) -> Result<Self, Error> {
        if image.is_empty() || !image.len().is_multiple_of(SECTOR_BYTES) {
            return Err(Error::Corrupt);
        }
        let sectors = (image.len() / SECTOR_BYTES)
            .try_into()
            .map_err(|_| Error::Unsupported)?;
        Ok(Self { image, sectors })
    }
}

impl SdRead for VirtualSd<'_> {
    fn sector_count(&self) -> u32 {
        self.sectors
    }

    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        if lba >= self.sectors {
            return Err(Error::Io);
        }
        let start = lba as usize * SECTOR_BYTES;
        out.copy_from_slice(&self.image[start..start + SECTOR_BYTES]);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    name: [u8; 11],
    pub directory: bool,
    pub size: u32,
    cluster: u32,
}

impl Entry {
    const ROOT: Self = Self {
        name: [b' '; 11],
        directory: true,
        size: 0,
        cluster: 0,
    };

    /// The canonical ASCII short filename, with its extension when present.
    pub fn name<'a>(&self, output: &'a mut [u8; 12]) -> &'a str {
        let base = self.name[..8].trim_ascii_end();
        let extension = self.name[8..].trim_ascii_end();
        let mut len = base.len();
        output[..len].copy_from_slice(base);
        if !extension.is_empty() {
            output[len] = b'.';
            len += 1;
            output[len..len + extension.len()].copy_from_slice(extension);
            len += extension.len();
        }
        core::str::from_utf8(&output[..len]).expect("validated ASCII short name")
    }
}

#[derive(Clone, Copy)]
enum Directory {
    Root,
    Cluster(u32),
}

const LFN_UNITS: usize = 255;
const LFN_SLOT_UNITS: usize = 13;
const LFN_SLOTS: usize = LFN_UNITS.div_ceil(LFN_SLOT_UNITS);

#[derive(Default)]
struct LongNameSlots {
    units: [[u16; LFN_SLOT_UNITS]; LFN_SLOTS],
    slots: usize,
    next: usize,
    checksum: u8,
}

impl LongNameSlots {
    fn push(&mut self, raw: &[u8]) {
        let ordinal = usize::from(raw[0] & !0x40);
        if !(1..=LFN_SLOTS).contains(&ordinal) || raw[12] != 0 || le16(raw, 26) != 0 {
            self.slots = 0;
            return;
        }
        if raw[0] & 0x40 != 0 {
            self.slots = ordinal;
            self.next = ordinal;
            self.checksum = raw[13];
        }
        if self.slots == 0 || self.next != ordinal || self.checksum != raw[13] {
            self.slots = 0;
            return;
        }
        let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
        for (unit, offset) in self.units[ordinal - 1].iter_mut().zip(offsets) {
            *unit = le16(raw, offset);
        }
        self.next -= 1;
    }

    fn take<'a>(
        &mut self,
        short: &[u8; 11],
        output: &'a mut [u8; LFN_UNITS * 3],
    ) -> Option<&'a str> {
        let slots = core::mem::take(&mut self.slots);
        let checksum = short
            .iter()
            .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte));
        if slots == 0 || self.next != 0 || self.checksum != checksum {
            return None;
        }
        let units = self.units[..slots].as_flattened();
        let len = units
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(units.len());
        if len <= (slots - 1) * LFN_SLOT_UNITS
            || len > LFN_UNITS
            || units[..len].contains(&0xffff)
            || units
                .get(len + 1..)
                .is_some_and(|padding| padding.iter().any(|&unit| unit != 0xffff))
        {
            return None;
        }
        let mut bytes = 0;
        for character in char::decode_utf16(units[..len].iter().copied()) {
            let character = character.ok()?;
            if !valid_long_character(character) {
                return None;
            }
            bytes += character.encode_utf8(&mut output[bytes..]).len();
        }
        let name = core::str::from_utf8(&output[..bytes]).ok()?;
        valid_long_component(name).then_some(name)
    }
}

pub struct Fat16<'a, D: ?Sized>(Fat<'a, D>);

impl<'a, D: SdRead> Fat16<'a, D> {
    pub fn mount(device: &'a D) -> Result<Self, Error> {
        let volume = Fat::mount_with_policy(device, true)?;
        if volume.fat32 {
            return Err(Error::Unsupported);
        }
        Ok(Self(volume))
    }
}

impl<'a, D> core::ops::Deref for Fat16<'a, D> {
    type Target = Fat<'a, D>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

pub struct Fat<'a, D: ?Sized> {
    device: &'a D,
    #[cfg(feature = "sd-fat-write")]
    bounds: core::ops::Range<u32>,
    fat: u32,
    root: u32,
    root_entries: u16,
    root_dir: Directory,
    fat32: bool,
    data: u32,
    clusters: u32,
    cluster_sectors: u32,
}

impl<'a, D: SdRead + ?Sized> Fat<'a, D> {
    /// The same mount through another handle of the same card. With
    /// `&dyn SdRead` all users of a Core share one copy of the FAT code; the
    /// indirect call is one per transfer, not one per byte.
    pub fn on<'b, E: SdRead + ?Sized>(&self, device: &'b E) -> Fat<'b, E> {
        Fat {
            device,
            #[cfg(feature = "sd-fat-write")]
            bounds: self.bounds.clone(),
            fat: self.fat,
            root: self.root,
            root_entries: self.root_entries,
            root_dir: self.root_dir,
            fat32: self.fat32,
            data: self.data,
            clusters: self.clusters,
            cluster_sectors: self.cluster_sectors,
        }
    }

    /// Mounts FAT16/FAT32 from a superfloppy or the first supported primary MBR partition.
    pub fn mount(device: &'a D) -> Result<Self, Error> {
        Self::mount_with_policy(device, false)
    }

    fn mount_with_policy(device: &'a D, fat16_only: bool) -> Result<Self, Error> {
        let mut sector = [0; SECTOR_BYTES];
        device.read_sector(0, &mut sector)?;
        if !signature(&sector) {
            return Err(Error::Corrupt);
        }
        if matches!(sector[0], 0xe9 | 0xeb) && matches!(le16(&sector, 11), 512 | 1024 | 2048 | 4096)
        {
            return Self::from_boot(device, 0, device.sector_count(), &sector);
        }
        for part in sector[446..510].as_chunks::<16>().0 {
            if matches!(part[4], 0x04 | 0x06 | 0x0e)
                || (!fat16_only && matches!(part[4], 0x0b | 0x0c))
            {
                let start = le32(part, 8);
                let size = le32(part, 12);
                if !matches!(part[0], 0 | 0x80)
                    || start == 0
                    || size == 0
                    || start
                        .checked_add(size)
                        .is_none_or(|end| end > device.sector_count())
                {
                    return Err(Error::Corrupt);
                }
                device.read_sector(start, &mut sector)?;
                return Self::from_boot(device, start, size, &sector);
            }
        }
        Err(Error::Unsupported)
    }

    fn from_boot(
        device: &'a D,
        start: u32,
        partition_sectors: u32,
        boot: &[u8; SECTOR_BYTES],
    ) -> Result<Self, Error> {
        if !signature(boot) || !matches!(boot[0], 0xe9 | 0xeb) {
            return Err(Error::Corrupt);
        }
        if usize::from(le16(boot, 11)) != SECTOR_BYTES {
            return Err(Error::Unsupported);
        }
        let cluster_sectors = u32::from(boot[13]);
        let reserved = u32::from(le16(boot, 14));
        let fats = u32::from(boot[16]);
        let root_entries = le16(boot, 17);
        let mut total = u32::from(le16(boot, 19));
        if total == 0 {
            total = le32(boot, 32);
        }
        let fat16_sectors = u32::from(le16(boot, 22));
        let fat_sectors = if fat16_sectors == 0 {
            le32(boot, 36)
        } else {
            fat16_sectors
        };
        if !cluster_sectors.is_power_of_two()
            || cluster_sectors > 64
            || reserved == 0
            || !(1..=2).contains(&fats)
            || total > partition_sectors
        {
            return Err(Error::Corrupt);
        }
        if fat_sectors == 0 {
            return Err(Error::Corrupt);
        }
        let root_sectors = (u32::from(root_entries) * 32).div_ceil(SECTOR_BYTES as u32);
        let root = fats
            .checked_mul(fat_sectors)
            .and_then(|fat_area| reserved.checked_add(fat_area))
            .ok_or(Error::Corrupt)?;
        let data = root.checked_add(root_sectors).ok_or(Error::Corrupt)?;
        let clusters = total.checked_sub(data).ok_or(Error::Corrupt)? / cluster_sectors;
        let fat32 = clusters >= 65525;
        let (root_dir, fat_index, entry_bytes) = if fat32 {
            if clusters > 0x0fff_ffee || root_entries != 0 || fat16_sectors != 0 {
                return Err(Error::Corrupt);
            }
            if le16(boot, 42) != 0 || le16(boot, 19) != 0 {
                return Err(Error::Unsupported);
            }
            let flags = le16(boot, 40);
            let fat_index = if flags & 0x80 == 0 {
                0
            } else {
                u32::from(flags & 0xf)
            };
            let root_cluster = le32(boot, 44);
            if fat_index >= fats || !(2..=clusters + 1).contains(&root_cluster) {
                return Err(Error::Corrupt);
            }
            (Directory::Cluster(root_cluster), fat_index, 4)
        } else {
            if clusters < 4085 || root_entries == 0 || fat16_sectors == 0 {
                return Err(Error::Unsupported);
            }
            (Directory::Root, 0, 2)
        };
        if ((clusters + 2) * entry_bytes).div_ceil(SECTOR_BYTES as u32) > fat_sectors {
            return Err(Error::Corrupt);
        }
        if let Some(cache) = device.fat_cache() {
            cache.invalidate();
        }
        Ok(Self {
            device,
            #[cfg(feature = "sd-fat-write")]
            bounds: start..start + total,
            fat: start + reserved + fat_index * fat_sectors,
            root: start + root,
            root_entries,
            root_dir,
            fat32,
            data: start + data,
            clusters,
            cluster_sectors,
        })
    }

    pub fn is_fat32(&self) -> bool {
        self.fat32
    }

    pub fn stat(&self, path: &str) -> Result<Entry, Error> {
        Ok(self.lookup(path, |entry, _| entry)?.unwrap_or(Entry::ROOT))
    }

    pub fn read_dir(&self, path: &str, mut visit: impl FnMut(Entry)) -> Result<(), Error> {
        self.read_dir_named(path, |entry, _| visit(entry))
    }

    /// Visit each entry with its validated long name, when one is present.
    pub fn read_dir_named(
        &self,
        path: &str,
        mut visit: impl FnMut(Entry, Option<&str>),
    ) -> Result<(), Error> {
        let dir = match self.lookup(path, |entry, _| entry)? {
            None => self.root_dir,
            Some(entry) if entry.directory => Directory::Cluster(entry.cluster),
            Some(_) => return Err(Error::NotDirectory),
        };
        self.scan::<()>(dir, |entry, long_name| {
            visit(entry, long_name);
            ControlFlow::Continue(())
        })?;
        Ok(())
    }

    pub fn read_at(&self, path: &str, offset: u32, output: &mut [u8]) -> Result<usize, Error> {
        self.read_at_cursor(path, offset, output, &mut ReadCursor::default())
    }

    /// A positional read that keeps the chain position of one open file in
    /// `cursor` (REQ-08). The first read resolves the path and checks the
    /// chain once; later reads continue from the cursor, or walk from the
    /// first cluster after a backward seek. Each read crosses at most the
    /// clusters it copies, so sequential reads cost one FAT lookup per
    /// cluster boundary instead of a walk from the start.
    pub fn read_at_cursor(
        &self,
        path: &str,
        offset: u32,
        output: &mut [u8],
        cursor: &mut ReadCursor,
    ) -> Result<usize, Error> {
        let cluster_bytes = self.cluster_sectors * SECTOR_BYTES as u32;
        if cursor.first == 0 {
            let entry = self.stat(path)?;
            if entry.directory {
                return Err(Error::IsDirectory);
            }
            if entry.size == 0 {
                return Ok(0);
            }
            self.validate_file_chain(entry.cluster, entry.size.div_ceil(cluster_bytes))?;
            *cursor = ReadCursor { first: entry.cluster, size: entry.size, index: 0, cluster: entry.cluster };
        }
        let len = (cursor.size.saturating_sub(offset) as usize).min(output.len());
        if len == 0 {
            return Ok(0);
        }
        let target = offset / cluster_bytes;
        if target < cursor.index {
            (cursor.index, cursor.cluster) = (0, cursor.first);
        }
        while cursor.index < target {
            cursor.cluster = self.next_cluster(cursor.cluster)?.ok_or(Error::Corrupt)?;
            cursor.index += 1;
        }
        let mut position = offset % cluster_bytes;
        let mut bytes = [0; SECTOR_BYTES];
        let mut written = 0;
        while written < len {
            let sector = self.cluster_lba(cursor.cluster)? + position / SECTOR_BYTES as u32;
            let start = position as usize % SECTOR_BYTES;
            let whole = (len - written) / SECTOR_BYTES * SECTOR_BYTES;
            if start == 0 && whole != 0 {
                // Straight into the output, through every cluster that
                // follows the last one on the card. The links are looked up
                // first, so no other read falls into the run.
                let mut run = whole.min((cluster_bytes - position) as usize);
                position += run as u32;
                while run < whole {
                    let next = self.next_cluster(cursor.cluster)?.ok_or(Error::Corrupt)?;
                    let adjacent = next == cursor.cluster + 1;
                    (cursor.index, cursor.cluster, position) = (cursor.index + 1, next, 0);
                    if !adjacent {
                        break;
                    }
                    position = cluster_bytes.min((whole - run) as u32);
                    run += position as usize;
                }
                self.device.read_sectors(sector, &mut output[written..written + run])?;
                written += run;
            } else {
                self.device.read_sector(sector, &mut bytes)?;
                let count = (SECTOR_BYTES - start).min(len - written);
                output[written..written + count].copy_from_slice(&bytes[start..start + count]);
                written += count;
                position += count as u32;
            }
            if written < len && position == cluster_bytes {
                cursor.cluster = self.next_cluster(cursor.cluster)?.ok_or(Error::Corrupt)?;
                cursor.index += 1;
                position = 0;
            }
        }
        Ok(written)
    }

    /// Forget the cached FAT sector after the card was written.
    pub fn invalidate_fat_cache(&self) {
        if let Some(cache) = self.device.fat_cache() {
            cache.invalidate();
        }
    }

    fn lookup<T>(
        &self,
        path: &str,
        mut project: impl FnMut(Entry, Option<&str>) -> T,
    ) -> Result<Option<T>, Error> {
        let mut directory = self.root_dir;
        let mut components = path
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .peekable();
        while let Some(component) = components.next() {
            if !valid_long_component(component) {
                return Err(Error::InvalidPath);
            }
            let name = encode_name(component);
            let is_last = components.peek().is_none();
            let (entry, projected) = self
                .scan(directory, |entry, long| {
                    if name.is_some_and(|short| entry.name.eq_ignore_ascii_case(&short))
                        || long.is_some_and(|long| equal_long_names(long, component))
                    {
                        ControlFlow::Break((entry, is_last.then(|| project(entry, long))))
                    } else {
                        ControlFlow::Continue(())
                    }
                })?
                .ok_or(Error::NotFound)?;
            if is_last {
                return Ok(projected);
            }
            if !entry.directory {
                return Err(Error::NotDirectory);
            }
            directory = Directory::Cluster(entry.cluster);
        }
        Ok(None)
    }

    fn scan<T>(
        &self,
        dir: Directory,
        mut visit: impl FnMut(Entry, Option<&str>) -> ControlFlow<T>,
    ) -> Result<Option<T>, Error> {
        let mut buffer = [0; SECTOR_BYTES];
        let mut slots = LongNameSlots::default();
        let mut long_name = [0; LFN_UNITS * 3];
        let mut dir = dir;
        for _ in 0..self.clusters {
            let (lba, entries) = match dir {
                Directory::Root => (self.root, u32::from(self.root_entries)),
                Directory::Cluster(cluster) => {
                    (self.cluster_lba(cluster)?, self.cluster_sectors * 16)
                }
            };
            for index in 0..entries {
                if index % 16 == 0 {
                    self.device.read_sector(lba + index / 16, &mut buffer)?;
                }
                let start = index as usize % 16 * 32;
                let raw = &buffer[start..start + 32];
                if raw[0] == 0 {
                    return Ok(None);
                }
                if raw[0] != 0xe5 && raw[11] == 0x0f {
                    slots.push(raw);
                    continue;
                }
                if raw[0] == 0xe5 || raw[0] == b'.' || raw[11] & 0x08 != 0 {
                    slots.slots = 0;
                    continue;
                }
                let name: [u8; 11] = raw[..11].try_into().unwrap();
                let long = slots.take(&name, &mut long_name);
                if !name
                    .iter()
                    .all(|&byte| byte == b' ' || valid_name_byte(byte))
                {
                    continue;
                }
                let entry = Entry {
                    name,
                    directory: raw[11] & 0x10 != 0,
                    size: le32(raw, 28),
                    cluster: u32::from(le16(raw, 26))
                        | if self.fat32 {
                            u32::from(le16(raw, 20) & 0x0fff) << 16
                        } else {
                            0
                        },
                };
                if let ControlFlow::Break(found) = visit(entry, long) {
                    return Ok(Some(found));
                }
            }
            match dir {
                Directory::Root => return Ok(None),
                Directory::Cluster(cluster) => match self.next_cluster(cluster)? {
                    Some(next) => dir = Directory::Cluster(next),
                    None => return Ok(None),
                },
            }
        }
        Err(Error::Corrupt)
    }

    fn cluster_lba(&self, cluster: u32) -> Result<u32, Error> {
        cluster_lba(self.fat32, self.data, self.clusters, self.cluster_sectors, cluster)
    }

    fn next_cluster(&self, cluster: u32) -> Result<Option<u32>, Error> {
        self.cluster_lba(cluster)?;
        let (sector, index) = fat_location(self.fat32, self.fat, cluster);
        let (next, end_marker) = if let Some(cache) = self.device.fat_cache() {
            let mut cache = cache.0.borrow_mut();
            if cache.lba != sector {
                cache.lba = 0;
                self.device.read_sector(sector, &mut cache.bytes)?;
                cache.lba = sector;
            }
            fat_link(self.fat32, &cache.bytes, index)
        } else {
            let mut buffer = [0; SECTOR_BYTES];
            self.device.read_sector(sector, &mut buffer)?;
            fat_link(self.fat32, &buffer, index)
        };
        if next >= end_marker {
            Ok(None)
        } else {
            self.cluster_lba(next)?;
            Ok(Some(next))
        }
    }

    /// The first `min_clusters` links are distinct and the chain does not
    /// end before them. A cycle there is found (Brent) within 3 x
    /// `min_clusters` links, so the walk is bounded by the file, not by the
    /// card; links after the data the file can address are not read.
    fn validate_file_chain(&self, first: u32, min_clusters: u32) -> Result<(), Error> {
        let limit = min_clusters.saturating_mul(3).min(self.clusters);
        let (mut tortoise, mut hare) = (first, first);
        let (mut power, mut lambda) = (1u32, 0u32);
        for count in 1..=limit {
            match self.next_cluster(hare)? {
                None if count >= min_clusters => return Ok(()),
                None => return Err(Error::Corrupt),
                Some(next) => hare = next,
            }
            if hare == tortoise {
                return Err(Error::Corrupt);
            }
            lambda += 1;
            if lambda == power {
                (tortoise, power, lambda) = (hare, power.saturating_mul(2), 0);
            }
        }
        // A chain longer than the card is a cycle; one longer than the file
        // only carries unused clusters.
        if limit >= self.clusters { Err(Error::Corrupt) } else { Ok(()) }
    }
}

fn cluster_lba(fat32: bool, data: u32, clusters: u32, cluster_sectors: u32, cluster: u32) -> Result<u32, Error> {
    let reserved = if fat32 { 0x0fff_fff0 } else { 0xfff0 };
    if !(2..reserved).contains(&cluster) || cluster > clusters + 1 {
        return Err(Error::Corrupt);
    }
    Ok(data + (cluster - 2) * cluster_sectors)
}

fn fat_location(fat32: bool, fat: u32, cluster: u32) -> (u32, usize) {
    let offset = cluster * if fat32 { 4 } else { 2 };
    (fat + offset / SECTOR_BYTES as u32, offset as usize % SECTOR_BYTES)
}

fn fat_link(fat32: bool, bytes: &[u8; SECTOR_BYTES], index: usize) -> (u32, u32) {
    if fat32 {
        (le32(bytes, index) & 0x0fff_ffff, 0x0fff_fff8)
    } else {
        (u32::from(le16(bytes, index)), 0xfff8)
    }
}

impl<D: SdRead + ?Sized> ReadOnlyVolume for Fat<'_, D> {
    fn media_valid(&self) -> bool {
        self.device.media_valid()
    }

    fn stat(&self, path: &str) -> Result<DirEntry, crate::Error> {
        Ok(self
            .lookup(path, vfs_entry)
            .map_err(vfs_error)?
            .unwrap_or_else(|| vfs_entry(Entry::ROOT, None)))
    }

    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), crate::Error> {
        self.read_dir_named(path, |entry, long| visit(vfs_entry(entry, long)))
            .map_err(vfs_error)
    }

    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, crate::Error> {
        let offset = u32::try_from(offset).map_err(|_| crate::Error::OutOfBounds)?;
        self.read_at(path, offset, output).map_err(vfs_error)
    }

    fn read_at_cursor(
        &self,
        path: &str,
        offset: usize,
        output: &mut [u8],
        cursor: &mut ReadCursor,
    ) -> Result<usize, crate::Error> {
        let offset = u32::try_from(offset).map_err(|_| crate::Error::OutOfBounds)?;
        self.read_at_cursor(path, offset, output, cursor).map_err(vfs_error)
    }

    #[cfg(feature = "sd-streaming")]
    fn open_sd_stream(&self, path: &str) -> Result<streaming::File, crate::Error> {
        self.open_stream(path).map_err(vfs_error)
    }
}

fn vfs_entry(entry: Entry, long: Option<&str>) -> DirEntry {
    let mut short = [0; 12];
    DirEntry {
        name: long.unwrap_or_else(|| entry.name(&mut short)).into(),
        ty: if entry.directory {
            FileType::Dir
        } else {
            FileType::File
        },
        size: entry.size,
    }
}

fn vfs_error(error: Error) -> crate::Error {
    match error {
        Error::Io | Error::NoCard | Error::Timeout => crate::Error::Io,
        Error::Corrupt => crate::Error::Corrupt,
        Error::Unsupported => crate::Error::Unsupported,
        Error::NotFound => crate::Error::NotFound,
        Error::NotDirectory => crate::Error::NotDir,
        Error::IsDirectory => crate::Error::IsDir,
        Error::InvalidPath => crate::Error::InvalidPath,
    }
}

fn signature(sector: &[u8; SECTOR_BYTES]) -> bool {
    sector[510..] == [0x55, 0xaa]
}

fn le16(bytes: &[u8], index: usize) -> u16 {
    u16::from_le_bytes(bytes[index..index + 2].try_into().unwrap())
}

fn le32(bytes: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(bytes[index..index + 4].try_into().unwrap())
}

fn valid_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"$%'-_@~`!(){}^#&".contains(&byte)
}

fn valid_long_character(character: char) -> bool {
    !character.is_control() && !matches!(character, '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|')
}

fn valid_long_component(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && name.encode_utf16().count() <= LFN_UNITS
        && name.chars().all(valid_long_character)
}

fn equal_long_names(left: &str, right: &str) -> bool {
    let mut right = right.chars();
    left.chars().all(|left| {
        right
            .next()
            .is_some_and(|right| left.to_uppercase().eq(right.to_uppercase()))
    }) && right.next().is_none()
}

fn encode_name(path: &str) -> Option<[u8; 11]> {
    let (base, extension) = path.split_once('.').unwrap_or((path, ""));
    if base.is_empty()
        || base.len() > 8
        || extension.len() > 3
        || !base.bytes().chain(extension.bytes()).all(valid_name_byte)
    {
        return None;
    }
    let mut result = [b' '; 11];
    result[..base.len()].copy_from_slice(base.as_bytes());
    result[8..8 + extension.len()].copy_from_slice(extension.as_bytes());
    Some(result)
}
