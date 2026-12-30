//! Private to the experimental root image and its core. The public LDM1
//! entry, module dispatch table, and VFS wire formats stay unchanged.

pub const ID: u32 = u32::from_le_bytes(*b"LFSR");
pub const PROBE_MAILBOX: u32 = u32::from_le_bytes(*b"LFR1");
pub const RUN: u32 = 1;
pub const MEDIA_READ: u32 = 1;
pub const PATH_BYTES: usize = 512;
pub const IO_BYTES: usize = 512;
pub const BLOCK_BYTES: u32 = 4096;
pub const BLOCKS: u32 = 448;

pub const STAT: u32 = 1;
pub const READ: u32 = 2;
pub const OPEN_DIR: u32 = 3;
pub const NEXT_DIR: u32 = 4;
pub const CLOSE_DIR: u32 = 5;
pub const BAD_UTF8: i32 = -32;
pub const BAD_NAME: i32 = -33;
pub const NOT_DIR: i32 = -34;
pub const IS_DIR: i32 = -35;
pub const OUT_OF_BOUNDS: i32 = -36;
pub const RECOVERY_PENDING: i32 = -37;
pub const CORRUPT: i32 = -38;

#[repr(C)]
pub struct Mailbox {
    pub generation: u32,
    pub operation: u32,
    pub path_len: u32,
    pub offset: u32,
    pub count: u32,
    pub size: u32,
    pub kind: u32,
    pub path: [u8; PATH_BYTES],
    pub bytes: [u8; IO_BYTES],
}

impl Mailbox {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            operation: 0,
            path_len: 0,
            offset: 0,
            count: 0,
            size: 0,
            kind: 0,
            path: [0; PATH_BYTES],
            bytes: [0; IO_BYTES],
        }
    }
}
