//! Human-readable JSON scenario -> validated compact `LSC1` binary compiler (LS-4, LS-10).

use crate::art::{build_palettes, build_sprites, build_tileset, rgb565};
use crate::json::Json;
use crate::music::{build_default_audio_bank, compile_ost_json};
use crate::portraits::{encode_portrait_record, load_px_file};
use std::path::Path;
use littlesorcery_engine::format::{
    CRC_OFFSET, ENGINE_VERSION_MAJOR, ENGINE_VERSION_MINOR, EnemyKind, EventAction, EventCond,
    HEADER_BYTES, ItemKind, LSC_FORMAT_MAJOR, LSC_FORMAT_MINOR, LSC_MAGIC, NONE_U8, NONE_U16,
    PORTRAIT_SEC_HEADER_OFF, ROOM_HEADER_BYTES, SEC_AREAS, SEC_AUDIO, SEC_BOSSES, SEC_DIALOGUES,
    SEC_EVENTS, SEC_ITEMS, SEC_PALETTES, SEC_QUESTS, SEC_ROOMS, SEC_SPAWNS, SEC_SPRITES,
    SEC_STRINGS, SEC_TILES, SEC_TRANSITIONS, SECTION_COUNT, Scenario, SpawnKind, TileKind,
};
use littlesorcery_engine::types::{
    ABILITY_BOOTS, ABILITY_FEATHER, ABILITY_FLAME, ABILITY_SWORD, crc32,
};

pub struct CompileReport {
    pub total_bytes: usize,
    pub section_sizes: [(&'static str, usize); SECTION_COUNT],
    pub portrait_count: usize,
    pub portrait_bytes: usize,
}

struct StringPool {
    items: Vec<String>,
}

impl StringPool {
    fn new() -> Self {
        Self { items: Vec::new() }
    }

    fn intern(&mut self, s: &str) -> u16 {
        if let Some(pos) = self.items.iter().position(|x| x == s) {
            return pos as u16;
        }
        let id = self.items.len() as u16;
        self.items.push(s.to_string());
        id
    }

    fn encode(&self) -> Vec<u8> {
        let count = self.items.len();
        let mut out = Vec::new();
        out.extend_from_slice(&(count as u16).to_le_bytes());
        let mut blob_off = 2 + count * 4;
        for s in &self.items {
            out.extend_from_slice(&(blob_off as u16).to_le_bytes());
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            blob_off += s.len();
        }
        for s in &self.items {
            out.extend_from_slice(s.as_bytes());
        }
        out
    }
}

fn parse_ability_mask(v: &Json) -> Result<u8, String> {
    match v {
        Json::Int(n) => Ok(*n as u8),
        Json::Str(s) => Ok(ability_bit(s)?),
        Json::Array(arr) => {
            let mut m = 0u8;
            for item in arr {
                m |= ability_bit(item.as_str()?)?;
            }
            Ok(m)
        }
        Json::Null => Ok(0),
        _ => Err("invalid ability mask".into()),
    }
}

fn ability_bit(name: &str) -> Result<u8, String> {
    match name {
        "" | "none" => Ok(0),
        "sword" => Ok(ABILITY_SWORD),
        "flame" => Ok(ABILITY_FLAME),
        "feather" => Ok(ABILITY_FEATHER),
        "boots" => Ok(ABILITY_BOOTS),
        _ => Err(format!("unknown ability '{name}'")),
    }
}

fn parse_color(v: &Json) -> Result<u16, String> {
    match v {
        Json::Int(n) => Ok(*n as u16),
        Json::Array(arr) if arr.len() == 3 => Ok(rgb565(
            arr[0].as_i64()? as u8,
            arr[1].as_i64()? as u8,
            arr[2].as_i64()? as u8,
        )),
        _ => Err("color must be u16 or [r,g,b]".into()),
    }
}

fn ascii_tile_for_style(parallax_style: u8, ch: u8) -> (u8, TileKind) {
    let base: u8 = match parallax_style {
        1 => 16, // Whispering Woods
        2 => 22, // Forgotten Aqueduct
        3 => 28, // Ancient Sanctuary / Crypt
        4 => 34, // Guardian Chamber / Ember Vault
        _ => 0,  // Frontier Village
    };
    if base > 0 {
        match ch {
            b'#' => return (base, TileKind::Solid),
            b'=' => return (base + 1, TileKind::Solid),
            b'|' => return (base + 2, TileKind::Solid),
            b'-' => return (base + 3, TileKind::OneWay),
            b'L' => return (base + 4, TileKind::Decoration),
            b'A' => return (base + 5, TileKind::Decoration),
            _ => {}
        }
    }
    match ch {
        b'.' | b' ' => (0, TileKind::Empty),
        b'#' => (1, TileKind::Solid),
        b'=' => (2, TileKind::Solid),
        b'|' => (3, TileKind::Solid),
        b'-' => (4, TileKind::OneWay),
        b'C' => (5, TileKind::CrackedWall),
        b'B' => (6, TileKind::BrambleGate),
        b'^' => (7, TileKind::HazardSpikes),
        b'~' => (8, TileKind::Water),
        b'w' => (9, TileKind::Water),
        b'D' => (10, TileKind::LockedDoor),
        b'L' => (11, TileKind::Decoration),
        b'A' => (12, TileKind::Decoration),
        b'P' => (13, TileKind::Solid),
        b'v' => (14, TileKind::Decoration),
        b'S' => (15, TileKind::Solid),
        _ => (0, TileKind::Empty),
    }
}

fn parse_spawn_kind(s: &str) -> Result<SpawnKind, String> {
    match s {
        "enemy" => Ok(SpawnKind::Enemy),
        "npc" => Ok(SpawnKind::Npc),
        "chest" => Ok(SpawnKind::Chest),
        "ability_shrine" => Ok(SpawnKind::AbilityShrine),
        "door" => Ok(SpawnKind::DoorTrigger),
        "checkpoint" => Ok(SpawnKind::Checkpoint),
        "lever" => Ok(SpawnKind::Lever),
        "boss" => Ok(SpawnKind::Boss),
        "event_trigger" => Ok(SpawnKind::EventTrigger),
        _ => Err(format!("unknown spawn kind '{s}'")),
    }
}

fn parse_enemy_kind(s: &str) -> Result<u8, String> {
    Ok(match s {
        "slime" => EnemyKind::ForestSlime as u8,
        "bat" => EnemyKind::ThornBat as u8,
        "golem" => EnemyKind::MossGolem as u8,
        "wisp" => EnemyKind::AqueductWisp as u8,
        "sentinel" => EnemyKind::SanctuarySentinel as u8,
        "bramble_warden" => EnemyKind::BrambleWarden as u8,
        "sanctuary_aegis" => EnemyKind::SanctuaryAegis as u8,
        _ => return Err(format!("unknown enemy kind '{s}'")),
    })
}

fn parse_edge(s: &str) -> Result<u8, String> {
    match s {
        "left" => Ok(0),
        "right" => Ok(1),
        "up" => Ok(2),
        "down" => Ok(3),
        "door" => Ok(4),
        _ => Err(format!("unknown edge '{s}'")),
    }
}

fn parse_cond(s: &str) -> Result<u8, String> {
    Ok(match s {
        "always" => EventCond::Always as u8,
        "flag_set" => EventCond::FlagSet as u8,
        "flag_clear" => EventCond::FlagClear as u8,
        "has_ability" => EventCond::HasAbility as u8,
        "has_item" => EventCond::HasItem as u8,
        "in_room" => EventCond::InRoom as u8,
        _ => return Err(format!("unknown event cond '{s}'")),
    })
}

fn parse_action(s: &str) -> Result<u8, String> {
    Ok(match s {
        "nop" => EventAction::Nop as u8,
        "set_flag" => EventAction::SetFlag as u8,
        "clear_flag" => EventAction::ClearFlag as u8,
        "give_item" => EventAction::GiveItem as u8,
        "give_ability" => EventAction::GiveAbility as u8,
        "start_dialogue" => EventAction::StartDialogue as u8,
        "heal_full" => EventAction::HealFull as u8,
        "unlock_gate" => EventAction::UnlockGate as u8,
        "warp_room" => EventAction::WarpRoom as u8,
        "clear_scenario" => EventAction::ClearScenario as u8,
        "spawn_enemy" => EventAction::SpawnEnemy as u8,
        "play_sfx" => EventAction::PlaySfx as u8,
        _ => return Err(format!("unknown event action '{s}'")),
    })
}

fn parse_item_kind(s: &str) -> Result<u8, String> {
    Ok(match s {
        "consumable_hp" => ItemKind::ConsumableHp as u8,
        "consumable_mp" => ItemKind::ConsumableMp as u8,
        "weapon" => ItemKind::Weapon as u8,
        "armor" => ItemKind::Armor as u8,
        "vitality_vessel" => ItemKind::VitalityVessel as u8,
        "aether_chalice" => ItemKind::AetherChalice as u8,
        "key_relic" => ItemKind::KeyRelic as u8,
        _ => return Err(format!("unknown item kind '{s}'")),
    })
}

/// Compile a JSON scenario string into a CRC32-verified `LSC1` binary buffer.
pub fn compile_scenario_json(src: &str, base_dir: Option<&Path>) -> Result<(Vec<u8>, CompileReport), String> {
    let root = Json::parse(src)?;
    let mut strings = StringPool::new();

    let id_str = root.req_str("id")?;
    if id_str.is_empty() || id_str.len() > 16 || !id_str.is_ascii() {
        return Err("scenario id must be 1..=16 ASCII bytes".into());
    }
    let mut scenario_id = [0u8; 16];
    scenario_id[..id_str.len()].copy_from_slice(id_str.as_bytes());

    let title_str = strings.intern(root.req_str("title")?);
    let author_str = strings.intern(root.req_str("author")?);
    let desc_str = strings.intern(root.req_str("description")?);

    let start = root.req("start")?;
    let start_room = start.req_u8("room")?;
    let start_x = start.req_u16("x")?;
    let start_y = start.req_u16("y")?;
    let start_abilities = parse_ability_mask(start.req("abilities")?)?;
    let start_hp = start.opt_u16("hp", 40)?;
    let start_mp = start.opt_u16("mp", 20)?;
    let start_atk = start.opt_u8("atk", 6)?;
    let start_def = start.opt_u8("def", 1)?;
    let clear_flag = root.opt_u16("clear_flag", NONE_U16)?;
    let title_bgm = root.opt_u8("title_bgm", 0)?;
    let victory_bgm = root.opt_u8("victory_bgm", 6)?;

    // Build palettes, tiles, sprites, audio (supports external JSON soundtrack & boss `.px` overrides!)
    let sec_palettes = build_palettes();
    let sec_tiles = build_tileset();
    let mut warden_override = None;
    let mut aegis_override = None;
    if let Some(bs) = root.get("boss_sprites") {
        if let Some(rel) = bs.get("warden").and_then(|v| v.as_str().ok()) {
            let p = base_dir.map_or_else(|| Path::new(rel).to_path_buf(), |d| d.join(rel));
            warden_override = Some(std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?);
        }
        if let Some(rel) = bs.get("aegis").and_then(|v| v.as_str().ok()) {
            let p = base_dir.map_or_else(|| Path::new(rel).to_path_buf(), |d| d.join(rel));
            aegis_override = Some(std::fs::read_to_string(&p).map_err(|e| format!("read {}: {e}", p.display()))?);
        }
    }
    let sec_sprites = build_sprites(warden_override.as_deref(), aegis_override.as_deref())?;
    let sec_audio = if let Some(mf) = root.get("music_file").and_then(|v| v.as_str().ok()) {
        let p = match base_dir {
            Some(d) => d.join(mf),
            None => Path::new(mf).to_path_buf(),
        };
        let msrc = std::fs::read_to_string(&p)
            .map_err(|e| format!("read music_file {}: {e}", p.display()))?;
        compile_ost_json(&msrc)?
    } else {
        build_default_audio_bank()
    };

    // Areas (track area_id -> parallax_style so each room uses its area-specific tileset!)
    let mut sec_areas = Vec::new();
    let mut area_styles: Vec<(u8, u8)> = Vec::new();
    for (idx, a) in root.req("areas")?.as_arr()?.iter().enumerate() {
        let name = strings.intern(a.req_str("name")?);
        let aid = a.opt_u8("id", idx as u8)?;
        let pstyle = a.req_u8("parallax")?;
        area_styles.push((aid, pstyle));
        sec_areas.push(aid);
        sec_areas.push(a.req_u8("palette")?);
        sec_areas.push(a.req_u8("bgm")?);
        sec_areas.push(pstyle);
        sec_areas.extend_from_slice(&name.to_le_bytes());
        sec_areas.extend_from_slice(&parse_color(a.req("sky_top")?)?.to_le_bytes());
        sec_areas.extend_from_slice(&parse_color(a.req("sky_bottom")?)?.to_le_bytes());
        sec_areas.extend_from_slice(&parse_color(a.req("hill_far")?)?.to_le_bytes());
        sec_areas.extend_from_slice(&parse_color(a.req("hill_near")?)?.to_le_bytes());
        sec_areas.extend_from_slice(&parse_color(a.req("accent")?)?.to_le_bytes());
    }

    // Rooms
    let rooms_arr = root.req("rooms")?.as_arr()?;
    let room_count = rooms_arr.len();
    let mut sec_rooms = Vec::new();
    sec_rooms.extend_from_slice(&(room_count as u16).to_le_bytes());
    sec_rooms.extend_from_slice(&0u16.to_le_bytes());
    let headers_start = sec_rooms.len();
    sec_rooms.resize(headers_start + room_count * ROOM_HEADER_BYTES, 0);

    for (idx, r) in rooms_arr.iter().enumerate() {
        let id = r.opt_u8("id", idx as u8)?;
        let area_id = r.req_u8("area")?;
        let pstyle = area_styles
            .iter()
            .find(|(aid, _)| *aid == area_id)
            .map(|(_, s)| *s)
            .unwrap_or(0);
        let map_x = r.req_u8("map_x")?;
        let map_y = r.req_u8("map_y")?;
        let flags = r.opt_u16("flags", 0)?;
        let name = strings.intern(r.req_str("name")?);
        let grid = r.req("grid")?.as_arr()?;
        let height = grid.len();
        if height == 0 {
            return Err(format!("room {id} has empty grid"));
        }
        let width = grid[0].as_str()?.len();
        let tiles_off = sec_rooms.len() as u32;
        let mut kinds = Vec::with_capacity(width * height);
        for row_v in grid {
            let row = row_v.as_str()?;
            if row.len() != width {
                return Err(format!("room {id} ragged row width"));
            }
            for &ch in row.as_bytes() {
                let (tid, kind) = ascii_tile_for_style(pstyle, ch);
                sec_rooms.push(tid);
                kinds.push(kind as u8);
            }
        }
        let kind_off = sec_rooms.len() as u32;
        sec_rooms.extend_from_slice(&kinds);

        let hb = headers_start + idx * ROOM_HEADER_BYTES;
        sec_rooms[hb] = id;
        sec_rooms[hb + 1] = area_id;
        sec_rooms[hb + 2] = width as u8;
        sec_rooms[hb + 3] = height as u8;
        sec_rooms[hb + 4] = map_x;
        sec_rooms[hb + 5] = map_y;
        sec_rooms[hb + 6..hb + 8].copy_from_slice(&flags.to_le_bytes());
        sec_rooms[hb + 8..hb + 10].copy_from_slice(&name.to_le_bytes());
        sec_rooms[hb + 10..hb + 12].copy_from_slice(&0u16.to_le_bytes());
        sec_rooms[hb + 12..hb + 16].copy_from_slice(&tiles_off.to_le_bytes());
        sec_rooms[hb + 16..hb + 20].copy_from_slice(&kind_off.to_le_bytes());
    }

    // Transitions
    let mut sec_transitions = Vec::new();
    for tr in root.req("transitions")?.as_arr()? {
        sec_transitions.push(tr.req_u8("from")?);
        sec_transitions.push(parse_edge(tr.req_str("edge")?)?);
        sec_transitions.push(tr.req_u8("to")?);
        let req_ab = tr
            .get("req_ability")
            .map(parse_ability_mask)
            .transpose()?
            .unwrap_or(0);
        sec_transitions.push(req_ab);
        sec_transitions.extend_from_slice(&tr.opt_u16("req_flag", NONE_U16)?.to_le_bytes());
        sec_transitions.extend_from_slice(&tr.opt_u16("src_x", 0)?.to_le_bytes());
        sec_transitions.extend_from_slice(&tr.opt_u16("src_y", 0)?.to_le_bytes());
        sec_transitions.extend_from_slice(&tr.req_u16("dst_x")? .to_le_bytes());
        sec_transitions.extend_from_slice(&tr.req_u16("dst_y")? .to_le_bytes());
        sec_transitions.push(tr.opt_u8("gate_id", NONE_U8)?);
        sec_transitions.push(0);
    }

    // Spawns
    let mut sec_spawns = Vec::new();
    for sp in root.req("spawns")?.as_arr()? {
        let kind = parse_spawn_kind(sp.req_str("kind")?)?;
        let subtype = match kind {
            SpawnKind::Enemy | SpawnKind::Boss => parse_enemy_kind(sp.req_str("subtype")?)?,
            SpawnKind::AbilityShrine => parse_ability_mask(sp.req("subtype")?)?,
            _ => sp.opt_u8("subtype", 0)?,
        };
        sec_spawns.push(sp.req_u8("room")?);
        sec_spawns.push(kind as u8);
        sec_spawns.push(subtype);
        sec_spawns.push(sp.opt_u8("id", 0)?);
        sec_spawns.extend_from_slice(&sp.req_u16("x")?.to_le_bytes());
        sec_spawns.extend_from_slice(&sp.req_u16("y")?.to_le_bytes());
        sec_spawns.extend_from_slice(&sp.opt_u16("param0", NONE_U16)?.to_le_bytes());
        sec_spawns.extend_from_slice(&sp.opt_u16("param1", 0)?.to_le_bytes());
        sec_spawns.extend_from_slice(&sp.opt_u16("req_flag", NONE_U16)?.to_le_bytes());
        sec_spawns.extend_from_slice(&sp.opt_u16("hide_flag", NONE_U16)?.to_le_bytes());
        sec_spawns.extend_from_slice(&0u32.to_le_bytes());
    }

    // Dialogues
    let mut sec_dialogues = Vec::new();
    for (idx, d) in root.req("dialogues")?.as_arr()?.iter().enumerate() {
        let id = d.opt_u16("id", idx as u16)?;
        let speaker = strings.intern(d.req_str("speaker")?);
        let l1 = strings.intern(d.req_str("line1")?);
        let l2 = strings.intern(d.get("line2").and_then(|v| v.as_str().ok()).unwrap_or(""));
        sec_dialogues.extend_from_slice(&id.to_le_bytes());
        sec_dialogues.extend_from_slice(&speaker.to_le_bytes());
        sec_dialogues.extend_from_slice(&l1.to_le_bytes());
        sec_dialogues.extend_from_slice(&l2.to_le_bytes());
        sec_dialogues.extend_from_slice(&d.opt_u16("alt_flag", NONE_U16)?.to_le_bytes());
        sec_dialogues.extend_from_slice(&d.opt_u16("next", NONE_U16)?.to_le_bytes());
        sec_dialogues.extend_from_slice(&d.opt_u16("on_finish_event", NONE_U16)?.to_le_bytes());
        sec_dialogues.extend_from_slice(&d.opt_u16("portrait", NONE_U16)?.to_le_bytes());
    }

    // Events
    let mut sec_events = Vec::new();
    for (idx, ev) in root.req("events")?.as_arr()?.iter().enumerate() {
        let id = ev.opt_u16("id", idx as u16)?;
        let cond = parse_cond(ev.get("cond").and_then(|v| v.as_str().ok()).unwrap_or("always"))?;
        let action = parse_action(ev.req_str("action")?)?;
        let cond_p = ev.opt_u16("cond_param", 0)?;
        let p0 = if action == EventAction::GiveAbility as u8 {
            u16::from(parse_ability_mask(ev.req("param0")?)?)
        } else {
            ev.opt_u16("param0", 0)?
        };
        sec_events.extend_from_slice(&id.to_le_bytes());
        sec_events.push(cond);
        sec_events.push(action);
        sec_events.extend_from_slice(&cond_p.to_le_bytes());
        sec_events.extend_from_slice(&p0.to_le_bytes());
        sec_events.extend_from_slice(&ev.opt_u16("param1", 0)?.to_le_bytes());
        sec_events.extend_from_slice(&ev.opt_u16("param2", 0)?.to_le_bytes());
        sec_events.extend_from_slice(&ev.opt_u16("next", NONE_U16)?.to_le_bytes());
        sec_events.extend_from_slice(&ev.opt_u16("once_flag", NONE_U16)?.to_le_bytes());
        sec_events.extend_from_slice(&0u32.to_le_bytes());
    }

    // Items
    let mut sec_items = Vec::new();
    for (idx, it) in root.req("items")?.as_arr()?.iter().enumerate() {
        let name = strings.intern(it.req_str("name")?);
        let desc = strings.intern(it.req_str("desc")?);
        sec_items.push(it.opt_u8("id", idx as u8)?);
        sec_items.push(parse_item_kind(it.req_str("kind")?)?);
        sec_items.extend_from_slice(&it.opt_u16("power", 0)?.to_le_bytes());
        sec_items.extend_from_slice(&it.opt_u16("sprite", 43)?.to_le_bytes());
        sec_items.extend_from_slice(&name.to_le_bytes());
        sec_items.extend_from_slice(&desc.to_le_bytes());
        sec_items.extend_from_slice(&[0u8; 6]);
    }

    // Quests
    let mut sec_quests = Vec::new();
    for (idx, q) in root.req("quests")?.as_arr()?.iter().enumerate() {
        let name = strings.intern(q.req_str("name")?);
        let hint = strings.intern(q.req_str("hint")?);
        sec_quests.push(q.opt_u8("id", idx as u8)?);
        sec_quests.push(0);
        sec_quests.extend_from_slice(&name.to_le_bytes());
        sec_quests.extend_from_slice(&q.opt_u16("start_flag", NONE_U16)?.to_le_bytes());
        sec_quests.extend_from_slice(&q.opt_u16("complete_flag", NONE_U16)?.to_le_bytes());
        sec_quests.extend_from_slice(&hint.to_le_bytes());
        sec_quests.extend_from_slice(&0u16.to_le_bytes());
    }

    // Bosses
    let mut sec_bosses = Vec::new();
    for b in root.req("bosses")?.as_arr()? {
        let name = strings.intern(b.req_str("name")?);
        let reward_ab = b
            .get("reward_ability")
            .map(parse_ability_mask)
            .transpose()?
            .unwrap_or(0);
        sec_bosses.push(parse_enemy_kind(b.req_str("kind")?)?);
        sec_bosses.push(b.req_u8("room")?);
        sec_bosses.extend_from_slice(&b.req_u16("max_hp")?.to_le_bytes());
        sec_bosses.push(b.req_u8("atk")?);
        sec_bosses.push(b.req_u8("def")?);
        sec_bosses.push(b.opt_u8("bgm", 5)?);
        sec_bosses.push(reward_ab);
        sec_bosses.extend_from_slice(&b.opt_u16("defeat_flag", NONE_U16)?.to_le_bytes());
        sec_bosses.extend_from_slice(&name.to_le_bytes());
        sec_bosses.extend_from_slice(&b.opt_u16("reward_event", NONE_U16)?.to_le_bytes());
        sec_bosses.extend_from_slice(&0u16.to_le_bytes());
    }

    // Optional data-driven 48x48 16-color NPC/Hero portraits (`SEC_PORTRAITS` at header 176..184)
    let mut sec_portraits = Vec::new();
    let mut portrait_count = 0usize;
    if let Some(p_arr) = root.get("portraits") {
        for p in p_arr.as_arr()? {
            let pid = p.req_u16("id")?;
            let mood = match p.get("mood").and_then(|v| v.as_str().ok()).unwrap_or("neutral") {
                "joy" | "happy" => 1,
                "worried" | "troubled" => 2,
                "serious" => 3,
                _ => 0,
            };
            let rel = p.req_str("file")?;
            let full_path = match base_dir {
                Some(d) => d.join(rel),
                None => Path::new(rel).to_path_buf(),
            };
            let parsed = load_px_file(&full_path)?;
            let rec = encode_portrait_record(pid, mood, &parsed);
            sec_portraits.extend_from_slice(&rec);
            portrait_count += 1;
        }
    }

    let sec_strings = strings.encode();

    let sections_data: [(&'static str, Vec<u8>); SECTION_COUNT] = [
        ("strings", sec_strings),
        ("palettes", sec_palettes),
        ("tiles", sec_tiles),
        ("sprites", sec_sprites),
        ("areas", sec_areas),
        ("rooms", sec_rooms),
        ("transitions", sec_transitions),
        ("spawns", sec_spawns),
        ("dialogues", sec_dialogues),
        ("events", sec_events),
        ("items", sec_items),
        ("quests", sec_quests),
        ("bosses", sec_bosses),
        ("audio", sec_audio),
    ];

    let mut out = vec![0u8; HEADER_BYTES];
    let mut section_sizes = [("", 0usize); SECTION_COUNT];
    for (i, (label, data)) in sections_data.iter().enumerate() {
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let off = out.len() as u32;
        let len = data.len() as u32;
        out.extend_from_slice(data);
        let dir = 64 + i * 8;
        out[dir..dir + 4].copy_from_slice(&off.to_le_bytes());
        out[dir + 4..dir + 8].copy_from_slice(&len.to_le_bytes());
        section_sizes[i] = (*label, data.len());
    }
    if !sec_portraits.is_empty() {
        while out.len() % 4 != 0 {
            out.push(0);
        }
        let poff = out.len() as u32;
        let plen = sec_portraits.len() as u32;
        out.extend_from_slice(&sec_portraits);
        out[PORTRAIT_SEC_HEADER_OFF..PORTRAIT_SEC_HEADER_OFF + 4]
            .copy_from_slice(&poff.to_le_bytes());
        out[PORTRAIT_SEC_HEADER_OFF + 4..PORTRAIT_SEC_HEADER_OFF + 8]
            .copy_from_slice(&plen.to_le_bytes());
    }

    // Write fixed header
    out[0..4].copy_from_slice(&LSC_MAGIC);
    out[4..6].copy_from_slice(&LSC_FORMAT_MAJOR.to_le_bytes());
    out[6..8].copy_from_slice(&LSC_FORMAT_MINOR.to_le_bytes());
    out[8..10].copy_from_slice(&ENGINE_VERSION_MAJOR.to_le_bytes());
    out[10..12].copy_from_slice(&ENGINE_VERSION_MINOR.to_le_bytes());
    out[12..28].copy_from_slice(&scenario_id);
    out[28..30].copy_from_slice(&title_str.to_le_bytes());
    out[30..32].copy_from_slice(&author_str.to_le_bytes());
    out[32..34].copy_from_slice(&desc_str.to_le_bytes());
    out[34] = start_room;
    out[35] = start_abilities;
    out[36..38].copy_from_slice(&start_x.to_le_bytes());
    out[38..40].copy_from_slice(&start_y.to_le_bytes());
    out[40..42].copy_from_slice(&start_hp.to_le_bytes());
    out[42..44].copy_from_slice(&start_mp.to_le_bytes());
    out[44] = start_atk;
    out[45] = start_def;
    out[46..48].copy_from_slice(&clear_flag.to_le_bytes());
    out[48] = title_bgm;
    out[49] = victory_bgm;
    let total_bytes = out.len() as u32;
    out[52..56].copy_from_slice(&total_bytes.to_le_bytes());
    out[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&[0; 4]);
    let checksum = crc32(&out);
    out[CRC_OFFSET..CRC_OFFSET + 4].copy_from_slice(&checksum.to_le_bytes());

    // Self-verify through the exact untrusted engine parser!
    Scenario::parse(&out).map_err(|e| format!("compiled binary failed self-validation: {e:?}"))?;

    let report = CompileReport {
        total_bytes: out.len(),
        section_sizes,
        portrait_count,
        portrait_bytes: sec_portraits.len(),
    };
    let _ = (SEC_STRINGS, SEC_PALETTES, SEC_TILES, SEC_SPRITES, SEC_AREAS, SEC_ROOMS, SEC_TRANSITIONS, SEC_SPAWNS, SEC_DIALOGUES, SEC_EVENTS, SEC_ITEMS, SEC_QUESTS, SEC_BOSSES, SEC_AUDIO);
    Ok((out, report))
}
