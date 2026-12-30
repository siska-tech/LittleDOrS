use littledors_storage::sd::SECTOR_BYTES;

pub const FAT_SECTORS: usize = 17;
pub const ROOT_LBA: usize = 1 + FAT_SECTORS;
pub const DATA_LBA: usize = ROOT_LBA + 1;
pub const SECTORS: usize = DATA_LBA + 4085;

pub fn sector(image: &mut [u8], lba: usize) -> &mut [u8] {
    &mut image[lba * SECTOR_BYTES..(lba + 1) * SECTOR_BYTES]
}

pub fn word(bytes: &mut [u8], index: usize, value: u16) {
    bytes[index..index + 2].copy_from_slice(&value.to_le_bytes());
}

pub fn dword(bytes: &mut [u8], index: usize, value: u32) {
    bytes[index..index + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn entry(dir: &mut [u8], index: usize, name: &[u8; 11], attr: u8, cluster: u16, len: u32) {
    let slot = &mut dir[index * 32..(index + 1) * 32];
    slot[..11].copy_from_slice(name);
    slot[11] = attr;
    word(slot, 26, cluster);
    dword(slot, 28, len);
}

pub fn volume() -> Vec<u8> {
    let mut image = vec![0; SECTORS * SECTOR_BYTES];
    let boot = sector(&mut image, 0);
    boot[0] = 0xeb;
    word(boot, 11, SECTOR_BYTES as u16);
    boot[13] = 1;
    word(boot, 14, 1);
    boot[16] = 1;
    word(boot, 17, 16);
    word(boot, 19, SECTORS as u16);
    boot[21] = 0xf8;
    word(boot, 22, FAT_SECTORS as u16);
    word(boot, 510, 0xaa55);

    let fat = sector(&mut image, 1);
    word(fat, 0, 0xfff8);
    word(fat, 2, 0xffff);
    word(fat, 4, 0xffff); // Subdirectory
    word(fat, 6, 5); // Noncontiguous file chain 3 -> 5
    word(fat, 10, 0xffff);

    let root = sector(&mut image, ROOT_LBA);
    entry(root, 0, b"SD LABEL   ", 8, 0, 0);
    entry(root, 1, b"DOCS       ", 0x10, 2, 0);
    entry(root, 2, b"EMPTY   TXT", 0x20, 0, 0);

    let docs = sector(&mut image, DATA_LBA);
    entry(docs, 0, b".          ", 0x10, 2, 0);
    entry(docs, 1, b"..         ", 0x10, 0, 0);
    entry(docs, 2, b"RANDOM-LFN!", 0x0f, 0, 0);
    entry(docs, 3, b"README  TXT", 0x20, 3, 515);
    sector(&mut image, DATA_LBA + 1).fill(b'a');
    sector(&mut image, DATA_LBA + 3)[..3].copy_from_slice(b"xyz");
    image
}
