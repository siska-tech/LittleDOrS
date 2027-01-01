//! Extended Memory dispatch protocol 1.0 (with backward-compatible 1.1 extensions).
//! Integers are little endian.

pub const VERSION: [u8; 2] = [1, 0];
pub const DISCOVER: u32 = 0x000e_0000;
pub const INFO: u32 = DISCOVER + 1;
pub const ALLOCATE: u32 = DISCOVER + 2;
pub const RELEASE: u32 = DISCOVER + 3;
pub const VALIDATE: u32 = DISCOVER + 4;
pub const READ: u32 = DISCOVER + 5;
pub const WRITE: u32 = DISCOVER + 6;
pub const FILL: u32 = DISCOVER + 7;
/// v1.1 additive: PSRAM-to-PSRAM copy (overlap-safe).
pub const COPY: u32 = DISCOVER + 8;
/// v1.1 additive: Capability Discovery (32 B).
pub const CAPS: u32 = DISCOVER + 9;
/// v1.1 additive: Driver statistics (32 B).
pub const STATS: u32 = DISCOVER + 10;
/// v1.1 additive: Raw 3-byte 0x9F Read ID + online flag (4 B).
pub const RAW_ID: u32 = DISCOVER + 11;

pub const FAST: u32 = 1;
pub const EXTENDED: u32 = 2;
pub const XIP: u32 = 3;
pub const CAN_READ: u32 = 1;
pub const CAN_WRITE: u32 = 1 << 1;
pub const CAN_DMA_READ: u32 = 1 << 2;
pub const CAN_DMA_WRITE: u32 = 1 << 3;
pub const CAN_COPY: u32 = 1 << 4;
pub const VOLATILE: u32 = 1 << 6;

pub const PROFILE_SAFE: u32 = 0;
pub const PROFILE_PRODUCT: u32 = 1;
pub const PROFILE_STRETCH: u32 = 2;

pub const INFO_BYTES: usize = 32;
pub const CAPS_BYTES: usize = 32;
pub const STATS_BYTES: usize = 32;
pub const TRANSFER_HEADER: usize = 8;
