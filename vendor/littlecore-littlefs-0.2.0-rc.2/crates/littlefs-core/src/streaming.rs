use core::cmp::{min, Ordering};

#[cfg(feature = "format")]
pub mod format;
#[cfg(feature = "legacy-migration")]
pub mod migration;

const END_ID: usize = 0x3ff;
pub const MAX_NAME_BYTES: usize = 255;
const INVALID_BLOCK: u32 = u32::MAX;
const CRC_INIT: u32 = 0xffff_ffff;
const LOOKUP_BATCH: usize = 8;
const EDGE_BATCH: usize = 8;

/// The medium must not change while mounted. Reads may fail after modifying output.
pub trait ReadDevice {
    type Error;

    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub block_size: u32,
    pub block_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidGeometry,
    InvalidCacheSize,
    Io,
    Corrupt,
    NotLittleFs,
    UnsupportedVersion(u32),
    GeometryMismatch,
    Unformatted,
    NotFound,
    NotDirectory,
    IsDirectory,
    InvalidPath,
    NameTooLong,
    InvalidHandle,
    TooManyFiles,
    RecoveryRequired(RecoveryKind),
    TooManyOpenDirectories,
    UnsupportedUnlinkedMetadata,
    OutOfRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryKind {
    Move {
        id: u16,
        pair: [u32; 2],
        superblock_update: bool,
    },
    Orphans {
        count: u16,
        superblock_update: bool,
    },
    MoveAndOrphans {
        id: u16,
        pair: [u32; 2],
        count: u16,
        superblock_update: bool,
    },
    SuperblockUpdate,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoStats {
    pub device_reads: u64,
    pub device_bytes: u64,
}

#[derive(Clone, Copy)]
struct EntryRef {
    name_offset: u16,
    name_len: u16,
    structure_offset: u16,
    structure_len: u16,
    name_type: u16,
    structure_type: u16,
}

pub struct DirectoryState {
    pair: [u32; 2],
    summary: MetadataSummary,
}

impl DirectoryState {
    pub const fn new() -> Self {
        Self {
            pair: [INVALID_BLOCK; 2],
            summary: MetadataSummary::EMPTY,
        }
    }

    pub const fn entry_count(&self) -> usize {
        self.summary.count
    }

    pub const fn metadata_block(&self) -> u32 {
        self.summary.block
    }

    pub const fn pair(&self) -> [u32; 2] {
        self.pair
    }

    pub const fn revision(&self) -> u32 {
        self.summary.revision
    }
}

impl Default for DirectoryState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Inline,
    Ctz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileHandle {
    kind: FileKind,
    size: u32,
    position: u32,
    metadata_block: u32,
    inline_offset: u32,
    head_block: u32,
}

pub const FILE_HANDLE_BYTES: usize = core::mem::size_of::<FileHandle>();
pub const MAX_OPEN_FILES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileToken {
    slot: u8,
    generation: u32,
}

struct FileTable {
    handles: [Option<FileHandle>; MAX_OPEN_FILES],
    generations: [u32; MAX_OPEN_FILES],
}

impl FileTable {
    const fn new() -> Self {
        Self {
            handles: [None; MAX_OPEN_FILES],
            generations: [0; MAX_OPEN_FILES],
        }
    }

    fn get_mut(&mut self, token: FileToken) -> Result<&mut FileHandle, Error> {
        let index = usize::from(token.slot);
        if self.generations.get(index) != Some(&token.generation) {
            return Err(Error::InvalidHandle);
        }
        self.handles
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(Error::InvalidHandle)
    }
}

pub const FILE_HANDLE_TABLE_BYTES: usize = core::mem::size_of::<FileTable>();

impl FileHandle {
    pub const fn size(&self) -> u32 {
        self.size
    }

    pub const fn position(&self) -> u32 {
        self.position
    }

    pub const fn kind(&self) -> FileKind {
        self.kind
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryEntry {
    pub kind: FileKindOrDirectory,
    pub size: u32,
    pub name_len: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKindOrDirectory {
    File(FileKind),
    Directory,
    Superblock,
}

#[derive(Clone, Copy)]
struct DirectoryHandle {
    pair: [u32; 2],
    summary: Option<MetadataSummary>,
    id: usize,
    tail_hops: u32,
    finished: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectoryToken {
    generation: u32,
}

pub const DIRECTORY_HANDLE_BYTES: usize = core::mem::size_of::<DirectoryHandle>();

#[derive(Clone, Copy)]
struct MetadataSummary {
    block: u32,
    revision: u32,
    end_offset: u32,
    end_tag: u32,
    count: usize,
    tail: [u32; 2],
    split: bool,
    has_directory_tag: bool,
    recovery_state: [u8; 12],
    valid: bool,
}

impl MetadataSummary {
    const EMPTY: Self = Self {
        block: INVALID_BLOCK,
        revision: 0,
        end_offset: 0,
        end_tag: 0,
        count: 0,
        tail: [INVALID_BLOCK; 2],
        split: false,
        has_directory_tag: false,
        recovery_state: [0; 12],
        valid: false,
    };
}

#[derive(Clone, Copy)]
struct TagRef {
    kind: u16,
    offset: u16,
    len: u16,
}

#[derive(Clone, Copy)]
struct NameRef {
    block: u32,
    offset: u16,
    len: u16,
}

pub struct StreamingFs<D, const CACHE_SIZE: usize> {
    device: D,
    geometry: Geometry,
    cache: [u8; CACHE_SIZE],
    files: FileTable,
    directory: Option<DirectoryHandle>,
    directory_generation: u32,
    cache_block: u32,
    cache_offset: u32,
    cache_len: u32,
    root: [u32; 2],
    stats: IoStats,
}

impl<D: ReadDevice, const CACHE_SIZE: usize> StreamingFs<D, CACHE_SIZE> {
    pub fn mount(device: D, geometry: Geometry) -> Result<Self, Error> {
        if geometry.block_size < 128
            || geometry.block_size > u16::MAX as u32
            || geometry.block_count < 2
        {
            return Err(Error::InvalidGeometry);
        }
        if CACHE_SIZE == 0 || CACHE_SIZE > geometry.block_size as usize {
            return Err(Error::InvalidCacheSize);
        }

        let mut fs = Self {
            device,
            geometry,
            cache: [0; CACHE_SIZE],
            files: FileTable::new(),
            directory: None,
            directory_generation: 0,
            cache_block: INVALID_BLOCK,
            cache_offset: 0,
            cache_len: 0,
            root: [0, 1],
            stats: IoStats::default(),
        };
        fs.validate_tree()?;
        Ok(fs)
    }

    pub const fn geometry(&self) -> Geometry {
        self.geometry
    }

    pub const fn root_pair(&self) -> [u32; 2] {
        self.root
    }

    pub const fn io_stats(&self) -> IoStats {
        self.stats
    }

    pub const fn open_file_capacity(&self) -> usize {
        MAX_OPEN_FILES
    }

    pub fn open_file_count(&self) -> usize {
        self.files
            .handles
            .iter()
            .filter(|handle| handle.is_some())
            .count()
    }

    pub fn reset_io_stats(&mut self) {
        self.stats = IoStats::default();
    }

    pub fn unmount(self) -> D {
        self.device
    }

    fn open(&mut self, path: &[u8], state: &mut DirectoryState) -> Result<FileHandle, Error> {
        let mut remaining = path;
        let mut pair = self.root;
        let mut traversed = 0u32;

        loop {
            let component = tiny_path::take(&mut remaining, [b'/'; 2]).ok_or(Error::IsDirectory)?;
            if component.is_empty() || component.len() > MAX_NAME_BYTES {
                return Err(Error::NameTooLong);
            }
            if component == b"." || component == b".." {
                return Err(Error::InvalidPath);
            }
            let has_more = !skip_slashes(remaining).is_empty();
            let requires_directory = !remaining.is_empty() && !has_more;

            let found = self.find_name(pair, component, state, &mut traversed)?;
            if has_more || requires_directory {
                if found.entry.name_type != 2 {
                    return Err(Error::NotDirectory);
                }
                pair = self.read_pair(found.metadata_block, found.entry)?;
                continue;
            }
            if found.entry.name_type != 1 {
                return if found.entry.name_type == 2 {
                    Err(Error::IsDirectory)
                } else {
                    Err(Error::NotFound)
                };
            }
            return self.file_handle(found.metadata_block, found.entry);
        }
    }

    pub fn open_file(
        &mut self,
        path: &[u8],
        state: &mut DirectoryState,
    ) -> Result<FileToken, Error> {
        let index = self
            .files
            .handles
            .iter()
            .position(Option::is_none)
            .ok_or(Error::TooManyFiles)?;
        let handle = self.open(path, state)?;
        let generation = self.files.generations[index]
            .checked_add(1)
            .ok_or(Error::OutOfRange)?;
        self.files.generations[index] = generation;
        self.files.handles[index] = Some(handle);
        Ok(FileToken {
            slot: index as u8,
            generation,
        })
    }

    pub fn read_file(&mut self, token: FileToken, output: &mut [u8]) -> Result<usize, Error> {
        let mut file = *self.files.get_mut(token)?;
        let count = self.read(&mut file, output)?;
        self.files.handles[usize::from(token.slot)] = Some(file);
        Ok(count)
    }

    pub fn seek_file(&mut self, token: FileToken, position: u32) -> Result<u32, Error> {
        let mut file = *self.files.get_mut(token)?;
        let result = self.seek(&mut file, position)?;
        self.files.handles[usize::from(token.slot)] = Some(file);
        Ok(result)
    }

    pub fn file_size(&self, token: FileToken) -> Result<u32, Error> {
        let index = usize::from(token.slot);
        if self.files.generations.get(index) != Some(&token.generation) {
            return Err(Error::InvalidHandle);
        }
        self.files.handles[index]
            .as_ref()
            .map(FileHandle::size)
            .ok_or(Error::InvalidHandle)
    }

    pub fn close_file(&mut self, token: FileToken) -> Result<(), Error> {
        let index = usize::from(token.slot);
        self.files.get_mut(token)?;
        self.files.handles[index] = None;
        Ok(())
    }

    pub fn stat(
        &mut self,
        path: &[u8],
        state: &mut DirectoryState,
    ) -> Result<DirectoryEntry, Error> {
        let mut remaining = skip_slashes(path);
        if remaining.is_empty() {
            return Ok(DirectoryEntry {
                kind: FileKindOrDirectory::Directory,
                size: 0,
                name_len: 0,
            });
        }

        let mut pair = self.root;
        let mut traversed = 0u32;
        loop {
            let component = tiny_path::take(&mut remaining, [b'/'; 2]).ok_or(Error::NameTooLong)?;
            if component.is_empty() || component.len() > MAX_NAME_BYTES {
                return Err(Error::NameTooLong);
            }
            if component == b"." || component == b".." {
                return Err(Error::InvalidPath);
            }

            let has_more = !skip_slashes(remaining).is_empty();
            let requires_directory = !remaining.is_empty() && !has_more;
            let found = self.find_name(pair, component, state, &mut traversed)?;
            if has_more {
                if found.entry.name_type != 2 {
                    return Err(Error::NotDirectory);
                }
                pair = self.read_pair(found.metadata_block, found.entry)?;
                remaining = skip_slashes(remaining);
                continue;
            }
            if requires_directory && found.entry.name_type != 2 {
                return Err(Error::NotDirectory);
            }
            return self.entry_info(found.metadata_block, found.entry);
        }
    }

    pub fn open_dir(
        &mut self,
        path: &[u8],
        state: &mut DirectoryState,
    ) -> Result<DirectoryToken, Error> {
        if self.directory.is_some() {
            return Err(Error::TooManyOpenDirectories);
        }
        let mut remaining = skip_slashes(path);
        let mut pair = self.root;
        let mut traversed = 0u32;

        while let Some(component) = tiny_path::take(&mut remaining, [b'/'; 2]) {
            if component.is_empty() || component.len() > MAX_NAME_BYTES {
                return Err(Error::NameTooLong);
            }
            if component == b"." || component == b".." {
                return Err(Error::InvalidPath);
            }
            let found = self.find_name(pair, component, state, &mut traversed)?;
            if found.entry.name_type != 2 {
                return Err(Error::NotDirectory);
            }
            pair = self.read_pair(found.metadata_block, found.entry)?;
        }

        let directory = DirectoryHandle {
            pair,
            summary: None,
            id: 0,
            tail_hops: 0,
            finished: false,
        };
        let generation = self
            .directory_generation
            .checked_add(1)
            .ok_or(Error::OutOfRange)?;
        self.directory_generation = generation;
        self.directory = Some(directory);
        Ok(DirectoryToken { generation })
    }

    pub fn read_dir(
        &mut self,
        token: DirectoryToken,
        state: &mut DirectoryState,
        name_output: &mut [u8],
    ) -> Result<Option<DirectoryEntry>, Error> {
        let mut directory = self.directory_for(token)?;
        let result = self.read_dir_inner(&mut directory, state, name_output);
        self.directory = Some(directory);
        result
    }

    fn read_dir_inner(
        &mut self,
        directory: &mut DirectoryHandle,
        state: &mut DirectoryState,
        name_output: &mut [u8],
    ) -> Result<Option<DirectoryEntry>, Error> {
        if directory.finished {
            return Ok(None);
        }

        loop {
            let summary = match directory.summary {
                Some(summary) => summary,
                None => self.select_pair(directory.pair)?,
            };
            directory.summary = Some(summary);
            *state = DirectoryState {
                pair: directory.pair,
                summary,
            };
            while directory.id < state.summary.count {
                let id = directory.id;
                let entry = self.entry_at(state.summary, id)?;
                if entry.name_type == 0xff {
                    directory.id += 1;
                    continue;
                }
                if entry.name_len as usize > name_output.len() {
                    return Err(Error::NameTooLong);
                }
                self.read_bytes(
                    state.summary.block,
                    u32::from(entry.name_offset),
                    &mut name_output[..entry.name_len as usize],
                )?;
                let mut info = self.entry_info(state.summary.block, entry)?;
                info.name_len = entry.name_len;
                directory.id = directory.id.checked_add(1).ok_or(Error::Corrupt)?;
                return Ok(Some(info));
            }

            if !state.summary.split {
                directory.finished = true;
                return Ok(None);
            }
            directory.tail_hops = directory.tail_hops.checked_add(1).ok_or(Error::Corrupt)?;
            if directory.tail_hops > self.geometry.block_count {
                return Err(Error::Corrupt);
            }
            directory.pair = state.summary.tail;
            directory.id = 0;
            directory.summary = None;
        }
    }

    pub fn close_dir(&mut self, token: DirectoryToken) -> Result<(), Error> {
        self.directory_for(token)?;
        self.directory = None;
        Ok(())
    }

    pub fn open_directory_count(&self) -> usize {
        usize::from(self.directory.is_some())
    }

    fn directory_for(&self, token: DirectoryToken) -> Result<DirectoryHandle, Error> {
        if token.generation != self.directory_generation {
            return Err(Error::InvalidHandle);
        }
        self.directory.ok_or(Error::InvalidHandle)
    }

    fn read(&mut self, file: &mut FileHandle, output: &mut [u8]) -> Result<usize, Error> {
        let available = file.size.saturating_sub(file.position) as usize;
        let requested = min(available, output.len());
        if requested == 0 {
            return Ok(0);
        }

        match file.kind {
            FileKind::Inline => {
                let offset = file
                    .inline_offset
                    .checked_add(file.position)
                    .ok_or(Error::OutOfRange)?;
                self.read_bytes(file.metadata_block, offset, &mut output[..requested])?;
            }
            FileKind::Ctz => {
                let mut copied = 0usize;
                while copied < requested {
                    let position = file.position as usize + copied;
                    let (block, offset) = self.ctz_find(file.head_block, file.size, position)?;
                    let block_remaining = self.geometry.block_size as usize - offset;
                    let amount = min(requested - copied, block_remaining);
                    self.read_bytes(block, offset as u32, &mut output[copied..copied + amount])?;
                    copied += amount;
                }
            }
        }
        file.position = file
            .position
            .checked_add(requested as u32)
            .ok_or(Error::OutOfRange)?;
        Ok(requested)
    }

    fn seek(&self, file: &mut FileHandle, position: u32) -> Result<u32, Error> {
        file.position = position;
        Ok(file.position)
    }

    fn find_name(
        &mut self,
        mut pair: [u32; 2],
        name: &[u8],
        state: &mut DirectoryState,
        traversed: &mut u32,
    ) -> Result<FoundEntry, Error> {
        loop {
            self.load_directory(pair, state)?;
            for base in (0..state.summary.count).step_by(LOOKUP_BATCH) {
                let count = min(LOOKUP_BATCH, state.summary.count - base);
                if let Some(id) = self.match_name_batch(state.summary, base, count, name)? {
                    return Ok(FoundEntry {
                        metadata_block: state.summary.block,
                        entry: self.entry_at(state.summary, id)?,
                    });
                }
            }
            if !state.summary.split {
                return Err(Error::NotFound);
            }
            *traversed = traversed.checked_add(1).ok_or(Error::Corrupt)?;
            if *traversed > self.geometry.block_count {
                return Err(Error::Corrupt);
            }
            pair = state.summary.tail;
        }
    }

    fn load_directory(&mut self, pair: [u32; 2], output: &mut DirectoryState) -> Result<(), Error> {
        // The caller can use the same state for unrelated lookups between reads.
        *output = DirectoryState {
            pair,
            summary: self.select_pair(pair)?,
        };
        Ok(())
    }

    fn select_pair(&mut self, pair: [u32; 2]) -> Result<MetadataSummary, Error> {
        validate_pair(pair, self.geometry.block_count)?;
        let first = self.scan_block(pair[0]);
        let second = self.scan_block(pair[1]);
        let selected = match (first, second) {
            (Ok(a), Ok(b)) => {
                if revision_is_newer(b.revision, a.revision) {
                    b
                } else {
                    a
                }
            }
            (Ok(a), Err(Error::Corrupt | Error::Unformatted)) => a,
            (Err(Error::Corrupt | Error::Unformatted), Ok(b)) => b,
            (Err(Error::Unformatted), Err(Error::Unformatted)) => return Err(Error::Unformatted),
            (Err(Error::Corrupt), Err(Error::Unformatted))
            | (Err(Error::Unformatted), Err(Error::Corrupt)) => return Err(Error::Corrupt),
            (Err(error), _) | (_, Err(error)) => return Err(error),
        };
        Ok(selected)
    }

    fn scan_block(&mut self, block: u32) -> Result<MetadataSummary, Error> {
        if block >= self.geometry.block_count {
            return Err(Error::Corrupt);
        }
        let mut revision_bytes = [0; 4];
        self.read_bytes(block, 0, &mut revision_bytes)?;
        let revision = read_le_u32(&revision_bytes);
        let mut crc = crc_update(CRC_INIT, &revision_bytes);
        let mut offset = 4u32;
        let mut previous_tag = u32::MAX;
        let mut working = MetadataSummary {
            block,
            revision,
            ..MetadataSummary::EMPTY
        };
        let mut committed = working;
        let mut pending_error = None;

        while offset.checked_add(4).ok_or(Error::Corrupt)? <= self.geometry.block_size {
            let mut raw_bytes = [0; 4];
            self.read_bytes(block, offset, &mut raw_bytes)?;
            crc = crc_update(crc, &raw_bytes);
            let raw = u32::from_be_bytes(raw_bytes);
            let tag = raw ^ previous_tag;
            if tag & 0x8000_0000 != 0 {
                break;
            }

            let payload_len = tag_payload_len(tag);
            let total_len = 4u32.checked_add(payload_len as u32).ok_or(Error::Corrupt)?;
            if offset.checked_add(total_len).ok_or(Error::Corrupt)? > self.geometry.block_size {
                break;
            }
            let type2 = (tag >> 20) & 0x780;
            if type2 == 0x500 {
                if payload_len < 4 {
                    break;
                }
                let mut expected = [0; 4];
                self.read_bytes(block, offset + 4, &mut expected)?;
                if crc != read_le_u32(&expected) {
                    break;
                }
                if let Some(error) = pending_error {
                    return Err(error);
                }
                working.valid = true;
                working.end_offset = offset + total_len;
                working.end_tag = tag ^ (((tag >> 20) & 1) << 31);
                committed = working;
                previous_tag = working.end_tag;
                crc = CRC_INIT;
                offset += total_len;
                continue;
            }

            self.crc_range(block, offset + 4, payload_len as u32, &mut crc)?;
            if pending_error.is_none() {
                let mut candidate = working;
                match self.apply_summary_tag(block, offset + 4, tag, &mut candidate) {
                    Ok(()) => working = candidate,
                    Err(error) => pending_error = Some(error),
                }
            }
            previous_tag = tag;
            offset += total_len;
        }
        if committed.valid {
            Ok(committed)
        } else if revision == u32::MAX
            && self
                .read_u32_le(block, 4)
                .is_ok_and(|word| word == u32::MAX)
        {
            Err(Error::Unformatted)
        } else {
            Err(Error::Corrupt)
        }
    }

    fn apply_summary_tag(
        &mut self,
        block: u32,
        body_offset: u32,
        tag: u32,
        summary: &mut MetadataSummary,
    ) -> Result<(), Error> {
        let tag_type = tag >> 20 & 0x7ff;
        let id = (tag >> 10 & 0x3ff) as usize;
        match tag_type {
            0x001 | 0x002 | 0x0ff => {
                if id == END_ID || !(1..=MAX_NAME_BYTES).contains(&tag_payload_len(tag)) {
                    return Err(Error::Corrupt);
                }
                summary.count = summary.count.max(id + 1);
            }
            0x400..=0x4ff => {
                let delta = splice(tag_type);
                if id > summary.count
                    || (delta < 0 && id + delta.unsigned_abs() > summary.count)
                    || tag_payload_len(tag) != 0
                {
                    return Err(Error::Corrupt);
                }
                summary.count = summary
                    .count
                    .checked_add_signed(delta)
                    .ok_or(Error::Corrupt)?;
                if summary.count > END_ID {
                    return Err(Error::Corrupt);
                }
            }
            0x200 | 0x202 if tag_payload_len(tag) != 8 => {
                return Err(Error::Corrupt);
            }
            0x200 => summary.has_directory_tag = true,
            0x600 | 0x601 => {
                if tag_payload_len(tag) != 8 {
                    return Err(Error::Corrupt);
                }
                summary.tail = [
                    self.read_u32_le(block, body_offset)?,
                    self.read_u32_le(block, body_offset + 4)?,
                ];
                summary.split = tag_type == 0x601;
            }
            0x7ff => {
                if tag & 0x3ff == 0x3ff {
                    summary.recovery_state = [0; 12];
                    return Ok(());
                }
                if tag_payload_len(tag) != 12 {
                    return Err(Error::Corrupt);
                }
                for index in 0..12 {
                    summary.recovery_state[index] =
                        self.read_byte(block, body_offset + index as u32)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_tree(&mut self) -> Result<(), Error> {
        let mut pair = [0u32, 1];
        let mut count = 0;
        let mut root = None;
        let mut recovery_state = [0; 12];
        let mut anchor = pair;
        let mut period = 1u32;
        let mut distance = 0;
        while pair != [INVALID_BLOCK; 2] {
            if count == self.geometry.block_count / 2 {
                return Err(Error::Corrupt);
            }
            count += 1;
            let summary = self.select_pair(pair)?;
            if let Some(tag) = self.lookup_tag(summary, 0, 0x7ff, 0xff)? {
                if tag.len == 8
                    && self.matches_bytes(summary.block, tag.offset.into(), b"littlefs")?
                {
                    self.check_superblock(summary)?;
                    root = Some(pair);
                }
            }
            for (current, delta) in recovery_state.iter_mut().zip(summary.recovery_state) {
                *current ^= delta;
            }
            if summary.split || summary.tail != [INVALID_BLOCK; 2] {
                validate_pair(summary.tail, self.geometry.block_count)?;
            }
            pair = summary.tail;
            if same_pair(pair, anchor) {
                return Err(Error::Corrupt);
            }
            distance += 1;
            if distance == period {
                anchor = pair;
                period = period.saturating_mul(2);
                distance = 0;
            }
        }
        self.root = root.ok_or(Error::NotLittleFs)?;
        if count == 1 {
            let summary = self.select_pair(self.root)?;
            if self.next_child(summary, 0)?.is_some() {
                return self.validate_unlinked_tree();
            }
        }
        if recovery_state.iter().any(|byte| *byte != 0) {
            return Err(Error::RecoveryRequired(recovery_kind(recovery_state)));
        }
        // Read-only mounts refuse any armed gstate above, so no orphan
        // tolerance applies; the strict edge invariant holds.
        self.validate_namespace(count, 0)
    }

    // Older images made by the Rust writer may omit the global soft-tail list.
    // Keep that noncanonical compatibility path separate from the C traversal.
    #[inline(never)]
    fn validate_unlinked_tree(&mut self) -> Result<(), Error> {
        let mut pairs = [[INVALID_BLOCK; 2]; 96];
        let mut continuations = [0u32; 3];
        pairs[0] = self.root;
        let mut count = 1;
        let mut index = 0;
        let mut recovery = [0; 12];
        while index < count {
            let summary = self.select_pair(pairs[index])?;
            if !summary.split && summary.tail != [INVALID_BLOCK; 2] {
                // This profile reconstructs a namespace without global soft
                // links. Ignoring a surviving link could omit recovery deltas.
                return Err(Error::UnsupportedUnlinkedMetadata);
            }
            for (byte, delta) in recovery.iter_mut().zip(summary.recovery_state) {
                *byte ^= delta;
            }
            let mut next = 0;
            while let Some((child, slot)) = self.next_child(summary, next)? {
                if pairs[..count]
                    .iter()
                    .any(|known| pairs_overlap(*known, child))
                {
                    return Err(Error::Corrupt);
                }
                *pairs
                    .get_mut(count)
                    .ok_or(Error::UnsupportedUnlinkedMetadata)? = child;
                if slot == summary.count {
                    continuations[count / 32] |= 1 << (count % 32);
                }
                count += 1;
                next = slot + 1;
            }
            index += 1;
        }
        if recovery.iter().any(|byte| *byte != 0) {
            return Err(Error::RecoveryRequired(recovery_kind(recovery)));
        }
        // The worklist above established that every child and split edge is
        // unique and acyclic. A hard tail continues the same name sequence.
        for (index, &pair) in pairs[..count].iter().enumerate() {
            if continuations[index / 32] & (1 << (index % 32)) == 0 {
                let summary = self.select_pair(pair)?;
                self.validate_directory(summary)?;
            }
        }
        Ok(())
    }

    /// Validate the tail-chain/DIRSTRUCT edge graph. `orphan_tolerance` is
    /// the mounted orphan count: an armed image (crash between a directory
    /// remove's DELETE commit and its tail-splice commit) legitimately
    /// leaves the spliced-out directory pair chained but with no incoming
    /// namespace edge; C mounts such images and `lfs_fs_deorphan` splices
    /// them out lazily, so up to that many unlinked nodes are accepted.
    fn validate_namespace(&mut self, pair_count: u32, orphan_tolerance: u32) -> Result<(), Error> {
        // Each pair must own two distinct blocks. Check ownership in fixed-size
        // windows rather than keeping a bitmap proportional to the device.
        let mut base = 0;
        while base < self.geometry.block_count {
            let mut seen = [0u32; 8];
            let mut pair = [0u32, 1];
            for _ in 0..pair_count {
                for block in pair {
                    if let Some(index) = block.checked_sub(base).filter(|index| *index < 256) {
                        let word = &mut seen[(index / 32) as usize];
                        let mask = 1 << (index % 32);
                        if *word & mask != 0 {
                            return Err(Error::Corrupt);
                        }
                        *word |= mask;
                    }
                }
                pair = self.select_pair(pair)?.tail;
            }
            base = base.saturating_add(256);
        }

        let mut pair = [0, 1];
        let mut namespace_count = pair_count;
        while !same_pair(pair, self.root) {
            namespace_count = namespace_count.checked_sub(1).ok_or(Error::Corrupt)?;
            let summary = self.select_pair(pair)?;
            pair = summary.tail;
        }
        let unlinked = self.validate_incoming_edges(namespace_count, orphan_tolerance)?;

        // Unique incoming edges still permit disconnected cycles. Walk from
        // root and require every listed pair to be reached. `unlinked` pairs
        // are the tolerated armed-image nodes with no incoming edge (removed
        // directory awaiting deorphan); they are excluded because the
        // root-reachability walk traverses edges and cannot reach them. A
        // fully clean image has `unlinked == 0`, so this reduces to the
        // original require-all-reached invariant exactly.
        let mut remaining = namespace_count
            .checked_sub(1)
            .and_then(|n| n.checked_sub(unlinked))
            .ok_or(Error::Corrupt)?;
        let mut next = 0;
        loop {
            let summary = self.select_pair(pair)?;
            if let Some((child, _)) = self.next_child(summary, next)? {
                remaining = remaining.checked_sub(1).ok_or(Error::Corrupt)?;
                pair = child;
                next = 0;
            } else if same_pair(pair, self.root) {
                return if remaining == 0 {
                    Ok(())
                } else {
                    Err(Error::Corrupt)
                };
            } else {
                let (parent, slot) = self.find_parent(pair, namespace_count)?;
                pair = parent;
                next = slot + 1;
            }
        }
    }

    #[inline(never)]
    fn validate_incoming_edges(
        &mut self,
        pair_count: u32,
        orphan_tolerance: u32,
    ) -> Result<u32, Error> {
        // Chain nodes with no incoming namespace edge. Zero for a clean image;
        // up to `orphan_tolerance` for an armed image (removed directory still
        // on the tail chain, awaiting lazy `lfs_fs_deorphan`).
        let mut unlinked = 0u32;
        let mut edges_global = 0u32;
        let mut batch_head = self.root;
        let mut left = pair_count;
        while left != 0 {
            let mut batch = [[INVALID_BLOCK; 2]; EDGE_BATCH];
            let count = min(left, EDGE_BATCH as u32) as usize;
            for pair in &mut batch[..count] {
                *pair = batch_head;
                batch_head = self.select_pair(batch_head)?.tail;
            }
            let mut seen = 0u32;
            let mut edges = 0u32;
            let mut pair = self.root;
            let mut continuation = false;
            for _ in 0..pair_count {
                let summary = self.select_pair(pair)?;
                if left == pair_count && !continuation {
                    self.validate_directory(summary)?;
                }
                continuation = summary.split;
                let mut next = 0;
                while let Some((edge, slot)) = self.next_child(summary, next)? {
                    edges = edges.checked_add(1).ok_or(Error::Corrupt)?;
                    for (index, target) in batch[..count].iter().enumerate() {
                        if pairs_overlap(edge, *target) {
                            let bit = 1 << index;
                            if !same_pair(edge, *target)
                                || seen & bit != 0
                                || same_pair(*target, self.root)
                            {
                                return Err(Error::Corrupt);
                            }
                            seen |= bit;
                        }
                    }
                    next = slot + 1;
                }
                pair = summary.tail;
            }
            edges_global = edges;
            // `expected` is this batch's non-root chain nodes, each of which
            // must carry exactly one incoming edge (or be a tolerated orphan).
            // `seen` is a subset (an edge onto the root bit is rejected above
            // and every bit is in range), so the expected-but-unseen bits are
            // this batch's unlinked nodes; they are summed across batches and
            // reconciled with the global edge total after the loop.
            let expected = (1 << count) - 1 - u32::from(left == pair_count);
            unlinked = unlinked
                .checked_add((expected & !seen).count_ones())
                .ok_or(Error::Corrupt)?;
            left -= count as u32;
        }
        // Every non-root chain node carries exactly one incoming edge or is a
        // tolerated armed-image orphan; a dangling edge (onto a block off the
        // chain) or a duplicate edge would break this accounting either way.
        if edges_global.checked_add(unlinked) != Some(pair_count - 1) {
            return Err(Error::Corrupt);
        }
        if unlinked > orphan_tolerance {
            return Err(Error::Corrupt);
        }
        Ok(unlinked)
    }

    #[inline(never)]
    fn validate_directory(&mut self, head: MetadataSummary) -> Result<(), Error> {
        let mut previous = None;
        let mut ordered = true;
        let mut summary = head;
        loop {
            for id in 0..summary.count {
                let entry = self.entry_at(summary, id)?;
                if entry.name_type == 0xff {
                    continue;
                }
                let current = NameRef {
                    block: summary.block,
                    offset: entry.name_offset,
                    len: entry.name_len,
                };
                let mut reserved = current.len <= 2;
                for i in 0..u32::from(current.len) {
                    let byte = self.read_byte(current.block, u32::from(current.offset) + i)?;
                    if matches!(byte, 0 | b'/') {
                        return Err(Error::Corrupt);
                    }
                    reserved &= byte == b'.';
                }
                if reserved {
                    return Err(Error::Corrupt);
                }
                if let Some(last) = previous {
                    match self.compare_names(last, current)? {
                        Ordering::Equal => return Err(Error::Corrupt),
                        Ordering::Greater => ordered = false,
                        Ordering::Less => {}
                    }
                }
                previous = Some(current);
            }
            if !summary.split {
                break;
            }
            summary = self.select_pair(summary.tail)?;
        }
        if !ordered {
            self.validate_unordered_names(head)?;
        }
        Ok(())
    }

    // Older writers also produce unique, unsorted names. Rescan earlier IDs
    // only for such directories, without a directory-sized name index.
    #[inline(never)]
    fn validate_unordered_names(&mut self, head: MetadataSummary) -> Result<(), Error> {
        let mut summary = head;
        loop {
            for id in 0..summary.count {
                let current = self.entry_at(summary, id)?;
                if current.name_type == 0xff {
                    continue;
                }
                let mut prior = head;
                loop {
                    let here = prior.block == summary.block;
                    for earlier in 0..if here { id } else { prior.count } {
                        let name = self
                            .lookup_tag(prior, earlier, 0x700, 0)?
                            .ok_or(Error::Corrupt)?;
                        if name.kind != 0xff
                            && name.len == current.name_len
                            && self.compare_names(
                                NameRef {
                                    block: prior.block,
                                    offset: name.offset,
                                    len: name.len,
                                },
                                NameRef {
                                    block: summary.block,
                                    offset: current.name_offset,
                                    len: current.name_len,
                                },
                            )? == Ordering::Equal
                        {
                            return Err(Error::Corrupt);
                        }
                    }
                    if here {
                        break;
                    }
                    prior = self.select_pair(prior.tail)?;
                }
            }
            if !summary.split {
                return Ok(());
            }
            summary = self.select_pair(summary.tail)?;
        }
    }

    fn compare_names(&mut self, a: NameRef, b: NameRef) -> Result<Ordering, Error> {
        let common = u32::from(min(a.len, b.len));
        for i in 0..common {
            let left = self.read_byte(a.block, u32::from(a.offset) + i)?;
            let right = self.read_byte(b.block, u32::from(b.offset) + i)?;
            if left != right {
                return Ok(left.cmp(&right));
            }
        }
        Ok(a.len.cmp(&b.len))
    }

    fn next_child(
        &mut self,
        summary: MetadataSummary,
        start: usize,
    ) -> Result<Option<([u32; 2], usize)>, Error> {
        for id in start..if summary.has_directory_tag {
            summary.count
        } else {
            0
        } {
            let tag = self
                .lookup_tag(summary, id, 0x700, 0x200)?
                .ok_or(Error::Corrupt)?;
            if tag.kind == 0x200 {
                if tag.len != 8 {
                    return Err(Error::Corrupt);
                }
                let mut bytes = [0; 8];
                self.read_bytes(summary.block, tag.offset.into(), &mut bytes)?;
                let pair = [read_le_u32(&bytes), read_le_u32(&bytes[4..])];
                validate_pair(pair, self.geometry.block_count)?;
                return Ok(Some((pair, id)));
            }
        }
        Ok((summary.split && start <= summary.count).then_some((summary.tail, summary.count)))
    }

    fn find_parent(
        &mut self,
        child: [u32; 2],
        pair_count: u32,
    ) -> Result<([u32; 2], usize), Error> {
        let mut pair = self.root;
        for _ in 0..pair_count {
            let summary = self.select_pair(pair)?;
            let mut next = 0;
            while let Some((edge, slot)) = self.next_child(summary, next)? {
                if same_pair(edge, child) {
                    return Ok((pair, slot));
                }
                next = slot + 1;
            }
            pair = summary.tail;
        }
        Err(Error::Corrupt)
    }

    fn check_superblock(&mut self, summary: MetadataSummary) -> Result<(), Error> {
        let tag = self
            .lookup_tag(summary, 0, 0x7ff, 0x201)?
            .ok_or(Error::Corrupt)?;
        if tag.len != 24 {
            return Err(Error::Corrupt);
        }
        let mut bytes = [0; 24];
        self.read_bytes(summary.block, tag.offset.into(), &mut bytes)?;
        let version = read_le_u32(&bytes);
        if version >> 16 != 2 || version & 0xffff > 1 {
            return Err(Error::UnsupportedVersion(version));
        }
        if read_le_u32(&bytes[4..]) != self.geometry.block_size
            || read_le_u32(&bytes[8..]) != self.geometry.block_count
        {
            return Err(Error::GeometryMismatch);
        }
        Ok(())
    }

    fn lookup_tag(
        &mut self,
        summary: MetadataSummary,
        mut id: usize,
        mask: u16,
        kind: u16,
    ) -> Result<Option<TagRef>, Error> {
        // Reverse the XOR chain from the last verified CCRC, undoing ID splices.
        let mut offset = summary.end_offset;
        let mut tag = summary.end_tag;
        while offset > 4 {
            let len = tag_payload_len(tag);
            offset = offset
                .checked_sub(4 + len as u32)
                .filter(|off| *off >= 4)
                .ok_or(Error::Corrupt)?;
            let tag_id = (tag >> 10 & 0x3ff) as usize;
            let tag_kind = (tag >> 20 & 0x7ff) as u16;
            if tag_kind & 0x700 == 0x400 && tag_id <= id {
                let delta = splice(u32::from(tag_kind));
                if delta > 0 && id < tag_id + delta as usize {
                    return Ok(None);
                }
                id = id
                    .checked_add_signed(-delta)
                    .filter(|id| *id < END_ID)
                    .ok_or(Error::Corrupt)?;
            } else if tag_id == id && tag_kind & mask == kind {
                return if tag & 0x3ff == 0x3ff {
                    Ok(None)
                } else {
                    Ok(Some(TagRef {
                        kind: tag_kind,
                        offset: to_u16(offset + 4)?,
                        len: len as u16,
                    }))
                };
            }
            let mut raw = [0; 4];
            self.read_bytes(summary.block, offset, &mut raw)?;
            tag = (u32::from_be_bytes(raw) ^ tag) & 0x7fff_ffff;
        }
        Ok(None)
    }

    #[inline(never)]
    fn match_name_batch(
        &mut self,
        summary: MetadataSummary,
        base: usize,
        count: usize,
        wanted: &[u8],
    ) -> Result<Option<usize>, Error> {
        let mut names = [None; LOOKUP_BATCH];
        let mut ids: [_; LOOKUP_BATCH] =
            core::array::from_fn(|index| if index < count { base + index } else { END_ID });
        let mut next = 0;
        let mut offset = summary.end_offset;
        let mut tag = summary.end_tag;
        while offset > 4 {
            let len = tag_payload_len(tag);
            offset = offset
                .checked_sub(4 + len as u32)
                .filter(|off| *off >= 4)
                .ok_or(Error::Corrupt)?;
            let tag_id = (tag >> 10 & 0x3ff) as usize;
            let kind = (tag >> 20 & 0x7ff) as u16;
            if matches!(kind & 0x700, 0 | 0x400) {
                for (id, name) in ids.iter_mut().zip(&mut names) {
                    if *id == END_ID {
                        continue;
                    }
                    if kind & 0x700 == 0x400 && tag_id <= *id {
                        let delta = splice(u32::from(kind));
                        if delta > 0 && *id < tag_id + delta as usize {
                            *id = END_ID;
                        } else {
                            *id = id
                                .checked_add_signed(-delta)
                                .filter(|id| *id < END_ID)
                                .ok_or(Error::Corrupt)?;
                        }
                    } else if kind & 0x700 == 0 && tag_id == *id {
                        if tag & 0x3ff != 0x3ff {
                            *name = Some(TagRef {
                                kind,
                                offset: to_u16(offset + 4)?,
                                len: len as u16,
                            });
                        }
                        *id = END_ID;
                    }
                }
                while next < count && ids[next] == END_ID {
                    let tag = names[next].ok_or(Error::Corrupt)?;
                    if tag.kind != 0xff
                        && usize::from(tag.len) == wanted.len()
                        && self.matches_bytes(summary.block, u32::from(tag.offset), wanted)?
                    {
                        return Ok(Some(base + next));
                    }
                    next += 1;
                }
                if next == count {
                    return Ok(None);
                }
            }
            let mut raw = [0; 4];
            self.read_bytes(summary.block, offset, &mut raw)?;
            tag = (u32::from_be_bytes(raw) ^ tag) & 0x7fff_ffff;
        }
        Err(Error::Corrupt)
    }

    fn entry_at(&mut self, summary: MetadataSummary, id: usize) -> Result<EntryRef, Error> {
        let name = self
            .lookup_tag(summary, id, 0x700, 0)?
            .ok_or(Error::Corrupt)?;
        let structure = self
            .lookup_tag(summary, id, 0x700, 0x200)?
            .ok_or(Error::Corrupt)?;
        if !matches!(
            (name.kind, structure.kind),
            (1, 0x201 | 0x202) | (2, 0x200) | (0xff, 0x201)
        ) || !(1..=MAX_NAME_BYTES).contains(&usize::from(name.len))
        {
            return Err(Error::Corrupt);
        }
        Ok(EntryRef {
            name_offset: name.offset,
            name_len: name.len,
            structure_offset: structure.offset,
            structure_len: structure.len,
            name_type: name.kind,
            structure_type: structure.kind,
        })
    }

    fn matches_bytes(&mut self, block: u32, offset: u32, expected: &[u8]) -> Result<bool, Error> {
        for (index, byte) in expected.iter().enumerate() {
            if self.read_byte(block, offset + index as u32)? != *byte {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn entry_info(&mut self, block: u32, entry: EntryRef) -> Result<DirectoryEntry, Error> {
        match entry.structure_type {
            0x201 => Ok(DirectoryEntry {
                kind: FileKindOrDirectory::File(FileKind::Inline),
                size: u32::from(entry.structure_len),
                name_len: entry.name_len,
            }),
            0x202 => {
                let pos = u32::from(entry.structure_offset);
                let size = self.read_u32_le(block, pos + 4)?;
                if size > i32::MAX as u32
                    || (size != 0
                        && (self.read_u32_le(block, pos)? >= self.geometry.block_count
                            || ctz_index(self.geometry.block_size as usize, (size - 1) as usize)?
                                .0
                                >= self.geometry.block_count as usize))
                {
                    return Err(Error::Corrupt);
                }
                Ok(DirectoryEntry {
                    kind: FileKindOrDirectory::File(FileKind::Ctz),
                    size,
                    name_len: entry.name_len,
                })
            }
            0x200 => Ok(DirectoryEntry {
                kind: FileKindOrDirectory::Directory,
                size: 0,
                name_len: entry.name_len,
            }),
            _ if entry.name_type == 0xff => Ok(DirectoryEntry {
                kind: FileKindOrDirectory::Superblock,
                size: 0,
                name_len: entry.name_len,
            }),
            _ => Err(Error::Corrupt),
        }
    }

    fn file_handle(&mut self, block: u32, entry: EntryRef) -> Result<FileHandle, Error> {
        let info = self.entry_info(block, entry)?;
        match info.kind {
            FileKindOrDirectory::File(FileKind::Inline) => Ok(FileHandle {
                kind: FileKind::Inline,
                size: info.size,
                position: 0,
                metadata_block: block,
                inline_offset: u32::from(entry.structure_offset),
                head_block: INVALID_BLOCK,
            }),
            FileKindOrDirectory::File(FileKind::Ctz) => {
                let head = self.read_u32_le(block, u32::from(entry.structure_offset))?;
                Ok(FileHandle {
                    kind: FileKind::Ctz,
                    size: info.size,
                    position: 0,
                    metadata_block: block,
                    inline_offset: 0,
                    head_block: head,
                })
            }
            _ => Err(Error::IsDirectory),
        }
    }

    fn read_pair(&mut self, block: u32, entry: EntryRef) -> Result<[u32; 2], Error> {
        if entry.structure_type != 0x200 || entry.structure_len != 8 {
            return Err(Error::Corrupt);
        }
        let pair = [
            self.read_u32_le(block, u32::from(entry.structure_offset))?,
            self.read_u32_le(block, u32::from(entry.structure_offset) + 4)?,
        ];
        validate_pair(pair, self.geometry.block_count)?;
        Ok(pair)
    }

    fn ctz_find(&mut self, head: u32, size: u32, position: usize) -> Result<(u32, usize), Error> {
        if position >= size as usize {
            return Err(Error::OutOfRange);
        }
        let mut current = ctz_index(self.geometry.block_size as usize, (size - 1) as usize)?.0;
        let (target, local_offset) = ctz_index(self.geometry.block_size as usize, position)?;
        let mut block = head;
        // Each skip clears a low bit of the current index or reduces the
        // remaining distance by a power of two. There are at most 2*32 steps.
        let mut visited = [INVALID_BLOCK; 2 * u32::BITS as usize];
        let mut hops = 0;
        while current > target {
            let remaining = current - target + 1;
            let skip = if remaining <= 1 {
                0
            } else {
                (usize::BITS as usize - (remaining - 1).leading_zeros() as usize - 1)
                    .min(current.trailing_zeros() as usize)
            };
            let pointer_offset = (skip * 4) as u32;
            if pointer_offset + 4 > self.geometry.block_size {
                return Err(Error::Corrupt);
            }
            let next = self.read_u32_le(block, pointer_offset)?;
            *visited.get_mut(hops).ok_or(Error::Corrupt)? = block;
            hops += 1;
            if next >= self.geometry.block_count || visited[..hops].contains(&next) {
                return Err(Error::Corrupt);
            }
            block = next;
            current -= 1usize.checked_shl(skip as u32).ok_or(Error::Corrupt)?;
        }
        Ok((block, local_offset))
    }

    fn crc_range(
        &mut self,
        block: u32,
        mut offset: u32,
        len: u32,
        crc: &mut u32,
    ) -> Result<(), Error> {
        let end = offset.checked_add(len).ok_or(Error::Corrupt)?;
        if end > self.geometry.block_size {
            return Err(Error::Corrupt);
        }
        while offset < end {
            self.fill_cache(block, offset)?;
            let start = (offset - self.cache_offset) as usize;
            let count = min((end - offset) as usize, self.cache_len as usize - start);
            *crc = crc_update(*crc, &self.cache[start..start + count]);
            offset += count as u32;
        }
        Ok(())
    }

    fn read_u32_le(&mut self, block: u32, offset: u32) -> Result<u32, Error> {
        let mut bytes = [0; 4];
        self.read_bytes(block, offset, &mut bytes)?;
        Ok(read_le_u32(&bytes))
    }

    fn read_byte(&mut self, block: u32, offset: u32) -> Result<u8, Error> {
        let mut byte = [0; 1];
        self.read_bytes(block, offset, &mut byte)?;
        Ok(byte[0])
    }

    fn read_bytes(&mut self, block: u32, mut offset: u32, output: &mut [u8]) -> Result<(), Error> {
        if block >= self.geometry.block_count
            || offset > self.geometry.block_size
            || output.len() as u32 > self.geometry.block_size - offset
        {
            return Err(Error::Corrupt);
        }
        let mut copied = 0usize;
        while copied < output.len() {
            self.fill_cache(block, offset)?;
            let index = (offset - self.cache_offset) as usize;
            let amount = min(output.len() - copied, self.cache_len as usize - index);
            output[copied..copied + amount].copy_from_slice(&self.cache[index..index + amount]);
            offset += amount as u32;
            copied += amount;
        }
        Ok(())
    }

    fn fill_cache(&mut self, block: u32, offset: u32) -> Result<(), Error> {
        if self.cache_block == block
            && offset >= self.cache_offset
            && offset < self.cache_offset + self.cache_len
        {
            return Ok(());
        }
        let start = offset / CACHE_SIZE as u32 * CACHE_SIZE as u32;
        let len = min(CACHE_SIZE, (self.geometry.block_size - start) as usize);
        self.cache_block = INVALID_BLOCK;
        self.device
            .read(block, start, &mut self.cache[..len])
            .map_err(|_| Error::Io)?;
        self.stats.device_reads = self.stats.device_reads.saturating_add(1);
        self.stats.device_bytes = self.stats.device_bytes.saturating_add(len as u64);
        self.cache_block = block;
        self.cache_offset = start;
        self.cache_len = len as u32;
        Ok(())
    }
}

struct FoundEntry {
    metadata_block: u32,
    entry: EntryRef,
}

#[path = "tiny_path.rs"]
mod tiny_path;

fn skip_slashes(path: &[u8]) -> &[u8] {
    tiny_path::skip(path, [b'/'; 2])
}

fn validate_pair(pair: [u32; 2], block_count: u32) -> Result<(), Error> {
    if pair[0] >= block_count || pair[1] >= block_count || pair[0] == pair[1] {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn pairs_overlap(left: [u32; 2], right: [u32; 2]) -> bool {
    left[0] == right[0] || left[0] == right[1] || left[1] == right[0] || left[1] == right[1]
}

fn same_pair(left: [u32; 2], right: [u32; 2]) -> bool {
    left == right || left == [right[1], right[0]]
}

fn splice(tag_type: u32) -> isize {
    tag_type as u8 as i8 as isize
}

fn revision_is_newer(candidate: u32, current: u32) -> bool {
    (candidate.wrapping_sub(current) as i32) > 0
}

fn recovery_kind(state: [u8; 12]) -> RecoveryKind {
    // v2.11.3 mount normalizes the aggregated on-disk marker, not each
    // pair's XOR delta. A stored 0x80000000 denotes one pending orphan.
    let raw = read_le_u32(&state[..4]);
    let tag = raw.wrapping_add(raw >> 31);
    let pair = [read_le_u32(&state[4..8]), read_le_u32(&state[8..12])];
    let tag_type1 = (tag & 0x7000_0000) >> 20;
    let tag_size = tag & 0x3ff;
    let has_move = tag_type1 != 0;
    let orphan_count = (tag_size & 0x1ff) as u16;
    let needs_superblock = tag_size >> 9 != 0;

    match (has_move, orphan_count != 0, needs_superblock) {
        (true, true, _) => RecoveryKind::MoveAndOrphans {
            id: ((tag >> 10) & 0x3ff) as u16,
            pair,
            count: orphan_count,
            superblock_update: needs_superblock,
        },
        (true, false, _) => RecoveryKind::Move {
            id: ((tag >> 10) & 0x3ff) as u16,
            pair,
            superblock_update: needs_superblock,
        },
        (false, true, _) => RecoveryKind::Orphans {
            count: orphan_count,
            superblock_update: needs_superblock,
        },
        (false, false, true) => RecoveryKind::SuperblockUpdate,
        _ => RecoveryKind::Unknown,
    }
}

fn tag_payload_len(tag: u32) -> usize {
    let size = (tag & 0x3ff) as usize;
    if size == 0x3ff {
        0
    } else {
        size
    }
}

fn to_u16(value: u32) -> Result<u16, Error> {
    u16::try_from(value).map_err(|_| Error::OutOfRange)
}

fn read_le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn crc_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    crc
}

fn ctz_index(block_size: usize, position: usize) -> Result<(usize, usize), Error> {
    let capacity = block_size.checked_sub(8).ok_or(Error::InvalidGeometry)?;
    let mut index = position / capacity;
    if index == 0 {
        return Ok((0, position));
    }
    let pop = (index - 1).count_ones() as usize;
    index = position.checked_sub(4 * (pop + 2)).ok_or(Error::Corrupt)? / capacity;
    let local = position
        .checked_sub(capacity.checked_mul(index).ok_or(Error::Corrupt)?)
        .and_then(|offset| offset.checked_sub(4 * index.count_ones() as usize))
        .ok_or(Error::Corrupt)?;
    if local >= block_size {
        return Err(Error::Corrupt);
    }
    Ok((index, local))
}

#[cfg(test)]
mod tests {
    use super::revision_is_newer;

    #[test]
    fn revision_ordering_wraps_like_littlefs() {
        assert!(revision_is_newer(0, u32::MAX));
        assert!(!revision_is_newer(u32::MAX, 0));
        assert!(!revision_is_newer(0x8000_0000, 0));
        assert!(!revision_is_newer(0, 0x8000_0000));
    }
}

#[cfg(feature = "bounded-rw")]
pub mod rw;

// SPDX-License-Identifier: BSD-3-Clause
