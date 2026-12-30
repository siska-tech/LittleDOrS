//! LFS-6.1 WP-01 (ADR 0010): host re-layout between the 256 KiB and 512 KiB
//! flash layouts, and the "never misread" guarantees of the two profiles,
//! checked with the firmware's own LittleFS core mount.

use littledors_storage::lfs_core::streaming::{Error as CoreError, Geometry, ReadDevice, StreamingFs};
use littledors_storage::flash_layout::{CORE_256K, CORE_512K, FS_BLOCK_SIZE, FlashLayout};
use littledors_storage::relayout::{Report, mount, relayout};
use littledors_storage::{Config, Error, Filesystem, RamBlockDevice, legacy_options};

struct Slice<'a>(&'a [u8]);

impl ReadDevice for Slice<'_> {
    type Error = ();
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        let start = block as usize * FS_BLOCK_SIZE as usize + offset as usize;
        output.copy_from_slice(self.0.get(start..start + output.len()).ok_or(())?);
        Ok(())
    }
}

/// The firmware's mount (LITTLEFS.XSV core, cache 128) with `layout`.
fn core_mount(image: &[u8], layout: FlashLayout) -> Result<(), CoreError> {
    let geometry = Geometry {
        block_size: FS_BLOCK_SIZE,
        block_count: layout.fs_blocks,
    };
    StreamingFs::<_, 128>::mount(Slice(image), geometry).map(|_| ())
}

fn body(len: usize, seed: u32) -> Vec<u8> {
    (0..len as u32)
        .map(|i| (i.wrapping_mul(31) ^ seed) as u8)
        .collect()
}

const FILES: [(&str, usize); 6] = [
    ("/AUTOEXEC.BAT", 0),
    ("/a/hello.txt", 5),
    ("/a/b/three-k.bin", 3000),
    ("/a/b/c/twenty-k.bin", 20_000),
    ("/big.bin", 300_000),
    (
        "/a/a-long-name-that-is-still-under-the-limit-0123456789abcdef.txt",
        77,
    ),
];

/// A volume of `layout` with nested directories and assorted files.
fn volume(layout: FlashLayout, extra: Option<usize>) -> Vec<u8> {
    let config = Config {
        block_size: FS_BLOCK_SIZE as usize,
        block_count: layout.fs_blocks as usize,
    };
    let mut device = RamBlockDevice::new_erased(config).unwrap();
    Filesystem::format_device_with_options(&mut device, legacy_options()).unwrap();
    let mut fs = Filesystem::mount_device_mut_with_options(device, legacy_options()).unwrap();
    for dir in ["/a", "/a/b", "/a/b/c", "/empty"] {
        fs.create_dir(dir).unwrap();
    }
    for (index, (path, len)) in FILES.iter().enumerate() {
        fs.create_file(path, &body(*len, index as u32)).unwrap();
    }
    if let Some(len) = extra {
        fs.create_file("/huge.bin", &body(len, 99)).unwrap();
    }
    fs.sync().unwrap();
    fs.into_device().as_bytes().to_vec()
}

#[test]
fn old_volume_moves_to_the_development_layout_with_the_same_tree() {
    let old = volume(CORE_256K, None);
    let (new, report) = relayout(&old, CORE_256K, CORE_512K).unwrap();
    assert_eq!(new.len(), CORE_512K.fs_bytes() as usize);
    let bytes: usize = FILES.iter().map(|(_, len)| len).sum();
    assert_eq!(
        report,
        Report {
            directories: 4,
            files: FILES.len(),
            bytes
        }
    );
    let fs = mount(&new, CORE_512K).unwrap();
    for (index, (path, len)) in FILES.iter().enumerate() {
        assert_eq!(
            fs.read_file(path).unwrap(),
            body(*len, index as u32),
            "{path}"
        );
    }
    assert!(
        fs.read_dir("/empty")
            .unwrap()
            .iter()
            .all(|e| e.name == "." || e.name == "..")
    );
    // The product core mounts it with the new geometry only.
    core_mount(&new, CORE_512K).unwrap();
    // And back: the reverse direction works as well.
    let (again, _) = relayout(&new, CORE_512K, CORE_256K).unwrap();
    core_mount(&again, CORE_256K).unwrap();
}

#[test]
fn a_volume_of_the_other_profile_is_refused_not_reinterpreted() {
    let old = volume(CORE_256K, None);
    let (new, _) = relayout(&old, CORE_256K, CORE_512K).unwrap();
    // Same bytes, wrong geometry: the superblock's block count decides.
    let mut padded = new.clone();
    padded.resize(CORE_256K.fs_bytes() as usize, 0xff);
    assert_eq!(
        core_mount(&padded, CORE_256K),
        Err(CoreError::GeometryMismatch)
    );
    assert_eq!(
        core_mount(&old[..CORE_512K.fs_bytes() as usize], CORE_512K),
        Err(CoreError::GeometryMismatch)
    );
    assert!(mount(&padded, CORE_256K).is_err());
    assert_eq!(mount(&old, CORE_512K).err(), Some(Error::InvalidConfig));
}

#[test]
fn an_unmigrated_device_has_no_volume_at_the_new_offset() {
    // Flash offset 0x80000 of an old-layout device is block 64 of the old
    // partition: never a superblock, so the new firmware sees no volume.
    let old = volume(CORE_256K, None);
    let start = (CORE_512K.fs_offset - CORE_256K.fs_offset) as usize;
    let view = &old[start..];
    assert_eq!(view.len(), CORE_512K.fs_bytes() as usize);
    assert!(core_mount(view, CORE_512K).is_err());
    assert!(mount(view, CORE_512K).is_err());
}

#[test]
fn a_tree_that_does_not_fit_produces_no_image() {
    // 1.5 MiB of file data fits 448 blocks but not 384.
    let old = volume(CORE_256K, Some(1_400_000));
    assert!(relayout(&old, CORE_256K, CORE_512K).is_err());
}
