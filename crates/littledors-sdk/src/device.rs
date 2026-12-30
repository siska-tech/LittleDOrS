//! Device 1.0 scalar protocol.
pub const DISPATCH: u32 = 0x0010_0000;
pub const REQUEST_BYTES: usize = 16;
pub const RESPONSE_BYTES: usize = 24;
pub const ENUMERATE: u8 = 0;
pub const DESCRIBE: u8 = 1;
pub const ACQUIRE: u8 = 2;
pub const SUBMIT: u8 = 3;
pub const POLL: u8 = 4;
pub const CANCEL: u8 = 5;
pub const RELEASE: u8 = 6;
pub const CONSOLE: u32 = 1;
pub const GRAPHICS: u32 = 2;
pub const DISPLAY: u32 = 3;
pub const INPUT: u32 = 4;
pub const SENSOR: u32 = 5;
pub const ACTUATOR: u32 = 6;
pub const READY: u32 = 1;
pub const OWNED: u32 = 2;
pub const STOPPING: u32 = 3;
pub const FAULT: u32 = 4;
pub const QUARANTINED: u32 = 5;
pub const SAMPLE: u32 = 1;
pub const CANCELLED: u32 = 1;
pub const VIRTUAL_SENSOR: u32 = 1;
pub const SENSOR_PROBE: u32 = 0x4c44_0000;
pub const SENSOR_SAMPLE: u32 = SENSOR_PROBE + 1;
pub const SENSOR_STOP: u32 = SENSOR_PROBE + 2;
pub const SENSOR_SIGNATURE: i32 = 0x4c44_0100;
pub const SENSOR_QUIET: i32 = 0x4c44_0101;

pub fn request(op: u8, id: u32, generation: u32, argument: u32) -> [u8; REQUEST_BYTES] {
    let mut bytes = [0; REQUEST_BYTES];
    bytes[..4].copy_from_slice(&[1, 0, op, 0]);
    let (fields, _) = bytes[4..].as_chunks_mut::<4>();
    for (chunk, word) in fields.iter_mut().zip([id, generation, argument]) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub fn response(bytes: &[u8; RESPONSE_BYTES]) -> [u32; 6] {
    core::array::from_fn(|index| {
        u32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap())
    })
}
