#![cfg(feature = "sd-fat-write")]
//! Design evidence for saving documents on the SD card (the product code is
//! tested the same way in apps/host-sim/tests/save_power.rs): cuts
//! the power at every single sector write of a whole save, for the save orders
//! that are possible with today's VFS operations, and looks at what is left.
//! A cut either loses the sector or leaves half of it new and half old.
//! `cargo test -p littledors-storage --features sd-fat-write --test sd_save_protocol -- --nocapture`

use std::collections::BTreeMap;

use fatfs::{FatType, Write};
use littledors_storage::sd::fat_write::{edit, mutate};
use littledors_storage::sd::Fat;
use littledors_storage::{OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_TRUNCATE, OPEN_WRITE, SdMutation, VfsError};

#[path = "common/card.rs"]
mod card;
use card::{Card, Damage, Volume, clear_dirty};

// ---- the save orders ----

const DST: &str = "/data/NOTE001.TXT";
const OTHER: &str = "/data/OTHER.TXT";

fn text(tag: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| tag ^ (i as u8).wrapping_mul(31) ^ (i >> 8) as u8).collect()
}

fn read(card: &Card, path: &str) -> Option<Vec<u8>> {
    let fat = Fat::mount(card).ok()?;
    let size = fat.stat(path).ok()?.size as usize;
    let mut out = vec![0; size];
    let mut at = 0;
    while at < size {
        match fat.read_at(path, at as u32, &mut out[at..]) {
            Ok(n) if n > 0 => at += n,
            _ => return Some(Vec::new()), // a name without readable content
        }
    }
    Some(out)
}

fn write_all(card: &mut Card, path: &str, at: usize, data: &[u8]) -> Result<(), VfsError> {
    for (i, bytes) in data.chunks(512).enumerate() {
        mutate(card, path, SdMutation::WriteAt { offset: at + i * 512, bytes })?;
    }
    mutate(card, path, SdMutation::Sync).map(|_| ())
}

fn remove_if(card: &mut Card, path: &str) -> Result<(), VfsError> {
    if read(card, path).is_some() {
        mutate(card, path, SdMutation::Remove)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    /// Truncate the document and write it again.
    InPlace,
    /// temp, SYNC, remove the document, rename temp to it.
    RemoveRename,
    /// temp, SYNC, remove the old backup, document to backup, temp to document.
    Backup,
    /// The same, with temp and backup under the document's own name in two
    /// folders: every rename changes two directories.
    Folders,
    /// Two fixed slots with generation, length and check value in one file
    /// that never changes its size (settings).
    Slots,
}

impl Order {
    fn tmp(self) -> &'static str {
        if self == Order::Folders { "/data/TMP/NOTE001.TXT" } else { "/data/NOTE001.TXT.~tmp" }
    }
    fn bak(self) -> &'static str {
        if self == Order::Folders { "/data/BAK/NOTE001.TXT" } else { "/data/NOTE001.TXT.~bak" }
    }
}

const SLOT: usize = 1024;

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| { c ^= u32::from(b); for _ in 0..8 { c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg()); } c })
}

fn slots(card: &Card) -> Option<(u32, usize, Vec<u8>)> {
    let file = read(card, DST)?;
    (0..2).filter_map(|i| {
        let s = file.get(i * SLOT..(i + 1) * SLOT)?;
        let generation = u32::from_le_bytes(s[..4].try_into().unwrap());
        let len = u32::from_le_bytes(s[4..8].try_into().unwrap()) as usize;
        let sum = u32::from_le_bytes(s[8..12].try_into().unwrap());
        let mut whole = s[..8].to_vec();
        whole.extend_from_slice(s.get(12..12 + len)?);
        (generation != 0 && crc(&whole) == sum).then(|| (generation, i, s[12..12 + len].to_vec()))
    }).max_by_key(|s| s.0)
}

fn save(card: &mut Card, order: Order, data: &[u8]) -> Result<(), VfsError> {
    match order {
        Order::InPlace => {
            mutate(card, DST, SdMutation::Open(OPEN_WRITE | OPEN_CREATE | OPEN_TRUNCATE))?;
            write_all(card, DST, 0, data)
        }
        Order::Slots => {
            let (generation, used) = slots(card).map_or((0, 1), |s| (s.0, s.1));
            let mut s = vec![0; SLOT];
            s[..4].copy_from_slice(&(generation + 1).to_le_bytes());
            s[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            s[12..12 + data.len()].copy_from_slice(data);
            let mut whole = s[..8].to_vec();
            whole.extend_from_slice(data);
            s[8..12].copy_from_slice(&crc(&whole).to_le_bytes());
            write_all(card, DST, (1 - used) * SLOT, &s)
        }
        Order::RemoveRename | Order::Backup | Order::Folders => {
            let (tmp, bak) = (order.tmp(), order.bak());
            remove_if(card, tmp)?;
            mutate(card, tmp, SdMutation::Open(OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE))?;
            write_all(card, tmp, 0, data)?;
            if order != Order::RemoveRename {
                remove_if(card, bak)?;
                mutate(card, DST, SdMutation::RenameNoReplace(bak))?;
            } else {
                mutate(card, DST, SdMutation::Remove)?;
            }
            mutate(card, tmp, SdMutation::RenameNoReplace(DST)).map(|_| ())
        }
    }
}

/// What a start after the cut finds: 'o'ld, 'n'ew, 'O'/'N' only under the
/// temporary or backup name, 'X' neither.
fn found(card: &Card, order: Order, old: &[u8], new: &[u8]) -> char {
    if order == Order::Slots {
        return match slots(card) { Some(s) if s.2 == old => 'o', Some(s) if s.2 == new => 'n', _ => 'X' };
    }
    let is = |path: &str, data: &[u8]| read(card, path).as_deref() == Some(data);
    match () {
        _ if is(DST, new) => 'n',
        _ if is(DST, old) => 'o',
        _ if is(order.tmp(), new) => 'N',
        _ if is(order.bak(), old) => 'O',
        _ => 'X',
    }
}

fn prepared(fat: FatType, cluster: u32, order: Order, filler: usize, old: &[u8]) -> Card {
    let mut card = Card::new(fat, cluster);
    edit(&mut card, |fs| {
        let dir = fs.root_dir().create_dir("data")?;
        dir.create_file("OTHER.TXT")?.write_all(&text(0x33, 3000))?;
        dir.create_dir("TMP")?;
        dir.create_dir("BAK")?;
        for i in 0..filler {
            dir.create_file(&format!("F{i}.TXT"))?.flush()?;
        }
        if order == Order::Slots {
            dir.create_file("NOTE001.TXT")?.write_all(&[0; 2 * SLOT])?;
        }
        Ok(())
    })
    .unwrap();
    if order != Order::Slots {
        mutate(&mut card, DST, SdMutation::Open(OPEN_WRITE | OPEN_CREATE)).unwrap();
        write_all(&mut card, DST, 0, &text(1, old.len())).unwrap();
    }
    // The second save is the one of interest: a backup exists already.
    save(&mut card, order, old).unwrap();
    assert_eq!(Volume::new(&card).check(), Damage::default());
    card
}

#[derive(Default, Debug)]
struct Tally {
    cuts: u32,
    found: BTreeMap<char, u32>,
    dirty: u32,
    dangerous: u32,
    lost_only: u32,
    copies: u32,
    /// With the dirty mark ignored, the next save worked / hurt another file
    /// or left a dangerous volume.
    next_ok: u32,
    next_hurt: u32,
    next_refused: u32,
    /// With the dirty mark ignored, a new file of another application took a
    /// cluster that the damaged name still points to.
    stranger_crossed: u32,
}

/// The three kinds of volume side by side.
fn run(order: Order, old_len: usize, new_len: usize) -> Tally {
    let parts: Vec<_> = [(FatType::Fat16, 512), (FatType::Fat16, 4096), (FatType::Fat32, 512)]
        .into_iter()
        .flat_map(|(fat, cluster)| (0..4).map(move |quarter| std::thread::spawn(move || run_on(order, old_len, new_len, fat, cluster, quarter * 4..quarter * 4 + 4))))
        .collect();
    let mut t = Tally::default();
    for part in parts {
        let p = part.join().unwrap();
        for (k, v) in p.found {
            *t.found.entry(k).or_default() += v;
        }
        for (sum, v) in [
            (&mut t.cuts, p.cuts), (&mut t.dirty, p.dirty), (&mut t.dangerous, p.dangerous), (&mut t.lost_only, p.lost_only), (&mut t.copies, p.copies),
            (&mut t.next_ok, p.next_ok), (&mut t.next_hurt, p.next_hurt), (&mut t.next_refused, p.next_refused), (&mut t.stranger_crossed, p.stranger_crossed),
        ] {
            *sum += v;
        }
    }
    t
}

fn run_on(order: Order, old_len: usize, new_len: usize, fat: FatType, cluster: u32, fillers: std::ops::Range<usize>) -> Tally {
    let (old, new, third) = (text(2, old_len), text(3, new_len), text(4, old_len));
    let mut t = Tally::default();
    {
        // The place in the directory decides whether a name crosses a sector.
        for filler in fillers {
            let start = prepared(fat, cluster, order, filler, &old);
            let mut whole = start.clone();
            whole.writes = 0;
            save(&mut whole, order, &new).unwrap();
            assert_eq!(found(&whole, order, &old, &new), 'n');
            assert_eq!(Volume::new(&whole).check(), Damage::default());
            for cut in 0..whole.writes {
                for torn in [false, true] {
                    let mut card = Card { left: Some(cut), torn, ..start.clone() };
                    assert!(save(&mut card, order, &new).is_err());
                    card.left = None;
                    t.cuts += 1;
                    *t.found.entry(found(&card, order, &old, &new)).or_default() += 1;
                    assert_eq!(read(&card, OTHER).unwrap(), text(0x33, 3000));
                    let d = Volume::new(&card).check();
                    t.dirty += u32::from(d.dirty);
                    let danger = |d: &Damage| d.dangling + d.crossed + d.short != 0;
                    t.dangerous += u32::from(danger(&d));
                    t.lost_only += u32::from(!danger(&d) && d.lost != 0);
                    t.copies += u32::from(d.copies != 0);
                    if d.dirty {
                        assert!(edit(&mut card.clone(), |_| Ok(())).is_err(), "the product refuses a dirty volume");
                    }
                    clear_dirty(&mut card);
                    let mut stranger = card.clone();
                    if mutate(&mut stranger, "/data/NEW.DAT", SdMutation::Open(OPEN_WRITE | OPEN_CREATE)).is_ok() {
                        let _ = write_all(&mut stranger, "/data/NEW.DAT", 0, &text(9, 6000));
                    }
                    t.stranger_crossed += u32::from(Volume::new(&stranger).check().crossed > d.crossed);
                    // The document may be gone by name: begin as the first save does.
                    if order != Order::Slots && read(&card, DST).is_none() {
                        let _ = mutate(&mut card, DST, SdMutation::Open(OPEN_WRITE | OPEN_CREATE));
                    }
                    let next = save(&mut card, order, &third);
                    let after = Volume::new(&card).check();
                    let worse = after.dangling + after.crossed + after.short > d.dangling + d.crossed + d.short;
                    if read(&card, OTHER).as_deref() != Some(&text(0x33, 3000)[..]) || worse {
                        t.next_hurt += 1;
                    } else if next.is_ok() {
                        t.next_ok += 1;
                    } else {
                        t.next_refused += 1;
                    }
                }
            }
        }
    }
    t
}

#[test]
fn in_place() {
    let t = run(Order::InPlace, 1500, 1700);
    println!("InPlace {t:?}");
    assert!(t.found[&'X'] > 0, "why documents are not written in place");
}

#[test]
fn remove_then_rename() {
    println!("RemoveRename {:?}", run(Order::RemoveRename, 1500, 1700));
}

#[test]
fn with_a_backup() {
    let t = run(Order::Backup, 1500, 1700);
    println!("Backup {t:?}");
    assert_eq!(t.found.get(&'X'), None);
}

#[test]
fn with_folders() {
    let t = run(Order::Folders, 1500, 1700);
    println!("Folders {t:?}");
    assert_eq!(t.found.get(&'X'), None);
}

#[test]
fn two_slots() {
    let t = run(Order::Slots, 300, 420);
    println!("Slots {t:?}");
    assert_eq!(t.found.get(&'X'), None);
    assert_eq!(t.dangerous, 0);
}

#[test]
fn a_rename_on_the_card_never_replaces() {
    let mut card = prepared(FatType::Fat16, 512, Order::Backup, 0, &text(2, 900));
    let tmp = Order::Backup.tmp();
    mutate(&mut card, tmp, SdMutation::Open(OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE)).unwrap();
    write_all(&mut card, tmp, 0, &text(3, 900)).unwrap();
    assert_eq!(
        mutate(&mut card, tmp, SdMutation::RenameNoReplace(DST)),
        Err(VfsError::Filesystem(littledors_storage::Error::AlreadyExists))
    );
}
