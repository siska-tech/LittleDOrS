//! Scene 1 — AWAKENING (320x320, 22.5 s)
//!
//! CRT ignition beam, 3-layer parallax starfield, Amiga Copper Bars,
//! metallic LittleDOʳS logo, beat-synced OVERDRIVE title, and sine-wave scroller.

use crate::font::{draw_text_line, glyph};
use crate::math::{Rng, add_rgb565, rgb565, scale_rgb565, sin256};
use crate::palette::{PAL_COPPER, build_gradient};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

const NUM_STARS: usize = 120;
#[repr(align(4))]
struct AlignedScroll([u8; 150]);
static SCROLL_TEXT_A4: AlignedScroll = AlignedScroll(*b"    PROJECT OVERDRIVE  *  A LITTLEDO^S MEGADEMO  *  PURE RUST ON RP2350  *  128 BPM 6-CH SYNTH  *  SCANLINE DMA ENGINE  *  SMALL MACHINE, BIG IDEAS  *");

// Scratch layout:
// [0..640]:    320 rows * 2 bytes: per-row star descriptor (x_lo, x_hi_layer | valid_bit 0x80)
//              Up to 1 star per scanline -> O(1) lookup per scanline (zero loops, zero % 320)!

pub fn init(ctx: &mut SceneCtx) {
    build_gradient(&PAL_COPPER, &mut ctx.palette);
    let mut rng = Rng::new(0x1337_A001);
    for i in 0..NUM_STARS {
        let x = (rng.next_u32() % 320) as u16;
        let y = (rng.next_u32() % 320) as usize;
        let layer = (i % 3) as u8; // 0=far, 1=mid, 2=near
        let base = y * 2;
        ctx.scratch[base] = (x & 0xFF) as u8;
        ctx.scratch[base + 1] = ((x >> 8) as u8) | (layer << 4) | 0x80;
    }
}

pub fn prepare(_ctx: &mut SceneCtx, _ft: &FrameTime) {}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    let y = ly as i32;
    let ms = ft.scene_ms;

    // 0..1800 ms: CRT ignition horizontal beam expanding vertically
    if ms < 1_800 {
        let half_h = ((ms * 160) / 1_800).max(2) as i32;
        let dist = (y - 160).abs();
        if dist > half_h {
            row.fill(0);
            return;
        }
        if dist >= half_h - 2 {
            let edge = rgb565(180, 245, 255);
            row.fill(edge);
            return;
        }
    }

    // Deep obsidian vertical space gradient + 5 oscillating Amiga Copper Bars (computed ONCE per row!)
    let bg_b = (8 + ((ly as u32 * 18) >> 8)) as u8;
    let bg_r = (3 + ((ly as u32 * 8) >> 8)) as u8;
    let mut line_bg = rgb565(bg_r, 4, bg_b);

    let t = (ms / 12) as u8;
    let kick_boost = (ft.kick_env >> 3) as i32;
    for b in 0..5u8 {
        let phase = t.wrapping_add(b.wrapping_mul(42));
        let center = 160 + ((sin256(phase) * (96 + kick_boost)) >> 14);
        let dy = (y - center).abs();
        if dy < 12 {
            let intensity = 255 - (dy * 21) as u8;
            let bar_col = match b {
                0 => rgb565(intensity >> 2, intensity, intensity),
                1 => rgb565(intensity, ((intensity as u16 * 190) >> 8) as u8, intensity >> 2),
                2 => rgb565(intensity, intensity >> 2, intensity),
                3 => rgb565(intensity >> 3, intensity >> 1, intensity),
                _ => rgb565(intensity, intensity, intensity),
            };
            line_bg = add_rgb565(line_bg, scale_rgb565(bar_col, 180));
        }
    }
    row.fill(line_bg);

    // O(1) per-scanline 3-layer parallax starfield
    let s_off = (ly as usize) * 2;
    let hi = ctx.scratch[s_off + 1];
    if hi & 0x80 != 0 {
        let sx0 = (ctx.scratch[s_off] as u32) | (((hi & 0x0F) as u32) << 8);
        let layer = ((hi >> 4) & 3) as u32;
        let drift = (ms >> 3) * (layer + 1);
        let mut sx = (sx0 + 320 - (drift % 320)) as usize;
        if sx >= 320 {
            sx -= 320;
        }
        let star_col = match layer {
            0 => rgb565(90, 110, 150),
            1 => rgb565(170, 210, 240),
            _ => rgb565(255, 255, 255),
        };
        row[sx] = add_rgb565(row[sx], star_col);
        if layer == 2 && sx + 1 < WIDTH {
            row[sx + 1] = add_rgb565(row[sx + 1], rgb565(120, 180, 220));
        }
    }

    // LittleDOʳS Logo (appears after bar 1, 1.875 s)
    if ms >= 1_875 {
        let logo_top = 48;
        if y >= logo_top && y < logo_top + 28 {
            let shade_idx = (((y - logo_top) * 9 + (ms / 16) as i32) & 255) as usize;
            let logo_col = ctx.palette[shade_idx];
            draw_text_line(
                row,
                y,
                crate::a4!(b"LITTLEDO^S"),
                logo_top,
                3,
                logo_col,
                Some(rgb565(8, 12, 28)),
            );
        }
        if y >= 86 && y < 100 {
            draw_text_line(
                row,
                y,
                crate::a4!(b"PRESENTS"),
                86,
                1,
                rgb565(170, 220, 255),
                Some(rgb565(4, 8, 20)),
            );
        }
    }

    // Beat-synced OVERDRIVE title drop (from bar 4, 7.5 s)
    if ms >= 7_500 {
        let pulse = if ft.kick_env > 140 { 1 } else { 0 };
        let title_top = 132 - pulse;
        if y >= title_top && y < title_top + 36 {
            let pal_idx = (((y - title_top) * 7 + (ms / 10) as i32) & 255) as usize;
            let base_c = ctx.palette[pal_idx];
            let title_c = if ft.kick_env > 160 {
                add_rgb565(base_c, rgb565(80, 80, 80))
            } else {
                base_c
            };
            draw_text_line(
                row,
                y,
                crate::a4!(b"OVERDRIVE"),
                title_top,
                4,
                title_c,
                Some(rgb565(16, 4, 24)),
            );
        }
        if y >= 178 && y < 194 {
            draw_text_line(
                row,
                y,
                crate::a4!(b"RP2350 PURE RUST MEGADEMO"),
                178,
                1,
                rgb565(255, 215, 110),
                Some(rgb565(10, 6, 16)),
            );
        }
    }

    // Sine-wave scroller along bottom band (y = 236..296)
    if y >= 232 && y < 304 && ms >= 3_750 {
        let scroll_text = &SCROLL_TEXT_A4.0[..];
        let scroll_px = ((ms - 3_750) / 8) as i32;
        let char_w = 16i32; // 2x scale
        let first_char = scroll_px / char_w;
        let fine_x = scroll_px % char_w;
        let text_len = scroll_text.len() as i32;

        for ci in 0..22i32 {
            let idx = ((first_char + ci) % text_len) as usize;
            let ch = scroll_text[idx];
            if ch == b' ' {
                continue;
            }
            let cx = ci * char_w - fine_x;
            let wave_phase = ((cx >> 1) + (ms / 10) as i32) as u8;
            let cy = 260 + ((sin256(wave_phase) * 14) >> 14);
            let fy = y - cy;
            if fy < 0 || fy >= 16 {
                continue;
            }
            let bits = glyph(ch)[(fy >> 1) as usize];
            if bits == 0 {
                continue;
            }
            let col = ctx.palette[(((fy * 14) + (cx >> 1) + (ms / 12) as i32) & 255) as usize];
            for bx in 0..8i32 {
                if bits & (0x80 >> bx) != 0 {
                    let px0 = (cx + bx * 2).max(0);
                    let px1 = (cx + bx * 2 + 2).min(320);
                    for px in px0..px1 {
                        row[px as usize] = col;
                    }
                }
            }
        }
    }
}
