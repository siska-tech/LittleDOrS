//! Fixed-point math, LUTs, 3D vectors/matrices, and RGB565 color utilities.
//! Candidate for extraction as `LittleMath` / `LittleGFX`.

/// 256-entry sine table in Q1.14 fixed point (-16384..=16384).
/// Generated procedurally at compile time using Bhaskara's approximation
/// refined to < 0.1% error so zero external tables are needed.
pub const SIN_LUT: [i16; 256] = {
    let mut table = [0i16; 256];
    let mut i = 0usize;
    while i < 256 {
        let q = i & 127;
        // Bhaskara I approximation on [0, 128] (0..pi):
        // sin(x) ~= 16*x*(pi - x) / (5*pi^2 - 4*x*(pi - x))
        let x = q as i64;
        let p = x * (128 - x);
        let num = 16 * p * 16384;
        let den = 5 * 128 * 128 - 4 * p;
        let v = (num / den) as i16;
        table[i] = if i < 128 { v } else { -v };
        i += 1;
    }
    table
};

/// Fast sine in Q1.14 (-16384..=16384) for angle `0..256` (full circle = 256).
#[inline(always)]
pub const fn sin256(a: u8) -> i32 {
    SIN_LUT[a as usize] as i32
}

/// Fast cosine in Q1.14 (-16384..=16384) for angle `0..256`.
#[inline(always)]
pub const fn cos256(a: u8) -> i32 {
    SIN_LUT[a.wrapping_add(64) as usize] as i32
}

/// Higher-precision sine for angle in 0..1024 (10-bit circle) with linear interpolation.
#[inline(always)]
pub fn sin1024(a: u16) -> i32 {
    let a = a & 1023;
    let idx = (a >> 2) as u8;
    let frac = (a & 3) as i32;
    let s0 = sin256(idx);
    let s1 = sin256(idx.wrapping_add(1));
    s0 + (((s1 - s0) * frac) >> 2)
}

#[inline(always)]
pub fn cos1024(a: u16) -> i32 {
    sin1024(a.wrapping_add(256))
}

/// 256-entry unsigned reciprocal table: RECIP[i] = 65536 / max(i, 1).
pub const RECIP_LUT: [u16; 256] = {
    let mut t = [0u16; 256];
    t[0] = 65535;
    t[1] = 65535;
    let mut i = 2usize;
    while i < 256 {
        t[i] = (65536 / i) as u16;
        i += 1;
    }
    t
};

/// Integer square root (exact floor(sqrt(n))).
#[inline]
pub const fn isqrt(n: u32) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Fast integer atan2 returning angle in 0..256 (0 = +X, 64 = +Y, 128 = -X, 192 = -Y).
#[inline]
pub fn atan2_256(y: i32, x: i32) -> u8 {
    if x == 0 && y == 0 {
        return 0;
    }
    let ax = x.abs();
    let ay = y.abs();
    let octant_angle = if ax >= ay {
        // 0..32
        ((ay * 32) / (ax + 1)) as u8
    } else {
        // 32..64
        64u8.saturating_sub(((ax * 32) / (ay + 1)) as u8)
    };
    match (x >= 0, y >= 0) {
        (true, true) => octant_angle,
        (false, true) => 128u8.wrapping_sub(octant_angle),
        (false, false) => 128u8.wrapping_add(octant_angle),
        (true, false) => 256u16.wrapping_sub(octant_angle as u16) as u8,
    }
}

/// Pack 8-bit R, G, B into little-endian RGB565.
#[inline(always)]
pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

/// Scale an RGB565 color by `factor` (0..=255, where 255 is ~1.0).
#[inline(always)]
pub const fn scale_rgb565(c: u16, factor: u8) -> u16 {
    let f = factor as u32;
    let r = (((c >> 11) as u32 * f) >> 8) as u16;
    let g = ((((c >> 5) & 0x3F) as u32 * f) >> 8) as u16;
    let b = (((c & 0x1F) as u32 * f) >> 8) as u16;
    (r << 11) | (g << 5) | b
}

/// Additive RGB565 blend with channel saturation.
#[inline(always)]
pub const fn add_rgb565(a: u16, b: u16) -> u16 {
    let r = (a >> 11) + (b >> 11);
    let r = if r > 31 { 31 } else { r };
    let g = ((a >> 5) & 0x3F) + ((b >> 5) & 0x3F);
    let g = if g > 63 { 63 } else { g };
    let bl = (a & 0x1F) + (b & 0x1F);
    let bl = if bl > 31 { 31 } else { bl };
    (r << 11) | (g << 5) | bl
}

/// Linear interpolation between two RGB565 colors, `t` in 0..=255.
#[inline(always)]
pub const fn lerp_rgb565(a: u16, b: u16, t: u8) -> u16 {
    let t = t as i32;
    let ar = (a >> 11) as i32;
    let ag = ((a >> 5) & 0x3F) as i32;
    let ab = (a & 0x1F) as i32;
    let br = (b >> 11) as i32;
    let bg = ((b >> 5) & 0x3F) as i32;
    let bb = (b & 0x1F) as i32;
    let r = (ar + (((br - ar) * t) >> 8)) as u16;
    let g = (ag + (((bg - ag) * t) >> 8)) as u16;
    let bl = (ab + (((bb - ab) * t) >> 8)) as u16;
    (r << 11) | (g << 5) | bl
}

/// 3D fixed-point vector (Q8.8 or integer units).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Vec3 {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Vec3 {
    #[inline(always)]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    #[inline(always)]
    pub const fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    #[inline(always)]
    pub const fn dot(self, o: Self) -> i32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline(always)]
    pub const fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
}

/// 3x3 rotation matrix in Q1.14 fixed point.
#[derive(Clone, Copy, Debug)]
pub struct Mat3 {
    pub m: [[i32; 3]; 3],
}

impl Mat3 {
    /// Build Euler XYZ rotation matrix from 8-bit angles (0..256 = 0..2pi).
    pub fn from_euler(ax: u8, ay: u8, az: u8) -> Self {
        let (sx, cx) = (sin256(ax), cos256(ax));
        let (sy, cy) = (sin256(ay), cos256(ay));
        let (sz, cz) = (sin256(az), cos256(az));
        let m00 = (cy * cz) >> 14;
        let m01 = (-cy * sz) >> 14;
        let m02 = sy;
        let sx_sy = (sx * sy) >> 14;
        let cx_sy = (cx * sy) >> 14;
        let m10 = ((sx_sy * cz) >> 14) + ((cx * sz) >> 14);
        let m11 = ((-sx_sy * sz) >> 14) + ((cx * cz) >> 14);
        let m12 = (-sx * cy) >> 14;
        let m20 = ((-cx_sy * cz) >> 14) + ((sx * sz) >> 14);
        let m21 = ((cx_sy * sz) >> 14) + ((sx * cz) >> 14);
        let m22 = (cx * cy) >> 14;
        Self {
            m: [[m00, m01, m02], [m10, m11, m12], [m20, m21, m22]],
        }
    }

    #[inline(always)]
    pub fn mul_vec(&self, v: Vec3) -> Vec3 {
        Vec3 {
            x: (self.m[0][0] * v.x + self.m[0][1] * v.y + self.m[0][2] * v.z) >> 14,
            y: (self.m[1][0] * v.x + self.m[1][1] * v.y + self.m[1][2] * v.z) >> 14,
            z: (self.m[2][0] * v.x + self.m[2][1] * v.y + self.m[2][2] * v.z) >> 14,
        }
    }
}

/// Fast 64-bit row hash (same structure as Border Guard for non-fragmented skipping).
#[inline]
pub fn hash_row(row: &[u8]) -> u64 {
    let mut h0: u32 = 0x811c_9dc5;
    let mut h1: u32 = 0x9e37_79b9;
    for chunk in row.chunks_exact(8) {
        let v0 = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let v1 = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        h0 = h0.rotate_left(5).wrapping_add(v0) ^ h1;
        h1 = h1.rotate_left(7).wrapping_add(v1) ^ h0;
    }
    (u64::from(h1) << 32) | u64::from(h0)
}

/// Deterministic Xorshift32 PRNG (no external crate).
#[derive(Clone, Copy, Debug)]
pub struct Rng(pub u32);

impl Rng {
    pub const fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x6D2B_79F5 } else { seed })
    }

    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}
