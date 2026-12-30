//! Scene 5 — BOING (320x224, 22.5 s)
//!
//! Original homage to the Amiga Boing Ball: shaded checkered bouncing sphere,
//! gravity physics locked to 128 BPM beats, drop shadow, reflective grid floor,
//! orbiting chrome satellites, and bounce spark particles.

use crate::math::{RECIP_LUT, add_rgb565, cos256, isqrt, rgb565, scale_rgb565, sin256};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

// Scratch layout:
// [0..18432]: 96x96 sphere LUT (radius 44): [lon_lat_packed, shade_u8]
//   lon (0..15) in high nibble, lat (0..15) in low nibble; shade = 0 means outside sphere.
const SPHERE_DIM: usize = 96;
const SPHERE_R: i32 = 44;
const FLOOR_Y: i32 = 176;

pub fn init(ctx: &mut SceneCtx) {
    // Precompute 128-level shaded Red (0..128) and Ivory (128..256) LUTs in ctx.palette
    for i in 0..128usize {
        let shade = (i * 2 + 1) as u8;
        let mut r_col = scale_rgb565(rgb565(236, 26, 44), shade);
        let mut w_col = scale_rgb565(rgb565(250, 246, 240), shade);
        if shade > 225 {
            r_col = add_rgb565(r_col, rgb565(80, 80, 80));
            w_col = add_rgb565(w_col, rgb565(80, 80, 80));
        }
        ctx.palette[i] = r_col;
        ctx.palette[128 + i] = w_col;
    }
    for py in 0..SPHERE_DIM {
        let dy = py as i32 - (SPHERE_DIM as i32 / 2);
        for px in 0..SPHERE_DIM {
            let dx = px as i32 - (SPHERE_DIM as i32 / 2);
            let r2 = dx * dx + dy * dy;
            let off = (py * SPHERE_DIM + px) * 2;
            if r2 > SPHERE_R * SPHERE_R {
                ctx.scratch[off] = 0;
                ctx.scratch[off + 1] = 0;
                continue;
            }
            let dz = isqrt((SPHERE_R * SPHERE_R - r2) as u32) as i32;
            // Spherical latitude & longitude mapped to 0..16
            let lat = (((dy + SPHERE_R) * 8) / (SPHERE_R * 2 + 1)).clamp(0, 7) as u8;
            // Projected longitude around Y axis with foreshortening
            let row_r = isqrt((SPHERE_R * SPHERE_R - dy * dy).max(1) as u32).max(1) as i32;
            let lon_raw = ((dx * 64) / row_r) + 64; // 0..128
            let lon = (lon_raw >> 3).clamp(0, 15) as u8;

            // Directional light from top-left-front (-0.45, -0.55, 0.70)
            let dot = (-dx * 115 - dy * 140 + dz * 180) / SPHERE_R;
            let diffuse = dot.clamp(28, 220);
            // Specular highlight
            let spec = if dot > 175 { ((dot - 175) * 3).min(80) } else { 0 };
            let shade = (diffuse + spec).clamp(32, 255) as u8;

            ctx.scratch[off] = (lon << 4) | (lat & 0x0F);
            ctx.scratch[off + 1] = shade;
        }
    }
}

pub fn prepare(_ctx: &mut SceneCtx, _ft: &FrameTime) {}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, _vh: u16, row: &mut [u16; WIDTH]) {
    let y = ly as i32;
    let ms = ft.scene_ms as i32;

    // 1. Parallax Violet Grid Wall (y < FLOOR_Y) and Reflective Floor (y >= FLOOR_Y)
    if y < FLOOR_Y {
        let wall_bg = rgb565(18, 10, 34);
        let grid_col = rgb565(96, 48, 148);
        let scroll_x = (ms / 18) & 15;
        let is_h_line = (y & 15) == 0;
        if is_h_line {
            row.fill(grid_col);
        } else {
            row.fill(wall_bg);
            for x in (0..WIDTH).step_by(16) {
                let gx = (x + scroll_x as usize) % WIDTH;
                row[gx] = grid_col;
            }
        }
    } else {
        // Division-free perspective reflective floor using RECIP_LUT
        let fy = (y - FLOOR_Y + 1) as i32;
        let inv_f = RECIP_LUT[(fy + 12).min(255) as usize] as i32; // 65536 / (fy + 12)
        let depth = ((640 * RECIP_LUT[(fy + 8).min(255) as usize] as i32) >> 16) + (ms / 24);
        let z_band = (depth >> 3) & 1;
        let shade = (60 + fy * 3).min(180) as u8;
        let c1 = scale_rgb565(rgb565(46, 28, 86), shade);
        let c0 = scale_rgb565(rgb565(20, 14, 42), shade);
        let step_sx = inv_f >> 4; // 4096 / (fy + 12)
        let mut sx_acc = -160 * step_sx;
        for px in row.iter_mut() {
            let checker = ((sx_acc >> 11) ^ z_band) & 1;
            *px = if checker != 0 { c1 } else { c0 };
            sx_acc += step_sx;
        }
    }

    // 2. Beat-synced Boing Ball physics
    // Ball bounces once every 2 beats (937.5 ms); beat_frac drives clean parabola
    let bounce_phase = ((ft.beat & 1) as i32 * 256) + ft.beat_frac as i32; // 0..511
    let p = bounce_phase - 256; // -256..+255
    let arc = (65536 - p * p) >> 9; // 0..128 height
    let ball_y = (FLOOR_Y - SPHERE_R) - ((arc * 78) >> 7);

    // Smooth ping-pong horizontal travel across 64..256
    let hx_cycle = (ms / 8) % 384;
    let ball_x = if hx_cycle < 192 {
        64 + hx_cycle
    } else {
        64 + (384 - hx_cycle)
    };
    let spin = ((ms / 28) as u8) & 15;

    // 3. Soft elliptical floor shadow & wall drop shadow
    if y >= FLOOR_Y && y < FLOOR_Y + 20 {
        let sy = y - (FLOOR_Y + 8);
        let s_rad = (SPHERE_R - (arc >> 2)).max(16);
        let dx_sq = s_rad * s_rad - (sy * sy * 9);
        if dx_sq > 0 {
            let half_w = isqrt(dx_sq as u32) as i32;
            let x0 = (ball_x - half_w).max(0) as usize;
            let x1 = (ball_x + half_w).min(320) as usize;
            for px in &mut row[x0..x1] {
                *px = scale_rgb565(*px, 96);
            }
        }
    }
    // Wall drop shadow offset (+18, +10)
    let w_dy = y - (ball_y + 10);
    if y < FLOOR_Y && w_dy.abs() < SPHERE_R {
        let half_w = isqrt((SPHERE_R * SPHERE_R - w_dy * w_dy) as u32) as i32;
        let x0 = (ball_x + 18 - half_w).max(0) as usize;
        let x1 = (ball_x + 18 + half_w).min(320) as usize;
        for px in &mut row[x0..x1] {
            *px = scale_rgb565(*px, 110);
        }
    }

    // 4. Floor reflection of the ball (y >= FLOOR_Y)
    if y >= FLOOR_Y {
        let refl_y = FLOOR_Y - (y - FLOOR_Y);
        let dy = refl_y - ball_y;
        if dy.abs() < SPHERE_R {
            let lut_y = (dy + SPHERE_DIM as i32 / 2) as usize;
            let x0 = (ball_x - SPHERE_R).max(0);
            let x1 = (ball_x + SPHERE_R).min(320);
            for x in x0..x1 {
                let lut_x = (x - ball_x + SPHERE_DIM as i32 / 2) as usize;
                let off = (lut_y * SPHERE_DIM + lut_x) * 2;
                let shade = ctx.scratch[off + 1];
                if shade == 0 {
                    continue;
                }
                let uv = ctx.scratch[off];
                let lon = (uv >> 4).wrapping_add(spin);
                let lat = uv & 0x0F;
                let is_red = ((lon >> 1) ^ lat) & 1 != 0;
                let base = if is_red {
                    rgb565(225, 28, 42)
                } else {
                    rgb565(245, 240, 232)
                };
                let lit = scale_rgb565(base, shade);
                row[x as usize] = add_rgb565(scale_rgb565(row[x as usize], 170), scale_rgb565(lit, 85));
            }
        }
    }

    // 5. Main Shaded Checkered Boing Ball (single palette LUT lookup per pixel!)
    let dy = y - ball_y;
    if dy.abs() < SPHERE_R {
        let lut_y = (dy + SPHERE_DIM as i32 / 2) as usize;
        let x0 = (ball_x - SPHERE_R).max(0);
        let x1 = (ball_x + SPHERE_R).min(320);
        let pal = &ctx.palette;
        for x in x0..x1 {
            let lut_x = (x - ball_x + SPHERE_DIM as i32 / 2) as usize;
            let off = (lut_y * SPHERE_DIM + lut_x) * 2;
            let shade = ctx.scratch[off + 1];
            if shade == 0 {
                continue;
            }
            let uv = ctx.scratch[off];
            let lon = (uv >> 4).wrapping_add(spin);
            let lat = uv & 0x0F;
            let is_red = ((lon >> 1) ^ lat) & 1 != 0;
            let pal_idx = if is_red {
                (shade >> 1) as usize
            } else {
                128 + (shade >> 1) as usize
            };
            row[x as usize] = pal[pal_idx];
        }
    }

    // 6. Two orbiting metallic mini-satellites
    for s in 0..2u8 {
        let ang = ((ms / 10) as u8).wrapping_add(s * 128);
        let sx = ball_x + ((cos256(ang) * 62) >> 14);
        let sy = ball_y + ((sin256(ang) * 24) >> 14);
        let sdy = y - sy;
        if sdy.abs() <= 7 {
            let hw = isqrt((49 - sdy * sdy) as u32) as i32;
            let x0 = (sx - hw).max(0);
            let x1 = (sx + hw + 1).min(320);
            let c = if s == 0 {
                rgb565(90, 230, 255)
            } else {
                rgb565(255, 200, 70)
            };
            for x in x0..x1 {
                let b = (255 - ((x - sx).abs() + sdy.abs()) * 18).clamp(80, 255) as u8;
                row[x as usize] = scale_rgb565(c, b);
            }
        }
    }

    // 7. Golden bounce spark particles (burst right after impact when bounce_phase < 120)
    if bounce_phase < 120 {
        let age = bounce_phase;
        let fade = (255 - age * 2).max(0) as u8;
        let spark_col = scale_rgb565(rgb565(255, 224, 96), fade);
        for i in 0..10i32 {
            let vx = (i - 5) * 3 + if i >= 5 { 2 } else { -2 };
            let px = ball_x + (vx * age) / 14;
            let py = FLOOR_Y - ((age * (14 - (i & 3) * 2)) / 10) + ((age * age) / 180);
            if (y - py).abs() <= 1 && (2..318).contains(&px) {
                row[px as usize] = add_rgb565(row[px as usize], spark_col);
                row[(px + 1) as usize] = add_rgb565(row[(px + 1) as usize], spark_col);
            }
        }
    }
}
