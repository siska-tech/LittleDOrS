//! The dictionary cache returns what the file holds, reads ahead only while
//! the misses are consecutive, and never keeps a sector of a failed fill.
#![cfg(feature = "sd-streaming")]
use std::cell::{Cell, RefCell};

use littledors_storage::{
    GEOMETRY, MountPoint, Vfs, legacy_options,
    ownership::Ownership,
    sd::{Error, Fat, SECTOR_BYTES, SdRead},
    sd_read::{Binding, Cache},
};
use littlefs_rust::ImageBuilder;

#[path = "support/fat16.rs"]
#[allow(dead_code)]
mod fat16;

const OWNER: u32 = 4;
const SECTORS: usize = 100;
const LEN: usize = SECTORS * SECTOR_BYTES - 200;

struct Ram {
    image: Vec<u8>,
    present: Cell<bool>,
    /// LBA that cannot be read.
    bad: Cell<u32>,
    data: RefCell<Vec<(u32, usize)>>,
}

impl SdRead for Ram {
    fn media_valid(&self) -> bool {
        self.present.get()
    }
    fn sector_count(&self) -> u32 {
        (self.image.len() / SECTOR_BYTES) as u32
    }
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        self.read_sectors(lba, out)
    }
    fn read_sectors(&self, lba: u32, out: &mut [u8]) -> Result<(), Error> {
        let count = out.len() / SECTOR_BYTES;
        if lba as usize >= first() {
            self.data.borrow_mut().push((lba - first() as u32, count));
        }
        if (lba..lba + count as u32).contains(&self.bad.get()) {
            out.fill(0xee);
            return Err(Error::Corrupt);
        }
        out.copy_from_slice(&self.image[lba as usize * SECTOR_BYTES..][..out.len()]);
        Ok(())
    }
}

/// Cluster 6 is the first of the contiguous test file.
fn first() -> usize {
    fat16::DATA_LBA + 4
}

fn byte(at: usize) -> u8 {
    (at / SECTOR_BYTES * 31 + at * 7) as u8
}

fn card() -> Ram {
    let mut image = fat16::volume();
    for at in 0..SECTORS {
        let cluster = 6 + at;
        let next = if at + 1 == SECTORS { 0xffff } else { cluster as u16 + 1 };
        fat16::word(&mut image[SECTOR_BYTES..], cluster * 2, next);
    }
    fat16::entry(fat16::sector(&mut image, fat16::ROOT_LBA), 3, b"IME     CLP", 0x20, 6, LEN as u32);
    for (at, slot) in image[first() * SECTOR_BYTES..][..LEN].iter_mut().enumerate() {
        *slot = byte(at);
    }
    Ram { image, present: Cell::new(true), bad: Cell::new(u32::MAX), data: RefCell::default() }
}

fn with(run: impl FnOnce(&Ram, &mut Vfs<'_>, &mut Ownership, Binding)) {
    let mut root = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    root.add_inline_file("/root", b"root").unwrap();
    let root = root.build().unwrap();
    let card = card();
    let fat = Fat::mount(&card).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&root).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    let mut ownership = Ownership::new();
    ownership.mounted().unwrap();
    let handle = vfs.open_owned(OWNER, "/sd/ime.clp").unwrap();
    let binding = Binding::new(&mut vfs, &ownership, OWNER, Vfs::token(handle)).unwrap();
    card.data.borrow_mut().clear();
    run(&card, &mut vfs, &mut ownership, binding);
}

fn check(out: &[u8], offset: usize) {
    for (at, &got) in out.iter().enumerate() {
        assert_eq!(got, byte(offset + at), "offset {}", offset + at);
    }
}

#[test]
fn a_scan_reads_ahead_and_a_search_does_not() {
    with(|card, vfs, _, binding| {
        let mut ring = Cache::<16>::new();
        let mut memory = vec![0; Cache::<16>::BYTES];
        let mut out = [0; SECTOR_BYTES];
        let mut at = 0;
        while at < LEN {
            let n = ring.read(vfs, &binding, &mut memory, at as u32, &mut out).unwrap();
            check(&out[..n], at);
            at += n;
        }
        assert_eq!(at, LEN);
        let runs = card.data.take();
        assert_eq!(runs.iter().map(|run| run.0).take(4).collect::<Vec<_>>(), [0, 1, 3, 7]);
        // Every whole sector once; the last, partial one alone.
        assert_eq!(runs.iter().map(|run| run.1).sum::<usize>(), SECTORS);
        assert!(runs.len() < SECTORS / 4, "{runs:?}");
        // The tail is held, and nothing beyond the end of the file is.
        let tail = (LEN - 3) as u32;
        assert_eq!(ring.held(&binding, &memory, tail, &mut out), Some(3));
        check(&out[..3], LEN - 3);
        assert_eq!(ring.held(&binding, &memory, LEN as u32 + 1, &mut out), None);
        assert_eq!(ring.held(&binding, &memory, 0, &mut out), None, "long since replaced");
        // Scattered reads fetch one sector each, and none twice.
        for sector in [40, 10, 70, 40, 10, 70] {
            let offset = sector * SECTOR_BYTES + 500;
            let n = ring.read(vfs, &binding, &mut memory, offset as u32, &mut out).unwrap();
            assert_eq!(n, 12, "up to the end of the sector");
            check(&out[..n], offset);
        }
        assert_eq!(card.data.take(), [(40, 1), (10, 1), (70, 1)]);
        assert!(ring.read(vfs, &binding, &mut memory, LEN as u32, &mut out).is_err());
    });
}

#[test]
fn random_reads_match_the_file() {
    with(|_, vfs, _, binding| {
        let mut ring = Cache::<9>::new();
        let mut memory = vec![0; Cache::<9>::BYTES];
        let mut seed = 1u32;
        let mut out = [0; SECTOR_BYTES];
        let mut offset = 0;
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Mostly onwards, sometimes elsewhere: runs start, wrap and collide.
            offset = if seed >> 29 == 0 { (seed >> 8) as usize % LEN } else { (offset + SECTOR_BYTES) % LEN };
            let len = 1 + (seed >> 4) as usize % SECTOR_BYTES;
            let n = ring.read(vfs, &binding, &mut memory, offset as u32, &mut out[..len]).unwrap();
            assert_eq!(n, len.min(SECTOR_BYTES - offset % SECTOR_BYTES).min(LEN - offset));
            check(&out[..n], offset);
        }
    });
}

#[test]
fn a_failed_fill_is_read_again_and_a_pulled_card_ends_the_reads() {
    with(|card, vfs, ownership, binding| {
        let mut ring = Cache::<8>::new();
        let mut memory = vec![0; Cache::<8>::BYTES];
        let mut out = [0; 8];
        for sector in 0..8u32 {
            ring.read(vfs, &binding, &mut memory, sector * 512, &mut out).unwrap();
        }
        // The run that replaces cached sectors breaks in its middle.
        card.bad.set(first() as u32 + 17);
        assert!(ring.read(vfs, &binding, &mut memory, 15 * 512, &mut out).is_err());
        card.bad.set(u32::MAX);
        for sector in (0..24u32).rev() {
            ring.read(vfs, &binding, &mut memory, sector * 512, &mut out).unwrap();
            check(&out, sector as usize * 512);
        }
        card.present.set(false);
        assert!(ring.read(vfs, &binding, &mut memory, 60 * 512, &mut out).is_err());
        assert!(binding.check(vfs, ownership).is_err());
    });
}
