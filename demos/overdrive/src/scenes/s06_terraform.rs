//! Scene 6 — TERRAFORM (320x200, 30.0 s)
//!
//! Comanche-style Voxel Space terrain flyover:
//! - 128x128 procedural multi-octave alpine heightmap (16,384 B in scratch)
//! - 160x100 front-to-back column raycast canvas (16,000 B in scratch; total 32,384 B)
//! - Shimmering ocean plane, snow-capped peaks, slope lighting, horizon distance fog,
//!   and full-res sunset/aurora sky gradient with glowing sun.

use crate::math::{RECIP_LUT, cos256, lerp_rgb565, rgb565, sin256};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

const MAP_N: usize = 128;
const MAP_LEN: usize = MAP_N * MAP_N; // 16,384 B
const VW: usize = 160;
const VH: usize = 100;
const VBUF_OFF: usize = MAP_LEN; // [16384..32384]
const SEA_LEVEL: u8 = 64;

pub fn init(ctx: &mut SceneCtx) {
    // 1. Build 128x128 seamless procedural alpine + archipelago heightmap
    for y in 0..MAP_N {
        for x in 0..MAP_N {
            let x2 = (x * 2) as u8;
            let y2 = (y * 2) as u8;
            let o1 = (sin256(x2) + cos256(y2)) >> 8; // -128..128
            let o2 = (sin256(x2.wrapping_mul(3).wrapping_add(y2))
                + cos256(y2.wrapping_mul(3).wrapping_sub(x2)))
                >> 9; // -64..64
            let o3 = (sin256(x2.wrapping_mul(5).wrapping_sub(y2.wrapping_mul(4)))
                + sin256(y2.wrapping_mul(7)))
                >> 10; // -32..32
            let ridge = (sin256(x2.wrapping_add(y2)) >> 8).abs();
            let h = (64 + (o1 * 2 / 3) + (o2 / 2) + (o3 / 2) + (ridge / 2)).clamp(16, 235) as u8;
            ctx.scratch[y * MAP_N + x] = h;
        }
    }

    // 2. Build 256-entry terrain + fog palette (index 0 = sky transparent)
    // Bands: 1..64 sea, 65..128 forest/meadow, 129..192 ochre rock, 193..255 snow/peak
    // Within each 64-entry band: low 0..63 encodes brightness & horizon mist blend!
    ctx.palette[0] = 0;
    let fog_col = rgb565(225, 148, 132);
    for i in 0..64usize {
        let fog_t = ((63 - i) * 3).min(210) as u8;
        let b = (72 + i * 3).min(255) as u8;
        let sea = rgb565(12, 68 + (b >> 2), 112 + (b >> 2));
        let forest = rgb565(24 + (b >> 3), 76 + (b >> 1), 44 + (b >> 3));
        let rock = rgb565(110 + (b >> 1), 74 + (b >> 2), 48 + (b >> 3));
        let snow = rgb565(190 + (b >> 2), 205 + (b >> 3), 220 + (b >> 3));
        ctx.palette[1 + i] = lerp_rgb565(sea, fog_col, fog_t);
        ctx.palette[64 + i] = lerp_rgb565(forest, fog_col, fog_t);
        ctx.palette[128 + i] = lerp_rgb565(rock, fog_col, fog_t);
        ctx.palette[192 + i] = lerp_rgb565(snow, fog_col, fog_t);
    }
}

pub fn prepare(ctx: &mut SceneCtx, ft: &FrameTime) {
    let ms = ft.scene_ms as i32;
    let (hmap, rest) = ctx.scratch.split_at_mut(MAP_LEN);
    let vbuf = &mut rest[..VW * VH];
    vbuf.fill(0);

    // Sweeping camera flight path synced to musical phrases
    let cam_x = (ms * 12) & ((MAP_N as i32 * 256) - 1);
    let cam_y = ((ms * 7) + ((sin256((ms / 50) as u8) * 1800) >> 14)) & ((MAP_N as i32 * 256) - 1);
    let yaw = ((ms / 75) as u8).wrapping_add((sin256((ms / 60) as u8) >> 10) as u8);
    let cam_h = 165 + ((sin256((ms / 40) as u8) * 28) >> 14) + ((ft.kick_env as i32) >> 5);
    let horizon = 36 + ((cos256((ms / 55) as u8) * 6) >> 14);

    // Left and right frustum ray directions (FOV ~70 deg)
    let sin_l = sin256(yaw.wrapping_sub(24));
    let cos_l = cos256(yaw.wrapping_sub(24));
    let sin_r = sin256(yaw.wrapping_add(24));
    let cos_r = cos256(yaw.wrapping_add(24));

    let mut y_buffer = [VH as i32; VW];

    // Front-to-back raymarch across 48 depth slices (accelerating step with distance)
    let mut z = 14i32;
    let mut dz = 2i32;
    for step in 0..48i32 {
        let p_lx = cam_x + ((cos_l * z) >> 5);
        let p_ly = cam_y + ((sin_l * z) >> 5);
        let p_rx = cam_x + ((cos_r * z) >> 5);
        let p_ry = cam_y + ((sin_r * z) >> 5);

        let dx = ((p_rx - p_lx) * 410) >> 16; // ~= / 160 (division-free!)
        let dy = ((p_ry - p_ly) * 410) >> 16;

        let inv_z = (2600 * RECIP_LUT[z.min(255) as usize] as i32) >> 16; // perspective height scale
        let fog_rank = ((48 - step) * 60 / 48).clamp(1, 60) as u8;

        let mut rx = p_lx;
        let mut ry = p_ly;
        for col in 0..VW {
            let mx = ((rx >> 8) as usize) & (MAP_N - 1);
            let my = ((ry >> 8) as usize) & (MAP_N - 1);
            let raw_h = hmap[my * MAP_N + mx];
            let h = raw_h.max(SEA_LEVEL);
            let screen_y = ((((cam_h - h as i32) * inv_z) >> 7) + horizon).clamp(0, VH as i32);

            if screen_y < y_buffer[col] {
                // Slope-based directional lighting from adjacent height sample
                let nh = hmap[my * MAP_N + ((mx + 2) & (MAP_N - 1))];
                let slope = ((raw_h as i32 - nh as i32) * 2).clamp(-18, 18);
                let shade = (fog_rank as i32 + slope).clamp(2, 62) as u8;
                let pal_idx = if raw_h <= SEA_LEVEL {
                    // Shimmering sea
                    let shimmer = (((mx + my + (ms as usize / 90)) & 3) as u8) * 3;
                    1 + (shade.saturating_add(shimmer)).min(62)
                } else if raw_h < 118 {
                    64 + shade
                } else if raw_h < 168 {
                    128 + shade
                } else {
                    192 + shade
                };
                let y0 = screen_y as usize;
                let y1 = y_buffer[col] as usize;
                for y in y0..y1 {
                    vbuf[y * VW + col] = pal_idx;
                }
                y_buffer[col] = screen_y;
            }
            rx += dx;
            ry += dy;
        }
        z += dz;
        if step > 14 && (step & 3) == 0 {
            dz += 1;
        }
    }
}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, vh: u16, row: &mut [u16; WIDTH]) {
    // Full-resolution sunset sky gradient (violet zenith -> peach horizon)
    let t = ((ly as u32 * 255) / vh.max(1) as u32).min(255) as u8;
    let sky = lerp_rgb565(rgb565(24, 18, 68), rgb565(244, 152, 118), t);
    let sun_x = 160 + ((sin256((ft.scene_ms / 80) as u8) * 60) >> 14);
    let sun_dy = ly as i32 - 44;
    let sun_in_band = sun_dy.abs() < 30;
    let sun_dy2 = sun_dy * sun_dy;

    let vy = ((ly >> 1) as usize).min(VH - 1);
    let v_row = &ctx.scratch[VBUF_OFF + vy * VW..VBUF_OFF + (vy + 1) * VW];
    let pal = &ctx.palette;

    for vx in 0..VW {
        let idx = v_row[vx];
        let col = if idx != 0 {
            pal[idx as usize]
        } else if sun_in_band {
            let dx = (vx * 2) as i32 - sun_x;
            let d2 = dx * dx + sun_dy2;
            if d2 < 324 {
                rgb565(255, 246, 200)
            } else if d2 < 900 {
                lerp_rgb565(rgb565(255, 210, 140), sky, (((d2 - 324) * 113) >> 8) as u8)
            } else {
                sky
            }
        } else {
            sky
        };
        row[vx * 2] = col;
        row[vx * 2 + 1] = col;
    }
}
