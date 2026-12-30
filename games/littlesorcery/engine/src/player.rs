//! Responsive player movement, abilities, and animation state machine (LS-2).
//!
//! Features:
//! - Ground acceleration, turnaround deceleration, and responsive air control
//! - Coyote Time (6 ticks / 100 ms) and Jump Buffer (6 ticks / 100 ms)
//! - Variable jump height (early release cut)
//! - Crouch & One-Way platform drop-through
//! - Spirit Feather double-jump and Gale Boots burst dash with brief dash i-frames
//! - Iron Blade melee slash (startup / active / recovery) and Flame Bolt spell

use crate::physics::RoomMap;
use crate::types::{
    ABILITY_BOOTS, ABILITY_FEATHER, ABILITY_FLAME, ABILITY_SWORD, BTN_ATTACK, BTN_DASH, BTN_DOWN,
    BTN_JUMP, BTN_LEFT, BTN_MAGIC, BTN_RIGHT, Facing, InputState, RectSub, SUB,
};

pub const PLAYER_W: i32 = 10 * SUB; // 10 px narrow hitbox for generous platforming
pub const PLAYER_H: i32 = 15 * SUB; // 15 px standing height (fits cleanly in 1-tile gaps)
pub const PLAYER_CROUCH_H: i32 = 10 * SUB;

const MAX_RUN_SPEED: i32 = 34; // ~2.125 px/tick at 60 Hz
const WATER_RUN_SPEED: i32 = 22;
const GROUND_ACCEL: i32 = 9;
const GROUND_DECEL: i32 = 11;
const AIR_ACCEL: i32 = 6;
const AIR_DECEL: i32 = 3;

const JUMP_VEL: i32 = -78;
const DOUBLE_JUMP_VEL: i32 = -68;
const GRAVITY: i32 = 3;
const WATER_GRAVITY: i32 = 2;
const MAX_FALL: i32 = 76;

const COYOTE_TICKS: u8 = 6;
const JUMP_BUFFER_TICKS: u8 = 6;
const DASH_SPEED: i32 = 64;
const DASH_TICKS: u8 = 11;
const DASH_COOLDOWN: u8 = 24;

const ATTACK_TOTAL: u8 = 16; // 3 startup + 7 active + 6 recovery
const ATTACK_ACTIVE_START: u8 = 13; // counting down: 13..=7 is active
const ATTACK_ACTIVE_END: u8 = 7;
const CAST_TOTAL: u8 = 14;
const FLAME_MP_COST: u16 = 3;
const HURT_IFRAMES: u8 = 48;
const HURT_STUN_TICKS: u8 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerAnim {
    Idle,
    Run,
    JumpRise,
    JumpFall,
    Crouch,
    Attack,
    Cast,
    Dash,
    Hurt,
    Dead,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerEvents {
    pub jumped: bool,
    pub double_jumped: bool,
    pub landed: bool,
    pub dashed: bool,
    pub melee_swing: bool,
    pub cast_flame: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Player {
    pub x: i32,
    pub y: i32,
    pub vx: i32,
    pub vy: i32,
    pub facing: Facing,
    pub on_ground: bool,
    pub crouching: bool,
    pub in_water: bool,
    pub coyote_timer: u8,
    pub jump_buffer: u8,
    pub air_jumps_left: u8,
    pub dash_timer: u8,
    pub dash_cooldown: u8,
    pub attack_timer: u8,
    pub attack_hit_id: u16,
    pub cast_timer: u8,
    pub invuln_timer: u8,
    pub hurt_timer: u8,
    pub drop_timer: u8,
    pub anim_tick: u16,
    pub dead: bool,
}

impl Player {
    pub const fn new(x_px: u16, y_px: u16) -> Self {
        Self {
            x: (x_px as i32) * SUB,
            y: (y_px as i32) * SUB,
            vx: 0,
            vy: 0,
            facing: Facing::Right,
            on_ground: false,
            crouching: false,
            in_water: false,
            coyote_timer: 0,
            jump_buffer: 0,
            air_jumps_left: 0,
            dash_timer: 0,
            dash_cooldown: 0,
            attack_timer: 0,
            attack_hit_id: 0,
            cast_timer: 0,
            invuln_timer: 0,
            hurt_timer: 0,
            drop_timer: 0,
            anim_tick: 0,
            dead: false,
        }
    }

    pub fn set_pos_px(&mut self, x_px: u16, y_px: u16) {
        self.x = (x_px as i32) * SUB;
        self.y = (y_px as i32) * SUB;
        self.vx = 0;
        self.vy = 0;
        self.dash_timer = 0;
        self.hurt_timer = 0;
    }

    pub const fn hurtbox(&self) -> RectSub {
        if self.crouching {
            RectSub::new(
                self.x,
                self.y + (PLAYER_H - PLAYER_CROUCH_H),
                PLAYER_W,
                PLAYER_CROUCH_H,
            )
        } else {
            RectSub::new(self.x, self.y, PLAYER_W, PLAYER_H)
        }
    }

    pub const fn is_attack_active(&self) -> bool {
        self.attack_timer <= ATTACK_ACTIVE_START && self.attack_timer >= ATTACK_ACTIVE_END
    }

    pub const fn attack_hitbox(&self) -> Option<RectSub> {
        if !self.is_attack_active() {
            return None;
        }
        let w = 22 * SUB;
        let h = 14 * SUB;
        let hx = match self.facing {
            Facing::Right => self.x + PLAYER_W - 2 * SUB,
            Facing::Left => self.x - w + 2 * SUB,
        };
        let hy = if self.crouching {
            self.y + 4 * SUB
        } else {
            self.y
        };
        Some(RectSub::new(hx, hy, w, h))
    }

    pub fn is_invulnerable(&self) -> bool {
        self.invuln_timer > 0 || self.dash_timer > 5
    }

    pub fn apply_damage(&mut self, knock_dir: i32) {
        self.invuln_timer = HURT_IFRAMES;
        self.hurt_timer = HURT_STUN_TICKS;
        self.dash_timer = 0;
        self.attack_timer = 0;
        self.vx = if knock_dir >= 0 { 36 } else { -36 };
        self.vy = -44;
        self.on_ground = false;
    }

    pub fn anim(&self) -> PlayerAnim {
        if self.dead {
            PlayerAnim::Dead
        } else if self.hurt_timer > 0 {
            PlayerAnim::Hurt
        } else if self.dash_timer > 0 {
            PlayerAnim::Dash
        } else if self.attack_timer > 0 {
            PlayerAnim::Attack
        } else if self.cast_timer > 0 {
            PlayerAnim::Cast
        } else if !self.on_ground {
            if self.vy < 0 {
                PlayerAnim::JumpRise
            } else {
                PlayerAnim::JumpFall
            }
        } else if self.crouching {
            PlayerAnim::Crouch
        } else if self.vx != 0 {
            PlayerAnim::Run
        } else {
            PlayerAnim::Idle
        }
    }

    pub fn step(
        &mut self,
        input: InputState,
        map: &RoomMap,
        abilities: u8,
        mp: &mut u16,
    ) -> PlayerEvents {
        let mut ev = PlayerEvents::default();
        self.anim_tick = self.anim_tick.wrapping_add(1);

        if self.dead {
            return ev;
        }

        self.invuln_timer = self.invuln_timer.saturating_sub(1);
        self.hurt_timer = self.hurt_timer.saturating_sub(1);
        self.dash_cooldown = self.dash_cooldown.saturating_sub(1);
        self.attack_timer = self.attack_timer.saturating_sub(1);
        self.cast_timer = self.cast_timer.saturating_sub(1);
        self.drop_timer = self.drop_timer.saturating_sub(1);

        let was_on_ground = self.on_ground;
        self.in_water = map.overlaps_kind(self.hurtbox(), crate::format::TileKind::Water);

        if self.on_ground {
            self.coyote_timer = COYOTE_TICKS;
            self.air_jumps_left = if abilities & ABILITY_FEATHER != 0 { 1 } else { 0 };
        } else {
            self.coyote_timer = self.coyote_timer.saturating_sub(1);
        }

        if input.is_pressed(BTN_JUMP) {
            self.jump_buffer = JUMP_BUFFER_TICKS;
        } else {
            self.jump_buffer = self.jump_buffer.saturating_sub(1);
        }

        // Dash trigger (Gale Boots)
        if self.hurt_timer == 0
            && self.dash_timer == 0
            && self.dash_cooldown == 0
            && abilities & ABILITY_BOOTS != 0
            && input.is_pressed(BTN_DASH)
        {
            if input.is_held(BTN_LEFT) {
                self.facing = Facing::Left;
            } else if input.is_held(BTN_RIGHT) {
                self.facing = Facing::Right;
            }
            self.dash_timer = DASH_TICKS;
            self.dash_cooldown = DASH_COOLDOWN;
            self.vx = self.facing.sign() * DASH_SPEED;
            self.vy = 0;
            ev.dashed = true;
        }

        // Horizontal movement
        if self.dash_timer > 0 {
            self.dash_timer -= 1;
            self.vx = self.facing.sign() * DASH_SPEED;
            self.vy = 0;
        } else if self.hurt_timer == 0 {
            let dir = (input.is_held(BTN_RIGHT) as i32) - (input.is_held(BTN_LEFT) as i32);
            self.crouching = self.on_ground && input.is_held(BTN_DOWN) && dir == 0;
            if dir != 0 && self.attack_timer == 0 {
                self.facing = if dir > 0 { Facing::Right } else { Facing::Left };
            }
            let max_spd = if self.in_water {
                WATER_RUN_SPEED
            } else {
                MAX_RUN_SPEED
            };
            let accel = if self.on_ground { GROUND_ACCEL } else { AIR_ACCEL };
            let decel = if self.on_ground { GROUND_DECEL } else { AIR_DECEL };

            if dir != 0 {
                let target = dir * max_spd;
                if self.vx < target {
                    self.vx = (self.vx + accel).min(target);
                } else if self.vx > target {
                    self.vx = (self.vx - accel).max(target);
                }
            } else if self.vx > 0 {
                self.vx = (self.vx - decel).max(0);
            } else if self.vx < 0 {
                self.vx = (self.vx + decel).min(0);
            }

            // Drop-through OneWay platform on Down + Jump
            if self.on_ground && input.is_held(BTN_DOWN) && input.is_pressed(BTN_JUMP) {
                self.drop_timer = 8;
                self.jump_buffer = 0;
                self.coyote_timer = 0;
                self.on_ground = false;
                self.vy = 16;
            } else if self.jump_buffer > 0 {
                if self.coyote_timer > 0 || self.in_water {
                    self.vy = JUMP_VEL;
                    self.on_ground = false;
                    self.coyote_timer = 0;
                    self.jump_buffer = 0;
                    self.crouching = false;
                    ev.jumped = true;
                } else if self.air_jumps_left > 0 {
                    self.air_jumps_left -= 1;
                    self.vy = DOUBLE_JUMP_VEL;
                    self.jump_buffer = 0;
                    ev.double_jumped = true;
                }
            }

            // Variable jump height cut when jump is released while rising
            if !input.is_held(BTN_JUMP) && self.vy < -20 {
                self.vy = (self.vy * 55) / 100;
            }

            // Melee attack (Iron Blade)
            if self.attack_timer == 0
                && self.cast_timer == 0
                && abilities & ABILITY_SWORD != 0
                && input.is_pressed(BTN_ATTACK)
            {
                self.attack_timer = ATTACK_TOTAL;
                self.attack_hit_id = self.attack_hit_id.wrapping_add(1);
                ev.melee_swing = true;
            }

            // Fire magic (Flame Bolt)
            if self.cast_timer == 0
                && self.attack_timer == 0
                && abilities & ABILITY_FLAME != 0
                && input.is_pressed(BTN_MAGIC)
                && *mp >= FLAME_MP_COST
            {
                *mp -= FLAME_MP_COST;
                self.cast_timer = CAST_TOTAL;
                ev.cast_flame = true;
            }
        }

        // Apply gravity (except during active dash)
        if self.dash_timer == 0 {
            let g = if self.in_water { WATER_GRAVITY } else { GRAVITY };
            let max_f = if self.in_water { MAX_FALL / 2 } else { MAX_FALL };
            self.vy = (self.vy + g).min(max_f);
        }

        // Resolve tile collision
        let mut rect = RectSub::new(self.x, self.y, PLAYER_W, PLAYER_H);
        let (on_ground, _wall, _ceil) =
            map.move_and_collide(&mut rect, &mut self.vx, &mut self.vy, self.drop_timer > 0);
        self.x = rect.x;
        self.y = rect.y;
        self.on_ground = on_ground;
        if !was_on_ground && self.on_ground {
            ev.landed = true;
        }
        ev
    }
}
