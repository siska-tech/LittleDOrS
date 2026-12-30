//! Procedural 256-entry RGB565 palette generator.
//! Candidate for extraction as `LittleFX`.

use crate::math::{rgb565, scale_rgb565};

/// Curated RGB888 palette key stops (original palettes for Project OVERDRIVE).
pub const PAL_CHROMATIC_A: [(u8, u8, u8); 8] = [
    (12, 6, 36),
    (58, 12, 120),
    (180, 24, 140),
    (255, 86, 86),
    (255, 200, 56),
    (80, 245, 195),
    (20, 140, 255),
    (12, 6, 36),
];

pub const PAL_CHROMATIC_B: [(u8, u8, u8); 8] = [
    (4, 16, 32),
    (10, 70, 130),
    (24, 210, 240),
    (230, 255, 255),
    (255, 160, 40),
    (220, 36, 96),
    (70, 14, 96),
    (4, 16, 32),
];

pub const PAL_HYPERSPACE: [(u8, u8, u8); 8] = [
    (6, 8, 28),
    (14, 34, 110),
    (26, 128, 235),
    (120, 240, 255),
    (255, 255, 255),
    (255, 72, 196),
    (112, 18, 128),
    (6, 8, 28),
];

pub const PAL_FIRE: [(u8, u8, u8); 8] = [
    (0, 0, 0),
    (36, 4, 16),
    (128, 12, 12),
    (216, 52, 8),
    (255, 128, 16),
    (255, 208, 48),
    (255, 248, 180),
    (255, 255, 255),
];

pub const PAL_COPPER: [(u8, u8, u8); 8] = [
    (10, 8, 20),
    (18, 64, 140),
    (48, 216, 255),
    (240, 255, 255),
    (255, 192, 72),
    (224, 72, 24),
    (88, 16, 28),
    (10, 8, 20),
];

/// Fill a 256-entry RGB565 palette by piecewise linear interpolation across 8 stops.
pub fn build_gradient(stops: &[(u8, u8, u8); 8], out: &mut [u16; 256]) {
    for i in 0..256 {
        let seg = (i * 7) >> 8; // 0..6
        let frac = ((i * 7) & 255) as u32;
        let (r0, g0, b0) = stops[seg];
        let (r1, g1, b1) = stops[seg + 1];
        let r = (r0 as u32 + (((r1 as i32 - r0 as i32) * frac as i32) >> 8) as u32) as u8;
        let g = (g0 as u32 + (((g1 as i32 - g0 as i32) * frac as i32) >> 8) as u32) as u8;
        let b = (b0 as u32 + (((b1 as i32 - b0 as i32) * frac as i32) >> 8) as u32) as u8;
        out[i] = rgb565(r, g, b);
    }
}

/// Apply global brightness scale (0..=255) in-place to a palette.
pub fn scale_palette(pal: &mut [u16; 256], brightness: u8) {
    if brightness == 255 {
        return;
    }
    for c in pal.iter_mut() {
        *c = scale_rgb565(*c, brightness);
    }
}
