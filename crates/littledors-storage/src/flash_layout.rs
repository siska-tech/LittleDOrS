// LFS-6.1 WP-01 (ADR 0010): the one definition of the boot-flash layout.
//
// This file holds constants only and has no `use`, so the board build
// scripts `include!` it and generate the linker FLASH region from the same
// numbers the firmware uses for the LittleFS partition. Plain `//` comments:
// an inner doc comment would not be valid at an `include!` site.
//
// Flash offsets (the XIP address is 0x1000_0000 + offset):
//
//   0 .. core_bytes            Core image (RP2040: boot2 + firmware;
//                              RP2350: IMAGE_DEF + firmware)
//   fs_offset .. PARTITION_END LittleFS partition (fs_blocks x 4 KiB)
//   PARTITION_END ..           XIP module extents (Pico 2, 4 MiB part)
//
// The partition always ends at 2 MiB, so the two profiles never place a
// block at the same flash offset *and* the same block number, and a volume
// formatted for one profile has the other profile's block count in its
// superblock (448 vs 384): the core refuses it (GeometryMismatch).

/// Boot flash XIP base.
pub const XIP_BASE: u32 = 0x1000_0000;
// CS0 capacity of supported physical boards. Compatibility kits use the
// actual module fitted to the carrier (PicoCalc and KAGURA-HD Host).
pub const PICO_FLASH_BYTES: u32 = 2 * 1024 * 1024;
pub const PICO_W_FLASH_BYTES: u32 = 2 * 1024 * 1024;
pub const XIAO_RP2040_FLASH_BYTES: u32 = 2 * 1024 * 1024;
pub const PICO2_FLASH_BYTES: u32 = 4 * 1024 * 1024;
pub const PICO2_W_FLASH_BYTES: u32 = 4 * 1024 * 1024;

/// End of the LittleFS partition (flash offset). XIP module extents start
/// here on boards with more than 2 MiB.
pub const PARTITION_END: u32 = 0x20_0000;
/// LittleFS block (= NOR sector) size.
pub const FS_BLOCK_SIZE: u32 = 4096;
/// RP2040 second-stage bootloader at the start of the Core region.
pub const BOOT2_BYTES: u32 = 256;

/// One Core/LittleFS split of the boot flash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlashLayout {
    /// Profile name (build feature and status output).
    pub name: &'static str,
    /// Bytes reserved for the Core image, from flash offset 0.
    pub core_bytes: u32,
    /// Flash offset of LittleFS block 0.
    pub fs_offset: u32,
    /// LittleFS block count.
    pub fs_blocks: u32,
}

impl FlashLayout {
    /// LittleFS partition bytes.
    pub const fn fs_bytes(&self) -> u32 {
        self.fs_blocks * FS_BLOCK_SIZE
    }

    /// Core region directly below a sector-aligned partition that ends at
    /// [`PARTITION_END`].
    pub const fn is_consistent(&self) -> bool {
        self.fs_offset == self.core_bytes
            && self.fs_offset.is_multiple_of(FS_BLOCK_SIZE)
            && self.fs_offset + self.fs_bytes() == PARTITION_END
    }
}

/// Compatibility / flash-saving profile: the LittleDOS and LFS-6 layout.
/// Existing volumes, kits and backups use it.
pub const CORE_256K: FlashLayout = FlashLayout {
    name: "core-256k",
    core_bytes: 0x4_0000,
    fs_offset: 0x4_0000,
    fs_blocks: 448,
};

/// Development profile (LFS-6.1): 512 KiB for the Core image. Its volume
/// is a different volume (384 blocks); nothing migrates automatically.
pub const CORE_512K: FlashLayout = FlashLayout {
    name: "core-512k",
    core_bytes: 0x8_0000,
    fs_offset: 0x8_0000,
    fs_blocks: 384,
};

const _: () = assert!(CORE_256K.is_consistent() && CORE_512K.is_consistent());

/// Experimental 2 MiB Pico W `WIRELESS` flash layout (Phase 11 M1.5, opt-in design study).
///
/// Never active in default product builds (`CORE_256K` remains the default):
///   0x00_0000 .. 0x04_0000  Core image (256 KiB)
///   0x04_0000 .. 0x18_0000  LittleFS partition (320 x 4 KiB = 1,280 KiB)
///   0x18_0000 .. 0x18_4000  A/B Wireless metadata + staging (16 KiB)
///   0x18_4000 .. 0x1C_0000  XIP extent slots (3 x 64 KiB + 48 KiB update reserve = 240 KiB)
///   0x1C_0000 .. 0x20_0000  LDW1 wireless firmware bundle region (256 KiB = 64 sectors)
pub const WIRELESS_META_OFFSET: u32 = 0x18_0000;
pub const WIRELESS_META_BYTES: u32 = 0x00_4000;
pub const WIRELESS_XIP_OFFSET: u32 = 0x18_4000;
pub const WIRELESS_XIP_BYTES: u32 = 0x03_C000;
pub const WIRELESS_FW_OFFSET: u32 = 0x1C_0000;
pub const WIRELESS_FW_BYTES: u32 = 0x04_0000;

pub const WIRELESS_2M_EXP: FlashLayout = FlashLayout {
    name: "wireless-2m-exp",
    core_bytes: 0x4_0000,
    fs_offset: 0x4_0000,
    fs_blocks: 320,
};

const _: () = assert!(
    WIRELESS_2M_EXP.fs_offset == WIRELESS_2M_EXP.core_bytes
        && WIRELESS_2M_EXP.fs_offset + WIRELESS_2M_EXP.fs_bytes() == WIRELESS_META_OFFSET
        && WIRELESS_META_OFFSET + WIRELESS_META_BYTES == WIRELESS_XIP_OFFSET
        && WIRELESS_XIP_OFFSET + WIRELESS_XIP_BYTES == WIRELESS_FW_OFFSET
        && WIRELESS_FW_OFFSET + WIRELESS_FW_BYTES == PARTITION_END
);
