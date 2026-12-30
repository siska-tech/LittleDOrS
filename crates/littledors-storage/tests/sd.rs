use littledors_storage::sd::{Error, Fat, Fat16, SECTOR_BYTES, SdRead, VirtualSd};
use littledors_storage::{GEOMETRY, MountPoint, RamVolume, Vfs, VfsError, legacy_options};
use littlefs_rust::ImageBuilder;

#[path = "support/fat16.rs"]
mod fat16;
use fat16::*;

fn long_entry(dir: &mut [u8], index: usize, ordinal: u8, short: &[u8; 11], units: &[u16]) {
    let slot = &mut dir[index * 32..(index + 1) * 32];
    slot[0] = ordinal;
    slot[11] = 0x0f;
    slot[13] = short
        .iter()
        .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte));
    let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for (i, offset) in offsets.into_iter().enumerate() {
        word(
            slot,
            offset,
            match units.get(i) {
                Some(&unit) => unit,
                None if i == units.len() => 0,
                None => 0xffff,
            },
        );
    }
}

#[test]
fn lists_short_names_and_reads_a_noncontiguous_file() {
    let image = volume();
    let device = VirtualSd::new(&image).unwrap();
    let fs = Fat16::mount(&device).unwrap();
    let mut names = Vec::new();
    fs.read_dir("/", |entry| {
        names.push(entry.name(&mut [0; 12]).to_owned());
    })
    .unwrap();
    assert_eq!(names, ["DOCS", "EMPTY.TXT"]);
    fs.read_dir("/docs", |entry| {
        names.push(entry.name(&mut [0; 12]).to_owned());
    })
    .unwrap();
    assert_eq!(names[2..], ["README.TXT"]);
    let mut out = [0; 10];
    assert_eq!(fs.read_at(r"\docs\Readme.Txt", 509, &mut out), Ok(6));
    assert_eq!(&out[..6], b"aaaxyz");
    assert_eq!(fs.read_at("/empty.txt", 1, &mut out), Ok(0));
    assert_eq!(fs.read_at("/docs", 0, &mut out), Err(Error::IsDirectory));
    assert_eq!(
        fs.read_at("/empty.txt/empty.txt", 0, &mut out),
        Err(Error::NotDirectory)
    );
    assert_eq!(
        fs.read_at("/missing.txt", 0, &mut out),
        Err(Error::NotFound)
    );
}

#[test]
fn reads_long_names_across_clusters_and_uses_the_short_alias_on_corruption() {
    const SHORT: &[u8; 11] = b"REPORT~1TXT";
    // The surrogate pair starts in the first logical slot and ends in the second.
    let name = "Annual Rés  📑 2026.txt";
    let path = format!("/docs/{name}");
    let units: Vec<_> = name.encode_utf16().collect();
    assert!((0xd800..=0xdbff).contains(&units[12]));
    let mut image = volume();
    word(sector(&mut image, 1), 4, 6);
    word(sector(&mut image, 1), 12, 0xffff);
    let docs = sector(&mut image, DATA_LBA);
    docs[2 * 32..15 * 32].fill(0xe5);
    long_entry(docs, 15, 0x42, SHORT, &units[13..]);
    let continuation = sector(&mut image, DATA_LBA + 4);
    long_entry(continuation, 0, 1, SHORT, &units[..13]);
    entry(continuation, 1, SHORT, 0x20, 3, 515);

    let device = VirtualSd::new(&image).unwrap();
    let fs = Fat::mount(&device).unwrap();
    assert_eq!(fs.stat(&path.to_lowercase()).unwrap().size, 515);
    let mut bytes = [0; 3];
    assert_eq!(fs.read_at(&path, 512, &mut bytes), Ok(3));
    assert_eq!(&bytes, b"xyz");
    let mut names = Vec::new();
    fs.read_dir_named("/docs", |entry, long| {
        names.push((entry.name(&mut [0; 12]).to_owned(), long.map(str::to_owned)));
    })
    .unwrap();
    assert_eq!(names, [(String::from("REPORT~1.TXT"), Some(name.into()))]);

    for (offset, replacement) in [(0, 0xe5), (0, 2), (12, 1), (13, 0), (26, 1)] {
        let raw = &mut sector(&mut image, DATA_LBA + 4)[offset];
        let original = *raw;
        assert_ne!(original, replacement);
        *raw = replacement;
        let dev = VirtualSd::new(&image).unwrap();
        let fat = Fat::mount(&dev).unwrap();
        assert_eq!(fat.stat(&path), Err(Error::NotFound));
        assert_eq!(fat.stat("/docs/report~1.txt").unwrap().size, 515);
        sector(&mut image, DATA_LBA + 4)[offset] = original;
    }
}

#[test]
fn mounts_an_mbr_partition_and_rejects_partition_overrun() {
    let mut image = vec![0; 4 * SECTOR_BYTES];
    image.extend(volume());
    let boot = sector(&mut image, 0);
    boot[446 + 4] = 0x0e;
    dword(boot, 446 + 8, 4);
    dword(boot, 446 + 12, SECTORS as u32);
    word(boot, 510, 0xaa55);
    let device = VirtualSd::new(&image).unwrap();
    let fs = Fat16::mount(&device).unwrap();
    assert_eq!(fs.stat("/docs/readme.txt").unwrap().size, 515);

    dword(sector(&mut image, 0), 446 + 12, SECTORS as u32 + 1);
    let device = VirtualSd::new(&image).unwrap();
    assert!(matches!(Fat16::mount(&device), Err(Error::Corrupt)));
    assert!(matches!(
        VirtualSd::new(&image[..image.len() - 1]),
        Err(Error::Corrupt)
    ));
}

#[test]
fn rejects_short_bad_and_cyclic_fat_chains() {
    for next in [0, 3, 0xfff7, 0xffff] {
        let mut image = volume();
        word(sector(&mut image, 1), 6, next);
        let device = VirtualSd::new(&image).unwrap();
        let fs = Fat16::mount(&device).unwrap();
        assert_eq!(
            fs.read_at("/docs/readme.txt", 0, &mut [0]),
            Err(Error::Corrupt)
        );
    }
}

#[test]
fn propagates_sector_failures_from_the_sd_device() {
    struct Removed<'a>(VirtualSd<'a>);

    impl SdRead for Removed<'_> {
        fn sector_count(&self) -> u32 {
            self.0.sector_count()
        }

        fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
            if lba == DATA_LBA as u32 + 3 {
                return Err(Error::Io);
            }
            self.0.read_sector(lba, out)
        }
    }

    let image = volume();
    let failed = Removed(VirtualSd::new(&image).unwrap());
    let fs = Fat16::mount(&failed).unwrap();
    assert_eq!(
        fs.read_at("/docs/readme.txt", 512, &mut [0; 3]),
        Err(Error::Io)
    );
}

const FAT32_SECTORS: usize = 513;
const FAT32_DATA: usize = 1 + 2 * FAT32_SECTORS;
const FAT32_LENGTH: usize = FAT32_DATA + 65_536;

fn fat32_image() -> Vec<u8> {
    let mut image = vec![0; FAT32_LENGTH * SECTOR_BYTES];
    let boot = sector(&mut image, 0);
    boot[0] = 0xeb;
    word(boot, 11, 512);
    boot[13] = 1;
    word(boot, 14, 1);
    boot[16] = 2;
    dword(boot, 32, FAT32_LENGTH as u32);
    dword(boot, 36, FAT32_SECTORS as u32);
    word(boot, 40, 0x81); // Only the second FAT is active.
    dword(boot, 44, 2);
    word(boot, 510, 0xaa55);
    let active = 1 + FAT32_SECTORS;
    dword(sector(&mut image, active), 8, 0xafff_ffff);
    dword(sector(&mut image, active + 512), 0, 5);
    dword(sector(&mut image, active), 20, 0xffff_fff8);
    let root = sector(&mut image, FAT32_DATA);
    entry(root, 0, b"REPORT  TXT", 0x20, 0, 515);
    word(root, 20, 1); // The start cluster uses the high word (0x10000).
    sector(&mut image, FAT32_DATA + 65534).fill(b'a');
    sector(&mut image, FAT32_DATA + 3)[..3].copy_from_slice(b"end");
    image
}

#[test]
fn reads_fat32_from_an_mbr_using_active_fat_and_high_cluster_bits() {
    let mut image = vec![0; SECTOR_BYTES];
    image.extend(fat32_image());
    let mbr = sector(&mut image, 0);
    mbr[450] = 0x0c;
    dword(mbr, 454, 1);
    dword(mbr, 458, FAT32_LENGTH as u32);
    word(mbr, 510, 0xaa55);
    let sd = VirtualSd::new(&image).unwrap();
    let fat = Fat::mount(&sd).unwrap();
    assert!(fat.is_fat32());
    assert!(matches!(Fat16::mount(&sd), Err(Error::Unsupported)));
    let mut bytes = [0; 6];
    assert_eq!(fat.read_at("/report.txt", 509, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"aaaend");

    dword(sector(&mut image, 1), 36, u32::MAX);
    assert!(matches!(
        Fat::mount(&VirtualSd::new(&image).unwrap()),
        Err(Error::Corrupt)
    ));
}

#[test]
fn mounts_fat_ramfs_and_littlefs_with_a_shared_handle_table() {
    let mut image = fat32_image();
    let report_name = "Monthly Résumé";
    let report_units: Vec<_> = report_name.encode_utf16().collect();
    let root = sector(&mut image, FAT32_DATA);
    root.copy_within(..32, 64);
    root[..64].fill(0);
    long_entry(root, 0, 0x42, b"REPORT  TXT", &report_units[13..]);
    long_entry(root, 1, 1, b"REPORT  TXT", &report_units[..13]);
    let sd = VirtualSd::new(&image).unwrap();
    let fat = Fat::mount(&sd).unwrap();
    let ram = RamVolume::new(&[("log", b"ram")]).unwrap();
    let mut builder = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    builder.add_inline_file("/sdata", b"flash").unwrap();
    let flash = builder.build().unwrap();

    let mut vfs = Vfs::new();
    vfs.mount_image(&flash).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    vfs.mount_volume(MountPoint::Ram, &ram).unwrap();
    assert_eq!(vfs.unmount(), Err(VfsError::Busy));
    let mut names = Vec::new();
    vfs.read_dir("/", |entry| names.push(entry.name)).unwrap();
    assert_eq!(names, ["sdata", "sd", "ram"]);
    assert_eq!(vfs.stat("/sd").unwrap().name, "sd");

    vfs.chdir("/sd").unwrap();
    let mut names = Vec::new();
    vfs.read_dir(".", |entry| names.push(entry.name)).unwrap();
    assert_eq!(names, [report_name]);
    assert_eq!(vfs.stat("report.txt").unwrap().name, report_name);
    assert_eq!(vfs.stat("monthly résumé").unwrap().name, report_name);
    let long_handle = vfs.open(report_name).unwrap();
    let mut first = [0; 1];
    assert_eq!(vfs.read(long_handle, &mut first), Ok(1));
    assert_eq!(&first, b"a");
    vfs.close(long_handle).unwrap();
    let fat_file = vfs.open("report.txt").unwrap();
    let mut bytes = [0; 5];
    vfs.seek(fat_file, 512).unwrap();
    assert_eq!(vfs.read(fat_file, &mut bytes), Ok(3));
    assert_eq!(&bytes[..3], b"end");
    assert_eq!(vfs.unmount_volume(MountPoint::Sd), Err(VfsError::Busy));
    vfs.chdir("..").unwrap();
    assert_eq!(vfs.unmount_volume(MountPoint::Sd), Err(VfsError::Busy));
    vfs.close(fat_file).unwrap();
    vfs.unmount_volume(MountPoint::Sd).unwrap();
    assert_eq!(vfs.read(fat_file, &mut bytes), Err(VfsError::InvalidHandle));

    let ram_file = vfs.open("/ram/log").unwrap();
    let flash_file = vfs.open("/sdata").unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    vfs.chdir("/sd").unwrap();
    let removed = vfs.open("report.txt").unwrap();
    vfs.detach_volume(MountPoint::Sd).unwrap();
    assert_eq!(vfs.cwd(), "/");
    assert_eq!(vfs.detach_volume(MountPoint::Sd), Err(VfsError::NotMounted));
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    let reinserted = vfs.open("/sd/report.txt").unwrap();
    assert_eq!(vfs.read(removed, &mut bytes), Err(VfsError::InvalidHandle));
    assert_eq!(vfs.read(reinserted, &mut bytes), Ok(5));
    assert_eq!(vfs.read(ram_file, &mut bytes), Ok(3));
    assert_eq!(&bytes[..3], b"ram");
    assert_eq!(vfs.read(flash_file, &mut bytes), Ok(5));
    assert_eq!(&bytes, b"flash");
}
