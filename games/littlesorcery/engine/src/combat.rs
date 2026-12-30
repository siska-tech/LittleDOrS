//! Projectiles, particles, damage math, hitstop, and screen shake (LS-2).

use crate::physics::RoomMap;
use crate::types::{
    DamageKind, MAX_ACTIVE_PARTICLES, MAX_ACTIVE_PROJECTILES, RectSub, Rng, SUB,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectileKind {
    PlayerFlame,
    EnemyOrb,
    BossThorn,
    BossShockwave,
}

#[derive(Clone, Copy, Debug)]
pub struct Projectile {
    pub active: bool,
    pub kind: ProjectileKind,
    pub from_player: bool,
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub damage: u16,
    pub damage_kind: DamageKind,
    pub life: u8,
}

impl Projectile {
    pub const EMPTY: Self = Self {
        active: false,
        kind: ProjectileKind::PlayerFlame,
        from_player: true,
        x: 0,
        y: 0,
        vx: 0,
        vy: 0,
        damage: 0,
        damage_kind: DamageKind::Fire,
        life: 0,
    };

    pub const fn hitbox(&self) -> RectSub {
        RectSub::new(self.x - 4 * SUB, self.y - 4 * SUB, 8 * SUB, 8 * SUB)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Particle {
    pub active: bool,
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub color: u16,
    pub size: u8, // 1 or 2 px
    pub life: u8,
}

impl Particle {
    pub const EMPTY: Self = Self {
        active: false,
        x: 0,
        y: 0,
        vx: 0,
        vy: 0,
        color: 0xFFFF,
        size: 2,
        life: 0,
    };
}

pub struct CombatSystem {
    pub projectiles: [Projectile; MAX_ACTIVE_PROJECTILES],
    pub particles: [Particle; MAX_ACTIVE_PARTICLES],
    pub hitstop_timer: u8,
    pub shake_timer: u8,
}

impl CombatSystem {
    pub const fn new() -> Self {
        Self {
            projectiles: [Projectile::EMPTY; MAX_ACTIVE_PROJECTILES],
            particles: [Particle::EMPTY; MAX_ACTIVE_PARTICLES],
            hitstop_timer: 0,
            shake_timer: 0,
        }
    }

    pub fn clear_room(&mut self) {
        for p in &mut self.projectiles {
            p.active = false;
        }
        for p in &mut self.particles {
            p.active = false;
        }
        self.hitstop_timer = 0;
        self.shake_timer = 0;
    }

    pub fn trigger_hitstop(&mut self, ticks: u8, shake: u8) {
        self.hitstop_timer = self.hitstop_timer.max(ticks);
        self.shake_timer = self.shake_timer.max(shake);
    }

    pub fn spawn_projectile(
        &mut self,
        kind: ProjectileKind,
        from_player: bool,
        x: i32,
        y: i32,
        vx: i32,
        vy: i32,
        damage: u16,
        damage_kind: DamageKind,
        life: u8,
    ) {
        for slot in &mut self.projectiles {
            if !slot.active {
                *slot = Projectile {
                    active: true,
                    kind,
                    from_player,
                    x,
                    y,
                    vx,
                    vy,
                    damage,
                    damage_kind,
                    life,
                };
                return;
            }
        }
    }

    pub fn spawn_burst(&mut self, rng: &mut Rng, x: i32, y: i32, color: u16, count: usize) {
        let mut spawned = 0;
        for slot in &mut self.particles {
            if !slot.active {
                *slot = Particle {
                    active: true,
                    x: x + rng.range_i32(-3 * SUB, 3 * SUB),
                    y: y + rng.range_i32(-3 * SUB, 3 * SUB),
                    vx: rng.range_i32(-28, 28),
                    vy: rng.range_i32(-36, 10),
                    color,
                    size: if rng.next_u32() & 1 == 0 { 2 } else { 1 },
                    life: rng.range_i32(10, 22) as u8,
                };
                spawned += 1;
                if spawned >= count {
                    return;
                }
            }
        }
    }

    /// Advance projectiles and particles. Returns count of destructible tiles burned/broken.
    pub fn step(&mut self, map: &mut RoomMap, rng: &mut Rng) -> u8 {
        self.shake_timer = self.shake_timer.saturating_sub(1);
        let mut tiles_broken = 0u8;

        for p in &mut self.projectiles {
            if !p.active {
                continue;
            }
            p.x += p.vx;
            p.y += p.vy;
            if matches!(p.kind, ProjectileKind::BossThorn) {
                p.vy += 2;
            }
            p.life = p.life.saturating_sub(1);
            if p.life == 0
                || p.x < 0
                || p.y < 0
                || p.x >= map.width_sub()
                || p.y >= map.height_sub()
            {
                p.active = false;
                continue;
            }

            // Trail ember for Flame Bolt
            if matches!(p.kind, ProjectileKind::PlayerFlame) && (p.life & 1 == 0) {
                for slot in &mut self.particles {
                    if !slot.active {
                        *slot = Particle {
                            active: true,
                            x: p.x,
                            y: p.y + rng.range_i32(-2 * SUB, 2 * SUB),
                            vx: -p.vx / 4,
                            vy: rng.range_i32(-10, -2),
                            color: if p.life & 2 == 0 { 0xFD20 } else { 0xFFE0 },
                            size: 2,
                            life: 8,
                        };
                        break;
                    }
                }
            }

            let hb = p.hitbox();
            let is_fire = p.damage_kind == DamageKind::Fire;
            if p.from_player {
                let (broken, bx, by) = map.break_tiles(hb, is_fire);
                if broken > 0 {
                    tiles_broken = tiles_broken.saturating_add(broken);
                    p.active = false;
                    // Spark burst on bramble/wall burn
                    let mut c = 0;
                    for slot in &mut self.particles {
                        if !slot.active {
                            *slot = Particle {
                                active: true,
                                x: bx,
                                y: by,
                                vx: rng.range_i32(-30, 30),
                                vy: rng.range_i32(-40, 8),
                                color: if is_fire { 0xFA00 } else { 0xBDF7 },
                                size: 2,
                                life: 18,
                            };
                            c += 1;
                            if c >= 6 {
                                break;
                            }
                        }
                    }
                    continue;
                }
            }

            let tx = p.x.div_euclid(crate::types::TILE_SUB);
            let ty = p.y.div_euclid(crate::types::TILE_SUB);
            if map.kind_at(tx, ty).is_solid() {
                p.active = false;
            }
        }

        for pt in &mut self.particles {
            if !pt.active {
                continue;
            }
            pt.x += pt.vx;
            pt.y += pt.vy;
            pt.vy += 1;
            pt.life = pt.life.saturating_sub(1);
            if pt.life == 0 {
                pt.active = false;
            }
        }

        tiles_broken
    }
}

/// Calculate RPG damage respecting DEF and fire/physical weaknesses.
pub fn compute_damage(base_atk: u16, target_def: u16, weak_bonus: bool, resisted: bool) -> u16 {
    let scaled = if weak_bonus {
        base_atk + (base_atk / 2).max(2)
    } else if resisted {
        (base_atk / 2).max(1)
    } else {
        base_atk
    };
    scaled.saturating_sub(target_def).max(1)
}
