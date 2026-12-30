//! A card for host tests: any FAT size, power cuts at a chosen sector write,
//! and a check of the volume that uses none of the drivers. Shared by the
//! tests of this crate and of the applications.
#![allow(dead_code)]
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use fatfs::{FatType, FormatVolumeOptions, IoBase, Read, Seek, SeekFrom, Write, format_volume};
use littledors_storage::sd::{Error, SECTOR_BYTES, SdRead, SdWrite};

pub type Sectors = HashMap<u32, [u8; SECTOR_BYTES]>;

/// The formatter's view: sectors never written are zero.
struct Blank {
    sectors: Sectors,
    at: u64,
}
impl IoBase for Blank {
    type Error = ();
}
impl Read for Blank {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, ()> {
        let (lba, from) = ((self.at / 512) as u32, (self.at % 512) as usize);
        let n = out.len().min(SECTOR_BYTES - from);
        match self.sectors.get(&lba) {
            Some(s) => out[..n].copy_from_slice(&s[from..from + n]),
            None => out[..n].fill(0),
        }
        self.at += n as u64;
        Ok(n)
    }
}
impl Write for Blank {
    fn write(&mut self, data: &[u8]) -> Result<usize, ()> {
        let (lba, from) = ((self.at / 512) as u32, (self.at % 512) as usize);
        let n = data.len().min(SECTOR_BYTES - from);
        if data[..n].iter().any(|&b| b != 0) || self.sectors.contains_key(&lba) {
            self.sectors.entry(lba).or_insert([0; SECTOR_BYTES])[from..from + n].copy_from_slice(&data[..n]);
        }
        self.at += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }
}
impl Seek for Blank {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, ()> {
        self.at = match position {
            SeekFrom::Start(n) => n,
            SeekFrom::Current(n) => self.at.checked_add_signed(n).ok_or(())?,
            SeekFrom::End(_) => return Err(()),
        };
        Ok(self.at)
    }
}

/// A card as a formatted image plus the sectors written since.
#[derive(Clone)]
pub struct Card {
    pub base: Rc<Sectors>,
    pub sectors: u32,
    pub over: Sectors,
    /// Writes until the power goes; then every write fails.
    pub left: Option<usize>,
    /// The write at the cut leaves half a sector new and half old.
    pub torn: bool,
    /// Only the write at the cut fails, the card goes on working.
    pub once: bool,
    pub writes: usize,
}

impl Card {
    pub fn new(fat: FatType, cluster: u32) -> Self {
        let sectors = if fat == FatType::Fat32 { 68_000 } else { 5_000 } * (cluster / 512);
        let mut blank = Blank { sectors: HashMap::new(), at: 0 };
        let options = FormatVolumeOptions::new().fat_type(fat).bytes_per_cluster(cluster).total_sectors(sectors);
        format_volume(&mut blank, options).unwrap();
        Self { base: Rc::new(blank.sectors), sectors, over: HashMap::new(), left: None, torn: false, once: false, writes: 0 }
    }
    pub fn sector(&self, lba: u32) -> [u8; SECTOR_BYTES] {
        *self.over.get(&lba).or_else(|| self.base.get(&lba)).unwrap_or(&[0; SECTOR_BYTES])
    }
}

impl SdRead for Card {
    fn sector_count(&self) -> u32 {
        self.sectors
    }
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        if lba >= self.sector_count() {
            return Err(Error::Io);
        }
        *out = self.sector(lba);
        Ok(())
    }
}

impl SdWrite for Card {
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
        match &mut self.left {
            Some(0) => {
                if self.torn {
                    self.torn = false;
                    let mut half = self.sector(lba);
                    half[..256].copy_from_slice(&data[..256]);
                    self.over.insert(lba, half);
                }
                if self.once {
                    self.left = None;
                }
                return Err(Error::Io);
            }
            Some(left) => *left -= 1,
            None => {}
        }
        self.writes += 1;
        self.over.insert(lba, *data);
        Ok(())
    }
    fn sync(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

// ---- what is wrong with the volume, read without the drivers ----

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Damage {
    pub dirty: bool,
    /// A name whose chain runs into a free or impossible cluster: a later
    /// write could hand the same cluster to another file.
    pub dangling: u32,
    /// One cluster under two names.
    pub crossed: u32,
    /// A size that needs more clusters than the chain has.
    pub short: u32,
    /// Allocated and unreachable: space lost, nothing else.
    pub lost: u32,
    /// The FAT copies differ.
    pub copies: u32,
}

pub struct Volume<'a> {
    card: &'a Card,
    wide: bool,
    fat: u32,
    per_fat: u32,
    copies: u32,
    data: u32,
    root: (u32, u32),
    cluster: u32,
    clusters: u32,
}

impl<'a> Volume<'a> {
    pub fn new(card: &'a Card) -> Self {
        let b = card.sector(0);
        let u16_at = |o: usize| u32::from(u16::from_le_bytes([b[o], b[o + 1]]));
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let wide = u16_at(22) == 0;
        let per_fat = if wide { u32_at(36) } else { u16_at(22) };
        let copies = u32::from(b[16]);
        let fat = u16_at(14);
        let after = fat + copies * per_fat;
        let root_sectors = u16_at(17) * 32 / 512;
        let data = after + root_sectors;
        let total = if u16_at(19) != 0 { u16_at(19) } else { u32_at(32) };
        let cluster = u32::from(b[13]);
        let root = if wide { (u32_at(44), 0) } else { (after, root_sectors) };
        Self { card, wide, fat, per_fat, copies, data, root, cluster, clusters: (total - data) / cluster }
    }
    fn entry(&self, copy: u32, n: u32) -> u32 {
        let width = if self.wide { 4 } else { 2 };
        let at = n * width;
        let s = self.card.sector(self.fat + copy * self.per_fat + at / 512);
        let o = (at % 512) as usize;
        if self.wide { u32::from_le_bytes(s[o..o + 4].try_into().unwrap()) & 0x0fff_ffff } else { u32::from(u16::from_le_bytes([s[o], s[o + 1]])) }
    }
    fn table(&self, copy: u32) -> Vec<u32> {
        let width = if self.wide { 4 } else { 2 };
        let from = self.fat + copy * self.per_fat;
        (from..from + self.per_fat)
            .flat_map(|lba| {
                let s = self.card.sector(lba);
                (0..512).step_by(width).map(move |o| if width == 4 { u32::from_le_bytes(s[o..o + 4].try_into().unwrap()) & 0x0fff_ffff } else { u32::from(u16::from_le_bytes([s[o], s[o + 1]])) })
            })
            .collect()
    }
    fn chain(&self, first: u32, owner: &mut BTreeMap<u32, u32>, damage: &mut Damage) -> Vec<u32> {
        let end = if self.wide { 0x0fff_fff8 } else { 0xfff8 };
        let (mut n, mut list) = (first, Vec::new());
        while n < end {
            if n < 2 || n >= self.clusters + 2 || self.entry(0, n) == 0 {
                damage.dangling += 1;
                break;
            }
            if owner.insert(n, first).is_some() {
                damage.crossed += 1;
                break;
            }
            list.push(n);
            n = self.entry(0, n);
        }
        list
    }
    fn directory(&self, sectors: Vec<u32>, owner: &mut BTreeMap<u32, u32>, damage: &mut Damage) {
        for lba in sectors {
            for e in self.card.sector(lba).chunks_exact(32) {
                if e[0] == 0 {
                    return;
                }
                if e[0] == 0xe5 || e[11] == 0x0f || e[11] & 8 != 0 || e[0] == b'.' {
                    continue;
                }
                let first = u32::from(u16::from_le_bytes([e[26], e[27]])) | if self.wide { u32::from(u16::from_le_bytes([e[20], e[21]])) << 16 } else { 0 };
                let size = u32::from_le_bytes(e[28..32].try_into().unwrap());
                let list = if first == 0 { Vec::new() } else { self.chain(first, owner, damage) };
                if e[11] & 0x10 != 0 {
                    self.directory(self.sectors(&list), owner, damage);
                } else if size.div_ceil(self.cluster * 512) > list.len() as u32 {
                    damage.short += 1;
                }
            }
        }
    }
    fn sectors(&self, list: &[u32]) -> Vec<u32> {
        list.iter().flat_map(|n| { let s = self.data + (n - 2) * self.cluster; s..s + self.cluster }).collect()
    }
    pub fn check(&self) -> Damage {
        let mut damage = Damage { dirty: self.card.sector(0)[if self.wide { 0x41 } else { 0x25 }] & 1 != 0, ..Damage::default() };
        let mut owner = BTreeMap::new();
        let root = if self.wide { let list = self.chain(self.root.0, &mut owner, &mut damage); self.sectors(&list) } else { (self.root.0..self.root.0 + self.root.1).collect() };
        self.directory(root, &mut owner, &mut damage);
        let (first, second) = (self.table(0), self.table(1.min(self.copies - 1)));
        for n in 2..self.clusters + 2 {
            damage.lost += u32::from(first[n as usize] != 0 && !owner.contains_key(&n));
            damage.copies += u32::from(first[n as usize] != second[n as usize]);
        }
        damage
    }
}

pub fn clear_dirty(card: &mut Card) {
    let mut s = card.sector(0);
    let wide = s[22] == 0 && s[23] == 0;
    s[if wide { 0x41 } else { 0x25 }] &= !1;
    card.over.insert(0, s);
}

/// What `chkdsk /f` does on a PC, as far as these tests need it: a chain ends
/// where it runs into a free cluster, a file is no longer than its chain, a
/// cluster shared by two names is copied, unreachable clusters are freed, the
/// FAT copies agree, the mark goes. This stands in for a PC, not for any
/// code of the product: the product never repairs a volume.
pub fn repair(card: &mut Card) {
    let copy = card.clone();
    let v = Volume::new(&copy);
    let mut fat = v.table(0);
    let mut owned = vec![false; fat.len()];
    let end = if v.wide { 0x0fff_ffff } else { 0xffff };
    let mut folders = vec![];
    let mut roots = if v.wide {
        let (mut n, mut list) = (v.root.0, vec![]);
        while n < end - 7 {
            owned[n as usize] = true;
            list.push(n);
            n = fat[n as usize];
        }
        v.sectors(&list)
    } else {
        (v.root.0..v.root.0 + v.root.1).collect()
    };
    loop {
        for &lba in &roots {
            let mut s = card.sector(lba);
            for e in s.chunks_exact_mut(32) {
                if e[0] == 0 {
                    break;
                }
                if e[0] == 0xe5 || e[11] == 0x0f || e[11] & 8 != 0 || e[0] == b'.' {
                    continue;
                }
                let first = u32::from(u16::from_le_bytes([e[26], e[27]])) | if v.wide { u32::from(u16::from_le_bytes([e[20], e[21]])) << 16 } else { 0 };
                let (mut n, mut list): (u32, Vec<u32>) = (first, vec![]);
                while n >= 2 && n < v.clusters + 2 && fat[n as usize] != 0 {
                    let next = fat[n as usize];
                    let mut own = n;
                    if owned[n as usize] {
                        own = (2..v.clusters + 2).find(|&c| fat[c as usize] == 0).unwrap();
                        let (from, to) = (v.sectors(&[n]), v.sectors(&[own]));
                        for (from, to) in from.into_iter().zip(to) {
                            let data = card.sector(from);
                            card.over.insert(to, data);
                        }
                    }
                    if let Some(&last) = list.last() {
                        fat[last as usize] = own;
                    }
                    fat[own as usize] = end;
                    owned[own as usize] = true;
                    list.push(own);
                    n = next;
                }
                let start = list.first().copied().unwrap_or(0);
                e[26..28].copy_from_slice(&(start as u16).to_le_bytes());
                if v.wide {
                    e[20..22].copy_from_slice(&((start >> 16) as u16).to_le_bytes());
                }
                if e[11] & 0x10 != 0 {
                    if list.is_empty() {
                        e[0] = 0xe5;
                    } else {
                        folders.push(v.sectors(&list));
                    }
                } else {
                    let size = u32::from_le_bytes(e[28..32].try_into().unwrap());
                    e[28..32].copy_from_slice(&size.min(list.len() as u32 * v.cluster * 512).to_le_bytes());
                }
            }
            card.over.insert(lba, s);
        }
        let Some(next) = folders.pop() else { break };
        roots = next;
    }
    let width = if v.wide { 4 } else { 2 };
    for (i, part) in fat.chunks(512 / width).enumerate() {
        let mut s = [0; SECTOR_BYTES];
        for (k, &value) in part.iter().enumerate() {
            let n = i * 512 / width + k;
            let value = if n >= 2 && !owned[n] { 0 } else { value };
            s[k * width..(k + 1) * width].copy_from_slice(&value.to_le_bytes()[..width]);
        }
        for c in 0..v.copies {
            let lba = v.fat + c * v.per_fat + i as u32;
            if card.sector(lba) != s {
                card.over.insert(lba, s);
            }
        }
    }
    clear_dirty(card);
}
