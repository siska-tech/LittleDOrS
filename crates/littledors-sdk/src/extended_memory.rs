//! Extended Memory dispatch protocol 1.0. Integers are little endian.

pub const VERSION: [u8; 2] = [1, 0];
pub const DISCOVER: u32 = 0x000e_0000;
pub const INFO: u32 = DISCOVER + 1;
pub const ALLOCATE: u32 = DISCOVER + 2;
pub const RELEASE: u32 = DISCOVER + 3;
pub const VALIDATE: u32 = DISCOVER + 4;
pub const READ: u32 = DISCOVER + 5;
pub const WRITE: u32 = DISCOVER + 6;
pub const FILL: u32 = DISCOVER + 7;

pub const FAST: u32 = 1;
pub const EXTENDED: u32 = 2;
pub const XIP: u32 = 3;
pub const CAN_READ: u32 = 1;
pub const CAN_WRITE: u32 = 1 << 1;
pub const VOLATILE: u32 = 1 << 6;

pub const INFO_BYTES: usize = 32;
pub const TRANSFER_HEADER: usize = 8;
