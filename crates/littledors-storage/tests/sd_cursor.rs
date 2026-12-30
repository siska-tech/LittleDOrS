//! REQ-08 (APP-20): bounded FAT read cursor. Positional reads through a
//! per-token `ReadCursor` on FAT16/FAT32 cards with 512 B..32 KiB clusters,
//! contiguous and fragmented files, faults, removal and remount. Cards are
//! sparse so FAT32 geometries need no 2 GiB buffer. The comparison table
//! (`cargo test -p littledors-storage --test sd_cursor -- --nocapture compare`)
//! counts card reads of the previous stateless algorithm, reproduced here
//! as an oracle, against the cursor.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use littledors_storage::sd::{Error, Fat, FatCache, SECTOR_BYTES, SdRead};
use littledors_storage::{GEOMETRY, MountPoint, ReadCursor, Vfs, VfsError, legacy_options};
use littlefs_rust::ImageBuilder;

const SPCS: [u32; 7] = [1, 2, 4, 8, 16, 32, 64];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Layout {
    /// One run of clusters.
    Contiguous,
    /// Two files allocated cluster by cluster in turn.
    Interleaved,
    /// Each link jumps to another FAT sector (worst case for a FAT cache).
    Scattered,
}

struct Card {
    fat32: bool,
    spc: u32,
    clusters: u32,
    fat_start: u32,
    fat_sectors: u32,
    root_start: u32,
    data_start: u32,
    total: u32,
    sectors: BTreeMap<u32, [u8; SECTOR_BYTES]>,
    root_entries: usize,
}

impl Card {
    fn new(fat32: bool, spc: u32) -> Self {
        let clusters: u32 = if fat32 { 65_600 } else { 4_200 };
        let reserved = if fat32 { 32 } else { 1 };
        let fat_sectors = ((clusters + 2) * if fat32 { 4 } else { 2 }).div_ceil(512);
        let root_sectors = if fat32 { 0 } else { 32 };
        let root_start = reserved + fat_sectors;
        let data_start = root_start + root_sectors;
        let total = data_start + clusters * spc;
        let mut card = Self {
            fat32,
            spc,
            clusters,
            fat_start: reserved,
            fat_sectors,
            root_start,
            data_start,
            total,
            sectors: BTreeMap::new(),
            root_entries: 0,
        };
        let boot = card.sector(0);
        boot[0] = 0xeb;
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = spc as u8;
        boot[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
        boot[16] = 1;
        boot[21] = 0xf8;
        if fat32 {
            boot[32..36].copy_from_slice(&total.to_le_bytes());
            boot[36..40].copy_from_slice(&fat_sectors.to_le_bytes());
            boot[44..48].copy_from_slice(&2u32.to_le_bytes());
        } else {
            boot[17..19].copy_from_slice(&512u16.to_le_bytes());
            if total < 0x10000 {
                boot[19..21].copy_from_slice(&(total as u16).to_le_bytes());
            } else {
                boot[32..36].copy_from_slice(&total.to_le_bytes());
            }
            boot[22..24].copy_from_slice(&(fat_sectors as u16).to_le_bytes());
        }
        boot[510] = 0x55;
        boot[511] = 0xaa;
        card.set_fat(0, if fat32 { 0x0fff_fff8 } else { 0xfff8 });
        card.set_fat(1, if fat32 { 0x0fff_ffff } else { 0xffff });
        if fat32 {
            card.set_fat(2, 0x0fff_ffff); // root directory, one cluster
        }
        card
    }

    fn sector(&mut self, lba: u32) -> &mut [u8; SECTOR_BYTES] {
        self.sectors.entry(lba).or_insert([0; SECTOR_BYTES])
    }

    fn eoc(&self) -> u32 {
        if self.fat32 { 0x0fff_ffff } else { 0xffff }
    }

    fn set_fat(&mut self, cluster: u32, value: u32) {
        let width = if self.fat32 { 4 } else { 2 };
        let offset = cluster * width;
        let lba = self.fat_start + offset / 512;
        let at = (offset % 512) as usize;
        let sector = self.sector(lba);
        if width == 4 {
            sector[at..at + 4].copy_from_slice(&value.to_le_bytes());
        } else {
            sector[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
        }
    }

    fn cluster_lba(&self, cluster: u32) -> u32 {
        self.data_start + (cluster - 2) * self.spc
    }

    fn cluster_bytes(&self) -> usize {
        self.spc as usize * SECTOR_BYTES
    }

    /// Link `chain` and store `data` in it; add a root entry `name` (8.3).
    fn file(&mut self, name: &[u8; 11], chain: &[u32], data: &[u8]) {
        for (i, &cluster) in chain.iter().enumerate() {
            let next = chain.get(i + 1).copied().unwrap_or(self.eoc());
            self.set_fat(cluster, next);
            let start = i * self.cluster_bytes();
            let chunk =
                &data[start.min(data.len())..(start + self.cluster_bytes()).min(data.len())];
            for (s, bytes) in chunk.chunks(SECTOR_BYTES).enumerate() {
                let lba = self.cluster_lba(cluster) + s as u32;
                self.sector(lba)[..bytes.len()].copy_from_slice(bytes);
            }
        }
        let root = if self.fat32 {
            self.cluster_lba(2)
        } else {
            self.root_start
        };
        let index = self.root_entries;
        self.root_entries += 1;
        let first = chain.first().copied().unwrap_or(0);
        let slot = &mut self.sector(root + (index / 16) as u32)[index % 16 * 32..][..32];
        slot[..11].copy_from_slice(name);
        slot[11] = 0x20;
        slot[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
        slot[26..28].copy_from_slice(&(first as u16).to_le_bytes());
        slot[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
    }

    fn fat_range(&self) -> std::ops::Range<u32> {
        self.fat_start..self.fat_start + self.fat_sectors
    }
}

/// Clusters for files `a` and `b` of the given lengths, in `layout`.
fn chains(card: &Card, layout: Layout, a: usize, b: usize) -> (Vec<u32>, Vec<u32>) {
    let need = |len: usize| len.div_ceil(card.cluster_bytes()).max(1) as u32;
    let (na, nb) = (need(a), need(b));
    let first = if card.fat32 { 3 } else { 2 };
    match layout {
        Layout::Contiguous => (
            (first..first + na).collect(),
            (first + na..first + na + nb).collect(),
        ),
        Layout::Interleaved => {
            let (mut ca, mut cb, mut next) = (vec![], vec![], first);
            while ca.len() < na as usize || cb.len() < nb as usize {
                if ca.len() < na as usize {
                    ca.push(next);
                    next += 1;
                }
                if cb.len() < nb as usize {
                    cb.push(next);
                    next += 1;
                }
            }
            (ca, cb)
        }
        Layout::Scattered => {
            // A stride a little over one FAT sector, wrapping in the card.
            let per = if card.fat32 { 128 } else { 256 };
            let span = card.clusters - first + 2 - 1;
            let pick = |i: u32| first + (i * (per + 37)) % span;
            let mut used = std::collections::BTreeSet::new();
            let mut take = |n: u32, salt: u32| {
                let mut out = vec![];
                let mut i = salt;
                while out.len() < n as usize {
                    let c = pick(i);
                    i += 1;
                    if used.insert(c) {
                        out.push(c);
                    }
                }
                out
            };
            let ca = take(na, 0);
            let cb = take(nb, 50_000);
            (ca, cb)
        }
    }
}

fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

/// A sparse card that counts reads by region and can fail or be removed.
struct Device<'a> {
    card: &'a Card,
    reads: Cell<u32>,
    fat_reads: Cell<u32>,
    data_reads: Cell<u32>,
    fail_at: Cell<Option<u32>>,
    valid: Cell<bool>,
    log: RefCell<Vec<u32>>,
    /// Requests for consecutive sectors: first LBA and count.
    runs: RefCell<Vec<(u32, u32)>>,
    cache: Option<FatCache>,
}

impl<'a> Device<'a> {
    fn new(card: &'a Card) -> Self {
        Self {
            card,
            reads: Cell::new(0),
            fat_reads: Cell::new(0),
            data_reads: Cell::new(0),
            fail_at: Cell::new(None),
            valid: Cell::new(true),
            log: RefCell::new(vec![]),
            runs: RefCell::default(),
            cache: Some(FatCache::new()),
        }
    }
    /// The same card without a FAT cache (cursor only).
    fn uncached(card: &'a Card) -> Self {
        Self {
            cache: None,
            ..Self::new(card)
        }
    }
    fn counts(&self) -> (u32, u32, u32) {
        (
            self.reads.get(),
            self.fat_reads.get(),
            self.data_reads.get(),
        )
    }
}

impl SdRead for Device<'_> {
    fn fat_cache(&self) -> Option<&FatCache> {
        self.cache.as_ref()
    }
    fn media_valid(&self) -> bool {
        self.valid.get()
    }
    fn sector_count(&self) -> u32 {
        self.card.total
    }
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        if !self.valid.get() {
            return Err(Error::NoCard);
        }
        if self.fail_at.get() == Some(lba) {
            self.fail_at.set(None);
            return Err(Error::Io);
        }
        self.reads.set(self.reads.get() + 1);
        if self.card.fat_range().contains(&lba) {
            self.fat_reads.set(self.fat_reads.get() + 1);
        } else if lba >= self.card.data_start {
            self.data_reads.set(self.data_reads.get() + 1);
        }
        self.log.borrow_mut().push(lba);
        *out = self
            .card
            .sectors
            .get(&lba)
            .copied()
            .unwrap_or([0; SECTOR_BYTES]);
        Ok(())
    }
    fn read_sectors(&self, lba: u32, out: &mut [u8]) -> Result<(), Error> {
        assert!(!out.is_empty() && out.len().is_multiple_of(SECTOR_BYTES));
        self.runs
            .borrow_mut()
            .push((lba, (out.len() / SECTOR_BYTES) as u32));
        for (at, sector) in out.as_chunks_mut().0.iter_mut().enumerate() {
            self.read_sector(lba + at as u32, sector)?;
        }
        Ok(())
    }
}

/// The previous stateless read (before REQ-08) on the same card: one
/// directory sector for the root entry, a full chain check from the first
/// cluster, a walk to the offset and one FAT read per link, no cache.
fn legacy_read(dev: &Device, first: u32, size: u32, offset: u32, out: &mut [u8]) -> usize {
    let card = dev.card;
    let root = if card.fat32 {
        card.cluster_lba(2)
    } else {
        card.root_start
    };
    let mut buf = [0; SECTOR_BYTES];
    dev.read_sector(root, &mut buf).unwrap();
    let next = |c: u32| -> u32 {
        let width = if card.fat32 { 4 } else { 2 };
        let mut s = [0; SECTOR_BYTES];
        dev.read_sector(card.fat_start + c * width / 512, &mut s)
            .unwrap();
        let at = (c * width % 512) as usize;
        if card.fat32 {
            u32::from_le_bytes(s[at..at + 4].try_into().unwrap()) & 0x0fff_ffff
        } else {
            u32::from(u16::from_le_bytes([s[at], s[at + 1]]))
        }
    };
    let end = if card.fat32 { 0x0fff_fff8 } else { 0xfff8 };
    let len = (size.saturating_sub(offset) as usize).min(out.len());
    if len == 0 {
        return 0;
    }
    let cb = card.cluster_bytes() as u32;
    let mut c = first;
    while next(c) < end {
        c = next(c);
    }
    let mut cluster = first;
    for _ in 0..offset / cb {
        cluster = next(cluster);
    }
    let mut position = offset % cb;
    let mut written = 0;
    while written < len {
        let lba = card.cluster_lba(cluster) + position / 512;
        dev.read_sector(lba, &mut buf).unwrap();
        let start = position as usize % 512;
        let count = (512 - start).min(len - written);
        out[written..written + count].copy_from_slice(&buf[start..start + count]);
        written += count;
        position += count as u32;
        if written < len && position == cb {
            cluster = next(cluster);
            position = 0;
        }
    }
    written
}

// The Border Guard asset size (BORDER.BIN) and a second, smaller file.
const A_LEN: usize = 101_189;
const B_LEN: usize = 6_920;

fn build(fat32: bool, spc: u32, layout: Layout) -> (Card, Vec<u8>, Vec<u8>, Vec<u32>) {
    let mut card = Card::new(fat32, spc);
    let (ca, cb) = chains(&card, layout, A_LEN, B_LEN);
    let (a, b) = (
        pattern(A_LEN, spc * 7 + fat32 as u32),
        pattern(B_LEN, spc * 11 + 3),
    );
    card.file(b"BORDER  BIN", &ca, &a);
    card.file(b"BORDER  SND", &cb, &b);
    (card, a, b, ca)
}

fn read(
    fat: &Fat<'_, Device<'_>>,
    path: &str,
    cursor: &mut ReadCursor,
    offset: usize,
    len: usize,
) -> Vec<u8> {
    let mut out = vec![0; len];
    let n = fat
        .read_at_cursor(path, offset as u32, &mut out, cursor)
        .unwrap();
    out.truncate(n);
    out
}

#[test]
fn sequential_seek_random_eof_and_two_files_for_every_geometry() {
    for fat32 in [false, true] {
        for spc in SPCS {
            for layout in [Layout::Contiguous, Layout::Interleaved, Layout::Scattered] {
                let (card, a, b, _) = build(fat32, spc, layout);
                let dev = Device::new(&card);
                let fat = Fat::mount(&dev).unwrap();
                assert_eq!(fat.is_fat32(), fat32);
                let label = format!("FAT{} spc {spc} {layout:?}", if fat32 { 32 } else { 16 });
                let (mut ca, mut cb) = (ReadCursor::default(), ReadCursor::default());
                // Sequential, odd chunk sizes, interleaved with a second file.
                let mut got = vec![];
                let mut other = vec![];
                for (i, chunk) in [300usize, 512, 4096, 1, 7000].iter().cycle().enumerate() {
                    if got.len() >= A_LEN {
                        break;
                    }
                    got.extend(read(&fat, "/border.bin", &mut ca, got.len(), *chunk));
                    if i % 3 == 0 && other.len() < B_LEN {
                        other.extend(read(&fat, "/BORDER.SND", &mut cb, other.len(), 333));
                    }
                }
                while other.len() < B_LEN {
                    other.extend(read(&fat, "/BORDER.SND", &mut cb, other.len(), 4096));
                }
                assert!(got == a, "{label}: sequential");
                assert!(other == b, "{label}: second file");
                // EOF and past EOF.
                assert_eq!(
                    read(&fat, "/border.bin", &mut ca, A_LEN, 10),
                    b"",
                    "{label}: EOF"
                );
                assert_eq!(
                    read(&fat, "/border.bin", &mut ca, A_LEN - 3, 10),
                    &a[A_LEN - 3..]
                );
                // Backward, forward and random positions, across boundaries.
                let cb_bytes = card.cluster_bytes();
                let mut x = 12345u32;
                for _ in 0..60 {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    let offset = (x as usize >> 4) % A_LEN;
                    let len = 1 + (x as usize >> 20) % 9000;
                    let end = (offset + len).min(A_LEN);
                    assert!(
                        read(&fat, "/border.bin", &mut ca, offset, len) == a[offset..end],
                        "{label}: random {offset}"
                    );
                }
                for boundary in [cb_bytes - 1, cb_bytes, 3 * cb_bytes - 2] {
                    if boundary < A_LEN {
                        let end = (boundary + 4).min(A_LEN);
                        assert!(
                            read(&fat, "/border.bin", &mut ca, boundary, 4) == a[boundary..end],
                            "{label}: boundary"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn faults_return_errors_and_leave_the_cursor_usable() {
    for fat32 in [false, true] {
        let spc = 1;
        // Cycle inside the file: link k -> an earlier cluster.
        let (mut card, ..) = build(fat32, spc, Layout::Contiguous);
        let (ca, _) = chains(&card, Layout::Contiguous, A_LEN, B_LEN);
        card.set_fat(ca[150], ca[40]);
        let dev = Device::new(&card);
        let fat = Fat::mount(&dev).unwrap();
        let mut cursor = ReadCursor::default();
        assert_eq!(
            fat.read_at_cursor("/border.bin", 0, &mut [0; 16], &mut cursor),
            Err(Error::Corrupt)
        );
        assert_eq!(
            cursor,
            ReadCursor::default(),
            "a failed check leaves the cursor unprimed"
        );
        let bound = dev.counts().1;
        assert!(
            bound <= 3 * ca.len() as u32 + 4,
            "cycle check bounded by the file: {bound} FAT reads"
        );
        // Self loop on the first cluster.
        let (mut card, ..) = build(fat32, spc, Layout::Scattered);
        let (ca, _) = chains(&card, Layout::Scattered, A_LEN, B_LEN);
        card.set_fat(ca[0], ca[0]);
        let dev = Device::new(&card);
        let fat = Fat::mount(&dev).unwrap();
        assert_eq!(
            fat.read_at_cursor("/border.bin", 0, &mut [0; 1], &mut ReadCursor::default()),
            Err(Error::Corrupt)
        );
        // Invalid cluster numbers, free (0) and bad-cluster links, a short chain.
        let bad = if fat32 { 0x0fff_fff7 } else { 0xfff7 };
        for value in [0, 1, card.clusters + 2, bad, card.eoc()] {
            let (mut card, ..) = build(fat32, spc, Layout::Interleaved);
            let (ca, _) = chains(&card, Layout::Interleaved, A_LEN, B_LEN);
            card.set_fat(ca[10], value);
            let dev = Device::new(&card);
            let fat = Fat::mount(&dev).unwrap();
            assert_eq!(
                fat.read_at_cursor("/border.bin", 0, &mut [0; 1], &mut ReadCursor::default()),
                Err(Error::Corrupt),
                "FAT{} link {value:#x}",
                if fat32 { 32 } else { 16 }
            );
        }
        // A partial read failure: the sector of cluster 20 fails once.
        let (card, a, _, ca) = build(fat32, 2, Layout::Scattered);
        let dev = Device::new(&card);
        let fat = Fat::mount(&dev).unwrap();
        let mut cursor = ReadCursor::default();
        let mut got = read(&fat, "/border.bin", &mut cursor, 0, 1024 * 19);
        dev.fail_at.set(Some(card.cluster_lba(ca[19]) + 1));
        let mut out = vec![0; 4096];
        assert_eq!(
            fat.read_at_cursor("/border.bin", got.len() as u32, &mut out, &mut cursor),
            Err(Error::Io)
        );
        while got.len() < A_LEN {
            got.extend(read(&fat, "/border.bin", &mut cursor, got.len(), 4096));
        }
        assert!(got == a, "reads continue after a failed sector");
    }
}

/// A run spans adjacent clusters and ends at a jump and at the last whole
/// sector of the request; no FAT sector is read inside it.
#[test]
fn runs_follow_the_layout_of_the_file() {
    for fat32 in [false, true] {
        for spc in SPCS {
            for layout in [Layout::Contiguous, Layout::Interleaved, Layout::Scattered] {
                let (card, a, _, chain) = build(fat32, spc, layout);
                let dev = Device::new(&card);
                let fat = Fat::mount(&dev).unwrap();
                let mut cursor = ReadCursor::default();
                assert!(read(&fat, "/border.bin", &mut cursor, 0, A_LEN) == a);
                let whole = (A_LEN / SECTOR_BYTES) as u32;
                let mut want: Vec<(u32, u32)> = vec![];
                for at in 0..whole {
                    let lba = card.cluster_lba(chain[(at / spc) as usize]) + at % spc;
                    match want.last_mut() {
                        Some((start, count)) if *start + *count == lba => *count += 1,
                        _ => want.push((lba, 1)),
                    }
                }
                assert_eq!(*dev.runs.borrow(), want, "spc {spc} {layout:?}");
                if layout == Layout::Contiguous {
                    assert_eq!(want.len(), 1);
                }
            }
        }
    }
}

#[test]
fn a_sequential_read_does_not_walk_the_chain_again() {
    for fat32 in [false, true] {
        for spc in SPCS {
            let (card, a, _, ca) = build(fat32, spc, Layout::Contiguous);
            let dev = Device::new(&card);
            let fat = Fat::mount(&dev).unwrap();
            let mut cursor = ReadCursor::default();
            let mut got = vec![];
            while got.len() < A_LEN {
                got.extend(read(&fat, "/border.bin", &mut cursor, got.len(), 512));
            }
            assert!(got == a);
            let (_, fat_reads, data) = dev.counts();
            let entries = if fat32 { 128 } else { 256 };
            // The chain check and the reads share the cached FAT sectors.
            let span = (ca.last().unwrap() + 1) / entries - ca[0] / entries + 1;
            assert!(
                fat_reads <= 2 * span,
                "FAT{} spc {spc}: {fat_reads} FAT reads for {span} sectors",
                if fat32 { 32 } else { 16 }
            );
            // FAT32 keeps the root directory in the data area (one sector).
            assert_eq!(data, A_LEN.div_ceil(512) as u32 + u32::from(fat32));
        }
    }
}

/// VFS tokens: removal detaches the mount and drops its tokens, so a stale
/// token cannot read, and a reinserted card starts from a new generation.
#[test]
fn removal_reinsertion_and_stale_tokens() {
    let (card, a, ..) = build(false, 4, Layout::Interleaved);
    let (card2, a2, ..) = build(false, 8, Layout::Scattered);
    assert_ne!(a, a2);
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.add_inline_file("/flash", b"flash").unwrap();
    let flash = builder.build().unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&flash).unwrap();
    let dev = Device::new(&card);
    let fat = Fat::mount(&dev).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    let generation = vfs.mount_generation("/sd/border.bin");
    let id = vfs.open("/sd/border.bin").unwrap();
    let mut out = vec![0; 5000];
    assert_eq!(vfs.read(id, &mut out), Ok(5000));
    assert!(out == a[..5000]);
    let before = dev.counts().0;
    assert_eq!(vfs.read(id, &mut out), Ok(5000));
    assert!(out == a[5000..10_000]);
    assert!(
        dev.counts().0 - before <= 12,
        "a continuing read reads its sectors and at most 2 FAT sectors"
    );
    vfs.seek(id, 100).unwrap();
    assert_eq!(vfs.read(id, &mut out[..8]), Ok(8));
    assert!(out[..8] == a[100..108], "backward seek");
    // Pulled: the read fails and the token is gone with its mount.
    dev.valid.set(false);
    assert!(vfs.read(id, &mut out).is_err());
    assert_eq!(vfs.read(id, &mut out), Err(VfsError::InvalidHandle));
    // Another card in the slot: a new mount, a new generation, new tokens.
    let dev2 = Device::new(&card2);
    let fat2 = Fat::mount(&dev2).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat2).unwrap();
    assert_ne!(vfs.mount_generation("/sd/border.bin"), generation);
    assert_eq!(vfs.read(id, &mut out), Err(VfsError::InvalidHandle));
    let id2 = vfs.open("/sd/border.bin").unwrap();
    assert_eq!(vfs.read(id2, &mut out), Ok(5000));
    assert!(out == a2[..5000], "the new card's data, not an old cluster");
    // Close and reopen restart from the directory entry.
    vfs.close(id2).unwrap();
    let id3 = vfs.open("/sd/border.bin").unwrap();
    vfs.seek(id3, 70_000).unwrap();
    assert_eq!(vfs.read(id3, &mut out), Ok(5000));
    assert!(out == a2[70_000..75_000]);
    assert_eq!(dev.counts().0, dev.log.borrow().len() as u32);
}

/// Card reads for one sequential read of BORDER.BIN (512 B calls, as the
/// loader's buffer): the stateless oracle, the cursor alone, and the cursor
/// with the FAT sector cache (adopted). Printed for the APP-20 report;
/// asserts that each step never reads more. max = reads in one call.
#[test]
fn compare() {
    println!(
        "| FAT | cluster | layout | before reads/FAT/max | cursor reads/FAT/max | cursor+cache reads/FAT/max |"
    );
    let cursor_run = |dev: &Device| {
        let fat = Fat::mount(dev).unwrap();
        let base = dev.counts();
        let mut cursor = ReadCursor::default();
        let (mut got, mut max): (Vec<u8>, u32) = (vec![], 0);
        while got.len() < A_LEN {
            let before = dev.counts().0;
            got.extend(read(&fat, "/border.bin", &mut cursor, got.len(), 512));
            max = max.max(dev.counts().0 - before);
        }
        (got, (dev.counts().0 - base.0, dev.counts().1 - base.1, max))
    };
    for fat32 in [false, true] {
        for spc in SPCS {
            for layout in [Layout::Contiguous, Layout::Scattered] {
                let (card, a, _, ca) = build(fat32, spc, layout);
                let dev = Device::uncached(&card);
                let (mut got, mut max): (Vec<u8>, u32) = (vec![], 0);
                while got.len() < A_LEN {
                    let before = dev.counts().0;
                    let mut out = vec![0; 512];
                    let n = legacy_read(&dev, ca[0], A_LEN as u32, got.len() as u32, &mut out);
                    got.extend(&out[..n]);
                    max = max.max(dev.counts().0 - before);
                }
                assert!(got == a);
                let old = (dev.counts().0, dev.counts().1, max);
                let (got, plain) = cursor_run(&Device::uncached(&card));
                assert!(got == a);
                let (got, cached) = cursor_run(&Device::new(&card));
                assert!(got == a);
                assert!(cached.0 <= plain.0 && plain.0 <= old.0);
                println!(
                    "| {} | {} B | {layout:?} | {} / {} / {} | {} / {} / {} | {} / {} / {} |",
                    if fat32 { 32 } else { 16 },
                    spc * 512,
                    old.0,
                    old.1,
                    old.2,
                    plain.0,
                    plain.1,
                    plain.2,
                    cached.0,
                    cached.1,
                    cached.2
                );
            }
        }
    }
}
