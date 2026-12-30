//! Scene 3 — DIMENSION (320x240, 30.0 s)
//!
//! Fixed-point 3D software renderer (`Little3D` candidate):
//! - Bars 0..3:  Rotating wireframe cube + inner octahedron
//! - Bars 4..7:  Flat-shaded rotating cube with Lambert lighting & chrome rim
//! - Bars 8..11: Gouraud-shaded rotating torus (per-vertex normals)
//! - Bars 12..15: Affine texture-mapped cube + orbiting satellite solid

use crate::math::{Mat3, Vec3, add_rgb565, cos256, rgb565, sin256};
use crate::scenes::{SceneCtx, WIDTH};
use crate::timeline::FrameTime;

// Scratch layout:
// [0..19200]:     160x120 8-bit shaded canvas (0 = transparent background)
// [19200..23296]: 64x64 procedural 3D surface texture (4,096 B)
const CW: usize = 160;
const CH: usize = 120;
const CANVAS_LEN: usize = CW * CH;
const TEX_OFF: usize = CANVAS_LEN;

const CUBE_VERTS: [Vec3; 8] = [
    Vec3::new(-44, -44, -44),
    Vec3::new(44, -44, -44),
    Vec3::new(44, 44, -44),
    Vec3::new(-44, 44, -44),
    Vec3::new(-44, -44, 44),
    Vec3::new(44, -44, 44),
    Vec3::new(44, 44, 44),
    Vec3::new(-44, 44, 44),
];

const CUBE_EDGES: [(usize, usize); 12] = [
    (0, 1), (1, 2), (2, 3), (3, 0),
    (4, 5), (5, 6), (6, 7), (7, 4),
    (0, 4), (1, 5), (2, 6), (3, 7),
];

const CUBE_FACES: [[usize; 4]; 6] = [
    [0, 3, 2, 1], // -Z
    [4, 5, 6, 7], // +Z
    [0, 1, 5, 4], // -Y
    [2, 3, 7, 6], // +Y
    [0, 4, 7, 3], // -X
    [1, 2, 6, 5], // +X
];

const OCT_VERTS: [Vec3; 6] = [
    Vec3::new(26, 0, 0),
    Vec3::new(-26, 0, 0),
    Vec3::new(0, 26, 0),
    Vec3::new(0, -26, 0),
    Vec3::new(0, 0, 26),
    Vec3::new(0, 0, -26),
];

const OCT_EDGES: [(usize, usize); 12] = [
    (0, 2), (0, 3), (0, 4), (0, 5),
    (1, 2), (1, 3), (1, 4), (1, 5),
    (2, 4), (4, 3), (3, 5), (5, 2),
];

pub fn init(ctx: &mut SceneCtx) {
    // Build 4 themed 64-step shading ramps in ctx.palette:
    // 1..64:   Cyan/Chrome ramp (wireframe + specular)
    // 65..128: Coral/Gold ramp (flat cube + torus)
    // 129..192: Electric Indigo/Violet ramp (secondary faces)
    // 193..255: Bright Textured/Highlight ramp
    ctx.palette[0] = 0;
    for i in 0..64usize {
        let t = (i * 4) as u8;
        let hi = if i > 48 { ((i - 48) * 15) as u8 } else { 0 };
        ctx.palette[1 + i] = rgb565(
            (t >> 2).saturating_add(hi),
            t.saturating_add(hi >> 1),
            40 + (t as u16 * 215 / 255) as u8,
        );
        ctx.palette[64 + i] = rgb565(
            48 + (t as u16 * 207 / 255) as u8,
            (18 + (t as u16 * 150 / 255) as u8).saturating_add(hi),
            (36 + (t as u16 * 96 / 255) as u8).saturating_add(hi),
        );
        ctx.palette[128 + i] = rgb565(
            (28 + (t as u16 * 140 / 255) as u8).saturating_add(hi),
            (18 + (t as u16 * 110 / 255) as u8).saturating_add(hi),
            64 + (t as u16 * 191 / 255) as u8,
        );
        ctx.palette[192 + i] = rgb565(
            32 + (t as u16 * 223 / 255) as u8,
            64 + (t as u16 * 191 / 255) as u8,
            96 + (t as u16 * 159 / 255) as u8,
        );
    }

    // Procedural 64x64 brushed metallic panel + glowing core texture
    for y in 0..64usize {
        for x in 0..64usize {
            let edge = x < 4 || y < 4 || x >= 60 || y >= 60;
            let ring = {
                let dx = x as i32 - 32;
                let dy = y as i32 - 32;
                let d2 = dx * dx + dy * dy;
                (220..360).contains(&d2)
            };
            let checker = ((x >> 3) ^ (y >> 3)) & 1;
            let idx = if edge {
                58u8 // bright cyan frame
            } else if ring {
                122u8 // coral ring
            } else if checker != 0 {
                192 + 44
            } else {
                128 + 26
            };
            ctx.scratch[TEX_OFF + y * 64 + x] = idx;
        }
    }
}

pub fn prepare(ctx: &mut SceneCtx, ft: &FrameTime) {
    ctx.scratch[..CANVAS_LEN].fill(0);
    let ms = ft.scene_ms;
    let ax = (ms / 16) as u8;
    let ay = (ms / 11) as u8;
    let az = (ms / 23) as u8;
    let mat = Mat3::from_euler(ax, ay, az);
    let zoom = 148 + ((ft.kick_env as i32) >> 3);

    match ft.scene_bar / 4 {
        0 => {
            // Act 1: Wireframe cube + counter-rotating inner octahedron
            let mut proj = [(0i32, 0i32); 8];
            for (i, &v) in CUBE_VERTS.iter().enumerate() {
                let r = mat.mul_vec(v);
                proj[i] = project(r, 175, zoom);
            }
            for &(a, b) in &CUBE_EDGES {
                draw_line(&mut ctx.scratch[..CANVAS_LEN], proj[a].0, proj[a].1, proj[b].0, proj[b].1, 56);
            }
            let mat2 = Mat3::from_euler(ax.wrapping_neg(), ay.wrapping_mul(2), az);
            let mut oproj = [(0i32, 0i32); 6];
            for (i, &v) in OCT_VERTS.iter().enumerate() {
                oproj[i] = project(mat2.mul_vec(v), 175, zoom);
            }
            for &(a, b) in &OCT_EDGES {
                draw_line(&mut ctx.scratch[..CANVAS_LEN], oproj[a].0, oproj[a].1, oproj[b].0, oproj[b].1, 118);
            }
        }
        1 => {
            // Act 2: Flat-shaded rotating cube with Lambert lighting
            render_flat_cube(&mut ctx.scratch[..CANVAS_LEN], &mat, Vec3::new(0, 0, 175), zoom, 1);
        }
        2 => {
            // Act 3: Gouraud-shaded rotating Torus (12 major x 8 minor rings)
            render_gouraud_torus(&mut ctx.scratch[..CANVAS_LEN], &mat, zoom);
        }
        _ => {
            // Act 4: Textured cube + orbiting flat satellite cube
            let orbit_ang = (ms / 14) as u8;
            let sat_x = (cos256(orbit_ang) * 74) >> 14;
            let sat_z = 195 + ((sin256(orbit_ang) * 48) >> 14);
            let sat_mat = Mat3::from_euler(ax.wrapping_mul(2), ay.wrapping_neg(), az);
            if sat_z > 195 {
                render_flat_cube_scaled(&mut ctx.scratch[..CANVAS_LEN], &sat_mat, Vec3::new(sat_x, -18, sat_z), zoom, 2);
                render_textured_cube(ctx, &mat, 185, zoom);
            } else {
                render_textured_cube(ctx, &mat, 185, zoom);
                render_flat_cube_scaled(&mut ctx.scratch[..CANVAS_LEN], &sat_mat, Vec3::new(sat_x, -18, sat_z), zoom, 2);
            }
        }
    }
}

pub fn scanline(ctx: &SceneCtx, ft: &FrameTime, ly: u16, vh: u16, row: &mut [u16; WIDTH]) {
    // Deep midnight indigo background with subtle perspective horizon glow
    let dist_mid = (ly as i32 - (vh as i32 / 2)).abs();
    let glow = (42 - (dist_mid / 3)).max(0) as u8;
    let bg = rgb565(6 + (glow >> 2), 8 + (glow >> 2), 24 + glow);
    let cy = ((ly >> 1) as usize).min(CH - 1);
    let c_row = &ctx.scratch[cy * CW..(cy + 1) * CW];
    let pal = &ctx.palette;

    // Subtle scanline grid on background
    let grid_boost = if (ly & 15) == 0 { rgb565(8, 12, 22) } else { 0 };
    let bg_line = add_rgb565(bg, grid_boost);

    for cx in 0..CW {
        let idx = c_row[cx];
        let color = if idx == 0 {
            bg_line
        } else {
            let c = pal[idx as usize];
            if ft.kick_env > 180 {
                add_rgb565(c, rgb565(16, 16, 24))
            } else {
                c
            }
        };
        row[cx * 2] = color;
        row[cx * 2 + 1] = color;
    }
}

#[inline]
fn project(v: Vec3, z_off: i32, zoom: i32) -> (i32, i32) {
    let z = (v.z + z_off).max(24);
    let sx = (CW as i32 / 2) + (v.x * zoom) / z;
    let sy = (CH as i32 / 2) + (v.y * zoom) / z;
    (sx, sy)
}

fn draw_line(buf: &mut [u8], mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: u8) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    for _ in 0..240 {
        if (0..CW as i32).contains(&x0) && (0..CH as i32).contains(&y0) {
            buf[y0 as usize * CW + x0 as usize] = color;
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

fn render_flat_cube(buf: &mut [u8], mat: &Mat3, pos: Vec3, zoom: i32, ramp_base: u8) {
    render_flat_cube_inner(buf, mat, pos, zoom, 1, ramp_base);
}

fn render_flat_cube_scaled(buf: &mut [u8], mat: &Mat3, pos: Vec3, zoom: i32, div: i32) {
    render_flat_cube_inner(buf, mat, pos, zoom, div, 128);
}

fn render_flat_cube_inner(buf: &mut [u8], mat: &Mat3, pos: Vec3, zoom: i32, div: i32, ramp_base: u8) {
    let mut rot = [Vec3::default(); 8];
    let mut proj = [(0i32, 0i32); 8];
    for (i, &v) in CUBE_VERTS.iter().enumerate() {
        let sv = Vec3::new(v.x / div, v.y / div, v.z / div);
        let r = mat.mul_vec(sv);
        rot[i] = Vec3::new(r.x + pos.x, r.y + pos.y, r.z);
        proj[i] = project(rot[i], pos.z, zoom);
    }
    let light = Vec3::new(-70, -90, -140);
    for (fi, face) in CUBE_FACES.iter().enumerate() {
        let p0 = proj[face[0]];
        let p1 = proj[face[1]];
        let p2 = proj[face[2]];
        let p3 = proj[face[3]];
        // 2D screen-space backface cull
        let cross = (p1.0 - p0.0) * (p2.1 - p0.1) - (p1.1 - p0.1) * (p2.0 - p0.0);
        if cross <= 0 {
            continue;
        }
        let e1 = rot[face[1]].sub(rot[face[0]]);
        let e2 = rot[face[2]].sub(rot[face[0]]);
        let n = e1.cross(e2);
        let ndl = (n.dot(light) / 140_000).clamp(8, 62) as u8;
        let base = if ramp_base == 128 {
            128
        } else if fi & 1 == 0 {
            1
        } else {
            64
        };
        let col = base + ndl.min(62);
        fill_tri_flat(buf, p0, p1, p2, col);
        fill_tri_flat(buf, p0, p2, p3, col);
    }
}

fn render_gouraud_torus(buf: &mut [u8], mat: &Mat3, zoom: i32) {
    const MAJ: usize = 12;
    const MIN: usize = 8;
    const R_MAJ: i32 = 38;
    const R_MIN: i32 = 16;

    let mut proj = [(0i32, 0i32, 0i32, 0u8); MAJ * MIN];
    for i in 0..MAJ {
        let u = ((i * 256) / MAJ) as u8;
        let (su, cu) = (sin256(u), cos256(u));
        for j in 0..MIN {
            let v = ((j * 256) / MIN) as u8;
            let (sv, cv) = (sin256(v), cos256(v));
            let ring_r = R_MAJ + ((R_MIN * cv) >> 14);
            let p = Vec3::new((ring_r * cu) >> 14, (ring_r * su) >> 14, (R_MIN * sv) >> 14);
            let n = Vec3::new(((cv * cu) >> 14) >> 7, ((cv * su) >> 14) >> 7, sv >> 7);
            let rp = mat.mul_vec(p);
            let rn = mat.mul_vec(n);
            let (sx, sy) = project(rp, 165, zoom);
            // Gouraud per-vertex lighting intensity (0..62)
            let dot = (-rn.x * 64 - rn.y * 80 - rn.z * 128) >> 11;
            let shade = dot.clamp(6, 61) as u8;
            proj[i * MIN + j] = (sx, sy, rp.z, shade);
        }
    }

    // Collect visible quads & depth-sort with simple insertion sort
    let mut order = [(0i16, 0u8); MAJ * MIN];
    let mut count = 0usize;
    for i in 0..MAJ {
        let ni = (i + 1) % MAJ;
        for j in 0..MIN {
            let nj = (j + 1) % MIN;
            let a = proj[i * MIN + j];
            let b = proj[ni * MIN + j];
            let c = proj[ni * MIN + nj];
            let d = proj[i * MIN + nj];
            let cross = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
            if cross <= 0 {
                continue;
            }
            let avg_z = ((a.2 + b.2 + c.2 + d.2) >> 2) as i16;
            order[count] = (avg_z, (i * MIN + j) as u8);
            count += 1;
        }
    }
    // Painter's sort: farthest (+Z) first
    for i in 1..count {
        let key = order[i];
        let mut k = i;
        while k > 0 && order[k - 1].0 < key.0 {
            order[k] = order[k - 1];
            k -= 1;
        }
        order[k] = key;
    }

    for idx in 0..count {
        let q = order[idx].1 as usize;
        let i = q / MIN;
        let j = q % MIN;
        let ni = (i + 1) % MAJ;
        let nj = (j + 1) % MIN;
        let a = proj[i * MIN + j];
        let b = proj[ni * MIN + j];
        let c = proj[ni * MIN + nj];
        let d = proj[i * MIN + nj];
        let base = if (i + j) & 1 == 0 { 64u8 } else { 1u8 };
        fill_tri_gouraud(buf, (a.0, a.1, a.3), (b.0, b.1, b.3), (c.0, c.1, c.3), base);
        fill_tri_gouraud(buf, (a.0, a.1, a.3), (c.0, c.1, c.3), (d.0, d.1, d.3), base);
    }
}

fn render_textured_cube(ctx: &mut SceneCtx, mat: &Mat3, z_off: i32, zoom: i32) {
    let mut proj = [(0i32, 0i32); 8];
    for (i, &v) in CUBE_VERTS.iter().enumerate() {
        let r = mat.mul_vec(v);
        proj[i] = project(r, z_off, zoom);
    }
    let (canvas, rest) = ctx.scratch.split_at_mut(CANVAS_LEN);
    let tex = &rest[..4096];
    for face in &CUBE_FACES {
        let p0 = proj[face[0]];
        let p1 = proj[face[1]];
        let p2 = proj[face[2]];
        let p3 = proj[face[3]];
        let cross = (p1.0 - p0.0) * (p2.1 - p0.1) - (p1.1 - p0.1) * (p2.0 - p0.0);
        if cross <= 0 {
            continue;
        }
        fill_tri_tex(canvas, tex, (p0.0, p0.1, 0, 0), (p1.0, p1.1, 63, 0), (p2.0, p2.1, 63, 63));
        fill_tri_tex(canvas, tex, (p0.0, p0.1, 0, 0), (p2.0, p2.1, 63, 63), (p3.0, p3.1, 0, 63));
    }
}

fn fill_tri_flat(buf: &mut [u8], mut p0: (i32, i32), mut p1: (i32, i32), mut p2: (i32, i32), col: u8) {
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    if p1.1 > p2.1 { core::mem::swap(&mut p1, &mut p2); }
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    let total_h = (p2.1 - p0.1).max(1);
    let y_start = p0.1.max(0);
    let y_end = p2.1.min(CH as i32 - 1);
    for y in y_start..=y_end {
        let xa = p0.0 + ((p2.0 - p0.0) * (y - p0.1)) / total_h;
        let xb = if y < p1.1 {
            let h1 = (p1.1 - p0.1).max(1);
            p0.0 + ((p1.0 - p0.0) * (y - p0.1)) / h1
        } else {
            let h2 = (p2.1 - p1.1).max(1);
            p1.0 + ((p2.0 - p1.0) * (y - p1.1)) / h2
        };
        let lx = xa.min(xb);
        let rx = xa.max(xb);
        if rx < 0 || lx >= CW as i32 {
            continue;
        }
        let x0 = lx.max(0) as usize;
        let x1 = rx.min(CW as i32 - 1) as usize;
        if x0 <= x1 {
            buf[y as usize * CW + x0..=y as usize * CW + x1].fill(col);
        }
    }
}

fn fill_tri_gouraud(
    buf: &mut [u8],
    mut p0: (i32, i32, u8),
    mut p1: (i32, i32, u8),
    mut p2: (i32, i32, u8),
    base: u8,
) {
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    if p1.1 > p2.1 { core::mem::swap(&mut p1, &mut p2); }
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    let total_h = (p2.1 - p0.1).max(1);
    let y_start = p0.1.max(0);
    let y_end = p2.1.min(CH as i32 - 1);
    for y in y_start..=y_end {
        let t_a = y - p0.1;
        let xa = p0.0 + ((p2.0 - p0.0) * t_a) / total_h;
        let sa = p0.2 as i32 + ((p2.2 as i32 - p0.2 as i32) * t_a) / total_h;
        let (xb, sb) = if y < p1.1 {
            let h1 = (p1.1 - p0.1).max(1);
            let t = y - p0.1;
            (
                p0.0 + ((p1.0 - p0.0) * t) / h1,
                p0.2 as i32 + ((p1.2 as i32 - p0.2 as i32) * t) / h1,
            )
        } else {
            let h2 = (p2.1 - p1.1).max(1);
            let t = y - p1.1;
            (
                p1.0 + ((p2.0 - p1.0) * t) / h2,
                p1.2 as i32 + ((p2.2 as i32 - p1.2 as i32) * t) / h2,
            )
        };
        let (lx, ls, rx, rs) = if xa <= xb { (xa, sa, xb, sb) } else { (xb, sb, xa, sa) };
        if rx < 0 || lx >= CW as i32 {
            continue;
        }
        let span = (rx - lx).max(1);
        let x0 = lx.max(0);
        let x1 = rx.min(CW as i32 - 1);
        let row_off = y as usize * CW;
        for x in x0..=x1 {
            let s = (ls + ((rs - ls) * (x - lx)) / span).clamp(1, 62) as u8;
            buf[row_off + x as usize] = base + s;
        }
    }
}

fn fill_tri_tex(
    buf: &mut [u8],
    tex: &[u8],
    mut p0: (i32, i32, i32, i32),
    mut p1: (i32, i32, i32, i32),
    mut p2: (i32, i32, i32, i32),
) {
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    if p1.1 > p2.1 { core::mem::swap(&mut p1, &mut p2); }
    if p0.1 > p1.1 { core::mem::swap(&mut p0, &mut p1); }
    let total_h = (p2.1 - p0.1).max(1);
    let y_start = p0.1.max(0);
    let y_end = p2.1.min(CH as i32 - 1);
    for y in y_start..=y_end {
        let ta = y - p0.1;
        let xa = p0.0 + ((p2.0 - p0.0) * ta) / total_h;
        let ua = p0.2 + ((p2.2 - p0.2) * ta) / total_h;
        let va = p0.3 + ((p2.3 - p0.3) * ta) / total_h;
        let (xb, ub, vb) = if y < p1.1 {
            let h1 = (p1.1 - p0.1).max(1);
            let t = y - p0.1;
            (
                p0.0 + ((p1.0 - p0.0) * t) / h1,
                p0.2 + ((p1.2 - p0.2) * t) / h1,
                p0.3 + ((p1.3 - p0.3) * t) / h1,
            )
        } else {
            let h2 = (p2.1 - p1.1).max(1);
            let t = y - p1.1;
            (
                p1.0 + ((p2.0 - p1.0) * t) / h2,
                p1.2 + ((p2.2 - p1.2) * t) / h2,
                p1.3 + ((p2.3 - p1.3) * t) / h2,
            )
        };
        let (lx, lu, lv, rx, ru, rv) = if xa <= xb {
            (xa, ua, va, xb, ub, vb)
        } else {
            (xb, ub, vb, xa, ua, va)
        };
        if rx < 0 || lx >= CW as i32 {
            continue;
        }
        let span = (rx - lx).max(1);
        let x0 = lx.max(0);
        let x1 = rx.min(CW as i32 - 1);
        let row_off = y as usize * CW;
        for x in x0..=x1 {
            let t = x - lx;
            let u = ((lu + ((ru - lu) * t) / span) as usize) & 63;
            let v = ((lv + ((rv - lv) * t) / span) as usize) & 63;
            buf[row_off + x as usize] = tex[v * 64 + u];
        }
    }
}
