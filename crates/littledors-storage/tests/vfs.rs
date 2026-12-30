use littledors_storage::{
    BLOCK_SIZE, BlockDevice, Error, FLASH_OFFSET, FlashBlockDevice, FlashFault, GEOMETRY,
    IMAGE_SIZE, MAX_OPEN_FILES, MountPoint, RamVolume, ReadOnlyVolume, Vfs, VfsError, VirtualFlash,
    legacy_options,
};
use littlefs_rust::{Filesystem, ImageBuilder};

fn fixture() -> Vec<u8> {
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.create_dir("/bin").unwrap();
    builder.add_inline_file("/bin/hello", b"hello").unwrap();
    builder.build().unwrap()
}

#[test]
fn loader_completes_short_reads_and_handles_eof_io_and_retirement() {
    use littledors_storage::DirEntry;
    use std::cell::Cell;

    struct Chunked<'a> {
        volume: RamVolume<'a>,
        fail: Cell<bool>,
        #[cfg(feature = "sd-streaming")]
        busy: Cell<bool>,
    }

    impl ReadOnlyVolume for Chunked<'_> {
        #[cfg(feature = "sd-streaming")]
        fn read_ready(&self) -> Result<(), VfsError> {
            if self.busy.get() {
                Err(VfsError::Busy)
            } else {
                Ok(())
            }
        }

        fn stat(&self, path: &str) -> Result<DirEntry, Error> {
            self.volume.stat(path)
        }

        fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error> {
            self.volume.read_dir(path, visit)
        }

        fn read_at(&self, path: &str, offset: usize, buffer: &mut [u8]) -> Result<usize, Error> {
            if self.fail.get() {
                return Err(Error::Io);
            }
            let length = buffer.len().min(2);
            self.volume.read_at(path, offset, &mut buffer[..length])
        }
    }

    let image = fixture();
    let volume = Chunked {
        volume: RamVolume::new(&[("app", b"abcdef")]).unwrap(),
        fail: Cell::new(false),
        #[cfg(feature = "sd-streaming")]
        busy: Cell::new(false),
    };
    let mut vfs = Vfs::new();
    vfs.mount_image(&image).unwrap();
    vfs.mount_owned_volume(3, MountPoint::Ram, &volume).unwrap();
    let file = vfs.open_with_retry("/ram/app").unwrap();
    let mut bytes = [0; 6];
    #[cfg(feature = "sd-streaming")]
    {
        let generation = vfs.mount_generation("/ram");
        volume.busy.set(true);
        assert_eq!(vfs.read(file, &mut bytes), Err(VfsError::Busy));
        assert_eq!(vfs.read_at("/ram/app", 0, &mut bytes), Err(VfsError::Busy));
        assert!(matches!(vfs.stat("/ram/app"), Err(VfsError::Busy)));
        assert_eq!(
            vfs.read_dir("/ram", |_| panic!("busy volume returned an entry")),
            Err(VfsError::Busy)
        );
        assert_eq!(bytes, [0; 6]);
        assert_eq!(vfs.file_mount_generation(file), Ok(generation));
        volume.busy.set(false);
    }
    vfs.read_exact(file, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abcdef");
    assert_eq!(vfs.read_with_retry(file, &mut [0]), Ok(0));
    assert_eq!(vfs.read_exact(file, &mut [0]), Err(Error::Io.into()));
    vfs.close(file).unwrap();

    let file = vfs.open_owned(17, "/ram/app").unwrap();
    let token = Vfs::token(file);
    volume.fail.set(true);
    assert_eq!(vfs.read_exact(file, &mut bytes), Err(Error::Io.into()));
    vfs.release_owner(17);
    let replacement = vfs.open_owned(17, "/ram/app").unwrap();
    assert_ne!(Vfs::token(replacement), token);
    assert_eq!(vfs.owned_file(17, token), Err(VfsError::InvalidHandle));
    assert_eq!(vfs.close(file), Err(VfsError::InvalidHandle));
    vfs.close(replacement).unwrap();
}

#[test]
fn detach_invalidates_only_tokens_on_that_volume() {
    let image = fixture();
    let files = [("sample", b"data".as_slice())];
    let ram = RamVolume::new(&files).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&image).unwrap();
    vfs.mount_owned_volume(3, MountPoint::Ram, &ram).unwrap();
    let generation = vfs.mount_generation("/ram");
    let root = Vfs::token(vfs.open_owned(1, "/bin/hello").unwrap());
    let stream = vfs.open_owned(2, "/ram/sample").unwrap();
    let removed = Vfs::token(stream);
    assert_eq!(vfs.file_size(stream), Ok(4));
    assert_eq!(vfs.file_mount_generation(stream), Ok(generation));
    let mut first = [0; 2];
    assert_eq!(vfs.read(stream, &mut first), Ok(2));
    assert_eq!(&first, b"da");
    assert_eq!(vfs.owned_file(1, removed), Err(VfsError::InvalidHandle));
    vfs.release_owner(3);
    assert_eq!(vfs.mount_generation("/ram"), 0);
    vfs.mount_owned_volume(3, MountPoint::Ram, &ram).unwrap();
    assert_ne!(vfs.mount_generation("/ram"), generation);
    let replacement = Vfs::token(vfs.open_owned(2, "/ram/sample").unwrap());
    assert_ne!(removed, replacement);
    assert_eq!(vfs.read(stream, &mut first), Err(VfsError::InvalidHandle));
    assert_eq!(vfs.close(stream), Err(VfsError::InvalidHandle));
    assert_eq!(
        vfs.file_mount_generation(stream),
        Err(VfsError::InvalidHandle)
    );
    assert_eq!(vfs.owned_file(2, removed), Err(VfsError::InvalidHandle));
    vfs.release_owner(2);
    assert_eq!(vfs.owned_file(2, replacement), Err(VfsError::InvalidHandle));
    let file = vfs.owned_file(1, root).unwrap();
    assert_eq!(vfs.read(file, &mut [0; 5]), Ok(5));
}

#[test]
fn mount_directory_and_file_lifecycle() {
    let image = fixture();
    let device = VirtualFlash::from_image(&image).unwrap();
    let mut vfs = Vfs::new();
    assert_eq!(vfs.open("/bin/hello"), Err(VfsError::NotMounted));
    vfs.mount_device(&device).unwrap();
    assert_eq!(vfs.mount_image(&image), Err(VfsError::AlreadyMounted));
    vfs.chdir("///bin/./").unwrap();
    assert_eq!(vfs.cwd(), "/bin");
    assert_eq!(vfs.chdir("hello"), Err(Error::NotDir.into()));
    assert_eq!(vfs.cwd(), "/bin");
    let mut names = Vec::new();
    vfs.read_dir(".", |entry| names.push(entry.name)).unwrap();
    assert_eq!(names, ["hello"]);
    assert_eq!(vfs.open("."), Err(Error::IsDir.into()));
    assert_eq!(vfs.open("hello\0"), Err(Error::InvalidPath.into()));
    assert_eq!(vfs.open(&"x".repeat(256)), Err(Error::NameTooLong.into()));
    let id = vfs.open(r"..\..\bin\hello").unwrap();
    let more: Vec<_> = (1..MAX_OPEN_FILES)
        .map(|_| vfs.open("hello").unwrap())
        .collect();
    assert_eq!(vfs.open("hello"), Err(VfsError::TooManyOpenFiles));
    assert_eq!(vfs.unmount(), Err(VfsError::Busy));
    assert_eq!(vfs.seek(id, 6), Err(Error::OutOfBounds.into()));
    vfs.seek(id, 2).unwrap();
    let mut out = [0; 4];
    assert_eq!(vfs.read(id, &mut out), Ok(3));
    assert_eq!(&out[..3], b"llo");
    assert_eq!(vfs.read(id, &mut out), Ok(0));
    for handle in more.into_iter().chain([id]) {
        vfs.close(handle).unwrap();
    }
    vfs.unmount().unwrap();
    assert_eq!(vfs.cwd(), "/");
    vfs.mount_image(&image).unwrap();
    let fresh = vfs.open("/bin/hello").unwrap();
    assert_ne!(id, fresh);
    assert_eq!(vfs.read(id, &mut out), Err(VfsError::InvalidHandle));
}

#[test]
fn read_only_flash_enforces_partition_boundaries() {
    let image = fixture();
    let capacity = FLASH_OFFSET as usize + IMAGE_SIZE;
    let reader = |address: u32, out: &mut [u8]| {
        let start = (address - FLASH_OFFSET) as usize;
        out.copy_from_slice(&image[start..start + out.len()]);
        Ok(())
    };
    assert!(matches!(
        FlashBlockDevice::legacy(capacity - 1, reader),
        Err(Error::InvalidConfig)
    ));
    let mut flash = FlashBlockDevice::legacy(capacity, reader).unwrap();
    assert_eq!(flash.erase(0), Err(Error::Unsupported));
    assert_eq!(flash.prog(0, 0, &[0]), Err(Error::Unsupported));
    assert_eq!(
        flash.read(0, BLOCK_SIZE - 1, &mut [0; 2]),
        Err(Error::OutOfBounds)
    );
    assert_eq!(
        flash.read(GEOMETRY.block_count as u32, 0, &mut [0]),
        Err(Error::OutOfBounds)
    );
    let mut vfs = Vfs::new();
    vfs.mount_device(&flash).unwrap();
    assert_eq!(vfs.stat("/bin/hello").unwrap().size, 5);
}

#[test]
fn power_cut_and_erase_failure_preserve_bytes() {
    let image = fixture();
    let mut device = VirtualFlash::from_image(&image).unwrap();
    device.arm(FlashFault::EraseFailure);
    assert_eq!(device.erase(0), Err(Error::Io));
    assert_eq!(device.bytes(), image);
    device.arm(FlashFault::PowerCut);
    assert_eq!(device.erase(0), Err(Error::Io));
    assert_eq!(device.read(0, 0, &mut [0]), Err(Error::Io));
    assert_eq!(device.prog(0, 0, &[0]), Err(Error::Io));
    assert_eq!(device.bytes(), image);
    device.power_cycle();
    assert!(Filesystem::mount_device_with_options(&device, legacy_options()).is_ok());
}

#[test]
fn torn_commit_can_be_remounted_after_power_cycle() {
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.add_inline_file("/state", b"old state").unwrap();
    let before = builder.build().unwrap();
    builder.update_inline_file("/state", b"new state").unwrap();
    let after = builder.build().unwrap();
    let first = before
        .iter()
        .zip(&after)
        .position(|(old, new)| old != new)
        .unwrap();
    let last = before
        .iter()
        .zip(&after)
        .rposition(|(old, new)| old != new)
        .unwrap();
    assert_eq!(first / BLOCK_SIZE, last / BLOCK_SIZE);

    for bytes in 0..=last - first + 1 {
        let mut flash = VirtualFlash::from_image(&before).unwrap();
        flash.arm(FlashFault::TornProgram { bytes });
        assert_eq!(
            flash.prog(
                (first / BLOCK_SIZE) as u32,
                first % BLOCK_SIZE,
                &after[first..=last]
            ),
            Err(Error::Io)
        );
        assert_eq!(flash.read(0, 0, &mut [0]), Err(Error::Io));
        flash.power_cycle();
        let mut vfs = Vfs::new();
        vfs.mount_device(&flash).unwrap();
        let handle = vfs.open("/state").unwrap();
        let mut out = [0; 9];
        assert_eq!(vfs.read(handle, &mut out), Ok(out.len()));
        assert!(&out == b"old state" || &out == b"new state");
    }
}

#[test]
fn corrupted_superblock_is_rejected_without_modification() {
    let image = fixture();
    let mut flash = VirtualFlash::from_image(&image).unwrap();
    flash.corrupt(0, &image[..2 * BLOCK_SIZE]).unwrap();
    let corrupted = flash.bytes().to_vec();
    let mut vfs = Vfs::new();
    assert!(vfs.mount_device(&flash).is_err());
    assert_eq!(flash.bytes(), corrupted);
}

#[test]
fn mutable_littlefs_writes_virtual_flash_and_survives_interruption() {
    let original = fixture();
    let flash = VirtualFlash::from_image(&original).unwrap();
    let mut filesystem =
        Filesystem::mount_device_mut_with_options(flash, legacy_options()).unwrap();
    filesystem.write_file("/bin/hello", b"updated").unwrap();
    filesystem.sync().unwrap();
    let image = filesystem.into_device();
    let mut vfs = Vfs::new();
    vfs.mount_device(&image).unwrap();
    let handle = vfs.open("/bin/hello").unwrap();
    let mut out = [0; 7];
    assert_eq!(vfs.read(handle, &mut out), Ok(7));
    assert_eq!(&out, b"updated");

    let mut flash = VirtualFlash::from_image(&original).unwrap();
    flash.arm(FlashFault::TornProgram { bytes: 3 });
    let mut filesystem =
        Filesystem::mount_device_mut_with_options(flash, legacy_options()).unwrap();
    assert!(filesystem.write_file("/bin/hello", b"updated").is_err());
    let mut interrupted = filesystem.into_device();
    interrupted.power_cycle();
    let mounted = Filesystem::mount_device_with_options(&interrupted, legacy_options()).unwrap();
    assert_eq!(mounted.read_file("/bin/hello").unwrap(), b"hello");
}
