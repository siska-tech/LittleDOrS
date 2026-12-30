//! Scene 7 — OVERDRIVE Climax (320x200, 30.0 s)
//!
//! High-intensity composite climax combining:
//! - Live cellular Fire Effect rising from the bottom (kick-drum flare injection)
//! - Electric plasma sky backdrop
//! - 3 orbiting glowing Metaballs (inverse-square potential field)
//! - Rotating 3D wireframe octahedron crystal core
//! - Beat-reactive radial shockwave rings

use crate::math::{Mat3, RECIP_LUT, Rng, Vec3, add_rgb565, cos256, rgb565, scale_rgb565, sin256};
use crate::palette::{PAL_FIRE, build_gradient};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

// Scratch layout:
// [0..10240]:     160x64 cellular Fire heat buffer (10,240 B)
// [10240..10288]: 3D projected octahedron vertices & RNG state (48 B)
const FW: usize = 160;
const FH: usize = 64;
const FIRE_LEN: usize = FW * FH;

const CRYSTAL_VERTS: [Vec3; 6] = [
    Vec3::new(56, 0, 0),
    Vec3::new(-56, 0, 0),
    Vec3::new(0, 56, 0),
    Vec3::new(0, -56, 0),
    Vec3::new(0, 0, 56),
    Vec3::new(0, 0, -56),
];

const CRYSTAL_EDGES: [(usize, usize); 12] = [
    (0, 2), (0, 3), (0, 4), (0, 5),
    (1, 2), (1, 3), (1, 4), (1, 5),
    (2, 4), (4, 3), (3, 5), (5, 2),
];

// [10288..26288]: 160x100 wireframe overlay mask (16,000 B; total 26,288 B < 32,768 B)
const WIRE_OFF: usize = 10288;
const WW: usize = 160;
const WH: usize = 100;

pub fn init(ctx: &mut SceneCtx) {
    build_gradient(&PAL_FIRE, &mut ctx.palette);
    ctx.scratch[..FIRE_LEN].fill(0);
    let mut rng = Rng::new(0xDEAD_BEEF);
    // Pre-warm fire buffer for 52 steps so flames roar immediately from frame 1
    for _ in 0..52 {
        step_fire(&mut ctx.scratch[..FIRE_LEN], &mut rng, 28);
    }
    ctx.scratch[FIRE_LEN..FIRE_LEN + 4].copy_from_slice(&rng.0.to_le_bytes());
}

fn step_fire(buf: &mut [u8], rng: &mut Rng, kick_heat: u16) {
    for x in 0..FW {
        let r = (rng.next_u32() & 255) as u16;
        let h = (150 + (r >> 1) + kick_heat).min(255) as u8;
        buf[(FH - 1) * FW + x] = h;
        buf[(FH - 2) * FW + x] = h.saturating_sub(8);
    }
    for y in 0..FH - 2 {
        let row_dst = y * FW;
        let row_b1 = (y + 1) * FW;
        let row_b2 = (y + 2) * FW;
        for x in 0..FW {
            let xl = if x == 0 { FW - 1 } else { x - 1 };
            let xr = if x + 1 == FW { 0 } else { x + 1 };
            let sum = buf[row_b1 + xl] as u16
                + buf[row_b1 + x] as u16
                + buf[row_b1 + xr] as u16
                + buf[row_b2 + x] as u16;
            let avg = (sum >> 2) as u8;
            buf[row_dst + x] = avg.saturating_sub(3);
        }
    }
}

pub fn prepare(ctx: &mut SceneCtx, ft: &FrameTime) {
    // 1. Step cellular Fire simulation (bottom-to-top diffusion + cooling)
    let mut seed = u32::from_le_bytes([
        ctx.scratch[FIRE_LEN],
        ctx.scratch[FIRE_LEN + 1],
        ctx.scratch[FIRE_LEN + 2],
        ctx.scratch[FIRE_LEN + 3],
    ]);
    if seed == 0 {
        seed = 0x515A_0007;
    }
    let mut rng = Rng::new(seed);
    let kick_heat = (ft.kick_env >> 2) as u16;
    step_fire(&mut ctx.scratch[..FIRE_LEN], &mut rng, kick_heat);
    ctx.scratch[FIRE_LEN..FIRE_LEN + 4].copy_from_slice(&rng.0.to_le_bytes());

    // 2. Render rotating 3D crystal wireframe into [WIRE_OFF..WIRE_OFF + 16000]
    let wire = &mut ctx.scratch[WIRE_OFF..WIRE_OFF + WW * WH];
    wire.fill(0);
    let ms = ft.scene_ms;
    let mat = Mat3::from_euler((ms / 10) as u8, (ms / 7) as u8, (ms / 15) as u8);
    let zoom = 115 + ((ft.kick_env as i32) >> 3);
    let mut proj = [(0i32, 0i32); 6];
    for (i, &v) in CRYSTAL_VERTS.iter().enumerate() {
        let r = mat.mul_vec(v);
        let z = (r.z + 150).max(24);
        proj[i] = (80 + (r.x * zoom) / z, 46 + (r.y * zoom) / z);
    }
    for &(a, b) in &CRYSTAL_EDGES {
        draw_wire_line(wire, proj[a].0, proj[a].1, proj[b].0, proj[b].1);
    }
}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    let ms = ft.scene_ms;
    let y = ly as i32;
    let t = (ms / 12) as u8;

    // 3 orbiting metaball centers in 320x200 space
    let bx0 = 160 + ((sin256(t) * 76) >> 14);
    let by0 = 92 + ((cos256(t.wrapping_mul(2)) * 42) >> 14);
    let bx1 = 160 + ((cos256(t.wrapping_add(85)) * 68) >> 14);
    let by1 = 96 + ((sin256(t.wrapping_add(40)) * 48) >> 14);
    let bx2 = 160 + ((sin256(t.wrapping_add(170)) * 56) >> 14);
    let by2 = 88 + ((cos256(t.wrapping_add(120)) * 38) >> 14);

    let dy0 = (y - by0) * (y - by0);
    let dy1 = (y - by1) * (y - by1);
    let dy2 = (y - by2) * (y - by2);

    // Beat-reactive radial shockwave ring radius
    let ring_r = (ft.beat_frac as i32) * 3 / 4; // 0..191
    let ring_r2_lo = (ring_r - 4).max(0) * (ring_r - 4).max(0);
    let ring_r2_hi = (ring_r + 4) * (ring_r + 4);
    let cy_sq = (y - 96) * (y - 96);
    let shock_fade = (255u8).saturating_sub(ft.beat_frac);

    // Fire row mapping (lower 128 pixels of the 200-pixel viewport)
    let fire_row_opt = if ly >= 72 {
        Some((((ly - 72) >> 1) as usize).min(FH - 1) * FW)
    } else {
        None
    };

    let wire_row = &ctx.scratch[WIRE_OFF + (((ly >> 1) as usize).min(WH - 1)) * WW..];
    let pal = &ctx.palette;

    // Upper plasma wave base
    let py_wave = sin256((ly as u8).wrapping_mul(2).wrapping_add(t)) >> 8;
    let m0_active = dy0 < 4096;
    let m1_active = dy1 < 4096;
    let m2_active = dy2 < 4096;
    let any_meta = m0_active || m1_active || m2_active;
    let shock_active = shock_fade > 20 && cy_sq <= ring_r2_hi;
    let shock_col = if shock_active {
        scale_rgb565(rgb565(120, 235, 255), shock_fade)
    } else {
        0
    };

    for hx in 0..FW {
        let x = (hx * 2) as i32;
        // 1. Plasma energy backdrop
        let px_wave = sin256((hx as u8).wrapping_mul(2).wrapping_sub(t)) >> 8;
        let p_val = ((py_wave + px_wave + 128) & 255) as u8;
        let mut col = rgb565(p_val >> 3, p_val >> 4, 24 + (p_val >> 2));

        // 2. Additive cellular fire in lower region
        if let Some(f_off) = fire_row_opt {
            let heat = ctx.scratch[f_off + hx];
            if heat > 12 {
                col = add_rgb565(col, pal[heat as usize]);
            }
        }

        // 3. Metaballs potential field (skip inactive metaballs outside vertical radius!)
        if any_meta {
            let mut field = 0i32;
            if m0_active {
                let d0 = (x - bx0) * (x - bx0) + dy0;
                if d0 < 4096 {
                    field += RECIP_LUT[((d0.max(24) >> 4) as usize).max(1)] as i32 >> 4;
                }
            }
            if m1_active {
                let d1 = (x - bx1) * (x - bx1) + dy1;
                if d1 < 4096 {
                    field += RECIP_LUT[((d1.max(24) >> 4) as usize).max(1)] as i32 >> 4;
                }
            }
            if m2_active {
                let d2 = (x - bx2) * (x - bx2) + dy2;
                if d2 < 4096 {
                    field += ((RECIP_LUT[((d2.max(24) >> 4) as usize).max(1)] as i32 >> 4) * 7) >> 3;
                }
            }
            if field > 140 {
                let m_int = ((field - 140) * 2).min(255) as u8;
                col = add_rgb565(col, rgb565(m_int >> 1, m_int, 255));
            }
        }

        // 4. Radial beat shockwave ring (only tested when row intersects ring!)
        if shock_active {
            let dx_c = x - 160;
            let r2 = dx_c * dx_c + cy_sq;
            if r2 >= ring_r2_lo && r2 <= ring_r2_hi {
                col = add_rgb565(col, shock_col);
            }
        }

        // 5. Rotating 3D crystal wireframe highlight
        if wire_row[hx] != 0 {
            col = rgb565(255, 255, 255);
        }

        row[hx * 2] = col;
        row[hx * 2 + 1] = col;
    }
}

fn draw_wire_line(buf: &mut [u8], mut x0: i32, mut y0: i32, x1: i32, y1: i32) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    for _ in 0..240 {
        if (0..WW as i32).contains(&x0) && (0..WH as i32).contains(&y0) {
            buf[y0 as usize * WW + x0 as usize] = 1;
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}
