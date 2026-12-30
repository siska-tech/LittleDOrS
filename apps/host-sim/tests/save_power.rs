//! Power cuts, failing cards and cards that are pulled out, under the code of
//! the product: the save job of the applications (`stdapps::jobs`), the VFS
//! and the FAT writer of the Core. Only the SD card is a model, so this is no
//! evidence about what a real card does when its power goes in the middle of
//! a write.
#[path = "../../../crates/littledors-storage/tests/common/card.rs"]
mod card;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::OnceLock;

use card::{Card, Volume, repair};
use fatfs::FatType;
use littledors_storage::sd::Fat;
use littledors_storage::{DirEntry, Error, GEOMETRY, MountPoint, ReadOnlyVolume, SdMutation, Vfs, VfsError, legacy_options, sd::fat_write};
use stdapps::jobs::{self, Job, Progress, settings};
use stdapps::sys::{Entry, Features, Info, Mutation, Started, System, status};

const APP: u32 = 7;
const DOC: &str = "/sd/data/MEMO.TXT";
const OTHER: &str = "/sd/data/OTHER.CSV";

/// The gate of `boards/rp2040/src/sd_storage.rs`.
struct Socket {
    card: RefCell<Card>,
    present: Cell<bool>,
    blocked: Cell<bool>,
    /// Pulled out after so many mutations.
    pull: Cell<Option<usize>>,
}
impl Socket {
    fn insert(card: Card) -> Self {
        let s = Self { card: RefCell::new(card), present: Cell::new(true), blocked: Cell::new(false), pull: Cell::new(None) };
        s.blocked.set(fat_write::mutate(&mut *s.card.borrow_mut(), "/data", SdMutation::Sync).is_err());
        s
    }
}
impl ReadOnlyVolume for Socket {
    fn media_valid(&self) -> bool {
        self.present.get()
    }
    fn stat(&self, path: &str) -> Result<DirEntry, Error> {
        let card = self.card.borrow();
        ReadOnlyVolume::stat(&Fat::mount(&*card).map_err(|_| Error::Io)?, path)
    }
    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error> {
        let card = self.card.borrow();
        ReadOnlyVolume::read_dir(&Fat::mount(&*card).map_err(|_| Error::Io)?, path, visit)
    }
    fn read_at(&self, path: &str, offset: usize, out: &mut [u8]) -> Result<usize, Error> {
        let card = self.card.borrow();
        ReadOnlyVolume::read_at(&Fat::mount(&*card).map_err(|_| Error::Io)?, path, offset, out)
    }
    fn sd_writable(&self) -> bool {
        self.present.get() && !self.blocked.get()
    }
    fn sd_mutate(&self, path: &str, operation: SdMutation<'_>) -> Result<usize, VfsError> {
        if !self.sd_writable() {
            return Err(VfsError::ReadOnly);
        }
        if let Some(n) = self.pull.get() {
            if n == 0 {
                self.present.set(false);
                return Err(Error::Io.into());
            }
            self.pull.set(Some(n - 1));
        }
        let result = fat_write::mutate(&mut *self.card.borrow_mut(), path, operation);
        if matches!(result, Err(VfsError::Filesystem(Error::Io | Error::Corrupt))) {
            self.blocked.set(true);
        }
        result
    }
}

fn root() -> &'static [u8] {
    static ROOT: OnceLock<Vec<u8>> = OnceLock::new();
    ROOT.get_or_init(|| littlefs_rust::ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap().build().unwrap())
}

/// As `boards/rp2040/src/vfs_abi.rs` answers.
fn code(e: VfsError) -> i32 {
    match e {
        VfsError::ReadOnly => status::READ_ONLY,
        VfsError::Busy => status::BUSY,
        VfsError::Stale => status::STALE,
        VfsError::Filesystem(Error::NotFound) => status::NOT_FOUND,
        VfsError::Filesystem(Error::AlreadyExists) => status::EXISTS,
        VfsError::Filesystem(Error::NotEmpty) => status::NOT_EMPTY,
        VfsError::Filesystem(Error::NoSpace) => status::NO_SPACE,
        VfsError::Filesystem(Error::Corrupt) => status::CORRUPT,
        VfsError::Filesystem(Error::Io) => status::IO,
        _ => status::INVALID,
    }
}

/// The product from power on, with this card in.
struct Device<'a> {
    vfs: Vfs<'a>,
    now: u64,
    opens: BTreeMap<u64, ()>,
}
impl<'a> Device<'a> {
    fn on(socket: &'a Socket) -> Box<Self> {
        let mut vfs = Vfs::new();
        vfs.mount_image(root()).unwrap();
        vfs.mount_owned_volume(3, MountPoint::Sd, socket).unwrap();
        Box::new(Self { vfs, now: 0, opens: BTreeMap::new() })
    }
}
/// `resolved()` of the Core: applications change nothing else on the card.
fn own(path: &str) -> Result<(), i32> {
    if path == "/sd/data" || path.starts_with("/sd/data/") { Ok(()) } else { Err(status::READ_ONLY) }
}
impl System for Device<'_> {
    fn now_ms(&mut self) -> u64 {
        self.now += 10;
        self.now
    }
    fn read_dir(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32> {
        let (mut n, mut found) = (0, None);
        self.vfs
            .read_dir(path, |e| {
                if n == index {
                    found = Some(Entry::new(e.name.as_str(), e.ty == littledors_storage::FileType::Dir, false, e.size));
                }
                n += 1;
            })
            .map_err(code)?;
        Ok(found)
    }
    fn stat(&mut self, path: &str) -> Result<Entry, i32> {
        let e = self.vfs.stat(path).map_err(code)?;
        Ok(Entry::new(e.name.as_str(), e.ty == littledors_storage::FileType::Dir, !self.vfs.path_writable(path), e.size))
    }
    fn open(&mut self, path: &str) -> Result<u64, i32> {
        self.vfs.open_owned(APP, path).map(Vfs::token).map_err(code)
    }
    fn read(&mut self, file: u64, buf: &mut [u8]) -> Result<usize, i32> {
        let id = self.vfs.owned_file(APP, file).map_err(code)?;
        self.vfs.read(id, buf).map_err(code)
    }
    fn close(&mut self, file: u64) -> Result<(), i32> {
        let id = self.vfs.owned_file(APP, file).map_err(code)?;
        self.vfs.close(id).map_err(code)
    }
    fn features(&mut self) -> Option<Features> {
        let yes = self.vfs.sd_writable();
        Some(Features { writable: yes, granted: yes, max_io: 512 })
    }
    fn start(&mut self, m: Mutation<'_>) -> Result<Started, i32> {
        use littledors_storage::Mutation as M;
        let (m, open) = match m {
            Mutation::Mkdir(path) => (own(path).map(|()| M::Mkdir { path })?, false),
            Mutation::Remove(path) => (own(path).map(|()| M::Remove { path })?, false),
            Mutation::Rename(old, new) => (own(old).and(own(new)).map(|()| M::RenameNoReplace { old, new })?, false),
            Mutation::Open(path, flags) => (own(path).map(|()| M::OpenEx { path, flags })?, true),
            Mutation::Write(token, data) => (M::Write { token, data }, false),
            Mutation::Sync(token) => (M::Sync { token }, false),
        };
        let id = self.vfs.submit(APP, m).map_err(code)?;
        if open {
            self.opens.insert(u64::from(id), ());
        }
        Ok(Started::Pending(u64::from(id)))
    }
    fn poll(&mut self, completion: u64) -> Result<Option<u64>, i32> {
        self.vfs.service_sd();
        self.vfs.refresh_media();
        let mut out = [0; 8];
        match self.vfs.poll(APP, completion as u32, &mut out) {
            Ok(None) => Ok(None),
            Ok(Some(n)) => Ok(Some(if self.opens.remove(&completion).is_some() { u64::from_le_bytes(out) } else { n as u64 })),
            Err(e) => {
                self.opens.remove(&completion);
                Err(code(e))
            }
        }
    }
    fn emit(&mut self, _: &str) -> Result<(), i32> {
        Ok(())
    }
    fn info(&mut self) -> Info {
        Info::default()
    }
}

fn text(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed.wrapping_mul(57))).collect()
}

fn run(sys: &mut Device<'_>, mut job: Job, data: &[u8]) -> Result<(), i32> {
    for _ in 0..100_000 {
        if let Some(at) = job.wants() {
            job.feed(&data[at as usize..(at as usize + jobs::CHUNK).min(data.len())]);
        }
        match job.step(sys) {
            Progress::Done => return Ok(()),
            Progress::Failed(code) => return Err(code),
            Progress::Running(_) => {}
        }
    }
    panic!("the job does not end");
}

/// As the Editor saves, including what it does after an interrupted save.
fn save(sys: &mut Device<'_>, path: &str, data: &[u8]) -> Result<(), i32> {
    if !jobs::writable(sys, path) {
        return Err(status::READ_ONLY);
    }
    let mut job = Job::save_stream(path, data.len() as u32);
    job.recovered(jobs::left_over(sys, path).is_some());
    run(sys, job, data)
}

fn read(sys: &mut Device<'_>, path: &str) -> Option<Vec<u8>> {
    let size = sys.stat(path).ok()?.size as usize;
    let file = sys.open(path).ok()?;
    let mut out = vec![0; size];
    let mut at = 0;
    while at < size {
        match sys.read(file, &mut out[at..]) {
            Ok(n) if n > 0 => at += n,
            _ => {
                let _ = sys.close(file);
                return None;
            }
        }
    }
    sys.close(file).unwrap();
    Some(out)
}

/// The document as the Editor opens it.
fn open(sys: &mut Device<'_>, path: &str) -> Option<Vec<u8>> {
    let left = jobs::left_over(sys, path);
    read(sys, left.as_ref().map_or(path, |p| p.as_str()))
}

/// Another file, `fillers` more to move the names about, and two saves of the
/// document, so that a backup exists.
fn prepared(fat: FatType, cluster: u32, fillers: usize, old: &[u8]) -> Card {
    let socket = Socket::insert(Card::new(fat, cluster));
    let mut sys = Device::on(&socket);
    save(&mut sys, OTHER, &text(0x33, 3000)).unwrap();
    for i in 0..fillers {
        save(&mut sys, &format!("/sd/data/FILL{i}.TXT"), b"x").unwrap();
    }
    save(&mut sys, DOC, &text(1, 700)).unwrap();
    save(&mut sys, DOC, old).unwrap();
    drop(sys);
    socket.card.into_inner()
}

#[derive(Default, Debug)]
struct Tally {
    cuts: u32,
    old: u32,
    new: u32,
    dirty: u32,
    codes: BTreeMap<i32, u32>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    /// Power goes before the sector.
    Cut,
    /// Power goes in the middle of the sector.
    Torn,
    /// One write fails and the card works on.
    Fails,
}

/// After a fault: power on again, nothing lost, nothing written to a dirty
/// card; then a PC checks the card, and saves work and hurt nobody.
fn after(card: Card, versions: &[&[u8]], t: &mut Tally, what: &str) {
    let mut card = Card { left: None, ..card };
    let dirty = Volume::new(&card).check().dirty;
    t.dirty += u32::from(dirty);
    let damage = Volume::new(&card).check();
    assert!(dirty || damage.dangling + damage.crossed + damage.short == 0, "{what}: damage without the mark {damage:?}");
    {
        let before = card.over.clone();
        let socket = Socket::insert(card);
        let mut sys = Device::on(&socket);
        let found = open(&mut sys, DOC).unwrap_or_else(|| panic!("{what}: the document is gone"));
        let which = versions.iter().position(|v| *v == &found[..]).unwrap_or_else(|| panic!("{what}: neither version"));
        if which == 0 { t.old += 1 } else { t.new += 1 }
        assert_eq!(read(&mut sys, OTHER).as_deref(), Some(&text(0x33, 3000)[..]), "{what}");
        if dirty {
            assert_eq!(save(&mut sys, DOC, b"third"), Err(status::READ_ONLY), "{what}");
            assert!(sys.stat("/sd/data").unwrap().read_only);
            drop(sys);
            assert!(socket.card.borrow().over == before, "{what}: a dirty card was written");
        } else {
            drop(sys);
        }
        card = socket.card.into_inner();
    }
    if dirty {
        repair(&mut card);
        let d = Volume::new(&card).check();
        assert_eq!((d.dirty, d.dangling, d.crossed, d.short, d.copies), (false, 0, 0, 0, 0), "{what}: test repair");
    }
    let socket = Socket::insert(card);
    let mut sys = Device::on(&socket);
    let found = open(&mut sys, DOC).unwrap_or_else(|| panic!("{what}: gone after the check"));
    assert!(versions.contains(&&found[..]), "{what}: after the check");
    save(&mut sys, "/sd/data/NEW.DAT", &text(9, 6000)).unwrap_or_else(|e| panic!("{what}: another file {e}"));
    assert!(versions.contains(&&open(&mut sys, DOC).unwrap()[..]), "{what}: hurt by another file");
    save(&mut sys, DOC, &text(5, 2100)).unwrap_or_else(|e| panic!("{what}: the next save {e}"));
    assert_eq!(read(&mut sys, DOC).unwrap(), text(5, 2100));
    assert_eq!(read(&mut sys, OTHER).unwrap(), text(0x33, 3000), "{what}");
    assert_eq!(read(&mut sys, "/sd/data/NEW.DAT").unwrap(), text(9, 6000), "{what}");
    drop(sys);
    let d = Volume::new(&socket.card.borrow()).check();
    assert_eq!((d.dirty, d.dangling, d.crossed, d.short, d.lost, d.copies), (false, 0, 0, 0, 0, 0), "{what}: at the end");
}

fn documents(fat: FatType, cluster: u32, fillers: std::ops::Range<usize>, faults: &[Fault]) -> Tally {
    let (old, new) = (text(2, 1500), text(3, 1700));
    let mut t = Tally::default();
    for filler in fillers {
        let start = Card { writes: 0, ..prepared(fat, cluster, filler, &old) };
        let writes = {
            let socket = Socket::insert(start.clone());
            save(&mut Device::on(&socket), DOC, &new).unwrap();
            socket.card.into_inner().writes
        };
        for cut in 0..writes {
            for &fault in faults {
                let what = format!("{fat:?}/{cluster} filler {filler} write {cut} {fault:?}");
                let card = Card { left: Some(cut), torn: fault == Fault::Torn, once: fault == Fault::Fails, ..start.clone() };
                let socket = Socket::insert(card);
                let result = save(&mut Device::on(&socket), DOC, &new);
                let failed = result.expect_err(&what);
                *t.codes.entry(failed).or_default() += 1;
                t.cuts += 1;
                after(socket.card.into_inner(), &[&old, &new], &mut t, &what);
            }
        }
    }
    println!("{fat:?} {cluster}: {t:?}");
    t
}

const POWER: [Fault; 2] = [Fault::Cut, Fault::Torn];

#[test]
fn power_fat16_small_clusters() {
    assert!(documents(FatType::Fat16, 512, 0..16, &POWER).cuts >= 1488);
}
#[test]
fn power_fat16_4k() {
    assert!(documents(FatType::Fat16, 4096, 0..16, &POWER).cuts >= 1488);
}
#[test]
fn power_fat32_small_clusters() {
    assert!(documents(FatType::Fat32, 512, 0..16, &POWER).cuts >= 1488);
}
#[test]
fn power_fat32_4k() {
    assert!(documents(FatType::Fat32, 4096, 0..16, &POWER).cuts >= 1488);
}
#[test]
fn power_32k_clusters() {
    documents(FatType::Fat16, 32768, 0..2, &POWER);
    documents(FatType::Fat32, 32768, 0..2, &POWER);
}
#[test]
fn a_write_that_fails() {
    documents(FatType::Fat16, 512, 0..4, &[Fault::Fails]);
    documents(FatType::Fat32, 4096, 0..4, &[Fault::Fails]);
}

/// The first save of a new name: before it is there, there is nothing or a
/// complete version in TMP.
#[test]
fn the_first_save() {
    let new = text(3, 1700);
    for (fat, cluster) in [(FatType::Fat16, 512), (FatType::Fat32, 4096)] {
        let empty = Card::new(fat, cluster);
        let writes = {
            let socket = Socket::insert(empty.clone());
            save(&mut Device::on(&socket), DOC, &new).unwrap();
            socket.card.into_inner().writes
        };
        for cut in 0..writes {
            for torn in [false, true] {
                let socket = Socket::insert(Card { left: Some(cut), torn, ..empty.clone() });
                save(&mut Device::on(&socket), DOC, &new).unwrap_err();
                let mut card = Card { left: None, ..socket.card.into_inner() };
                repair(&mut card);
                let socket = Socket::insert(card);
                let mut sys = Device::on(&socket);
                let found = read(&mut sys, DOC);
                assert!(found.is_none() || found.as_ref() == Some(&new), "cut {cut}");
                save(&mut sys, DOC, &text(4, 900)).unwrap_or_else(|e| panic!("cut {cut}: {e}"));
                assert_eq!(read(&mut sys, DOC).unwrap(), text(4, 900));
                drop(sys);
                let d = Volume::new(&socket.card.borrow()).check();
                assert_eq!((d.dirty, d.dangling, d.crossed, d.short, d.lost), (false, 0, 0, 0, 0), "cut {cut}");
            }
        }
    }
}

/// Out between two operations: everything the job had is stale from then on.
#[test]
fn the_card_is_pulled_out() {
    let (old, new) = (text(2, 1500), text(3, 1700));
    let start = prepared(FatType::Fat16, 512, 0, &old);
    let mut t = Tally::default();
    for n in 0.. {
        let socket = Socket::insert(start.clone());
        socket.pull.set(Some(n));
        let result = save(&mut Device::on(&socket), DOC, &new);
        if result.is_ok() {
            assert!(n > 8, "{n} operations");
            break;
        }
        *t.codes.entry(result.unwrap_err()).or_default() += 1;
        t.cuts += 1;
        after(socket.card.into_inner(), &[&old, &new], &mut t, &format!("pulled after {n}"));
    }
    println!("pulled: {t:?}");
}

#[test]
fn settings_keep_the_last_good_generation() {
    let (first, second, third) = (text(b'a', 200), text(b'b', 260), text(b'c', 180));
    let mut cuts = 0;
    for (fat, cluster) in [(FatType::Fat16, 512), (FatType::Fat16, 4096), (FatType::Fat32, 512), (FatType::Fat32, 4096)] {
        for filler in 0..24 {
            let start = {
                let socket = Socket::insert(prepared(fat, cluster, filler, &text(2, 1500)));
                let mut sys = Device::on(&socket);
                run(&mut sys, Job::settings(&first), &[]).unwrap();
                run(&mut sys, Job::settings(&second), &[]).unwrap();
                drop(sys);
                Card { writes: 0, ..socket.card.into_inner() }
            };
            let writes = {
                let socket = Socket::insert(start.clone());
                run(&mut Device::on(&socket), Job::settings(&third), &[]).unwrap();
                socket.card.into_inner().writes
            };
            for cut in 0..writes {
                for torn in [false, true] {
                    cuts += 1;
                    let socket = Socket::insert(Card { left: Some(cut), torn, ..start.clone() });
                    run(&mut Device::on(&socket), Job::settings(&third), &[]).unwrap_err();
                    let mut card = Card { left: None, ..socket.card.into_inner() };
                    for checked in [false, true] {
                        if checked {
                            repair(&mut card);
                        }
                        let socket = Socket::insert(card.clone());
                        let mut b = [0; 512];
                        let (_, _, len) = settings::newest(&mut *Device::on(&socket), &mut b).expect("settings are gone");
                        let found = &b[settings::HEAD..settings::HEAD + len];
                        assert!(found == second || found == third, "{fat:?} {cluster} {cut} {torn}");
                    }
                    let socket = Socket::insert(card);
                    let mut sys = Device::on(&socket);
                    run(&mut sys, Job::settings(b"after"), &[]).unwrap();
                    let mut b = [0; 512];
                    let (_, _, len) = settings::newest(&mut *sys, &mut b).unwrap();
                    assert_eq!(&b[settings::HEAD..settings::HEAD + len], b"after");
                    assert_eq!(read(&mut sys, OTHER).unwrap(), text(0x33, 3000));
                }
            }
        }
    }
    println!("settings: {cuts} cuts");
    assert!(cuts >= 960);
}

#[test]
fn a_hundred_saves_leave_no_trace() {
    for (fat, cluster) in [(FatType::Fat16, 512), (FatType::Fat32, 4096)] {
        let socket = Socket::insert(prepared(fat, cluster, 3, &text(2, 1500)));
        let mut sys = Device::on(&socket);
        for i in 0..100u8 {
            let data = text(i, usize::from(i) * 97);
            save(&mut sys, DOC, &data).unwrap();
            assert_eq!(read(&mut sys, DOC).unwrap(), data);
            if i > 0 {
                assert_eq!(read(&mut sys, "/sd/data/BAK/MEMO.TXT").unwrap(), text(i - 1, usize::from(i - 1) * 97));
            }
            assert!(read(&mut sys, "/sd/data/TMP/MEMO.TXT").is_none());
        }
        drop(sys);
        let d = Volume::new(&socket.card.borrow()).check();
        assert_eq!((d.dirty, d.dangling, d.crossed, d.short, d.lost, d.copies), (false, 0, 0, 0, 0, 0));
    }
}

/// Names that share a stem or differ in case only, and long ones.
#[test]
fn names() {
    let socket = Socket::insert(prepared(FatType::Fat16, 512, 0, &text(2, 1500)));
    let mut sys = Device::on(&socket);
    let names = ["/sd/data/MEMO.CSV", "/sd/data/MEMO", "/sd/data/sub/MEMO.TXT", "/sd/data/A long name of a note.txt", "/sd/data/メモ.txt"];
    for round in 1..4u8 {
        for (i, name) in names.iter().enumerate() {
            save(&mut sys, name, &text(round * 10 + i as u8, 600)).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        for (i, name) in names.iter().enumerate() {
            assert_eq!(read(&mut sys, name).unwrap(), text(round * 10 + i as u8, 600), "{name}");
        }
    }
    assert_eq!(read(&mut sys, DOC).unwrap(), text(2, 1500));
    // The same document in another case, not a second one.
    save(&mut sys, "/sd/data/memo.txt", b"lower").unwrap();
    assert_eq!(read(&mut sys, DOC).unwrap(), b"lower");
    assert_eq!(read(&mut sys, "/sd/data/BAK/MEMO.TXT").unwrap(), text(2, 1500));
    for bad in ["/sd/data/A~1.TXT", "/sd/data/TMP/MEMO.TXT", "/sd/data/BAK/MEMO.TXT", "/sd/data/x?.txt", "/sd/data/dot."] {
        assert!(save(&mut sys, bad, b"no").is_err(), "{bad}");
    }
    assert_eq!(save(&mut sys, "/sd/bin/X.TXT", b"no"), Err(status::READ_ONLY));
}

/// A full card refuses the new version, keeps the old one, stays writable.
#[test]
fn a_full_card() {
    for (fat, cluster) in [(FatType::Fat16, 512), (FatType::Fat32, 512)] {
        for spare in 0..6usize {
            let old = text(2, 1500);
            let mut card = prepared(fat, cluster, 0, &old);
            fill(&mut card, spare);
            let socket = Socket::insert(card);
            let mut sys = Device::on(&socket);
            let result = save(&mut sys, DOC, &text(3, 1700));
            if spare < 4 {
                assert_eq!(result, Err(status::NO_SPACE), "spare {spare}");
                assert_eq!(read(&mut sys, DOC).unwrap(), old);
                assert!(read(&mut sys, "/sd/data/TMP/MEMO.TXT").is_none(), "spare {spare}: TMP is cleaned up");
            } else {
                assert_eq!(result, Ok(()), "spare {spare}");
            }
            // The user makes room and saves again.
            assert!(jobs::writable(&mut *sys, DOC), "spare {spare}");
            run(&mut sys, Job::new(jobs::Kind::Remove, OTHER, ""), &[]).unwrap();
            save(&mut sys, DOC, &text(4, 1600)).unwrap();
            assert_eq!(read(&mut sys, DOC).unwrap(), text(4, 1600));
        }
    }
}

/// Marks all but `spare` free clusters as used.
fn fill(card: &mut Card, spare: usize) {
    let b = card.sector(0);
    let wide = b[22] == 0 && b[23] == 0;
    let (width, fat) = (if wide { 4 } else { 2 }, u32::from(u16::from_le_bytes([b[14], b[15]])));
    let per = if wide { u32::from_le_bytes(b[36..40].try_into().unwrap()) } else { u32::from(u16::from_le_bytes([b[22], b[23]])) };
    let mut left = spare;
    for i in 0..per {
        let mut s = card.sector(fat + i);
        for e in s.chunks_exact_mut(width) {
            if e.iter().all(|&b| b == 0) {
                if left > 0 { left -= 1 } else { e.copy_from_slice(&[0xff, 0xff, 0xff, 0x0f][..width].iter().map(|&b| if width == 2 { 0xff } else { b }).collect::<Vec<_>>()) }
            }
        }
        for copy in 0..u32::from(b[16]) {
            card.over.insert(fat + copy * per + i, s);
        }
    }
}

/// A card that returns something else than was written: the document stays.
#[test]
fn a_card_that_loses_what_was_written() {
    let old = text(2, 1500);
    let start = prepared(FatType::Fat16, 512, 0, &old);
    let socket = Socket::insert(start);
    let mut sys = Device::on(&socket);
    let data = text(3, 1700);
    let mut job = Job::save_stream(DOC, 1700);
    let mut spoiled = false;
    let result = loop {
        if let Some(at) = job.wants() {
            job.feed(&data[at as usize..(at as usize + 512).min(1700)]);
        } else if !spoiled {
            // Any sector that now holds the first chunk loses one bit.
            let mut card = socket.card.borrow_mut();
            let hit = card.over.iter().find(|(_, s)| s[..] == data[..512]).map(|(&lba, _)| lba);
            if let Some(lba) = hit {
                card.over.get_mut(&lba).unwrap()[100] ^= 1;
                spoiled = true;
            }
        }
        match job.step(&mut *sys) {
            Progress::Running(_) => {}
            other => break other,
        }
    };
    assert!(spoiled);
    assert_eq!(result, Progress::Failed(status::CORRUPT));
    assert_eq!(read(&mut sys, DOC).unwrap(), old);
    save(&mut sys, DOC, &data).unwrap();
}
