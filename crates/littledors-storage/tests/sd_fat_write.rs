#![cfg(feature = "sd-fat-write")]

use std::cell::{Cell, RefCell};
use std::io::Cursor;

use fatfs::{FatType, FormatVolumeOptions, IoBase, Read, Seek, SeekFrom, Write, format_volume};
use littledors_storage::sd::fat_write::{FatError, edit};
use littledors_storage::sd::{Error, Fat, SECTOR_BYTES, SdRead, SdWrite};

struct Card {
    bytes: Vec<u8>,
    writes_left: Option<usize>,
}

struct Formatter<'a>(Cursor<&'a mut [u8]>);

impl IoBase for Formatter<'_> {
    type Error = ();
}

impl Read for Formatter<'_> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, ()> {
        std::io::Read::read(&mut self.0, out).map_err(|_| ())
    }
}

impl Write for Formatter<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, ()> {
        std::io::Write::write(&mut self.0, data).map_err(|_| ())
    }
    fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }
}

impl Seek for Formatter<'_> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, ()> {
        let position = match position {
            SeekFrom::Start(n) => std::io::SeekFrom::Start(n),
            SeekFrom::End(n) => std::io::SeekFrom::End(n),
            SeekFrom::Current(n) => std::io::SeekFrom::Current(n),
        };
        std::io::Seek::seek(&mut self.0, position).map_err(|_| ())
    }
}

impl Card {
    fn new(fat: FatType, start: usize) -> Self {
        let sectors = if fat == FatType::Fat32 { 70_000 } else { 5_000 };
        let mut bytes = vec![0; (start + sectors + 1) * SECTOR_BYTES];
        let begin = start * SECTOR_BYTES;
        let end = begin + sectors * SECTOR_BYTES;
        let mut partition = Formatter(Cursor::new(&mut bytes[begin..end]));
        format_volume(
            &mut partition,
            FormatVolumeOptions::new()
                .fat_type(fat)
                .bytes_per_cluster(SECTOR_BYTES as u32),
        )
        .unwrap();
        if start != 0 {
            bytes[450] = if fat == FatType::Fat32 { 0x0c } else { 0x06 };
            bytes[454..458].copy_from_slice(&(start as u32).to_le_bytes());
            bytes[458..462].copy_from_slice(&(sectors as u32).to_le_bytes());
            bytes[510..512].copy_from_slice(&[0x55, 0xaa]);
        }
        bytes[end..].fill(0x71);
        Self {
            bytes,
            writes_left: None,
        }
    }
}

impl SdRead for Card {
    fn sector_count(&self) -> u32 {
        (self.bytes.len() / SECTOR_BYTES) as u32
    }

    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        let start = lba as usize * SECTOR_BYTES;
        out.copy_from_slice(
            self.bytes
                .get(start..start + SECTOR_BYTES)
                .ok_or(Error::Io)?,
        );
        Ok(())
    }
}

impl SdWrite for Card {
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
        if let Some(left) = &mut self.writes_left {
            *left = left.checked_sub(1).ok_or(Error::Io)?;
        }
        let start = lba as usize * SECTOR_BYTES;
        self.bytes
            .get_mut(start..start + SECTOR_BYTES)
            .ok_or(Error::Io)?
            .copy_from_slice(data);
        Ok(())
    }

    fn sync(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

#[test]
fn updates_real_fat16_and_fat32_and_reads_back_with_existing_driver() {
    for (fat, start) in [(FatType::Fat16, 0), (FatType::Fat32, 2)] {
        let mut card = Card::new(fat, start);
        let prefix = card.bytes[..start * SECTOR_BYTES].to_vec();
        edit(&mut card, |fs| {
            let dir = fs.root_dir().create_dir("Data")?;
            let mut file = dir.create_file("Long user file.txt")?;
            file.write_all(&[7; 740])?;
            file.flush()
        })
        .unwrap();
        edit(&mut card, |fs| {
            let dir = fs.root_dir().open_dir("data")?;
            let mut file = dir.open_file("Long user file.txt")?;
            file.seek(SeekFrom::End(0))?;
            file.write_all(b"append")?;
            file.flush()?;
            drop(file);
            dir.rename("Long user file.txt", &dir, "Renamed.txt")?;
            dir.create_file("disposable")?.flush()?;
            dir.remove("disposable")
        })
        .unwrap();
        let ro = Fat::mount(&card).unwrap();
        assert_eq!(ro.stat("/data/renamed.txt").unwrap().size, 746);
        let mut appended = [0; 6];
        assert_eq!(ro.read_at("/data/renamed.txt", 740, &mut appended), Ok(6));
        assert_eq!(&appended, b"append");
        assert_eq!(ro.stat("/data/disposable"), Err(Error::NotFound));
        assert_eq!(ro.stat("/data/Long user file.txt"), Err(Error::NotFound));
        assert_eq!(&card.bytes[..prefix.len()], &prefix);
        assert_eq!(
            &card.bytes[card.bytes.len() - SECTOR_BYTES..],
            &[0x71; SECTOR_BYTES]
        );
        edit(&mut card, |fs| {
            let mut f = fs.root_dir().open_file("data/renamed.txt")?;
            let mut data = [0; 746];
            f.read_exact(&mut data)?;
            assert_eq!(&data[740..], b"append");
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn blocks_further_edits_after_a_metadata_write_is_interrupted() {
    let mut card = Card::new(FatType::Fat16, 0);
    edit(&mut card, |fs| {
        let mut file = fs.root_dir().create_file("current.xap")?;
        file.write_all(b"current payload")?;
        file.flush()
    })
    .unwrap();
    card.writes_left = Some(1); // Persist the dirty marker, fail the next sector update.
    let result = edit(&mut card, |fs| {
        let mut file = fs.root_dir().create_file("pending.xap")?;
        file.write_all(b"new payload")?;
        file.flush()
    });
    assert!(matches!(result, Err(FatError::Io(Error::Io))));
    card.writes_left = None;
    let before = card.bytes.clone();
    assert!(matches!(
        edit(&mut card, |_| panic!(
            "dirty FAT must not be exposed for writing"
        )),
        Err::<(), _>(FatError::CorruptedFileSystem)
    ));
    assert_eq!(card.bytes, before);
    let mut payload = [0; 15];
    let ro = Fat::mount(&card).unwrap();
    assert_eq!(ro.read_at("/current.xap", 0, &mut payload), Ok(15));
    assert_eq!(&payload, b"current payload");
}

#[test]
fn insufficient_space_before_staging_keeps_the_volume_writable() {
    let mut card = Card::new(FatType::Fat16, 0);
    let original = card.bytes.clone();
    let result = edit(&mut card, |fs| {
        let stats = fs.stats()?;
        let available = u64::from(stats.free_clusters()) * u64::from(stats.cluster_size());
        let requested = 3 * 1024 * 1024;
        assert!(available < requested);
        Err::<(), _>(FatError::NotEnoughSpace)
    });
    assert!(matches!(result, Err(FatError::NotEnoughSpace)));
    assert_eq!(card.bytes, original);
    assert!(edit(&mut card, |_| Ok(())).is_ok());
}

struct Socket {
    card: RefCell<Card>,
    present: Cell<bool>,
    writes: Cell<usize>,
}

impl littledors_storage::ReadOnlyVolume for Socket {
    fn media_valid(&self) -> bool {
        self.present.get()
    }

    fn stat(&self, path: &str) -> Result<littledors_storage::DirEntry, littledors_storage::Error> {
        let card = self.card.borrow();
        let volume = Fat::mount(&*card).unwrap();
        littledors_storage::ReadOnlyVolume::stat(&volume, path)
    }

    fn read_dir(
        &self,
        path: &str,
        visit: &mut dyn FnMut(littledors_storage::DirEntry),
    ) -> Result<(), littledors_storage::Error> {
        let card = self.card.borrow();
        let volume = Fat::mount(&*card).unwrap();
        littledors_storage::ReadOnlyVolume::read_dir(&volume, path, visit)
    }

    fn read_at(
        &self,
        path: &str,
        offset: usize,
        output: &mut [u8],
    ) -> Result<usize, littledors_storage::Error> {
        let card = self.card.borrow();
        let volume = Fat::mount(&*card).unwrap();
        littledors_storage::ReadOnlyVolume::read_at(&volume, path, offset, output)
    }

    fn sd_writable(&self) -> bool {
        self.present.get()
    }

    fn sd_mutate(
        &self,
        path: &str,
        operation: littledors_storage::SdMutation<'_>,
    ) -> Result<usize, littledors_storage::VfsError> {
        self.writes.set(self.writes.get() + 1);
        littledors_storage::sd::fat_write::mutate(&mut *self.card.borrow_mut(), path, operation)
    }
}

#[test]
fn vfs_worker_updates_only_the_current_sd_mount() {
    use littledors_storage::{
        GEOMETRY, MountPoint, Mutation, OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_WRITE, Vfs, VfsError,
        legacy_options,
    };
    use littlefs_rust::ImageBuilder;
    let root = ImageBuilder::new_with_options(GEOMETRY, legacy_options())
        .unwrap()
        .build()
        .unwrap();
    let socket = Socket {
        card: RefCell::new(Card::new(FatType::Fat16, 0)),
        present: Cell::new(true),
        writes: Cell::new(0),
    };
    let mut vfs = Vfs::new();
    vfs.mount_image(&root).unwrap();
    vfs.mount_owned_volume(3, MountPoint::Sd, &socket).unwrap();
    let flags = OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE;
    assert_eq!(
        vfs.submit(
            7,
            Mutation::OpenEx {
                flags,
                path: "/system"
            }
        ),
        Err(VfsError::ReadOnly)
    );
    let id = vfs
        .submit(
            7,
            Mutation::OpenEx {
                flags,
                path: "/sd/user.txt",
            },
        )
        .unwrap();
    let mut reply = [0; 8];
    assert_eq!(vfs.poll(7, id, &mut reply), Ok(None));
    assert_eq!(vfs.poll(8, id, &mut reply), Err(VfsError::Stale));
    assert_eq!(socket.writes.get(), 0);
    vfs.service_sd();
    assert_eq!(vfs.poll(7, id, &mut reply), Ok(Some(8)));
    let token = u64::from_le_bytes(reply);
    let id = vfs
        .submit(
            7,
            Mutation::Write {
                token,
                data: b"persist",
            },
        )
        .unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(7, id, &mut reply), Ok(Some(7)));
    let file = vfs.owned_file(7, token).unwrap();
    vfs.close(file).unwrap();
    let id = vfs
        .submit(
            7,
            Mutation::RenameNoReplace {
                old: "/sd/user.txt",
                new: "/sd/new.txt",
            },
        )
        .unwrap();
    socket.present.set(false);
    vfs.refresh_media();
    socket.present.set(true);
    vfs.mount_owned_volume(3, MountPoint::Sd, &socket).unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(7, id, &mut reply), Err(VfsError::Stale));
    assert_eq!(socket.writes.get(), 2);
    let file = vfs.open("/sd/user.txt").unwrap();
    assert_eq!(vfs.read(file, &mut reply), Ok(7));
    assert_eq!(&reply[..7], b"persist");

    // An open reader pins its content version, even for same-length updates
    // by a different owner (the USBFILE VFS write path).
    let update = Mutation::OpenEx {
        flags: OPEN_WRITE,
        path: "/sd/user.txt",
    };
    let id = vfs.submit(8, update).unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(8, id, &mut reply), Err(VfsError::Busy));
    assert_eq!(socket.writes.get(), 2);

    let old_token = Vfs::token(file);
    vfs.close(file).unwrap();
    let id = vfs.submit(8, update).unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(8, id, &mut reply), Ok(Some(8)));
    let token = u64::from_le_bytes(reply);
    assert!(vfs.owned_file(0, old_token).is_err());
    let id = vfs
        .submit(
            8,
            Mutation::Write {
                token,
                data: b"updated",
            },
        )
        .unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(8, id, &mut reply), Ok(Some(7)));
    let writer = vfs.owned_file(8, token).unwrap();
    assert_eq!(vfs.file_size(writer), Ok(7));
    vfs.close(writer).unwrap();
    let id = vfs
        .submit(
            7,
            Mutation::OpenEx {
                flags: OPEN_WRITE,
                path: "/sd/user.txt",
            },
        )
        .unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(7, id, &mut reply), Ok(Some(8)));
    let token = u64::from_le_bytes(reply);
    let file = vfs.owned_file(7, token).unwrap();
    let end = vfs.file_size(file).unwrap();
    vfs.seek(file, end).unwrap();
    let id = vfs
        .submit(7, Mutation::Write { token, data: b"!" })
        .unwrap();
    vfs.service_sd();
    assert_eq!(vfs.poll(7, id, &mut reply), Ok(Some(1)));
    vfs.close(file).unwrap();
    let file = vfs.open("/sd/user.txt").unwrap();
    assert_eq!(vfs.read(file, &mut reply), Ok(8));
    assert_eq!(&reply, b"updated!");
}

/// The SD IME keeps /sd/ime.clp open. A document is saved meanwhile, and the
/// open file reads the same bytes; what could be the open file stays refused.
#[test]
fn a_document_is_saved_while_a_file_in_the_root_is_open_for_reading() {
    use littledors_storage::{
        GEOMETRY, MountPoint, Mutation as M, OPEN_CREATE, OPEN_WRITE, Vfs, VfsError, legacy_options,
    };
    use littlefs_rust::ImageBuilder;
    let root = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap().build().unwrap();
    for fat in [FatType::Fat16, FatType::Fat32] {
        let mut card = Card::new(fat, 0);
        let dictionary: Vec<u8> = (0..40_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        edit(&mut card, |fs| {
            fs.root_dir().create_file("ime.clp")?.write_all(&dictionary)?;
            fs.root_dir().create_dir("songs")?.create_file("a.txt")?.write_all(b"song")
        })
        .unwrap();
        let socket = Socket { card: RefCell::new(card), present: Cell::new(true), writes: Cell::new(0) };
        let mut vfs = Vfs::new();
        vfs.mount_image(&root).unwrap();
        vfs.mount_owned_volume(3, MountPoint::Sd, &socket).unwrap();
        let open = vfs.open("/sd/ime.clp").unwrap();
        let mut reply = [0; 8];
        let mut run = |vfs: &mut Vfs<'_>, m: M<'_>| {
            let id = vfs.submit(7, m)?;
            vfs.service_sd();
            vfs.poll(7, id, &mut reply).map(|n| (n, u64::from_le_bytes(reply)))
        };
        let mut read = 0;
        let mut check = |vfs: &mut Vfs<'_>| {
            let mut part = [0; 700];
            let n = vfs.read(open, &mut part).unwrap();
            assert_eq!(part[..n], dictionary[read..read + n]);
            read += n;
        };
        check(&mut vfs);
        run(&mut vfs, M::Mkdir { path: "/sd/DATA" }).unwrap();
        run(&mut vfs, M::Mkdir { path: "/sd/data/TMP" }).unwrap();
        for text in [&b"one"[..], b"two"] {
            let (_, token) = run(&mut vfs, M::OpenEx { flags: OPEN_WRITE | OPEN_CREATE, path: "/sd/data/TMP/N.TXT" }).unwrap();
            check(&mut vfs);
            run(&mut vfs, M::Write { token, data: text }).unwrap();
            // A document being written blocks every other change, as before.
            assert_eq!(run(&mut vfs, M::Mkdir { path: "/sd/data/X" }), Err(VfsError::Busy));
            let file = vfs.owned_file(7, token).unwrap();
            vfs.close(file).unwrap();
            let _ = run(&mut vfs, M::Remove { path: "/sd/data/N.TXT" });
            run(&mut vfs, M::RenameNoReplace { old: "/sd/data/TMP/N.TXT", new: "/sd/data/N.TXT" }).unwrap();
            check(&mut vfs);
        }
        // Anything that could be the open file, or move it, is refused.
        for m in [
            M::Remove { path: "/sd/IME.CLP" },
            M::Remove { path: "/sd/data" },
            M::OpenEx { flags: OPEN_WRITE, path: "/sd/IME~1.CLP" },
            M::RenameNoReplace { old: "/sd/data/N.TXT", new: "/sd/n.txt" },
            M::RenameNoReplace { old: "/sd/ime.clp", new: "/sd/data/i.clp" },
            M::Mkdir { path: "/sd/other" },
        ] {
            assert_eq!(run(&mut vfs, m), Err(VfsError::Busy));
        }
        check(&mut vfs);
        // A file open in a folder keeps the whole card as it is.
        let song = vfs.open("/sd/songs/a.txt").unwrap();
        assert_eq!(run(&mut vfs, M::Remove { path: "/sd/data/N.TXT" }), Err(VfsError::Busy));
        vfs.close(song).unwrap();
        vfs.close(open).unwrap();
        let file = vfs.open("/sd/data/N.TXT").unwrap();
        let mut text = [0; 8];
        assert_eq!(vfs.read(file, &mut text), Ok(3));
        assert_eq!(&text[..3], b"two");
    }
}

#[test]
fn full_fat_rejects_actual_cluster_allocation_without_overwriting_old_version() {
    use littledors_storage::sd::fat_write::mutate;
    use littledors_storage::{SdMutation, VfsError};

    let mut card = Card::new(FatType::Fat16, 0);
    edit(&mut card, |fs| {
        let root = fs.root_dir();
        root.create_file("old.ldp")?.write_all(b"old version")?;
        root.create_file("stage.tmp")?.flush()
    })
    .unwrap();

    // Reserve all free entries in both FAT copies without filling their
    // data clusters. An actual WriteAt must ask the allocator for a cluster.
    let reserved = usize::from(u16::from_le_bytes(card.bytes[14..16].try_into().unwrap()));
    let fat_count = usize::from(card.bytes[16]);
    let sectors_per_fat = usize::from(u16::from_le_bytes(card.bytes[22..24].try_into().unwrap()));
    for copy in 0..fat_count {
        let first = (reserved + copy * sectors_per_fat) * SECTOR_BYTES;
        for entry in card.bytes[first..first + sectors_per_fat * SECTOR_BYTES].chunks_exact_mut(2) {
            if entry == [0, 0] {
                entry.fill(0xff);
            }
        }
    }

    assert_eq!(
        mutate(
            &mut card,
            "/stage.tmp",
            SdMutation::WriteAt {
                offset: 0,
                bytes: b"new"
            }
        ),
        Err(VfsError::Filesystem(littledors_storage::Error::NoSpace))
    );
    let volume = Fat::mount(&card).unwrap();
    let mut bytes = [0; 11];
    assert_eq!(volume.read_at("/old.ldp", 0, &mut bytes), Ok(11));
    assert_eq!(&bytes, b"old version");
    assert_eq!(volume.stat("/new.ldp"), Err(Error::NotFound));
    // Nothing was written: the volume is still clean and takes other changes.
    mutate(&mut card, "/stage.tmp", SdMutation::Remove).unwrap();
}

#[test]
fn interrupted_cross_directory_publication_preserves_independent_old_version() {
    use littledors_storage::sd::fat_write::mutate;
    use littledors_storage::{SdMutation, VfsError};

    let mut original = Card::new(FatType::Fat16, 0);
    edit(&mut original, |fs| {
        let root = fs.root_dir();
        let stage = root.create_dir("stage")?;
        let data = root.create_dir("data")?;
        data.create_file("old.ldp")?.write_all(b"old version")?;
        stage.create_file("T00001.TMP")?.write_all(b"new version")
    })
    .unwrap();

    let publish = |card: &mut Card| {
        mutate(
            card,
            "/stage/T00001.TMP",
            SdMutation::RenameNoReplace("/data/new.ldp"),
        )
    };
    let mut failures = 0;
    let mut dirty_failures = 0;
    let mut success = false;
    for boundary in 0..32 {
        let mut card = Card {
            bytes: original.bytes.clone(),
            writes_left: Some(boundary),
        };
        let result = publish(&mut card);
        // Restart from the bytes that reached the device before the cut.
        card.writes_left = None;
        let volume = Fat::mount(&card).unwrap();
        let mut bytes = [0; 11];
        assert_eq!(volume.read_at("/data/old.ldp", 0, &mut bytes), Ok(11));
        assert_eq!(&bytes, b"old version");
        match result {
            Err(VfsError::Filesystem(littledors_storage::Error::Io)) => {
                failures += 1;
                if card.bytes[0x25] & 1 != 0 {
                    dirty_failures += 1;
                    assert!(matches!(
                        edit(&mut card, |_| Ok(())),
                        Err(FatError::CorruptedFileSystem)
                    ));
                } else {
                    assert_eq!(card.bytes, original.bytes, "cut before the dirty marker");
                }
            }
            Ok(0) => {
                assert_eq!(volume.read_at("/data/new.ldp", 0, &mut bytes), Ok(11));
                assert_eq!(&bytes, b"new version");
                assert_eq!(volume.stat("/stage/T00001.TMP"), Err(Error::NotFound));
                success = true;
                break;
            }
            other => panic!("unexpected result at write boundary {boundary}: {other:?}"),
        }
    }
    assert!(success && failures > 1 && dirty_failures > 0);
}
