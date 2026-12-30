//! Scene 8 — GREETINGS & Outro (320x320, 30.0 s)
//!
//! Calm starfield, aurora raster ribbons, respectful spotlight credits for all
//! LittleDOʳS ecosystem projects, and the closing manifesto card.

use crate::font::draw_text_line;
use crate::math::{Rng, add_rgb565, rgb565, scale_rgb565, sin256};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

const NUM_STARS: usize = 96;

const GREETING_COUNT: usize = 9;

fn greeting(slot: usize) -> (&'static [u8], &'static [u8]) {
    match slot {
        0 => (crate::a4!(b"LITTLEDO^S"), crate::a4!(b"PURE RUST EMBEDDED OS")),
        1 => (crate::a4!(b"LITTLECORE"), crate::a4!(b"FOUNDATION RUNTIME")),
        2 => (crate::a4!(b"LITTLECORE-LITTLEFS"), crate::a4!(b"BOUNDED FLASH STORAGE")),
        3 => (crate::a4!(b"LITTWREN"), crate::a4!(b"SCRIPTING IN SMALL RAM")),
        4 => (crate::a4!(b"LITTLEIME"), crate::a4!(b"COMPACT INPUT METHOD")),
        5 => (crate::a4!(b"TINYCYW43"), crate::a4!(b"PURE RUST WI-FI DRIVER")),
        6 => (crate::a4!(b"TINYBLE"), crate::a4!(b"PURE RUST BLE STACK")),
        7 => (crate::a4!(b"TINYTLS"), crate::a4!(b"NO_STD TLS 1.3 ENGINE")),
        _ => (crate::a4!(b"SISKA TECH LAB."), crate::a4!(b"GREETINGS TO ALL SCENERS")),
    }
}

/// The mark of Siska Tech Lab., 50 x 50: rectangles as x, y, width, height.
const MARK: [[u8; 4]; 16] = [
    [7, 7, 36, 4], [7, 39, 36, 4], [7, 11, 4, 28], [39, 11, 4, 28],
    [14, 0, 4, 7], [14, 43, 4, 7], [0, 14, 7, 4], [43, 14, 7, 4],
    [23, 0, 4, 7], [23, 43, 4, 7], [0, 23, 7, 4], [43, 23, 7, 4],
    [32, 0, 4, 7], [32, 43, 4, 7], [0, 32, 7, 4], [43, 32, 7, 4],
];

pub fn init(ctx: &mut SceneCtx) {
    let mut rng = Rng::new(0x0008_CAFE);
    for i in 0..NUM_STARS {
        let x = (rng.next_u32() % 320) as u16;
        let y = (rng.next_u32() % 320) as usize;
        let speed = (i % 3) as u8;
        let base = y * 2;
        ctx.scratch[base] = (x & 0xFF) as u8;
        ctx.scratch[base + 1] = ((x >> 8) as u8) | (speed << 4) | 0x80;
    }
}

pub fn prepare(_ctx: &mut SceneCtx, _ft: &FrameTime) {}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    let y = ly as i32;
    let ms = ft.scene_ms;

    // Deep starlight navy gradient + aurora ribbons (computed ONCE per scanline!)
    let bg_b = (12 + ((ly as u32 * 22) >> 8)) as u8;
    let bg_g = (6 + ((ly as u32 * 10) >> 8)) as u8;
    let mut line_bg = rgb565(4, bg_g, bg_b);

    let t = (ms / 28) as u8;
    for r in 0..2u8 {
        let center = if r == 0 {
            58 + ((sin256(t) * 18) >> 14)
        } else {
            262 + ((sin256(t.wrapping_add(128)) * 18) >> 14)
        };
        let dy = (y - center).abs();
        if dy < 16 {
            let inten = ((16 - dy) * 10) as u8;
            let col = if r == 0 {
                rgb565(inten >> 2, inten, inten)
            } else {
                rgb565(inten, ((inten as u16 * 165) >> 8) as u8, inten >> 1)
            };
            line_bg = add_rgb565(line_bg, scale_rgb565(col, 140));
        }
    }
    row.fill(line_bg);

    // O(1) per-scanline drifting star lookup
    let s_off = (ly as usize) * 2;
    let hi = ctx.scratch[s_off + 1];
    if hi & 0x80 != 0 {
        let sx0 = (ctx.scratch[s_off] as u32) | (((hi & 0x0F) as u32) << 8);
        let layer = ((hi >> 4) & 3) as u32;
        let sx = ((sx0 + (ms / 24) * (layer + 1)) % 320) as usize;
        let star_c = match layer {
            0 => rgb565(80, 105, 140),
            1 => rgb565(150, 195, 225),
            _ => rgb565(235, 245, 255),
        };
        row[sx] = add_rgb565(row[sx], star_c);
    }

    // Bars 0..11 (0..22,500 ms): Cycle through the 9 ecosystem project greetings (2.5 s each)
    if ms < 22_500 {
        let slot = ((ms / 2_500) as usize).min(GREETING_COUNT - 1);
        let local_ms = ms % 2_500;
        let alpha = if local_ms < 350 {
            ((local_ms * 255) / 350) as u8
        } else if local_ms > 2_150 {
            (((2_500 - local_ms) * 255) / 350) as u8
        } else {
            255
        };

        // Header label
        if y >= 88 && y < 104 {
            draw_text_line(
                row,
                y,
                crate::a4!(b"GREETINGS TO"),
                88,
                1,
                rgb565(130, 215, 235),
                Some(rgb565(4, 8, 18)),
            );
        }

        let (name, sub) = greeting(slot);
        let scale = if name.len() > 12 { 1 } else { 2 };
        let name_top = if scale == 2 { 132 } else { 140 };
        let name_col = scale_rgb565(rgb565(255, 242, 200), alpha);
        let sub_col = scale_rgb565(rgb565(150, 225, 240), alpha);
        draw_text_line(row, y, name, name_top, scale, name_col, Some(rgb565(8, 8, 22)));
        draw_text_line(row, y, sub, 174, 1, sub_col, Some(rgb565(6, 8, 18)));
        if slot == GREETING_COUNT - 1 {
            for [mx, my, w, h] in MARK {
                let (top, left) = (196 + i32::from(my), 135 + usize::from(mx));
                if (top..top + i32::from(h)).contains(&y) {
                    row[left..left + usize::from(w)].fill(scale_rgb565(rgb565(101, 214, 188), alpha));
                }
            }
        }
    } else {
        // Bars 12..15 (22,500..30,000 ms): Final closing manifesto card
        let local_ms = ms - 22_500;
        let alpha = if local_ms < 600 {
            ((local_ms * 255) / 600) as u8
        } else {
            255
        };
        let gold = scale_rgb565(rgb565(255, 220, 128), alpha);
        let white = scale_rgb565(rgb565(245, 250, 255), alpha);
        let cyan = scale_rgb565(rgb565(120, 230, 255), alpha);
        let sh = Some(rgb565(6, 8, 20));

        draw_text_line(row, y, crate::a4!(b"SMALL MACHINE."), 104, 2, white, sh);
        draw_text_line(row, y, crate::a4!(b"BIG IDEAS."), 132, 2, gold, sh);
        draw_text_line(row, y, crate::a4!(b"POWERED BY LITTLEDO^S."), 182, 1, cyan, sh);
        draw_text_line(row, y, crate::a4!(b"BUILT IN RUST."), 202, 1, white, sh);
    }
}
