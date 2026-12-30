//! Reusable `#![no_std]` fixed-point 2D particle engine for LittleVanguard.
//!
//! Design goals (LittleDOʳS SDK Showcase):
//! - Zero heap allocation (`heap = 0`), fixed-capacity pool (`MAX_PARTICLES = 160`).
//! - Q12.4 fixed-point kinematics (16 sub-pixels = 1 logical pixel) with gravity,
//!   buoyancy, air drag, wind drift, and deterministic LCG RNG.
//! - Priority-based allocation so critical boss/explosion/splash effects never
//!   drop due to ambient background embers or exhaust particles.
//! - Direct scanline compositing (`render_row`) into the existing 320-pixel RGB565
//!   row buffer — zero extra IPC draw calls and strict bullet-visibility layering.

use crate::stage::triangle;
use crate::water::Water;
use crate::{FIELD, WIDTH};

pub const MAX_PARTICLES: usize = 160;

const fn rgb(r: u16, g: u16, b: u16) -> u16 {
    ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
}

/// 3-instruction RGB565 50% translucent blend.
#[inline(always)]
const fn half(a: u16, b: u16) -> u16 {
    ((a & 0xf7de) >> 1) + ((b & 0xf7de) >> 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ParticleKind {
    WaterDrop,
    WaterFoam,
    Spark,
    Debris,
    Smoke,
    Flash,
    Ember,
    Dust,
    Electric,
    Thruster,
    ShieldGlint,
    Ring,
    Fireball,
}

#[derive(Clone, Copy)]
pub struct Particle {
    pub x: i16,      // Q12.4 fixed-point
    pub y: i16,      // Q12.4 fixed-point
    pub vx: i16,     // Q12.4 per tick
    pub vy: i16,     // Q12.4 per tick
    pub life: u8,    // remaining ticks (0 = inactive)
    pub max_life: u8,
    pub kind: ParticleKind,
    pub size: u8,    // 1..=3 logical pixels
    pub priority: u8, // 0 = ambient, 1 = minor, 2 = combat, 3 = critical
    pub flags: u8,   // bit 0: background layer, bit 1: can trigger secondary water ripple
}

const EMPTY: Particle = Particle {
    x: 0,
    y: 0,
    vx: 0,
    vy: 0,
    life: 0,
    max_life: 1,
    kind: ParticleKind::Spark,
    size: 1,
    priority: 0,
    flags: 0,
};

pub const FLAG_BG: u8 = 1 << 0;
pub const FLAG_RIPPLE: u8 = 1 << 1;

pub struct ParticleSystem {
    pub items: [Particle; MAX_PARTICLES],
    rng_state: u32,
    pub peak_active: usize,
    pub secondary_ripples: u32,
}

impl ParticleSystem {
    pub const fn new() -> Self {
        Self {
            items: [EMPTY; MAX_PARTICLES],
            rng_state: 0x51a7_9c3d,
            peak_active: 0,
            secondary_ripples: 0,
        }
    }

    pub fn clear(&mut self) {
        self.items.fill(EMPTY);
    }

    pub fn active_count(&self) -> usize {
        self.items.iter().filter(|p| p.life > 0).count()
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.rng_state >> 8
    }

    /// Signed integer in `[-half, +half]`.
    #[inline]
    fn range_signed(&mut self, half: i16) -> i16 {
        if half <= 0 {
            return 0;
        }
        let span = (i32::from(half) * 2 + 1) as u32;
        (self.next_u32() % span) as i16 - half
    }

    /// Unsigned integer in `[low, high]`.
    #[inline]
    fn range_u8(&mut self, low: u8, high: u8) -> u8 {
        if high <= low {
            return low;
        }
        let span = u32::from(high - low) + 1;
        low + (self.next_u32() % span) as u8
    }

    /// Allocate a slot using priority-aware eviction when full.
    pub fn spawn(&mut self, p: Particle) -> bool {
        if p.life == 0 {
            return false;
        }
        // 1. Prefer any inactive slot
        if let Some(slot) = self.items.iter_mut().find(|s| s.life == 0) {
            *slot = p;
            return true;
        }
        // 2. Evict lowest-priority (tie-break: lowest remaining life) if strictly lower priority,
        //    or equal priority if new particle is critical (priority >= 2) and victim is nearly expired.
        let mut best_idx = None;
        let mut best_score = u16::MAX;
        for (i, s) in self.items.iter().enumerate() {
            if s.priority < p.priority || (s.priority == p.priority && p.priority >= 2 && s.life <= 4) {
                let score = (u16::from(s.priority) << 8) | u16::from(s.life);
                if score < best_score {
                    best_score = score;
                    best_idx = Some(i);
                }
            }
        }
        if let Some(idx) = best_idx {
            self.items[idx] = p;
            true
        } else {
            false
        }
    }

    /// Advance all active particles by one 30 Hz tick.
    /// In Stage 1 (`stage == 0`), falling water droplets and heavy debris interact
    /// with `water` and create bounded secondary ripples without spawning runaway loops.
    pub fn step(&mut self, stage: u8, scroll: i32, tick: u32, water: &mut Water) {
        let mut active = 0usize;
        let mut ripples_this_tick = 0u8;

        for p in &mut self.items {
            if p.life == 0 {
                continue;
            }
            p.life -= 1;
            if p.life == 0 {
                continue;
            }

            // Apply physical forces by particle kind
            match p.kind {
                ParticleKind::WaterDrop => {
                    p.vy = (p.vy + 5).clamp(-96, 112); // Crisp parabolic water gravity
                    p.vx -= p.vx / 24;                // Mild air drag
                }
                ParticleKind::WaterFoam => {
                    p.vx = (p.vx - 2).clamp(-48, 24); // Drift with sea scroll
                    p.vy = p.vy / 2;
                }
                ParticleKind::Spark => {
                    p.vy = (p.vy + 1).clamp(-96, 96);
                    p.vx -= p.vx / 14; // Fast sparks cool and decelerate
                    p.vy -= p.vy / 14;
                }
                ParticleKind::Debris => {
                    p.vy = (p.vy + 5).clamp(-96, 112); // Heavy metallic gravity
                    p.vx -= p.vx / 32;
                }
                ParticleKind::Smoke => {
                    p.vy = (p.vy - 1).clamp(-26, 20); // Buoyant slow rise
                    p.vx = (p.vx - 1).clamp(-40, 32); // Slight wind drift left
                }
                ParticleKind::Flash => {
                    p.vx = 0;
                    p.vy = 0;
                }
                ParticleKind::Ember => {
                    p.vy = (p.vy - 1).clamp(-28, 8); // Rising heat draft
                    let sway = triangle(tick as i32 * 3 + i32::from(p.x / 16), 48) / 28;
                    p.vx = (p.vx + sway).clamp(-24, 16);
                }
                ParticleKind::Dust => {
                    p.vy = (p.vy + 1).clamp(-32, 32);
                    p.vx -= p.vx / 12;
                }
                ParticleKind::Electric => {
                    p.vx = -p.vx / 2;
                    p.vy = -p.vy / 2;
                }
                ParticleKind::Thruster => {
                    p.vx -= 2;
                }
                ParticleKind::ShieldGlint => {
                    p.vx -= p.vx / 10;
                    p.vy -= p.vy / 10;
                }
                ParticleKind::Ring => {
                    // Expanding translucent pressure ring: `vx` stores current radius in Q4
                    p.vx = p.vx.saturating_add(p.vy);
                }
                ParticleKind::Fireball => {
                    // Organic expanding/rising fireball puff with air drag
                    p.vx -= p.vx / 12;
                    p.vy = (p.vy - 1).clamp(-22, 24);
                    p.vy -= p.vy / 14;
                }
            }

            if p.kind != ParticleKind::Ring {
                p.x = p.x.saturating_add(p.vx);
                p.y = p.y.saturating_add(p.vy);
            }

            let px = p.x / 16;
            let py = p.y / 16;

            // Early out-of-bounds culling
            if !(-12..(WIDTH as i16 + 12)).contains(&px) || !(-8..(FIELD as i16 + 4)).contains(&py) {
                p.life = 0;
                continue;
            }

            // Stage 1 water re-entry: falling droplets/debris excite bounded secondary ripples
            if stage == 0 && p.vy > 0 && matches!(p.kind, ParticleKind::WaterDrop | ParticleKind::Debris) {
                let col = (px.clamp(0, WIDTH as i16 - 1) / 4) as usize;
                let surf = water.surface_at_col(col, scroll + i32::from(px), tick);
                if py >= surf {
                    if (p.flags & FLAG_RIPPLE) != 0 && ripples_this_tick < 4 {
                        water.excite(px, 4, 1, 24);
                        ripples_this_tick += 1;
                        self.secondary_ripples = self.secondary_ripples.saturating_add(1);
                    }
                    // Convert droplet into brief surface foam instead of spawning new droplets
                    p.kind = ParticleKind::WaterFoam;
                    p.y = (surf - 1) * 16;
                    p.vx = -12;
                    p.vy = 0;
                    p.life = p.life.min(6);
                    p.max_life = 6;
                    p.size = 1;
                    p.flags = FLAG_BG;
                }
            }

            active += 1;
        }

        if active > self.peak_active {
            self.peak_active = active;
        }
    }

    // -----------------------------------------------------------------------
    // Physical Emitters
    // -----------------------------------------------------------------------

    /// Ballistic fan-shaped water splash replacing the static splash sprite.
    /// `scale`: 1 = bullet impact, 2 = boat/destroyer sink, 3 = Tidebreaker boss sink.
    pub fn emit_water_splash(&mut self, x: i16, y: i16, scale: u8) {
        let count = match scale {
            0 | 1 => 9,
            2 => 20,
            _ => 30,
        };
        let vy_base: i16 = match scale {
            0 | 1 => -38,
            2 => -56,
            _ => -74,
        };
        let vx_spread: i16 = match scale {
            0 | 1 => 26,
            2 => 44,
            _ => 58,
        };
        let prio = if scale >= 3 { 3 } else { 2 };

        for i in 0..count {
            let vx = self.range_signed(vx_spread);
            let center_boost = (vx_spread - vx.abs()) / 3;
            let vy = vy_base - center_boost - i16::from(self.range_u8(0, 18));
            let life = self.range_u8(22 + scale * 8, 36 + scale * 8);
            let size = if i < count / 3 { 2 } else { 1 };
            let ripple = if i % 3 == 0 { FLAG_RIPPLE } else { 0 };
            let px = (x + self.range_signed(3 + scale as i16 * 2)) * 16;
            let py = (y - i16::from(self.range_u8(0, 3))) * 16;
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::WaterDrop, size, priority: prio, flags: ripple,
            });
        }
        // Surface foam burst at impact origin + translucent water pressure ring for large splashes
        if scale >= 2 {
            self.emit_ring(x, y - 2, if scale >= 3 { 28 } else { 18 }, true);
        }
        for _ in 0..(2 + scale * 2) {
            let life = self.range_u8(10, 18);
            let px = (x + self.range_signed(6 + scale as i16 * 3)) * 16;
            let vx = self.range_signed(18) - 8;
            let vy = -i16::from(self.range_u8(2, 8));
            self.spawn(Particle {
                x: px, y: y * 16, vx, vy, life, max_life: life,
                kind: ParticleKind::WaterFoam, size: 2, priority: 1, flags: FLAG_BG,
            });
        }
    }

    /// Subtle trailing foam & spray for naval ships.
    pub fn emit_ship_wake(&mut self, x: i16, y: i16, heavy: bool) {
        let n = if heavy { 2 } else { 1 };
        for _ in 0..n {
            let life = self.range_u8(8, 15);
            let px = (x + self.range_signed(4)) * 16;
            let vx = -14 - i16::from(self.range_u8(0, 12));
            let vy = -i16::from(self.range_u8(4, 12));
            let kind = if heavy && (self.next_u32() & 1) == 0 {
                ParticleKind::WaterDrop
            } else {
                ParticleKind::WaterFoam
            };
            self.spawn(Particle {
                x: px, y: (y - 1) * 16, vx, vy, life, max_life: life,
                kind, size: 1, priority: 0, flags: FLAG_BG,
            });
        }
    }

    /// Impact sparks when a projectile hits armor (`is_laser` = cyan piercing sparks).
    pub fn emit_hit_spark(&mut self, x: i16, y: i16, is_laser: bool) {
        let count = if is_laser { 7 } else { 4 };
        for _ in 0..count {
            let vx = -i16::from(self.range_u8(18, 48));
            let vy = self.range_signed(34);
            let life = self.range_u8(6, 12);
            self.spawn(Particle {
                x: x * 16, y: y * 16, vx, vy, life, max_life: life,
                kind: if is_laser { ParticleKind::Electric } else { ParticleKind::Spark },
                size: 1, priority: 1, flags: 0,
            });
        }
    }

    /// Multi-stage physical explosion: incandescent flash + irregular expanding fireballs +
    /// radial sparks + hot-to-cool metal debris + diffusing translucent smoke + pressure ring.
    /// `tier`: 0 = small fighter/skimmer, 1 = heavy enemy/turret/destroyer, 2 = boss part break, 3 = boss final blast.
    pub fn emit_explosion(&mut self, x: i16, y: i16, tier: u8) {
        let prio = if tier >= 2 { 3 } else { 2 };
        // Expanding translucent pressure ring
        self.emit_ring(x, y, 12 + tier * 9, false);
        // Brief incandescent white-hot core flash
        self.spawn(Particle {
            x: x * 16, y: y * 16, vx: 0, vy: 0,
            life: 4 + tier, max_life: 4 + tier,
            kind: ParticleKind::Flash, size: 4 + tier, priority: prio, flags: 0,
        });

        // Irregular expanding fireball puffs (organic cluster, translucent edges — never round icons)
        let balls = 2 + tier;
        for i in 0..balls {
            let spread = 3 + i16::from(tier) * 2;
            let px = (x + self.range_signed(spread)) * 16;
            let py = (y + self.range_signed(spread)) * 16;
            let vx = self.range_signed(14 + i16::from(tier) * 4);
            let vy = self.range_signed(12 + i16::from(tier) * 3) - 3;
            let life = self.range_u8(10 + tier * 2, 16 + tier * 3);
            let max_r = 4 + tier + (i & 1);
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Fireball, size: max_r, priority: prio, flags: 0,
            });
        }

        let sparks = match tier { 0 => 9, 1 => 15, 2 => 20, _ => 26 };
        let speed: i16 = 34 + i16::from(tier) * 14;
        for _ in 0..sparks {
            let vx = self.range_signed(speed);
            let vy = self.range_signed(speed);
            let life = self.range_u8(9 + tier * 2, 18 + tier * 4);
            let px = (x + self.range_signed(3)) * 16;
            let py = (y + self.range_signed(3)) * 16;
            let size = if tier >= 2 && (self.next_u32() & 3) == 0 { 2 } else { 1 };
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Spark, size, priority: prio, flags: 0,
            });
        }

        let debris = match tier { 0 => 3, 1 => 6, 2 => 8, _ => 11 };
        for _ in 0..debris {
            let vx = self.range_signed(28 + i16::from(tier) * 8);
            let vy = -i16::from(self.range_u8(16, 42 + tier * 8));
            let life = self.range_u8(18, 34);
            let px = (x + self.range_signed(4)) * 16;
            let py = (y + self.range_signed(4)) * 16;
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Debris, size: 2, priority: prio, flags: FLAG_RIPPLE,
            });
        }

        let smoke = 3 + tier * 2;
        for _ in 0..smoke {
            let life = self.range_u8(18, 30);
            let px = (x + self.range_signed(7)) * 16;
            let py = (y + self.range_signed(5)) * 16;
            let vx = self.range_signed(12) - 8;
            let vy = -i16::from(self.range_u8(5, 14));
            let sz = self.range_u8(3, 5 + (tier / 2));
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Smoke, size: sz, priority: 1, flags: FLAG_BG,
            });
        }
    }

    /// Stage 2 Cavern: rising volcanic embers or rock-impact dust.
    pub fn emit_cavern_ember(&mut self, x: i16, y: i16) {
        let life = self.range_u8(24, 42);
        let vx = self.range_signed(8) - 6;
        let vy = -i16::from(self.range_u8(8, 18));
        self.spawn(Particle {
            x: x * 16, y: y * 16, vx, vy, life, max_life: life,
            kind: ParticleKind::Ember, size: 1, priority: 0, flags: FLAG_BG,
        });
    }

    pub fn emit_rock_dust(&mut self, x: i16, y: i16) {
        for _ in 0..8 {
            let life = self.range_u8(12, 22);
            let px = (x + self.range_signed(5)) * 16;
            let py = (y + self.range_signed(3)) * 16;
            let vx = self.range_signed(22) - 8;
            let vy = -i16::from(self.range_u8(6, 22));
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Dust, size: 2, priority: 1, flags: FLAG_BG,
            });
        }
    }

    /// Stage 3 Citadel: electrical arcs / sparks from damaged machinery.
    pub fn emit_citadel_arc(&mut self, x: i16, y: i16) {
        for _ in 0..4 {
            let life = self.range_u8(6, 12);
            let px = (x + self.range_signed(4)) * 16;
            let py = (y + self.range_signed(4)) * 16;
            let vx = self.range_signed(26);
            let vy = self.range_signed(26);
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Electric, size: 1, priority: 0, flags: FLAG_BG,
            });
        }
    }

    /// Player thruster exhaust trail & acceleration burst.
    pub fn emit_thruster(&mut self, x: i16, y: i16, boosting: bool) {
        let count = if boosting { 2 } else { 1 };
        for _ in 0..count {
            let life = self.range_u8(5, if boosting { 11 } else { 8 });
            let py = (y + self.range_signed(3)) * 16;
            let vx = -28 - if boosting { 22 } else { 0 } - i16::from(self.range_u8(0, 12));
            let vy = self.range_signed(4);
            self.spawn(Particle {
                x: x * 16, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::Thruster, size: 1, priority: 0, flags: FLAG_BG,
            });
        }
    }

    /// Damaged-hull trailing smoke & sparks when player shield is depleted (LV-F14B).
    pub fn emit_hull_damage(&mut self, x: i16, y: i16) {
        let life = self.range_u8(12, 20);
        let px = (x + self.range_signed(4)) * 16;
        let py = (y + self.range_signed(3)) * 16;
        let vx = -20 - i16::from(self.range_u8(0, 10));
        let vy = -i16::from(self.range_u8(2, 8));
        self.spawn(Particle {
            x: px,
            y: py,
            vx,
            vy,
            life,
            max_life: life,
            kind: ParticleKind::Smoke,
            size: 2,
            priority: 0,
            flags: FLAG_BG,
        });
        if (self.next_u32() & 1) == 0 {
            let slife = self.range_u8(6, 11);
            let svx = -26 - i16::from(self.range_u8(0, 14));
            let svy = self.range_signed(16);
            self.spawn(Particle {
                x: x * 16,
                y: y * 16,
                vx: svx,
                vy: svy,
                life: slife,
                max_life: slife,
                kind: ParticleKind::Spark,
                size: 1,
                priority: 0,
                flags: FLAG_BG,
            });
        }
    }

    /// Expanding translucent shockwave pressure ring (`wet` = cyan water ring, else warm gold).
    pub fn emit_ring(&mut self, x: i16, y: i16, max_radius_px: u8, wet: bool) {
        let life = 10 + max_radius_px / 4;
        let speed_q4 = ((i16::from(max_radius_px) * 16) / i16::from(life.max(1))).max(16);
        self.spawn(Particle {
            x: x * 16,
            y: y * 16,
            vx: 48, // initial radius = 3 px in Q4
            vy: speed_q4,
            life,
            max_life: life,
            kind: ParticleKind::Ring,
            size: u8::from(wet), // 1 = wet cyan, 0 = air gold
            priority: 3,
            flags: 0,
        });
    }

    /// Radial cyan shield impact glints when Vanguard's shield absorbs a hit.
    pub fn emit_shield_hit(&mut self, x: i16, y: i16) {
        for _ in 0..12 {
            let life = self.range_u8(10, 18);
            let px = (x + self.range_signed(6)) * 16;
            let py = (y + self.range_signed(6)) * 16;
            let vx = self.range_signed(38);
            let vy = self.range_signed(38);
            self.spawn(Particle {
                x: px, y: py, vx, vy, life, max_life: life,
                kind: ParticleKind::ShieldGlint, size: 1, priority: 2, flags: 0,
            });
        }
    }

    // -----------------------------------------------------------------------
    // Scanline Compositor (Zero extra IPC calls, strict RGB565 row write)
    // -----------------------------------------------------------------------

    /// Composite one scanline of either background (`bg_layer = true`) or foreground
    /// combat (`bg_layer = false`) particles directly into `out`.
    pub fn render_row(&self, y: i16, out: &mut [u16; WIDTH], bg_layer: bool) {
        for p in &self.items {
            if p.life == 0 || ((p.flags & FLAG_BG) != 0) != bg_layer {
                continue;
            }
            let px = p.x / 16;
            let py = p.y / 16;

            // Special scanline renderer for organic expanding Fireball & soft Smoke puffs
            if matches!(p.kind, ParticleKind::Fireball | ParticleKind::Smoke) {
                let dy = (y - py).abs();
                if dy > 6 {
                    continue;
                }
                let age_band = ((u16::from(p.life) * 4) / u16::from(p.max_life.max(1))).min(3);
                // Expand rapidly in early life, then shrink/dissipate
                let base_r = i16::from(p.size).max(2);
                let r = if p.kind == ParticleKind::Fireball {
                    match age_band {
                        3 => ((base_r * 3) >> 2) + 1,
                        2 => (base_r + 1).min(6),
                        1 => base_r.min(6),
                        _ => (base_r >> 1).max(1),
                    }
                } else {
                    (base_r + ((3 - age_band as i16) >> 1)).min(6)
                };
                if dy <= r {
                    // Division-free integer circle half-chord approximation for r <= 6
                    let dx = (r - ((dy * dy) >> 3)).max(0);
                    let x0 = (px - dx).clamp(0, WIDTH as i16) as usize;
                    let x1 = (px + dx + 1).clamp(0, WIDTH as i16) as usize;
                    if p.kind == ParticleKind::Fireball {
                        let (core, rim) = match age_band {
                            3 => (rgb(255, 252, 224), rgb(255, 204, 88)),
                            2 => (rgb(255, 212, 92), rgb(244, 114, 44)),
                            1 => (rgb(236, 108, 42), rgb(168, 44, 38)),
                            _ => (rgb(156, 48, 40), rgb(92, 34, 42)),
                        };
                        let core_dx = (dx - 1).max(0);
                        let cx0 = (px - core_dx).clamp(0, WIDTH as i16) as usize;
                        let cx1 = (px + core_dx + 1).clamp(0, WIDTH as i16) as usize;
                        for (ix, dst) in out[x0..x1].iter_mut().enumerate() {
                            let gx = x0 + ix;
                            if age_band >= 2 && gx >= cx0 && gx < cx1 && dy < r {
                                *dst = core;
                            } else {
                                *dst = half(*dst, rim);
                            }
                        }
                    } else {
                        let scol = match age_band {
                            3 => rgb(118, 96, 106),
                            2 => rgb(82, 70, 84),
                            _ => rgb(48, 44, 58),
                        };
                        for dst in &mut out[x0..x1] {
                            *dst = half(*dst, scol);
                        }
                    }
                }
                continue;
            }

            // Special scanline renderer for translucent expanding pressure rings (`Ring`)
            if p.kind == ParticleKind::Ring {
                let r = (p.vx / 16).max(2);
                let dy = (y - py).abs();
                if dy <= r {
                    let ring_col = if p.size != 0 { 0xcfff } else { 0xffd8 };
                    let age_band = ((u16::from(p.life) * 4) / u16::from(p.max_life.max(1))).min(3);
                    let thick = if age_band >= 2 { 2 } else { 1 };
                    // Fast integer octant span approximation for circle chord
                    let dx = (r - (dy * dy) / (2 * r).max(1)).max(0);
                    if dy >= r - thick {
                        let x0 = (px - dx).clamp(0, WIDTH as i16) as usize;
                        let x1 = (px + dx + 1).clamp(0, WIDTH as i16) as usize;
                        for dst in &mut out[x0..x1] {
                            *dst = half(*dst, ring_col);
                        }
                    } else {
                        for edge_x in [px - dx, px + dx - thick + 1] {
                            let x0 = edge_x.clamp(0, WIDTH as i16) as usize;
                            let x1 = (edge_x + thick).clamp(0, WIDTH as i16) as usize;
                            for dst in &mut out[x0..x1] {
                                *dst = half(*dst, ring_col);
                            }
                        }
                    }
                }
                continue;
            }

            let half_sz = i16::from(p.size) / 2;

            // Fast vertical rejection (check spark trail too when needed)
            let is_fast_spark = p.kind == ParticleKind::Spark && (p.vx.abs() + p.vy.abs()) > 28;
            let trail_y = if is_fast_spark { (p.y - p.vy) / 16 } else { py };
            let min_y = py.min(trail_y) - half_sz;
            let max_y = py.max(trail_y) + half_sz;
            if y < min_y || y > max_y {
                continue;
            }

            // Normalized remaining life ratio in 0..=3 (3 = brand new, 0 = expiring)
            let age_band = ((u16::from(p.life) * 4) / u16::from(p.max_life.max(1))).min(3);

            // Render short velocity afterglow trail for high-speed sparks
            if is_fast_spark && y == trail_y && y != py {
                let tx = (p.x - p.vx) / 16;
                if (0..WIDTH as i16).contains(&tx) {
                    let tc = if age_band >= 2 {
                        rgb(251, 129, 68)
                    } else {
                        rgb(168, 48, 58)
                    };
                    out[tx as usize] = half(out[tx as usize], tc);
                }
                continue;
            }

            if (y - py).abs() > half_sz {
                continue;
            }

            let translucent = matches!(
                p.kind,
                ParticleKind::Smoke | ParticleKind::WaterFoam | ParticleKind::Thruster | ParticleKind::Dust
            );
            let color = match p.kind {
                ParticleKind::WaterDrop => match age_band {
                    3 => rgb(232, 252, 246), // White spray crest
                    2 => rgb(142, 228, 232), // Pale cyan
                    1 => rgb(64, 186, 206),  // Bright aqua
                    _ => rgb(28, 126, 162),  // Deep ocean blue
                },
                ParticleKind::WaterFoam => match age_band {
                    2..=3 => rgb(212, 248, 236),
                    _ => rgb(96, 198, 206),
                },
                ParticleKind::Spark => match age_band {
                    3 => rgb(255, 253, 224), // White-hot
                    2 => rgb(255, 226, 112), // Bright yellow
                    1 => rgb(252, 134, 62),  // Vivid orange
                    _ => rgb(196, 54, 58),   // Cooling crimson
                },
                ParticleKind::Debris => {
                    // Hot-to-cool metallic shrapnel
                    if age_band == 3 {
                        0xfc60 // Molten orange-hot metal
                    } else if (p.life / 2) & 1 == 0 {
                        rgb(176, 204, 214) // Glinting steel edge
                    } else {
                        0x4228 // Cooled dark gunmetal
                    }
                }
                ParticleKind::Smoke => match age_band {
                    3 => rgb(118, 92, 108),
                    2 => rgb(82, 66, 86),
                    _ => rgb(48, 44, 64),
                },
                ParticleKind::Flash => {
                    if age_band >= 2 {
                        rgb(255, 253, 228)
                    } else {
                        rgb(255, 206, 98)
                    }
                }
                ParticleKind::Ember => match age_band {
                    3 => rgb(255, 236, 136),
                    2 => rgb(253, 136, 54),
                    _ => rgb(196, 58, 42),
                },
                ParticleKind::Dust => match age_band {
                    2..=3 => rgb(186, 116, 82),
                    _ => rgb(104, 56, 58),
                },
                ParticleKind::Electric => {
                    if p.life & 1 == 0 {
                        rgb(220, 252, 255)
                    } else {
                        rgb(68, 218, 224)
                    }
                }
                ParticleKind::Thruster => match age_band {
                    3 => rgb(216, 248, 242),
                    2 => rgb(82, 222, 206),
                    _ => rgb(36, 126, 152),
                },
                ParticleKind::ShieldGlint => {
                    if age_band >= 2 {
                        rgb(218, 250, 255)
                    } else {
                        rgb(76, 212, 226)
                    }
                }
                ParticleKind::Ring | ParticleKind::Fireball => 0xffd8,
            };

            let x0 = (px - half_sz).clamp(0, WIDTH as i16) as usize;
            let x1 = (px + half_sz + 1).clamp(0, WIDTH as i16) as usize;
            if x0 < x1 {
                if translucent {
                    for dst in &mut out[x0..x1] {
                        *dst = half(*dst, color);
                    }
                } else {
                    out[x0..x1].fill(color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_exhaustion_is_safe_and_prioritizes_critical_effects() {
        let mut ps = ParticleSystem::new();
        // Fill pool completely with ambient priority-0 embers
        for i in 0..MAX_PARTICLES + 40 {
            ps.emit_cavern_ember((i % 300) as i16, 100);
        }
        assert_eq!(ps.active_count(), MAX_PARTICLES);
        assert!(ps.items.iter().all(|p| p.priority == 0));

        // Emit a critical boss explosion (priority 3): must evict low-priority slots safely
        ps.emit_explosion(160, 80, 3);
        assert_eq!(ps.active_count(), MAX_PARTICLES);
        let crit = ps.items.iter().filter(|p| p.priority == 3).count();
        assert!(crit >= 20, "expected critical boss particles to preempt ambient slots, got {crit}");
    }

    #[test]
    fn particles_expire_and_free_pool_cleanly() {
        let mut ps = ParticleSystem::new();
        let mut water = Water::new();
        ps.emit_explosion(160, 80, 1);
        assert!(ps.active_count() > 15);
        for t in 0..80 {
            ps.step(2, 0, t, &mut water);
        }
        assert_eq!(ps.active_count(), 0);
    }

    #[test]
    fn water_droplets_follow_gravity_and_excite_bounded_secondary_ripples() {
        let mut ps = ParticleSystem::new();
        let mut water = Water::new();
        ps.emit_water_splash(160, 150, 2);
        let initial_drops = ps
            .items
            .iter()
            .filter(|p| p.life > 0 && p.kind == ParticleKind::WaterDrop)
            .count();
        assert!(initial_drops >= 16);

        for t in 0..60 {
            ps.step(0, 0, t, &mut water);
            water.step();
            assert!(ps.active_count() <= MAX_PARTICLES);
        }
        // Must have produced bounded secondary ripples (not zero, and not runaway)
        assert!(
            ps.secondary_ripples >= 2 && ps.secondary_ripples <= 16,
            "secondary ripples out of bounded range: {}",
            ps.secondary_ripples
        );
        // Pool must drain cleanly once droplets settle (no infinite cascade!)
        for t in 60..140 {
            ps.step(0, 0, t, &mut water);
            water.step();
        }
        assert_eq!(ps.active_count(), 0);
    }

    #[test]
    fn deterministic_reproducibility() {
        let mut a = ParticleSystem::new();
        let mut b = ParticleSystem::new();
        let mut wa = Water::new();
        let mut wb = Water::new();
        a.emit_water_splash(120, 148, 2);
        b.emit_water_splash(120, 148, 2);
        a.emit_explosion(200, 90, 2);
        b.emit_explosion(200, 90, 2);
        for t in 0..30 {
            a.step(0, t as i32 * 2, t, &mut wa);
            b.step(0, t as i32 * 2, t, &mut wb);
        }
        for i in 0..MAX_PARTICLES {
            assert_eq!(a.items[i].x, b.items[i].x);
            assert_eq!(a.items[i].y, b.items[i].y);
            assert_eq!(a.items[i].life, b.items[i].life);
        }
    }
}
