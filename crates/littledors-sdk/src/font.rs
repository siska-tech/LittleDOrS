//! Bounded LDF1 font access. One lookup and at most one READ per turn.
pub mod fep;
pub mod render;

use crate::{BUSY, INVALID, IO, text, vfs};

pub const HEADER: usize = 24;
pub const RECORD: usize = 36;
pub const MAX_GLYPHS: u32 = 8192;
pub const CACHE_BYTES: usize = 32 * 40;
pub const WINDOW_BYTES: usize = 512;
const PIVOTS: usize = 32;
const RECORD_WINDOW_BYTES: usize = WINDOW_BYTES - PIVOTS * 4;
const WINDOW_RECORDS: u32 = (RECORD_WINDOW_BYTES / RECORD) as u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Face {
    half_width: u8,
    height: u8,
    baseline: u8,
    glyphs: u16,
}

impl Face {
    pub const DEFAULT: Self = Self {
        half_width: 8,
        height: 16,
        baseline: 14,
        glyphs: 0,
    };

    pub const fn metrics(self) -> (u8, u8, u8) {
        (self.half_width, self.height, self.baseline)
    }

    pub const fn glyph_count(self) -> u16 {
        self.glyphs
    }

    pub fn parse(bytes: &[u8; HEADER], size: u32) -> Result<Self, Error> {
        let count = word(bytes, 12);
        if bytes[..6] != *b"LDF1\x01\x00"
            || !matches!((bytes[6], bytes[7]), (8, 16) | (6, 13))
            || bytes[8] == 0
            || bytes[8] > bytes[7]
            || bytes[9..12] != [0; 3]
            || !(1..=MAX_GLYPHS).contains(&count)
            || word(bytes, 16) != HEADER as u32
            || word(bytes, 20) != size
            || size != HEADER as u32 + count * RECORD as u32
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            half_width: bytes[6],
            height: bytes[7],
            baseline: bytes[8],
            glyphs: count as u16,
        })
    }

    fn valid_bitmap(self, scalar: char, bitmap: &[u8; 32]) -> bool {
        let width = self.half_width * text::scalar_width(scalar);
        let mask = (u32::from(u16::MAX) >> width) as u16;
        bitmap.chunks_exact(2).enumerate().all(|(y, row)| {
            let bits = u16::from_be_bytes([row[0], row[1]]);
            bits & if y < usize::from(self.height) {
                mask
            } else {
                u16::MAX
            } == 0
        })
    }
}

/// An LDF1 face borrowed from contiguous read-only storage, such as Flash XIP.
/// Opening checks the index order; lookup validates only the requested bitmap.
/// The caller owns the backing bytes and any mapping lease.
pub struct BorrowedFace<'a> {
    face: Face,
    records: &'a [u8],
}

impl<'a> BorrowedFace<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, Error> {
        let header = bytes.first_chunk::<HEADER>().ok_or(Error::Invalid)?;
        let size = u32::try_from(bytes.len()).map_err(|_| Error::Invalid)?;
        let face = Face::parse(header, size)?;
        let records = bytes.get(HEADER..).ok_or(Error::Invalid)?;
        let mut previous = None;
        for record in records.chunks_exact(RECORD) {
            let scalar = char::from_u32(word(record, 0)).ok_or(Error::Invalid)?;
            if previous.is_some_and(|last| last >= scalar) {
                return Err(Error::Invalid);
            }
            previous = Some(scalar);
        }
        Ok(Self { face, records })
    }

    pub const fn face(&self) -> Face {
        self.face
    }

    /// Returns the on-media 32-byte bitmap, borrowing it without a cache or copy.
    pub fn glyph(&self, scalar: char) -> Result<Option<&'a [u8; 32]>, Error> {
        let mut low = 0;
        let mut high = usize::from(self.face.glyphs);
        while low < high {
            let middle = low + (high - low) / 2;
            let offset = middle * RECORD;
            let record = self
                .records
                .get(offset..offset + RECORD)
                .ok_or(Error::Invalid)?;
            match word(record, 0).cmp(&u32::from(scalar)) {
                core::cmp::Ordering::Less => low = middle + 1,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => {
                    let bitmap = record.last_chunk::<32>().ok_or(Error::Invalid)?;
                    if !self.face.valid_bitmap(scalar, bitmap) {
                        return Err(Error::Invalid);
                    }
                    return Ok(Some(bitmap));
                }
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Stale,
    Timeout,
    Io(i32),
}

/// A single bound read-only file. Identity must change when it is invalidated
/// or replaced, including while a glyph is cached.
pub trait Source {
    fn identity(&mut self) -> Result<u64, i32>;
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32>;
}

/// VFS v1 client for an opened handle. SEEK validates the owner/token and
/// refreshes media through the existing dispatcher, even on a cache hit.
pub struct VfsSource<'a> {
    client: &'a vfs::Client<'a>,
    file: vfs::FileId,
}

impl<'a> VfsSource<'a> {
    pub const fn new(client: &'a vfs::Client<'a>, file: vfs::FileId) -> Self {
        Self { client, file }
    }
}

impl Source for VfsSource<'_> {
    fn identity(&mut self) -> Result<u64, i32> {
        self.client.seek(self.file, 0)?;
        Ok(self.file.token())
    }

    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32> {
        self.client.seek(self.file, offset)?;
        self.client.read(self.file, out)
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Entry {
    scalar: u32,
    bitmap: [u8; 32],
    rank: u8,
    found: bool,
}

impl Entry {
    const EMPTY: Self = Self {
        scalar: 0,
        bitmap: [0; 32],
        rank: 0,
        found: false,
    };
}

const _: () = assert!(core::mem::size_of::<[Entry; 32]>() == CACHE_BYTES);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Glyph {
    Pending,
    Bitmap([u8; 32]),
    Missing,
}

#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub hits: u32,
    pub misses: u32,
    pub reads: u32,
    pub bytes: u32,
}

struct Search {
    scalar: char,
    low: u16,
    high: u16,
    before: Option<char>,
    after: Option<char>,
    node: u8,
    probe: [u8; 4],
    probe_len: u8,
}

pub struct Font {
    entries: [Entry; 32],
    window: [u8; RECORD_WINDOW_BYTES],
    pivots: [u32; PIVOTS],
    offset: u32,
    filled: u16,
    size: u32,
    identity: u64,
    bound: bool,
    deadline: u64,
    reads: u8,
    busy: u8,
    face: Option<Face>,
    search: Option<Search>,
    counters: Counters,
}

impl Font {
    pub const fn new() -> Self {
        Self {
            entries: [Entry::EMPTY; 32],
            window: [0; RECORD_WINDOW_BYTES],
            pivots: [0; PIVOTS],
            offset: 0,
            filled: 0,
            size: 0,
            identity: 0,
            bound: false,
            deadline: 0,
            reads: 0,
            busy: 0,
            face: None,
            search: None,
            counters: Counters {
                hits: 0,
                misses: 0,
                reads: 0,
                bytes: 0,
            },
        }
    }

    /// Forget all data, including negative entries, before changing the face.
    /// The caller must close the old handle before opening another.
    pub fn reset(&mut self, size: u32, now_us: u64) {
        for entry in &mut self.entries {
            entry.rank = 0;
        }
        self.offset = 0;
        self.filled = 0;
        self.pivots.fill(0);
        self.size = size;
        self.bound = false;
        self.face = None;
        self.search = None;
        self.begin(now_us);
    }

    pub const fn counters(&self) -> Counters {
        self.counters
    }

    fn begin(&mut self, now_us: u64) {
        self.deadline = now_us.saturating_add(500_000);
        self.reads = 0;
        self.busy = 0;
    }

    fn failed<T>(&mut self, error: Error) -> Result<T, Error> {
        self.reset(0, 0);
        Err(error)
    }

    fn check_source(&mut self, source: &mut impl Source, now_us: u64) -> Result<bool, Error> {
        let id = match source.identity() {
            Ok(id) => id,
            Err(BUSY) if self.busy < 7 && now_us < self.deadline => {
                self.busy += 1;
                return Ok(false);
            }
            Err(BUSY) => return self.failed(Error::Timeout),
            Err(INVALID | IO) => return self.failed(Error::Stale),
            Err(error) => return self.failed(Error::Io(error)),
        };
        if self.bound && id != self.identity {
            return self.failed(Error::Stale);
        }
        self.identity = id;
        self.bound = true;
        Ok(true)
    }

    /// After reset, poll until the header is complete and checked against STAT.
    pub fn open(&mut self, source: &mut impl Source, now_us: u64) -> Result<Option<Face>, Error> {
        if self.size < HEADER as u32 || self.size > HEADER as u32 + MAX_GLYPHS * RECORD as u32 {
            return self.failed(Error::Invalid);
        }
        if !self.check_source(source, now_us)? {
            return Ok(None);
        }
        if let Some(face) = self.face {
            return Ok(Some(face));
        }
        if usize::from(self.filled) < HEADER {
            self.read(source, self.offset, HEADER, false, now_us)?;
        }
        if usize::from(self.filled) < HEADER {
            return Ok(None);
        }
        match Face::parse(self.window.first_chunk().unwrap(), self.size) {
            Ok(face) => {
                self.face = Some(face);
                self.filled = 0;
                Ok(Some(face))
            }
            Err(error) => self.failed(error),
        }
    }

    #[inline(never)]
    fn read(
        &mut self,
        source: &mut impl Source,
        offset: u32,
        end: usize,
        probe: bool,
        now_us: u64,
    ) -> Result<(), Error> {
        if now_us >= self.deadline || self.reads >= 28 {
            return self.failed(Error::Timeout);
        }
        let (start, output) = if probe {
            let search = self.search.as_mut().unwrap();
            (usize::from(search.probe_len), &mut search.probe[..])
        } else {
            (usize::from(self.filled), &mut self.window[..])
        };
        self.counters.reads = self.counters.reads.saturating_add(1);
        match source.read_at(offset + start as u32, &mut output[start..end]) {
            Ok(count) if count != 0 && count <= end - start => {
                self.reads += 1;
                self.busy = 0;
                if probe {
                    self.search.as_mut().unwrap().probe_len += count as u8;
                } else {
                    self.filled += count as u16;
                }
                self.counters.bytes = self.counters.bytes.saturating_add(count as u32);
                Ok(())
            }
            Ok(_) => self.failed(Error::Invalid),
            Err(BUSY) if self.busy < 7 => {
                self.busy += 1;
                Ok(())
            }
            Err(BUSY) => self.failed(Error::Timeout),
            Err(INVALID | IO) => self.failed(Error::Stale),
            Err(error) => self.failed(Error::Io(error)),
        }
    }

    /// Poll one lookup. Older cache entries are least-recently used. An
    /// invalid glyph is memoized as missing, while an invalid file is retired.
    pub fn glyph(
        &mut self,
        source: &mut impl Source,
        scalar: char,
        now_us: u64,
    ) -> Result<Glyph, Error> {
        let face = self.face.ok_or(Error::Invalid)?;
        if self
            .search
            .as_ref()
            .is_some_and(|search| search.scalar != scalar)
        {
            return Err(Error::Io(BUSY));
        }
        if self.search.is_none() && self.busy == 0 {
            self.begin(now_us);
        }
        if !self.check_source(source, now_us)? {
            return Ok(Glyph::Pending);
        }
        if self.search.is_none() {
            if let Some(index) = self
                .entries
                .iter()
                .position(|entry| entry.rank != 0 && entry.scalar == scalar as u32)
            {
                self.counters.hits = self.counters.hits.saturating_add(1);
                self.busy = 0;
                self.touch(index);
                let entry = self.entries[index];
                return Ok(if entry.found {
                    Glyph::Bitmap(entry.bitmap)
                } else {
                    Glyph::Missing
                });
            }
            self.counters.misses = self.counters.misses.saturating_add(1);
            self.search = Some(Search {
                scalar,
                low: 0,
                high: face.glyphs,
                before: None,
                after: None,
                node: 1,
                probe: [0; 4],
                probe_len: 0,
            });
        }

        let mut did_read = false;
        loop {
            let search = self.search.as_ref().unwrap();
            if search.low == search.high {
                return Ok(self.finish(scalar, None));
            }
            let mid = u32::from(search.low + (search.high - search.low) / 2);
            let first = mid / WINDOW_RECORDS * WINDOW_RECORDS;
            let base = HEADER as u32 + first * RECORD as u32;
            let index = (mid - first) as usize * RECORD;
            let node = usize::from(search.node);
            let cached = self.pivots.get(node).copied().unwrap_or(0);
            let available = self.offset == base && usize::from(self.filled) >= index + RECORD;
            let need_window = available
                || u32::from(search.high - search.low) <= WINDOW_RECORDS
                || cached == scalar as u32 + 1;
            let value = if need_window {
                if !available {
                    if did_read {
                        return Ok(Glyph::Pending);
                    }
                    if self.offset != base {
                        self.offset = base;
                        self.filled = 0;
                    }
                    self.read(
                        source,
                        base,
                        (self.size - base).min(WINDOW_RECORDS * RECORD as u32) as usize,
                        false,
                        now_us,
                    )?;
                    did_read = true;
                    if usize::from(self.filled) < index + RECORD {
                        return Ok(Glyph::Pending);
                    }
                }
                word(&self.window, index)
            } else if cached != 0 {
                cached - 1
            } else {
                if search.probe_len != 4 {
                    if did_read {
                        return Ok(Glyph::Pending);
                    }
                    self.read(source, HEADER as u32 + mid * RECORD as u32, 4, true, now_us)?;
                    did_read = true;
                }
                let search = self.search.as_ref().unwrap();
                if search.probe_len != 4 {
                    return Ok(Glyph::Pending);
                }
                u32::from_le_bytes(search.probe)
            };
            let value = char::from_u32(value);
            let Some(value) = value else {
                return self.failed(Error::Invalid);
            };
            let search = self.search.as_mut().unwrap();
            if search.before.is_some_and(|bound| value <= bound)
                || search.after.is_some_and(|bound| value >= bound)
                || cached != 0 && cached != value as u32 + 1
            {
                return self.failed(Error::Invalid);
            }
            if let Some(pivot) = self.pivots.get_mut(node) {
                *pivot = value as u32 + 1;
            }
            if value == scalar && !need_window {
                // At this node the scalar is known; fetch its bitmap next turn.
                // A deep pivot has no persistent slot, so retain its probe.
                if node >= PIVOTS {
                    search.low = mid as u16;
                    search.high = mid as u16 + 1;
                }
                return Ok(Glyph::Pending);
            }
            search.probe_len = 0;
            search.node = search
                .node
                .saturating_mul(2)
                .saturating_add(u8::from(value < scalar));
            match value.cmp(&scalar) {
                core::cmp::Ordering::Less => {
                    search.low = mid as u16 + 1;
                    search.before = Some(value);
                }
                core::cmp::Ordering::Greater => {
                    search.high = mid as u16;
                    search.after = Some(value);
                }
                core::cmp::Ordering::Equal => {
                    let bitmap = self.window[index + 4..index + RECORD].try_into().unwrap();
                    return Ok(
                        self.finish(scalar, face.valid_bitmap(scalar, &bitmap).then_some(bitmap))
                    );
                }
            }
        }
    }

    fn touch(&mut self, index: usize) {
        let rank = self.entries[index].rank;
        for entry in &mut self.entries {
            if entry.rank > rank {
                entry.rank -= 1;
            }
        }
        self.entries[index].rank = self.entries.len() as u8;
    }

    fn finish(&mut self, scalar: char, bitmap: Option<[u8; 32]>) -> Glyph {
        let index = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, item)| item.rank)
            .unwrap()
            .0;
        self.touch(index);
        let entry = &mut self.entries[index];
        entry.scalar = scalar as u32;
        entry.found = bitmap.is_some();
        entry.bitmap = bitmap.unwrap_or([0; 32]);
        self.search = None;
        self.busy = 0;
        bitmap.map_or(Glyph::Missing, Glyph::Bitmap)
    }
}

impl Default for Font {
    fn default() -> Self {
        Self::new()
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
