//! Native 320x320 RGB565 scanline renderer with full UTF-8 multilingual 8x16/16x16 UI
//! (LS-6, LS-I18N, LS-FINAL-1, LS-FINAL-4).
//!
//! Composites one scanline at a time directly into a caller-provided 640-byte
//! RGB565 LE buffer (matching LittleDOʳS Display 1.0 `MAX_TRANSFER = 640`).
//! Zero full-screen framebuffer allocation in RAM (`PSRAM = 0 B`, `alloc = 0 B`).

use crate::combat::ProjectileKind;
use crate::entity::{EnemyKind, InteractKind};
use crate::font::{
    ICON_BOOTS, ICON_FEATHER, ICON_FLAME, ICON_HEART, ICON_MP, ICON_POTION, ICON_SWORD,
    draw_icon_line, draw_text_line, draw_utf8_line, format_u16, glyph_5x7, measure_text_px,
    take_chars, wrap_text,
};
use crate::format::{AreaDef, NONE_U8, NONE_U16, Scenario, TileKind};
use crate::i18n::{
    BUILTIN_LANG_COUNT, LangPack, UiKey, builtin_lang_index, builtin_lang_native_name, tr_scen,
    tr_ui,
};
use crate::player::PlayerAnim;
use crate::types::{
    ABILITY_BOOTS, ABILITY_FEATHER, ABILITY_FLAME, ABILITY_SWORD, Facing, HUD_H,
    MAX_INVENTORY_SLOTS, MAX_ROOM_H, PLAY_H, SUB, ScreenMode, TILE_SIZE, VIEW_H, VIEW_W,
};
use crate::Engine;

/// Sprite atlas indices (each 16x16 4bpp in SEC_SPRITES).
pub const SPR_PLAYER_IDLE: u16 = 0;
pub const SPR_PLAYER_RUN0: u16 = 1;
pub const SPR_PLAYER_RUN1: u16 = 2;
pub const SPR_PLAYER_JUMP: u16 = 3;
pub const SPR_PLAYER_FALL: u16 = 4;
pub const SPR_PLAYER_CROUCH: u16 = 5;
pub const SPR_PLAYER_ATTACK: u16 = 6;
pub const SPR_PLAYER_CAST: u16 = 7;
pub const SPR_PLAYER_HURT: u16 = 8;
pub const SPR_SLASH_ARC: u16 = 9;
pub const SPR_FLAME_BOLT: u16 = 10;
pub const SPR_SLIME_0: u16 = 11;
pub const SPR_SLIME_1: u16 = 12;
pub const SPR_BAT_0: u16 = 13;
pub const SPR_BAT_1: u16 = 14;
pub const SPR_GOLEM_0: u16 = 15;
pub const SPR_GOLEM_1: u16 = 16;
pub const SPR_WISP_0: u16 = 17;
pub const SPR_WISP_1: u16 = 18;
pub const SPR_SENTINEL_0: u16 = 19;
pub const SPR_SENTINEL_1: u16 = 20;
pub const SPR_WARDEN_TL: u16 = 21;
pub const SPR_AEGIS_TL: u16 = 25;
pub const SPR_NPC_ELDER: u16 = 29;
pub const SPR_NPC_SMITH: u16 = 30;
pub const SPR_NPC_HERB: u16 = 31;
pub const SPR_NPC_SAGE: u16 = 32;
pub const SPR_CHEST_CLOSED: u16 = 33;
pub const SPR_CHEST_OPEN: u16 = 34;
pub const SPR_SHRINE_ACTIVE: u16 = 35;
pub const SPR_SHRINE_USED: u16 = 36;
pub const SPR_CHECKPOINT: u16 = 37;
pub const SPR_LEVER_OFF: u16 = 38;
pub const SPR_LEVER_ON: u16 = 39;
pub const SPR_ORB: u16 = 40;
pub const SPR_THORN: u16 = 41;
pub const SPR_SHOCKWAVE: u16 = 42;
pub const SPR_ITEM_POTION: u16 = 43;
pub const SPR_ITEM_RELIC: u16 = 44;
/// Extended LS-ART composite sprites (`45..82`, gracefully skipped on legacy 45-sprite LSC1).
pub const SPR_PLAYER_HEAD_BASE: u16 = 45;
pub const SPR_SLASH_ARC_1: u16 = 54;
pub const SPR_FLAME_BOLT_1: u16 = 55;
pub const SPR_NPC_HEAD_BASE: u16 = 56;
pub const SPR_GOLEM_HEAD_0: u16 = 60;
pub const SPR_SENTINEL_HEAD_0: u16 = 62;
pub const SPR_WARDEN_48_BASE: u16 = 64;
pub const SPR_AEGIS_48_BASE: u16 = 73;

/// Palette slot assignments inside SEC_PALETTES.
pub const PAL_PLAYER: u8 = 5;
pub const PAL_ENEMY: u8 = 6;
pub const PAL_BOSS: u8 = 7;
pub const PAL_NPC: u8 = 8;
pub const PAL_FX: u8 = 9;

// Classic 16-bit dark fantasy UI RGB565 colors
const COL_UI_BG: u16 = 0x1084;
const COL_UI_BG2: u16 = 0x18E6;
const COL_UI_BORDER: u16 = 0xDE90;
const COL_UI_BORDER_DIM: u16 = 0x6B4D;
const COL_TEXT: u16 = 0xF7BE;
const COL_TEXT_GOLD: u16 = 0xFEA0;
const COL_TEXT_DIM: u16 = 0x9CD3;
const COL_HP_FILL: u16 = 0xE186;
const COL_HP_HI: u16 = 0xFAAB;
const COL_HP_EMPTY: u16 = 0x3862;
const COL_MP_FILL: u16 = 0x24DF;
const COL_MP_HI: u16 = 0x765F;
const COL_MP_EMPTY: u16 = 0x10E5;
const COL_SHADOW: u16 = 0x0842;

#[inline]
fn rgb565_lerp(a: u16, b: u16, num: i32, den: i32) -> u16 {
    let t = num.clamp(0, den);
    let r0 = ((a >> 11) & 31) as i32;
    let g0 = ((a >> 5) & 63) as i32;
    let b0 = (a & 31) as i32;
    let r1 = ((b >> 11) & 31) as i32;
    let g1 = ((b >> 5) & 63) as i32;
    let b1 = (b & 31) as i32;
    let r = (r0 + (r1 - r0) * t / den) as u16;
    let g = (g0 + (g1 - g0) * t / den) as u16;
    let bl = (b0 + (b1 - b0) * t / den) as u16;
    (r << 11) | (g << 5) | bl
}

#[inline]
fn fill_rect_line(line: &mut [u16; VIEW_W], row_y: i32, x: i32, y: i32, w: i32, h: i32, col: u16) {
    if row_y < y || row_y >= y + h {
        return;
    }
    let x0 = x.max(0) as usize;
    let x1 = (x + w).min(VIEW_W as i32) as usize;
    if x0 < x1 {
        line[x0..x1].fill(col);
    }
}

/// The mark of Siska Tech Lab., 50 x 50: rectangles as x, y, width, height.
const MARK: [[u8; 4]; 16] = [
    [7, 7, 36, 4], [7, 39, 36, 4], [7, 11, 4, 28], [39, 11, 4, 28],
    [14, 0, 4, 7], [14, 43, 4, 7], [0, 14, 7, 4], [43, 14, 7, 4],
    [23, 0, 4, 7], [23, 43, 4, 7], [0, 23, 7, 4], [43, 23, 7, 4],
    [32, 0, 4, 7], [32, 43, 4, 7], [0, 32, 7, 4], [43, 32, 7, 4],
];

/// Draw a classic gold-trimmed dark-fantasy RPG window with corner filigree gems on scanline `row_y`.
fn draw_window_line(line: &mut [u16; VIEW_W], row_y: i32, x: i32, y: i32, w: i32, h: i32) {
    if row_y < y || row_y >= y + h {
        return;
    }
    let dy = row_y - y;
    let x0 = x.max(0) as usize;
    let x1 = (x + w).min(VIEW_W as i32) as usize;
    if x0 >= x1 {
        return;
    }
    if dy == 0 || dy == h - 1 {
        line[x0..x1].fill(COL_UI_BORDER);
        if x1 - x0 >= 6 {
            line[x0 + 1] = 0xFFE8;
            line[x1 - 2] = 0xFFE8;
        }
    } else if dy == 1 || dy == h - 2 {
        line[x0..x1].fill(COL_UI_BORDER_DIM);
        line[x0] = COL_UI_BORDER;
        line[x1 - 1] = COL_UI_BORDER;
        if x1 - x0 >= 6 {
            line[x0 + 1] = 0xFFE8;
            line[x1 - 2] = 0xFFE8;
            line[x0 + 2] = COL_UI_BORDER;
            line[x1 - 3] = COL_UI_BORDER;
        }
    } else {
        let bg = if (dy & 1) == 0 { COL_UI_BG } else { COL_UI_BG2 };
        line[x0..x1].fill(bg);
        line[x0] = COL_UI_BORDER;
        line[x1 - 1] = COL_UI_BORDER;
        if x0 + 1 < x1 - 1 {
            line[x0 + 1] = COL_UI_BORDER_DIM;
            line[x1 - 2] = COL_UI_BORDER_DIM;
        }
        if (dy == 2 || dy == h - 3) && x1 - x0 >= 8 {
            line[x0 + 2] = COL_UI_BORDER;
            line[x1 - 3] = COL_UI_BORDER;
        }
    }
}

/// Draw shaded double-height medieval gold title text (`14px` tall, 3-tone vertical gold gradient).
/// Directly reads `glyph_5x7` row bits inline (zero per-char UTF-8/wrapper overhead on ARMv6-M).
fn draw_gold_title_line(line: &mut [u16; VIEW_W], row_y: i32, x0: i32, y0: i32, text: &str) {
    let dy = row_y - y0;
    if !(0..15).contains(&dy) {
        return;
    }
    let col = match dy {
        0..=3 => 0xFFF2,  // bright specular gold highlight
        4..=8 => 0xFEA0,  // royal gold mid
        9..=11 => 0xD4E4, // warm antique gold
        _ => 0x9B22,      // deep bronze bottom edge
    };
    let src_row = (dy >> 1) as usize;
    let sh_row = ((dy - 1) >> 1) as usize;
    let draw_sh = dy >= 1 && dy < 15;
    let draw_fg = dy < 14;
    let mut cx = x0 as usize;
    for b in text.bytes() {
        if b != b' ' {
            let g = glyph_5x7(b);
            if draw_sh {
                let bits = g[sh_row];
                for bit in 0..5usize {
                    if (bits & (0x10 >> bit)) != 0 {
                        let px = cx + bit + 2;
                        if px < VIEW_W {
                            line[px] = COL_SHADOW;
                        }
                    }
                }
            }
            if draw_fg {
                let bits = g[src_row];
                for bit in 0..5usize {
                    if (bits & (0x10 >> bit)) != 0 {
                        let px = cx + bit;
                        if px + 1 < VIEW_W {
                            line[px] = col;
                            line[px + 1] = col;
                        }
                    }
                }
            }
        }
        cx += 10;
    }
}

#[derive(Clone, Copy)]
struct DrawSprite {
    x: i16,
    y: i16,
    sprite_id: u16,
    pal_id: u8,
    flip_x: bool,
    flash: u8,
}

impl DrawSprite {
    const EMPTY: Self = Self {
        x: 0,
        y: 0,
        sprite_id: 0,
        pal_id: 0,
        flip_x: false,
        flash: 0,
    };
}

/// Snapshot of render state captured once per 30 FPS frame for tear-free scanline streaming.
pub struct RenderScene {
    palettes: [[u16; 16]; 12],
    palette_count: usize,
    sprites: [DrawSprite; 64],
    sprite_count: usize,
    sprite_min_y: i16,
    sprite_max_y: i16,
    particle_min_y: i16,
    particle_max_y: i16,
    portals: [(i16, i16); 4],
    portal_count: usize,
    row_nonempty: [bool; MAX_ROOM_H],
    sky_lut: [u16; PLAY_H],
    sky_lut_area: u8,
    boss_glow: u16,
    cam_x: i32,
    cam_y: i32,
    area: AreaDef,
    frame_tick: u32,
}

impl RenderScene {
    pub const fn new() -> Self {
        Self {
            palettes: [[0; 16]; 12],
            palette_count: 0,
            sprites: [DrawSprite::EMPTY; 64],
            sprite_count: 0,
            sprite_min_y: PLAY_H as i16,
            sprite_max_y: 0,
            particle_min_y: PLAY_H as i16,
            particle_max_y: 0,
            portals: [(0, 0); 4],
            portal_count: 0,
            row_nonempty: [false; MAX_ROOM_H],
            sky_lut: [0x1086; PLAY_H],
            sky_lut_area: 0xFF,
            boss_glow: 0xFEA0,
            cam_x: 0,
            cam_y: 0,
            area: AreaDef {
                id: 0,
                palette_id: 0,
                bgm_id: 0,
                parallax_style: 0,
                name_str: 0,
                sky_top: 0x1086,
                sky_bottom: 0x41C8,
                hill_far: 0x2126,
                hill_near: 0x10A4,
                accent_color: 0xFEA0,
            },
            frame_tick: 0,
        }
    }

    fn push_sprite(&mut self, sp: DrawSprite) {
        // Off-screen sprite culling against the native playfield viewport
        if sp.x <= -16 || sp.x >= VIEW_W as i16 || sp.y <= -16 || sp.y >= PLAY_H as i16 {
            return;
        }
        if self.sprite_count < self.sprites.len() {
            if sp.y < self.sprite_min_y {
                self.sprite_min_y = sp.y;
            }
            if sp.y + 16 > self.sprite_max_y {
                self.sprite_max_y = sp.y + 16;
            }
            self.sprites[self.sprite_count] = sp;
            self.sprite_count += 1;
        }
    }

    pub fn capture(&mut self, engine: &Engine, scenario: &Scenario<'_>) {
        self.palette_count = usize::from(scenario.palette_count()).min(12);
        for i in 0..self.palette_count {
            if let Some(p) = scenario.palette(i as u8) {
                self.palettes[i] = p;
            }
        }
        self.area = scenario.area(engine.map.area_id).unwrap_or(self.area);
        if self.sky_lut_area != self.area.id {
            self.sky_lut_area = self.area.id;
            for wy in 0..PLAY_H {
                self.sky_lut[wy] = rgb565_lerp(
                    self.area.sky_top,
                    self.area.sky_bottom,
                    wy as i32,
                    PLAY_H as i32,
                );
            }
        }
        let shake = if engine.combat.shake_timer > 0 {
            if (engine.tick_count & 1) == 0 { 2 } else { -2 }
        } else {
            0
        };
        self.cam_x = engine.cam_x + shake;
        self.cam_y = engine.cam_y;
        self.frame_tick = engine.tick_count;
        let pulse = ((engine.tick_count / 6) & 7) as i32;
        self.boss_glow = rgb565_lerp(self.area.hill_far, self.area.accent_color, pulse, 7);
        self.sprite_count = 0;
        self.sprite_min_y = PLAY_H as i16;
        self.sprite_max_y = 0;
        self.portal_count = 0;

        // Capture visible unlocked shortcut warp portals (`edge == 4`) so players clearly see
        // where every lever-opened shortcut leads!
        for ti in 0..scenario.transition_count() {
            let Some(tr) = scenario.transition(ti) else { continue };
            if tr.from_room != engine.map.room_id || tr.edge != 4 {
                continue;
            }
            let gate_ok = tr.gate_id == NONE_U8 || engine.rpg.is_gate_open(tr.gate_id);
            let flag_ok = tr.req_flag == NONE_U16 || engine.rpg.has_flag(tr.req_flag);
            let ab_ok = (engine.rpg.abilities & tr.req_ability) == tr.req_ability;
            if gate_ok && flag_ok && ab_ok && self.portal_count < self.portals.len() {
                let px = i32::from(tr.src_x) - self.cam_x;
                let py = i32::from(tr.src_y) - self.cam_y;
                if px > -22 && px < VIEW_W as i32 + 22 && py > -28 && py < PLAY_H as i32 + 28 {
                    self.portals[self.portal_count] = (px as i16, py as i16);
                    self.portal_count += 1;
                }
            }
        }

        // Precompute visible non-empty tile rows so open sky/air rows skip tile scanning completely
        let start_tx = self.cam_x.div_euclid(TILE_SIZE).max(0) as usize;
        let end_tx = (start_tx + 21).min(engine.map.width);
        let h = engine.map.height.min(MAX_ROOM_H);
        for ty in 0..h {
            let base = ty * engine.map.width;
            let mut any = false;
            for tx in start_tx..end_tx {
                if engine.map.tiles[base + tx] != 0 {
                    any = true;
                    break;
                }
            }
            self.row_nonempty[ty] = any;
        }

        // Precompute active particle vertical bounds so empty scanlines skip particle loops
        let mut pmin = PLAY_H as i16;
        let mut pmax = 0i16;
        for pt in &engine.combat.particles {
            if pt.active {
                let py = (pt.y / SUB - self.cam_y) as i16;
                let pe = py + i16::from(pt.size);
                if py < pmin { pmin = py; }
                if pe > pmax { pmax = pe; }
            }
        }
        self.particle_min_y = pmin;
        self.particle_max_y = pmax;

        for obj in &engine.entities.objects {
            if !obj.active {
                continue;
            }
            let (spr, pal) = match obj.kind {
                InteractKind::Chest => (
                    if obj.opened { SPR_CHEST_OPEN } else { SPR_CHEST_CLOSED },
                    PAL_NPC,
                ),
                InteractKind::AbilityShrine => (
                    if obj.opened { SPR_SHRINE_USED } else { SPR_SHRINE_ACTIVE },
                    PAL_FX,
                ),
                InteractKind::Checkpoint => (SPR_CHECKPOINT, PAL_FX),
                InteractKind::Lever => (
                    if obj.opened { SPR_LEVER_ON } else { SPR_LEVER_OFF },
                    PAL_NPC,
                ),
                InteractKind::EventTrigger => continue,
            };
            let bob = if obj.kind == InteractKind::AbilityShrine && !obj.opened {
                ((engine.tick_count / 12) & 1) as i16
            } else {
                0
            };
            self.push_sprite(DrawSprite {
                x: (obj.x / SUB - self.cam_x) as i16,
                y: (obj.y / SUB - self.cam_y) as i16 - bob,
                sprite_id: spr,
                pal_id: pal,
                flip_x: false,
                flash: 0,
            });
        }

        let has_tall = scenario.sprite_count() >= 64;
        let has_boss48 = scenario.sprite_count() >= 82;

        for npc in &engine.entities.npcs {
            if !npc.active {
                continue;
            }
            let nx = (npc.x / SUB - self.cam_x) as i16;
            let ny = (npc.y / SUB - self.cam_y) as i16;
            let flip = npc.facing == Facing::Left;
            if has_tall && npc.sprite_id >= SPR_NPC_ELDER && npc.sprite_id <= SPR_NPC_SAGE {
                let head = SPR_NPC_HEAD_BASE + (npc.sprite_id - SPR_NPC_ELDER);
                self.push_sprite(DrawSprite {
                    x: nx,
                    y: ny - 8,
                    sprite_id: head,
                    pal_id: PAL_NPC,
                    flip_x: flip,
                    flash: 0,
                });
            }
            self.push_sprite(DrawSprite {
                x: nx,
                y: ny,
                sprite_id: npc.sprite_id,
                pal_id: PAL_NPC,
                flip_x: flip,
                flash: 0,
            });
        }

        for e in &engine.entities.enemies {
            if !e.active {
                continue;
            }
            let flash = if e.hurt_flash > 0 {
                1
            } else if e.is_telegraphing() && (engine.tick_count & 4) != 0 {
                2
            } else {
                0
            };
            let sx = (e.x / SUB - self.cam_x) as i16;
            let sy = (e.y / SUB - self.cam_y) as i16;
            let flip = e.facing == Facing::Right;
            let anim = ((e.anim_tick / 14) & 1) as u16;
            if e.kind.is_boss() {
                if has_boss48 {
                    let base = if e.kind == EnemyKind::BrambleWarden {
                        SPR_WARDEN_48_BASE
                    } else {
                        SPR_AEGIS_48_BASE
                    };
                    // Plant 48x48 boss feet firmly on the floor (`sy + 28`) with zero floating gap
                    let bx = sx - 11;
                    let by = if e.kind == EnemyKind::BrambleWarden {
                        sy - 19
                    } else {
                        sy - 18
                    };
                    for row in 0..3u16 {
                        for col in 0..3u16 {
                            let src_col = if flip { 2 - col } else { col };
                            self.push_sprite(DrawSprite {
                                x: bx + (col as i16) * 16,
                                y: by + (row as i16) * 16,
                                sprite_id: base + row * 3 + src_col,
                                pal_id: PAL_BOSS,
                                flip_x: flip,
                                flash,
                            });
                        }
                    }
                } else {
                    let base = if e.kind == EnemyKind::BrambleWarden {
                        SPR_WARDEN_TL
                    } else {
                        SPR_AEGIS_TL
                    };
                    let (tl, tr, bl, br) = if flip {
                        (base + 1, base, base + 3, base + 2)
                    } else {
                        (base, base + 1, base + 2, base + 3)
                    };
                    let by = sy - 4;
                    let bx = sx - 3;
                    self.push_sprite(DrawSprite { x: bx, y: by, sprite_id: tl, pal_id: PAL_BOSS, flip_x: flip, flash });
                    self.push_sprite(DrawSprite { x: bx + 16, y: by, sprite_id: tr, pal_id: PAL_BOSS, flip_x: flip, flash });
                    self.push_sprite(DrawSprite { x: bx, y: by + 16, sprite_id: bl, pal_id: PAL_BOSS, flip_x: flip, flash });
                    self.push_sprite(DrawSprite { x: bx + 16, y: by + 16, sprite_id: br, pal_id: PAL_BOSS, flip_x: flip, flash });
                }
            } else {
                let base = match e.kind {
                    EnemyKind::ForestSlime => SPR_SLIME_0,
                    EnemyKind::ThornBat => SPR_BAT_0,
                    EnemyKind::MossGolem => SPR_GOLEM_0,
                    EnemyKind::AqueductWisp => SPR_WISP_0,
                    EnemyKind::SanctuarySentinel => SPR_SENTINEL_0,
                    _ => SPR_SLIME_0,
                };
                if has_tall && e.kind == EnemyKind::MossGolem {
                    self.push_sprite(DrawSprite {
                        x: sx - 1,
                        y: sy - 10,
                        sprite_id: SPR_GOLEM_HEAD_0 + anim,
                        pal_id: PAL_ENEMY,
                        flip_x: flip,
                        flash,
                    });
                } else if has_tall && e.kind == EnemyKind::SanctuarySentinel {
                    self.push_sprite(DrawSprite {
                        x: sx - 1,
                        y: sy - 10,
                        sprite_id: SPR_SENTINEL_HEAD_0 + anim,
                        pal_id: PAL_ENEMY,
                        flip_x: flip,
                        flash,
                    });
                }
                self.push_sprite(DrawSprite {
                    x: sx - 1,
                    y: sy - 2,
                    sprite_id: base + anim,
                    pal_id: PAL_ENEMY,
                    flip_x: flip,
                    flash,
                });
            }
        }

        let p = &engine.player;
        if !p.dead && (p.invuln_timer == 0 || (p.invuln_timer & 2) == 0) {
            let spr = match p.anim() {
                PlayerAnim::Idle => SPR_PLAYER_IDLE,
                PlayerAnim::Run => {
                    if (p.anim_tick / 8) & 1 == 0 {
                        SPR_PLAYER_RUN0
                    } else {
                        SPR_PLAYER_RUN1
                    }
                }
                PlayerAnim::JumpRise => SPR_PLAYER_JUMP,
                PlayerAnim::JumpFall => SPR_PLAYER_FALL,
                PlayerAnim::Crouch => SPR_PLAYER_CROUCH,
                PlayerAnim::Attack => SPR_PLAYER_ATTACK,
                PlayerAnim::Cast => SPR_PLAYER_CAST,
                PlayerAnim::Dash => SPR_PLAYER_RUN1,
                PlayerAnim::Hurt | PlayerAnim::Dead => SPR_PLAYER_HURT,
            };
            let px = (p.x / SUB - self.cam_x - 3) as i16;
            let py = (p.y / SUB - self.cam_y - 1) as i16;
            let p_flash = if p.hurt_timer > 0 { 1 } else { 0 };
            if has_tall && spr != SPR_PLAYER_CROUCH && spr <= SPR_PLAYER_HURT {
                self.push_sprite(DrawSprite {
                    x: px,
                    y: py - 8,
                    sprite_id: SPR_PLAYER_HEAD_BASE + spr,
                    pal_id: PAL_PLAYER,
                    flip_x: p.facing == Facing::Left,
                    flash: p_flash,
                });
            }
            self.push_sprite(DrawSprite {
                x: px,
                y: py,
                sprite_id: spr,
                pal_id: PAL_PLAYER,
                flip_x: p.facing == Facing::Left,
                flash: p_flash,
            });

            if p.is_attack_active() {
                let ax = if p.facing == Facing::Right { px + 14 } else { px - 14 };
                let arc_spr = if has_tall && (p.attack_timer & 4) != 0 {
                    SPR_SLASH_ARC_1
                } else {
                    SPR_SLASH_ARC
                };
                self.push_sprite(DrawSprite {
                    x: ax,
                    y: py - 2,
                    sprite_id: arc_spr,
                    pal_id: PAL_FX,
                    flip_x: p.facing == Facing::Left,
                    flash: 0,
                });
            }
        }

        for pr in &engine.combat.projectiles {
            if !pr.active {
                continue;
            }
            let spr = match pr.kind {
                ProjectileKind::PlayerFlame => {
                    if has_tall && ((engine.tick_count / 4) & 1) != 0 {
                        SPR_FLAME_BOLT_1
                    } else {
                        SPR_FLAME_BOLT
                    }
                }
                ProjectileKind::EnemyOrb => SPR_ORB,
                ProjectileKind::BossThorn => SPR_THORN,
                ProjectileKind::BossShockwave => SPR_SHOCKWAVE,
            };
            self.push_sprite(DrawSprite {
                x: (pr.x / SUB - self.cam_x - 8) as i16,
                y: (pr.y / SUB - self.cam_y - 8) as i16,
                sprite_id: spr,
                pal_id: PAL_FX,
                flip_x: pr.vx < 0,
                flash: 0,
            });
        }
    }

    /// Render a single 320-pixel RGB565 LE scanline (`row_y` in `0..320`) with default English.
    pub fn render_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        row_y: usize,
        out: &mut [u8; VIEW_W * 2],
    ) {
        self.render_line_lang(engine, scenario, None, row_y, out);
    }

    /// Render a single 320-pixel RGB565 LE scanline (`row_y` in `0..320`) using `lang`.
    pub fn render_line_lang(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        row_y: usize,
        out: &mut [u8; VIEW_W * 2],
    ) {
        let mut line = [0u16; VIEW_W];
        let y = row_y as i32;

        match engine.mode {
            ScreenMode::Title => self.render_title_line(engine, scenario, lang, y, &mut line),
            ScreenMode::ScenarioSelect => {
                self.render_scenario_select_line(engine, scenario, lang, y, &mut line)
            }
            ScreenMode::LanguageSelect => self.render_language_select_line(engine, lang, y, &mut line),
            ScreenMode::Options => self.render_options_line(engine, lang, y, &mut line),
            ScreenMode::Credits => self.render_credits_line(lang, y, &mut line),
            ScreenMode::ScenarioClear => self.render_clear_line(engine, scenario, lang, y, &mut line),
            ScreenMode::GameOver => self.render_gameover_line(lang, y, &mut line),
            _ => {
                if row_y < HUD_H {
                    self.render_hud_line(engine, scenario, lang, y, &mut line);
                } else if matches!(engine.mode, ScreenMode::Inventory | ScreenMode::Automap) {
                    // Full-screen modal menus cover 95% of playfield: skip expensive world scanlines
                    // so menu frames run 5x faster than gameplay and never starve FM audio on RP2350!
                    line.fill(0x0842);
                    if engine.mode == ScreenMode::Inventory {
                        self.render_inventory_line(engine, scenario, lang, y, &mut line);
                    } else {
                        self.render_automap_line(engine, scenario, lang, y, &mut line);
                    }
                } else {
                    self.render_world_line(engine, scenario, lang, y - HUD_H as i32, &mut line);
                    match engine.mode {
                        ScreenMode::Dialogue => {
                            self.render_dialogue_line(engine, scenario, lang, y, &mut line)
                        }
                        ScreenMode::AbilityBanner => {
                            self.render_ability_banner_line(engine, lang, y, &mut line)
                        }
                        _ => {}
                    }
                }
            }
        }

        for (dst, &px) in out.chunks_exact_mut(2).zip(line.iter()) {
            let b = px.to_le_bytes();
            dst[0] = b[0];
            dst[1] = b[1];
        }
    }

    /// 24px tall dark-fantasy status bar (`y = 0..24`): full unclipped 16px text with 3px margins.
    fn render_hud_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(if (y & 1) == 0 { 0x0842 } else { 0x1084 });
        if y == 23 {
            line.fill(COL_UI_BORDER);
            return;
        } else if y == 22 {
            line.fill(COL_UI_BORDER_DIM);
            return;
        }

        // HP Heart + Bar
        draw_icon_line(line, y, 4, 7, &ICON_HEART, COL_HP_FILL);
        let hp_w = 48i32;
        let hp_fill = (i32::from(engine.rpg.hp) * hp_w) / i32::from(engine.rpg.max_hp.max(1));
        fill_rect_line(line, y, 14, 7, hp_w + 2, 9, COL_UI_BORDER_DIM);
        fill_rect_line(line, y, 15, 8, hp_w, 7, COL_HP_EMPTY);
        fill_rect_line(line, y, 15, 8, hp_fill, 3, COL_HP_HI);
        fill_rect_line(line, y, 15, 11, hp_fill, 4, COL_HP_FILL);
        let mut buf = [0u8; 6];
        draw_text_line(line, y, 66, 8, format_u16(engine.rpg.hp, &mut buf), COL_TEXT, Some(COL_SHADOW));

        // MP Gem + Bar
        draw_icon_line(line, y, 88, 7, &ICON_MP, COL_MP_HI);
        let mp_w = 32i32;
        let mp_fill = if engine.rpg.max_mp > 0 {
            (i32::from(engine.rpg.mp) * mp_w) / i32::from(engine.rpg.max_mp)
        } else {
            0
        };
        fill_rect_line(line, y, 98, 7, mp_w + 2, 9, COL_UI_BORDER_DIM);
        fill_rect_line(line, y, 99, 8, mp_w, 7, COL_MP_EMPTY);
        fill_rect_line(line, y, 99, 8, mp_fill, 3, COL_MP_HI);
        fill_rect_line(line, y, 99, 11, mp_fill, 4, COL_MP_FILL);
        draw_text_line(line, y, 134, 8, format_u16(engine.rpg.mp, &mut buf), COL_TEXT, Some(COL_SHADOW));

        // 4 Relic icons
        let ab = engine.rpg.abilities;
        draw_icon_line(line, y, 154, 7, &ICON_SWORD, if ab & ABILITY_SWORD != 0 { 0xE71C } else { 0x3186 });
        draw_icon_line(line, y, 165, 7, &ICON_FLAME, if ab & ABILITY_FLAME != 0 { 0xFD20 } else { 0x3186 });
        draw_icon_line(line, y, 176, 7, &ICON_FEATHER, if ab & ABILITY_FEATHER != 0 { 0x5FBF } else { 0x3186 });
        draw_icon_line(line, y, 187, 7, &ICON_BOOTS, if ab & ABILITY_BOOTS != 0 { 0x67E8 } else { 0x3186 });

        // Potions
        draw_icon_line(line, y, 200, 7, &ICON_POTION, 0xF8B2);
        let pots = u16::from(engine.rpg.hp_potion_count(scenario));
        draw_text_line(line, y, 209, 8, format_u16(pots, &mut buf), COL_TEXT_GOLD, Some(COL_SHADOW));

        // Right zone (x = 224..318): Boss HP Bar or localized Area Name (y = 3..19 unclipped!)
        if let Some(boss) = engine.entities.active_boss() {
            if (3..20).contains(&y) {
                let blbl = tr_ui(lang, UiKey::HudBoss);
                draw_utf8_line(line, y, 224, 3, 262, blbl, lang, 0xFA00, Some(COL_SHADOW));
            }
            let bw = 52i32;
            let bf = (i32::from(boss.hp) * bw) / i32::from(boss.max_hp.max(1));
            fill_rect_line(line, y, 263, 7, bw + 2, 9, COL_UI_BORDER);
            fill_rect_line(line, y, 264, 8, bw, 7, 0x3002);
            fill_rect_line(line, y, 264, 8, bf, 3, 0xFCC6);
            fill_rect_line(line, y, 264, 11, bf, 4, 0xF8A2);
        } else if (3..20).contains(&y) {
            let name = tr_scen(lang, scenario, self.area.name_str);
            let w = measure_text_px(lang, name).min(94);
            let ax = (318 - w).max(224);
            draw_utf8_line(line, y, ax, 3, 319, name, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        }
    }

    /// Multi-layer 16-bit parallax background proportioned across the full 296px vertical playfield.
    /// Uses precomputed `sky_lut` (zero per-line division) and span-based horizontal fills for ARMv6-M speed.
    fn render_parallax_line(&self, wy: i32, line: &mut [u16; VIEW_W]) {
        let sky = self.sky_lut[(wy as usize).min(PLAY_H - 1)];
        line.fill(sky);

        let far_scroll = self.cam_x >> 2;
        let near_scroll = self.cam_x >> 1;

        match self.area.parallax_style {
            0 => {
                // Frontier Village: twilight stars, crescent moon, layered mountains, gabled cottages w/ chimneys & paned windows
                if wy < 120 && ((wy * 37) % 19 == 0) {
                    let sx = ((wy * 97 + 41) % 310) as usize;
                    if sx < VIEW_W {
                        line[sx] = if ((self.frame_tick / 20) as i32 + wy) & 1 == 0 { 0xFFFF } else { 0xAD75 };
                    }
                }
                let mdy = wy - 44;
                if mdy.abs() <= 14 {
                    let mdx_c = 258;
                    for px in (mdx_c - 14)..=(mdx_c + 14) {
                        let d2 = (px - mdx_c) * (px - mdx_c) + mdy * mdy;
                        let c2 = (px - (mdx_c - 5)) * (px - (mdx_c - 5)) + (mdy + 3) * (mdy + 3);
                        if d2 <= 196 && c2 > 140 && px >= 0 && (px as usize) < VIEW_W {
                            line[px as usize] = if d2 > 155 { 0xFEA8 } else { 0xFFF2 };
                        }
                    }
                }
                // Fast early-out: open sky rows above mountain peaks need zero hill/roof pixels
                if wy < 118 {
                    return;
                }
                let hill_far = self.area.hill_far;
                let hill_near = self.area.hill_near;
                if wy >= 216 {
                    // Village silhouette lower walls + warm amber paned cottage windows (2x2 mullions!)
                    line.fill(hill_near);
                    if (wy >= 220 && wy <= 231) || (wy >= 242 && wy <= 251) {
                        let mullion_y = wy == 225 || wy == 246;
                        if !mullion_y {
                            let accent = self.area.accent_color;
                            let warm = 0xFD44;
                            let mut nx = near_scroll & 63;
                            for px in line.iter_mut() {
                                if (nx >= 12 && nx <= 17 && nx != 15) || (nx >= 22 && nx <= 27 && nx != 25) {
                                    *px = if (wy & 1) == 0 { accent } else { warm };
                                }
                                nx = (nx + 1) & 63;
                            }
                        }
                    }
                    return;
                }
                let mut fx = far_scroll & 127;
                let mut nx = near_scroll & 63;
                for px in line.iter_mut() {
                    let mtn = 118 + ((fx - 64).abs() >> 1) + (((fx * 3) & 15) >> 2);
                    if wy >= mtn {
                        *px = hill_far;
                    }
                    if wy >= 184 {
                        // Gabled cottage roof + stone chimney + distant belltower steeple
                        let roof = if nx < 40 {
                            if nx >= 31 && nx <= 35 && wy >= 186 {
                                186
                            } else {
                                192 + ((nx - 20).abs() >> 1)
                            }
                        } else if nx >= 48 && nx <= 58 {
                            184 + ((nx - 53).abs() * 3)
                        } else {
                            216
                        };
                        if wy >= roof {
                            *px = hill_near;
                        }
                    }
                    fx = (fx + 1) & 127;
                    nx = (nx + 1) & 63;
                }
            }
            1 => {
                // Whispering Woods: leafy canopy, sunbeams, bark-ribbed ancient trunks, fern floor & drifting fireflies
                if wy < 28 {
                    line.fill(self.area.hill_far);
                } else if wy > 250 {
                    line.fill(self.area.hill_near);
                    return;
                } else {
                    if wy < 240 {
                        // Soft diagonal golden sunbeams (period 96, width 16)
                        let r0 = (sky >> 11) & 31;
                        let g0 = (sky >> 5) & 63;
                        let b0 = sky & 31;
                        let r1 = (self.area.accent_color >> 11) & 31;
                        let g1 = (self.area.accent_color >> 5) & 63;
                        let b1 = self.area.accent_color & 31;
                        let ray_col = (((r0 * 3 + r1) >> 2) << 11)
                            | (((g0 * 3 + g1) >> 2) << 5)
                            | ((b0 * 3 + b1) >> 2);
                        let off = ((wy >> 1) + far_scroll).rem_euclid(96);
                        let mut sx = -off;
                        while sx < VIEW_W as i32 {
                            let x0 = sx.max(0) as usize;
                            let x1 = (sx + 16).min(VIEW_W as i32).max(0) as usize;
                            if x0 < x1 {
                                line[x0..x1].fill(ray_col);
                            }
                            sx += 96;
                        }
                    }
                    // Far forest trunks (period 48, width 10)
                    let foff = far_scroll.rem_euclid(48);
                    let mut sx = -foff;
                    while sx < VIEW_W as i32 {
                        let x0 = sx.max(0) as usize;
                        let x1 = (sx + 10).min(VIEW_W as i32).max(0) as usize;
                        if x0 < x1 {
                            line[x0..x1].fill(self.area.hill_far);
                        }
                        sx += 48;
                    }
                    // Organic scalloped canopy leaf edge (wy 28..40)
                    if wy < 40 {
                        let mut fx = foff;
                        for px in line.iter_mut() {
                            let droop = 28 + (((fx & 15) - 8).abs() >> 1) + ((fx >> 4) & 3) * 2;
                            if wy < droop {
                                *px = self.area.hill_far;
                            }
                            fx += 1;
                            if fx == 48 { fx = 0; }
                        }
                    }
                }
                // Near massive ancient cedar trunks with bark edge highlights (period 80, width 15)
                let noff = near_scroll.rem_euclid(80);
                let flare = if wy < 56 { (56 - wy) >> 3 } else if wy > 224 { (wy - 224) >> 3 } else { 0 };
                let mut sx = 13 - noff - flare;
                if sx + 15 + flare * 2 <= 0 {
                    sx += 80;
                }
                let bark_hi = self.area.hill_far;
                while sx < VIEW_W as i32 {
                    let w = 15 + flare * 2;
                    let x0 = sx.max(0) as usize;
                    let x1 = (sx + w).min(VIEW_W as i32).max(0) as usize;
                    if x0 < x1 {
                        line[x0..x1].fill(self.area.hill_near);
                        let rib = sx + 3 + flare;
                        if rib >= 0 && (rib as usize) < VIEW_W {
                            line[rib as usize] = bark_hi;
                        }
                    }
                    sx += 80;
                }
                // Drifting golden forest fireflies (4 lightweight animated motes)
                for fi in 0..4i32 {
                    let fy = 74 + fi * 44 + ((((self.frame_tick as i32 >> 3) + fi * 7) & 7) - 4);
                    if wy == fy || wy == fy + 1 {
                        let fx = ((fi * 83 + (self.frame_tick as i32 >> 2) - (far_scroll >> 1)).rem_euclid(312)) as usize;
                        if fx + 1 < VIEW_W {
                            line[fx] = self.area.accent_color;
                            if wy == fy {
                                line[fx + 1] = 0xFFF2;
                            }
                        }
                    }
                }
                if wy > 240 {
                    let mut nx = noff;
                    for px in line.iter_mut() {
                        if wy > 242 + (((nx & 7) - 4).abs() * 2) {
                            *px = self.area.hill_near;
                        }
                        nx += 1;
                        if nx == 80 { nx = 0; }
                    }
                }
            }
            2 => {
                // Forgotten Aqueduct: vaulted stonework, cascading waterfalls w/ base mist & arch piers
                let brick_row = (wy & 7) == 0;
                let brick_shift = (wy >> 3) << 3;
                let noff = near_scroll.rem_euclid(80);
                let lower_band = wy >= 156 && wy <= 166;
                if wy < 46 || lower_band {
                    if brick_row {
                        line.fill(self.area.hill_far);
                    } else {
                        line.fill(self.area.hill_near);
                        let mut nx = (noff + brick_shift) & 15;
                        for px in line.iter_mut() {
                            if nx == 0 {
                                *px = self.area.hill_far;
                            }
                            nx = (nx + 1) & 15;
                        }
                    }
                    return;
                }
                // Cascading waterfalls (period 64, width 14) + animated foam & splash mist
                let fall_anim = (self.frame_tick as i32 * 2) & 15;
                let foam_row = ((wy - fall_anim) & 7) == 0;
                let mist_row = wy >= 242 && wy <= 254;
                let foff = far_scroll & 63;
                let mut sx = 25 - foff;
                if sx + 14 <= 0 {
                    sx += 64;
                }
                let water_col = if mist_row && ((wy + fall_anim) & 3) == 0 {
                    0x7EBF
                } else if foam_row {
                    self.area.accent_color
                } else {
                    0x2434
                };
                while sx < VIEW_W as i32 {
                    let x0 = sx.max(0) as usize;
                    let x1 = (sx + 14).min(VIEW_W as i32).max(0) as usize;
                    if x0 < x1 {
                        line[x0..x1].fill(water_col);
                        if sx >= 0 && (sx as usize) < VIEW_W {
                            line[sx as usize] = self.area.accent_color;
                        }
                        let mid = sx + 6;
                        if mid >= 0 && (mid as usize) < VIEW_W && !foam_row {
                            line[mid as usize] = 0x35B9;
                        }
                        let right = sx + 13;
                        if right >= 0 && (right as usize) < VIEW_W {
                            line[right as usize] = self.area.accent_color;
                        }
                    }
                    sx += 64;
                }
                // Stone viaduct piers & curved arches with keystone trim
                if wy < 82 {
                    let mut nx = noff;
                    for px in line.iter_mut() {
                        let arch_dx = nx - 40;
                        let arch_top = 46 + ((arch_dx * arch_dx * 43) >> 11);
                        if nx < 12 || nx >= 68 || wy < arch_top {
                            *px = if wy + 2 >= arch_top && nx >= 12 && nx < 68 {
                                self.area.hill_far
                            } else if brick_row || ((nx + brick_shift) & 15) == 0 {
                                self.area.hill_far
                            } else {
                                self.area.hill_near
                            };
                        }
                        nx += 1;
                        if nx == 80 { nx = 0; }
                    }
                } else {
                    let pcol = if brick_row { self.area.hill_far } else { self.area.hill_near };
                    let mut sx = -noff - 12;
                    while sx < VIEW_W as i32 {
                        let x0 = sx.max(0) as usize;
                        let x1 = (sx + 24).min(VIEW_W as i32).max(0) as usize;
                        if x0 < x1 {
                            line[x0..x1].fill(pcol);
                            if !brick_row {
                                for x in x0..x1 {
                                    if (((x as i32 + noff) + brick_shift) & 15) == 0 {
                                        line[x] = self.area.hill_far;
                                    }
                                }
                            }
                        }
                        sx += 80;
                    }
                }
            }
            3 => {
                // Ancient Sanctuary: Gothic vault, luminous ruby/cobalt/gold stained-glass lancet & rose windows, gilded columns
                if wy < 22 {
                    line.fill(if wy >= 19 { self.area.accent_color } else { self.area.hill_near });
                    return;
                }
                // Tall stained-glass Gothic lancet windows + upper rose medallions (wy 52..218)
                if wy >= 52 && wy <= 218 {
                    let foff = far_scroll.rem_euclid(80);
                    if wy <= 104 {
                        // Upper rose medallion (centered at fx=40, wy=78, r=24)
                        let dy = wy - 78;
                        let ady = dy.abs();
                        let dy2 = dy * dy;
                        let mut fx = foff;
                        for px in line.iter_mut() {
                            let dx = fx - 40;
                            let r2 = dx * dx + dy2;
                            if r2 <= 576 {
                                if r2 >= 484 || dx.abs() <= 1 || ady <= 1 {
                                    *px = 0x9B46; // antique bronze-gold lead tracery
                                } else {
                                    let jewel = (dx.abs() + ady) & 15;
                                    *px = if jewel < 5 { 0x6086 } else if jewel < 11 { 0x1990 } else { 0x40EA };
                                }
                            }
                            fx += 1;
                            if fx == 80 { fx = 0; }
                        }
                    } else {
                        // Pointed lancet stained-glass panes (period 80, fx in 24..56, muted for crisp sprite readability)
                        let mut sx = 24 - foff;
                        if sx + 32 <= 0 {
                            sx += 80;
                        }
                        let band = (wy >> 4) & 3;
                        let pane_col = match band {
                            0 => 0x1990, // deep midnight cobalt
                            1 => 0x40EA, // shadowed amethyst
                            2 => 0x6086, // deep cathedral ruby
                            _ => 0x1A11, // muted starlit indigo
                        };
                        let tracery_y = (wy & 15) == 0;
                        while sx < VIEW_W as i32 {
                            let x0 = sx.max(0) as usize;
                            let x1 = (sx + 32).min(VIEW_W as i32).max(0) as usize;
                            if x0 < x1 {
                                line[x0..x1].fill(if tracery_y { 0x9B46 } else { pane_col });
                                for mx in [sx, sx + 15, sx + 16, sx + 31] {
                                    if mx >= 0 && (mx as usize) < VIEW_W {
                                        line[mx as usize] = 0x9B46;
                                    }
                                }
                            }
                            sx += 80;
                        }
                    }
                }
                // Grand fluted gilded marble columns with golden capitals (period 96, width 18)
                let noff = near_scroll.rem_euclid(96);
                let is_cap = (wy >= 22 && wy <= 28) || (wy >= 232 && wy <= 238);
                let mut sx = -noff;
                while sx < VIEW_W as i32 {
                    let x0 = sx.max(0) as usize;
                    let x1 = (sx + 18).min(VIEW_W as i32).max(0) as usize;
                    if x0 < x1 {
                        line[x0..x1].fill(if is_cap { self.area.accent_color } else { self.area.hill_near });
                        if !is_cap {
                            for fl in [sx + 4, sx + 9, sx + 13] {
                                if fl >= 0 && (fl as usize) < VIEW_W {
                                    line[fl as usize] = self.area.hill_far;
                                }
                            }
                        }
                    }
                    sx += 96;
                }
            }
            _ => {
                // Guardian Chamber: glowing arcane double-mandala, stepped obsidian altar, twin flickering braziers & monoliths
                let glow = self.boss_glow;
                let dy = wy - 122;
                let ady = dy.abs();
                if ady <= 66 {
                    let dy2 = dy * dy;
                    for x in 92..=228usize {
                        let dx = x as i32 - 160;
                        let adx = dx.abs();
                        let r2 = dx * dx + dy2;
                        let outer = r2 >= 3721 && r2 <= 4356;
                        let inner = r2 >= 1156 && r2 <= 1521;
                        let star = r2 <= 3721 && ((adx - ady).abs() <= 2 || adx <= 1 || ady <= 1);
                        if outer || inner {
                            line[x] = glow;
                        } else if star {
                            line[x] = self.area.hill_far;
                        }
                    }
                }
                // Stepped obsidian altar silhouette & twin flickering braziers (wy 196..256)
                if wy >= 196 && wy < 256 {
                    let flame_h = 8 + (((self.frame_tick >> 2) as i32) & 3);
                    let f_top = 212 - flame_h;
                    if wy >= f_top && wy < 214 {
                        let f_col = if wy < f_top + 3 { 0xFFE8 } else if wy < f_top + 6 { 0xFCA0 } else { 0xD1A2 };
                        for bx in [112i32, 208i32] {
                            let half = ((wy - f_top) >> 1).min(5);
                            let x0 = (bx - half).max(0) as usize;
                            let x1 = (bx + half + 1).min(VIEW_W as i32) as usize;
                            if x0 < x1 {
                                line[x0..x1].fill(f_col);
                            }
                        }
                    }
                    if wy >= 214 {
                        // Brazier bowls
                        for bx in [112i32, 208i32] {
                            let hw = if wy < 220 { 8 } else { 4 };
                            let x0 = (bx - hw).max(0) as usize;
                            let x1 = (bx + hw + 1).min(VIEW_W as i32) as usize;
                            if x0 < x1 {
                                line[x0..x1].fill(if wy == 214 { glow } else { self.area.hill_near });
                            }
                        }
                    }
                    if wy >= 228 {
                        let step_hw = 46 + ((wy - 228) >> 1);
                        let x0 = (160 - step_hw).max(0) as usize;
                        let x1 = (160 + step_hw).min(VIEW_W as i32) as usize;
                        if x0 < x1 {
                            line[x0..x1].fill(if wy == 228 { glow } else { self.area.hill_near });
                        }
                    }
                }
                // Obsidian monolith pillars with pulsing rune channel (period 80, width 14)
                let noff = near_scroll.rem_euclid(80);
                let mut sx = -noff;
                while sx < VIEW_W as i32 {
                    let x0 = sx.max(0) as usize;
                    let x1 = (sx + 14).min(VIEW_W as i32).max(0) as usize;
                    if x0 < x1 {
                        line[x0..x1].fill(self.area.hill_near);
                        let gl = sx + 6;
                        if gl >= 0 && (gl as usize) < VIEW_W && (wy & 7) < 5 {
                            line[gl as usize] = glow;
                        }
                    }
                    sx += 80;
                }
            }
        }
    }

    fn render_world_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        wy: i32,
        line: &mut [u16; VIEW_W],
    ) {
        self.render_parallax_line(wy, line);

        // Foreground 4bpp 16x16 tilemap (skips empty sky rows + fast interior column path!)
        let world_y = wy + self.cam_y;
        if world_y >= 0 {
            let ty = (world_y >> 4) as usize;
            if ty < engine.map.height && ty < MAX_ROOM_H && self.row_nonempty[ty] {
                let row_in_tile = (world_y & 15) as usize;
                let area_pal =
                    &self.palettes[usize::from(self.area.palette_id).min(self.palette_count.saturating_sub(1))];
                let start_tx = self.cam_x.div_euclid(TILE_SIZE);
                let sub_x = self.cam_x.rem_euclid(TILE_SIZE);
                let row_base = ty * engine.map.width;
                let map_w = engine.map.width as i32;
                let row_off = row_in_tile * 8;

                for col in 0..=20 {
                    let tx = start_tx + col;
                    if tx < 0 || tx >= map_w {
                        continue;
                    }
                    let tile_id = engine.map.tiles[row_base + tx as usize];
                    if tile_id == 0 {
                        continue;
                    }
                    let Some(tile_bytes) = scenario.tile(tile_id) else {
                        continue;
                    };
                    let row_bytes = &tile_bytes[row_off..row_off + 8];
                    let screen_x0 = col * TILE_SIZE - sub_x;
                    if screen_x0 >= 0 && screen_x0 <= (VIEW_W as i32 - 16) {
                        // Interior tile fast path: zero per-pixel bounds checks!
                        let dst = &mut line[screen_x0 as usize..screen_x0 as usize + 16];
                        for b_idx in 0..8 {
                            let byte = row_bytes[b_idx];
                            if byte == 0 {
                                continue;
                            }
                            let hi = (byte >> 4) as usize;
                            let lo = (byte & 0x0F) as usize;
                            if hi != 0 {
                                dst[b_idx * 2] = area_pal[hi];
                            }
                            if lo != 0 {
                                dst[b_idx * 2 + 1] = area_pal[lo];
                            }
                        }
                    } else {
                        for b_idx in 0..8 {
                            let byte = row_bytes[b_idx];
                            if byte == 0 {
                                continue;
                            }
                            let hi = (byte >> 4) as usize;
                            let lo = (byte & 0x0F) as usize;
                            let px0 = screen_x0 + (b_idx as i32) * 2;
                            if hi != 0 && px0 >= 0 && (px0 as usize) < VIEW_W {
                                line[px0 as usize] = area_pal[hi];
                            }
                            let px1 = px0 + 1;
                            if lo != 0 && px1 >= 0 && (px1 as usize) < VIEW_W {
                                line[px1 as usize] = area_pal[lo];
                            }
                        }
                    }
                }
            }
        }

        // Glowing Gothic shortcut warp portals (`edge == 4`, drawn behind sprites & grounded on floor!)
        if self.portal_count > 0 {
            let shimmer = (self.frame_tick >> 2) as i32;
            for pi in 0..self.portal_count {
                let (px, py) = self.portals[pi];
                let top = i32::from(py) - 12;
                let dy = wy - top;
                if !(0..28).contains(&dy) {
                    continue;
                }
                // Rounded Gothic arch top (dy = 0..4 narrows smoothly)
                let inset = match dy {
                    0 => 5,
                    1 => 3,
                    2 => 2,
                    3 => 1,
                    _ => 0,
                };
                let x_left = i32::from(px) - 2 + inset;
                let x_right = i32::from(px) + 18 - inset; // 20px wide base
                for sx in x_left..x_right {
                    if sx < 0 || (sx as usize) >= VIEW_W {
                        continue;
                    }
                    let dist_edge = (sx - x_left).min(x_right - 1 - sx);
                    let col = if dy == 0 || dy == 27 || dist_edge == 0 {
                        COL_UI_BORDER // gilded stone outer trim
                    } else if dy == 1 || dy == 26 || dist_edge == 1 {
                        0x6B4D // carved stone bevel
                    } else if dist_edge == 2 || dy == 2 {
                        0x24DF // arcane cyan inner rim
                    } else {
                        // Animated rising starlit portal core
                        let wave = ((dy + shimmer + ((sx - i32::from(px)).abs() >> 1)) & 7) as i32;
                        if wave == 0 || wave == 1 {
                            0xE7FF // bright pale cyan-white sparkle
                        } else if wave < 5 {
                            0x5FBF // luminous cyan vortex
                        } else {
                            0x1992 // deep arcane indigo
                        }
                    };
                    line[sx as usize] = col;
                }
            }
        }

        // Sprites (Y-band culled!)
        if wy >= i32::from(self.sprite_min_y) && wy < i32::from(self.sprite_max_y) {
            for i in 0..self.sprite_count {
                let sp = self.sprites[i];
                let sy = wy - i32::from(sp.y);
                if !(0..16).contains(&sy) {
                    continue;
                }
                let Some(spr_bytes) = scenario.sprite(sp.sprite_id) else {
                    continue;
                };
                let pal_idx = usize::from(sp.pal_id).min(self.palette_count.saturating_sub(1));
                let pal = &self.palettes[pal_idx];
                let row_bytes = &spr_bytes[sy as usize * 8..sy as usize * 8 + 8];
                let base_x = i32::from(sp.x);
                if base_x >= 0 && base_x <= (VIEW_W as i32 - 16) && !sp.flip_x && sp.flash == 0 {
                    // Common interior unflipped non-flashing sprite fast path
                    let dst = &mut line[base_x as usize..base_x as usize + 16];
                    for b_idx in 0..8 {
                        let byte = row_bytes[b_idx];
                        if byte == 0 {
                            continue;
                        }
                        let hi = (byte >> 4) as usize;
                        let lo = (byte & 0x0F) as usize;
                        if hi != 0 {
                            dst[b_idx * 2] = pal[hi];
                        }
                        if lo != 0 {
                            dst[b_idx * 2 + 1] = pal[lo];
                        }
                    }
                } else {
                    for px in 0..16i32 {
                        let sx = base_x + px;
                        if sx < 0 || sx >= VIEW_W as i32 {
                            continue;
                        }
                        let src_x = if sp.flip_x { 15 - px } else { px } as usize;
                        let byte = row_bytes[src_x >> 1];
                        let ci = if (src_x & 1) == 0 {
                            (byte >> 4) as usize
                        } else {
                            (byte & 0x0F) as usize
                        };
                        if ci != 0 {
                            line[sx as usize] = match sp.flash {
                                1 => 0xFFFF,
                                // Readable rim-and-core telegraph glow (preserves 48x48 boss detail!)
                                2 => if ci == 1 {
                                    0xF842
                                } else if ci >= 11 {
                                    0xFFE8
                                } else {
                                    pal[ci]
                                },
                                _ => pal[ci],
                            };
                        }
                    }
                }
            }
        }

        // Particles (Y-band culled!)
        if wy >= i32::from(self.particle_min_y) && wy < i32::from(self.particle_max_y) {
            for pt in &engine.combat.particles {
                if !pt.active {
                    continue;
                }
                let py = pt.y / SUB - self.cam_y;
                let sz = i32::from(pt.size);
                if wy >= py && wy < py + sz {
                    let px = pt.x / SUB - self.cam_x;
                    for dx in 0..sz {
                        let sx = px + dx;
                        if sx >= 0 && (sx as usize) < VIEW_W {
                            line[sx as usize] = pt.color;
                        }
                    }
                }
            }
        }

        // Floating localized interaction prompt & compact Boss Nameplate (Y-guarded BEFORE measure_text_px!)
        if engine.mode == ScreenMode::Playing {
            if let Some((ix, iy, key)) = engine.nearby_prompt() {
                let sy = (iy - self.cam_y - 20).max(4);
                if wy >= sy && wy < sy + 17 {
                    let label = tr_ui(lang, key);
                    let pw = measure_text_px(lang, label);
                    let sx = (ix - self.cam_x - pw / 2).clamp(4, 316 - pw.min(312));
                    draw_utf8_line(line, wy, sx, sy, 318, label, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
                }
            }
            if wy >= 4 && wy < 26 && engine.entities.active_boss().is_some() {
                if let Some(bdef) = scenario.boss_for_room(engine.map.room_id) {
                    let bname = tr_scen(lang, scenario, bdef.name_str);
                    let bw = measure_text_px(lang, bname).min(220);
                    let bx = 310 - bw;
                    draw_window_line(line, wy, bx - 8, 4, bw + 14, 22);
                    draw_utf8_line(line, wy, bx, 7, 314, bname, lang, 0xFEA0, Some(COL_SHADOW));
                }
            }
        }

        // Status toast banner at top of playfield
        if engine.toast_timer > 0 && wy >= 6 && wy < 28 {
            let msg = engine.toast_text(scenario, lang);
            if !msg.is_empty() {
                let mw = measure_text_px(lang, msg).min(260);
                let bx = (320 - (mw + 16)) / 2;
                draw_window_line(line, wy, bx, 6, mw + 16, 22);
                draw_utf8_line(line, wy, bx + 8, 9, bx + mw + 10, msg, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            }
        }

        if engine.map.overlaps_kind(engine.player.hurtbox(), TileKind::Water) && wy >= PLAY_H as i32 - 4 {
            for px in line.iter_mut() {
                *px = rgb565_lerp(*px, 0x2434, 1, 3);
            }
        }
    }

    /// Stream one scanline of a gold-framed 48x48 bust portrait (`52x52` outer frame) directly
    /// from `SEC_PORTRAITS` (zero RAM copy) with graceful 2x 16x16 sprite fallback for legacy LSC1.
    fn draw_portrait_frame_line(
        &self,
        scenario: &Scenario<'_>,
        portrait_id: u16,
        fallback_pal: u8,
        y: i32,
        fx: i32,
        fy: i32,
        line: &mut [u16; VIEW_W],
    ) {
        if y < fy || y >= fy + 52 {
            return;
        }
        fill_rect_line(line, y, fx, fy, 52, 52, COL_UI_BORDER);
        fill_rect_line(line, y, fx + 1, fy + 1, 50, 50, COL_UI_BORDER_DIM);
        fill_rect_line(line, y, fx + 2, fy + 2, 48, 48, 0x0842);
        let sy = y - (fy + 2);
        if !(0..48).contains(&sy) {
            return;
        }
        let px0 = (fx + 2) as usize;
        if let Some(p) = scenario.portrait_by_id(portrait_id) {
            let row = p.row_bytes(sy as usize);
            for b_idx in 0..24usize {
                let byte = row[b_idx];
                if byte == 0 {
                    continue;
                }
                let hi = (byte >> 4) as usize;
                let lo = (byte & 0x0F) as usize;
                let x0 = px0 + b_idx * 2;
                if hi != 0 && x0 < VIEW_W {
                    line[x0] = p.color(hi);
                }
                if lo != 0 && x0 + 1 < VIEW_W {
                    line[x0 + 1] = p.color(lo);
                }
            }
        } else if let Some(spr) = scenario.sprite(portrait_id) {
            // Safe fallback for legacy LSC1 or NPCs without a 48x48 `.px`: 2x centered 16x16 sprite
            let ssy = (sy - 8) >> 1;
            if (0..16).contains(&ssy) {
                let pal = &self.palettes[usize::from(fallback_pal).min(self.palette_count.saturating_sub(1))];
                let row = &spr[ssy as usize * 8..ssy as usize * 8 + 8];
                for px in 0..16usize {
                    let b = row[px >> 1];
                    let ci = if px & 1 == 0 { (b >> 4) as usize } else { (b & 0x0F) as usize };
                    if ci != 0 {
                        let dst = px0 + 8 + px * 2;
                        if dst + 1 < VIEW_W {
                            line[dst] = pal[ci];
                            line[dst + 1] = pal[ci];
                        }
                    }
                }
            }
        }
    }

    /// Spacious bottom NPC Dialogue window (`y = 208..312`, 104px tall) featuring a 48x48 bust
    /// portrait on the left and 3 full unclipped 16px UTF-8 lines on the right (LS-ART-2).
    fn render_dialogue_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        if y < 208 || y >= 312 {
            return;
        }
        draw_window_line(line, y, 8, 208, 304, 104);
        let Some(d) = scenario.dialogue(engine.dialogue.active_id) else {
            return;
        };
        let has_portrait = d.portrait_sprite != NONE_U16;
        if has_portrait && (232..284).contains(&y) {
            self.draw_portrait_frame_line(scenario, d.portrait_sprite, PAL_NPC, y, 16, 232, line);
        }
        let tx = if has_portrait { 76 } else { 18 };
        if (214..232).contains(&y) {
            let spk = tr_scen(lang, scenario, d.speaker_str);
            draw_utf8_line(line, y, tx, 214, 304, spk, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        } else if y == 234 {
            fill_rect_line(line, y, tx, 234, 304 - tx, 1, COL_UI_BORDER_DIM);
        } else if y >= 240 && y < 300 {
            let row_i = ((y - 240) / 21) as usize;
            let row_y0 = 240 + (row_i as i32) * 21;
            if row_i < 3 && y < row_y0 + 17 {
                let (lines, total_lines) = engine.dialogue.wrapped_lines(scenario, lang);
                let start = usize::from(engine.dialogue.page) * 3;
                if start + row_i < total_lines {
                    let mut rem = usize::from(engine.dialogue.chars_shown);
                    for prev in 0..row_i {
                        rem = rem.saturating_sub(lines[start + prev].chars().count());
                    }
                    let vis = take_chars(lines[start + row_i], rem);
                    draw_utf8_line(line, y, tx, row_y0, 304, vis, lang, COL_TEXT, Some(COL_SHADOW));
                }
            }
        }
        if (298..305).contains(&y) && (self.frame_tick / 15) & 1 == 0 {
            draw_text_line(line, y, 298, 298, ">", COL_TEXT_GOLD, None);
        }
    }

    /// Full 320x320 RPG Inventory, Hero Portrait, Equipment, Relics & Quest sheet (`y = 28..312`).
    /// Every vertical band is strictly Y-guarded so each scanline touches only its own UI row!
    fn render_inventory_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        if y < 28 || y >= 312 {
            return;
        }
        draw_window_line(line, y, 8, 28, 304, 284);

        // Header bar (y = 35..52)
        if (35..52).contains(&y) {
            draw_utf8_line(line, y, 18, 35, 160, tr_ui(lang, UiKey::InvTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            let hint = tr_ui(lang, UiKey::InvHint);
            let hw = measure_text_px(lang, hint).min(156);
            draw_utf8_line(line, y, 302 - hw, 35, 304, hint, lang, COL_TEXT_DIM, None);
            return;
        }
        if y == 54 || y == 114 || y == 229 || y == 267 {
            fill_rect_line(line, y, 14, y, 292, 1, COL_UI_BORDER_DIM);
            return;
        }

        // Top RPG Hero Portrait (48x48 in 52x52 gold frame) + Stats Strip (y = 58..110)
        if (58..110).contains(&y) {
            self.draw_portrait_frame_line(scenario, SPR_PLAYER_IDLE, PAL_PLAYER, y, 16, 58, line);
            let mut buf = [0u8; 6];
            if (62..70).contains(&y) {
                draw_text_line(line, y, 76, 62, "HP", COL_TEXT_DIM, None);
                let hpw = 88i32;
                let hpf = (i32::from(engine.rpg.hp) * hpw) / i32::from(engine.rpg.max_hp.max(1));
                fill_rect_line(line, y, 94, 62, hpw + 2, 8, COL_UI_BORDER_DIM);
                fill_rect_line(line, y, 95, 63, hpw, 6, COL_HP_EMPTY);
                fill_rect_line(line, y, 95, 63, hpf, 2, COL_HP_HI);
                fill_rect_line(line, y, 95, 65, hpf, 4, COL_HP_FILL);
                draw_text_line(line, y, 190, 62, format_u16(engine.rpg.hp, &mut buf), COL_HP_HI, None);
                draw_text_line(line, y, 208, 62, "/", COL_TEXT_DIM, None);
                draw_text_line(line, y, 215, 62, format_u16(engine.rpg.max_hp, &mut buf), COL_TEXT, None);
            } else if (78..86).contains(&y) {
                draw_text_line(line, y, 76, 78, "MP", COL_TEXT_DIM, None);
                let mpw = 88i32;
                let mpf = if engine.rpg.max_mp > 0 {
                    (i32::from(engine.rpg.mp) * mpw) / i32::from(engine.rpg.max_mp)
                } else {
                    0
                };
                fill_rect_line(line, y, 94, 78, mpw + 2, 8, COL_UI_BORDER_DIM);
                fill_rect_line(line, y, 95, 79, mpw, 6, COL_MP_EMPTY);
                fill_rect_line(line, y, 95, 79, mpf, 2, COL_MP_HI);
                fill_rect_line(line, y, 95, 81, mpf, 4, COL_MP_FILL);
                draw_text_line(line, y, 190, 78, format_u16(engine.rpg.mp, &mut buf), COL_MP_HI, None);
                draw_text_line(line, y, 208, 78, "/", COL_TEXT_DIM, None);
                draw_text_line(line, y, 215, 78, format_u16(engine.rpg.max_mp, &mut buf), COL_TEXT, None);
            } else if (97..104).contains(&y) {
                draw_text_line(line, y, 76, 97, "ATK:", COL_TEXT_DIM, None);
                draw_text_line(line, y, 102, 97, format_u16(engine.rpg.total_atk(), &mut buf), COL_TEXT_GOLD, None);
                draw_text_line(line, y, 130, 97, "DEF:", COL_TEXT_DIM, None);
                draw_text_line(line, y, 156, 97, format_u16(engine.rpg.total_def(), &mut buf), COL_TEXT_GOLD, None);
                if engine.rpg.bonus_atk > 0 {
                    draw_text_line(line, y, 188, 97, "WPN+", COL_TEXT_DIM, None);
                    draw_text_line(line, y, 214, 97, format_u16(u16::from(engine.rpg.bonus_atk), &mut buf), 0x67E8, None);
                }
                if engine.rpg.bonus_def > 0 {
                    draw_text_line(line, y, 242, 97, "ARM+", COL_TEXT_DIM, None);
                    draw_text_line(line, y, 268, 97, format_u16(u16::from(engine.rpg.bonus_def), &mut buf), 0x5FBF, None);
                }
            }
            return;
        }

        // Middle two-column Relics & Items panel (y = 117..228)
        if (117..228).contains(&y) {
            fill_rect_line(line, y, 154, 117, 1, 111, COL_UI_BORDER_DIM);
            if (118..135).contains(&y) {
                draw_utf8_line(line, y, 18, 118, 148, tr_ui(lang, UiKey::InvRelics), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
                draw_utf8_line(line, y, 160, 118, 304, tr_ui(lang, UiKey::InvItems), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
                return;
            }
            let ab = engine.rpg.abilities;
            if (138..154).contains(&y) {
                let has = (ab & ABILITY_SWORD) != 0;
                draw_icon_line(line, y, 16, 142, &ICON_SWORD, if has { 0xE71C } else { 0x3186 });
                let lbl = tr_ui(lang, if has { UiKey::AbilitySwordName } else { UiKey::InvLocked });
                draw_utf8_line(line, y, 27, 138, 152, lbl, lang, if has { 0xE71C } else { COL_TEXT_DIM }, None);
            } else if (159..175).contains(&y) {
                let has = (ab & ABILITY_FLAME) != 0;
                draw_icon_line(line, y, 16, 163, &ICON_FLAME, if has { 0xFD20 } else { 0x3186 });
                let lbl = tr_ui(lang, if has { UiKey::AbilityFlameName } else { UiKey::InvLocked });
                draw_utf8_line(line, y, 27, 159, 152, lbl, lang, if has { 0xFD20 } else { COL_TEXT_DIM }, None);
            } else if (180..196).contains(&y) {
                let has = (ab & ABILITY_FEATHER) != 0;
                draw_icon_line(line, y, 16, 184, &ICON_FEATHER, if has { 0x5FBF } else { 0x3186 });
                let lbl = tr_ui(lang, if has { UiKey::AbilityFeatherName } else { UiKey::InvLocked });
                draw_utf8_line(line, y, 27, 180, 152, lbl, lang, if has { 0x5FBF } else { COL_TEXT_DIM }, None);
            } else if (201..217).contains(&y) {
                let has = (ab & ABILITY_BOOTS) != 0;
                draw_icon_line(line, y, 16, 205, &ICON_BOOTS, if has { 0x67E8 } else { 0x3186 });
                let lbl = tr_ui(lang, if has { UiKey::AbilityBootsName } else { UiKey::InvLocked });
                draw_utf8_line(line, y, 27, 201, 152, lbl, lang, if has { 0x67E8 } else { COL_TEXT_DIM }, None);
            }

            if y >= 137 && y < 227 {
                let mut buf = [0u8; 6];
                let mut row_i = 0i32;
                for idx in 0..MAX_INVENTORY_SLOTS {
                    let slot = engine.rpg.inventory[idx];
                    if slot.count == 0 {
                        continue;
                    }
                    if row_i >= 5 {
                        break;
                    }
                    let ry = 137 + row_i * 18;
                    if y >= ry && y < ry + 17 {
                        let sel = engine.menu_cursor as usize == idx;
                        if sel {
                            fill_rect_line(line, y, 158, ry, 146, 17, 0x294A);
                            draw_text_line(line, y, 161, ry + 5, ">", COL_TEXT_GOLD, None);
                        }
                        if let Some(item) = scenario.item(slot.item_id) {
                            let iname = tr_scen(lang, scenario, item.name_str);
                            draw_utf8_line(
                                line, y, 169, ry + 1, 280, iname, lang,
                                if sel { COL_TEXT_GOLD } else { COL_TEXT }, None,
                            );
                        }
                        draw_text_line(line, y, 282, ry + 5, "x", COL_TEXT_DIM, None);
                        draw_text_line(line, y, 289, ry + 5, format_u16(u16::from(slot.count), &mut buf), COL_TEXT, None);
                        return;
                    }
                    row_i += 1;
                }
                if row_i == 0 && (142..158).contains(&y) {
                    draw_utf8_line(line, y, 162, 142, 302, tr_ui(lang, UiKey::InvEmpty), lang, COL_TEXT_DIM, None);
                }
            }
            return;
        }

        // Dedicated Selected Item Description Strip (y = 232..264)
        if (232..264).contains(&y) {
            let cur = engine.menu_cursor as usize;
            if cur < MAX_INVENTORY_SLOTS && engine.rpg.inventory[cur].count > 0 {
                if let Some(item) = scenario.item(engine.rpg.inventory[cur].item_id) {
                    if y < 248 {
                        let iname = tr_scen(lang, scenario, item.name_str);
                        draw_utf8_line(line, y, 18, 232, 302, iname, lang, COL_TEXT_GOLD, None);
                    } else {
                        let desc = tr_scen(lang, scenario, item.desc_str);
                        draw_utf8_line(line, y, 18, 248, 302, desc, lang, 0x5FBF, None);
                    }
                }
            }
            return;
        }

        // Dedicated Active Quest Objective Box (y = 271..305)
        if (271..305).contains(&y) {
            for qi in 0..scenario.quest_count() {
                if let Some(q) = scenario.quest(qi as u8) {
                    let started = q.start_flag == NONE_U16 || engine.rpg.has_flag(q.start_flag);
                    let done = q.complete_flag != NONE_U16 && engine.rpg.has_flag(q.complete_flag);
                    if started && !done {
                        if y < 287 {
                            let qlbl = tr_ui(lang, UiKey::InvQuest);
                            let qw = measure_text_px(lang, qlbl);
                            draw_utf8_line(line, y, 18, 271, 100, qlbl, lang, COL_TEXT_GOLD, None);
                            let qname = tr_scen(lang, scenario, q.name_str);
                            draw_utf8_line(line, y, 22 + qw, 271, 302, qname, lang, COL_TEXT, None);
                        } else if y >= 289 {
                            let hint = tr_scen(lang, scenario, q.hint_str);
                            draw_utf8_line(line, y, 18, 289, 302, hint, lang, 0xDE90, None);
                        }
                        break;
                    }
                }
            }
        }
    }

    /// Square full-screen Metroidvania Automap (`y = 28..312`) with area legend & exploration %.
    fn render_automap_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        if y < 28 || y >= 312 {
            return;
        }
        draw_window_line(line, y, 10, 28, 300, 284);
        if (35..52).contains(&y) {
            draw_utf8_line(line, y, 20, 35, 150, tr_ui(lang, UiKey::MapTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            let hint = tr_ui(lang, UiKey::MapHint);
            let hw = measure_text_px(lang, hint).min(176);
            draw_utf8_line(line, y, 300 - hw, 35, 302, hint, lang, COL_TEXT_DIM, None);
            return;
        }
        if y == 55 || y == 208 || y == 278 {
            fill_rect_line(line, y, 16, y, 288, 1, COL_UI_BORDER_DIM);
            return;
        }

        let area_colors: [u16; 5] = [0xD526, 0x35C7, 0x34FD, 0x9B3C, 0xD1A6];

        // Subtle dark map grid canvas (y = 62..204)
        if (62..204).contains(&y) {
            fill_rect_line(line, y, 18, 62, 284, 142, 0x0842);
            let origin_x = 38;
            let origin_y = 78;
            let cell_w = 42;
            let cell_h = 28;

            for ti in 0..scenario.transition_count() {
                let Some(tr) = scenario.transition(ti) else { continue };
                if !engine.rpg.is_room_visited(tr.from_room) || !engine.rpg.is_room_visited(tr.to_room) {
                    continue;
                }
                let (Some(ra), Some(rb)) = (scenario.room(tr.from_room), scenario.room(tr.to_room)) else {
                    continue;
                };
                let ax = origin_x + i32::from(ra.map_x) * cell_w;
                let ay = origin_y + i32::from(ra.map_y) * cell_h;
                let bx = origin_x + i32::from(rb.map_x) * cell_w;
                let by = origin_y + i32::from(rb.map_y) * cell_h;
                if ra.map_y == rb.map_y && (i32::from(ra.map_x) - i32::from(rb.map_x)).abs() == 1 {
                    let lx = ax.min(bx) + cell_w - 8;
                    fill_rect_line(line, y, lx, ay + 8, 8, 6, COL_UI_BORDER);
                } else if ra.map_x == rb.map_x && (i32::from(ra.map_y) - i32::from(rb.map_y)).abs() == 1 {
                    let ly = ay.min(by) + cell_h - 6;
                    fill_rect_line(line, y, ax + 14, ly, 6, 6, COL_UI_BORDER);
                }
            }

            for r_idx in 0..scenario.room_count() {
                let Some(r) = scenario.room(r_idx as u8) else { continue };
                if !engine.rpg.is_room_visited(r.id) {
                    continue;
                }
                let ry = origin_y + i32::from(r.map_y) * cell_h;
                if y < ry || y >= ry + cell_h - 6 {
                    continue;
                }
                let rx = origin_x + i32::from(r.map_x) * cell_w;
                let col = area_colors[usize::from(r.area_id) % 5];
                let is_cur = r.id == engine.map.room_id;
                let border = if is_cur && ((self.frame_tick / 10) & 1 == 0) {
                    0xFFFF
                } else {
                    COL_UI_BORDER
                };
                fill_rect_line(line, y, rx, ry, cell_w - 8, cell_h - 6, border);
                fill_rect_line(line, y, rx + 2, ry + 2, cell_w - 12, cell_h - 10, col);
                if (r.flags & 2) != 0 {
                    draw_text_line(line, y, rx + 14, ry + 7, "B", 0xFFE0, Some(COL_SHADOW));
                } else if (r.flags & 1) != 0 {
                    draw_text_line(line, y, rx + 14, ry + 7, "+", 0xFFFF, Some(COL_SHADOW));
                } else if is_cur {
                    draw_text_line(line, y, rx + 14, ry + 7, "*", 0xFFFF, Some(COL_SHADOW));
                }
            }
            return;
        }

        // Area Legend & Map Symbols (y = 214..270)
        if (214..270).contains(&y) {
            let acount = usize::from(scenario.area_count()).min(5);
            for ai in 0..acount {
                let row_y = 214 + ((ai % 3) as i32) * 19;
                if y < row_y || y >= row_y + 16 {
                    continue;
                }
                if let Some(a) = scenario.area(ai as u8) {
                    let col_x = if ai < 3 { 20 } else { 166 };
                    fill_rect_line(line, y, col_x, row_y + 4, 10, 10, area_colors[ai]);
                    let aname = tr_scen(lang, scenario, a.name_str);
                    draw_utf8_line(line, y, col_x + 14, row_y, col_x + 138, aname, lang, COL_TEXT, None);
                }
            }
            if (256..263).contains(&y) {
                draw_text_line(line, y, 166, 256, "*:YOU  +:SAVE  B:BOSS", COL_TEXT_DIM, None);
            }
            return;
        }

        // Footer: Current Room Name & Exploration % (y = 285..302)
        if (285..302).contains(&y) {
            if let Some(cur_room) = scenario.room(engine.map.room_id) {
                let rname = tr_scen(lang, scenario, cur_room.name_str);
                draw_utf8_line(line, y, 20, 285, 214, rname, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            }
            let mut visited_count = 0u16;
            for r_idx in 0..scenario.room_count() {
                if engine.rpg.is_room_visited(r_idx as u8) {
                    visited_count += 1;
                }
            }
            let pct = (visited_count * 100) / scenario.room_count().max(1);
            let mut buf = [0u8; 6];
            let mp = tr_ui(lang, UiKey::MapProgress);
            let mw = measure_text_px(lang, mp).min(58);
            draw_utf8_line(line, y, 266 - mw, 285, 268, mp, lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 270, 290, format_u16(pct, &mut buf), COL_TEXT_GOLD, None);
            draw_text_line(line, y, 290, 290, "%", COL_TEXT_GOLD, None);
        }
    }

    /// Centered Ability Acquisition OR Boss Vanquished ceremonial banner (`y = 86..234`).
    fn render_ability_banner_line(
        &self,
        engine: &Engine,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        if y < 86 || y >= 234 {
            return;
        }
        draw_window_line(line, y, 16, 86, 288, 148);
        let ab = engine.banner_ability;
        if ab == 0 {
            // Boss Vanquished ceremonial victory banner!
            if (99..117).contains(&y) {
                let title = tr_ui(lang, UiKey::BossDefeatedTitle);
                let tw = measure_text_px(lang, title);
                let sx = ((320 - (tw + 26)) / 2).max(24);
                draw_icon_line(line, y, sx, 104, &ICON_SWORD, 0xFFE8);
                draw_utf8_line(line, y, sx + 13, 99, 296, title, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
                draw_icon_line(line, y, (sx + 18 + tw).min(286), 104, &ICON_SWORD, 0xFFE8);
            } else if y == 124 || y == 194 {
                fill_rect_line(line, y, 26, y, 268, 1, COL_UI_BORDER_DIM);
            } else if (138..156).contains(&y) {
                let d1 = tr_ui(lang, UiKey::BossDefeatedDesc1);
                let w1 = measure_text_px(lang, d1);
                draw_utf8_line(line, y, ((320 - w1) / 2).max(22), 138, 300, d1, lang, COL_TEXT, Some(COL_SHADOW));
            } else if (164..182).contains(&y) {
                let d2 = tr_ui(lang, UiKey::BossDefeatedDesc2);
                let w2 = measure_text_px(lang, d2);
                draw_utf8_line(line, y, ((320 - w2) / 2).max(22), 164, 300, d2, lang, 0x5FBF, Some(COL_SHADOW));
            } else if (204..221).contains(&y) && (self.frame_tick / 16) & 1 == 0 {
                let cont = tr_ui(lang, UiKey::AbilityContinue);
                let cw = measure_text_px(lang, cont);
                draw_utf8_line(line, y, (320 - cw) / 2, 204, 296, cont, lang, COL_TEXT_GOLD, None);
            }
            return;
        }
        let (name_k, d1_k, d2_k) = if ab == ABILITY_FLAME {
            (UiKey::AbilityFlameName, UiKey::AbilityFlameDesc1, UiKey::AbilityFlameDesc2)
        } else if ab == ABILITY_FEATHER {
            (UiKey::AbilityFeatherName, UiKey::AbilityFeatherDesc1, UiKey::AbilityFeatherDesc2)
        } else if ab == ABILITY_BOOTS {
            (UiKey::AbilityBootsName, UiKey::AbilityBootsDesc1, UiKey::AbilityBootsDesc2)
        } else {
            (UiKey::AbilitySwordName, UiKey::AbilityFlameDesc1, UiKey::AbilityContinue)
        };

        if (99..117).contains(&y) {
            let prefix = tr_ui(lang, UiKey::AbilityAcquiredPrefix);
            let aname = tr_ui(lang, name_k);
            let pw = measure_text_px(lang, prefix);
            let aw = measure_text_px(lang, aname);
            let total_w = 14 + pw + 8 + aw;
            let sx = ((320 - total_w) / 2).max(24);
            if ab == ABILITY_FLAME {
                draw_icon_line(line, y, sx, 104, &ICON_FLAME, 0xFD20);
            } else if ab == ABILITY_FEATHER {
                draw_icon_line(line, y, sx, 104, &ICON_FEATHER, 0x5FBF);
            } else if ab == ABILITY_BOOTS {
                draw_icon_line(line, y, sx, 104, &ICON_BOOTS, 0x67E8);
            } else {
                draw_icon_line(line, y, sx, 104, &ICON_SWORD, 0xE71C);
            }
            draw_utf8_line(line, y, sx + 14, 99, 296, prefix, lang, COL_TEXT, Some(COL_SHADOW));
            draw_utf8_line(line, y, (sx + 14 + pw + 8).max(24), 99, 296, aname, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        } else if y == 124 || y == 194 {
            fill_rect_line(line, y, 26, y, 268, 1, COL_UI_BORDER_DIM);
        } else if (138..156).contains(&y) {
            draw_utf8_line(line, y, 22, 138, 300, tr_ui(lang, d1_k), lang, COL_TEXT, Some(COL_SHADOW));
        } else if (164..182).contains(&y) {
            draw_utf8_line(line, y, 22, 164, 300, tr_ui(lang, d2_k), lang, 0x5FBF, Some(COL_SHADOW));
        } else if (204..221).contains(&y) && (self.frame_tick / 16) & 1 == 0 {
            let cont = tr_ui(lang, UiKey::AbilityContinue);
            let cw = measure_text_px(lang, cont);
            draw_utf8_line(line, y, (320 - cw) / 2, 204, 296, cont, lang, COL_TEXT_GOLD, None);
        }
    }

    /// Native 320x320 Title Screen: towering dark-fantasy citadel skyline, crescent moon & RPG menu.
    fn render_title_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        let sky = rgb565_lerp(0x0823, 0x4107, y, VIEW_H as i32);
        line.fill(sky);

        // Starfield across upper twilight sky
        if y < 168 && (y * 29) % 13 == 0 {
            let sx = ((y * 73 + 19) % 312) as usize;
            if sx < VIEW_W {
                line[sx] = if ((self.frame_tick / 18) as i32 + y) & 1 == 0 { 0xFFFF } else { 0x9CD3 };
            }
        }
        // Crescent Moon positioned visibly between Crest Banner (y=82) and Menu (y=114)
        let dy = y - 98;
        if dy.abs() <= 13 {
            for px in 271..=299 {
                let dx = px - 285;
                let cx = px - 280;
                let cy = dy + 2;
                if dx * dx + dy * dy <= 169 && cx * cx + cy * cy > 118 && px >= 0 && (px as usize) < VIEW_W {
                    line[px as usize] = if dx > 2 { 0xFFE8 } else { 0xFEA8 };
                }
            }
        }
        // Dramatic Gothic Sanctuary Citadel & mountain range (only starts at y >= 108!)
        if y >= 108 {
            let mut ridge = 0i32;
            for x in 0..VIEW_W {
                let xi = x as i32;
                let spire = if (xi - 266).abs() < 20 {
                    108 + (xi - 266).abs() * 3
                } else if (xi - 238).abs() < 11 {
                    138 + (xi - 238).abs() * 2
                } else if (xi - 294).abs() < 11 {
                    142 + (xi - 294).abs() * 2
                } else if (xi - 46).abs() < 28 {
                    154 + (xi - 46).abs()
                } else {
                    204 + (ridge - 7).abs() * 2
                };
                ridge += 3;
                if ridge >= 15 { ridge -= 15; }
                if y >= spire {
                    line[x] = if y >= 264 {
                        0x0842
                    } else if y == spire {
                        0x526A
                    } else {
                        0x2127
                    };
                    if (xi == 265 || xi == 266 || xi == 238 || xi == 38 || xi == 54)
                        && (y == 168 || y == 169 || y == 196 || y == 197 || y == 224 || y == 225)
                    {
                        line[x] = 0xFEA0;
                    }
                }
            }
        }

        // Ornate Gold Crest Banner with 2x shaded medieval gold serif title (y = 14..86)
        if y >= 14 && y < 86 {
            draw_window_line(line, y, 14, 14, 292, 72);
            // Crossed golden sword emblems symmetrically flanking the title
            draw_icon_line(line, y, 76, 29, &ICON_SWORD, 0xFFE8);
            draw_icon_line(line, y, 236, 29, &ICON_SWORD, 0xFFE8);
            draw_gold_title_line(line, y, 95, 25, "LITTLESORCERY");
            fill_rect_line(line, y, 36, 48, 248, 1, COL_UI_BORDER_DIM);
            if y >= 55 && y < 74 {
                let title = tr_scen(lang, scenario, scenario.header.title_str);
                let tw = measure_text_px(lang, title).min(272);
                let tx = 14 + (292 - tw) / 2;
                draw_utf8_line(line, y, tx, 56, 298, title, lang, COL_TEXT, Some(COL_SHADOW));
            }
        }

        // 5-item spacious RPG Menu Window (y = 114..242)
        if y >= 114 && y < 242 {
            draw_window_line(line, y, 50, 114, 220, 128);
            for idx in 0..5usize {
                let ry = 124 + idx as i32 * 22;
                if y < ry || y >= ry + 20 {
                    continue;
                }
                let key = match idx {
                    0 => UiKey::MenuNewGame,
                    1 => UiKey::MenuContinue,
                    2 => UiKey::MenuScenarios,
                    3 => UiKey::MenuLanguage,
                    _ => UiKey::MenuOptions,
                };
                let label = tr_ui(lang, key);
                let sel = engine.menu_cursor as usize == idx;
                let enabled = idx != 1 || engine.has_save_loaded;
                if sel {
                    fill_rect_line(line, y, 58, ry, 204, 20, 0x294A);
                    draw_text_line(line, y, 63, ry + 6, ">", COL_TEXT_GOLD, None);
                }
                let col = if !enabled {
                    0x528A
                } else if sel {
                    COL_TEXT_GOLD
                } else {
                    COL_TEXT
                };
                draw_utf8_line(line, y, 74, ry + 2, 262, label, lang, col, Some(COL_SHADOW));
            }
        }

        // Bottom Controls & SDK Footer Bar (y = 268..312)
        if y >= 268 && y < 312 {
            draw_window_line(line, y, 16, 268, 288, 44);
            if y >= 278 && y < 286 {
                let ctrl = tr_ui(lang, UiKey::TitleControls);
                let cw = measure_text_px(None, ctrl);
                draw_text_line(line, y, ((320 - cw) / 2).max(22), 278, ctrl, COL_TEXT, Some(COL_SHADOW));
            }
            draw_text_line(line, y, 40, 294, "BK/ESC:EXIT  PICOCALC 320x320  SDK 0.1", 0x9CD3, None);
        }
    }

    /// Full 320x320 Language Select Screen showing English / 日本語 / Tiếng Việt in native scripts.
    fn render_language_select_line(
        &self,
        engine: &Engine,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(rgb565_lerp(0x0823, 0x1885, y, VIEW_H as i32));
        if y < 44 || y >= 276 {
            return;
        }
        draw_window_line(line, y, 22, 44, 276, 232);
        if (54..71).contains(&y) {
            draw_utf8_line(line, y, 34, 54, 168, tr_ui(lang, UiKey::LangTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            let hint = tr_ui(lang, UiKey::LangHint);
            let hw = measure_text_px(lang, hint).min(144);
            draw_utf8_line(line, y, 286 - hw, 54, 290, hint, lang, COL_TEXT_DIM, None);
            return;
        }
        if y == 76 || y == 206 {
            fill_rect_line(line, y, 32, y, 256, 1, COL_UI_BORDER_DIM);
            return;
        }
        if (92..188).contains(&y) {
            let active_idx = builtin_lang_index(engine.rpg.lang_code);
            for idx in 0..BUILTIN_LANG_COUNT {
                let ry = 92 + idx as i32 * 34;
                if y < ry || y >= ry + 26 {
                    continue;
                }
                let sel = usize::from(engine.menu_cursor) == idx;
                if sel {
                    fill_rect_line(line, y, 38, ry, 244, 26, 0x294A);
                    draw_text_line(line, y, 45, ry + 10, ">", COL_TEXT_GOLD, None);
                }
                let native = builtin_lang_native_name(idx);
                draw_utf8_line(
                    line, y, 62, ry + 5, 252, native, lang,
                    if sel { COL_TEXT_GOLD } else { COL_TEXT }, Some(COL_SHADOW),
                );
                if idx == active_idx {
                    draw_utf8_line(line, y, 258, ry + 5, 278, tr_ui(lang, UiKey::LangActive), lang, 0x67E8, None);
                }
                return;
            }
            return;
        }
        if (218..226).contains(&y) {
            draw_text_line(line, y, 56, 218, "EN / JA / VI  (.LSL LANG PACKS)", 0x5FBF, None);
        } else if (236..252).contains(&y) {
            draw_utf8_line(line, y, 36, 236, 286, tr_ui(lang, UiKey::CreditsFont), lang, COL_TEXT_DIM, None);
        } else if (254..270).contains(&y) {
            let tr_name = lang.map_or("Siska Tech Lab.", |l| l.translator());
            draw_utf8_line(line, y, 36, 254, 286, tr_name, lang, COL_TEXT_DIM, None);
        }
    }

    /// Full 320x320 Options & PicoCalc Controls screen (includes Return to Title when in-game).
    fn render_options_line(
        &self,
        engine: &Engine,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(rgb565_lerp(0x0823, 0x1885, y, VIEW_H as i32));
        if y < 40 || y >= 280 {
            return;
        }
        draw_window_line(line, y, 16, 40, 288, 240);
        if (50..67).contains(&y) {
            draw_utf8_line(line, y, 28, 50, 148, tr_ui(lang, UiKey::OptionsTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            let hint = tr_ui(lang, UiKey::OptionsBackHint);
            let hw = measure_text_px(lang, hint).min(168);
            draw_utf8_line(line, y, 294 - hw, 50, 298, hint, lang, COL_TEXT_DIM, None);
            return;
        }
        if y == 72 || y == 188 {
            fill_rect_line(line, y, 24, y, 272, 1, COL_UI_BORDER_DIM);
            return;
        }

        // Row 0: FM Audio ON/OFF (y = 78..102)
        let r0 = 78;
        if y >= r0 && y < r0 + 24 {
            if engine.menu_cursor == 0 {
                fill_rect_line(line, y, 26, r0, 268, 24, 0x294A);
                draw_text_line(line, y, 32, r0 + 9, ">", COL_TEXT_GOLD, None);
            }
            draw_utf8_line(line, y, 44, r0 + 4, 200, tr_ui(lang, UiKey::OptionsSound), lang, COL_TEXT, Some(COL_SHADOW));
            let snd = tr_ui(lang, if engine.audio_muted { UiKey::OptionsOff } else { UiKey::OptionsOn });
            draw_utf8_line(
                line, y, 206, r0 + 4, 290, snd, lang,
                if engine.audio_muted { 0xFA00 } else { 0x67E8 }, Some(COL_SHADOW),
            );
            return;
        }

        // Row 1: Language (y = 104..128)
        let r1 = 104;
        if y >= r1 && y < r1 + 24 {
            if engine.menu_cursor == 1 {
                fill_rect_line(line, y, 26, r1, 268, 24, 0x294A);
                draw_text_line(line, y, 32, r1 + 9, ">", COL_TEXT_GOLD, None);
            }
            draw_utf8_line(line, y, 44, r1 + 4, 184, tr_ui(lang, UiKey::OptionsLanguage), lang, COL_TEXT, Some(COL_SHADOW));
            let cur_lang = builtin_lang_native_name(builtin_lang_index(engine.rpg.lang_code));
            draw_utf8_line(line, y, 188, r1 + 4, 292, cur_lang, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            return;
        }

        // Row 2: Credits (y = 130..154)
        let r2 = 130;
        if y >= r2 && y < r2 + 24 {
            if engine.menu_cursor == 2 {
                fill_rect_line(line, y, 26, r2, 268, 24, 0x294A);
                draw_text_line(line, y, 32, r2 + 9, ">", COL_TEXT_GOLD, None);
            }
            draw_utf8_line(line, y, 44, r2 + 4, 286, tr_ui(lang, UiKey::OptionsCredits), lang, COL_TEXT, Some(COL_SHADOW));
            return;
        }

        // Row 3: Return to Title (only when opened during gameplay; y = 156..180)
        let r3 = 156;
        if engine.lang_return_mode == ScreenMode::Playing && y >= r3 && y < r3 + 24 {
            if engine.menu_cursor == 3 {
                fill_rect_line(line, y, 26, r3, 268, 24, 0x294A);
                draw_text_line(line, y, 32, r3 + 9, ">", COL_TEXT_GOLD, None);
            }
            let col = if engine.menu_cursor == 3 { COL_TEXT_GOLD } else { 0xFC86 };
            draw_utf8_line(line, y, 44, r3 + 4, 286, tr_ui(lang, UiKey::OptionsReturnTitle), lang, col, Some(COL_SHADOW));
            return;
        }

        if (198..215).contains(&y) {
            draw_utf8_line(line, y, 24, 198, 298, tr_ui(lang, UiKey::OptionsControls), lang, 0x5FBF, None);
        } else if (224..232).contains(&y) {
            draw_text_line(line, y, 28, 224, "ARROWS:MOVE/TALK  ENTER/TAB:MENU", COL_TEXT_DIM, None);
        } else if (240..248).contains(&y) {
            draw_text_line(line, y, 28, 240, "TITLE + BK/ESC: EXIT TO LAUNCHER", 0x9CD3, None);
        } else if (256..264).contains(&y) {
            draw_text_line(line, y, 28, 256, "DISPLAY: 320x320 RGB565  8CH FM", COL_TEXT_DIM, None);
        }
    }

    /// Full 320x320 Credits & License Attribution Screen.
    fn render_credits_line(
        &self,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(rgb565_lerp(0x0823, 0x1885, y, VIEW_H as i32));
        if y < 44 || y >= 276 {
            return;
        }
        draw_window_line(line, y, 16, 44, 288, 232);
        for [mx, my, w, h] in MARK {
            fill_rect_line(line, y, 238 + i32::from(mx), 134 + i32::from(my), i32::from(w), i32::from(h), 0x66B7);
        }
        if (54..71).contains(&y) {
            draw_utf8_line(line, y, 28, 54, 292, tr_ui(lang, UiKey::CreditsTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        } else if y == 76 || y == 192 {
            fill_rect_line(line, y, 24, y, 272, 1, COL_UI_BORDER_DIM);
        } else if (88..105).contains(&y) {
            draw_utf8_line(line, y, 28, 88, 294, tr_ui(lang, UiKey::CreditsEngine), lang, COL_TEXT, Some(COL_SHADOW));
        } else if (114..131).contains(&y) {
            draw_utf8_line(line, y, 28, 114, 294, tr_ui(lang, UiKey::CreditsFont), lang, 0x5FBF, None);
        } else if (140..157).contains(&y) {
            draw_utf8_line(line, y, 28, 140, 150, tr_ui(lang, UiKey::CreditsTranslator), lang, COL_TEXT_DIM, None);
        } else if (160..177).contains(&y) {
            let tr_name = lang.map_or("Siska Tech Lab.", |l| l.translator());
            draw_utf8_line(line, y, 28, 160, 230, tr_name, lang, COL_TEXT_GOLD, None);
        } else if (206..214).contains(&y) {
            draw_text_line(line, y, 28, 206, "FM SYNTH: LITTLESORCERY-FM (8CH RUST)", COL_TEXT_DIM, None);
        } else if (224..232).contains(&y) {
            draw_text_line(line, y, 28, 224, "FONT BASE: GNU UNIFONT-JP (OFL-1.1)", COL_TEXT_DIM, None);
        } else if (242..250).contains(&y) {
            draw_text_line(line, y, 28, 242, "TARGET: PICOCALC RP2350 320x320", COL_TEXT_DIM, None);
        }
    }

    /// Full 320x320 Scenario Archive Screen with 3-line wrapped description.
    fn render_scenario_select_line(
        &self,
        _engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(rgb565_lerp(0x0823, 0x1885, y, VIEW_H as i32));
        if y < 24 || y >= 296 {
            return;
        }
        draw_window_line(line, y, 12, 24, 296, 272);
        if (34..51).contains(&y) {
            draw_utf8_line(line, y, 22, 34, 176, tr_ui(lang, UiKey::ScenSelectTitle), lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            let hint = tr_ui(lang, UiKey::ScenSelectHint);
            let hw = measure_text_px(lang, hint).min(144);
            draw_utf8_line(line, y, 298 - hw, 34, 300, hint, lang, COL_TEXT_DIM, None);
            return;
        }
        if y == 56 || y == 250 {
            fill_rect_line(line, y, 20, y, 280, 1, COL_UI_BORDER_DIM);
            return;
        }

        // Highlighted scenario card (y = 66..182)
        if (66..182).contains(&y) {
            fill_rect_line(line, y, 20, 66, 280, 116, 0x2128);
            if (72..89).contains(&y) {
                draw_text_line(line, y, 25, 76, ">", COL_TEXT_GOLD, None);
                let title = tr_scen(lang, scenario, scenario.header.title_str);
                draw_utf8_line(line, y, 36, 72, 294, title, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            } else if (94..111).contains(&y) {
                let by_lbl = tr_ui(lang, UiKey::ScenSelectBy);
                let bw = measure_text_px(lang, by_lbl);
                draw_utf8_line(line, y, 36, 94, 112, by_lbl, lang, COL_TEXT_DIM, None);
                let author = tr_scen(lang, scenario, scenario.header.author_str);
                draw_utf8_line(line, y, 40 + bw, 94, 294, author, lang, COL_TEXT, None);
            } else if y == 115 {
                fill_rect_line(line, y, 36, 115, 254, 1, COL_UI_BORDER_DIM);
            } else if y >= 121 && y < 178 {
                let di = ((y - 121) / 19) as usize;
                let ry = 121 + (di as i32) * 19;
                if di < 3 && y < ry + 16 {
                    let desc = tr_scen(lang, scenario, scenario.header.desc_str);
                    let (dlines, dn) = wrap_text::<3>(lang, desc, 256);
                    if di < dn {
                        draw_utf8_line(line, y, 36, ry, 294, dlines[di], lang, 0xCE79, None);
                    }
                }
            }
            return;
        }

        // Metadata section (y = 194..236)
        if (194..211).contains(&y) {
            let id_lbl = tr_ui(lang, UiKey::ScenSelectId);
            let idw = measure_text_px(lang, id_lbl);
            draw_utf8_line(line, y, 24, 194, 96, id_lbl, lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 28 + idw, 199, scenario.scenario_id_str(), COL_TEXT, None);
        } else if (218..235).contains(&y) {
            let mut buf = [0u8; 6];
            let rm_lbl = tr_ui(lang, UiKey::ScenSelectRooms);
            let rmw = measure_text_px(lang, rm_lbl);
            draw_utf8_line(line, y, 24, 218, 126, rm_lbl, lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 28 + rmw, 223, format_u16(scenario.room_count(), &mut buf), COL_TEXT_GOLD, None);

            let ar_lbl = tr_ui(lang, UiKey::ScenSelectAreas);
            let arw = measure_text_px(lang, ar_lbl);
            draw_utf8_line(line, y, 160, 218, 252, ar_lbl, lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 164 + arw, 223, format_u16(scenario.area_count(), &mut buf), COL_TEXT_GOLD, None);
        } else if (260..277).contains(&y) {
            draw_utf8_line(line, y, 24, 260, 296, tr_ui(lang, UiKey::ScenSelectSdNote), lang, 0x5FBF, None);
        }
    }

    fn render_gameover_line(&self, lang: Option<LangPack<'_>>, y: i32, line: &mut [u16; VIEW_W]) {
        line.fill(rgb565_lerp(0x2802, 0x0800, y, VIEW_H as i32));
        if y < 92 || y >= 228 {
            return;
        }
        draw_window_line(line, y, 28, 92, 264, 136);
        if (108..125).contains(&y) {
            let title = tr_ui(lang, UiKey::GameOverTitle);
            let tw = measure_text_px(lang, title);
            draw_utf8_line(line, y, (320 - tw) / 2, 108, 284, title, lang, 0xFA00, Some(COL_SHADOW));
        } else if y == 134 {
            fill_rect_line(line, y, 42, 134, 236, 1, COL_UI_BORDER_DIM);
        } else if (150..167).contains(&y) {
            let p1 = tr_ui(lang, UiKey::GameOverPrompt);
            let p1w = measure_text_px(lang, p1);
            draw_utf8_line(line, y, (320 - p1w) / 2, 150, 284, p1, lang, COL_TEXT, Some(COL_SHADOW));
        } else if (178..195).contains(&y) {
            let p2 = tr_ui(lang, UiKey::GameOverSub);
            let p2w = measure_text_px(lang, p2);
            draw_utf8_line(line, y, (320 - p2w) / 2, 178, 284, p2, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        }
    }

    fn render_clear_line(
        &self,
        engine: &Engine,
        scenario: &Scenario<'_>,
        lang: Option<LangPack<'_>>,
        y: i32,
        line: &mut [u16; VIEW_W],
    ) {
        line.fill(rgb565_lerp(0x1088, 0x41CA, y, VIEW_H as i32));
        if y < 22 || y >= 298 {
            return;
        }
        draw_window_line(line, y, 16, 22, 288, 276);
        if (34..51).contains(&y) {
            let hdr = tr_ui(lang, UiKey::ClearTitle);
            let hw = measure_text_px(lang, hdr);
            draw_utf8_line(line, y, (320 - hw) / 2, 34, 296, hdr, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
            return;
        }
        if (56..73).contains(&y) {
            let title = tr_scen(lang, scenario, scenario.header.title_str);
            let tw = measure_text_px(lang, title).min(268);
            draw_utf8_line(line, y, (320 - tw) / 2, 56, 296, title, lang, COL_TEXT, Some(COL_SHADOW));
            return;
        }

        // Lightweight Dawn Over the Restored Sanctuary pixel-art vista (x = 28..292, y = 80..148)
        if y >= 80 && y < 148 {
            fill_rect_line(line, y, 28, 80, 264, 68, COL_UI_BORDER);
            if y >= 81 && y < 147 {
                let vy = y - 81; // 0..66
                let dawn_sky = if vy < 38 {
                    rgb565_lerp(0x214A, 0xFC86, vy, 38)
                } else {
                    rgb565_lerp(0xFD48, 0x8244, vy - 38, 28)
                };
                line[29..291].fill(dawn_sky);
                // Rising golden sun disc + horizon glow (center x=160, vy=38)
                let sdy = vy - 38;
                if sdy.abs() <= 16 {
                    for x in 140..=180usize {
                        let sdx = x as i32 - 160;
                        let r2 = sdx * sdx + sdy * sdy;
                        if r2 <= 169 && vy <= 42 {
                            line[x] = if r2 <= 81 { 0xFFF4 } else { 0xFEA6 };
                        }
                    }
                }
                // Distant sunlit mountain ridge, peaceful village cottages (left) & restored Sanctuary spire (right)
                for x in 29..291usize {
                    let xi = x as i32;
                    let ridge = if (xi - 242).abs() < 16 {
                        16 + (xi - 242).abs() * 2 // Restored Sanctuary spire
                    } else if (xi - 222).abs() < 8 {
                        30 + (xi - 222).abs() * 2
                    } else if (xi - 72).abs() < 18 {
                        38 + ((xi - 72).abs() >> 1) // Village gabled cottage
                    } else if (xi - 102).abs() < 14 {
                        40 + ((xi - 102).abs() >> 1)
                    } else {
                        44 + (((xi * 5) & 15) - 8).abs() / 2
                    };
                    if vy >= ridge {
                        line[x] = if vy >= 54 {
                            0x10A4
                        } else if vy == ridge {
                            0xB466 // golden sunrise rim light!
                        } else {
                            0x2126
                        };
                        if (xi == 70 || xi == 74 || xi == 100 || xi == 242) && (vy == 48 || vy == 49) {
                            line[x] = 0xFFE8;
                        }
                    }
                }
            }
            return;
        }

        if (160..177).contains(&y) {
            let mut buf = [0u8; 6];
            let secs = (engine.rpg.play_ticks / 60).min(5999) as u16;
            let mins = secs / 60;
            let rem_s = secs % 60;
            draw_utf8_line(line, y, 36, 160, 186, tr_ui(lang, UiKey::ClearTime), lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 192, 165, format_u16(mins, &mut buf), COL_TEXT_GOLD, None);
            draw_text_line(line, y, 210, 165, "M", COL_TEXT_DIM, None);
            draw_text_line(line, y, 222, 165, format_u16(rem_s, &mut buf), COL_TEXT_GOLD, None);
            draw_text_line(line, y, 240, 165, "S", COL_TEXT_DIM, None);
        } else if (188..205).contains(&y) {
            let mut buf = [0u8; 6];
            let mut visited = 0u16;
            for r in 0..scenario.room_count() {
                if engine.rpg.is_room_visited(r as u8) {
                    visited += 1;
                }
            }
            let pct = (visited * 100) / scenario.room_count().max(1);
            draw_utf8_line(line, y, 36, 188, 186, tr_ui(lang, UiKey::ClearMap), lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 192, 193, format_u16(pct, &mut buf), COL_TEXT_GOLD, None);
            draw_text_line(line, y, 214, 193, "%", COL_TEXT_GOLD, None);
        } else if (216..233).contains(&y) {
            let mut buf = [0u8; 6];
            draw_utf8_line(line, y, 36, 216, 186, tr_ui(lang, UiKey::ClearFoes), lang, COL_TEXT_DIM, None);
            draw_text_line(line, y, 192, 221, format_u16(engine.rpg.enemies_defeated, &mut buf), COL_TEXT_GOLD, None);
        } else if y == 248 {
            fill_rect_line(line, y, 28, 248, 264, 1, COL_UI_BORDER_DIM);
        } else if (262..279).contains(&y) {
            let pr = tr_ui(lang, UiKey::ClearPrompt);
            let prw = measure_text_px(lang, pr);
            draw_utf8_line(line, y, (320 - prw) / 2, 262, 296, pr, lang, COL_TEXT_GOLD, Some(COL_SHADOW));
        }
    }
}
