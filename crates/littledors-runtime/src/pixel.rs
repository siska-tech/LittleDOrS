//! Display wire conversions shared by Core transports (M4.5).
//!
//! The Display ABI carries little-endian RGB565. SPI panels take either the
//! three-byte RGB666 form (ILI9488 4-wire SPI, ST7365P with COLMOD 0x66) or
//! big-endian RGB565 (ST7365P with COLMOD 0x55). Both functions are total over
//! the input: an odd trailing byte is ignored, and the output must hold the
//! converted length or the call converts nothing.

/// Wire bytes produced for `pixels` input pixels.
pub const fn rgb666_len(pixels: usize) -> usize {
    pixels * 3
}

#[inline(always)]
fn encode_one(lo: u8, hi: u8) -> [u8; 3] {
    [
        (hi & 0xf8) | ((hi >> 5) & 0x04),
        ((hi << 5) | (lo >> 3)) & 0xfc,
        (lo << 3) | ((lo >> 2) & 0x04),
    ]
}

/// Little-endian RGB565 into MSB-aligned RGB666 (the M4.1 ILI9488 encoding).
/// Returns the number of output bytes, or zero if `output` is too short.
pub fn rgb565_to_rgb666(input: &[u8], output: &mut [u8]) -> usize {
    let pixels = input.len() / 2;
    let needed = rgb666_len(pixels);
    if output.len() < needed {
        return 0;
    }
    let mut src = input.chunks_exact(8);
    let mut dst = output[..needed].chunks_exact_mut(12);
    for (s, d) in (&mut src).zip(&mut dst) {
        let p0 = encode_one(s[0], s[1]);
        let p1 = encode_one(s[2], s[3]);
        let p2 = encode_one(s[4], s[5]);
        let p3 = encode_one(s[6], s[7]);
        d[0] = p0[0];
        d[1] = p0[1];
        d[2] = p0[2];
        d[3] = p1[0];
        d[4] = p1[1];
        d[5] = p1[2];
        d[6] = p2[0];
        d[7] = p2[1];
        d[8] = p2[2];
        d[9] = p3[0];
        d[10] = p3[1];
        d[11] = p3[2];
    }
    for (s, d) in src
        .remainder()
        .chunks_exact(2)
        .zip(dst.into_remainder().chunks_exact_mut(3))
    {
        let p = encode_one(s[0], s[1]);
        d[0] = p[0];
        d[1] = p[1];
        d[2] = p[2];
    }
    needed
}

/// Little-endian RGB565 into big-endian RGB565 (DBI 16-bit, MSB first).
/// Returns the number of output bytes, or zero if `output` is too short.
pub fn rgb565_to_be(input: &[u8], output: &mut [u8]) -> usize {
    let needed = input.len() / 2 * 2;
    if output.len() < needed {
        return 0;
    }
    // Two pixels per word (REV16), eight words a turn: the loop costs as much
    // as a word. ARMv6-M (no 32-bit atomics) cannot load an unaligned word and
    // goes pixel by pixel.
    const TURN: usize = if cfg!(target_has_atomic = "32") { 32 } else { 8 };
    let mut src = input.chunks_exact(TURN);
    let mut dst = output[..needed].chunks_exact_mut(TURN);
    for (s, d) in (&mut src).zip(&mut dst) {
        #[cfg(target_has_atomic = "32")]
        {
            let (s, d) = (s.as_ptr().cast::<u32>(), d.as_mut_ptr().cast::<u32>());
            macro_rules! words { ($($at:literal)*) => { $(
                // SAFETY: both chunks hold TURN bytes, that is eight words, and
                // the accesses do not need alignment.
                unsafe {
                    let two = s.add($at).read_unaligned();
                    d.add($at).write_unaligned(two.swap_bytes().rotate_left(16));
                }
            )* } }
            words!(0 1 2 3 4 5 6 7);
        }
        #[cfg(not(target_has_atomic = "32"))]
        {
            d[0] = s[1];
            d[1] = s[0];
            d[2] = s[3];
            d[3] = s[2];
            d[4] = s[5];
            d[5] = s[4];
            d[6] = s[7];
            d[7] = s[6];
        }
    }
    for (source, wire) in src
        .remainder()
        .chunks_exact(2)
        .zip(dst.into_remainder().chunks_exact_mut(2))
    {
        wire[0] = source[1];
        wire[1] = source[0];
    }
    needed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Copy of the M4.1 PicoCalc LCD service encoder (sdk/template picocalc
    /// rgb666::encode); the Core stream path must produce identical bytes.
    fn m41_encode(input: [u8; 2]) -> [u8; 3] {
        let pixel = u16::from_le_bytes(input);
        let r = (pixel >> 11) as u8;
        let b = (pixel & 31) as u8;
        [
            (r << 3) | ((r >> 4) << 2),
            ((pixel >> 3) as u8) & 0xfc,
            (b << 3) | ((b >> 4) << 2),
        ]
    }

    #[test]
    fn rgb666_matches_m41_for_every_pixel() {
        let input: [u8; 131_072] = core::array::from_fn(|i| {
            let pixel = (i / 2) as u16;
            pixel.to_le_bytes()[i % 2]
        });
        let mut output = [0u8; 196_608];
        assert_eq!(rgb565_to_rgb666(&input, &mut output), output.len());
        for (pixel, wire) in output.chunks_exact(3).enumerate() {
            assert_eq!(
                wire,
                m41_encode((pixel as u16).to_le_bytes()),
                "pixel {pixel:#06x}"
            );
        }
    }

    #[test]
    fn rgb565_swaps_every_pixel_at_every_alignment_and_length() {
        extern crate std;
        use std::{vec, vec::Vec};
        let pixels: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
        let swapped: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_be_bytes).collect();
        for from in 0..4 {
            for to in 0..4 {
                let mut input = vec![0xa5; from];
                input.extend_from_slice(&pixels);
                let mut output = vec![0x5a; to + pixels.len() + 4];
                assert_eq!(rgb565_to_be(&input[from..], &mut output[to..]), pixels.len());
                assert_eq!(output[to..to + pixels.len()], swapped);
                // Every length up to three turns, the odd last byte left alone.
                for len in 0..=98 {
                    let mut output = [0x5a; 104];
                    let whole = len / 2 * 2;
                    assert_eq!(rgb565_to_be(&input[from..from + len], &mut output[to..]), whole);
                    assert_eq!(output[to..to + whole], swapped[..whole]);
                    assert!(output[..to].iter().chain(&output[to + whole..]).all(|b| *b == 0x5a));
                }
            }
        }
    }

    #[test]
    fn known_colors_and_bounds() {
        let mut out = [0u8; 6];
        assert_eq!(rgb565_to_rgb666(&[0x00, 0xf8, 0x1f, 0x00], &mut out), 6);
        assert_eq!(out, [0xfc, 0, 0, 0, 0, 0xfc]);
        assert_eq!(rgb565_to_rgb666(&[0; 4], &mut out[..5]), 0);
        assert_eq!(rgb565_to_rgb666(&[0xff; 3], &mut out), 3);
        assert_eq!(out[..3], [0xfc; 3]);
        assert_eq!(rgb565_to_be(&[0x34, 0x12, 0x78, 0x56, 9], &mut out), 4);
        assert_eq!(out[..4], [0x12, 0x34, 0x56, 0x78]);
        assert_eq!(rgb565_to_be(&[0; 4], &mut out[..3]), 0);
        assert_eq!(rgb666_len(213), 639);
    }
}
