//! Screen protection inside System Manager (stage G1): savers, a black
//! screen, their timer and the settings that choose them.
//!
//! The backlight stays on: this app has no way to dim or switch it off
//!.
//! Savers draw dim, moving pictures on black. A picture is a function of
//! `Saver` only, and each step names the few rectangles that changed.
use super::skin::{self, Cv};
use crate::Damage;
use littledors_gui::render::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Stars,
    Logo,
    Plasma,
    Aurora,
    Orbit,
    Clock,
    Black,
}

impl Kind {
    pub const ALL: [Self; 7] = [Self::Stars, Self::Logo, Self::Plasma, Self::Aurora, Self::Orbit, Self::Clock, Self::Black];
}

/// Milliseconds per step: Eco, Standard, Showcase.
const PERIOD: [u64; 3] = [200, 80, 40];
const STARS: usize = 40;
/// Stars moved per step; two rectangles each.
const MOVED: usize = 4;
/// Height of the strip the area savers refresh per step.
const STRIP: i16 = 16;
const ORBS: usize = 3;

#[derive(Clone, Copy)]
struct Star {
    x: i16,
    y: i16,
    z: i16,
}

pub struct Saver {
    pub kind: Kind,
    /// Where it is drawn: the whole screen, or the preview window.
    pub area: Rect,
    level: u8,
    due: u64,
    step: u32,
    seed: u32,
    stars: [Star; STARS],
    /// Phase each strip was last drawn with.
    strips: [u16; 20],
    /// Logo and clock position, and the logo's direction.
    at: (i16, i16),
    dir: (i16, i16),
    orbs: [(i16, i16); ORBS],
    /// Minutes since boot, for the clock.
    pub minutes: u32,
}

/// Quarter-wave sine, 0..=64, over 256 steps per turn.
fn sine(a: u32) -> i32 {
    static Q: [u8; 17] = [0, 6, 12, 19, 24, 30, 36, 41, 45, 49, 53, 56, 59, 61, 63, 64, 64];
    let a = a & 255;
    let (k, neg) = if a < 128 { (a, false) } else { (a - 128, true) };
    let k = if k > 64 { 128 - k } else { k };
    let (i, f) = ((k / 4) as usize, (k % 4) as i32);
    let v = (i32::from(Q[i]) * (4 - f) + i32::from(Q[(i + 1).min(16)]) * f) / 4;
    if neg { -v } else { v }
}

/// Dim ramps: no channel above 0x70, so nothing is drawn bright.
static PLASMA: [u32; 8] = [0x000004, 0x080418, 0x140830, 0x240C44, 0x38104C, 0x501848, 0x642838, 0x703C28];
static AURORA: [u32; 8] = [0x000006, 0x00060E, 0x001018, 0x002024, 0x00342C, 0x044A34, 0x105C3C, 0x246C48];

impl Saver {
    pub const fn new() -> Self {
        Self {
            kind: Kind::Stars,
            area: Rect::EMPTY,
            level: 0,
            due: 0,
            step: 0,
            seed: 1,
            stars: [Star { x: 0, y: 0, z: 1 }; STARS],
            strips: [0; 20],
            at: (0, 0),
            dir: (1, 1),
            orbs: [(0, 0); ORBS],
            minutes: 0,
        }
    }

    fn random(&mut self) -> u32 {
        // xorshift32
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    fn below(&mut self, n: i16) -> i16 {
        ((self.random() >> 16) * n.max(1) as u32 >> 16) as i16
    }

    pub fn start(&mut self, kind: Kind, area: Rect, level: u8, now: u64) {
        self.kind = kind;
        self.area = area;
        self.level = level.min(2);
        self.seed = (now as u32).wrapping_mul(2_654_435_761) | 1;
        self.step = 0;
        self.due = now + PERIOD[usize::from(self.level)];
        self.minutes = (now / 60_000) as u32;
        for k in 0..STARS {
            let z = 40 + self.below(260);
            self.stars[k] = self.star(z);
        }
        for k in 0..20 {
            self.strips[k] = 0;
        }
        let (w, h) = self.object();
        self.at = (self.below(area.w - w), self.below(area.h - h));
        self.dir = (1, 1);
        self.place_orbs();
    }

    fn star(&mut self, z: i16) -> Star {
        Star { x: self.below(400) - 200, y: self.below(400) - 200, z }
    }

    /// Screen rectangle of a star (empty when it left the area).
    fn dot(&self, s: Star) -> Rect {
        let k = |v: i16| (i32::from(v) * 40 / i32::from(s.z)) as i16;
        let n = if s.z < 90 { 2 } else { 1 };
        Rect::new(self.area.x + self.area.w / 2 + k(s.x), self.area.y + self.area.h / 2 + k(s.y), n, n).intersect(self.area)
    }

    /// Size of the moving object of the logo and clock savers.
    fn object(&self) -> (i16, i16) {
        match self.kind {
            Kind::Logo => (skin::LOGO_W * 2, 18),
            // "99999:59" at double size.
            _ => (128, 32),
        }
    }

    fn orb(&self, k: usize) -> Rect {
        let (x, y) = self.orbs[k];
        Rect::new(self.area.x + self.area.w / 2 + x - 4, self.area.y + self.area.h / 2 + y - 4, 8, 8).intersect(self.area)
    }

    fn place_orbs(&mut self) {
        let r = i32::from(self.area.w.min(self.area.h)) / 2 - 8;
        for k in 0..ORBS {
            let a = self.step * [3, 2, 1][k] + k as u32 * 85;
            // The orbits breathe, so no ring of pixels is favoured.
            let r = r * (3 + k as i32) / 6 + sine(self.step / 3 + k as u32 * 40) * r / 640;
            self.orbs[k] = ((sine(a + 64) * r / 64) as i16, (sine(a) * r / 64) as i16);
        }
    }

    /// Advance when due. Never more than eight small rectangles.
    pub fn tick(&mut self, now: u64) -> Damage {
        let mut d = Damage::new();
        if now < self.due || self.kind == Kind::Black {
            return d;
        }
        self.due = now + PERIOD[usize::from(self.level)];
        self.step = self.step.wrapping_add(1);
        match self.kind {
            Kind::Stars => {
                let first = self.step as usize * MOVED % STARS;
                for k in first..first + MOVED {
                    let s = self.stars[k];
                    d.push(self.dot(s));
                    let near = Star { z: s.z - 6 - s.z / 16, ..s };
                    self.stars[k] = if near.z < 24 || self.dot(near).is_empty() { self.star(300) } else { near };
                    d.push(self.dot(self.stars[k]));
                }
            }
            Kind::Plasma | Kind::Aurora => {
                let n = (self.area.h as usize).div_ceil(STRIP as usize).min(20);
                let k = self.step as usize % n;
                self.strips[k] = self.step as u16;
                let y = self.area.y + k as i16 * STRIP;
                d.push(Rect::new(self.area.x, y, self.area.w, STRIP).intersect(self.area));
            }
            Kind::Logo => {
                let (w, h) = self.object();
                let old = self.rect();
                let go = |v: i16, d: i16, max: i16| if v + d < 0 || v + d > max { (v - d, -d) } else { (v + d, d) };
                let (x, dx) = go(self.at.0, self.dir.0, self.area.w - w);
                let (y, dy) = go(self.at.1, self.dir.1, self.area.h - h);
                (self.at, self.dir) = ((x.max(0), y.max(0)), (dx, dy));
                d.push(old.union(self.rect()));
            }
            Kind::Orbit => {
                (0..ORBS).for_each(|k| { d.push(self.orb(k)); });
                self.place_orbs();
                (0..ORBS).for_each(|k| { d.push(self.orb(k)); });
            }
            Kind::Clock => {
                // Jumps every eight seconds; between jumps nothing is sent.
                let minutes = (now / 60_000) as u32;
                let jump = u64::from(self.step) * PERIOD[usize::from(self.level)] % 8000 < PERIOD[usize::from(self.level)];
                if jump || minutes != self.minutes {
                    self.minutes = minutes;
                    d.push(self.rect());
                    if jump {
                        let (w, h) = self.object();
                        self.at = (self.below(self.area.w - w), self.below(self.area.h - h));
                        d.push(self.rect());
                    }
                }
            }
            Kind::Black => {}
        }
        d
    }

    fn rect(&self) -> Rect {
        let (w, h) = self.object();
        Rect::new(self.area.x + self.at.0, self.area.y + self.at.1, w, h).intersect(self.area)
    }

    pub fn paint(&self, cv: &mut Cv<'_, '_>) {
        let a = self.area;
        if !cv.sees(a.x, a.y, a.w, a.h) {
            return;
        }
        let prev = crate::ui::clip(cv.pb, a);
        if !matches!(self.kind, Kind::Plasma | Kind::Aurora) {
            cv.fill(a.x, a.y, a.w, a.h, 0);
        }
        match self.kind {
            Kind::Stars => {
                for &s in &self.stars {
                    let r = self.dot(s);
                    if cv.sees(r.x, r.y, r.w, r.h) {
                        let v = (150 - i32::from(s.z) / 2).clamp(40, 120) as u32;
                        cv.fill(r.x, r.y, r.w, r.h, v << 16 | v << 8 | (v + 24));
                    }
                }
            }
            Kind::Plasma | Kind::Aurora => self.paint_field(cv),
            Kind::Logo => {
                let r = self.rect();
                cv.logo(r.x, r.y, 2, 0x4A5678, 0x7A5A28);
            }
            Kind::Orbit => {
                for k in 0..ORBS {
                    let r = self.orb(k);
                    cv.round(r.x, r.y, r.w, r.h, 3, [[0x6A4A20; 2], [0x284878; 2], [0x5A2850; 2]][k]);
                }
            }
            Kind::Clock => {
                let r = self.rect();
                let t = crate::text::Buf::<16>::format(format_args!("{}:{:02}", self.minutes / 60, self.minutes % 60));
                cv.title(r.x, r.y, t.as_str(), 0x5A6480);
            }
            Kind::Black => {}
        }
        crate::ui::restore(cv.pb, prev);
    }

    /// Plasma and aurora in 8 x 8 cells.
    fn paint_field(&self, cv: &mut Cv<'_, '_>) {
        let a = self.area;
        for k in 0..(a.h as usize).div_ceil(STRIP as usize).min(20) {
            let t = u32::from(self.strips[k]);
            for half in 0..2 {
                let y = a.y + k as i16 * STRIP + half * 8;
                if !cv.sees(a.x, y, a.w, 8) {
                    continue;
                }
                let v = (k as u32 * 2 + half as u32) * 6;
                for i in 0..(a.w + 7) / 8 {
                    let u = i as u32 * 5;
                    let c = if self.kind == Kind::Plasma {
                        let s = sine(u + t) + sine(v + t * 3 / 4 + 90) + sine((u + v) / 2 + t / 2);
                        PLASMA[((s + 192) * 8 / 385) as usize]
                    } else {
                        // Curtains hanging from a slowly waving edge.
                        let edge = 60 + sine(u + t / 2) / 2 + sine(u * 3 + t) / 6;
                        let below = v as i32 - edge;
                        let glow = if below < 0 { 64 + below * 3 } else { 64 - below };
                        let glow = glow + sine(u * 7 + t) / 6;
                        AURORA[(glow.clamp(0, 63) / 8) as usize]
                    };
                    cv.fill(a.x + i * 8, y, 8, 8, c);
                }
            }
        }
    }
}
