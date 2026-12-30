//! Versioned byte-stream console, independent of the Console 1.0 line ABI.
pub const DISPATCH: u32 = 0x0011_0000;
pub const VERSION: [u8; 2] = [1, 0];
pub const HEADER: usize = 16;
pub const CAPACITY: usize = 64;
pub const RESPONSE_BYTES: usize = HEADER + CAPACITY;

pub const ENUMERATE: u8 = 0;
pub const DESCRIBE: u8 = 1;
pub const SELECT: u8 = 2;
pub const READ: u8 = 3;
pub const WRITE: u8 = 4;
pub const POLL: u8 = 5;
pub const CANCEL: u8 = 6;
pub const RELEASE: u8 = 7;
pub const ROUTE: u8 = 8;
pub const SIZE: u8 = 9;

pub const CAP_READ: u32 = 1 << 0;
pub const CAP_WRITE: u32 = 1 << 1;
pub const CAP_FLUSH: u32 = 1 << 2;
pub const CAP_ASYNC: u32 = 1 << 3;
pub const CAP_CONNECTION: u32 = 1 << 4;
pub const CAP_SIZE: u32 = 1 << 5;
pub const CAP_CELLS: u32 = 1 << 6;
pub const CAP_CURSOR: u32 = 1 << 7;
pub const CAP_NEWLINE: u32 = 1 << 8;
pub const CAP_CLEAR: u32 = 1 << 9;
pub const CAP_ECHO: u32 = 1 << 10;
pub const CAP_FLOW: u32 = 1 << 11;
pub const CAP_UTF8: u32 = 1 << 12;
pub const CAP_DISCONNECT: u32 = 1 << 13;

pub const READY: u32 = 1;
pub const OWNED: u32 = 2;
pub const STOPPING: u32 = 3;
pub const OFFLINE: u32 = 4;
pub const QUARANTINED: u32 = 5;

pub const COMPLETE: u32 = 0;
pub const CANCELLED: u32 = 1;

pub fn request(op: u8, id: u32, generation: u32, argument: u32) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..4].copy_from_slice(&[VERSION[0], VERSION[1], op, 0]);
    bytes[4..8].copy_from_slice(&id.to_le_bytes());
    bytes[8..12].copy_from_slice(&generation.to_le_bytes());
    bytes[12..].copy_from_slice(&argument.to_le_bytes());
    bytes
}
