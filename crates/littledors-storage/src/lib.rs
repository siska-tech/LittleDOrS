//! LittleDOS LittleFS images, read-only on target and writable in a host NOR model.

#![no_std]
#![forbid(unsafe_code)]

mod block;
// Boards and VFS must share one Core and Embassy type set.
#[cfg(not(feature = "littlefs-rc2"))]
pub use {littlecore_littlefs_core as lfs_core, littlecore_littlefs_embassy as lfs_embassy};
#[cfg(feature = "littlefs-rc2")]
pub use {littlefs_core_rc2 as lfs_core, littlefs_embassy_rc2 as lfs_embassy};

pub mod littlefs;
pub mod ownership;
pub mod immutable;
pub mod sd;
mod vfs;
// LFS-6.1 WP-01: host-only re-layout between flash layout profiles (ADR 0010).
#[cfg(not(target_os = "none"))]
pub mod relayout;
#[cfg(not(target_os = "none"))]
mod writable;
extern crate alloc;
// Links the host critical-section implementation (see Cargo.toml).
#[cfg(not(target_os = "none"))]
use critical_section as _;
#[cfg(not(target_os = "none"))]
pub use writable::{FreeSpace, WritableVolume};

pub use block::{FlashBlockDevice, FlashFault, FlashStats, VirtualFlash};
pub use littlefs::Mode;
use littlefs_rust::FilesystemOptions;
pub use littlefs_rust::{BlockDevice, Config, DirEntry, MemoryBlockDevice as RamBlockDevice};
pub use littlefs_rust::{Error, FileType, Filesystem};
pub use vfs::is_user_data;
pub use vfs::{
    FileId, MAX_OPEN_FILES, MAX_PATH_BYTES, MountPoint, Mutation, OPEN_CREATE, OPEN_EXCLUSIVE,
    OPEN_READ, OPEN_TRUNCATE, OPEN_WRITE, RamVolume, ReadCursor, ReadOnlyVolume, RootService, Vfs,
    VfsError,
};
#[cfg(feature = "sd-fat-write")]
pub use vfs::SdMutation;
#[cfg(feature = "sd-streaming")]
pub use vfs::sd_read;

pub mod flash_layout;
use flash_layout::{CORE_256K, CORE_512K, FlashLayout, WIRELESS_2M_EXP};

/// LFS-6.1 WP-01: the flash layout this build uses (ADR 0010). The
/// `flash-layout-512k` feature selects the development profile;
/// `flash-layout-wireless-2m` selects the Phase 11 experimental 2 MiB Pico W
/// WIRELESS layout; without either, the build keeps the 256 KiB compatibility layout.
pub const LAYOUT: FlashLayout = if cfg!(feature = "flash-layout-512k") {
    CORE_512K
} else if cfg!(feature = "flash-layout-wireless-2m") {
    WIRELESS_2M_EXP
} else {
    CORE_256K
};

pub const BLOCK_SIZE: usize = 4096;
pub const BLOCK_COUNT: usize = LAYOUT.fs_blocks as usize;
pub const IMAGE_SIZE: usize = BLOCK_COUNT * BLOCK_SIZE;
/// Flash offset of this build's LittleFS partition.
pub const FLASH_OFFSET: u32 = LAYOUT.fs_offset;
const _: () = assert!(BLOCK_SIZE == flash_layout::FS_BLOCK_SIZE as usize);

const BACKUP_HEADER_SIZE: usize = 64;
const BACKUP_TRAILER_SIZE: usize = 4;
/// The LittleDOS / LFS-6 partition offset (the 256 KiB layout). A 512 KiB
/// build uses it only to detect an unmigrated old volume.
pub const LEGACY_FLASH_OFFSET: u32 = CORE_256K.fs_offset;

/// How many bytes at the start of a metadata block [`has_superblock_magic`]
/// examines.
pub const SUPERBLOCK_PROBE_BYTES: usize = 32;

/// Whether the start of a LittleFS metadata block holds the superblock name
/// `littlefs`. The name follows the revision count and the SUPERBLOCK tag,
/// so it lies at byte 8. LittleFS C v2.11.3 `lfs_format` (the oracle) puts it
/// there. Images whose first commit starts with a CREATE tag (the
/// LittleDOʳS image builder, `target/foundation/*.img`) have it at byte 12.
/// Both forms are on devices (LFS-7.1), so the first
/// [`SUPERBLOCK_PROBE_BYTES`] bytes are searched. A false positive only
/// makes a guard refuse writes.
pub fn has_superblock_magic(head: &[u8]) -> bool {
    head[..head.len().min(SUPERBLOCK_PROBE_BYTES)]
        .windows(8)
        .any(|window| window == b"littlefs")
}

pub const GEOMETRY: Config = Config {
    block_size: BLOCK_SIZE,
    block_count: BLOCK_COUNT,
};

pub fn legacy_options() -> FilesystemOptions {
    FilesystemOptions {
        read_size: 1,
        prog_size: 256,
        cache_size: 256,
        lookahead_size: 32,
        block_cycles: Some(500),
        ..FilesystemOptions::default()
    }
}

/// Borrows exactly one legacy partition. Flash dumps and backup containers must
/// be validated and stripped of their enclosing data before calling this.
pub fn mount_legacy_image(image: &[u8]) -> Result<Filesystem<'_>, Error> {
    if image.len() != IMAGE_SIZE {
        return Err(Error::InvalidConfig);
    }

    let filesystem = Filesystem::mount_with_options(image, GEOMETRY, legacy_options())?;
    if filesystem.info().block_count as usize != BLOCK_COUNT {
        return Err(Error::InvalidConfig);
    }

    Ok(filesystem)
}

/// Validates a LittleDOS K65BK1 v1 backup and borrows its raw partition.
pub fn backup_payload(backup: &[u8]) -> Result<&[u8], Error> {
    if backup.len() != BACKUP_HEADER_SIZE + IMAGE_SIZE + BACKUP_TRAILER_SIZE {
        return Err(Error::InvalidConfig);
    }

    let (header, body) = backup.split_at(BACKUP_HEADER_SIZE);
    if &header[..8] != b"K65BK1\x01\x00"
        || le_word(&header[8..12]) != BLOCK_COUNT as u32
        || le_word(&header[12..16]) != BLOCK_SIZE as u32
        // A backup names its layout: one taken under the other profile
        // (offset and block count) is refused, never reinterpreted.
        || le_word(&header[16..20]) != FLASH_OFFSET
        || le_word(&header[20..24]) != IMAGE_SIZE as u32
        || header[32..].iter().any(|&byte| byte != 0)
    {
        return Err(Error::InvalidConfig);
    }

    let (payload, trailer) = body.split_at(IMAGE_SIZE);
    let checksum = le_word(&header[24..28]);
    if le_word(trailer) != checksum || crc32(payload) != checksum {
        return Err(Error::Corrupt);
    }

    Ok(payload)
}

fn le_word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().expect("four-byte backup field"))
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let polynomial = 0xedb8_8320 & 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ polynomial;
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    #[test]
    fn crc32_check_vector() {
        assert_eq!(super::crc32(b"123456789"), 0xcbf4_3926);
    }
}
