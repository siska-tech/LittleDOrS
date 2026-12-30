//! KAGURA-9/HD keyboard bridge protocol over the shared native framing.
use crate::{Direction, native};

pub const HELLO: u8 = 0x85;
pub const CONFIG: u8 = 0x83;
pub const FRAME_BYTES: usize = 10;

pub fn status(connected: bool, frame: &mut [u8; FRAME_BYTES]) -> usize {
    native::encode(
        Direction::ToCpu,
        0xc5,
        &[b'K', b'H', b'D', b'K', 1, u8::from(connected)],
        frame,
    )
    .expect("fixed HD status frame")
}

pub fn key(
    usage: u8,
    modifiers: u8,
    down: bool,
    repeat: bool,
    caps: bool,
    frame: &mut [u8; FRAME_BYTES],
) -> usize {
    let flags = u8::from(down)
        | (u8::from(repeat) << 1)
        | (u8::from(modifiers & 0x22 != 0) << 2)
        | (u8::from(modifiers & 0x11 != 0) << 3)
        | (u8::from(modifiers & 0x44 != 0) << 4);
    let payload = [
        usage,
        modifiers,
        flags,
        jis_keycode(usage, modifiers & 0x22 != 0, caps),
    ];
    native::encode(Direction::ToCpu, 1, &payload, frame).expect("fixed HD key frame")
}

pub fn jis_keycode(usage: u8, shift: bool, caps: bool) -> u8 {
    let choose = |normal, shifted| if shift { shifted } else { normal };
    match usage {
        4..=0x1d => (if shift != caps { b'A' } else { b'a' }) + usage - 4,
        0x1e..=0x27 => {
            let digits = if shift { b"!\"#$%&'()0" } else { b"1234567890" };
            digits[usize::from(usage - 0x1e)]
        }
        0x28 => 13,
        0x29 => 27,
        0x2a => 8,
        0x2b => 9,
        0x2c => b' ',
        0x2d => choose(b'-', b'='),
        0x2e => choose(b'^', b'~'),
        0x2f => choose(b'@', b'`'),
        0x30 => choose(b'[', b'{'),
        0x31 => choose(b']', b'}'),
        0x32 => choose(b'\\', b'_'),
        0x33 => choose(b';', b'+'),
        0x34 => choose(b':', b'*'),
        0x35 | 0x8a => 0xa1,
        0x36 => choose(b',', b'<'),
        0x37 => choose(b'.', b'>'),
        0x38 => choose(b'/', b'?'),
        0x3a..=0x45 => 0x90 + usage - 0x3a,
        0x4f => 0x82,
        0x50 => 0x80,
        0x51 => 0x83,
        0x52 => 0x81,
        0x87 => choose(b'\\', b'|'),
        0x89 | 0x8b => 0xa0,
        _ => 0,
    }
}

pub fn config(payload: &[u8]) -> Option<(bool, u16, u16)> {
    let [enable @ (0 | 1), 1, a, b, c, d, 0] = payload else {
        return None;
    };
    let delay = u16::from_le_bytes([*a, *b]);
    let period = u16::from_le_bytes([*c, *d]);
    ((250..=2000).contains(&delay) && (10..=500).contains(&period)).then_some((
        *enable != 0,
        delay,
        period,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_and_jis_key_payloads_match_the_hd_wire_contract() {
        let mut frame = [0; FRAME_BYTES];
        assert_eq!(status(false, &mut frame), FRAME_BYTES);
        assert_eq!(frame, [0x7e, 0xc5, 6, b'K', b'H', b'D', b'K', 1, 0, 0xdf]);
        assert_eq!(key(0x1f, 0x22, true, false, false, &mut frame), 8);
        assert_eq!(frame[..7], [0x7e, 1, 4, 0x1f, 0x22, 5, b'"']);
        assert_eq!(key(4, 0x11, true, true, true, &mut frame), 8);
        assert_eq!(frame[..7], [0x7e, 1, 4, 4, 0x11, 11, b'A']);
        assert_eq!(key(4, 0, false, false, false, &mut frame), 8);
        assert_eq!(frame[..7], [0x7e, 1, 4, 4, 0, 0, b'a']);
        assert_eq!(config(&[1, 1, 244, 1, 33, 0, 0]), Some((true, 500, 33)));
        assert_eq!(config(&[1, 1, 10, 0, 33, 0, 0]), None);
    }
}
