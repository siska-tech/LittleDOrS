/// Expand little-endian RGB565 into the three MSB-aligned ILI9488 SPI bytes.
pub fn encode(input: [u8; 2]) -> [u8; 3] {
    let pixel = u16::from_le_bytes(input);
    let r = (pixel >> 11) as u8;
    let b = (pixel & 31) as u8;
    [
        (r << 3) | ((r >> 4) << 2),
        ((pixel >> 3) as u8) & 0xfc,
        (b << 3) | ((b >> 4) << 2),
    ]
}

#[cfg(test)]
mod tests {
    use super::encode;

    #[test]
    fn spi_known_colors() {
        assert_eq!(encode([0x00, 0xf8]), [0xfc, 0, 0]);
        assert_eq!(encode([0xe0, 0x07]), [0, 0xfc, 0]);
        assert_eq!(encode([0x1f, 0x00]), [0, 0, 0xfc]);
        assert_eq!(encode([0xff, 0xff]), [0xfc; 3]);
        assert_eq!(encode([0, 0]), [0; 3]);
        assert_eq!(encode(0x8410u16.to_le_bytes()), [0x84, 0x80, 0x84]);
    }
}
