//! Scene 4 — HYPERSPACE (320x200, 30.0 s)
//!
//! Bars 0..7: Polar texture-mapped hyperspace tunnel (quadrant LUT + fog core).
//! Bars 8..15: Infinite fixed-point Rotozoomer with beat-synced zoom & spin pulses.

use crate::math::{atan2_256, cos256, isqrt, scale_rgb565, sin256};
use crate::palette::{PAL_HYPERSPACE, build_gradient};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

// Scratch layout:
// [0..4096]:      64x64 procedural neon circuit/checker texture (palette indices)
// [4096..12096]:  80x50 quadrant polar LUT: [angle_u8, depth_u8] (8,000 B)
const TEX_OFF: usize = 0;
const LUT_OFF: usize = 4096;
const QW: usize = 80;
const QH: usize = 50;

pub fn init(ctx: &mut SceneCtx) {
    build_gradient(&PAL_HYPERSPACE, &mut ctx.palette);

    // Procedural 64x64 neon tech-grid & glowing energy texture
    for y in 0..64usize {
        for x in 0..64usize {
            let border = x < 3 || y < 3 || x == 32 || y == 32;
            let checker = ((x >> 4) ^ (y >> 4)) & 1;
            let diag = ((x + y) & 15) == 0;
            let val = if border {
                128u8 // bright cyan/white highlight
            } else if diag {
                192u8 // magenta energy trace
            } else if checker != 0 {
                64u8.wrapping_add(((x ^ y) & 31) as u8)
            } else {
                24u8.wrapping_add(((x & 15) * 2) as u8)
            };
            ctx.scratch[TEX_OFF + y * 64 + x] = val;
        }
    }

    // Precompute quadrant (dx = 0..80, dy = 0..50) polar LUT for 320x200 tunnel
    for qy in 0..QH {
        let dy = qy as i32 * 2 + 1;
        for qx in 0..QW {
            let dx = qx as i32 * 2 + 1;
            let dist = isqrt((dx * dx + dy * dy) as u32).max(2);
            let depth = (1600 / dist).min(255) as u8;
            let angle = atan2_256(dy, dx); // 0..64 in first quadrant
            let off = LUT_OFF + (qy * QW + qx) * 2;
            ctx.scratch[off] = angle;
            ctx.scratch[off + 1] = depth;
        }
    }
}

pub fn prepare(_ctx: &mut SceneCtx, _ft: &FrameTime) {}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    if ft.scene_bar < 8 {
        render_tunnel(ctx, ft, ly, row);
    } else {
        render_rotozoom(ctx, ft, ly, row);
    }
}

fn render_tunnel(ctx: &SceneCtx, ft: &FrameTime, ly: u16, row: &mut [u16; WIDTH]) {
    let ms = ft.scene_ms;
    // Beat-synced speed surge & gentle wobble of vanishing point
    let wobble_x = (sin256((ms / 24) as u8) * 18) >> 14;
    let wobble_y = (cos256((ms / 31) as u8) * 12) >> 14;
    let cx = 160 + wobble_x;
    let cy = 100 + wobble_y;

    let u_scroll = ((ms / 7) + (ft.kick_env as u32 >> 4)) as u8;
    let v_spin = (ms / 20) as u8;
    let pal_shift = (ms / 32) as u8;

    let dy = ly as i32 - cy;
    let qy = ((dy.abs() >> 1) as usize).min(QH - 1);
    let neg_y = dy < 0;
    let lut_row = &ctx.scratch[LUT_OFF + qy * QW * 2..LUT_OFF + (qy + 1) * QW * 2];
    let tex = &ctx.scratch[TEX_OFF..TEX_OFF + 4096];
    let pal = &ctx.palette;

    // 2px horizontal pairs (matches 80x50 quadrant LUT resolution -> 2x faster, zero loss!)
    for hx in 0..160usize {
        let dx = (hx as i32 * 2) - cx;
        let qx = ((dx.abs() >> 1) as usize).min(QW - 1);
        let a0 = lut_row[qx * 2];
        let depth = lut_row[qx * 2 + 1];

        let angle = if dx >= 0 {
            if !neg_y { a0 } else { 256u16.wrapping_sub(a0 as u16) as u8 }
        } else if !neg_y {
            128u8.wrapping_sub(a0)
        } else {
            128u8.wrapping_add(a0)
        };

        let tx = (angle.wrapping_add(v_spin) >> 2) as usize & 63;
        let ty = (depth.wrapping_add(u_scroll)) as usize & 63;
        let tex_idx = tex[(ty << 6) | tx];
        let mut col = pal[tex_idx.wrapping_add(pal_shift) as usize];

        if depth > 140 {
            let fog = 255u8.saturating_sub((depth - 140).saturating_mul(2));
            col = scale_rgb565(col, fog);
        }
        row[hx * 2] = col;
        row[hx * 2 + 1] = col;
    }
}

fn render_rotozoom(ctx: &SceneCtx, ft: &FrameTime, ly: u16, row: &mut [u16; WIDTH]) {
    let ms = ft.scene_ms.saturating_sub(15_000);
    let angle = ((ms / 18) as u8)
        .wrapping_add(28)
        .wrapping_add((sin256((ms / 40) as u8) >> 9) as u8);
    let base_zoom = 160 + ((sin256((ms / 22) as u8) * 90) >> 14);
    let zoom = (base_zoom - (ft.kick_env as i32 >> 2)).max(48);

    let ca = (cos256(angle) * zoom) >> 14;
    let sa = (sin256(angle) * zoom) >> 14;
    let ca2 = ca * 2;
    let sa2 = sa * 2;

    let dy = ly as i32 - 100;
    let mut u = ((ms as i32 * 2) << 8) + (-160 * ca - dy * sa);
    let mut v = ((ms as i32) << 8) + (-160 * sa + dy * ca);
    let pal_shift = ((ms / 28) as u8).wrapping_add(ft.kick_env >> 4);
    let tex = &ctx.scratch[TEX_OFF..TEX_OFF + 4096];
    let pal = &ctx.palette;

    for hx in 0..160usize {
        let tx = ((u >> 8) as usize) & 63;
        let ty = ((v >> 8) as usize) & 63;
        let idx = tex[(ty << 6) | tx];
        let c = pal[idx.wrapping_add(pal_shift) as usize];
        row[hx * 2] = c;
        row[hx * 2 + 1] = c;
        u += ca2;
        v += sa2;
    }
}
