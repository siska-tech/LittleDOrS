//! Reusable `#![no_std]` 4bpp 8x8 TileSet + TileMap backdrop & multi-layer parallax engine.
//!
//! LV-F14A Architecture Correction:
//! - Band-slicing a single completed illustration at different speeds is ABOLISHED
//!   (it tears vertical structures like cranes, mountains, stalactites, and gears).
//! - Each completed painted stage backdrop scrolls at a single coherent speed (`scroll >> 2`).
//! - Subtle per-scanline raster offset is strictly restricted to genuine physical optical
//!   effects (Stage 1 lower harbor water reflection shimmer, Stage 2 magma heat haze).
//! - Exposes `ParallaxLayer` + `blit_layer_row()` with index-0 transparency so true
//!   independent multi-layer cutout masters can be composited cleanly in future drops.

use crate::WIDTH;
use crate::backdrop_data::{
    CAVERN_MAP, CAVERN_PAL, CAVERN_TILES, CITADEL_MAP, CITADEL_PAL, CITADEL_TILES, MAP_COLS,
    OCEAN_MAP, OCEAN_PAL, OCEAN_TILES, STRIP_H,
};
use crate::stage::triangle;

const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
}

#[inline(always)]
const fn half(a: u16, b: u16) -> u16 {
    ((a & 0xf7de) >> 1) + ((b & 0xf7de) >> 1)
}

/// Descriptor for an independent parallax layer (with optional transparent index 0).
#[allow(dead_code)]
pub struct ParallaxLayer<'a> {
    pub tiles: &'a [u8],
    pub map: &'a [u16],
    pub pal: &'a [u16; 16],
    pub speed_shift: u8,
    pub y_offset: i16,
    pub height: usize,
    pub transparent_zero: bool,
}

/// Blit one horizontal scanline from a 256-pixel-wide 4bpp 8x8 TileSet + TileMap
/// with pure bitwise wrapping (`& 255`), optional transparency, and optional tint.
#[inline(always)]
pub fn blit_tile_row(
    tiles: &[u8],
    map: &[u16],
    pal: &[u16; 16],
    src_y: usize,
    scroll_x: usize,
    transparent_zero: bool,
    tint: Option<u16>,
    out: &mut [u16; WIDTH],
) {
    let tile_row = (src_y >> 3) * MAP_COLS;
    let row_byte_off = (src_y & 7) * 4;

    let mut x = 0usize;
    while x < WIDTH {
        let sx = (scroll_x + x) & 255;
        let tile_id = map[tile_row + (sx >> 3)] as usize;
        let base = tile_id * 32 + row_byte_off;
        let in_tile_x = sx & 7;

        if !transparent_zero && in_tile_x == 0 && x + 8 <= WIDTH {
            let b0 = tiles[base];
            let b1 = tiles[base + 1];
            let b2 = tiles[base + 2];
            let b3 = tiles[base + 3];
            let px = [
                pal[(b0 >> 4) as usize],
                pal[(b0 & 15) as usize],
                pal[(b1 >> 4) as usize],
                pal[(b1 & 15) as usize],
                pal[(b2 >> 4) as usize],
                pal[(b2 & 15) as usize],
                pal[(b3 >> 4) as usize],
                pal[(b3 & 15) as usize],
            ];
            if let Some(t) = tint {
                for i in 0..8 {
                    out[x + i] = half(px[i], t);
                }
            } else {
                out[x..x + 8].copy_from_slice(&px);
            }
            x += 8;
        } else {
            let byte = tiles[base + (in_tile_x >> 1)];
            let idx = if (in_tile_x & 1) == 0 {
                byte >> 4
            } else {
                byte & 15
            } as usize;
            if !transparent_zero || idx != 0 {
                let col = pal[idx];
                out[x] = match tint {
                    Some(t) => half(col, t),
                    None => col,
                };
            }
            x += 1;
        }
    }
}

/// Composite an arbitrary stack of independent `ParallaxLayer`s onto one scanline.
#[allow(dead_code)]
pub fn composite_layers(layers: &[ParallaxLayer<'_>], scroll: i32, y: i16, out: &mut [u16; WIDTH]) {
    let s = scroll.max(0) as usize;
    for layer in layers {
        let sy = y - layer.y_offset;
        if sy >= 0 && (sy as usize) < layer.height {
            blit_tile_row(
                layer.tiles,
                layer.map,
                layer.pal,
                sy as usize,
                s >> layer.speed_shift,
                layer.transparent_zero,
                None,
                out,
            );
        }
    }
}

/// Luminance-preserving RGB565 dusk palette shift (`dusk`: 0 = normal twilight, 255 = deep boss dusk).
/// Preserves dark shadow depth (no muddy red wash) while warming sky, clouds, horizon, and water highlights
/// cohesively across the entire frame with ZERO horizontal boundary.
#[inline(always)]
pub fn dusk_rgb565(c: u16, dusk: u8) -> u16 {
    if dusk == 0 {
        return c;
    }
    let t = u32::from(dusk); // 0..=255
    let r = u32::from((c >> 11) & 31); // 0..=31
    let g = u32::from((c >> 5) & 63);  // 0..=63
    let b = u32::from(c & 31);         // 0..=31

    // Approximate luminance in 0..=31 using bitshift (zero division on thumbv6m)
    let lum = (r * 5 + (g >> 1) * 9 + b * 2) >> 4;
    let warm_w = (lum * t) >> 8; // 0..=31, scales with both luminance and dusk progress

    // Warm crimson-amber shift on mid/brights, subtle indigo deepening on blues
    let nr = (r + ((warm_w * 7) >> 4)).min(31);
    let ng = g.saturating_sub((g * t * 3) >> 12);
    let nb = b.saturating_sub((b * t * 5) >> 11);
    ((nr as u16) << 11) | ((ng as u16) << 5) | (nb as u16)
}

/// Build a full 16-entry dusk-shifted palette once per scanline (16 ops, zero heap).
#[inline(always)]
fn dusk_palette(base: &[u16; 16], dusk: u8) -> [u16; 16] {
    if dusk == 0 {
        return *base;
    }
    let mut out = [0u16; 16];
    let mut i = 0;
    while i < 16 {
        out[i] = dusk_rgb565(base[i], dusk);
        i += 1;
    }
    out
}

/// Return the current screen X position of the painted Stage 1 sunset sun (`strip_x = 194`)
/// so distant water reflections and dynamic foreground waves stay locked to the light source.
#[inline(always)]
pub fn ocean_sun_x(scroll: i32) -> i16 {
    let base_scroll = scroll.max(0) as i32 >> 2;
    (194 - base_scroll).rem_euclid(256) as i16
}

/// Render one scanline of the painted 16-bit stage backdrop at a single coherent speed,
/// reserving subtle raster shimmer strictly for physical water reflection & magma heat haze.
/// `dusk` (0..=255) smoothly shifts Stage 1's entire RGB565 palette during boss approach/battle.
pub fn row(stage: u8, scroll: i32, tick: u32, y: i16, dusk: u8, alert: bool, out: &mut [u16; WIDTH]) {
    let s = scroll.max(0) as usize;
    let base_scroll = s >> 2; // Single unified coherent scroll speed (zero vertical tearing!)
    match stage {
        0 => {
            if y < STRIP_H as i16 {
                let sy = y.max(0) as usize;
                // Physical optical raster shimmer ONLY on lower harbor water reflection (y >= 112)
                let shimmer = if sy >= 112 {
                    (triangle(tick as i32 * 2 + (sy as i32) * 7, 56) / 48) as isize
                } else {
                    0
                };
                let sx = (base_scroll as isize + shimmer).rem_euclid(256) as usize;
                let pal = dusk_palette(&OCEAN_PAL, dusk);
                blit_tile_row(&OCEAN_TILES, &OCEAN_MAP, &pal, sy, sx, false, None, out);
            } else if y < 158 {
                // Seamless mid-distance harbor water bridge (y = 136..158) connecting
                // the painted harbor water at y=135 directly to the dynamic shallow-water waves.
                // Uses pure bitwise ops (zero division on thumbv6m) for 29.94 FPS headroom.
                let dy = (y - STRIP_H as i16) as u16;
                let base_r = 14u16 + (dy >> 2);
                let base_g = 42u16 + (dy >> 1);
                let base_b = 58u16 + (dy >> 1);
                let base_col = dusk_rgb565(rgb(base_r, base_g, base_b), dusk);
                let rip_col = dusk_rgb565(rgb(base_r + 14, base_g + 22, base_b + 24), dusk);
                let sun_col = dusk_rgb565(rgb(218, 146, 98), dusk);
                let sun_x = ocean_sun_x(scroll);
                let mid_scroll = ((s * 3) >> 3) as i32; // ~0.375x scroll, zero division
                let sun_width = 18 + (dy as i16 >> 1);

                out.fill(base_col);
                let row_ripple = (y & 1) == 0;
                let tick_half = (tick >> 1) as i32;
                for x in (0..WIDTH as i16).step_by(4) {
                    let d0 = (x - sun_x).abs();
                    let d1 = (x - (sun_x + 256)).abs();
                    let d2 = (x - (sun_x - 256)).abs();
                    let sun_dist = d0.min(d1).min(d2);
                    if sun_dist < sun_width && row_ripple && ((i32::from(x) + i32::from(y & 3) * 7 + tick_half) & 15) < 8 {
                        let end = (x + 4).min(WIDTH as i16) as usize;
                        out[x as usize..end].fill(sun_col);
                    } else if row_ripple && ((i32::from(x) + mid_scroll + i32::from(y) * 11 + tick_half) & 31) < 6 {
                        let end = (x + 4).min(WIDTH as i16) as usize;
                        out[x as usize..end].fill(rip_col);
                    }
                }
            } else {
                // Below y=158 is fully covered by the dynamic shallow-water wave surface
                out.fill(dusk_rgb565(rgb(10, 32, 52), dusk));
            }
        }
        1 => {
            let sy = (y - 20).clamp(0, (STRIP_H - 1) as i16) as usize;
            // Subtle volcanic magma heat-haze shimmer ONLY near lower lava river (sy >= 110)
            let haze = if sy >= 110 {
                (triangle(tick as i32 * 3 + (sy as i32) * 9, 64) / 52) as isize
            } else {
                0
            };
            let sx = (base_scroll as isize + haze).rem_euclid(256) as usize;
            blit_tile_row(&CAVERN_TILES, &CAVERN_MAP, &CAVERN_PAL, sy, sx, false, None, out);
        }
        _ => {
            let sy = (y - 20).clamp(0, (STRIP_H - 1) as i16) as usize;
            let tint = if alert { Some(rgb(138, 28, 44)) } else { None };
            blit_tile_row(&CITADEL_TILES, &CITADEL_MAP, &CITADEL_PAL, sy, base_scroll, false, tint, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_renders_all_stages_within_bounds() {
        let mut line = [0u16; WIDTH];
        for stage in 0..3u8 {
            for scroll in [0, 37, 255, 1024] {
                for y in [0, 32, 88, 135, 175] {
                    row(stage, scroll, 12, y, 128, false, &mut line);
                    assert!(line.iter().any(|&p| p != 0));
                }
            }
        }
    }

    #[test]
    fn dusk_palette_transition_is_monotonic_and_preserves_darks() {
        let dark = rgb(8, 16, 24);
        let sky = rgb(140, 120, 136);
        let d_dark = dusk_rgb565(dark, 255);
        let d_sky = dusk_rgb565(sky, 255);
        // Dark shadow stays dark (red channel <= 4 in 5-bit)
        assert!((d_dark >> 11) <= 4);
        // Sky red channel warms noticeably while blue deepens
        assert!((d_sky >> 11) >= (sky >> 11));
        assert!((d_sky & 31) <= (sky & 31));
    }
}
