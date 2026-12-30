//! Editable 48x48 16-color RGB565 `.px` portrait format, pixel-art quantizer/cleaner,
//! and `SEC_PORTRAITS` 4bpp binary encoder (LS-ART-2, LS-ART-6).

use crate::art::rgb565;
use crate::png::{rgb565_to_rgb888, write_png_rgb};
use littlesorcery_engine::format::{
    PALETTE_BYTES, PORTRAIT_H, PORTRAIT_HEADER_BYTES, PORTRAIT_PIXELS_BYTES,
    PORTRAIT_RECORD_BYTES, PORTRAIT_W,
};
use std::collections::VecDeque;
use std::fs;
use std::path::Path;

pub struct EditablePortrait {
    pub palette: [[u8; 3]; 16],
    pub pixels: [u8; PORTRAIT_W * PORTRAIT_H],
}

#[inline]
fn dist_sq(a: [u8; 3], b: [u8; 3]) -> i64 {
    let dr = i64::from(a[0]) - i64::from(b[0]);
    let dg = i64::from(a[1]) - i64::from(b[1]);
    let db = i64::from(a[2]) - i64::from(b[2]);
    // Perceptual luma-weighted distance (preserves skin & eye contrast on RGB565)
    2 * dr * dr + 4 * dg * dg + 3 * db * db
}

#[inline]
fn snap_rgb565(c: [u8; 3]) -> [u8; 3] {
    rgb565_to_rgb888(rgb565(c[0], c[1], c[2]))
}

#[inline]
fn hex_char(v: u8) -> char {
    match v & 15 {
        0 => '.',
        1..=9 => (b'0' + (v & 15)) as char,
        10..=15 => (b'a' + ((v & 15) - 10)) as char,
        _ => '.',
    }
}

#[inline]
fn parse_hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'.' | b'0' => Some(0),
        b'1'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(10 + (c - b'a')),
        b'A'..=b'F' => Some(10 + (c - b'A')),
        _ => None,
    }
}

/// Convert a cropped RGB24 bust image into a pixel-cleaned, palette-optimized 48x48 `.px` portrait:
/// 1. Border flood-fill background segmentation (index 0 transparent, zero navy box halo)
/// 2. Tight bust auto-crop (head-to-shoulders framing anchored cleanly to bottom)
/// 3. Sharp area-averaged 48x48 resampling
/// 4. Perceptual k-means 14-color RGB565 palette optimization + reserved dark ink (index 1)
/// 5. Despeckle + 1-px silhouette ink contour pass for crisp 16-bit PC-98 / Black Wings readability
pub fn quantize_rgb_to_portrait(rgb: &[u8], w: usize, h: usize) -> Result<EditablePortrait, String> {
    if rgb.len() != w * h * 3 || w < 16 || h < 16 {
        return Err(format!("invalid RGB24 dimensions {w}x{h} (len={})", rgb.len()));
    }

    let px_at = |x: usize, y: usize| -> [u8; 3] {
        let o = (y * w + x) * 3;
        [rgb[o], rgb[o + 1], rgb[o + 2]]
    };

    // Estimate background color from the 4 corners
    let corners = [px_at(2, 2), px_at(w - 3, 2), px_at(2, h - 3), px_at(w - 3, h - 3)];
    let bg = [
        ((u32::from(corners[0][0]) + u32::from(corners[1][0]) + u32::from(corners[2][0]) + u32::from(corners[3][0])) / 4) as u8,
        ((u32::from(corners[0][1]) + u32::from(corners[1][1]) + u32::from(corners[2][1]) + u32::from(corners[3][1])) / 4) as u8,
        ((u32::from(corners[0][2]) + u32::from(corners[1][2]) + u32::from(corners[2][2]) + u32::from(corners[3][2])) / 4) as u8,
    ];

    // Border flood-fill segmentation to separate background cleanly from dark hair/armor
    let mut is_bg = vec![false; w * h];
    let mut q = VecDeque::new();
    let bg_thresh: i64 = 1_800; // tight perceptual distance around uniform dark navy backdrop
    for x in 0..w {
        for y in [0, h - 1] {
            if dist_sq(px_at(x, y), bg) <= bg_thresh && !is_bg[y * w + x] {
                is_bg[y * w + x] = true;
                q.push_back((x, y));
            }
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            if dist_sq(px_at(x, y), bg) <= bg_thresh && !is_bg[y * w + x] {
                is_bg[y * w + x] = true;
                q.push_back((x, y));
            }
        }
    }
    while let Some((cx, cy)) = q.pop_front() {
        for (nx, ny) in [
            (cx.wrapping_sub(1), cy),
            (cx + 1, cy),
            (cx, cy.wrapping_sub(1)),
            (cx, cy + 1),
        ] {
            if nx < w && ny < h && !is_bg[ny * w + nx] && dist_sq(px_at(nx, ny), bg) <= bg_thresh {
                is_bg[ny * w + nx] = true;
                q.push_back((nx, ny));
            }
        }
    }

    // Find tight bounding box of foreground bust
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            if !is_bg[y * w + x] {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return Err("no foreground pixels found in portrait cell".into());
    }

    // Make square crop centered horizontally, anchored near bottom with slight head margin
    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let side = bw.max(bh);
    let pad = (side / 24).max(2);
    let crop_side = side + pad * 2;
    let cx = (min_x + max_x) / 2;
    let crop_x0 = cx as i32 - (crop_side as i32) / 2;
    let crop_y0 = (max_y as i32 + pad as i32) - crop_side as i32;

    // Area-averaged 48x48 resampling (only averaging opaque foreground samples!)
    let mut fg_mask = [false; PORTRAIT_W * PORTRAIT_H];
    let mut sampled = [[0u8; 3]; PORTRAIT_W * PORTRAIT_H];

    for py in 0..PORTRAIT_H {
        let sy0 = crop_y0 + (py as i32 * crop_side as i32) / PORTRAIT_H as i32;
        let sy1 = (crop_y0 + ((py + 1) as i32 * crop_side as i32) / PORTRAIT_H as i32).max(sy0 + 1);
        for px in 0..PORTRAIT_W {
            let sx0 = crop_x0 + (px as i32 * crop_side as i32) / PORTRAIT_W as i32;
            let sx1 = (crop_x0 + ((px + 1) as i32 * crop_side as i32) / PORTRAIT_W as i32).max(sx0 + 1);

            let (mut r_sum, mut g_sum, mut b_sum) = (0u64, 0u64, 0u64);
            let (mut fg_cnt, mut tot_cnt) = (0u64, 0u64);
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    tot_cnt += 1;
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        let idx = (sy as usize) * w + (sx as usize);
                        if !is_bg[idx] {
                            let c = px_at(sx as usize, sy as usize);
                            r_sum += u64::from(c[0]);
                            g_sum += u64::from(c[1]);
                            b_sum += u64::from(c[2]);
                            fg_cnt += 1;
                        }
                    }
                }
            }
            let oi = py * PORTRAIT_W + px;
            if fg_cnt * 2 >= tot_cnt.max(1) && fg_cnt > 0 {
                fg_mask[oi] = true;
                sampled[oi] = [
                    (r_sum / fg_cnt) as u8,
                    (g_sum / fg_cnt) as u8,
                    (b_sum / fg_cnt) as u8,
                ];
            }
        }
    }

    // Morphological despeckle on foreground mask (remove 1-px islands & fill 1-px pinholes)
    let orig_mask = fg_mask;
    for y in 1..PORTRAIT_H - 1 {
        for x in 1..PORTRAIT_W - 1 {
            let i = y * PORTRAIT_W + x;
            let n = usize::from(orig_mask[i - 1])
                + usize::from(orig_mask[i + 1])
                + usize::from(orig_mask[i - PORTRAIT_W])
                + usize::from(orig_mask[i + PORTRAIT_W]);
            if orig_mask[i] && n <= 1 {
                fg_mask[i] = false;
            } else if !orig_mask[i] && n == 4 {
                fg_mask[i] = true;
                // Copy average of neighbors
                let mut rs = 0u32;
                let mut gs = 0u32;
                let mut bs = 0u32;
                for ni in [i - 1, i + 1, i - PORTRAIT_W, i + PORTRAIT_W] {
                    rs += u32::from(sampled[ni][0]);
                    gs += u32::from(sampled[ni][1]);
                    bs += u32::from(sampled[ni][2]);
                }
                sampled[i] = [(rs / 4) as u8, (gs / 4) as u8, (bs / 4) as u8];
            }
        }
    }

    // Collect foreground colors (excluding silhouette perimeter which will get clean dark ink)
    let mut fg_colors: Vec<[u8; 3]> = Vec::new();
    for i in 0..PORTRAIT_W * PORTRAIT_H {
        if fg_mask[i] {
            fg_colors.push(sampled[i]);
        }
    }
    if fg_colors.is_empty() {
        return Err("empty resampled portrait".into());
    }

    // Deterministic farthest-point seeding + 16-iteration perceptual k-means for 14 colors (indices 2..16)
    let mut palette = [[0u8; 3]; 16];
    palette[0] = [0, 0, 0];       // index 0: transparent
    palette[1] = [18, 14, 28];    // index 1: crisp PC-98 dark ink outline

    // Seed index 2 with brightest highlight (preserves eye speculars & gold clasps!)
    let mut brightest = fg_colors[0];
    let mut max_luma = 0u32;
    for &c in &fg_colors {
        let l = u32::from(c[0]) * 2 + u32::from(c[1]) * 4 + u32::from(c[2]);
        if l > max_luma {
            max_luma = l;
            brightest = c;
        }
    }
    palette[2] = brightest;

    for k in 3..16 {
        let mut best_c = fg_colors[0];
        let mut best_d = -1i64;
        for &c in &fg_colors {
            let mut min_d = i64::MAX;
            for j in 1..k {
                let d = dist_sq(c, palette[j]);
                if d < min_d {
                    min_d = d;
                }
            }
            if min_d > best_d {
                best_d = min_d;
                best_c = c;
            }
        }
        palette[k] = best_c;
    }

    // Refine indices 2..16 via k-means
    for _iter in 0..16 {
        let mut sums = [[0u64; 3]; 16];
        let mut counts = [0u64; 16];
        for &c in &fg_colors {
            let mut best_i = 1usize;
            let mut best_d = i64::MAX;
            for k in 1..16 {
                let d = dist_sq(c, palette[k]);
                if d < best_d {
                    best_d = d;
                    best_i = k;
                }
            }
            sums[best_i][0] += u64::from(c[0]);
            sums[best_i][1] += u64::from(c[1]);
            sums[best_i][2] += u64::from(c[2]);
            counts[best_i] += 1;
        }
        for k in 2..16 {
            if counts[k] > 0 {
                palette[k] = [
                    (sums[k][0] / counts[k]) as u8,
                    (sums[k][1] / counts[k]) as u8,
                    (sums[k][2] / counts[k]) as u8,
                ];
            }
        }
    }

    // Snap learned palette to exact RGB565 and sort indices 2..16 by luma for clean readability
    for k in 1..16 {
        palette[k] = snap_rgb565(palette[k]);
    }
    palette[2..16].sort_by_key(|c| u32::from(c[0]) * 2 + u32::from(c[1]) * 4 + u32::from(c[2]));

    // Map every pixel to nearest palette entry (no noisy dither on faces!)
    let mut pixels = [0u8; PORTRAIT_W * PORTRAIT_H];
    for i in 0..PORTRAIT_W * PORTRAIT_H {
        if !fg_mask[i] {
            continue;
        }
        let c = sampled[i];
        let mut best_i = 1u8;
        let mut best_d = i64::MAX;
        for k in 1..16 {
            let d = dist_sq(c, palette[k]);
            if d < best_d {
                best_d = d;
                best_i = k as u8;
            }
        }
        pixels[i] = best_i;
    }

    // Enforce crisp 1-pixel dark ink contour (index 1) around outer bust perimeter (top/sides)
    // to eliminate any dark-navy anti-aliased fringe and sharpen PC-98 silhouette readability
    let pre_outline = pixels;
    for y in 0..PORTRAIT_H - 1 {
        for x in 0..PORTRAIT_W {
            let i = y * PORTRAIT_W + x;
            if pre_outline[i] == 0 {
                continue;
            }
            let edge = x == 0
                || x + 1 == PORTRAIT_W
                || y == 0
                || pre_outline[i - 1] == 0
                || pre_outline[i + 1] == 0
                || pre_outline[i - PORTRAIT_W] == 0;
            if edge {
                pixels[i] = 1;
            }
        }
    }

    // Despeckle isolated single-pixel color glitches inside solid areas
    let pre_clean = pixels;
    for y in 1..PORTRAIT_H - 1 {
        for x in 1..PORTRAIT_W - 1 {
            let i = y * PORTRAIT_W + x;
            let c = pre_clean[i];
            if c <= 1 {
                continue;
            }
            let nb = [
                pre_clean[i - 1],
                pre_clean[i + 1],
                pre_clean[i - PORTRAIT_W],
                pre_clean[i + PORTRAIT_W],
            ];
            if nb[0] == nb[1] && nb[1] == nb[2] && nb[2] == nb[3] && nb[0] != c && nb[0] > 1 {
                pixels[i] = nb[0];
            }
        }
    }

    Ok(EditablePortrait { palette, pixels })
}

/// Curated 16-color RGB888 boss palette (matches `PAL_BOSS` slot 7 in `art.rs`):
/// covers both Bramble Warden (warm bark, moss vines, crimson core) and
/// Sanctuary Aegis (obsidian blue-steel, bronze/royal gold, winged feathers, azure crystal).
pub const PAL_BOSS_RGB: [[u8; 3]; 16] = [
    [0, 0, 0],       // 0: transparent
    [14, 10, 20],    // 1: crisp dark outline
    [54, 36, 28],    // 2: dark bark / wing shadow
    [102, 72, 48],   // 3: mid bark / warm feather
    [158, 118, 82],  // 4: lit bark / pale feather
    [42, 92, 48],    // 5: moss vine dark
    [96, 162, 74],   // 6: moss vine bright
    [54, 62, 82],    // 7: obsidian blue-steel dark
    [106, 118, 142], // 8: steel armor mid
    [166, 178, 200], // 9: bright steel highlight
    [164, 112, 40],  // A: antique bronze-gold
    [226, 176, 68],  // B: royal gold trim / sword / halo
    [255, 232, 134], // C: bright gold gleam
    [216, 44, 48],   // D: crimson core / glowing eyes
    [72, 178, 248],  // E: azure Aegis crystal
    [255, 250, 232], // F: pure white glint
];

/// Quantize a cropped RGB24 boss illustration onto a fixed 16-color RGB565 palette (`48x48` 4bpp `.px`),
/// with border flood-fill transparency, bottom-anchored square crop, despeckling, and crisp 1-px ink contour.
pub fn quantize_rgb_to_fixed_palette_px(
    rgb: &[u8],
    w: usize,
    h: usize,
    fixed_pal: &[[u8; 3]; 16],
) -> Result<EditablePortrait, String> {
    if rgb.len() != w * h * 3 || w < 16 || h < 16 {
        return Err(format!("invalid RGB24 dimensions {w}x{h}"));
    }
    let px_at = |x: usize, y: usize| -> [u8; 3] {
        let o = (y * w + x) * 3;
        [rgb[o], rgb[o + 1], rgb[o + 2]]
    };
    let corners = [px_at(2, 2), px_at(w - 3, 2), px_at(2, h - 3), px_at(w - 3, h - 3)];
    let bg = [
        ((u32::from(corners[0][0]) + u32::from(corners[1][0]) + u32::from(corners[2][0]) + u32::from(corners[3][0])) / 4) as u8,
        ((u32::from(corners[0][1]) + u32::from(corners[1][1]) + u32::from(corners[2][1]) + u32::from(corners[3][1])) / 4) as u8,
        ((u32::from(corners[0][2]) + u32::from(corners[1][2]) + u32::from(corners[2][2]) + u32::from(corners[3][2])) / 4) as u8,
    ];

    let mut is_bg = vec![false; w * h];
    let mut q = VecDeque::new();
    let bg_thresh: i64 = 1_600;
    for x in 0..w {
        for y in [0, h - 1] {
            if dist_sq(px_at(x, y), bg) <= bg_thresh && !is_bg[y * w + x] {
                is_bg[y * w + x] = true;
                q.push_back((x, y));
            }
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            if dist_sq(px_at(x, y), bg) <= bg_thresh && !is_bg[y * w + x] {
                is_bg[y * w + x] = true;
                q.push_back((x, y));
            }
        }
    }
    while let Some((cx, cy)) = q.pop_front() {
        for (nx, ny) in [
            (cx.wrapping_sub(1), cy),
            (cx + 1, cy),
            (cx, cy.wrapping_sub(1)),
            (cx, cy + 1),
        ] {
            if nx < w && ny < h && !is_bg[ny * w + nx] && dist_sq(px_at(nx, ny), bg) <= bg_thresh {
                is_bg[ny * w + nx] = true;
                q.push_back((nx, ny));
            }
        }
    }

    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            if !is_bg[y * w + x] {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return Err("no foreground pixels found in boss cell".into());
    }

    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let side = bw.max(bh);
    let pad = (side / 36).max(2);
    let crop_side = side + pad * 2;
    let cx = (min_x + max_x) / 2;
    let crop_x0 = cx as i32 - (crop_side as i32) / 2;
    let crop_y0 = (max_y as i32 + pad as i32) - crop_side as i32;

    let mut palette = *fixed_pal;
    for k in 1..16 {
        palette[k] = snap_rgb565(palette[k]);
    }

    let mut fg_mask = [false; PORTRAIT_W * PORTRAIT_H];
    let mut pixels = [0u8; PORTRAIT_W * PORTRAIT_H];
    for py in 0..PORTRAIT_H {
        let sy0 = crop_y0 + (py as i32 * crop_side as i32) / PORTRAIT_H as i32;
        let sy1 = (crop_y0 + ((py + 1) as i32 * crop_side as i32) / PORTRAIT_H as i32).max(sy0 + 1);
        for px in 0..PORTRAIT_W {
            let sx0 = crop_x0 + (px as i32 * crop_side as i32) / PORTRAIT_W as i32;
            let sx1 = (crop_x0 + ((px + 1) as i32 * crop_side as i32) / PORTRAIT_W as i32).max(sx0 + 1);

            let (mut r_sum, mut g_sum, mut b_sum) = (0u64, 0u64, 0u64);
            let (mut fg_cnt, mut tot_cnt) = (0u64, 0u64);
            // Track any strong crimson/azure accent inside the cell so eyes/gems don't wash out!
            let mut vivid_override: Option<u8> = None;
            let mut vivid_score = 0i32;

            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    tot_cnt += 1;
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        let idx = (sy as usize) * w + (sx as usize);
                        if !is_bg[idx] {
                            let c = px_at(sx as usize, sy as usize);
                            r_sum += u64::from(c[0]);
                            g_sum += u64::from(c[1]);
                            b_sum += u64::from(c[2]);
                            fg_cnt += 1;
                            let red_s = i32::from(c[0]) - i32::from(c[1]).max(i32::from(c[2]));
                            let blue_s = i32::from(c[2]) + i32::from(c[1]) / 2 - i32::from(c[0]) * 2;
                            if red_s > 90 && red_s > vivid_score {
                                vivid_score = red_s;
                                vivid_override = Some(13); // crimson core/eyes
                            } else if blue_s > 130 && blue_s > vivid_score {
                                vivid_score = blue_s;
                                vivid_override = Some(14); // azure crystal
                            }
                        }
                    }
                }
            }
            let oi = py * PORTRAIT_W + px;
            if fg_cnt * 3 >= tot_cnt.max(1) && fg_cnt > 0 {
                fg_mask[oi] = true;
                if let Some(ov) = vivid_override {
                    pixels[oi] = ov;
                } else {
                    let avg = [
                        (r_sum / fg_cnt) as u8,
                        (g_sum / fg_cnt) as u8,
                        (b_sum / fg_cnt) as u8,
                    ];
                    let mut best_i = 1u8;
                    let mut best_d = i64::MAX;
                    for k in 1..16 {
                        let d = dist_sq(avg, palette[k]);
                        if d < best_d {
                            best_d = d;
                            best_i = k as u8;
                        }
                    }
                    pixels[oi] = best_i;
                }
            }
        }
    }

    // Despeckle isolated 1-px noise
    let pre = pixels;
    for y in 1..PORTRAIT_H - 1 {
        for x in 1..PORTRAIT_W - 1 {
            let i = y * PORTRAIT_W + x;
            let n_fg = usize::from(pre[i - 1] != 0)
                + usize::from(pre[i + 1] != 0)
                + usize::from(pre[i - PORTRAIT_W] != 0)
                + usize::from(pre[i + PORTRAIT_W] != 0);
            if pre[i] != 0 && n_fg <= 1 {
                pixels[i] = 0;
            }
        }
    }

    // Crisp outer dark ink contour around opaque silhouette (only on dark edge pixels, preserving bright gold halo/blade tips!)
    let pre_out = pixels;
    for y in 0..PORTRAIT_H {
        for x in 0..PORTRAIT_W {
            let i = y * PORTRAIT_W + x;
            let c = pre_out[i];
            if c == 0 || c == 11 || c == 12 || c == 13 || c == 14 || c == 15 {
                continue;
            }
            let edge = x == 0
                || x + 1 == PORTRAIT_W
                || y == 0
                || y + 1 == PORTRAIT_H
                || pre_out[i - 1] == 0
                || pre_out[i + 1] == 0
                || pre_out[i - PORTRAIT_W] == 0
                || pre_out[i + PORTRAIT_W] == 0;
            if edge {
                pixels[i] = 1;
            }
        }
    }

    let _ = fg_mask;
    Ok(EditablePortrait { palette, pixels })
}

/// Split a 48x48 `.px` image into 9 row-major 16x16 4bpp sprite tiles (`9 * 128 = 1,152 B`).
pub fn split_48x48_to_sprites(p: &EditablePortrait) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 * 128);
    for ty in 0..3 {
        for tx in 0..3 {
            let mut tile = [0u8; 128];
            for sy in 0..16 {
                let gy = ty * 16 + sy;
                for sx in 0..8 {
                    let gx = tx * 16 + sx * 2;
                    let hi = p.pixels[gy * PORTRAIT_W + gx] & 0x0F;
                    let lo = p.pixels[gy * PORTRAIT_W + gx + 1] & 0x0F;
                    tile[sy * 8 + sx] = (hi << 4) | lo;
                }
            }
            out.extend_from_slice(&tile);
        }
    }
    out
}

/// Serialize an `EditablePortrait` to human-editable `.px` text format.
pub fn format_px(p: &EditablePortrait, title: &str) -> String {
    let mut s = String::with_capacity(4096);
    s.push_str(&format!("# LittleSorcery 48x48 4bpp Portrait: {title}\n"));
    s.push_str("size 48 48\n");
    for (idx, c) in p.palette.iter().enumerate() {
        s.push_str(&format!(
            "pal {:x} {:02x}{:02x}{:02x}\n",
            idx, c[0], c[1], c[2]
        ));
    }
    s.push_str("---\n");
    for y in 0..PORTRAIT_H {
        for x in 0..PORTRAIT_W {
            s.push(hex_char(p.pixels[y * PORTRAIT_W + x]));
        }
        s.push('\n');
    }
    s
}

/// Parse an editable `.px` file back into an `EditablePortrait`.
pub fn parse_px(src: &str) -> Result<EditablePortrait, String> {
    let mut palette = [[0u8; 3]; 16];
    let mut pixels = [0u8; PORTRAIT_W * PORTRAIT_H];
    let mut in_grid = false;
    let mut row_idx = 0usize;

    for raw_line in src.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !in_grid {
            if line == "---" {
                in_grid = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("pal ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() < 2 {
                    return Err(format!("bad pal line: {line}"));
                }
                let idx = usize::from_str_radix(parts[0], 16)
                    .map_err(|_| format!("bad pal index: {}", parts[0]))?;
                if idx >= 16 || parts[1].len() != 6 {
                    return Err(format!("bad pal entry: {line}"));
                }
                let r = u8::from_str_radix(&parts[1][0..2], 16).map_err(|_| "bad hex r")?;
                let g = u8::from_str_radix(&parts[1][2..4], 16).map_err(|_| "bad hex g")?;
                let b = u8::from_str_radix(&parts[1][4..6], 16).map_err(|_| "bad hex b")?;
                palette[idx] = [r, g, b];
            }
        } else {
            if row_idx >= PORTRAIT_H {
                break;
            }
            let bytes = line.as_bytes();
            if bytes.len() != PORTRAIT_W {
                return Err(format!(
                    "portrait row {row_idx} width {} != {PORTRAIT_W}",
                    bytes.len()
                ));
            }
            for x in 0..PORTRAIT_W {
                let v = parse_hex_nibble(bytes[x])
                    .ok_or_else(|| format!("bad pixel char at ({x},{row_idx})"))?;
                pixels[row_idx * PORTRAIT_W + x] = v;
            }
            row_idx += 1;
        }
    }
    if row_idx != PORTRAIT_H {
        return Err(format!("portrait has {row_idx} rows, expected {PORTRAIT_H}"));
    }
    Ok(EditablePortrait { palette, pixels })
}

/// Encode a parsed `.px` portrait into a 1,200-byte `SEC_PORTRAITS` binary record.
pub fn encode_portrait_record(id: u16, mood: u8, p: &EditablePortrait) -> [u8; PORTRAIT_RECORD_BYTES] {
    let mut rec = [0u8; PORTRAIT_RECORD_BYTES];
    rec[0..2].copy_from_slice(&id.to_le_bytes());
    rec[2] = PORTRAIT_W as u8;
    rec[3] = PORTRAIT_H as u8;
    rec[4] = mood;
    rec[5] = 1; // bit 0: index 0 is transparent

    for (i, c) in p.palette.iter().enumerate() {
        let px = rgb565(c[0], c[1], c[2]).to_le_bytes();
        let o = PORTRAIT_HEADER_BYTES + i * 2;
        rec[o] = px[0];
        rec[o + 1] = px[1];
    }

    let pix_off = PORTRAIT_HEADER_BYTES + PALETTE_BYTES;
    for i in 0..PORTRAIT_PIXELS_BYTES {
        let hi = p.pixels[i * 2] & 0x0F;
        let lo = p.pixels[i * 2 + 1] & 0x0F;
        rec[pix_off + i] = (hi << 4) | lo;
    }
    rec
}

/// Write an integer-scaled preview PNG (e.g., `scale = 4` -> 192x192) over dark dialogue backdrop.
pub fn write_portrait_preview_png(p: &EditablePortrait, scale: usize, out_path: &Path) -> Result<(), String> {
    let sw = PORTRAIT_W * scale;
    let sh = PORTRAIT_H * scale;
    let mut rgb = vec![0u8; sw * sh * 3];
    let bg = rgb565_to_rgb888(0x0842); // exact dialogue portrait window backdrop
    for y in 0..PORTRAIT_H {
        for x in 0..PORTRAIT_W {
            let idx = p.pixels[y * PORTRAIT_W + x] as usize;
            let col = if idx == 0 {
                bg
            } else {
                snap_rgb565(p.palette[idx])
            };
            for dy in 0..scale {
                for dx in 0..scale {
                    let o = ((y * scale + dy) * sw + (x * scale + dx)) * 3;
                    rgb[o] = col[0];
                    rgb[o + 1] = col[1];
                    rgb[o + 2] = col[2];
                }
            }
        }
    }
    write_png_rgb(out_path, sw as u32, sh as u32, &rgb)
}

pub fn load_px_file(path: &Path) -> Result<EditablePortrait, String> {
    let src = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_px(&src)
}
