//! SPR-1: card sectors the FAT reader asks for, by file size, cluster size,
//! layout and access pattern. Host counts, not time and not hardware.
//!   cargo test --release -p littledors-storage --test spr_fat_baseline -- --ignored --nocapture
//! prints CSV. The data of a sector follows from its place in the file, so
//! every byte read is also checked.

use std::cell::Cell;
use std::collections::HashMap;

use littledors_storage::ReadCursor;
use littledors_storage::sd::{Error, Fat, FatCache, SECTOR_BYTES, SdRead};

#[derive(Default)]
struct Count {
    fat: Cell<u32>,
    dir: Cell<u32>,
    data: Cell<u32>,
}

struct Card {
    fat32: bool,
    spc: u32,
    clusters: u32,
    fat_start: u32,
    fat_sectors: u32,
    root: u32,
    data: u32,
    size: u32,
    first: u32,
    links: HashMap<u32, u32>,
    place: HashMap<u32, u32>,
    cache: FatCache,
    count: Count,
}

fn byte(at: u32) -> u8 {
    (at.wrapping_mul(2_654_435_761) >> 23) as u8
}

impl Card {
    fn new(fat32: bool, spc: u32, layout: &str, size: u32) -> Self {
        let clusters = if fat32 { 140_000 } else { 65_000 };
        let fat_start = if fat32 { 32 } else { 1 };
        let fat_sectors = ((clusters + 2) * if fat32 { 4u32 } else { 2 }).div_ceil(512);
        let root = fat_start + fat_sectors;
        let need = size.div_ceil(spc * 512).max(1);
        let first = 3;
        let span = clusters - 4;
        let at = |i: u32| match layout {
            "contiguous" => first + i,
            "interleaved" => first + i * 2 % span + i * 2 / span,
            // Every link leaves its FAT sector; coprime with the span.
            _ => first + (u64::from(i) * 1_009 % u64::from(span)) as u32,
        };
        let chain: Vec<u32> = (0..need).map(at).collect();
        let end = if fat32 { 0x0fff_ffff } else { 0xffff };
        let links = (0..need as usize).map(|i| (chain[i], chain.get(i + 1).copied().unwrap_or(end))).collect::<HashMap<_, _>>();
        assert_eq!(links.len(), need as usize, "chain repeats");
        let place = chain.iter().enumerate().map(|(i, &c)| (c, i as u32)).collect();
        Self {
            fat32, spc, clusters, fat_start, fat_sectors, root,
            data: root + if fat32 { 0 } else { 32 },
            size, first, links, place,
            cache: FatCache::new(),
            count: Count::default(),
        }
    }
    fn take(&self) -> [u32; 3] {
        [self.count.fat.take(), self.count.dir.take(), self.count.data.take()]
    }
}

impl SdRead for Card {
    fn fat_cache(&self) -> Option<&FatCache> {
        Some(&self.cache)
    }
    fn sector_count(&self) -> u32 {
        self.data + self.clusters * self.spc
    }
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        out.fill(0);
        let add = |c: &Cell<u32>| c.set(c.get() + 1);
        let root_sectors = if self.fat32 { self.spc } else { 32 };
        if lba == 0 {
            out[13] = self.spc as u8;
            out[0] = 0xeb;
            out[11..13].copy_from_slice(&512u16.to_le_bytes());
            out[14..16].copy_from_slice(&(self.fat_start as u16).to_le_bytes());
            out[16] = 1;
            out[21] = 0xf8;
            out[32..36].copy_from_slice(&self.sector_count().to_le_bytes());
            if self.fat32 {
                out[36..40].copy_from_slice(&self.fat_sectors.to_le_bytes());
                out[44..48].copy_from_slice(&2u32.to_le_bytes());
            } else {
                out[17..19].copy_from_slice(&512u16.to_le_bytes());
                out[22..24].copy_from_slice(&(self.fat_sectors as u16).to_le_bytes());
            }
            out[510..].copy_from_slice(&[0x55, 0xaa]);
        } else if (self.fat_start..self.root).contains(&lba) {
            add(&self.count.fat);
            let width = if self.fat32 { 4 } else { 2 };
            let from = (lba - self.fat_start) * 512 / width;
            for i in 0..512 / width {
                let cluster = from + i;
                let end = if self.fat32 { 0x0fff_ffff } else { 0xffff };
                let link = match cluster {
                    0 => end & !7,
                    1 | 2 => end,
                    c => self.links.get(&c).copied().unwrap_or(0),
                };
                let at = (i * width) as usize;
                out[at..at + width as usize].copy_from_slice(&link.to_le_bytes()[..width as usize]);
            }
        } else if (self.root..self.root + root_sectors).contains(&lba) {
            add(&self.count.dir);
            if lba == self.root {
                out[..11].copy_from_slice(b"FILE    BIN");
                out[11] = 0x20;
                out[20..22].copy_from_slice(&((self.first >> 16) as u16).to_le_bytes());
                out[26..28].copy_from_slice(&(self.first as u16).to_le_bytes());
                out[28..32].copy_from_slice(&self.size.to_le_bytes());
            }
        } else {
            add(&self.count.data);
            let sector = lba - self.data;
            let index = self.place[&(sector / self.spc + 2)];
            let at = (index * self.spc + sector % self.spc) * 512;
            for (i, b) in out.iter_mut().enumerate() {
                *b = byte(at + i as u32);
            }
        }
        Ok(())
    }
}

/// Offsets of the calls of one pattern, `chunk` bytes each.
fn offsets(pattern: &str, size: u32, chunk: u32) -> Vec<u32> {
    let n = size.div_ceil(chunk).max(1);
    match pattern {
        "sequential" => (0..n).map(|i| i * chunk).collect(),
        "backward" => (0..n).rev().map(|i| i * chunk).collect(),
        // A directory at the front and entries behind it, as asset files are.
        "random" => (0..n.min(256)).map(|i| (u64::from(i) * 2_654_435_761 % u64::from(n)) as u32 * chunk).collect(),
        _ => unreachable!(),
    }
}

#[test]
#[ignore = "baseline table, run by hand"]
fn baseline() {
    println!("fat,cluster,layout,file,pattern,chunk,calls,bytes,open_fat,open_dir,fat,dir,data,data_min,worst_call");
    for fat32 in [false, true] {
        for spc in [1u32, 2, 4, 8, 16, 32, 64, 128] {
            let probe = Card::new(fat32, spc, "contiguous", 512);
            if let Err(error) = Fat::mount(&probe) {
                println!("# fat{} cluster {}: mount refused: {error:?}", if fat32 { 32 } else { 16 }, spc * 512);
                continue;
            }
            for layout in ["contiguous", "interleaved", "scattered"] {
                for size in [512u32, 4 << 10, 64 << 10, 768 << 10, 4 << 20, 16 << 20] {
                    if size.div_ceil(spc * 512) * 2 + 8 > probe.clusters {
                        continue;
                    }
                    for (pattern, chunk) in [("sequential", 512u32), ("sequential", 4096), ("sequential", 100), ("random", 512), ("random", 4096), ("backward", 4096)] {
                        if chunk == 100 && size > 768 << 10 || pattern == "backward" && size > 768 << 10 {
                            continue;
                        }
                        let card = Card::new(fat32, spc, layout, size);
                        let fat = Fat::mount(&card).unwrap();
                        let mut cursor = ReadCursor::default();
                        card.take();
                        fat.read_at_cursor("/FILE.BIN", 0, &mut [0], &mut cursor).unwrap();
                        let open = card.take();
                        let (mut total, mut worst, mut bytes, mut least) = ([0; 3], 0, 0u32, 0);
                        let calls = offsets(pattern, size, chunk);
                        let mut out = vec![0; chunk as usize];
                        for &at in &calls {
                            let n = fat.read_at_cursor("/FILE.BIN", at, &mut out, &mut cursor).unwrap() as u32;
                            assert_eq!(n, chunk.min(size - at));
                            assert!(out[..n as usize].iter().enumerate().all(|(i, &b)| b == byte(at + i as u32)));
                            bytes += n;
                            least += (at + n).div_ceil(512) - at / 512;
                            let c = card.take();
                            worst = worst.max(c.iter().sum::<u32>());
                            for i in 0..3 {
                                total[i] += c[i];
                            }
                        }
                        if pattern == "sequential" {
                            least = size.div_ceil(512);
                        }
                        println!("{},{},{layout},{size},{pattern},{chunk},{},{bytes},{},{},{},{},{},{least},{worst}",
                            if fat32 { 32 } else { 16 }, spc * 512, calls.len(), open[0], open[1], total[0], total[1], total[2]);
                    }
                }
            }
        }
    }
}
