//! The record of a verified file, through the real SD driver and the real FAT
//! writer: what keeps it, and everything that has to end it.
#![cfg(all(feature = "sd-streaming", feature = "sd-block-write", feature = "sd-fat-write"))]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions, IoBase, Read, Seek, SeekFrom, Write};
use littledors_storage::sd::receipt::Place;
use littledors_storage::sd::spi::{SpiSd, Transport};
use littledors_storage::sd::{Error, Fat, SECTOR_BYTES, SdRead, SdWrite, fat_write::mutate};
use littledors_storage::{OPEN_CREATE, OPEN_TRUNCATE, OPEN_WRITE, SdMutation};

/// The card and its slot, shared with the test.
struct Slot {
    image: RefCell<Vec<u8>>,
    present: Cell<bool>,
    generation: Cell<u32>,
    /// Data packets the card still accepts.
    writes_left: Cell<usize>,
    written: RefCell<Vec<u32>>,
    /// The card was initialized since it got power. Without it a real card
    /// stays in SD mode and drives nothing on MISO.
    ready: Cell<bool>,
}

/// An SDHC card at the level of bytes on the bus.
struct Bus {
    slot: Rc<Slot>,
    frame: Vec<u8>,
    out: VecDeque<u8>,
    writing: Option<(u32, Vec<u8>)>,
    /// CMD25: blocks follow until the stop token.
    run: bool,
    now: u64,
}

fn packet(data: &[u8]) -> Vec<u8> {
    let crc = data.iter().fold(0u16, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte) << 8, |crc, _| if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 })
    });
    [&[0xfe], data, &crc.to_be_bytes()].concat()
}

impl Bus {
    fn command(&mut self, index: u8, argument: u32) {
        if index == 0 { self.slot.ready.set(true) }
        if !self.slot.ready.get() { return }
        let sector = argument as usize * SECTOR_BYTES;
        let answer = match index {
            0 => vec![1],
            8 => vec![1, 0, 0, 1, 0xaa],
            55 => vec![1],
            41 => vec![0],
            58 => vec![0, 0xc0, 0xff, 0x80, 0],
            9 => {
                let mut csd = [0; 16];
                csd[0] = 0x40;
                let units = self.slot.image.borrow().len() / SECTOR_BYTES / 1024 - 1;
                csd[7..10].copy_from_slice(&(units as u32).to_be_bytes()[1..]);
                [vec![0], packet(&csd)].concat()
            }
            13 => vec![0, 0],
            12 => vec![0xff, 0, 0xff],
            17 | 18 => {
                let count = if index == 17 { 1 } else { 64 };
                let image = self.slot.image.borrow();
                let end = (sector + count * SECTOR_BYTES).min(image.len());
                let mut bytes = vec![0];
                for data in image[sector..end].chunks(SECTOR_BYTES) { bytes.extend(packet(data)) }
                bytes
            }
            24 | 25 => {
                self.run = index == 25;
                self.writing = Some((argument, Vec::new()));
                vec![0]
            }
            _ => panic!("CMD{index}"),
        };
        self.out = [vec![0xff], answer].concat().into();
    }
}

impl Transport for Bus {
    fn present(&self) -> bool { self.slot.present.get() }
    fn media_generation(&self) -> u32 { self.slot.generation.get() }
    fn now_us(&self) -> u64 { self.now }
    fn set_frequency(&mut self, _: u32) -> Result<(), Error> { Ok(()) }
    fn select(&mut self, _: bool) -> Result<(), Error> {
        self.frame.clear();
        self.out.clear();
        self.writing = None;
        Ok(())
    }
    fn exchange(&mut self, byte: u8) -> Result<u8, Error> {
        self.now += 1;
        if let Some((lba, data)) = &mut self.writing && self.out.is_empty() {
            if data.is_empty() && self.run && byte == 0xfd {
                self.writing = None;
                self.out = [0xff, 0, 0xff].into();
                return Ok(0xff);
            }
            if data.is_empty() && byte != if self.run { 0xfc } else { 0xfe } { return Ok(0xff) }
            data.push(byte);
            if data.len() == 1 + SECTOR_BYTES + 2 {
                let left = self.slot.writes_left.get();
                self.out = [if left == 0 { 0x0d } else { 0x05 }, 0, 0xff].into();
                if left != 0 {
                    self.slot.writes_left.set(left - 1);
                    let at = *lba as usize * SECTOR_BYTES;
                    self.slot.image.borrow_mut()[at..at + SECTOR_BYTES].copy_from_slice(&data[1..1 + SECTOR_BYTES]);
                    self.slot.written.borrow_mut().push(*lba);
                }
                self.writing = (self.run && left != 0).then(|| (*lba + 1, Vec::new()));
            }
            return Ok(0xff);
        }
        let answer = self.out.pop_front().unwrap_or(0xff);
        if !self.frame.is_empty() || byte & 0xc0 == 0x40 {
            self.frame.push(byte);
            if let [index, a, b, c, d, _] = self.frame[..] {
                self.frame.clear();
                self.command(index & 0x3f, u32::from_be_bytes([a, b, c, d]));
            }
        }
        Ok(answer)
    }
}

type Card = SpiSd<Bus>;
const DICTIONARY: &str = "/ime.clp";
const RECEIPT: [u32; 4] = [1, 2, 3, 4];
const SIZE: usize = 40_000;

fn content(seed: u8) -> Vec<u8> {
    (0..SIZE).map(|i| (i as u8).wrapping_mul(31) ^ seed ^ (i >> 8) as u8).collect()
}

struct Disk<'a>(std::io::Cursor<&'a mut Vec<u8>>);

impl IoBase for Disk<'_> {
    type Error = ();
}

impl Read for Disk<'_> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, ()> {
        std::io::Read::read(&mut self.0, out).map_err(|_| ())
    }
}

impl Write for Disk<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, ()> {
        std::io::Write::write(&mut self.0, data).map_err(|_| ())
    }
    fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

impl Seek for Disk<'_> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, ()> {
        let position = match position {
            SeekFrom::Start(n) => std::io::SeekFrom::Start(n),
            SeekFrom::End(n) => std::io::SeekFrom::End(n),
            SeekFrom::Current(n) => std::io::SeekFrom::Current(n),
        };
        std::io::Seek::seek(&mut self.0, position).map_err(|_| ())
    }
}

fn format(fat: FatType, fill: impl FnOnce(&FileSystem<Disk>)) -> Vec<u8> {
    let sectors = if fat == FatType::Fat32 { 81_920 } else { 20_480 };
    let mut bytes = vec![0; sectors * SECTOR_BYTES];
    let options = FormatVolumeOptions::new().fat_type(fat).bytes_per_cluster(if fat == FatType::Fat32 { 512 } else { 2048 });
    fatfs::format_volume(&mut Disk(std::io::Cursor::new(&mut bytes)), options).unwrap();
    fill(&FileSystem::new(Disk(std::io::Cursor::new(&mut bytes)), FsOptions::new()).unwrap());
    bytes
}

fn plain(fat: FatType) -> Vec<u8> {
    format(fat, |fs| {
        for (name, bytes) in [("before.txt", vec![1; 5000]), ("ime.clp", content(7)), ("after.txt", vec![2; 5000])] {
            fs.root_dir().create_file(name).unwrap().write_all(&bytes).unwrap();
        }
    })
}

fn insert(image: Vec<u8>) -> (Card, Rc<Slot>) {
    let slot = Rc::new(Slot {
        image: RefCell::new(image),
        present: Cell::new(true),
        generation: Cell::new(0),
        writes_left: Cell::new(usize::MAX),
        written: RefCell::default(),
        ready: Cell::new(false),
    });
    (start(&slot), slot)
}

/// What the board does when it finds a card.
fn start(slot: &Rc<Slot>) -> Card {
    let bus = Bus { slot: slot.clone(), frame: Vec::new(), out: VecDeque::new(), writing: None, run: false, now: 0 };
    SpiSd::initialize(bus).map_err(|(_, error)| error).unwrap()
}

fn place(card: &Card, mount: u64) -> Option<Place> {
    let fat = Fat::mount(card).ok()?;
    let file = fat.open_stream(DICTIONARY).ok()?;
    Place::find(&fat, &file, mount).ok()
}

/// OPEN of the engine: the watch starts, and the record is asked for.
fn open(card: &Card) -> Option<[u32; 4]> {
    card.watch(place(card, 5).unwrap_or_default());
    card.receipt()
}

fn verified(fat: FatType) -> (Card, Rc<Slot>) {
    let (card, slot) = insert(plain(fat));
    assert_eq!(open(&card), None);
    assert!(card.certify(RECEIPT));
    assert_eq!(open(&card), Some(RECEIPT));
    (card, slot)
}

const WRITE: u32 = OPEN_WRITE | OPEN_CREATE;

/// Saving documents and asking again leave the record alone.
#[test]
fn work_on_other_files_keeps_the_record() {
    for fat in [FatType::Fat16, FatType::Fat32] {
        let (mut card, slot) = verified(fat);
        mutate(&mut card, "/note.txt", SdMutation::Open(WRITE)).unwrap();
        mutate(&mut card, "/note.txt", SdMutation::WriteAt { offset: 0, bytes: &[9; 900] }).unwrap();
        mutate(&mut card, "/note.txt", SdMutation::RenameNoReplace("/letter.txt")).unwrap();
        mutate(&mut card, "/before.txt", SdMutation::Truncate(10)).unwrap();
        mutate(&mut card, "/after.txt", SdMutation::Remove).unwrap();
        mutate(&mut card, "/new", SdMutation::Mkdir).unwrap();
        mutate(&mut card, DICTIONARY, SdMutation::Sync).unwrap();
        assert!(slot.written.borrow().len() > 10);
        assert_eq!(open(&card), Some(RECEIPT));
        // An open for writing that changes nothing, then nothing written.
        mutate(&mut card, DICTIONARY, SdMutation::Open(OPEN_WRITE)).unwrap();
        assert_eq!(open(&card), Some(RECEIPT));
    }
}

/// Every operation on the file itself ends it, under each of its names, even
/// when it ends up as it was.
#[test]
fn any_change_of_the_file_ends_the_record() {
    let same = content(7)[600..900].to_vec();
    let operations = || -> [(&str, SdMutation); 8] {[
        (DICTIONARY, SdMutation::WriteAt { offset: 20_000, bytes: b"x" }),
        (DICTIONARY, SdMutation::WriteAt { offset: 600, bytes: &same }),
        (DICTIONARY, SdMutation::WriteAt { offset: SIZE, bytes: b"longer" }),
        (DICTIONARY, SdMutation::Truncate(SIZE - 1)),
        (DICTIONARY, SdMutation::Truncate(SIZE)),
        (DICTIONARY, SdMutation::Open(WRITE | OPEN_TRUNCATE)),
        ("/IME.CLP", SdMutation::Remove),
        ("/Ime.Clp", SdMutation::RenameNoReplace("/old.clp")),
    ]};
    for fat in [FatType::Fat16, FatType::Fat32] {
        for (path, operation) in operations() {
            let (mut card, _slot) = verified(fat);
            mutate(&mut card, path, operation).unwrap();
            assert_eq!(card.receipt(), None);
            assert!(!card.certify(RECEIPT), "a verification from before the change was recorded");
            assert_eq!(open(&card), None);
        }
        // Moved away and back: the same sectors, and still verified again.
        let (mut card, _slot) = verified(fat);
        mutate(&mut card, DICTIONARY, SdMutation::RenameNoReplace("/old.clp")).unwrap();
        mutate(&mut card, "/old.clp", SdMutation::RenameNoReplace(DICTIONARY)).unwrap();
        assert_eq!(open(&card), None);
        // Another file of the same name and size.
        let (mut card, _slot) = verified(fat);
        mutate(&mut card, DICTIONARY, SdMutation::Remove).unwrap();
        mutate(&mut card, "/new.clp", SdMutation::Open(WRITE)).unwrap();
        for (i, part) in content(8).chunks(4096).enumerate() {
            mutate(&mut card, "/new.clp", SdMutation::WriteAt { offset: i * 4096, bytes: part }).unwrap();
        }
        mutate(&mut card, "/new.clp", SdMutation::RenameNoReplace(DICTIONARY)).unwrap();
        assert_eq!(open(&card), None);
    }
}

/// The write is noticed at the sector as well, whatever path it came by.
#[test]
fn a_raw_write_to_any_sector_of_the_file_ends_the_record() {
    let (card, _slot) = verified(FatType::Fat16);
    let fat = Fat::mount(&card).unwrap();
    let mut first = None;
    let mut sector = [0; SECTOR_BYTES];
    for lba in 0..card.sector_count() {
        card.read_sector(lba, &mut sector).unwrap();
        if sector[..] == content(7)[..SECTOR_BYTES] { first = Some(lba) }
    }
    let first = first.unwrap();
    drop(fat);
    let sectors = (SIZE as u32).div_ceil(2048) * 4;
    for (lba, ends) in [(first - 1, false), (first, true), (first + sectors / 2, true), (first + sectors - 1, true), (first + sectors, false)] {
        let (mut card, _slot) = verified(FatType::Fat16);
        card.read_sector(lba, &mut sector).unwrap();
        card.write_sector(lba, &sector).unwrap();
        assert_eq!(card.receipt().is_none(), ends, "sector {lba}");
    }
}

/// The record is gone before the first byte of a write leaves, so a write
/// that fails or is cut off leaves none. A failed write elsewhere ends it
/// too: nobody knows where it went.
#[test]
fn a_failed_write_ends_the_record() {
    for path in [DICTIONARY, "/before.txt"] {
        for left in 0..3 {
            let (mut card, slot) = verified(FatType::Fat16);
            slot.writes_left.set(left);
            assert!(mutate(&mut card, path, SdMutation::WriteAt { offset: 0, bytes: &[3; 700] }).is_err());
            assert_eq!(card.receipt(), None, "{path} {left}");
            assert!(!card.certify(RECEIPT));
        }
    }
}

#[test]
fn a_card_that_was_away_starts_without_a_record() {
    // Pulled: no answer, although the driver is still there.
    let (card, slot) = verified(FatType::Fat16);
    slot.present.set(false);
    assert_eq!(card.receipt(), None);
    assert!(!card.certify(RECEIPT));
    // Back in: this driver never trusts it again, and the next one is new.
    slot.present.set(true);
    assert_eq!(card.receipt(), None);
    assert_eq!(open(&start(&slot)), None);
    // Out and in between two looks: only the edge was seen.
    let (card, slot) = verified(FatType::Fat16);
    slot.generation.set(slot.generation.get() + 1);
    assert_eq!(card.receipt(), None);
    // Another card with the same name, size, place and date.
    let (card, slot) = verified(FatType::Fat16);
    drop(card);
    let mut other = plain(FatType::Fat16);
    let at = other.windows(64).position(|w| w == &content(7)[..64]).unwrap();
    other[at + 30_000] ^= 1;
    slot.image.replace(other);
    assert_eq!(open(&start(&slot)), None);
}

/// A detached and mounted volume, and a card lent to a PC, are new.
/// The audit of the detect switch: it is stuck, so neither the level nor the
/// edge shows that the card was away and changed on a PC. The record itself
/// does not notice. What protects the text is that a card without power loses
/// its SPI mode: this driver gets no more data from it, whatever is asked.
#[test]
fn a_stuck_switch_leaves_the_record_but_the_new_card_answers_no_read() {
    let (card, slot) = verified(FatType::Fat16);
    let sector = &mut [0; SECTOR_BYTES];
    card.read_sector(0, sector).unwrap();
    slot.ready.set(false); // out and in again, not seen by the switch
    slot.image.borrow_mut()[SECTOR_BYTES * 300] ^= 1;
    assert_eq!(card.receipt(), Some(RECEIPT), "the switch alone is not enough");
    for lba in [0, 1, 300] {
        assert!(card.read_sector(lba, sector).is_err());
    }
    let card = start(&slot);
    card.read_sector(0, sector).unwrap();
    assert_eq!(open(&card), None);
}

#[test]
fn another_mount_or_owner_starts_without_a_record() {
    for mount in [6, 5 + (1 << 32), 4] {
        let (card, _slot) = verified(FatType::Fat16);
        card.watch(place(&card, mount).unwrap());
        assert_eq!(card.receipt(), None);
        // And the old one does not come back.
        assert_eq!(open(&card), None);
    }
}

/// Changed while it was being verified: the result is not recorded, not even
/// after the next OPEN, which verifies from the start.
#[test]
fn a_change_during_the_verification_is_not_recorded() {
    let (mut card, _slot) = insert(plain(FatType::Fat16));
    assert_eq!(open(&card), None);
    mutate(&mut card, DICTIONARY, SdMutation::WriteAt { offset: 9, bytes: b"y" }).unwrap();
    assert!(!card.certify(RECEIPT));
    assert_eq!(open(&card), None);
    assert!(card.certify(RECEIPT));
    assert_eq!(open(&card), Some(RECEIPT));
    // Dropped by the verifier.
    card.watch(Place::default());
    assert_eq!(card.receipt(), None);
    assert!(!card.certify(RECEIPT));
    assert_eq!(open(&card), None);
}

/// A file in pieces gets no record. Nor does one whose chain was changed in
/// the middle, with the same first cluster, size and sectors.
#[test]
fn the_whole_chain_belongs_to_the_place() {
    for pieces in 1..=7 {
        let image = format(FatType::Fat16, |fs| {
            let bytes = content(7);
            let mut file = fs.root_dir().create_file("ime.clp").unwrap();
            for (i, part) in bytes.chunks(SIZE.div_ceil(pieces).next_multiple_of(2048)).enumerate() {
                file.write_all(part).unwrap();
                file.flush().unwrap();
                fs.root_dir().create_file(&format!("gap{i}")).unwrap().write_all(&[0; 100]).unwrap();
            }
        });
        let (card, slot) = insert(image);
        assert_eq!(place(&card, 5).is_some(), pieces == 1, "{pieces} pieces");
        assert_eq!(open(&card), None);
        assert_eq!(card.certify(RECEIPT), pieces == 1);
        assert_eq!(open(&card).is_some(), pieces == 1);
        if pieces == 1 {
            // Swap two links in both FAT copies.
            let old = place(&card, 5).unwrap();
            let mut image = slot.image.borrow().clone();
            let word = |b: &[u8], at: usize| u16::from_le_bytes([b[at], b[at + 1]]) as usize;
            let (reserved, fats, size) = (word(&image, 14), image[16] as usize, word(&image, 22));
            let table = reserved * SECTOR_BYTES;
            let chain = std::iter::successors(Some(2), |&c| Some(word(&image, table + 2 * c)).filter(|&n| n < 0xfff0)).collect::<Vec<_>>();
            let (a, b) = (chain[2], chain[4]);
            for copy in 0..fats {
                let base = table + copy * size * SECTOR_BYTES;
                let order = [chain[1], b, chain[3], a, chain[5]];
                for pair in order.windows(2) {
                    image[base + 2 * pair[0]..][..2].copy_from_slice(&(pair[1] as u16).to_le_bytes());
                }
            }
            slot.image.replace(image);
            assert_ne!(place(&card, 5), Some(old));
            assert_eq!(open(&card), None);
        }
    }
}
