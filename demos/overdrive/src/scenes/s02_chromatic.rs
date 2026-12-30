//! Scene 2 — CHROMATIC (320x224, 22.5 s)
//!
//! Full-viewport multi-layer plasma, concentric ripple interference,
//! sine-wave synthesis, and beat-synced 256-entry RGB565 palette cycling.

use crate::math::{isqrt, sin256};
use crate::palette::{PAL_CHROMATIC_A, PAL_CHROMATIC_B, build_gradient};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

// Scratch layout:
// [0..17920]: 160x112 precomputed radial distance table (u8) for fast concentric ripples.
const RW: usize = 160;
const RH: usize = 112;

pub fn init(ctx: &mut SceneCtx) {
    build_gradient(&PAL_CHROMATIC_A, &mut ctx.palette);
    for y in 0..RH {
        let dy = y as i32 - (RH as i32 / 2);
        for x in 0..RW {
            let dx = x as i32 - (RW as i32 / 2);
            let d = isqrt((dx * dx + dy * dy) as u32);
            ctx.scratch[y * RW + x] = (d * 3).min(255) as u8;
        }
    }
}

pub fn prepare(ctx: &mut SceneCtx, ft: &FrameTime) {
    // Switch palette theme on bar 6 (halfway through scene) for dramatic color evolution
    let stops = if ft.scene_bar < 6 {
        &PAL_CHROMATIC_A
    } else {
        &PAL_CHROMATIC_B
    };
    build_gradient(stops, &mut ctx.palette);
    // Subtle beat-reactive luminance lift on kick hits
    if ft.kick_env > 96 {
        let boost = (ft.kick_env - 96) >> 3;
        for c in ctx.palette.iter_mut() {
            let r = ((*c >> 11) + boost as u16).min(31);
            let g = (((*c >> 5) & 0x3F) + (boost as u16 * 2)).min(63);
            let b = ((*c & 0x1F) + boost as u16).min(31);
            *c = (r << 11) | (g << 5) | b;
        }
    }
}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    let t1 = (ft.scene_ms / 14) as u8;
    let t2 = (ft.scene_ms / 22) as u8;
    let t3 = (ft.scene_ms / 9) as u8;
    let pal_shift = (ft.scene_ms / 16) as u8;

    let ry = ((ly >> 1) as usize).min(RH - 1);
    let r_off = ry * RW;

    // Moving secondary ripple center (orbiting smoothly)
    let cx2 = 80 + ((sin256(t2) * 36) >> 14);
    let cy2 = 56 + ((sin256(t2.wrapping_add(64)) * 28) >> 14);
    let dy2 = (ry as i32 - cy2).abs();

    let y_wave = sin256((ly as u8).wrapping_mul(2).wrapping_add(t1)) >> 7;
    let y_diag = (ly as u8).wrapping_add(t2);

    // Evaluate plasma at 160 horizontal pairs (2x speedup on ARMv6-M, smooth low-freq gradients)
    let pal = &ctx.palette;
    let r_slice = &ctx.scratch[r_off..r_off + RW];
    let t1x2 = t1.wrapping_mul(2);
    for rx in 0..RW {
        let r1 = r_slice[rx];
        let v_ripple = sin256(r1.wrapping_mul(2).wrapping_sub(t3)) >> 7;

        let dx2 = (rx as i32 - cx2).abs();
        let d2 = if dx2 > dy2 {
            dx2 + (dy2 >> 1)
        } else {
            dy2 + (dx2 >> 1)
        } as u8;
        let v_inter = sin256(d2.wrapping_mul(4).wrapping_sub(t1x2)) >> 7;

        let v_x = sin256(((rx << 1) as u8).wrapping_add(t2)) >> 7;
        let v_diag = sin256((rx as u8).wrapping_add(y_diag)) >> 7;

        let sum = ((y_wave + v_x + v_ripple + v_inter + v_diag) >> 2) as u8;
        let col = pal[sum.wrapping_add(pal_shift) as usize];
        row[rx * 2] = col;
        row[rx * 2 + 1] = col;
    }
}
