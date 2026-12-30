use crate::audio::*;
use crate::boss::Boss;
use crate::particle::ParticleSystem;
use crate::player::{INITIAL, Player};
use crate::stage::{EnemyKind, STAGES, arena, terrain, triangle};
use crate::water::Water;
use crate::{FIELD, Save, WIDTH};
use EnemyKind::*;

pub const UP: u16 = 1;
pub const DOWN: u16 = 2;
pub const LEFT: u16 = 4;
pub const RIGHT: u16 = 8;
pub const FIRE: u16 = 16;
pub const SPECIAL: u16 = 32;
pub const SWITCH: u16 = 64;
pub const PAUSE: u16 = 128;
pub const ESC: u16 = 256;

#[derive(Clone, Copy, Default)]
pub struct Input {
    pub held: u16,
    pub pressed: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Title,
    Launch,
    Flight,
    Warning,
    Boss,
    Escape,
    Debrief,
    Ending,
    Credits,
    Pause,
    Confirm,
    GameOver,
    Exit,
}

pub const ENEMIES: usize = 22;
pub const SHOTS: usize = 80;
pub const PARTICLES: usize = 42;
pub const LOOT: usize = 12;

#[derive(Clone, Copy)]
pub(crate) struct Enemy {
    pub kind: EnemyKind,
    pub x: i16,
    pub y: i16,
    pub base: i16,
    pub hp: u8,
    pub flash: u8,
    pub age: u16,
    pub offset: u16,
}
const ENEMY: Enemy = Enemy {
    kind: Fighter,
    x: 0,
    y: 0,
    base: 0,
    hp: 0,
    flash: 0,
    age: 0,
    offset: 0,
};
impl Enemy {
    pub fn pos(self) -> (i16, i16) {
        (self.x / 16, self.y / 16)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShotKind {
    Pulse,
    Beam,
    Homing,
    Blast,
    Hostile,
    Rocket,
}
#[derive(Clone, Copy)]
pub(crate) struct Shot {
    pub x: i16,
    pub y: i16,
    pub vx: i16,
    pub vy: i16,
    pub life: u8,
    pub kind: ShotKind,
    pub damage: u8,
}
const SHOT_EMPTY: Shot = Shot {
    x: 0,
    y: 0,
    vx: 0,
    vy: 0,
    life: 0,
    kind: ShotKind::Pulse,
    damage: 0,
};
impl Shot {
    pub fn pos(self) -> (i16, i16) {
        (self.x / 16, self.y / 16)
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Pickup {
    pub x: i16,
    pub y: i16,
    pub life: u16,
    pub shield: bool,
}
const PICKUP_EMPTY: Pickup = Pickup {
    x: 0,
    y: 0,
    life: 0,
    shield: false,
};
#[derive(Clone, Copy)]
pub(crate) struct Particle {
    pub x: i16,
    pub y: i16,
    pub vx: i16,
    pub vy: i16,
    pub life: u8,
    pub kind: u8,
}
const PARTICLE_EMPTY: Particle = Particle {
    x: 0,
    y: 0,
    vx: 0,
    vy: 0,
    life: 0,
    kind: 0,
};

pub struct Game {
    pub screen: Screen,
    pub save: Save,
    pub(crate) return_to: Screen,
    pub(crate) stage: u8,
    pub(crate) start: u8,
    pub(crate) difficulty: u8,
    pub(crate) player: Player,
    pub(crate) run_tick: u32,
    pub(crate) age: u32,
    pub(crate) scene_tick: u32,
    pub(crate) flight: u32,
    pub(crate) scroll: i32,
    pub(crate) ground: [(i16, i16); WIDTH / 4],
    pub(crate) score: u32,
    pub(crate) combo: u8,
    combo_time: u16,
    kills: u16,
    random: u32,
    audio: u32,
    pub(crate) radio: Option<(&'static str, u32)>,
    pub(crate) enemies: [Enemy; ENEMIES],
    pub(crate) shots: [Shot; SHOTS],
    pub(crate) particles: [Particle; PARTICLES],
    pub(crate) pickups: [Pickup; LOOT],
    pub(crate) boss: Option<Boss>,
    pub(crate) drone: u16,
    pub(crate) dusk: u8,
    pub(crate) water: Water,
    pub(crate) vfx: ParticleSystem,
}
impl Game {
    pub const fn new(save: Save) -> Self {
        Self {
            screen: Screen::Title,
            save,
            return_to: Screen::Title,
            stage: 0,
            start: 0,
            difficulty: if save.difficulty <= 2 {
                save.difficulty
            } else {
                1
            },
            player: INITIAL,
            run_tick: 0,
            age: 0,
            scene_tick: 0,
            flight: 0,
            scroll: 0,
            ground: [(0, 176); WIDTH / 4],
            score: 0,
            combo: 0,
            combo_time: 0,
            kills: 0,
            random: 0x331a2579,
            audio: 0,
            radio: None,
            enemies: [ENEMY; ENEMIES],
            shots: [SHOT_EMPTY; SHOTS],
            particles: [PARTICLE_EMPTY; PARTICLES],
            pickups: [PICKUP_EMPTY; LOOT],
            boss: None,
            drone: 0,
            dusk: 0,
            water: Water::new(),
            vfx: ParticleSystem::new(),
        }
    }
    pub fn load_save(&mut self, save: Save) {
        if self.screen == Screen::Title {
            self.save = save;
            self.difficulty = save.difficulty.min(2);
        }
    }
    /// A stable key for the top and bottom bands. The gameplay frame uses a
    /// separate cadence; short radio changes should not force constant redraws.
    pub fn panel_revision(&self) -> u32 {
        let radio = self
            .radio
            .filter(|(_, until)| self.age < *until)
            .map_or(0, |(_, until)| until);
        let stage = if self.screen == Screen::Title {
            self.start
        } else {
            self.stage
        };
        radio.wrapping_shl(7)
            | (self.screen as u32)
            | (u32::from(stage) << 4)
            | (u32::from(self.save.cleared) << 6)
    }
    pub fn take_audio(&mut self) -> u32 {
        core::mem::take(&mut self.audio)
    }
    pub fn track(&self) -> u8 {
        let screen = if matches!(self.screen, Screen::Confirm | Screen::Pause) {
            self.return_to
        } else {
            self.screen
        };
        match screen {
            Screen::Title | Screen::Exit => 0,
            Screen::Warning | Screen::Boss => 4,
            Screen::Ending | Screen::Credits | Screen::GameOver => 5,
            _ => self.stage + 1,
        }
    }
    fn change(&mut self, screen: Screen) {
        self.screen = screen;
        self.scene_tick = 0;
    }
    fn call(&mut self, mask: u32, line: &'static str) {
        self.audio |= mask;
        self.radio = Some((line, self.age + 100));
    }
    fn begin(&mut self, stage: u8) {
        self.stage = stage;
        self.scroll = 0;
        self.flight = 0;
        self.enemies.fill(ENEMY);
        self.shots.fill(SHOT_EMPTY);
        self.particles.fill(PARTICLE_EMPTY);
        self.pickups.fill(PICKUP_EMPTY);
        self.boss = None;
        self.water.reset();
        self.vfx.clear();
        self.player.x = 48 * 16;
        self.player.y = 83 * 16;
        self.player.invuln = 85;
        self.player.shield = (self.player.shield + 1).min(3);
        self.drone = 0;
        self.dusk = 0;
        self.change(Screen::Launch);
        match stage {
            0 => self.call(LAUNCH, "VANGUARD, CLEARED FOR LAUNCH."),
            1 => self.call(HOSTILE, "ENTERING HOSTILE TERRITORY."),
            _ => self.call(ASSAULT, "ALL UNITS, COMMENCE FINAL ASSAULT."),
        }
    }
    fn record(&mut self, cleared: bool) {
        if self.score > self.save.high
            || self.difficulty != self.save.difficulty
            || (cleared && !self.save.cleared)
        {
            self.save.high = self.save.high.max(self.score);
            self.save.cleared |= cleared;
            self.save.difficulty = self.difficulty;
            self.save.generation = self.save.generation.wrapping_add(1);
        }
    }
    pub fn step(&mut self, input: Input) {
        self.advance(input);
        for index in 0..self.ground.len() {
            self.ground[index] = self.bounds(index as i16 * 4 + 2);
        }
    }
    fn advance(&mut self, input: Input) {
        self.age = self.age.wrapping_add(1);
        // Smooth ~4-second Stage 1 boss dusk transition (zero sudden pop or horizontal seam)
        let want_dusk = self.stage == 0
            && (self.screen == Screen::Warning
                || (self.screen == Screen::Boss
                    && self.boss.map_or(true, |b| b.dying == 0)));
        if want_dusk {
            self.dusk = self.dusk.saturating_add(2);
        } else if !matches!(self.screen, Screen::Pause | Screen::Confirm) {
            self.dusk = self.dusk.saturating_sub(3);
        }
        let edge = input.pressed;
        if self.screen == Screen::Exit {
            return;
        }
        if self.screen == Screen::Confirm {
            if edge & FIRE != 0 {
                self.record(false);
                self.change(Screen::Exit);
            } else if edge & (ESC | PAUSE | SPECIAL) != 0 {
                self.screen = self.return_to;
                self.audio |= UI;
            }
            return;
        }
        if edge & ESC != 0 {
            if self.screen != Screen::Pause {
                self.return_to = self.screen;
            }
            self.screen = Screen::Confirm;
            self.audio |= UI;
            return;
        }
        if self.screen == Screen::Pause {
            if edge & PAUSE != 0 {
                self.screen = self.return_to;
                self.audio |= UI;
            }
            return;
        }
        if edge & PAUSE != 0
            && matches!(
                self.screen,
                Screen::Flight | Screen::Boss | Screen::Warning | Screen::Escape | Screen::Launch
            )
        {
            self.return_to = self.screen;
            self.screen = Screen::Pause;
            self.audio |= UI;
            return;
        }

        self.scene_tick += 1;
        match self.screen {
            Screen::Title => {
                if edge & LEFT != 0 {
                    self.difficulty = (self.difficulty + 2) % 3;
                    self.audio |= UI;
                }
                if edge & RIGHT != 0 {
                    self.difficulty = (self.difficulty + 1) % 3;
                    self.audio |= UI;
                }
                if edge & SWITCH != 0 && self.save.cleared {
                    self.start = (self.start + 1) % 3;
                    self.audio |= UI;
                }
                if edge & FIRE != 0 {
                    self.player = INITIAL;
                    self.player.lives = [6, 4, 3][usize::from(self.difficulty)];
                    self.score = 0;
                    self.combo = 0;
                    self.kills = 0;
                    self.run_tick = 0;
                    self.begin(self.start);
                }
            }
            Screen::Launch => {
                if self.scene_tick >= 95 {
                    self.change(Screen::Flight);
                }
            }
            Screen::Flight => {
                self.flight += 1;
                let step_scroll = if self.stage == 2 { 3 } else { 2 };
                self.scroll += step_scroll;
                if self.stage == 0 {
                    self.water.advect(step_scroll as i16);
                }
                self.waves();
                self.vent();
                self.battle(input);
                let stage = &STAGES[self.stage as usize];
                if self.screen == Screen::Flight
                    && self.flight >= u32::from(stage.sector_frames) * u32::from(stage.sectors)
                {
                    self.enemies.fill(ENEMY);
                    self.shots.fill(SHOT_EMPTY);
                    self.change(Screen::Warning);
                    self.call(ALARM | MASSIVE, "WARNING! MASSIVE TARGET APPROACHING.");
                } else if self.flight == 70 && self.stage == 0 {
                    self.call(FLEET, "ENEMY FLEET DETECTED.");
                } else if self.flight == u32::from(stage.sector_frames) {
                    self.call(TARGETS, "MULTIPLE TARGETS APPROACHING.");
                }
            }
            Screen::Warning => {
                self.battle(input);
                if self.scene_tick >= 88 && self.screen == Screen::Warning {
                    self.boss = Some(Boss::new(self.stage, self.difficulty));
                    self.change(Screen::Boss);
                }
            }
            Screen::Boss => {
                self.battle(input);
                if self.screen == Screen::Boss && self.boss.is_some_and(|boss| boss.dying >= 108) {
                    self.shots.fill(SHOT_EMPTY);
                    self.change(if self.stage == 2 {
                        Screen::Escape
                    } else {
                        Screen::Debrief
                    });
                    self.record(false);
                }
            }
            Screen::Escape => {
                self.scroll += 4;
                self.battle(input);
                if self.scene_tick % 12 == 0 {
                    let x = (self.rng() % 296) as i16 + 12;
                    let y = 40 + (self.rng() % 110) as i16;
                    self.burst(x, y, 0);
                    self.vfx.emit_explosion(x, y, 1);
                    self.audio |= EXPLOSION;
                }
                if self.scene_tick >= 250 && self.screen == Screen::Escape {
                    self.record(self.start == 0);
                    self.change(Screen::Ending);
                    self.call(ACCOMPLISHED, "MISSION ACCOMPLISHED.");
                }
            }
            Screen::Debrief => {
                if self.scene_tick >= 125 || edge & FIRE != 0 {
                    self.begin(self.stage + 1);
                }
            }
            Screen::Ending => {
                if self.scene_tick >= 220 || (self.scene_tick >= 80 && edge & FIRE != 0) {
                    self.change(Screen::Credits);
                }
            }
            Screen::Credits => {
                if self.scene_tick >= 320 || edge & FIRE != 0 {
                    self.change(Screen::Title);
                }
            }
            Screen::GameOver => {
                if edge & FIRE != 0 {
                    self.change(Screen::Title);
                }
            }
            Screen::Pause | Screen::Confirm | Screen::Exit => {}
        }
    }
    pub(crate) fn bounds(&self, x: i16) -> (i16, i16) {
        if self.stage == 0 {
            let col = ((x.clamp(0, WIDTH as i16 - 1)) / 4) as usize;
            let world_x = if matches!(
                self.screen,
                Screen::Boss | Screen::Debrief | Screen::Warning
            ) {
                i32::from(x)
            } else {
                self.scroll + i32::from(x)
            };
            return (0, self.water.surface_at_col(col, world_x, self.run_tick));
        }
        if matches!(
            self.screen,
            Screen::Boss | Screen::Debrief | Screen::Warning
        ) || (matches!(self.screen, Screen::Pause | Screen::Confirm)
            && matches!(
                self.return_to,
                Screen::Boss | Screen::Warning | Screen::Debrief
            ))
        {
            arena(self.stage, x, self.run_tick)
        } else {
            terrain(self.stage, self.scroll + i32::from(x), self.run_tick)
        }
    }
    fn waves(&mut self) {
        let stage = &STAGES[self.stage as usize];
        let sector = (self.flight / u32::from(stage.sector_frames)) as i16;
        let time = (self.flight % u32::from(stage.sector_frames)) as u16;
        for (order, wave) in stage.waves.iter().enumerate() {
            let stagger = (order as u16 % 3) * sector as u16 * 7;
            if time != wave.at + stagger {
                continue;
            }
            for index in 0..wave.count {
                let x = 328 + i16::from(index) * 19;
                let shift = if order % 2 == 0 {
                    sector * 5
                } else {
                    -sector * 5
                };
                let lane = wave.lane + i16::from(index) * wave.gap + shift;
                let (top, bottom) = self.bounds(x);
                let base =
                    (lane + if sector % 2 == 0 { 0 } else { 9 }).clamp(top + 13, bottom - 13);
                let enemy = Enemy {
                    kind: wave.kind,
                    x: x * 16,
                    y: base * 16,
                    base,
                    age: 0,
                    flash: 0,
                    hp: match wave.kind {
                        Destroyer => 16,
                        Boat => 7,
                        Turret => 8,
                        Gate => 12,
                        _ => 3,
                    } + self.difficulty,
                    offset: u16::from(index) * 7 + sector as u16 * 5,
                };
                if let Some(slot) = self.enemies.iter_mut().find(|enemy| enemy.hp == 0) {
                    *slot = enemy;
                }
            }
        }
    }
    fn vent(&mut self) {
        if self.stage != 1 {
            return;
        }
        let cycle = self.flight % 227;
        if !(171..=196).contains(&cycle) || cycle % 5 != 1 {
            return;
        }
        let x = 214 - ((cycle - 171) * 2) as i16;
        let floor = self.bounds(x).1;
        if cycle < 186 {
            self.burst(x, floor - 3, 1);
        } else {
            self.launch(x, floor - 4, -28, -61, ShotKind::Hostile, 1);
            self.burst(x, floor - 3, 0);
        }
    }
    fn battle(&mut self, input: Input) {
        self.run_tick += 1;
        let (_, y) = self.player.pos();
        let dx = i16::from(input.held & RIGHT != 0) - i16::from(input.held & LEFT != 0);
        let dy = i16::from(input.held & DOWN != 0) - i16::from(input.held & UP != 0);
        let speed = if dx != 0 && dy != 0 { 32 } else { 46 };
        self.player.x = (self.player.x + dx * speed).clamp(12 * 16, 294 * 16);
        self.player.y = (self.player.y + dy * speed).clamp(9 * 16, (FIELD as i16 - 10) * 16);
        self.player.bank += (dy as i8 * 3 - self.player.bank).signum();
        self.player.thrust = dx as i8;

        self.player.invuln = self.player.invuln.saturating_sub(1);
        self.player.cool = self.player.cool.saturating_sub(1);
        self.player.special = self.player.special.saturating_sub(1);
        if self.run_tick % 5 == 0 {
            self.player.charge = (self.player.charge + 1).min(100);
        }
        self.combo_time = self.combo_time.saturating_sub(1);
        if self.combo_time == 0 {
            self.combo = 0;
        }

        let (x, y_new) = self.player.pos();
        let (top, bottom) = self.bounds(x);
        if y_new - 5 < top || y_new + 5 >= bottom {
            self.player.y = y_new.clamp(top + 6, bottom - 6) * 16;
            if y_new != y || self.run_tick % 24 == 0 {
                self.hit();
            }
        }
        if self.screen == Screen::GameOver {
            return;
        }
        if input.pressed & SWITCH != 0 {
            self.player.mode = (self.player.mode + 1) % 3;
            self.audio |= UI;
        }
        if input.held & FIRE != 0 && self.player.cool == 0 {
            self.fire();
        }
        if input.held & SPECIAL != 0 && self.player.special == 0 && self.player.charge >= 31 {
            self.special();
        }
        self.drone = self.drone.saturating_sub(1);
        if self.drone > 0 && self.drone % 8 == 0 {
            let (x, y) = self.player.pos();
            self.launch(x - 4, y + 15, 108, 0, ShotKind::Pulse, 3);
        }
        self.move_enemies();
        self.move_boss();
        self.move_shots();
        self.move_pickups();
        // Player thruster, damaged-hull trail & environmental ambient particles
        if !matches!(self.screen, Screen::Debrief | Screen::Ending) {
            let (px, py) = self.player.pos();
            if self.run_tick % 2 == 0 {
                let boosting = self.player.thrust > 0 || self.screen == Screen::Launch;
                self.vfx.emit_thruster(px - 19, py, boosting);
            }
            if self.player.shield == 0 && self.run_tick % 7 == 0 {
                self.vfx.emit_hull_damage(px - 8, py);
            }
        }
        if self.stage == 1 && self.run_tick % 5 == 0 {
            let ex = (self.rng() % 300) as i16 + 10;
            self.vfx.emit_cavern_ember(ex, 142);
        } else if self.stage == 2 && self.run_tick % 11 == 0 {
            let ax = (self.rng() % 280) as i16 + 20;
            let ay = if (self.rng() & 1) == 0 { 26 } else { 148 };
            self.vfx.emit_citadel_arc(ax, ay);
        }
        if self.stage == 0 {
            self.water.step();
        }
        self.vfx.step(self.stage, self.scroll, self.run_tick, &mut self.water);
        for particle in &mut self.particles {
            if particle.life > 0 {
                particle.life -= 1;
                particle.x += particle.vx;
                particle.y += particle.vy;
                if particle.kind == 2 {
                    particle.vy += 2;
                }
            }
        }
    }
    fn launch(&mut self, x: i16, y: i16, vx: i16, vy: i16, kind: ShotKind, damage: u8) {
        let hostile = matches!(kind, ShotKind::Hostile | ShotKind::Rocket);
        let pool = if hostile {
            &mut self.shots[32..]
        } else {
            &mut self.shots[..32]
        };
        if let Some(slot) = pool.iter_mut().find(|shot| shot.life == 0) {
            *slot = Shot {
                x: x * 16,
                y: y * 16,
                vx,
                vy,
                life: if kind == ShotKind::Blast { 24 } else { 130 },
                kind,
                damage,
            };
        }
    }
    fn fire(&mut self) {
        let (x, y) = self.player.pos();
        let damage = 2 + self.player.power;
        match self.player.mode {
            0 => {
                self.launch(x + 11, y - 2, 160, 0, ShotKind::Pulse, damage);
                if self.player.power >= 2 {
                    self.launch(x + 9, y + 4, 152, 0, ShotKind::Pulse, 2);
                }
                if self.player.power >= 3 {
                    self.launch(x + 13, y - 5, 166, 0, ShotKind::Pulse, 2);
                }
                self.player.cool = 5;
            }
            1 => {
                for vy in [-22, 0, 22] {
                    self.launch(x + 10, y, 130, vy, ShotKind::Pulse, damage);
                }
                if self.player.power >= 3 {
                    for vy in [-40, 40] {
                        self.launch(x + 8, y, 122, vy, ShotKind::Pulse, 2);
                    }
                }
                self.player.cool = 8;
            }
            _ => {
                self.launch(x + 16, y, 206, 0, ShotKind::Beam, damage + 3);
                self.player.cool = if self.player.power >= 2 { 8 } else { 9 };
            }
        }
        self.audio |= SHOT;
    }
    fn special(&mut self) {
        let (x, y) = self.player.pos();
        self.player.charge -= 31;
        self.player.special = 23;
        self.audio |= MISSILE;
        match self.player.mode {
            0 => {
                for vy in [-13, 13] {
                    self.launch(x + 9, y, 77, vy, ShotKind::Homing, 7);
                }
            }
            1 => self.launch(x + 12, y, 88, 0, ShotKind::Blast, 13),
            _ => self.drone = 185,
        }
    }
    fn aimed(&mut self, x: i16, y: i16, speed: i16, kind: ShotKind) {
        let (px, py) = self.player.pos();
        let dx = px - x;
        let dy = py - y;
        let scale = dx.abs().max(dy.abs()).max(1);
        self.launch(x, y, dx * speed / scale, dy * speed / scale, kind, 1);
    }
    fn move_enemies(&mut self) {
        let player = self.player.pos();
        for index in 0..ENEMIES {
            let mut enemy = self.enemies[index];
            if enemy.hp == 0 {
                continue;
            }
            enemy.age += 1;
            enemy.flash = enemy.flash.saturating_sub(1);
            let (x, y) = enemy.pos();
            let (top, bottom) = self.bounds(x);
            let t = i32::from(enemy.age) + i32::from(enemy.offset);
            enemy.x -= match enemy.kind {
                Fighter => 42,
                Skimmer => 35,
                Boat => 23,
                Destroyer => 20,
                Rock => 44,
                Turret => 28,
                Gate => 31,
            };
            let target = match enemy.kind {
                Fighter => enemy.base + triangle(t * 2, 115) / 4,
                Skimmer => enemy.base + triangle(t * 3, 128) / 3,
                Boat => {
                    if self.stage == 0 && (0..WIDTH as i16).contains(&x) {
                        let (surf, _) = self.water.buoyancy_and_tilt(x, 14, self.scroll, self.run_tick);
                        self.water.wake(x, 14, 14);
                        if self.run_tick % 4 == 0 {
                            self.vfx.emit_ship_wake(x + 15, surf, false);
                        }
                        surf - 5
                    } else {
                        bottom - 5
                    }
                }
                Destroyer if self.stage == 0 => {
                    if (0..WIDTH as i16).contains(&x) {
                        let (surf, _) = self.water.buoyancy_and_tilt(x, 24, self.scroll, self.run_tick);
                        self.water.wake(x, 24, 20);
                        if self.run_tick % 3 == 0 {
                            self.vfx.emit_ship_wake(x + 24, surf, true);
                        }
                        surf - 11
                    } else {
                        bottom - 11
                    }
                }
                Rock => enemy.base + (enemy.age as i16 / 2),
                Gate => enemy.base + triangle(t * 2, 125) / 2,
                _ => enemy.base,
            };
            enemy.y = target.clamp(top + 5, bottom - 3) * 16;
            if x < -36 || (enemy.kind == Rock && y >= bottom - 4) {
                if x >= 0 {
                    self.burst(x, y, 0);
                    if enemy.kind == Rock {
                        self.vfx.emit_rock_dust(x, y);
                    }
                }
                enemy.hp = 0;
            } else if x < 306 {
                let rate = match enemy.kind {
                    Fighter => 102,
                    Skimmer => 77,
                    Boat => 111,
                    Destroyer => 58,
                    Turret => 64,
                    _ => 0,
                };
                let rate = rate - i32::from(self.difficulty) * 9;
                if rate > 0 && t % rate == 24 {
                    let kind = if matches!(enemy.kind, Boat | Destroyer) {
                        ShotKind::Rocket
                    } else {
                        ShotKind::Hostile
                    };
                    self.aimed(x - 9, y, 34 + i16::from(self.difficulty) * 7, kind);
                    if enemy.kind == Destroyer {
                        self.launch(x - 8, y - 8, -42, -14, ShotKind::Hostile, 1);
                    }
                }
                let radius = match enemy.kind {
                    Destroyer => 18,
                    Gate => 12,
                    _ => 8,
                };
                let height = if enemy.kind == Gate { 22 } else { 9 };
                if near(player, (x, y), (radius + 5, height)) {
                    self.hit();
                }
            }
            self.enemies[index] = enemy;
        }
    }
    fn move_boss(&mut self) {
        let Some(mut boss) = self.boss else {
            return;
        };
        boss.advance(self.stage);
        if self.stage == 0 && boss.x < 330 {
            if boss.dying == 0 {
                let (surf, _) = self.water.buoyancy_and_tilt(boss.x.min(300), 38, 0, self.run_tick);
                boss.y = surf - 24;
                self.water.wake(boss.x.min(300), 38, 22);
                if self.run_tick % 3 == 0 {
                    self.vfx.emit_ship_wake(boss.x.min(300) + 38, surf, true);
                }
            } else if boss.dying % 4 == 0 {
                // Massive displacement surge + ballistic water spray as Tidebreaker sinks
                let sx = (boss.x + ((self.rng() % 72) as i16 - 36)).clamp(20, 300);
                self.water.excite(sx, 20, 6, 175);
                let sy = self.bounds(sx).1;
                self.vfx.emit_water_splash(sx, sy, 3);
            }
        }
        if boss.dying != 0 {
            if boss.dying % 7 == 0 {
                let dx = (self.rng() % 84) as i16 - 42;
                let dy = (self.rng() % 40) as i16 - 20;
                self.burst(boss.x + dx, boss.y + dy, 0);
                self.vfx.emit_explosion(boss.x + dx, boss.y + dy, 2);
                self.audio |= EXPLOSION;
            }
        } else if boss.x < 310 {
            if boss.health[0] < boss.max[0] / 2 && boss.age % 11 == 0 {
                let (cx, cy) = boss.part(self.stage, 0);
                self.burst(cx, cy - 6, 1);
                if self.stage == 2 {
                    self.vfx.emit_citadel_arc(cx, cy);
                }
            }
            let phase = boss.phase();
            let interval = 80 - u16::from(phase) * 11 - u16::from(self.difficulty) * 7;
            for part in 1..=2 {
                let (x, y) = boss.part(self.stage, part);
                if boss.health[part] > 0 && (boss.age + part as u16 * 19) % interval == 0 {
                    let kind = if self.stage == 0 && part == 2 {
                        ShotKind::Rocket
                    } else {
                        ShotKind::Hostile
                    };
                    self.aimed(x - 11, y, 37 + i16::from(phase) * 5, kind);
                }
            }
            if (boss.age + 13) % interval == 0 {
                let (x, y) = boss.part(self.stage, 0);
                for vy in match (self.stage, phase) {
                    (0, 0) => [-13, -5, 3],
                    (0, _) => [-28, -17, -6],
                    (1, 0) => [-20, 0, 20],
                    (1, _) => [-27, 6, 25],
                    (_, 0) => [-18, 0, 18],
                    _ => [-33, -7, 28],
                } {
                    self.launch(x - 32, y, -43, vy, ShotKind::Hostile, 1);
                }
            }
            let (px, py) = self.player.pos();
            if near((px, py), (boss.x, boss.y), (39, 17)) {
                self.hit();
            }
            if let Some((left, y, true)) = boss.laser(self.stage) {
                if px < left && (py - y).abs() < 5 {
                    self.hit();
                }
            }
        }
        self.boss = Some(boss);
    }
    fn move_shots(&mut self) {
        for index in 0..SHOTS {
            let mut shot = self.shots[index];
            if shot.life == 0 {
                continue;
            }
            shot.life -= 1;
            let (x, y) = shot.pos();
            if shot.kind == ShotKind::Homing {
                let target = self
                    .enemies
                    .iter()
                    .filter(|enemy| enemy.hp != 0 && enemy.pos().0 >= x)
                    .min_by_key(|enemy| (enemy.pos().1 - y).abs() + ((enemy.pos().0 - x) / 5))
                    .map(|enemy| enemy.pos().1)
                    .or(self.boss.map(|boss| boss.y));
                if let Some(target) = target {
                    shot.vy = (shot.vy + (target - y).signum() * 5).clamp(-36, 36);
                }
            }
            if shot.kind == ShotKind::Rocket {
                shot.vy = (shot.vy + (self.player.pos().1 - y).signum()).clamp(-38, 38);
            }
            shot.x += shot.vx;
            shot.y += shot.vy;
            let current = shot.pos();
            let (x, y) = current;
            if !(-15..(WIDTH as i16 + 16)).contains(&x) || !(0..FIELD as i16).contains(&y) {
                shot.life = 0;
            } else if self.stage == 0 && y >= self.bounds(x).1 {
                // Water surface impact: excite localized wave crater + ballistic droplet fan
                self.water.excite(x, 8, if index < 32 { 3 } else { 4 }, 110);
                self.vfx.emit_water_splash(x, y, 1);
                self.audio |= SPLASH;
                shot.life = 0;
            } else if index >= 32 {
                if near(self.player.pos(), current, (7, 5)) {
                    self.hit();
                    shot.life = 0;
                }
            } else {
                let radius = match shot.kind {
                    ShotKind::Beam => (14, 4),
                    ShotKind::Blast => (21, 19),
                    _ => (4, 3),
                };
                for e in 0..ENEMIES {
                    let enemy = self.enemies[e];
                    let wide = if enemy.kind == Destroyer { 20 } else { 9 };
                    if enemy.hp > 0 && near(enemy.pos(), current, (radius.0 + wide, radius.1 + 8)) {
                        self.enemies[e].hp = enemy.hp.saturating_sub(shot.damage);
                        self.enemies[e].flash = 3;
                        self.vfx.emit_hit_spark(x, y, shot.kind == ShotKind::Beam);
                        if self.enemies[e].hp == 0 {
                            self.defeated(enemy);
                        }
                        if !matches!(shot.kind, ShotKind::Beam | ShotKind::Blast) {
                            shot.life = 0;
                            break;
                        }
                    }
                }
                if shot.life > 0 {
                    self.boss_hit(&mut shot, radius);
                }
                if shot.life == 0 && shot.kind == ShotKind::Blast {
                    self.burst(x, y, 0);
                }
            }
            self.shots[index] = shot;
        }
    }
    fn boss_hit(&mut self, shot: &mut Shot, radius: (i16, i16)) {
        let Some(mut boss) = self.boss else {
            return;
        };
        if boss.dying != 0 || boss.age < 34 {
            return;
        }
        for part in [1, 2, 0] {
            if boss.health[part] == 0 {
                continue;
            }
            if part == 0 && boss.health[1] > 0 && boss.health[2] > 0 {
                continue;
            }
            let pos = boss.part(self.stage, part);
            let part_radius = if part == 0 { (32, 15) } else { (12, 8) };
            if near(
                pos,
                shot.pos(),
                (radius.0 + part_radius.0, radius.1 + part_radius.1),
            ) {
                let damage = if shot.kind == ShotKind::Blast {
                    shot.damage / 3
                } else {
                    shot.damage
                };
                boss.health[part] = boss.health[part].saturating_sub(u16::from(damage));
                boss.flash = 2;
                let (sx, sy) = shot.pos();
                self.vfx.emit_hit_spark(sx, sy, shot.kind == ShotKind::Beam);
                shot.life = 0;
                if boss.health[part] == 0 {
                    self.burst(pos.0, pos.1, 0);
                    self.vfx.emit_explosion(pos.0, pos.1, if part == 0 { 3 } else { 2 });
                    self.audio |= EXPLOSION;
                    self.score = self
                        .score
                        .saturating_add(if part == 0 { 4000 } else { 850 });
                    if part == 0 {
                        boss.dying = 1;
                        self.shots[32..].fill(SHOT_EMPTY);
                        self.call(BOSS_DOWN | DESTROYED, "TARGET DESTROYED.");
                    }
                }
                break;
            }
        }
        self.boss = Some(boss);
    }
    fn defeated(&mut self, enemy: Enemy) {
        let (x, y) = enemy.pos();
        let water = self.stage == 0 && matches!(enemy.kind, Boat | Destroyer);
        self.burst(x, y, 0);
        if water {
            self.burst(x - 10, y - 9, 1);
            let is_dest = enemy.kind == Destroyer;
            let imp = if is_dest { 6 } else { 4 };
            let rad = if is_dest { 20 } else { 14 };
            self.water.excite(x, rad, imp, 170);
            self.vfx.emit_water_splash(x, self.bounds(x).1, 2);
            self.vfx.emit_explosion(x, y - 4, if is_dest { 1 } else { 0 });
        } else {
            let tier = if matches!(enemy.kind, Destroyer | Gate | Turret) { 1 } else { 0 };
            self.vfx.emit_explosion(x, y, tier);
            if enemy.kind == Rock {
                self.vfx.emit_rock_dust(x, y);
            }
        }
        self.audio |= if water { SPLASH | EXPLOSION } else { EXPLOSION };
        self.kills = self.kills.wrapping_add(1);
        self.combo = (self.combo + 1).min(12);
        self.combo_time = 150;
        let points = match enemy.kind {
            Destroyer => 480,
            Boat => 240,
            Gate => 290,
            _ => 100,
        };
        let diff_bonus = if self.difficulty == 2 { 3 } else { 2 };
        self.score = self
            .score
            .saturating_add((points * u32::from(1 + self.combo / 4) * diff_bonus) / 2);
        if self.kills % 4 == 0 || enemy.kind == Destroyer {
            if let Some(slot) = self.pickups.iter_mut().find(|pickup| pickup.life == 0) {
                *slot = Pickup {
                    x: x * 16,
                    y: y * 16,
                    life: 320,
                    shield: self.kills % 8 == 0 || enemy.kind == Destroyer,
                };
            }
        }
    }
    fn move_pickups(&mut self) {
        for index in 0..LOOT {
            let mut pickup = self.pickups[index];
            if pickup.life == 0 {
                continue;
            }
            pickup.life -= 1;
            pickup.x -= 19;
            let (x, y) = (pickup.x / 16, pickup.y / 16);
            if near(self.player.pos(), (x, y), (13, 11)) {
                pickup.life = 0;
                self.audio |= PICKUP;
                if pickup.shield {
                    self.player.shield = (self.player.shield + 1).min(3);
                } else {
                    self.player.charge = (self.player.charge + 20).min(100);
                    self.player.cells = (self.player.cells + 1) % 3;
                    if self.player.cells == 0 && self.player.power < 3 {
                        self.player.power += 1;
                        self.call(UPGRADED, "WEAPON SYSTEM UPGRADED.");
                    }
                }
            }
            if x < -12 {
                pickup.life = 0;
            }
            self.pickups[index] = pickup;
        }
    }
    fn hit(&mut self) {
        if self.player.invuln != 0 || self.screen == Screen::GameOver {
            return;
        }
        let (x, y) = self.player.pos();
        self.combo = 0;
        self.audio |= HIT;
        self.player.invuln = if self.difficulty == 0 { 100 } else { 68 };
        if self.player.shield > 0 {
            self.player.shield -= 1;
            self.vfx.emit_shield_hit(x, y);
            if self.player.shield == 0 {
                self.call(CRITICAL, "SHIELD CRITICAL.");
            }
        } else {
            self.player.lives -= 1;
            self.burst(x, y, 0);
            self.vfx.emit_explosion(x, y, 1);
            if self.player.lives == 0 {
                self.record(false);
                self.change(Screen::GameOver);
            } else {
                self.player.shield = 3;
                self.player.power = self.player.power.saturating_sub(1);
                self.player.x = 40 * 16;
                self.player.charge = self.player.charge.max(46);
                self.player.invuln = 145;
            }
        }
    }
    fn rng(&mut self) -> u32 {
        self.random = self.random.wrapping_mul(1664525).wrapping_add(1013904223);
        self.random >> 8
    }
    fn burst(&mut self, x: i16, y: i16, kind: u8) {
        for index in 0..5 {
            let random = self.rng();
            if let Some(p) = self.particles.iter_mut().find(|p| p.life == 0) {
                let vx = ((random & 63) as i16 - 32) / 2;
                let vy = if kind == 2 {
                    -38 - (random >> 8 & 31) as i16
                } else {
                    ((random >> 8 & 63) as i16 - 34) / 3
                };
                *p = Particle {
                    x: x * 16,
                    y: y * 16,
                    vx,
                    vy,
                    life: 18 + index * 4,
                    kind,
                };
            }
        }
    }
}
pub(crate) fn near(a: (i16, i16), b: (i16, i16), range: (i16, i16)) -> bool {
    (a.0 - b.0).abs() <= range.0 && (a.1 - b.1).abs() <= range.1
}

#[cfg(test)]
mod tests;
