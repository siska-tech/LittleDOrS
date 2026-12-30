//! Enemy AI, boss state machines, NPCs, chests, shrines, and interactive objects.
//!
//! Each enemy archetype has distinct behavior, attack cadence, telegraph window,
//! and elemental/positional weakness so combat rewards observation over mashing.

use crate::combat::{CombatSystem, ProjectileKind, compute_damage};
pub use crate::format::EnemyKind;
use crate::format::{NONE_U16, Scenario, SpawnKind};
use crate::physics::RoomMap;
use crate::player::Player;
use crate::rpg::RpgState;
use crate::types::{
    DamageKind, Facing, MAX_ACTIVE_ENEMIES, MAX_ACTIVE_NPCS, MAX_ACTIVE_PICKUPS, RectSub, Rng, SUB,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiPhase {
    Idle,
    Patrol,
    Telegraph,
    Attack,
    Recover,
}

#[derive(Clone, Copy, Debug)]
pub struct Enemy {
    pub active: bool,
    pub kind: EnemyKind,
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub home_x: i32,
    pub home_y: i32,
    pub facing: Facing,
    pub on_ground: bool,
    pub hp: u16,
    pub max_hp: u16,
    pub atk: u16,
    pub def: u16,
    pub phase: AiPhase,
    pub timer: u16,
    pub hurt_flash: u8,
    pub last_hit_id: u16,
    pub boss_defeat_flag: u16,
    pub boss_reward_event: u16,
    pub boss_reward_ability: u8,
    pub anim_tick: u16,
}

impl Enemy {
    pub const EMPTY: Self = Self {
        active: false,
        kind: EnemyKind::ForestSlime,
        x: 0,
        y: 0,
        vx: 0,
        vy: 0,
        home_x: 0,
        home_y: 0,
        facing: Facing::Left,
        on_ground: false,
        hp: 1,
        max_hp: 1,
        atk: 1,
        def: 0,
        phase: AiPhase::Patrol,
        timer: 0,
        hurt_flash: 0,
        last_hit_id: 0xFFFF,
        boss_defeat_flag: NONE_U16,
        boss_reward_event: NONE_U16,
        boss_reward_ability: 0,
        anim_tick: 0,
    };

    pub fn spawn(kind: EnemyKind, x_px: u16, y_px: u16) -> Self {
        let (hp, atk, def) = match kind {
            EnemyKind::ForestSlime => (12, 5, 0),
            EnemyKind::ThornBat => (10, 6, 0),
            EnemyKind::MossGolem => (26, 9, 4),
            EnemyKind::AqueductWisp => (15, 7, 1),
            EnemyKind::SanctuarySentinel => (28, 10, 3),
            EnemyKind::BrambleWarden => (75, 11, 2),
            EnemyKind::SanctuaryAegis => (120, 13, 3),
        };
        let x = (x_px as i32) * SUB;
        let y = (y_px as i32) * SUB;
        Self {
            active: true,
            kind,
            x,
            y,
            vx: 0,
            vy: 0,
            home_x: x,
            home_y: y,
            facing: Facing::Left,
            on_ground: false,
            hp,
            max_hp: hp,
            atk,
            def,
            phase: AiPhase::Patrol,
            timer: 30,
            hurt_flash: 0,
            last_hit_id: 0xFFFF,
            boss_defeat_flag: NONE_U16,
            boss_reward_event: NONE_U16,
            boss_reward_ability: 0,
            anim_tick: 0,
        }
    }

    pub const fn size_sub(&self) -> (i32, i32) {
        if self.kind.is_boss() {
            (26 * SUB, 28 * SUB)
        } else {
            (14 * SUB, 14 * SUB)
        }
    }

    pub const fn hitbox(&self) -> RectSub {
        let (w, h) = self.size_sub();
        RectSub::new(self.x, self.y, w, h)
    }

    pub const fn is_telegraphing(&self) -> bool {
        matches!(self.phase, AiPhase::Telegraph)
    }

    /// Apply damage respecting enemy weaknesses & shield states. Returns `(damage_dealt, killed)`.
    pub fn take_damage(
        &mut self,
        base_atk: u16,
        kind: DamageKind,
        from_x: i32,
        hit_id: Option<u16>,
    ) -> (u16, bool) {
        if let Some(id) = hit_id {
            if self.last_hit_id == id {
                return (0, false);
            }
            self.last_hit_id = id;
        }

        let fire_weak = matches!(
            self.kind,
            EnemyKind::ThornBat | EnemyKind::MossGolem | EnemyKind::BrambleWarden
        ) && kind == DamageKind::Fire;

        // Sanctuary Sentinel blocks frontal physical attacks when patrolling/idle
        let shielded = self.kind == EnemyKind::SanctuarySentinel
            && kind == DamageKind::Physical
            && matches!(self.phase, AiPhase::Patrol | AiPhase::Idle)
            && ((self.facing == Facing::Left && from_x < self.x)
                || (self.facing == Facing::Right && from_x > self.x));

        let dmg = compute_damage(base_atk, self.def, fire_weak, shielded);
        self.hp = self.hp.saturating_sub(dmg);
        self.hurt_flash = 8;

        // Knockback (reduced for heavy enemies / bosses)
        if !self.kind.is_boss() && self.kind != EnemyKind::MossGolem {
            let dir = if self.x >= from_x { 1 } else { -1 };
            self.vx = dir * 24;
            if !matches!(self.kind, EnemyKind::ThornBat | EnemyKind::AqueductWisp) {
                self.vy = -22;
            }
        }

        if self.hp == 0 {
            self.active = false;
            (dmg, true)
        } else {
            (dmg, false)
        }
    }

    pub fn step(
        &mut self,
        player: &Player,
        map: &RoomMap,
        combat: &mut CombatSystem,
        rng: &mut Rng,
    ) {
        if !self.active {
            return;
        }
        self.anim_tick = self.anim_tick.wrapping_add(1);
        self.hurt_flash = self.hurt_flash.saturating_sub(1);
        self.timer = self.timer.saturating_sub(1);

        let dx = player.x - self.x;
        let dy = player.y - self.y;
        let dist_x = dx.abs();
        let dist_y = dy.abs();
        let toward = if dx >= 0 { 1 } else { -1 };
        let (w, h) = self.size_sub();

        // Consistent activation envelope so expanding the visual viewport to 320x320
        // never prematurely wakes distant enemies or alters combat balance (LS-FINAL-2).
        if !self.kind.is_boss() && (dist_x > 260 * SUB || dist_y > 176 * SUB) {
            return;
        }

        match self.kind {
            EnemyKind::ForestSlime => {
                // Periodic hop toward player when nearby, else patrol hops
                if self.on_ground {
                    self.vx = (self.vx * 3) / 4;
                    if self.timer == 0 {
                        self.facing = if dist_x < 120 * SUB {
                            if toward > 0 { Facing::Right } else { Facing::Left }
                        } else if self.x > self.home_x + 32 * SUB {
                            Facing::Left
                        } else if self.x < self.home_x - 32 * SUB {
                            Facing::Right
                        } else {
                            self.facing
                        };
                        self.phase = AiPhase::Telegraph;
                        self.timer = 14;
                    } else if self.phase == AiPhase::Telegraph && self.timer == 1 {
                        self.vx = self.facing.sign() * 20;
                        self.vy = -44;
                        self.phase = AiPhase::Attack;
                        self.timer = 50;
                    }
                }
                self.vy = (self.vy + 3).min(64);
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let (on_ground, hit_wall, _) = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
                self.on_ground = on_ground;
                if hit_wall {
                    self.facing = if self.facing == Facing::Left { Facing::Right } else { Facing::Left };
                }
            }
            EnemyKind::ThornBat => {
                // Hovers in sine wave, swoops when player enters horizontal zone
                self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        let bob = if (self.anim_tick / 12) & 1 == 0 { 6 } else { -6 };
                        self.vx = if self.x > self.home_x + 28 * SUB {
                            -12
                        } else if self.x < self.home_x - 28 * SUB {
                            12
                        } else if self.vx == 0 {
                            12
                        } else {
                            self.vx
                        };
                        self.vy = bob;
                        if dist_x < 90 * SUB && dy > -16 * SUB && self.timer == 0 {
                            self.phase = AiPhase::Telegraph;
                            self.timer = 18;
                            self.vx = 0;
                            self.vy = -6;
                        }
                    }
                    AiPhase::Telegraph => {
                        if self.timer == 0 {
                            self.phase = AiPhase::Attack;
                            self.timer = 32;
                            self.vx = toward * 32;
                            self.vy = if dy > 0 { 22 } else { -12 };
                        }
                    }
                    AiPhase::Attack => {
                        self.vy -= 1;
                        if self.timer == 0 {
                            self.phase = AiPhase::Recover;
                            self.timer = 36;
                        }
                    }
                    AiPhase::Recover => {
                        self.vx = (self.home_x - self.x).clamp(-14, 14);
                        self.vy = (self.home_y - self.y).clamp(-14, 14);
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = 20;
                        }
                    }
                }
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let _ = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
            }
            EnemyKind::MossGolem => {
                // Slow armored walker; stops and charges telegraphed slam when close
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        self.vx = self.facing.sign() * 9;
                        if self.x > self.home_x + 40 * SUB {
                            self.facing = Facing::Left;
                        } else if self.x < self.home_x - 40 * SUB {
                            self.facing = Facing::Right;
                        }
                        if dist_x < 46 * SUB && dy.abs() < 32 * SUB && self.timer == 0 {
                            self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                            self.phase = AiPhase::Telegraph;
                            self.timer = 28;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Telegraph => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Attack;
                            self.timer = 18;
                            self.vx = self.facing.sign() * 34;
                        }
                    }
                    AiPhase::Attack => {
                        if self.timer == 0 {
                            self.phase = AiPhase::Recover;
                            self.timer = 38;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Recover => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = 24;
                        }
                    }
                }
                self.vy = (self.vy + 3).min(64);
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let (on_ground, hit_wall, _) = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
                self.on_ground = on_ground;
                if hit_wall {
                    self.facing = if self.facing == Facing::Left { Facing::Right } else { Facing::Left };
                }
            }
            EnemyKind::AqueductWisp => {
                // Floats gently, telegraphs, then fires aimed arcane orb
                self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                let bob = if (self.anim_tick / 16) & 1 == 0 { 4 } else { -4 };
                self.y = (self.y + bob / 2).clamp(self.home_y - 12 * SUB, self.home_y + 12 * SUB);
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        if dist_x < 150 * SUB && self.timer == 0 {
                            self.phase = AiPhase::Telegraph;
                            self.timer = 26;
                        }
                    }
                    AiPhase::Telegraph => {
                        if self.timer == 0 {
                            let sx = toward * 32;
                            let sy = (dy / 40).clamp(-16, 16);
                            combat.spawn_projectile(
                                ProjectileKind::EnemyOrb,
                                false,
                                self.x + 7 * SUB,
                                self.y + 7 * SUB,
                                sx,
                                sy,
                                self.atk,
                                DamageKind::Arcane,
                                95,
                            );
                            self.phase = AiPhase::Recover;
                            self.timer = 75;
                        }
                    }
                    AiPhase::Attack | AiPhase::Recover => {
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = 20;
                        }
                    }
                }
            }
            EnemyKind::SanctuarySentinel => {
                // Disciplined knight: guards front, telegraphs spear lunge, then exposes recovery window
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        self.vx = self.facing.sign() * 12;
                        if self.x > self.home_x + 36 * SUB {
                            self.facing = Facing::Left;
                        } else if self.x < self.home_x - 36 * SUB {
                            self.facing = Facing::Right;
                        }
                        if dist_x < 72 * SUB && dy.abs() < 28 * SUB && self.timer == 0 {
                            self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                            self.phase = AiPhase::Telegraph;
                            self.timer = 24;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Telegraph => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Attack;
                            self.timer = 16;
                            self.vx = self.facing.sign() * 44;
                        }
                    }
                    AiPhase::Attack => {
                        if self.timer == 0 {
                            self.phase = AiPhase::Recover;
                            self.timer = 44;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Recover => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = 20;
                        }
                    }
                }
                self.vy = (self.vy + 3).min(64);
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let (on_ground, hit_wall, _) = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
                self.on_ground = on_ground;
                if hit_wall {
                    self.facing = if self.facing == Facing::Left { Facing::Right } else { Facing::Left };
                }
            }
            EnemyKind::BrambleWarden => {
                // Mini-boss: alternates leaping slam + thorn volley; weak to Flame Bolt
                self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        self.vx = toward * 14;
                        if self.timer == 0 {
                            self.phase = AiPhase::Telegraph;
                            self.timer = 28;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Telegraph => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Attack;
                            if (self.anim_tick / 30) & 1 == 0 {
                                // Leaping slam
                                self.vx = toward * 34;
                                self.vy = -56;
                                self.timer = 38;
                            } else {
                                // 3-thorn arc volley
                                for v in [-22i32, 0, 22] {
                                    combat.spawn_projectile(
                                        ProjectileKind::BossThorn,
                                        false,
                                        self.x + 13 * SUB,
                                        self.y + 8 * SUB,
                                        toward * 24 + v,
                                        -34,
                                        self.atk,
                                        DamageKind::Physical,
                                        80,
                                    );
                                }
                                self.timer = 26;
                            }
                        }
                    }
                    AiPhase::Attack => {
                        if self.timer == 0 {
                            self.phase = AiPhase::Recover;
                            self.timer = 42;
                            self.vx = 0;
                        }
                    }
                    AiPhase::Recover => {
                        self.vx = (self.vx * 3) / 4;
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = 34;
                        }
                    }
                }
                self.vy = (self.vy + 3).min(68);
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let (on_ground, _, _) = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
                self.on_ground = on_ground;
            }
            EnemyKind::SanctuaryAegis => {
                // Final Boss: Phase 1 (blade charge + arcane volley), Phase 2 (<50% HP: jump shockwave + faster cadence)
                let phase2 = self.hp * 2 <= self.max_hp;
                self.facing = if toward > 0 { Facing::Right } else { Facing::Left };
                match self.phase {
                    AiPhase::Patrol | AiPhase::Idle => {
                        self.vx = toward * if phase2 { 20 } else { 14 };
                        if self.timer == 0 {
                            self.phase = AiPhase::Telegraph;
                            self.timer = if phase2 { 22 } else { 30 };
                            self.vx = 0;
                        }
                    }
                    AiPhase::Telegraph => {
                        self.vx = 0;
                        if self.timer == 0 {
                            self.phase = AiPhase::Attack;
                            let roll = rng.next_u32() % 3;
                            if roll == 0 {
                                // Sweeping dash strike
                                self.vx = toward * if phase2 { 50 } else { 40 };
                                self.timer = 22;
                            } else if roll == 1 {
                                // Twin arcane bolts
                                for dy_v in [-10i32, 6] {
                                    combat.spawn_projectile(
                                        ProjectileKind::EnemyOrb,
                                        false,
                                        self.x + 13 * SUB,
                                        self.y + 12 * SUB,
                                        toward * 36,
                                        dy_v,
                                        self.atk,
                                        DamageKind::Arcane,
                                        100,
                                    );
                                }
                                self.timer = 24;
                            } else {
                                // Leap + ground shockwaves on land
                                self.vx = toward * 24;
                                self.vy = -60;
                                self.timer = 40;
                            }
                        }
                    }
                    AiPhase::Attack => {
                        if self.on_ground && self.timer < 30 && self.timer > 24 && phase2 {
                            // Emit twin floor shockwaves
                            for dir in [-1i32, 1] {
                                combat.spawn_projectile(
                                    ProjectileKind::BossShockwave,
                                    false,
                                    self.x + 13 * SUB,
                                    self.y + 22 * SUB,
                                    dir * 38,
                                    0,
                                    self.atk,
                                    DamageKind::Arcane,
                                    70,
                                );
                            }
                            combat.shake_timer = combat.shake_timer.max(8);
                            self.timer = 18;
                        }
                        if self.timer == 0 {
                            self.phase = AiPhase::Recover;
                            self.timer = if phase2 { 34 } else { 46 };
                            self.vx = 0;
                        }
                    }
                    AiPhase::Recover => {
                        self.vx = (self.vx * 3) / 4;
                        if self.timer == 0 {
                            self.phase = AiPhase::Patrol;
                            self.timer = if phase2 { 22 } else { 32 };
                        }
                    }
                }
                self.vy = (self.vy + 3).min(72);
                let mut rect = RectSub::new(self.x, self.y, w, h);
                let (on_ground, _, _) = map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, false);
                self.x = rect.x;
                self.y = rect.y;
                self.on_ground = on_ground;
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Npc {
    pub active: bool,
    pub sprite_id: u16,
    pub x: i32,
    pub y: i32,
    pub dialogue_id: u16,
    pub facing: Facing,
}

impl Npc {
    pub const EMPTY: Self = Self {
        active: false,
        sprite_id: 0,
        x: 0,
        y: 0,
        dialogue_id: NONE_U16,
        facing: Facing::Left,
    };

    pub const fn hitbox(&self) -> RectSub {
        RectSub::new(self.x - 4 * SUB, self.y, 24 * SUB, 16 * SUB)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractKind {
    Chest,
    AbilityShrine,
    Checkpoint,
    Lever,
    EventTrigger,
}

#[derive(Clone, Copy, Debug)]
pub struct Interactable {
    pub active: bool,
    pub kind: InteractKind,
    pub persistent_id: u8,
    pub subtype: u8, // item_id or ability_bit
    pub x: i32,
    pub y: i32,
    pub param0: u16, // event_id / gate_id
    pub opened: bool,
}

impl Interactable {
    pub const EMPTY: Self = Self {
        active: false,
        kind: InteractKind::Chest,
        persistent_id: 0,
        subtype: 0,
        x: 0,
        y: 0,
        param0: NONE_U16,
        opened: false,
    };

    pub const fn hitbox(&self) -> RectSub {
        RectSub::new(self.x, self.y, 16 * SUB, 16 * SUB)
    }
}

/// Active room entities populated deterministically from the scenario's spawn list.
pub struct RoomEntities {
    pub enemies: [Enemy; MAX_ACTIVE_ENEMIES],
    pub npcs: [Npc; MAX_ACTIVE_NPCS],
    pub objects: [Interactable; MAX_ACTIVE_PICKUPS],
}

impl RoomEntities {
    pub const fn new() -> Self {
        Self {
            enemies: [Enemy::EMPTY; MAX_ACTIVE_ENEMIES],
            npcs: [Npc::EMPTY; MAX_ACTIVE_NPCS],
            objects: [Interactable::EMPTY; MAX_ACTIVE_PICKUPS],
        }
    }

    pub fn load_room(&mut self, scenario: &Scenario<'_>, room_id: u8, rpg: &RpgState) {
        for e in &mut self.enemies {
            e.active = false;
        }
        for n in &mut self.npcs {
            n.active = false;
        }
        for o in &mut self.objects {
            o.active = false;
        }

        let mut e_idx = 0usize;
        let mut n_idx = 0usize;
        let mut o_idx = 0usize;

        for i in 0..scenario.spawn_count() {
            let Some(sp) = scenario.spawn(i) else { continue };
            if sp.room_id != room_id {
                continue;
            }
            if sp.req_flag != NONE_U16 && !rpg.has_flag(sp.req_flag) {
                continue;
            }
            if sp.hide_flag != NONE_U16 && rpg.has_flag(sp.hide_flag) {
                continue;
            }
            match sp.kind {
                SpawnKind::Enemy => {
                    if e_idx < MAX_ACTIVE_ENEMIES {
                        if let Some(ek) = EnemyKind::from_u8(sp.subtype) {
                            self.enemies[e_idx] = Enemy::spawn(ek, sp.x, sp.y);
                            e_idx += 1;
                        }
                    }
                }
                SpawnKind::Boss => {
                    if e_idx < MAX_ACTIVE_ENEMIES {
                        if let Some(bdef) = scenario.boss_for_room(room_id) {
                            if bdef.defeat_flag == NONE_U16 || !rpg.has_flag(bdef.defeat_flag) {
                                let mut boss = Enemy::spawn(bdef.enemy_kind, sp.x, sp.y);
                                boss.hp = bdef.max_hp;
                                boss.max_hp = bdef.max_hp;
                                boss.atk = u16::from(bdef.atk);
                                boss.def = u16::from(bdef.def);
                                boss.boss_defeat_flag = bdef.defeat_flag;
                                boss.boss_reward_event = bdef.reward_event;
                                boss.boss_reward_ability = bdef.reward_ability;
                                self.enemies[e_idx] = boss;
                                e_idx += 1;
                            }
                        }
                    }
                }
                SpawnKind::Npc => {
                    if n_idx < MAX_ACTIVE_NPCS {
                        self.npcs[n_idx] = Npc {
                            active: true,
                            sprite_id: u16::from(sp.subtype),
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            dialogue_id: sp.param0,
                            facing: Facing::Left,
                        };
                        n_idx += 1;
                    }
                }
                SpawnKind::Chest => {
                    if o_idx < MAX_ACTIVE_PICKUPS {
                        self.objects[o_idx] = Interactable {
                            active: true,
                            kind: InteractKind::Chest,
                            persistent_id: sp.id,
                            subtype: sp.subtype,
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            param0: sp.param0,
                            opened: rpg.is_pickup_collected(sp.id),
                        };
                        o_idx += 1;
                    }
                }
                SpawnKind::AbilityShrine => {
                    if o_idx < MAX_ACTIVE_PICKUPS {
                        let already = (rpg.abilities & sp.subtype) != 0;
                        self.objects[o_idx] = Interactable {
                            active: true,
                            kind: InteractKind::AbilityShrine,
                            persistent_id: sp.id,
                            subtype: sp.subtype,
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            param0: sp.param0,
                            opened: already,
                        };
                        o_idx += 1;
                    }
                }
                SpawnKind::Checkpoint => {
                    if o_idx < MAX_ACTIVE_PICKUPS {
                        self.objects[o_idx] = Interactable {
                            active: true,
                            kind: InteractKind::Checkpoint,
                            persistent_id: sp.id,
                            subtype: 0,
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            param0: sp.param0,
                            opened: false,
                        };
                        o_idx += 1;
                    }
                }
                SpawnKind::Lever => {
                    if o_idx < MAX_ACTIVE_PICKUPS {
                        self.objects[o_idx] = Interactable {
                            active: true,
                            kind: InteractKind::Lever,
                            persistent_id: sp.id,
                            subtype: sp.subtype,
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            param0: sp.param0,
                            opened: rpg.is_gate_open(sp.id),
                        };
                        o_idx += 1;
                    }
                }
                SpawnKind::EventTrigger => {
                    if o_idx < MAX_ACTIVE_PICKUPS {
                        self.objects[o_idx] = Interactable {
                            active: true,
                            kind: InteractKind::EventTrigger,
                            persistent_id: sp.id,
                            subtype: sp.subtype,
                            x: (sp.x as i32) * SUB,
                            y: (sp.y as i32) * SUB,
                            param0: sp.param0,
                            opened: false,
                        };
                        o_idx += 1;
                    }
                }
                SpawnKind::DoorTrigger => {}
            }
        }
    }

    pub fn active_boss(&self) -> Option<&Enemy> {
        self.enemies.iter().find(|e| e.active && e.kind.is_boss())
    }
}
