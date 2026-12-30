//! LittleDOʳS Design Language 1.0 on 320 x 320 RGB565: the colour tokens of
//! the themes and the painter every System Manager page uses.
//!
//! Everything is integer arithmetic evaluated per scanline: a pixel is a
//! function of (x, y, state) only, so any damaged rectangle repaints to the
//! same picture as a full frame, and no frame buffer is needed. The themes
//! change colours, tile style and focus style, never the layout or the keys
//!.
use crate::text::Buf;
use crate::ui::{self, Ctx};
use littledors_gui::render::{Color, PixelBuffer, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Dark,
    Light,
    Retro,
    /// Black and white only: e-paper and the high-contrast choice.
    Mono,
}

impl Look {
    pub const ALL: [Self; 4] = [Self::Dark, Self::Light, Self::Retro, Self::Mono];
}

/// Colour tokens, 0xRRGGBB. Pairs are vertical ramps (top, bottom).
pub struct Skin {
    pub look: Look,
    pub fg: u32,
    pub dim: u32,
    pub accent: u32,
    /// Text on the accent colour.
    pub ink: u32,
    pub panel: [u32; 2],
    pub line: u32,
    /// Unavailable values, page dots.
    pub off: u32,
    pub error: u32,
    pub pill: [u32; 2],
    pub select: [u32; 2],
    /// Text on a selected row: label, value.
    pub on_select: [u32; 2],
    pub keycap: [u32; 2],
    pub focus: [u32; 2],
    pub star: u32,
    pub track: u32,
    pub logo: [u32; 2],
}

pub static DARK: Skin = Skin {
    look: Look::Dark,
    fg: 0xF4F6FF,
    dim: 0xA9B4D6,
    accent: 0xFFB648,
    ink: 0x1A1430,
    panel: [0x1B2547, 0x141C38],
    line: 0x3A4A80,
    off: 0x8A97C0,
    error: 0xFF9A8A,
    pill: [0xFFB648, 0xF09834],
    select: [0x384A8E, 0x2A3870],
    on_select: [0xF4F6FF, 0xFFB648],
    keycap: [0x33427A, 0xF4F6FF],
    focus: [0xFFE2A8, 0xFFB648],
    star: 0xFFB648,
    track: 0x0C1228,
    logo: [0xF4F6FF, 0xFFB648],
};

pub static LIGHT: Skin = Skin {
    look: Look::Light,
    fg: 0x1A2233,
    dim: 0x56607A,
    accent: 0x1F5FBF,
    ink: 0xFFFFFF,
    panel: [0xFFFFFF, 0xFFFFFF],
    line: 0xC9CFDA,
    off: 0x6A7388,
    error: 0xB3261E,
    pill: [0x2C6FD2, 0x1F5FBF],
    select: [0x2C6FD2, 0x1F5FBF],
    on_select: [0xFFFFFF, 0xFFFFFF],
    keycap: [0x56607A, 0xFFFFFF],
    focus: [0x4C8CE8, 0x1F5FBF],
    star: 0xFFD27A,
    track: 0xD8DCE4,
    logo: [0xFFFFFF, 0xFFB648],
};

pub static RETRO: Skin = Skin {
    look: Look::Retro,
    fg: 0xFFF4DC,
    dim: 0xB7A4E0,
    accent: 0xFFC23C,
    ink: 0x1A0C38,
    panel: [0x2A1650, 0x2A1650],
    line: 0x7A4BC8,
    off: 0x9A88C4,
    error: 0xFF7FA8,
    pill: [0xFFC23C, 0xFFC23C],
    select: [0x5A2A9C, 0x5A2A9C],
    on_select: [0xFFF4DC, 0xFFC23C],
    keycap: [0xFFC23C, 0x1A0C38],
    focus: [0xFFC23C, 0xFF4F8B],
    star: 0xFFC23C,
    track: 0x1A0C38,
    logo: [0xFFFFFF, 0xFFE24A],
};

pub static MONO: Skin = Skin {
    look: Look::Mono,
    fg: 0,
    dim: 0,
    accent: 0,
    ink: 0xFFFFFF,
    panel: [0xFFFFFF, 0xFFFFFF],
    line: 0,
    off: 0,
    error: 0,
    pill: [0, 0],
    select: [0, 0],
    on_select: [0xFFFFFF, 0xFFFFFF],
    keycap: [0, 0xFFFFFF],
    focus: [0, 0],
    star: 0,
    track: 0xFFFFFF,
    logo: [0, 0],
};

impl Look {
    pub fn skin(self) -> &'static Skin {
        match self {
            Self::Dark => &DARK,
            Self::Light => &LIGHT,
            Self::Retro => &RETRO,
            Self::Mono => &MONO,
        }
    }
}

/// Outline of tiles and shadows in the Retro theme.
const RETRO_INK: u32 = 0x0B0518;
const LIGHT_HEAD: u32 = 0x22304C;

pub const fn to565(c: u32) -> u16 {
    ((c >> 8 & 0xF800) | (c >> 5 & 0x07E0) | (c >> 3 & 0x1F)) as u16
}

/// `a` to `b` with `t` in 0..=256.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let (t, u) = (t.min(256), 256 - t.min(256));
    let rb = ((a & 0xFF00FF) * u + (b & 0xFF00FF) * t) >> 8 & 0xFF00FF;
    let g = ((a & 0x00FF00) * u + (b & 0x00FF00) * t) >> 8 & 0x00FF00;
    rb | g
}

/// `fg` over `bg` with `a` in 0..=32.
#[inline]
pub fn over(bg: u16, fg: u16, a: u32) -> u16 {
    const M: u32 = 0x07E0_F81F;
    let b = (u32::from(bg) | u32::from(bg) << 16) & M;
    let f = (u32::from(fg) | u32::from(fg) << 16) & M;
    let v = (f.wrapping_sub(b).wrapping_mul(a) >> 5).wrapping_add(b) & M;
    (v | v >> 16) as u16
}

/// 4 x 4 ordered dither, as what each step adds to R, G and B (0xRRGGBB):
/// up to 7 of the 8 lost in red and blue, 3 of the 4 lost in green.
static BAYER: [[u32; 4]; 4] = {
    let b = [[0u32, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut t = [[0; 4]; 4];
    let mut k = 0;
    while k < 16 {
        let v = b[k / 4][k % 4];
        t[k / 4][k % 4] = (v >> 1) << 16 | (v >> 2) << 8 | v >> 1;
        k += 1;
    }
    t
};

/// One colour as the four RGB565 values of a dither row.
#[inline(always)]
fn dither(c: u32, y: i16) -> [u16; 4] {
    // The top step of a channel has nowhere to go.
    let c = (c & 0xFF0000).min(0xF80000) | (c & 0xFF00).min(0xFC00) | (c & 0xFF).min(0xF8);
    let b = &BAYER[(y & 3) as usize];
    [to565(c + b[0]), to565(c + b[1]), to565(c + b[2]), to565(c + b[3])]
}

const fn isqrt(n: u32) -> u32 {
    let mut r = 0;
    while (r + 1) * (r + 1) <= n {
        r += 1;
    }
    r
}

/// Coverage (0..=32) of the top-left corner pixels of radius `R`.
const fn corner<const R: usize>() -> [[u8; R]; R] {
    let mut t = [[0; R]; R];
    let mut j = 0;
    while j < R {
        let mut i = 0;
        while i < R {
            // Distances in 1/32 px between pixel and arc centre.
            let (dx, dy) = ((2 * (R - i) - 1) as u32, (2 * (R - j) - 1) as u32);
            let d = isqrt((dx * dx + dy * dy) * 256);
            let edge = R as u32 * 32 + 16;
            t[j][i] = if d >= edge { 0 } else if edge - d >= 32 { 32 } else { (edge - d) as u8 };
            i += 1;
        }
        j += 1;
    }
    t
}
static C3: [[u8; 3]; 3] = corner();
static C6: [[u8; 6]; 6] = corner();
static C7: [[u8; 7]; 7] = corner();
static C8: [[u8; 8]; 8] = corner();
static C9: [[u8; 9]; 9] = corner();
static C10: [[u8; 10]; 10] = corner();
static C11: [[u8; 11]; 11] = corner();
static C12: [[u8; 12]; 12] = corner();
static C15: [[u8; 15]; 15] = corner();

fn corner_row(r: i16, j: i16) -> &'static [u8] {
    let j = j as usize;
    match r {
        3 => &C3[j],
        6 => &C6[j],
        7 => &C7[j],
        8 => &C8[j],
        9 => &C9[j],
        10 => &C10[j],
        11 => &C11[j],
        12 => &C12[j],
        15 => &C15[j],
        _ => &[],
    }
}

/// Alpha of the focus glow: `HALO` px around a corner of radius 15.
pub const HALO: i16 = 9;
const HALO_N: usize = 24;
static GLOW: [[u8; HALO_N]; HALO_N] = {
    let mut t = [[0; HALO_N]; HALO_N];
    let mut j = 0;
    while j < HALO_N {
        let mut i = 0;
        while i < HALO_N {
            let (dx, dy) = ((2 * (HALO_N - i) - 1) as u32, (2 * (HALO_N - j) - 1) as u32);
            let d = isqrt((dx * dx + dy * dy) * 256);
            let full = HALO_N as u32 * 32;
            // Peak 0.55, falling with the square of the distance.
            let left = if d >= full { 0 } else { full - d };
            let left = if left > 288 { 288 } else { left };
            t[j][i] = (18 * left * left / (288 * 288)) as u8;
            i += 1;
        }
        j += 1;
    }
    t
};

/// Raster bars behind the Retro word mark, two rows each.
static BARS: [u32; 11] = [
    0x5C1670, 0x8E1F78, 0xC2316E, 0xEE5A54, 0xFF8E44, 0xFFC23C, 0xFF8E44, 0xEE5A54, 0xC2316E, 0x8E1F78, 0x5C1670,
];
static STARS: [(i16, i16); 70] = {
    let mut t = [(0, 0); 70];
    let mut k = 0;
    while k < 70 {
        t[k] = (((k * 137 + 41) % 320) as i16, ((k * 89 + 17) % 240 + 24) as i16);
        k += 1;
    }
    t
};

/// The word mark, 9 rows: U+02B3 is not in the shipped face. `r` = accent.
pub static LOGO: [&[u8; 45]; 9] = [
    b"#.......#....#...#......####...###..rrr..###.",
    b"#...#..###..###..#......#...#.#...#.r...#...#",
    b"#......#....#....#..##..#...#.#...#.r...#....",
    b"#...#..#....#....#.#..#.#...#.#...#.....#....",
    b"#...#..#....#....#.####.#...#.#...#......###.",
    b"#...#..#....#....#.#....#...#.#...#.........#",
    b"#...#..#....#....#.#....#...#.#...#.........#",
    b"#...#..#....#....#.#..#.#...#.#...#.....#...#",
    b"###.#...##...##..#..##..####...###.......###.",
];
pub const LOGO_W: i16 = 45;

/// 7 x 7 favorite mark, MSB first.
const STAR: [u8; 7] = [0x10, 0x38, 0xfe, 0x7c, 0x38, 0x6c, 0x44];

/// 6 x 8 ASCII of the shipped LCD driver, bit 0 = left.
static SMALL: &[u8; 768] = include_bytes!("../../../../sdk/template/src/bin/picocalc/font6x8.bin");

/// Built-in colour icons.
static ICONS: &[u8] = include_bytes!("../../icons/sm2-icons.bin");
const ICON_COUNT: usize = 18;

/// Indices into the built-in icon file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Glyph {
    Files, Calc, Littwren, Editor, Notes, Sheet, Tracker, Ime, Math, Settings, System, Games, Shell, Organizer, Demo, Graphics, Paint, Generic,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Class {
    /// 42 px object for a 56 px tile.
    Large,
    /// 30 px object for a 40 px tile.
    Medium,
    /// 16 px without a tile.
    Small,
    /// 20 x 20 outlined pixel art.
    Pixel,
}

fn le16(b: &[u8], at: usize) -> usize {
    usize::from(b[at]) | usize::from(b[at + 1]) << 8
}

/// Title art of an app (see art.rs): 64-colour palette and square indices.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub palette: &'a [u8],
    pub index: &'a [u8],
    pub size: i16,
}

/// What a tile shows.
#[derive(Clone, Copy)]
pub enum Face<'a> {
    Picture(Picture<'a>),
    Glyph(Glyph),
    /// 32 x 32 1bpp from a sidecar, and the glyph whose tile colours it uses.
    Bits(&'a [u8; 128], Glyph),
}

pub struct Cv<'a, 'b> {
    pub pb: &'a mut PixelBuffer<'b>,
    pub band: Rect,
    pub ui: &'a Ctx<'a>,
    pub s: &'static Skin,
}

impl Cv<'_, '_> {
    pub fn sees(&self, x: i16, y: i16, w: i16, h: i16) -> bool {
        ui::touches(self.band, Rect::new(x, y, w, h))
    }

    /// Rows of `[y, y + h)` inside the band.
    fn rows(&self, y: i16, h: i16) -> core::ops::Range<i16> {
        y.max(self.band.y)..(y + h).min(self.band.bottom() as i16)
    }

    #[inline]
    fn each(&mut self, x: i16, y: i16, w: i16, mut f: impl FnMut(i16, u16) -> u16) {
        if let Some((x0, span)) = self.pb.span565_mut(x, y, w) {
            for (i, p) in span.chunks_exact_mut(2).enumerate() {
                let v = f(x0 + i as i16, u16::from_le_bytes([p[0], p[1]])).to_le_bytes();
                (p[0], p[1]) = (v[0], v[1]);
            }
        }
    }

    pub fn fill(&mut self, x: i16, y: i16, w: i16, h: i16, c: u32) {
        self.pb.fill_rect(Rect::new(x, y, w, h), Color::from_rgb565(to565(c)));
    }

    fn ramp_row(&mut self, x: i16, y: i16, w: i16, c: u32) {
        let d = dither(c, y);
        self.each(x, y, w, |x, _| d[(x & 3) as usize]);
    }

    /// The page behind everything.
    pub fn background(&mut self) {
        match self.s.look {
            Look::Mono => self.fill(0, 0, 320, 320, 0xFFFFFF),
            Look::Light => {
                self.fill(0, 0, 320, 21, LIGHT_HEAD);
                self.fill(0, 21, 320, 279, 0xF2F3F0);
                self.fill(0, 300, 320, 20, 0xE2E5E8);
                self.fill(0, 299, 320, 1, self.s.line);
            }
            Look::Dark => {
                // Night ramp with one wide diagonal light band.
                for y in self.rows(0, 320) {
                    let t = y as u32;
                    let base = if y < 190 { mix(0x101A3C, 0x18265A, t * 256 / 190) } else { mix(0x18265A, 0x0A1026, (t - 190) * 256 / 130) };
                    let plain = dither(base, y);
                    let Some((x0, span)) = self.pb.span565_mut(0, y, 320) else { continue };
                    let (mut cell, mut d) = (i16::MIN, plain);
                    for (i, p) in span.chunks_exact_mut(2).enumerate() {
                        let x = x0 + i as i16;
                        if x >> 2 != cell {
                            cell = x >> 2;
                            let far = ((cell << 2) + 2 * y - 418).unsigned_abs().min(170);
                            d = if far < 170 { dither(mix(base, 0x2C4C9A, u32::from(170 - far) * 173 >> 8), y) } else { plain };
                        }
                        let v = d[(x & 3) as usize].to_le_bytes();
                        (p[0], p[1]) = (v[0], v[1]);
                    }
                }
            }
            Look::Retro => {
                for y in self.rows(0, 320) {
                    if y < 22 {
                        self.fill(0, y, 320, 1, mix(BARS[y as usize / 2], 0x140A30, 64));
                    } else if y >= 300 {
                        self.fill(0, y, 320, 1, RETRO_INK);
                    } else {
                        self.ramp_row(0, y, 320, mix(0x140A30, 0x34145C, y as u32 * 256 / 320));
                        for (k, &(sx, sy)) in STARS.iter().enumerate() {
                            if sy == y {
                                self.fill(sx, sy, 1, 1, [0x5A48A0, 0x8C7CD0, 0x4A3A80][k % 3]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Rounded rectangle with a vertical ramp. `r` must be a table radius;
    /// Retro and Mono have square corners.
    pub fn round(&mut self, x: i16, y: i16, w: i16, h: i16, r: i16, c: [u32; 2]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = if matches!(self.s.look, Look::Retro | Look::Mono) || 2 * r > w.min(h) { 0 } else { r };
        for y1 in self.rows(y, h) {
            let j = y1 - y;
            let flat = c[0] == c[1];
            let col = if flat { c[0] } else { mix(c[0], c[1], j as u32 * 256 / (h - 1).max(1) as u32) };
            let d = if flat { [to565(col); 4] } else { dither(col, y1) };
            let k = if j < r { j } else if j >= h - r { h - 1 - j } else { r };
            if k >= r {
                self.each(x, y1, w, |x, _| d[(x & 3) as usize]);
                continue;
            }
            let cover = corner_row(r, k);
            self.each(x + r, y1, w - 2 * r, |x, _| d[(x & 3) as usize]);
            self.each(x, y1, r, |px, b| over(b, d[(px & 3) as usize], u32::from(cover[(px - x) as usize])));
            let right = x + w - 1;
            self.each(x + w - r, y1, r, |px, b| over(b, d[(px & 3) as usize], u32::from(cover[(right - px) as usize])));
        }
    }

    pub fn card(&mut self, x: i16, y: i16, w: i16, h: i16) {
        let s = self.s;
        match s.look {
            Look::Dark | Look::Light => {
                self.round(x, y, w, h, 8, [s.line; 2]);
                self.round(x + 1, y + 1, w - 2, h - 2, 7, s.panel);
            }
            Look::Retro => {
                self.fill(x, y, w, h, RETRO_INK);
                self.fill(x + 2, y + 2, w - 4, h - 4, s.panel[0]);
                self.fill(x + 2, y + 2, w - 4, 1, s.line);
                self.fill(x + 2, y + 2, 1, h - 4, s.line);
            }
            Look::Mono => {
                self.fill(x, y, w, h, s.line);
                self.fill(x + 1, y + 1, w - 2, h - 2, s.panel[0]);
            }
        }
    }

    pub fn select_row(&mut self, x: i16, y: i16, w: i16, h: i16) {
        let s = self.s;
        self.round(x, y, w, h, 6, s.select);
        match s.look {
            Look::Dark => self.round(x, y + 3, 4, h - 6, 3, [s.accent; 2]),
            Look::Retro => {
                self.fill(x, y, w, 1, s.focus[1]);
                self.fill(x, y + h - 1, w, 1, s.accent);
            }
            _ => {}
        }
    }

    /// The focus frame around a tile of `size` px: up to 3 px, and the glow
    /// up to 12 px outside it.
    pub fn focus(&mut self, x: i16, y: i16, size: i16) {
        let s = self.s;
        let (fx, fy, n) = (x - 3, y - 3, size + 6);
        match s.look {
            Look::Dark | Look::Light => {
                let c = to565(s.accent);
                let (gx, gy, g) = (fx - HALO, fy - HALO, n + 2 * HALO);
                for y1 in self.rows(gy, g) {
                    let j = (y1 - gy).min(g - 1 - (y1 - gy)).min(HALO_N as i16 - 1);
                    let row = &GLOW[j as usize];
                    let alpha = |px: i16| u32::from(row[(px - gx).min(gx + g - 1 - px).min(HALO_N as i16 - 1) as usize]);
                    // Above and below the frame, then only the two sides.
                    if y1 < fy + 8 || y1 >= fy + n - 8 {
                        self.each(gx, y1, g, |px, b| over(b, c, alpha(px)));
                    } else {
                        self.each(gx, y1, HALO + 8, |px, b| over(b, c, alpha(px)));
                        self.each(fx + n - 8, y1, HALO + 8, |px, b| over(b, c, alpha(px)));
                    }
                }
                self.round(fx, fy, n, n, match size { 56 => 15, 48 => 12, _ => 11 }, s.focus);
            }
            Look::Retro => {
                self.fill(fx, fy, n, n, RETRO_INK);
                let col = |k: i16| s.focus[usize::from(k / 4 % 2 != 0)];
                for y1 in self.rows(fy, n) {
                    let k = y1 - fy;
                    if k < 2 || k >= n - 2 {
                        for i in (0..n).step_by(4) {
                            // The dashes run clockwise.
                            let c = if k < 2 { col(i) } else { col(n - 1 - i) };
                            self.fill(fx + i, y1, 4.min(n - i), 1, c);
                        }
                    } else {
                        self.fill(fx, y1, 2, 1, col(k));
                        self.fill(fx + n - 2, y1, 2, 1, col(n - 1 - k));
                    }
                }
            }
            Look::Mono => self.fill(fx, fy, n, n, 0),
        }
    }

    fn icon(&mut self, g: Glyph, class: Class, x: i16, y: i16, scale: i16) {
        let size = match class {
            Class::Large => 42,
            Class::Medium => 30,
            Class::Small => 16,
            Class::Pixel => 20,
        };
        if !self.sees(x, y, size * scale, size * scale) {
            return;
        }
        let at = le16(ICONS, 8 + 6 * ICON_COUNT + 2 * (class as usize * ICON_COUNT + g as usize));
        let (palette, mut rows) = ICONS[at..].split_at(45);
        for j in 0..size {
            let (n, rest) = (usize::from(rows[0]), &rows[1..]);
            let (runs, next) = rest.split_at(n);
            rows = next;
            for y1 in self.rows(y + j * scale, scale) {
                let mut px = x;
                for &run in runs {
                    let w = (i16::from(run >> 4) + 1) * scale;
                    if run & 15 != 0 {
                        let p = &palette[(usize::from(run & 15) - 1) * 3..][..3];
                        let (c, a) = (u16::from_le_bytes([p[0], p[1]]), (u32::from(p[2]) * 33) >> 8);
                        self.each(px, y1, w, |_, b| if a >= 32 { c } else { over(b, c, a) });
                    }
                    px += w;
                }
            }
        }
    }

    /// Tile ramp of a built-in icon.
    pub fn ramp(g: Glyph) -> [u32; 2] {
        let p = &ICONS[8 + 6 * g as usize..][..6];
        let c = |i: usize| u32::from(p[i]) << 16 | u32::from(p[i + 1]) << 8 | u32::from(p[i + 2]);
        [c(0), c(3)]
    }

    /// An app tile of 56, 48 or 40 px. `on` only matters in Mono, where the
    /// focused tile is inverted.
    pub fn tile(&mut self, f: Face<'_>, x: i16, y: i16, size: i16, on: bool) {
        if !self.sees(x, y, size, size) {
            return;
        }
        let r = match size { 56 => 12, 48 => 10, _ => 8 };
        match (self.s.look, f) {
            (Look::Mono, f) => {
                let (ink, paper) = if on { (0xFFFFFF, 0) } else { (0, 0xFFFFFF) };
                self.fill(x, y, size, size, 0);
                self.fill(x + 1, y + 1, size - 2, size - 2, paper);
                let bits = match f {
                    Face::Bits(b, _) => b,
                    Face::Glyph(g) => mono(g).bitmap(),
                    Face::Picture(_) => crate::icons::Icon::Game.bitmap(),
                };
                let o = (size - 32) / 2;
                self.pb.draw_bitmap_1bpp(x + o, y + o, 32, 32, bits, Color::from_rgb565(to565(ink)), None);
            }
            (look, Face::Picture(p)) => {
                if look == Look::Retro {
                    self.fill(x, y, size, size, RETRO_INK);
                }
                let border = if look == Look::Retro { 2 } else { 0 };
                for y1 in self.rows(y + border, size - 2 * border) {
                    let j = y1 - y;
                    let row = &p.index[j as usize * p.size as usize..][..p.size as usize];
                    let k = j.min(size - 1 - j);
                    let edge = k < r && border == 0;
                    let cover = if edge { corner_row(r, k) } else { &[] };
                    self.each(x + border, y1, size - 2 * border, |px, b| {
                        let i = px - x;
                        let at = usize::from(row[i as usize] & 63) * 2;
                        let c = u16::from_le_bytes([p.palette[at], p.palette[at + 1]]);
                        let e = i.min(size - 1 - i);
                        if edge && e < r { over(b, c, u32::from(cover[e as usize])) } else { c }
                    });
                }
            }
            (Look::Retro, f) => {
                self.fill(x, y, size, size, RETRO_INK);
                self.fill(x + 1, y + 1, size - 2, size - 2, self.s.panel[0]);
                match f {
                    Face::Glyph(g) => self.icon(g, Class::Pixel, x + (size - 40) / 2, y + (size - 40) / 2, 2),
                    Face::Bits(b, g) => self.bits(b, x + (size - 32) / 2, y + (size - 32) / 2, mix(Self::ramp(g)[0], 0xFFFFFF, 90)),
                    Face::Picture(_) => {}
                }
            }
            (_, f) => {
                let g = match f { Face::Glyph(g) | Face::Bits(_, g) => g, Face::Picture(_) => Glyph::Games };
                let ramp = Self::ramp(g);
                self.round(x, y, size, size, r, [mix(ramp[0], 0xFFFFFF, 90); 2]);
                self.round(x + 1, y + 1, size - 2, size - 2, r - 1, ramp);
                if let Face::Bits(b, _) = f {
                    let o = (size - 32) / 2;
                    self.bits(b, x + o + 1, y + o + 2, mix(ramp[1], 0, 110));
                    self.bits(b, x + o, y + o, 0xFFFFFF);
                } else {
                    let (class, n) = if size >= 48 { (Class::Large, 42) } else { (Class::Medium, 30) };
                    self.icon(g, class, x + (size - n) / 2, y + (size - n) / 2, 1);
                }
            }
        }
    }

    fn bits(&mut self, b: &[u8; 128], x: i16, y: i16, c: u32) {
        self.pb.draw_bitmap_1bpp(x, y, 32, 32, b, Color::from_rgb565(to565(c)), None);
    }

    /// 16 px list icon.
    pub fn mini(&mut self, f: Face<'_>, x: i16, y: i16, on: bool) {
        match f {
            Face::Picture(p) => {
                for y1 in self.rows(y, 16) {
                    let row = &p.index[(y1 - y) as usize * 16..][..16];
                    self.each(x, y1, 16, |px, _| {
                        let at = usize::from(row[(px - x) as usize] & 63) * 2;
                        u16::from_le_bytes([p.palette[at], p.palette[at + 1]])
                    });
                }
            }
            Face::Glyph(g) if self.s.look != Look::Mono => self.icon(g, Class::Small, x, y, 1),
            f => {
                let (bits, c) = match f {
                    Face::Bits(b, g) => (b, if self.s.look == Look::Mono { self.s.fg } else { mix(Self::ramp(g)[0], self.s.fg, 80) }),
                    Face::Glyph(g) => (mono(g).bitmap(), self.s.fg),
                    Face::Picture(_) => return,
                };
                let c = if on { self.s.on_select[0] } else { c };
                // 2 x 2 source pixels each; any lit one counts.
                for y1 in self.rows(y, 16) {
                    let at = (y1 - y) as usize * 8;
                    let row = |k: usize| u32::from_be_bytes([bits[k], bits[k + 1], bits[k + 2], bits[k + 3]]);
                    let two = row(at) | row(at + 4);
                    for i in 0..16 {
                        if two >> (30 - 2 * i) & 3 != 0 {
                            self.fill(x + i, y1, 1, 1, c);
                        }
                    }
                }
            }
        }
    }

    /// Rows `[0, ready)` of a 320 x 112 title band, faded into the page over
    /// its last 24 rows.
    pub fn band(&mut self, y: i16, palette: &[u8], index: &[u8], ready: i16) {
        for y1 in self.rows(y, ready) {
            let j = y1 - y;
            let a = if j < 88 { 32 } else { ((112 - j) as u32 * 32) / 24 };
            let row = &index[j as usize * 320..][..320];
            self.each(0, y1, 320, |x, b| {
                let at = usize::from(row[x as usize]) * 2;
                let c = u16::from_le_bytes([palette[at], palette[at + 1]]);
                if a >= 32 { c } else { over(b, c, a) }
            });
        }
    }

    pub fn star(&mut self, x: i16, y: i16, c: u32) {
        self.pb.draw_bitmap_1bpp(x, y, 7, 7, &STAR, Color::from_rgb565(to565(c)), None);
    }

    /// The favorite badge on a tile corner.
    pub fn badge(&mut self, x: i16, y: i16, on: bool) {
        let mono = self.s.look == Look::Mono;
        let (disc, star) = if mono { if on { (0, 0xFFFFFF) } else { (0xFFFFFF, 0) } } else { (0x0B0F20, self.s.star) };
        self.round(x, y, 12, 11, 3, [disc; 2]);
        self.star(x + 2, y + 2, star);
    }

    pub fn logo(&mut self, x: i16, y: i16, k: i16, fg: u32, r: u32) {
        for (j, row) in LOGO.iter().enumerate() {
            let y1 = y + j as i16 * k;
            if self.sees(x, y1, LOGO_W * k, k) {
                for (i, &b) in row.iter().enumerate() {
                    if b != b'.' {
                        self.fill(x + i as i16 * k, y1, k, k, if b == b'r' { r } else { fg });
                    }
                }
            }
        }
    }

    /// The word mark of the header in this theme.
    pub fn brand(&mut self) {
        let [fg, r] = self.s.logo;
        if self.s.look == Look::Retro {
            self.logo(10, 4, 2, RETRO_INK, RETRO_INK);
            self.logo(8, 2, 2, fg, r);
        } else {
            self.logo(10, 6, 1, fg, r);
        }
    }

    /// Colours of the header text; Retro puts it on a plate.
    pub fn header_text(&mut self, right: i16, s: &str) {
        let w = self.ui.width(s);
        let c = match self.s.look {
            Look::Retro => {
                self.fill(right - w - 4, 2, w + 8, 18, RETRO_INK);
                0x5CF0D0
            }
            Look::Light => 0xC8D2E6,
            _ => self.s.dim,
        };
        self.text(right - w, 2, s, c);
    }

    // ------------------------------------------------------------- text ----

    pub fn text(&mut self, x: i16, y: i16, s: &str, c: u32) -> i16 {
        if !ui::touches(self.band, Rect::new(0, y, 320, i16::from(self.ui.font.height()))) {
            return 0;
        }
        ui::text(self.pb, self.ui, x, y, s, Color::from_rgb565(to565(c)), None)
    }

    /// Text shortened to `max` px; measured only when its rows are drawn.
    pub fn fit(&mut self, x: i16, y: i16, s: &str, max: i16, c: u32) -> i16 {
        if !self.sees(0, y, 320, 16) {
            return 0;
        }
        let s = clip(self.ui, s, max);
        self.text(x, y, s.as_str(), c)
    }

    /// The same glyphs twice, one pixel apart.
    pub fn bold(&mut self, x: i16, y: i16, s: &str, c: u32) -> i16 {
        if !self.sees(0, y, 320, 16) {
            return 0;
        }
        self.text(x, y, s, c);
        self.text(x + 1, y, s, c) + 1
    }

    pub fn center(&mut self, cx: i16, y: i16, s: &str, c: u32) {
        if self.sees(0, y, 320, 16) {
            let w = self.ui.width(s);
            self.text(cx - w / 2, y, s, c);
        }
    }

    pub fn right(&mut self, x: i16, y: i16, s: &str, c: u32) {
        if self.sees(0, y, 320, 16) {
            let w = self.ui.width(s);
            self.text(x - w, y, s, c);
        }
    }

    /// Double-size text for the title band of a game without art.
    pub fn title(&mut self, x: i16, y: i16, s: &str, c: u32) {
        if !self.sees(x, y, 320, 32) {
            return;
        }
        let mut bits = [0u8; 32];
        let mut cx = x;
        for unit in littledors_sdk::text::Units::new(s) {
            let Some(ch) = littledors_sdk::text::composed_scalar(unit).or_else(|| unit.chars().next()) else { continue };
            let (w, h) = self.ui.font.rasterize_glyph(ch, &mut bits);
            let stride = usize::from(w).div_ceil(8);
            for y1 in self.rows(y, i16::from(h) * 2) {
                let j = ((y1 - y) / 2) as usize;
                for i in 0..usize::from(w) {
                    if bits[j * stride + i / 8] >> (7 - i % 8) & 1 != 0 {
                        self.fill(cx + 2 * i as i16, y1, 2, 1, c);
                    }
                }
            }
            cx += 2 * i16::from(w);
        }
    }

    /// 6 x 8 ASCII for key caps, file names and ranks.
    pub fn small(&mut self, x: i16, y: i16, s: &str, c: u32) -> i16 {
        for y1 in self.rows(y, 8) {
            for (n, b) in s.bytes().enumerate() {
                let bits = SMALL[usize::from(b.clamp(32, 127) - 32) * 8 + (y1 - y) as usize];
                for k in 0..6 {
                    if bits >> k & 1 != 0 {
                        self.fill(x + n as i16 * 6 + k, y1, 1, 1, c);
                    }
                }
            }
        }
        s.len() as i16 * 6
    }

    pub fn meter(&mut self, x: i16, y: i16, w: i16, permille: u32) {
        let lit = (w as u32 * permille.min(1000) / 1000) as i16;
        match self.s.look {
            Look::Retro => {
                for k in 0..w / 6 {
                    let on = k * 6 < lit;
                    self.fill(x + k * 6, y, 4, 8, if on { mix(0x5CF0D0, 0xFF4F8B, k as u32 * 1536 / w as u32) } else { self.s.track });
                }
            }
            Look::Mono => {
                self.fill(x, y, w, 8, 0);
                self.fill(x + lit, y + 1, w - lit - 1, 6, 0xFFFFFF);
            }
            _ => {
                self.round(x, y, w, 8, 3, [self.s.track; 2]);
                self.round(x, y, lit.max(6), 8, 3, self.s.pill);
            }
        }
    }
}

/// 1bpp stand-in of a colour icon.
fn mono(g: Glyph) -> crate::icons::Icon {
    use crate::icons::Icon;
    match g {
        Glyph::Files => Icon::Files,
        Glyph::Calc | Glyph::Math => Icon::Calc,
        Glyph::Littwren => Icon::Littwren,
        Glyph::Editor | Glyph::Ime => Icon::Editor,
        Glyph::Notes | Glyph::Organizer => Icon::Notes,
        Glyph::Sheet => Icon::Sheet,
        Glyph::Tracker | Glyph::Demo => Icon::Media,
        Glyph::Settings => Icon::Settings,
        Glyph::System => Icon::Info,
        Glyph::Games => Icon::Game,
        Glyph::Shell => Icon::Command,
        Glyph::Graphics | Glyph::Paint => Icon::Graphics,
        Glyph::Generic => Icon::Generic,
    }
}

/// The colour icon of a built-in 1bpp name (`icon=` in a sidecar).
pub fn glyph(i: crate::icons::Icon) -> Glyph {
    use crate::icons::Icon;
    match i {
        Icon::Files => Glyph::Files,
        Icon::Settings => Glyph::Settings,
        Icon::Memory | Icon::Info => Glyph::System,
        Icon::Calc => Glyph::Calc,
        Icon::Littwren => Glyph::Littwren,
        Icon::Editor => Glyph::Editor,
        Icon::Notes => Glyph::Notes,
        Icon::Sheet => Glyph::Sheet,
        Icon::Media => Glyph::Demo,
        Icon::Graphics => Glyph::Graphics,
        Icon::Game => Glyph::Games,
        Icon::Command => Glyph::Shell,
        Icon::Generic | Icon::Hello => Glyph::Generic,
    }
}

/// `s` cut to `max` px with a trailing ellipsis when it does not fit.
pub fn clip(ui: &Ctx<'_>, s: &str, max: i16) -> Buf<96> {
    // No glyph is wider than a half-width cell per UTF-8 byte.
    if s.len() as i16 * ui.cell_w() <= max {
        return Buf::from(s);
    }
    let dots = ui.width("…");
    let (mut at, mut keep, mut w) = (0, 0, 0);
    for unit in littledors_sdk::text::Units::new(s) {
        w += ui.width(unit);
        if w > max {
            let mut b = Buf::from(s[..keep].trim_end());
            b.push("…");
            return b;
        }
        at += unit.len();
        if w + dots <= max {
            keep = at;
        }
    }
    Buf::from(s)
}

/// Two lines at most, broken at a space (or any character for Japanese).
pub fn wrap2<'s>(ui: &Ctx<'_>, s: &'s str, max: i16) -> (&'s str, &'s str) {
    if s.len() as i16 * ui.cell_w() <= max || ui.width(s) <= max {
        return (s, "");
    }
    let (mut end, mut space, mut at, mut w) = (0, 0, 0, 0);
    for unit in littledors_sdk::text::Units::new(s) {
        w += ui.width(unit);
        if w > max {
            break;
        }
        at += unit.len();
        end = at;
        if unit == " " {
            space = at;
        }
    }
    let cut = if space > 0 { space } else { end };
    (s[..cut].trim_end(), &s[cut..])
}
