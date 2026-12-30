//! LittleSorcery Core Engine (`#![no_std]`, zero `alloc`, zero `unsafe`).
//!
//! Deterministic 60 Hz action RPG & Metroidvania simulation decoupled from
//! platform I/O and display language so HOST tools, ARM instruction models,
//! and the PicoCalc XAP share 100% identical game logic.

#![no_std]

pub mod audio;
pub mod combat;
pub mod dialogue;
pub mod entity;
pub mod event;
pub mod font;
pub mod format;
pub mod i18n;
pub mod physics;
pub mod player;
pub mod renderer;
pub mod rpg;
pub mod save;
pub mod types;

use crate::audio::{
    AudioBank, AudioMixer, SFX_ABILITY, SFX_CLEAR, SFX_DASH, SFX_DOOR, SFX_DOUBLE_JUMP, SFX_FLAME,
    SFX_HIT, SFX_HURT, SFX_JUMP, SFX_MENU, SFX_PICKUP, SFX_SLASH,
};
use crate::combat::{CombatSystem, ProjectileKind};
use crate::dialogue::DialogueState;
use crate::entity::{Enemy, EnemyKind, InteractKind, RoomEntities};
use crate::event::execute_event_chain;
use crate::format::{NONE_U8, NONE_U16, Scenario, TileKind};
use crate::i18n::{
    BUILTIN_LANG_COUNT, LangPack, UiKey, builtin_lang_code, builtin_lang_index, tr_scen, tr_ui,
};
use crate::physics::RoomMap;
use crate::player::{PLAYER_H, PLAYER_W, Player};
use crate::rpg::RpgState;
use crate::types::{
    BTN_ATTACK, BTN_CANCEL, BTN_DOWN, BTN_ITEM, BTN_JUMP, BTN_LEFT, BTN_PAUSE, BTN_RIGHT, BTN_UP,
    DamageKind, Facing, InputState, MAX_INVENTORY_SLOTS, PLAY_H, RectSub, Rng, SUB, ScreenMode,
    VIEW_W,
};

/// Language-independent reference for temporary HUD toast messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastRef {
    None,
    Ui(UiKey),
    ScenarioStr(u16),
}

pub struct Engine {
    pub mode: ScreenMode,
    pub map: RoomMap,
    pub player: Player,
    pub entities: RoomEntities,
    pub combat: CombatSystem,
    pub rpg: RpgState,
    pub dialogue: DialogueState,
    pub rng: Rng,
    pub cam_x: i32,
    pub cam_y: i32,
    cam_y_anchor: i32,
    pub tick_count: u32,
    pub menu_cursor: u8,
    pub lang_return_mode: ScreenMode,
    pub lang_change_requested: Option<[u8; 4]>,
    pub audio_muted: bool,
    pub banner_ability: u8,
    pub toast_timer: u16,
    pub toast_ref: ToastRef,
    pub has_save_loaded: bool,
    pub save_requested: bool,
    pub quit_requested: bool,
    pending_sfx: [u8; 4],
    pending_sfx_count: usize,
    desired_bgm: u8,
    near_prompt: Option<(i32, i32, UiKey)>,
}

impl Engine {
    pub const fn new() -> Self {
        Self {
            mode: ScreenMode::Title,
            map: RoomMap::new(),
            player: Player::new(32, 96),
            entities: RoomEntities::new(),
            combat: CombatSystem::new(),
            rpg: RpgState::new(),
            dialogue: DialogueState::new(),
            rng: Rng::new(0x50AC_E123),
            cam_x: 0,
            cam_y: 0,
            cam_y_anchor: 0,
            tick_count: 0,
            menu_cursor: 0,
            lang_return_mode: ScreenMode::Title,
            lang_change_requested: None,
            audio_muted: false,
            banner_ability: 0,
            toast_timer: 0,
            toast_ref: ToastRef::None,
            has_save_loaded: false,
            save_requested: false,
            quit_requested: false,
            pending_sfx: [0; 4],
            pending_sfx_count: 0,
            desired_bgm: 0,
            near_prompt: None,
        }
    }

    pub fn toast_text<'a>(
        &self,
        scenario: &Scenario<'a>,
        lang: Option<LangPack<'a>>,
    ) -> &'a str {
        match self.toast_ref {
            ToastRef::None => "",
            ToastRef::Ui(k) => tr_ui(lang, k),
            ToastRef::ScenarioStr(id) => tr_scen(lang, scenario, id),
        }
    }

    pub fn set_toast_ui(&mut self, key: UiKey) {
        self.toast_ref = ToastRef::Ui(key);
        self.toast_timer = 110;
    }

    fn set_toast_scen(&mut self, str_id: u16) {
        self.toast_ref = ToastRef::ScenarioStr(str_id);
        self.toast_timer = 110;
    }

    fn queue_sfx(&mut self, id: u8) {
        if self.pending_sfx_count < self.pending_sfx.len() {
            self.pending_sfx[self.pending_sfx_count] = id;
            self.pending_sfx_count += 1;
        }
    }

    pub fn nearby_prompt(&self) -> Option<(i32, i32, UiKey)> {
        self.near_prompt
    }

    /// Initialize title screen for a newly loaded scenario.
    pub fn load_scenario(&mut self, scenario: &Scenario<'_>, saved: Option<RpgState>) {
        self.mode = ScreenMode::Title;
        self.menu_cursor = 0;
        self.desired_bgm = scenario.header.title_bgm;
        self.save_requested = false;
        self.quit_requested = false;
        if let Some(s) = saved {
            self.rpg = s;
            self.has_save_loaded = true;
            self.lang_change_requested = Some(s.lang_code);
        } else {
            self.rpg.init_from_scenario(scenario);
            self.has_save_loaded = false;
        }
        self.enter_room(
            scenario,
            self.rpg.checkpoint_room,
            self.rpg.checkpoint_x,
            self.rpg.checkpoint_y,
        );
        self.desired_bgm = scenario.header.title_bgm;
    }

    /// Start a brand-new adventure from the scenario's start conditions (preserving language!).
    pub fn start_new_game(&mut self, scenario: &Scenario<'_>) {
        self.rpg.init_from_scenario(scenario);
        self.player.dead = false;
        self.enter_room(
            scenario,
            scenario.header.start_room,
            scenario.header.start_x,
            scenario.header.start_y,
        );
        self.mode = ScreenMode::Playing;
    }

    /// Continue from the loaded save state.
    pub fn continue_game(&mut self, scenario: &Scenario<'_>) {
        self.player.dead = false;
        self.enter_room(
            scenario,
            self.rpg.checkpoint_room,
            self.rpg.checkpoint_x,
            self.rpg.checkpoint_y,
        );
        self.mode = ScreenMode::Playing;
    }

    /// Enter a room, populate entities, update automap & camera, and select BGM.
    pub fn enter_room(&mut self, scenario: &Scenario<'_>, room_id: u8, px: u16, py: u16) {
        self.map.load(scenario, room_id, self.rpg.open_gates);
        self.rpg.mark_room_visited(room_id);
        self.player.set_pos_px(px, py);
        self.combat.clear_room();
        self.entities.load_room(scenario, room_id, &self.rpg);
        self.update_camera(true);
        self.refresh_bgm(scenario);
    }

    fn refresh_bgm(&mut self, scenario: &Scenario<'_>) {
        if matches!(
            self.mode,
            ScreenMode::Title | ScreenMode::ScenarioSelect | ScreenMode::LanguageSelect | ScreenMode::Credits
        ) {
            self.desired_bgm = scenario.header.title_bgm;
            return;
        }
        if self.mode == ScreenMode::ScenarioClear {
            self.desired_bgm = scenario.header.victory_bgm;
            return;
        }
        if self.mode == ScreenMode::GameOver {
            self.desired_bgm = 13;
            return;
        }
        if let Some(boss) = self.entities.active_boss() {
            if let Some(bdef) = scenario.boss_for_room(self.map.room_id) {
                let _ = boss;
                self.desired_bgm = bdef.bgm_id;
                return;
            }
        }
        if let Some(area) = scenario.area(self.map.area_id) {
            self.desired_bgm = area.bgm_id;
        }
    }

    /// Sync desired BGM, mute setting, and queued SFX into the audio mixer.
    /// Avoids re-parsing the validated `LSA2` bank unless the active song actually changed.
    pub fn flush_audio(&mut self, scenario: &Scenario<'_>, mixer: &mut AudioMixer) {
        mixer.set_muted(self.audio_muted);
        if mixer.current_song() != self.desired_bgm {
            if let Some(bank) = AudioBank::parse(scenario.audio_bank()) {
                mixer.set_song(bank, self.desired_bgm);
            }
        }
        for i in 0..self.pending_sfx_count {
            mixer.trigger_sfx(self.pending_sfx[i]);
        }
        self.pending_sfx_count = 0;
    }

    /// Zero-parse fast path when caller already holds a validated `AudioBank`.
    pub fn flush_audio_with_bank(&mut self, bank: AudioBank<'_>, mixer: &mut AudioMixer) {
        mixer.set_muted(self.audio_muted);
        if mixer.current_song() != self.desired_bgm {
            mixer.set_song(bank, self.desired_bgm);
        }
        for i in 0..self.pending_sfx_count {
            mixer.trigger_sfx(self.pending_sfx[i]);
        }
        self.pending_sfx_count = 0;
    }

    /// Advance the entire simulation by exactly 1 fixed 60 Hz tick.
    pub fn step(&mut self, scenario: &Scenario<'_>, input: InputState) {
        self.step_with_lang(scenario, None, input);
    }

    /// Advance simulation with optional active `LangPack` (used only for dialogue line pagination).
    pub fn step_with_lang(
        &mut self,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        input: InputState,
    ) {
        self.tick_count = self.tick_count.wrapping_add(1);
        self.toast_timer = self.toast_timer.saturating_sub(1);

        match self.mode {
            ScreenMode::Title => self.step_title(scenario, input),
            ScreenMode::ScenarioSelect => self.step_scenario_select(scenario, input),
            ScreenMode::LanguageSelect => self.step_language_select(input),
            ScreenMode::Options => self.step_options(scenario, input),
            ScreenMode::Credits => self.step_credits(input),
            ScreenMode::Playing => self.step_playing(scenario, input),
            ScreenMode::Dialogue => self.step_dialogue(scenario, lang, input),
            ScreenMode::Inventory => self.step_inventory(scenario, input),
            ScreenMode::Automap => self.step_automap(input),
            ScreenMode::AbilityBanner => self.step_ability_banner(scenario, input),
            ScreenMode::GameOver => self.step_gameover(scenario, input),
            ScreenMode::ScenarioClear => self.step_clear(scenario, input),
        }
    }

    fn step_title(&mut self, scenario: &Scenario<'_>, input: InputState) {
        self.desired_bgm = scenario.header.title_bgm;
        const ITEMS: u8 = 5;
        if input.is_pressed(BTN_UP) {
            self.menu_cursor = if self.menu_cursor == 0 { ITEMS - 1 } else { self.menu_cursor - 1 };
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_DOWN) {
            self.menu_cursor = (self.menu_cursor + 1) % ITEMS;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_JUMP | BTN_PAUSE | BTN_ATTACK) {
            self.queue_sfx(SFX_MENU);
            match self.menu_cursor {
                0 => self.start_new_game(scenario),
                1 if self.has_save_loaded => self.continue_game(scenario),
                2 => self.mode = ScreenMode::ScenarioSelect,
                3 => {
                    self.lang_return_mode = ScreenMode::Title;
                    self.menu_cursor = builtin_lang_index(self.rpg.lang_code) as u8;
                    self.mode = ScreenMode::LanguageSelect;
                }
                4 => {
                    self.lang_return_mode = ScreenMode::Title;
                    self.menu_cursor = 0;
                    self.mode = ScreenMode::Options;
                }
                _ => {}
            }
        } else if input.is_pressed(BTN_CANCEL) {
            self.quit_requested = true;
        }
    }

    fn step_language_select(&mut self, input: InputState) {
        let count = BUILTIN_LANG_COUNT as u8;
        if input.is_pressed(BTN_UP) {
            self.menu_cursor = if self.menu_cursor == 0 { count - 1 } else { self.menu_cursor - 1 };
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_DOWN) {
            self.menu_cursor = (self.menu_cursor + 1) % count;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_JUMP | BTN_PAUSE | BTN_ATTACK) {
            let code = builtin_lang_code(usize::from(self.menu_cursor));
            self.rpg.lang_code = code;
            self.lang_change_requested = Some(code);
            self.save_requested = true;
            self.set_toast_ui(UiKey::ToastLangSwitched);
            self.queue_sfx(SFX_PICKUP);
            let ret = self.lang_return_mode;
            self.menu_cursor = if ret == ScreenMode::Title { 3 } else { 1 };
            self.mode = ret;
        } else if input.is_pressed(BTN_CANCEL) {
            self.queue_sfx(SFX_MENU);
            let ret = self.lang_return_mode;
            self.menu_cursor = if ret == ScreenMode::Title { 3 } else { 1 };
            self.mode = ret;
        }
    }

    fn step_options(&mut self, scenario: &Scenario<'_>, input: InputState) {
        let in_game = self.lang_return_mode == ScreenMode::Playing;
        let items: u8 = if in_game { 4 } else { 3 }; // 0=Audio, 1=Language, 2=Credits, [3=Return to Title]
        if input.is_pressed(BTN_UP) {
            self.menu_cursor = if self.menu_cursor == 0 { items - 1 } else { self.menu_cursor - 1 };
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_DOWN) {
            self.menu_cursor = (self.menu_cursor + 1) % items;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_JUMP | BTN_ATTACK)
            || (self.menu_cursor == 0 && input.is_pressed(BTN_LEFT | BTN_RIGHT))
        {
            self.queue_sfx(SFX_MENU);
            match self.menu_cursor {
                0 => self.audio_muted = !self.audio_muted,
                1 => {
                    self.menu_cursor = builtin_lang_index(self.rpg.lang_code) as u8;
                    self.mode = ScreenMode::LanguageSelect;
                }
                2 => self.mode = ScreenMode::Credits,
                3 if in_game => {
                    self.mode = ScreenMode::Title;
                    self.menu_cursor = 0;
                    self.desired_bgm = scenario.header.title_bgm;
                }
                _ => {}
            }
        } else if input.is_pressed(BTN_PAUSE) && in_game {
            self.mode = ScreenMode::Inventory;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_CANCEL) {
            self.queue_sfx(SFX_MENU);
            let ret = self.lang_return_mode;
            self.menu_cursor = if ret == ScreenMode::Title { 4 } else { 0 };
            self.mode = ret;
        }
    }

    fn step_credits(&mut self, input: InputState) {
        if input.is_pressed(BTN_CANCEL | BTN_JUMP | BTN_PAUSE | BTN_ATTACK) {
            self.queue_sfx(SFX_MENU);
            self.menu_cursor = 2;
            self.mode = ScreenMode::Options;
        }
    }

    fn step_scenario_select(&mut self, scenario: &Scenario<'_>, input: InputState) {
        if input.is_pressed(BTN_CANCEL) {
            self.mode = ScreenMode::Title;
            self.menu_cursor = 2;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_JUMP | BTN_PAUSE) {
            self.start_new_game(scenario);
            self.queue_sfx(SFX_MENU);
        }
    }

    fn step_dialogue(&mut self, scenario: &Scenario<'_>, lang: Option<LangPack<'_>>, input: InputState) {
        self.dialogue.tick_reveal();
        if input.is_pressed(BTN_JUMP | BTN_ATTACK | BTN_UP | BTN_PAUSE) {
            let (done, finish_ev) = self.dialogue.advance(scenario, lang);
            self.queue_sfx(SFX_MENU);
            if done {
                self.mode = ScreenMode::Playing;
            }
            if let Some(ev_id) = finish_ev {
                self.apply_event(scenario, ev_id);
            }
        } else if input.is_pressed(BTN_CANCEL) {
            self.mode = ScreenMode::Playing;
        }
    }

    fn step_inventory(&mut self, scenario: &Scenario<'_>, input: InputState) {
        if input.is_pressed(BTN_CANCEL) {
            self.mode = ScreenMode::Playing;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_PAUSE) {
            self.mode = ScreenMode::Automap;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_UP) {
            for step in 1..=MAX_INVENTORY_SLOTS {
                let cand = (self.menu_cursor as usize + MAX_INVENTORY_SLOTS - step) % MAX_INVENTORY_SLOTS;
                if self.rpg.inventory[cand].count > 0 {
                    self.menu_cursor = cand as u8;
                    self.queue_sfx(SFX_MENU);
                    break;
                }
            }
        } else if input.is_pressed(BTN_DOWN) {
            for step in 1..=MAX_INVENTORY_SLOTS {
                let cand = (self.menu_cursor as usize + step) % MAX_INVENTORY_SLOTS;
                if self.rpg.inventory[cand].count > 0 {
                    self.menu_cursor = cand as u8;
                    self.queue_sfx(SFX_MENU);
                    break;
                }
            }
        } else if input.is_pressed(BTN_JUMP | BTN_ATTACK) {
            if self.rpg.use_item(scenario, self.menu_cursor as usize) {
                self.queue_sfx(SFX_PICKUP);
                self.set_toast_ui(UiKey::ToastItemUsed);
            }
        }
    }

    fn step_automap(&mut self, input: InputState) {
        if input.is_pressed(BTN_CANCEL) {
            self.mode = ScreenMode::Playing;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_PAUSE) {
            // Cycle Automap -> in-game Options (for live language/sound switching) -> Inventory!
            self.lang_return_mode = ScreenMode::Playing;
            self.menu_cursor = 0;
            self.mode = ScreenMode::Options;
            self.queue_sfx(SFX_MENU);
        }
    }

    fn step_ability_banner(&mut self, scenario: &Scenario<'_>, input: InputState) {
        if input.is_pressed(BTN_JUMP | BTN_PAUSE | BTN_CANCEL) {
            self.mode = ScreenMode::Playing;
            self.refresh_bgm(scenario);
            self.queue_sfx(SFX_MENU);
        }
    }

    fn step_gameover(&mut self, scenario: &Scenario<'_>, input: InputState) {
        if input.is_pressed(BTN_JUMP | BTN_PAUSE) {
            self.rpg.heal_full();
            self.player.dead = false;
            self.enter_room(
                scenario,
                self.rpg.checkpoint_room,
                self.rpg.checkpoint_x,
                self.rpg.checkpoint_y,
            );
            self.mode = ScreenMode::Playing;
            self.queue_sfx(SFX_MENU);
        } else if input.is_pressed(BTN_CANCEL) {
            self.mode = ScreenMode::Title;
            self.menu_cursor = 0;
        }
    }

    fn step_clear(&mut self, scenario: &Scenario<'_>, input: InputState) {
        self.desired_bgm = scenario.header.victory_bgm;
        if input.is_pressed(BTN_JUMP | BTN_PAUSE | BTN_CANCEL) {
            self.mode = ScreenMode::Title;
            self.menu_cursor = 0;
            self.desired_bgm = scenario.header.title_bgm;
            self.queue_sfx(SFX_MENU);
        }
    }

    fn step_playing(&mut self, scenario: &Scenario<'_>, input: InputState) {
        self.rpg.play_ticks = self.rpg.play_ticks.wrapping_add(1);

        if input.is_pressed(BTN_PAUSE) {
            self.mode = ScreenMode::Inventory;
            self.menu_cursor = self
                .rpg
                .inventory
                .iter()
                .position(|s| s.count > 0)
                .unwrap_or(0) as u8;
            self.queue_sfx(SFX_MENU);
            return;
        }
        if input.is_pressed(BTN_ITEM) && self.rpg.quick_use_potion(scenario) {
            self.queue_sfx(SFX_PICKUP);
            self.set_toast_ui(UiKey::ToastPotion);
        }

        if self.combat.hitstop_timer > 0 {
            self.combat.hitstop_timer -= 1;
            return;
        }

        if self.rpg.mp < self.rpg.max_mp && self.tick_count % 180 == 0 {
            self.rpg.mp += 1;
        }

        let pev = self.player.step(input, &self.map, self.rpg.abilities, &mut self.rpg.mp);
        if pev.jumped {
            self.queue_sfx(SFX_JUMP);
            self.combat.spawn_burst(&mut self.rng, self.player.x + 5 * SUB, self.player.y + PLAYER_H, 0xCE59, 4);
        }
        if pev.double_jumped {
            self.queue_sfx(SFX_DOUBLE_JUMP);
            self.combat.spawn_burst(&mut self.rng, self.player.x + 5 * SUB, self.player.y + PLAYER_H, 0x5FBF, 7);
        }
        if pev.dashed {
            self.queue_sfx(SFX_DASH);
            self.combat.spawn_burst(&mut self.rng, self.player.x + 5 * SUB, self.player.y + 8 * SUB, 0x67E8, 6);
        }
        if pev.melee_swing {
            self.queue_sfx(SFX_SLASH);
        }
        if pev.cast_flame {
            self.queue_sfx(SFX_FLAME);
            let fx = self.player.x + if self.player.facing == Facing::Right { PLAYER_W } else { 0 };
            let fy = self.player.y + 7 * SUB;
            self.combat.spawn_projectile(
                ProjectileKind::PlayerFlame,
                true,
                fx,
                fy,
                self.player.facing.sign() * 58,
                0,
                self.rpg.total_atk() + 2,
                DamageKind::Fire,
                55,
            );
        }

        if let Some(ahb) = self.player.attack_hitbox() {
            let (broken, bx, by) = self.map.break_tiles(ahb, false);
            if broken > 0 {
                self.queue_sfx(SFX_DOOR);
                self.combat.trigger_hitstop(3, 4);
                self.combat.spawn_burst(&mut self.rng, bx, by, 0xCE59, 8);
                self.set_toast_ui(UiKey::ToastWallBroken);
            }
            let atk = self.rpg.total_atk();
            let px = self.player.x;
            let hit_id = self.player.attack_hit_id;
            self.apply_player_hits(scenario, ahb, atk, DamageKind::Physical, px, Some(hit_id));
        }

        let burned = self.combat.step(&mut self.map, &mut self.rng);
        if burned > 0 {
            self.queue_sfx(SFX_DOOR);
            self.combat.trigger_hitstop(3, 5);
            self.set_toast_ui(UiKey::ToastBramblesBurned);
            self.rpg.mark_gate_open(self.map.room_id);
        }
        for i in 0..self.combat.projectiles.len() {
            let pr = self.combat.projectiles[i];
            if !pr.active {
                continue;
            }
            if pr.from_player {
                let hit = self.apply_player_hits(
                    scenario,
                    pr.hitbox(),
                    pr.damage,
                    pr.damage_kind,
                    pr.x,
                    None,
                );
                if hit {
                    self.combat.projectiles[i].active = false;
                }
            } else if !self.player.is_invulnerable() && pr.hitbox().overlaps(self.player.hurtbox()) {
                self.combat.projectiles[i].active = false;
                self.hurt_player(pr.damage, pr.x);
            }
        }

        for i in 0..self.entities.enemies.len() {
            if !self.entities.enemies[i].active {
                continue;
            }
            self.entities.enemies[i].step(&self.player, &self.map, &mut self.combat, &mut self.rng);
            if !self.player.is_invulnerable()
                && self.entities.enemies[i].hitbox().overlaps(self.player.hurtbox())
            {
                let atk = self.entities.enemies[i].atk;
                let ex = self.entities.enemies[i].x;
                self.hurt_player(atk, ex);
            }
        }

        if !self.player.is_invulnerable()
            && self.map.overlaps_kind(self.player.hurtbox(), TileKind::HazardSpikes)
        {
            self.hurt_player(6, self.player.x);
        }

        let interacted = self.handle_interactions(scenario, input);
        let trans_input = if interacted {
            InputState {
                held: input.held,
                pressed: input.pressed & !BTN_UP,
            }
        } else {
            input
        };
        self.check_transitions(scenario, trans_input);
        self.update_camera(false);
    }

    fn apply_player_hits(
        &mut self,
        scenario: &Scenario<'_>,
        hitbox: RectSub,
        atk: u16,
        kind: DamageKind,
        from_x: i32,
        hit_id: Option<u16>,
    ) -> bool {
        let mut any_hit = false;
        let mut boss_event_to_run: Option<(u16, u8, u16)> = None;

        for e in &mut self.entities.enemies {
            if !e.active || !hitbox.overlaps(e.hitbox()) {
                continue;
            }
            let (dmg, killed) = e.take_damage(atk, kind, from_x, hit_id);
            if dmg == 0 {
                continue;
            }
            any_hit = true;
            self.combat.trigger_hitstop(3, if killed { 6 } else { 3 });
            self.combat.spawn_burst(
                &mut self.rng,
                e.x + 7 * SUB,
                e.y + 7 * SUB,
                if kind == DamageKind::Fire { 0xFD20 } else { 0xFFFF },
                if killed { 10 } else { 5 },
            );
            if killed {
                self.rpg.enemies_defeated = self.rpg.enemies_defeated.saturating_add(1);
                self.rpg.mp = self.rpg.mp.saturating_add(2).min(self.rpg.max_mp);
                if e.kind.is_boss() {
                    // Dramatic multi-wave boss defeat burst & screen shake!
                    self.combat.trigger_hitstop(12, 24);
                    self.combat.spawn_burst(&mut self.rng, e.x + 12 * SUB, e.y + 8 * SUB, 0xFFE8, 12);
                    self.combat.spawn_burst(&mut self.rng, e.x + 4 * SUB, e.y + 18 * SUB, 0xFD20, 10);
                    self.combat.spawn_burst(&mut self.rng, e.x + 20 * SUB, e.y + 16 * SUB, 0xE7FF, 10);
                    boss_event_to_run = Some((e.boss_defeat_flag, e.boss_reward_ability, e.boss_reward_event));
                }
            }
        }

        if any_hit {
            self.queue_sfx(SFX_HIT);
        }

        if let Some((flag, reward_ab, reward_ev)) = boss_event_to_run {
            if flag != NONE_U16 {
                self.rpg.set_flag(flag);
            }
            let showed_ability = reward_ab != 0 && self.rpg.grant_ability(reward_ab);
            if showed_ability {
                self.banner_ability = reward_ab;
                self.mode = ScreenMode::AbilityBanner;
                self.queue_sfx(SFX_ABILITY);
            } else {
                // Final / non-ability boss defeat celebration banner + Boss Defeated FM fanfare (Track 12)!
                self.banner_ability = 0;
                self.mode = ScreenMode::AbilityBanner;
                self.desired_bgm = 11;
                self.queue_sfx(SFX_CLEAR);
                self.save_requested = true;
            }
            if reward_ev != NONE_U16 {
                self.apply_event(scenario, reward_ev);
            }
            if showed_ability {
                self.refresh_bgm(scenario);
            }
        }
        any_hit
    }

    fn hurt_player(&mut self, enemy_atk: u16, source_x: i32) {
        let dmg = enemy_atk.saturating_sub(self.rpg.total_def()).max(1);
        self.rpg.hp = self.rpg.hp.saturating_sub(dmg);
        let dir = if self.player.x >= source_x { 1 } else { -1 };
        self.player.apply_damage(dir);
        self.combat.trigger_hitstop(4, 7);
        self.combat.spawn_burst(&mut self.rng, self.player.x + 5 * SUB, self.player.y + 8 * SUB, 0xFA00, 8);
        self.queue_sfx(SFX_HURT);
        if self.rpg.hp == 0 {
            self.player.dead = true;
            self.mode = ScreenMode::GameOver;
            self.desired_bgm = 13;
        }
    }

    fn handle_interactions(&mut self, scenario: &Scenario<'_>, input: InputState) -> bool {
        self.near_prompt = None;
        let phb = self.player.hurtbox();
        let interact = input.is_pressed(BTN_UP);
        let mut consumed_up = false;

        for idx in 0..self.entities.npcs.len() {
            let npc = self.entities.npcs[idx];
            if !npc.active {
                continue;
            }
            if phb.overlaps(npc.hitbox()) {
                self.entities.npcs[idx].facing = if self.player.x < npc.x {
                    Facing::Left
                } else {
                    Facing::Right
                };
                self.near_prompt = Some((npc.x / SUB + 8, npc.y / SUB, UiKey::PromptTalk));
                if interact && npc.dialogue_id != NONE_U16 {
                    if self.dialogue.start(scenario, &self.rpg, npc.dialogue_id) {
                        self.mode = ScreenMode::Dialogue;
                        self.queue_sfx(SFX_MENU);
                        consumed_up = true;
                    }
                }
                return consumed_up;
            }
        }

        let mut triggered_event: Option<u16> = None;
        for idx in 0..self.entities.objects.len() {
            let obj = self.entities.objects[idx];
            if !obj.active || !phb.overlaps(obj.hitbox()) {
                continue;
            }
            match obj.kind {
                InteractKind::Chest if !obj.opened => {
                    self.near_prompt = Some((obj.x / SUB + 8, obj.y / SUB, UiKey::PromptOpen));
                    if interact {
                        consumed_up = true;
                        self.entities.objects[idx].opened = true;
                        self.rpg.mark_pickup_collected(obj.persistent_id);
                        self.rpg.give_item(scenario, obj.subtype);
                        self.queue_sfx(SFX_PICKUP);
                        if let Some(item) = scenario.item(obj.subtype) {
                            self.set_toast_scen(item.name_str);
                        }
                        if obj.param0 != NONE_U16 {
                            triggered_event = Some(obj.param0);
                        }
                    }
                }
                InteractKind::AbilityShrine if !obj.opened => {
                    self.near_prompt = Some((obj.x / SUB + 8, obj.y / SUB, UiKey::PromptClaim));
                    if interact {
                        consumed_up = true;
                        self.entities.objects[idx].opened = true;
                        self.rpg.grant_ability(obj.subtype);
                        self.banner_ability = obj.subtype;
                        self.mode = ScreenMode::AbilityBanner;
                        self.queue_sfx(SFX_ABILITY);
                        self.save_requested = true;
                        if obj.param0 != NONE_U16 {
                            triggered_event = Some(obj.param0);
                        }
                    }
                }
                InteractKind::Checkpoint => {
                    self.near_prompt = Some((obj.x / SUB + 8, obj.y / SUB, UiKey::PromptRest));
                    if interact {
                        consumed_up = true;
                        self.rpg.heal_full();
                        self.rpg.checkpoint_room = self.map.room_id;
                        self.rpg.checkpoint_x = (obj.x / SUB) as u16;
                        self.rpg.checkpoint_y = (obj.y / SUB) as u16;
                        self.save_requested = true;
                        self.has_save_loaded = true;
                        self.queue_sfx(SFX_PICKUP);
                        self.set_toast_ui(UiKey::ToastSaved);
                    }
                }
                InteractKind::Lever if !obj.opened => {
                    self.near_prompt = Some((obj.x / SUB + 8, obj.y / SUB, UiKey::PromptPull));
                    if interact {
                        consumed_up = true;
                        self.entities.objects[idx].opened = true;
                        self.rpg.mark_gate_open(obj.persistent_id);
                        self.map.open_all_locked_doors();
                        self.queue_sfx(SFX_DOOR);
                        self.set_toast_ui(UiKey::ToastShortcut);
                        if obj.param0 != NONE_U16 {
                            triggered_event = Some(obj.param0);
                        }
                    }
                }
                InteractKind::EventTrigger => {
                    if obj.param0 != NONE_U16 {
                        triggered_event = Some(obj.param0);
                    }
                }
                _ => {}
            }
        }

        if let Some(ev_id) = triggered_event {
            self.apply_event(scenario, ev_id);
        }
        consumed_up
    }

    fn apply_event(&mut self, scenario: &Scenario<'_>, event_id: u16) {
        let out = execute_event_chain(scenario, &mut self.rpg, self.map.room_id, event_id);
        if let Some(_gid) = out.unlocked_gate {
            self.map.open_all_locked_doors();
            self.queue_sfx(SFX_DOOR);
            self.set_toast_ui(UiKey::ToastGateUnlocked);
        }
        if out.healed {
            self.queue_sfx(SFX_PICKUP);
            self.set_toast_ui(UiKey::ToastRestored);
        }
        if let Some(ab) = out.granted_ability {
            self.banner_ability = ab;
            self.mode = ScreenMode::AbilityBanner;
            self.queue_sfx(SFX_ABILITY);
        }
        if let Some(item_id) = out.granted_item {
            self.queue_sfx(SFX_PICKUP);
            if let Some(item) = scenario.item(item_id) {
                self.set_toast_scen(item.name_str);
            }
        }
        if let Some(sfx) = out.play_sfx {
            self.queue_sfx(sfx);
        }
        if let Some((ek_raw, sx, sy)) = out.spawn_enemy {
            if let Some(ek) = EnemyKind::from_u8(ek_raw) {
                for slot in &mut self.entities.enemies {
                    if !slot.active {
                        *slot = Enemy::spawn(ek, sx, sy);
                        break;
                    }
                }
            }
        }
        if let Some((to_room, dx, dy)) = out.warp {
            self.enter_room(scenario, to_room, dx, dy);
        }
        if let Some(dlg_id) = out.start_dialogue {
            if self.dialogue.start(scenario, &self.rpg, dlg_id) {
                self.mode = ScreenMode::Dialogue;
            }
        }
        if out.cleared_scenario {
            self.mode = ScreenMode::ScenarioClear;
            self.desired_bgm = scenario.header.victory_bgm;
            self.queue_sfx(SFX_CLEAR);
            self.save_requested = true;
        }
    }

    fn check_transitions(&mut self, scenario: &Scenario<'_>, input: InputState) {
        let px = self.player.x / SUB;
        let py = self.player.y / SUB;
        let rw = (self.map.width * 16) as i32;
        let rh = (self.map.height * 16) as i32;

        for i in 0..scenario.transition_count() {
            let Some(tr) = scenario.transition(i) else {
                continue;
            };
            if tr.from_room != self.map.room_id {
                continue;
            }
            let gate_ok = tr.gate_id == NONE_U8 || self.rpg.is_gate_open(tr.gate_id);
            let flag_ok = tr.req_flag == NONE_U16 || self.rpg.has_flag(tr.req_flag);
            let ab_ok = (self.rpg.abilities & tr.req_ability) == tr.req_ability;

            let triggered = match tr.edge {
                0 => px <= 4 && (py - i32::from(tr.src_y)).abs() <= 40,
                1 => px >= rw - 14 && (py - i32::from(tr.src_y)).abs() <= 40,
                2 => py <= 4 && (px - i32::from(tr.src_x)).abs() <= 48,
                3 => py >= rh - 18 && (px - i32::from(tr.src_x)).abs() <= 48,
                4 => {
                    let open = gate_ok && flag_ok && ab_ok;
                    let has_visible_seal = !open
                        && self.map.overlaps_kind(
                            RectSub::new(
                                (i32::from(tr.src_x) - 12) * SUB,
                                (i32::from(tr.src_y) - 16) * SUB,
                                40 * SUB,
                                32 * SUB,
                            ),
                            TileKind::LockedDoor,
                        );
                    let near = (px - i32::from(tr.src_x)).abs() <= 16
                        && (py - i32::from(tr.src_y)).abs() <= 18;
                    if near && self.near_prompt.is_none() && (open || has_visible_seal) {
                        self.near_prompt = Some((
                            i32::from(tr.src_x) + 8,
                            i32::from(tr.src_y),
                            if open {
                                UiKey::PromptEnter
                            } else {
                                UiKey::PromptSealed
                            },
                        ));
                    }
                    near && (open || has_visible_seal) && input.is_pressed(BTN_UP)
                }
                _ => false,
            };

            if triggered {
                if gate_ok && flag_ok && ab_ok {
                    self.enter_room(scenario, tr.to_room, tr.dst_x, tr.dst_y);
                    return;
                } else if tr.edge == 4 || (tr.edge == 3 && self.toast_timer == 0) {
                    self.set_toast_ui(UiKey::ToastSealed);
                    self.queue_sfx(SFX_MENU);
                }
            }
        }

        let max_x = (rw - 11).max(0) * SUB;
        let max_y = (rh - 16).max(0) * SUB;
        if self.player.x < 0 {
            self.player.x = 0;
            self.player.vx = 0;
        } else if self.player.x > max_x {
            self.player.x = max_x;
            self.player.vx = 0;
        }
        if self.player.y < 0 {
            self.player.y = 0;
            self.player.vy = 0;
        } else if self.player.y > max_y {
            self.player.y = max_y;
            self.player.vy = 0;
            // Never leave the player floating unjumpable at a room's bottom edge
            // (covers water channels, sealed pits, and any custom scenario edge).
            self.player.on_ground = true;
        }
    }

    fn update_camera(&mut self, snap: bool) {
        let room_w = (self.map.width * 16) as i32;
        let room_h = (self.map.height * 16) as i32;
        let max_cx = (room_w - VIEW_W as i32).max(0);
        let p_cx = self.player.x / SUB + PLAYER_W / (2 * SUB);
        let p_cy = self.player.y / SUB + PLAYER_H / (2 * SUB);

        // Horizontal target: boss arena framing OR player lookahead with deadzone
        let raw_tx = if let Some(boss) = self.entities.active_boss() {
            let b_cx = boss.x / SUB + 13;
            let focus_x = (p_cx * 3 + b_cx * 2) / 5;
            let desired = focus_x - VIEW_W as i32 / 2;
            // Ensure player always stays comfortably inside screen margins
            desired.clamp(p_cx - (VIEW_W as i32 - 44), p_cx - 44)
        } else {
            let look = self.player.facing.sign() * 20;
            let desired = p_cx + look - VIEW_W as i32 / 2;
            if snap || (desired - self.cam_x).abs() > 18 {
                desired
            } else {
                self.cam_x
            }
        };
        let target_x = raw_tx.clamp(0, max_cx);

        // Vertical target:
        // - Rooms shorter than PLAY_H anchor cleanly to the bottom (sky/parallax fills above).
        // - Vertical rooms use grounded anchor + deadzone to prevent jarring jump camera bounce!
        let target_y = if room_h <= PLAY_H as i32 {
            room_h - PLAY_H as i32
        } else {
            let max_cy = room_h - PLAY_H as i32;
            if snap {
                self.cam_y_anchor = (p_cy - (PLAY_H as i32 * 56) / 100).clamp(0, max_cy);
                self.cam_y_anchor
            } else if let Some(boss) = self.entities.active_boss() {
                let b_cy = boss.y / SUB + 14;
                let focus_y = (p_cy + b_cy) / 2;
                let desired = (focus_y - PLAY_H as i32 / 2).clamp(0, max_cy);
                self.cam_y_anchor = desired;
                desired
            } else {
                if self.player.on_ground {
                    // Gently bias camera upward when grounded so high platforms & threats stay visible
                    let grounded_target = (p_cy - (PLAY_H as i32 * 58) / 100).clamp(0, max_cy);
                    if (grounded_target - self.cam_y_anchor).abs() > 16 {
                        self.cam_y_anchor = grounded_target;
                    }
                } else {
                    // Airborne: only shift vertical camera if player leaves generous deadzone
                    let top_edge = self.cam_y + 52;
                    let bot_edge = self.cam_y + PLAY_H as i32 - 64;
                    if p_cy < top_edge {
                        self.cam_y_anchor = (p_cy - 52).clamp(0, max_cy);
                    } else if p_cy > bot_edge {
                        self.cam_y_anchor = (p_cy - (PLAY_H as i32 - 64)).clamp(0, max_cy);
                    }
                }
                self.cam_y_anchor.clamp(0, max_cy)
            }
        };

        if snap {
            self.cam_x = target_x;
            self.cam_y = target_y;
        } else {
            self.cam_x += (target_x - self.cam_x) / 4;
            self.cam_y += (target_y - self.cam_y) / 5;
            if (target_x - self.cam_x).abs() <= 2 {
                self.cam_x = target_x;
            }
            if (target_y - self.cam_y).abs() <= 2 {
                self.cam_y = target_y;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ValidationError;
    use crate::i18n::{LangError, LangPack};
    use crate::types::crc32;

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn parser_rejects_short_bad_magic_and_corrupt_crc() {
        assert_eq!(Scenario::parse(&[0u8; 16]).err(), Some(ValidationError::TooShort));
        let mut bad = [0u8; format::HEADER_BYTES];
        assert_eq!(Scenario::parse(&bad).err(), Some(ValidationError::BadMagic));
        bad[0..4].copy_from_slice(b"LSC1");
        bad[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            Scenario::parse(&bad).err(),
            Some(ValidationError::UnsupportedFormatVersion)
        );
    }

    #[test]
    fn lang_pack_rejects_corrupt_headers() {
        assert_eq!(LangPack::parse(&[0u8; 12]).err(), Some(LangError::TooShort));
        let mut bad = [0u8; i18n::LSL_HEADER_BYTES];
        assert_eq!(LangPack::parse(&bad).err(), Some(LangError::BadMagic));
        bad[0..4].copy_from_slice(b"LSL1");
        bad[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            LangPack::parse(&bad).err(),
            Some(LangError::UnsupportedFormatVersion)
        );
    }

    #[test]
    fn utf8_wrap_and_kinsoku_respect_boundaries() {
        let (lines, n) = font::wrap_text::<4>(None, "HELLO WORLD FROM PICOCALC", 66);
        assert!(n >= 2);
        assert_eq!(lines[0], "HELLO WORLD");
        assert!(font::is_kinsoku_no_start('。'));
        assert!(font::is_kinsoku_no_start('、'));
        assert_eq!(font::take_chars("日本語テスト", 3), "日本語");
    }
}
