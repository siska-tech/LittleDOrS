//! Optional IPC mailbox for USBFILE.XSV. USB endpoints remain Core-owned.
pub const PULL: u32 = 0x0005_0020;
pub const PUSH: u32 = PULL + 1;
pub const VOLUMES: u32 = PUSH + 1;
pub const SPACE: u32 = PUSH + 2;
pub const WRITE_MODE: u32 = SPACE + 1;
pub const WRITE_REQUEST: u32 = SPACE + 2;
pub const WRITE_RESULT: u32 = SPACE + 3;
pub const START_SESSION: u32 = 1;
pub const PACKET: u32 = 2;
pub const NEXT_PACKET: u32 = 3;
pub const END_SESSION: u32 = 4;
pub const DISCONNECT: i32 = 2;
pub const MUTATION_PENDING: i32 = 3;
pub const PACKET_BYTES: usize = 64;

/// LDUF v1 values shared by the capsule and the Core upload worker.
pub mod wire {
    pub const CHUNK: usize = 512;
    pub const MAX_PATH: usize = 255;
    pub const MAX_PAYLOAD: usize = CHUNK + 12;
    pub const MAX_FILE: u32 = 16 * 1024 * 1024;
    pub const BEGIN_WRITE: u8 = 10;
    pub const WRITE_CHUNK: u8 = 11;
    pub const COMMIT_WRITE: u8 = 12;
    pub const ABORT_WRITE: u8 = 13;
    pub const CANCEL: u8 = 18;
    pub const INVALID: u16 = 1;
    pub const READ_ONLY: u16 = 6;
    pub const NOT_FOUND: u16 = 7;
    pub const STALE_HANDLE: u16 = 8;
    pub const BUSY: u16 = 9;
    pub const IO: u16 = 10;
    pub const NO_SPACE: u16 = 12;
    pub const TOO_LARGE: u16 = 13;
    pub const EXISTS: u16 = 14;
    pub const VERIFY_FAILED: u16 = 16;

    pub fn crc32_update(mut state: u32, bytes: &[u8]) -> u32 {
        for &byte in bytes {
            state ^= u32::from(byte);
            for _ in 0..8 {
                state = (state >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(state & 1));
            }
        }
        state
    }
}
