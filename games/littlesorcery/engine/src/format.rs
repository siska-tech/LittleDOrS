//! LSC1 binary scenario format: zero-copy parser and strict untrusted validator.
//!
//! External scenario packages are treated as untrusted input. Every header field,
//! section offset, length, alignment, index reference, event graph acyclicity,
//! and IEEE CRC32 is verified before the runtime executes a single tick.

use crate::types::{
    MAX_AREAS, MAX_FLAGS, MAX_OPEN_GATES, MAX_ROOM_H, MAX_ROOM_W, MAX_ROOMS, MAX_SCENARIO_BYTES,
};

pub const LSC_MAGIC: [u8; 4] = *b"LSC1";
pub const LSC_FORMAT_MAJOR: u16 = 1;
pub const LSC_FORMAT_MINOR: u16 = 0;
pub const ENGINE_VERSION_MAJOR: u16 = 0;
pub const ENGINE_VERSION_MINOR: u16 = 1;

/// Fixed header layout: 64 B core header + 14 x 8 B section directory + 16 B reserved = 192 B.
pub const HEADER_BYTES: usize = 192;
pub const CRC_OFFSET: usize = 56;

pub const SECTION_COUNT: usize = 14;
pub const SEC_STRINGS: usize = 0;
pub const SEC_PALETTES: usize = 1;
pub const SEC_TILES: usize = 2;
pub const SEC_SPRITES: usize = 3;
pub const SEC_AREAS: usize = 4;
pub const SEC_ROOMS: usize = 5;
pub const SEC_TRANSITIONS: usize = 6;
pub const SEC_SPAWNS: usize = 7;
pub const SEC_DIALOGUES: usize = 8;
pub const SEC_EVENTS: usize = 9;
pub const SEC_ITEMS: usize = 10;
pub const SEC_QUESTS: usize = 11;
pub const SEC_BOSSES: usize = 12;
pub const SEC_AUDIO: usize = 13;

/// Fixed record sizes in bytes.
pub const PALETTE_BYTES: usize = 32; // 16 x u16 RGB565 LE
pub const TILE_BYTES: usize = 128; // 16x16 x 4bpp
pub const SPRITE_BYTES: usize = 128; // 16x16 x 4bpp
pub const AREA_RECORD_BYTES: usize = 16;
pub const ROOM_HEADER_BYTES: usize = 20;
pub const TRANSITION_BYTES: usize = 16;
pub const SPAWN_BYTES: usize = 20;
pub const DIALOGUE_BYTES: usize = 16;
pub const EVENT_BYTES: usize = 20;
pub const ITEM_BYTES: usize = 16;
pub const QUEST_BYTES: usize = 12;
pub const BOSS_BYTES: usize = 16;

/// Optional backward-compatible `SEC_PORTRAITS` directory entry stored in header bytes `176..184`.
/// Legacy `LSC1` packages leave bytes `176..184` as zeros (`portrait_count == 0`) and fall back safely.
pub const PORTRAIT_SEC_HEADER_OFF: usize = 176;
pub const PORTRAIT_W: usize = 48;
pub const PORTRAIT_H: usize = 48;
pub const PORTRAIT_HEADER_BYTES: usize = 16;
pub const PORTRAIT_PIXELS_BYTES: usize = (PORTRAIT_W * PORTRAIT_H) / 2; // 1152 B (4bpp)
pub const PORTRAIT_RECORD_BYTES: usize = PORTRAIT_HEADER_BYTES + PALETTE_BYTES + PORTRAIT_PIXELS_BYTES; // 1200 B
pub const MAX_PORTRAITS: usize = 16;

/// Zero-copy view of a validated 48x48 16-color NPC/Hero bust portrait inside `SEC_PORTRAITS`.
#[derive(Clone, Copy)]
pub struct PortraitRef<'a> {
    pub id: u16,
    pub width: u8,
    pub height: u8,
    pub mood: u8,
    pub flags: u8,
    palette_bytes: &'a [u8],
    pub pixels: &'a [u8],
}

impl<'a> PortraitRef<'a> {
    #[inline]
    pub fn color(&self, idx: usize) -> u16 {
        let o = (idx & 15) * 2;
        u16::from_le_bytes([self.palette_bytes[o], self.palette_bytes[o + 1]])
    }

    #[inline]
    pub fn row_bytes(&self, y: usize) -> &'a [u8] {
        let off = y * (PORTRAIT_W / 2);
        &self.pixels[off..off + PORTRAIT_W / 2]
    }

    #[inline]
    pub fn palette(&self) -> [u16; 16] {
        let mut p = [0u16; 16];
        for i in 0..16 {
            p[i] = self.color(i);
        }
        p
    }
}

/// Sentinel value meaning "no reference / none".
pub const NONE_U16: u16 = 0xFFFF;
pub const NONE_U8: u8 = 0xFF;

/// Tile collision/behavior classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TileKind {
    Empty = 0,
    Solid = 1,
    OneWay = 2,
    CrackedWall = 3,  // Breakable by Iron Blade or Flame Bolt
    BrambleGate = 4,  // Burnable by Flame Bolt
    HazardSpikes = 5, // Deals hazard damage
    Water = 6,        // Slows movement, visual water tint
    LockedDoor = 7,   // Opened when gate/flag opens
    SaveShrine = 8,   // Restores HP/MP + sets checkpoint
    Decoration = 9,   // Non-solid foreground visual tile
}

impl TileKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Empty),
            1 => Some(Self::Solid),
            2 => Some(Self::OneWay),
            3 => Some(Self::CrackedWall),
            4 => Some(Self::BrambleGate),
            5 => Some(Self::HazardSpikes),
            6 => Some(Self::Water),
            7 => Some(Self::LockedDoor),
            8 => Some(Self::SaveShrine),
            9 => Some(Self::Decoration),
            _ => None,
        }
    }

    pub const fn is_solid(self) -> bool {
        matches!(
            self,
            Self::Solid | Self::CrackedWall | Self::BrambleGate | Self::LockedDoor
        )
    }
}

/// Entity spawn categories inside a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SpawnKind {
    Enemy = 1,
    Npc = 2,
    Chest = 3,
    AbilityShrine = 4,
    DoorTrigger = 5,
    Checkpoint = 6,
    Lever = 7,
    Boss = 8,
    EventTrigger = 9,
}

impl SpawnKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Enemy),
            2 => Some(Self::Npc),
            3 => Some(Self::Chest),
            4 => Some(Self::AbilityShrine),
            5 => Some(Self::DoorTrigger),
            6 => Some(Self::Checkpoint),
            7 => Some(Self::Lever),
            8 => Some(Self::Boss),
            9 => Some(Self::EventTrigger),
            _ => None,
        }
    }
}

/// Enemy archetypes supported by the core engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EnemyKind {
    ForestSlime = 0,
    ThornBat = 1,
    MossGolem = 2,
    AqueductWisp = 3,
    SanctuarySentinel = 4,
    BrambleWarden = 5,  // Mini-Boss
    SanctuaryAegis = 6, // Final Boss
}

impl EnemyKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::ForestSlime),
            1 => Some(Self::ThornBat),
            2 => Some(Self::MossGolem),
            3 => Some(Self::AqueductWisp),
            4 => Some(Self::SanctuarySentinel),
            5 => Some(Self::BrambleWarden),
            6 => Some(Self::SanctuaryAegis),
            _ => None,
        }
    }

    pub const fn is_boss(self) -> bool {
        matches!(self, Self::BrambleWarden | Self::SanctuaryAegis)
    }
}

/// Declarative event condition types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EventCond {
    Always = 0,
    FlagSet = 1,
    FlagClear = 2,
    HasAbility = 3,
    HasItem = 4,
    InRoom = 5,
}

impl EventCond {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Always),
            1 => Some(Self::FlagSet),
            2 => Some(Self::FlagClear),
            3 => Some(Self::HasAbility),
            4 => Some(Self::HasItem),
            5 => Some(Self::InRoom),
            _ => None,
        }
    }
}

/// Declarative event action types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EventAction {
    Nop = 0,
    SetFlag = 1,
    ClearFlag = 2,
    GiveItem = 3,
    GiveAbility = 4,
    StartDialogue = 5,
    HealFull = 6,
    UnlockGate = 7,
    WarpRoom = 8,
    ClearScenario = 9,
    SpawnEnemy = 10,
    PlaySfx = 11,
}

impl EventAction {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Nop),
            1 => Some(Self::SetFlag),
            2 => Some(Self::ClearFlag),
            3 => Some(Self::GiveItem),
            4 => Some(Self::GiveAbility),
            5 => Some(Self::StartDialogue),
            6 => Some(Self::HealFull),
            7 => Some(Self::UnlockGate),
            8 => Some(Self::WarpRoom),
            9 => Some(Self::ClearScenario),
            10 => Some(Self::SpawnEnemy),
            11 => Some(Self::PlaySfx),
            _ => None,
        }
    }
}

/// Item categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ItemKind {
    ConsumableHp = 0,
    ConsumableMp = 1,
    Weapon = 2,
    Armor = 3,
    VitalityVessel = 4,
    AetherChalice = 5,
    KeyRelic = 6,
}

impl ItemKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::ConsumableHp),
            1 => Some(Self::ConsumableMp),
            2 => Some(Self::Weapon),
            3 => Some(Self::Armor),
            4 => Some(Self::VitalityVessel),
            5 => Some(Self::AetherChalice),
            6 => Some(Self::KeyRelic),
            _ => None,
        }
    }
}

/// Validation errors returned when loading an untrusted `.LSC` binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidationError {
    TooShort,
    TooLarge,
    BadMagic,
    UnsupportedFormatVersion,
    UnsupportedEngineVersion,
    BadLength,
    BadCrc,
    SectionOutOfBounds,
    SectionAlignment,
    InvalidUtf8,
    InvalidAreaCount,
    InvalidRoomCount,
    InvalidRoomDimensions,
    InvalidReference,
    InvalidEnumValue,
    InvalidAudioBank,
    EventCycleDetected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub offset: u32,
    pub length: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScenarioHeader {
    pub format_major: u16,
    pub format_minor: u16,
    pub min_engine_major: u16,
    pub min_engine_minor: u16,
    pub scenario_id: [u8; 16],
    pub title_str: u16,
    pub author_str: u16,
    pub desc_str: u16,
    pub start_room: u8,
    pub start_abilities: u8,
    pub start_x: u16,
    pub start_y: u16,
    pub start_hp: u16,
    pub start_mp: u16,
    pub start_atk: u8,
    pub start_def: u8,
    pub clear_flag: u16,
    pub title_bgm: u8,
    pub victory_bgm: u8,
    pub total_bytes: u32,
    pub crc32: u32,
    pub sections: [Section; SECTION_COUNT],
    pub portraits_sec: Section,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AreaDef {
    pub id: u8,
    pub palette_id: u8,
    pub bgm_id: u8,
    pub parallax_style: u8,
    pub name_str: u16,
    pub sky_top: u16,
    pub sky_bottom: u16,
    pub hill_far: u16,
    pub hill_near: u16,
    pub accent_color: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoomHeader {
    pub id: u8,
    pub area_id: u8,
    pub width: u8,
    pub height: u8,
    pub map_x: u8,
    pub map_y: u8,
    pub flags: u16, // bit 0: checkpoint, bit 1: boss, bit 2: secret
    pub name_str: u16,
    pub tiles_offset: u32, // relative to SEC_ROOMS start
    pub kind_offset: u32,  // relative to SEC_ROOMS start
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionDef {
    pub from_room: u8,
    pub edge: u8, // 0=Left, 1=Right, 2=Up, 3=Down, 4=Door
    pub to_room: u8,
    pub req_ability: u8,
    pub req_flag: u16, // NONE_U16 = none
    pub src_x: u16,
    pub src_y: u16,
    pub dst_x: u16,
    pub dst_y: u16,
    pub gate_id: u8, // NONE_U8 = none
    pub reserved: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnDef {
    pub room_id: u8,
    pub kind: SpawnKind,
    pub subtype: u8,
    pub id: u8,
    pub x: u16,
    pub y: u16,
    pub param0: u16,
    pub param1: u16,
    pub req_flag: u16,
    pub hide_flag: u16,
    pub extra: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogueDef {
    pub id: u16,
    pub speaker_str: u16,
    pub line1_str: u16,
    pub line2_str: u16,
    pub alt_flag: u16,
    pub next_id: u16,
    pub on_finish_event: u16,
    pub portrait_sprite: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventDef {
    pub id: u16,
    pub cond: EventCond,
    pub action: EventAction,
    pub cond_param: u16,
    pub action_param0: u16,
    pub action_param1: u16,
    pub action_param2: u16,
    pub next_event: u16,
    pub once_flag: u16,
    pub reserved: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemDef {
    pub id: u8,
    pub kind: ItemKind,
    pub power: u16,
    pub sprite_id: u16,
    pub name_str: u16,
    pub desc_str: u16,
    pub reserved: [u8; 6],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestDef {
    pub id: u8,
    pub reserved: u8,
    pub name_str: u16,
    pub start_flag: u16,
    pub complete_flag: u16,
    pub hint_str: u16,
    pub pad: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BossDef {
    pub enemy_kind: EnemyKind,
    pub room_id: u8,
    pub max_hp: u16,
    pub atk: u8,
    pub def: u8,
    pub bgm_id: u8,
    pub reward_ability: u8,
    pub defeat_flag: u16,
    pub name_str: u16,
    pub reward_event: u16,
    pub pad: u16,
}

#[inline]
fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Validated zero-copy view over an `LSC1` scenario byte slice.
#[derive(Clone, Copy)]
pub struct Scenario<'a> {
    bytes: &'a [u8],
    pub header: ScenarioHeader,
    string_count: u16,
    palette_count: u16,
    tile_count: u16,
    sprite_count: u16,
    area_count: u16,
    room_count: u16,
    transition_count: u16,
    spawn_count: u16,
    dialogue_count: u16,
    event_count: u16,
    item_count: u16,
    quest_count: u16,
    boss_count: u16,
    portrait_count: u16,
}

impl<'a> Scenario<'a> {
    /// Parse and strictly validate an untrusted `LSC1` binary buffer.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ValidationError> {
        if bytes.len() < HEADER_BYTES {
            return Err(ValidationError::TooShort);
        }
        if bytes.len() > MAX_SCENARIO_BYTES {
            return Err(ValidationError::TooLarge);
        }
        if bytes[0..4] != LSC_MAGIC {
            return Err(ValidationError::BadMagic);
        }
        let format_major = rd_u16(bytes, 4);
        let format_minor = rd_u16(bytes, 6);
        if format_major != LSC_FORMAT_MAJOR || format_minor > LSC_FORMAT_MINOR {
            return Err(ValidationError::UnsupportedFormatVersion);
        }
        let min_engine_major = rd_u16(bytes, 8);
        let min_engine_minor = rd_u16(bytes, 10);
        if min_engine_major > ENGINE_VERSION_MAJOR
            || (min_engine_major == ENGINE_VERSION_MAJOR && min_engine_minor > ENGINE_VERSION_MINOR)
        {
            return Err(ValidationError::UnsupportedEngineVersion);
        }
        let total_bytes = rd_u32(bytes, 52);
        if total_bytes as usize != bytes.len() {
            return Err(ValidationError::BadLength);
        }
        let stored_crc = rd_u32(bytes, CRC_OFFSET);
        if crate::types::crc32_zero_u32(bytes, CRC_OFFSET) != stored_crc {
            return Err(ValidationError::BadCrc);
        }

        let mut scenario_id = [0u8; 16];
        scenario_id.copy_from_slice(&bytes[12..28]);
        let title_str = rd_u16(bytes, 28);
        let author_str = rd_u16(bytes, 30);
        let desc_str = rd_u16(bytes, 32);
        let start_room = bytes[34];
        let start_abilities = bytes[35];
        let start_x = rd_u16(bytes, 36);
        let start_y = rd_u16(bytes, 38);
        let start_hp = rd_u16(bytes, 40);
        let start_mp = rd_u16(bytes, 42);
        let start_atk = bytes[44];
        let start_def = bytes[45];
        let clear_flag = rd_u16(bytes, 46);
        let title_bgm = bytes[48];
        let victory_bgm = bytes[49];

        let mut sections = [Section {
            offset: 0,
            length: 0,
        }; SECTION_COUNT];
        for (i, sec) in sections.iter_mut().enumerate() {
            let base = 64 + i * 8;
            let offset = rd_u32(bytes, base);
            let length = rd_u32(bytes, base + 4);
            let end = offset
                .checked_add(length)
                .ok_or(ValidationError::SectionOutOfBounds)?;
            if offset < HEADER_BYTES as u32 || end as usize > bytes.len() {
                return Err(ValidationError::SectionOutOfBounds);
            }
            if offset % 4 != 0 {
                return Err(ValidationError::SectionAlignment);
            }
            *sec = Section { offset, length };
        }

        let p_off = rd_u32(bytes, PORTRAIT_SEC_HEADER_OFF);
        let p_len = rd_u32(bytes, PORTRAIT_SEC_HEADER_OFF + 4);
        let portraits_sec = if p_off == 0 && p_len == 0 {
            Section { offset: 0, length: 0 }
        } else {
            let p_end = p_off
                .checked_add(p_len)
                .ok_or(ValidationError::SectionOutOfBounds)?;
            if p_off < HEADER_BYTES as u32 || p_end as usize > bytes.len() {
                return Err(ValidationError::SectionOutOfBounds);
            }
            if p_off % 4 != 0 || (p_len as usize) % PORTRAIT_RECORD_BYTES != 0 {
                return Err(ValidationError::SectionAlignment);
            }
            Section { offset: p_off, length: p_len }
        };
        let portrait_count = (portraits_sec.length as usize / PORTRAIT_RECORD_BYTES) as u16;
        if usize::from(portrait_count) > MAX_PORTRAITS {
            return Err(ValidationError::InvalidReference);
        }

        let header = ScenarioHeader {
            format_major,
            format_minor,
            min_engine_major,
            min_engine_minor,
            scenario_id,
            title_str,
            author_str,
            desc_str,
            start_room,
            start_abilities,
            start_x,
            start_y,
            start_hp,
            start_mp,
            start_atk,
            start_def,
            clear_flag,
            title_bgm,
            victory_bgm,
            total_bytes,
            crc32: stored_crc,
            sections,
            portraits_sec,
        };

        // Validate string table: u16 count + count * (u16 offset, u16 len) + utf8 blob
        let str_sec = Self::slice_of(bytes, sections[SEC_STRINGS]);
        if str_sec.len() < 2 {
            return Err(ValidationError::SectionOutOfBounds);
        }
        let string_count = rd_u16(str_sec, 0);
        let str_table_end = 2 + usize::from(string_count) * 4;
        if str_table_end > str_sec.len() {
            return Err(ValidationError::SectionOutOfBounds);
        }
        for i in 0..usize::from(string_count) {
            let off = usize::from(rd_u16(str_sec, 2 + i * 4));
            let len = usize::from(rd_u16(str_sec, 4 + i * 4));
            let s = str_sec
                .get(off..off.saturating_add(len))
                .ok_or(ValidationError::SectionOutOfBounds)?;
            core::str::from_utf8(s).map_err(|_| ValidationError::InvalidUtf8)?;
        }

        // Validate fixed-size sections
        let pal_len = sections[SEC_PALETTES].length as usize;
        let tile_len = sections[SEC_TILES].length as usize;
        let spr_len = sections[SEC_SPRITES].length as usize;
        let area_len = sections[SEC_AREAS].length as usize;
        let trans_len = sections[SEC_TRANSITIONS].length as usize;
        let spawn_len = sections[SEC_SPAWNS].length as usize;
        let dlg_len = sections[SEC_DIALOGUES].length as usize;
        let evt_len = sections[SEC_EVENTS].length as usize;
        let item_len = sections[SEC_ITEMS].length as usize;
        let quest_len = sections[SEC_QUESTS].length as usize;
        let boss_len = sections[SEC_BOSSES].length as usize;

        if pal_len % PALETTE_BYTES != 0
            || tile_len % TILE_BYTES != 0
            || spr_len % SPRITE_BYTES != 0
            || area_len % AREA_RECORD_BYTES != 0
            || trans_len % TRANSITION_BYTES != 0
            || spawn_len % SPAWN_BYTES != 0
            || dlg_len % DIALOGUE_BYTES != 0
            || evt_len % EVENT_BYTES != 0
            || item_len % ITEM_BYTES != 0
            || quest_len % QUEST_BYTES != 0
            || boss_len % BOSS_BYTES != 0
        {
            return Err(ValidationError::SectionAlignment);
        }

        let palette_count = (pal_len / PALETTE_BYTES) as u16;
        let tile_count = (tile_len / TILE_BYTES) as u16;
        let sprite_count = (spr_len / SPRITE_BYTES) as u16;
        let area_count = (area_len / AREA_RECORD_BYTES) as u16;
        let transition_count = (trans_len / TRANSITION_BYTES) as u16;
        let spawn_count = (spawn_len / SPAWN_BYTES) as u16;
        let dialogue_count = (dlg_len / DIALOGUE_BYTES) as u16;
        let event_count = (evt_len / EVENT_BYTES) as u16;
        let item_count = (item_len / ITEM_BYTES) as u16;
        let quest_count = (quest_len / QUEST_BYTES) as u16;
        let boss_count = (boss_len / BOSS_BYTES) as u16;

        if palette_count == 0 || tile_count == 0 || sprite_count == 0 {
            return Err(ValidationError::InvalidReference);
        }
        if area_count == 0 || usize::from(area_count) > MAX_AREAS {
            return Err(ValidationError::InvalidAreaCount);
        }

        // Validate rooms section: u16 room_count + u16 pad + room_count * ROOM_HEADER_BYTES + tile/kind arrays
        let room_sec = Self::slice_of(bytes, sections[SEC_ROOMS]);
        if room_sec.len() < 4 {
            return Err(ValidationError::InvalidRoomCount);
        }
        let room_count = rd_u16(room_sec, 0);
        if room_count == 0 || usize::from(room_count) > MAX_ROOMS {
            return Err(ValidationError::InvalidRoomCount);
        }
        let room_headers_end = 4 + usize::from(room_count) * ROOM_HEADER_BYTES;
        if room_headers_end > room_sec.len() {
            return Err(ValidationError::SectionOutOfBounds);
        }

        let scenario = Self {
            bytes,
            header,
            string_count,
            palette_count,
            tile_count,
            sprite_count,
            area_count,
            room_count,
            transition_count,
            spawn_count,
            dialogue_count,
            event_count,
            item_count,
            quest_count,
            boss_count,
            portrait_count,
        };

        // Validate optional SEC_PORTRAITS records (dimensions must match 48x48)
        for pi in 0..portrait_count {
            let p = scenario.portrait(pi).ok_or(ValidationError::SectionOutOfBounds)?;
            if usize::from(p.width) != PORTRAIT_W || usize::from(p.height) != PORTRAIT_H {
                return Err(ValidationError::InvalidRoomDimensions);
            }
        }

        // Validate header references
        if scenario.string(title_str).is_none()
            || scenario.string(author_str).is_none()
            || scenario.string(desc_str).is_none()
            || u16::from(start_room) >= room_count
            || start_hp == 0
            || (clear_flag != NONE_U16 && usize::from(clear_flag) >= MAX_FLAGS)
        {
            return Err(ValidationError::InvalidReference);
        }

        // Validate areas
        for i in 0..area_count {
            let a = scenario.area(i as u8).ok_or(ValidationError::InvalidReference)?;
            if u16::from(a.palette_id) >= palette_count || scenario.string(a.name_str).is_none() {
                return Err(ValidationError::InvalidReference);
            }
        }

        // Validate rooms and every tile + kind byte
        for i in 0..room_count {
            let r = scenario.room(i as u8).ok_or(ValidationError::InvalidReference)?;
            if u16::from(r.area_id) >= area_count || scenario.string(r.name_str).is_none() {
                return Err(ValidationError::InvalidReference);
            }
            let w = usize::from(r.width);
            let h = usize::from(r.height);
            if w == 0 || h == 0 || w > MAX_ROOM_W || h > MAX_ROOM_H {
                return Err(ValidationError::InvalidRoomDimensions);
            }
            let count = w * h;
            let t_off = r.tiles_offset as usize;
            let k_off = r.kind_offset as usize;
            let tiles = room_sec
                .get(t_off..t_off.saturating_add(count))
                .ok_or(ValidationError::SectionOutOfBounds)?;
            let kinds = room_sec
                .get(k_off..k_off.saturating_add(count))
                .ok_or(ValidationError::SectionOutOfBounds)?;
            for &t in tiles {
                if u16::from(t) >= tile_count {
                    return Err(ValidationError::InvalidReference);
                }
            }
            for &k in kinds {
                if TileKind::from_u8(k).is_none() {
                    return Err(ValidationError::InvalidEnumValue);
                }
            }
        }

        // Validate start position lies within start room
        let sr = scenario.room(start_room).ok_or(ValidationError::InvalidReference)?;
        if usize::from(start_x) >= usize::from(sr.width) * 16
            || usize::from(start_y) >= usize::from(sr.height) * 16
        {
            return Err(ValidationError::InvalidReference);
        }

        // Validate transitions
        for i in 0..transition_count {
            let tr = scenario
                .transition(i)
                .ok_or(ValidationError::InvalidReference)?;
            if u16::from(tr.from_room) >= room_count
                || u16::from(tr.to_room) >= room_count
                || tr.edge > 4
                || (tr.req_flag != NONE_U16 && usize::from(tr.req_flag) >= MAX_FLAGS)
                || (tr.gate_id != NONE_U8 && usize::from(tr.gate_id) >= MAX_OPEN_GATES)
            {
                return Err(ValidationError::InvalidReference);
            }
        }

        // Validate spawns
        for i in 0..spawn_count {
            let sp = scenario.spawn_checked(i)?;
            if u16::from(sp.room_id) >= room_count
                || (sp.req_flag != NONE_U16 && usize::from(sp.req_flag) >= MAX_FLAGS)
                || (sp.hide_flag != NONE_U16 && usize::from(sp.hide_flag) >= MAX_FLAGS)
            {
                return Err(ValidationError::InvalidReference);
            }
            match sp.kind {
                SpawnKind::Enemy | SpawnKind::Boss => {
                    if EnemyKind::from_u8(sp.subtype).is_none() {
                        return Err(ValidationError::InvalidEnumValue);
                    }
                }
                SpawnKind::Npc => {
                    if sp.param0 != NONE_U16 && sp.param0 >= dialogue_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                SpawnKind::Chest => {
                    if u16::from(sp.subtype) >= item_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                SpawnKind::Lever | SpawnKind::EventTrigger => {
                    if sp.param0 != NONE_U16 && sp.param0 >= event_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                _ => {}
            }
        }

        // Validate dialogues (including cycle detection)
        for i in 0..dialogue_count {
            let d = scenario.dialogue(i).ok_or(ValidationError::InvalidReference)?;
            if scenario.string(d.speaker_str).is_none()
                || scenario.string(d.line1_str).is_none()
                || scenario.string(d.line2_str).is_none()
                || (d.alt_flag != NONE_U16 && usize::from(d.alt_flag) >= MAX_FLAGS)
                || (d.next_id != NONE_U16 && d.next_id >= dialogue_count)
                || (d.on_finish_event != NONE_U16 && d.on_finish_event >= event_count)
                || (d.portrait_sprite != NONE_U16
                    && d.portrait_sprite >= sprite_count
                    && scenario.portrait_by_id(d.portrait_sprite).is_none())
            {
                return Err(ValidationError::InvalidReference);
            }
            // Check dialogue chain has no cycles
            let mut cur = d.next_id;
            let mut steps = 0u16;
            while cur != NONE_U16 {
                steps += 1;
                if steps > dialogue_count {
                    return Err(ValidationError::EventCycleDetected);
                }
                cur = scenario
                    .dialogue(cur)
                    .ok_or(ValidationError::InvalidReference)?
                    .next_id;
            }
        }

        // Validate events (including strict cycle detection!)
        for i in 0..event_count {
            let ev = scenario.event_checked(i)?;
            if (ev.once_flag != NONE_U16 && usize::from(ev.once_flag) >= MAX_FLAGS)
                || (ev.next_event != NONE_U16 && ev.next_event >= event_count)
            {
                return Err(ValidationError::InvalidReference);
            }
            match ev.cond {
                EventCond::FlagSet | EventCond::FlagClear => {
                    if usize::from(ev.cond_param) >= MAX_FLAGS {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventCond::HasItem => {
                    if ev.cond_param >= item_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventCond::InRoom => {
                    if ev.cond_param >= room_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                _ => {}
            }
            match ev.action {
                EventAction::SetFlag | EventAction::ClearFlag => {
                    if usize::from(ev.action_param0) >= MAX_FLAGS {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventAction::GiveItem => {
                    if ev.action_param0 >= item_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventAction::StartDialogue => {
                    if ev.action_param0 >= dialogue_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventAction::UnlockGate => {
                    if usize::from(ev.action_param0) >= MAX_OPEN_GATES {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventAction::WarpRoom => {
                    if ev.action_param0 >= room_count {
                        return Err(ValidationError::InvalidReference);
                    }
                }
                EventAction::SpawnEnemy => {
                    if EnemyKind::from_u8(ev.action_param0 as u8).is_none() {
                        return Err(ValidationError::InvalidEnumValue);
                    }
                }
                _ => {}
            }
            // Cycle detection across next_event chain
            let mut cur = ev.next_event;
            let mut steps = 0u16;
            while cur != NONE_U16 {
                steps += 1;
                if steps > event_count {
                    return Err(ValidationError::EventCycleDetected);
                }
                cur = scenario.event_checked(cur)?.next_event;
            }
        }

        // Validate items
        for i in 0..item_count {
            let item = scenario.item_checked(i as u8)?;
            if scenario.string(item.name_str).is_none()
                || scenario.string(item.desc_str).is_none()
                || item.sprite_id >= sprite_count
            {
                return Err(ValidationError::InvalidReference);
            }
        }

        // Validate quests
        for i in 0..quest_count {
            let q = scenario.quest(i as u8).ok_or(ValidationError::InvalidReference)?;
            if scenario.string(q.name_str).is_none()
                || scenario.string(q.hint_str).is_none()
                || (q.start_flag != NONE_U16 && usize::from(q.start_flag) >= MAX_FLAGS)
                || (q.complete_flag != NONE_U16 && usize::from(q.complete_flag) >= MAX_FLAGS)
            {
                return Err(ValidationError::InvalidReference);
            }
        }

        // Validate bosses
        for i in 0..boss_count {
            let b = scenario.boss_checked(i)?;
            if u16::from(b.room_id) >= room_count
                || b.max_hp == 0
                || scenario.string(b.name_str).is_none()
                || (b.defeat_flag != NONE_U16 && usize::from(b.defeat_flag) >= MAX_FLAGS)
                || (b.reward_event != NONE_U16 && b.reward_event >= event_count)
            {
                return Err(ValidationError::InvalidReference);
            }
        }

        // Validate audio bank header
        let audio = Self::slice_of(bytes, sections[SEC_AUDIO]);
        if !crate::audio::AudioBank::validate(audio) {
            return Err(ValidationError::InvalidAudioBank);
        }

        Ok(scenario)
    }

    fn slice_of(bytes: &'a [u8], sec: Section) -> &'a [u8] {
        let start = sec.offset as usize;
        let end = start + sec.length as usize;
        &bytes[start..end]
    }

    fn section(&self, idx: usize) -> &'a [u8] {
        Self::slice_of(self.bytes, self.header.sections[idx])
    }

    pub fn scenario_id_str(&self) -> &str {
        let end = self
            .header
            .scenario_id
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(16);
        core::str::from_utf8(&self.header.scenario_id[..end]).unwrap_or("unknown")
    }

    pub fn string(&self, id: u16) -> Option<&'a str> {
        if id >= self.string_count {
            return None;
        }
        let sec = self.section(SEC_STRINGS);
        let off = usize::from(rd_u16(sec, 2 + usize::from(id) * 4));
        let len = usize::from(rd_u16(sec, 4 + usize::from(id) * 4));
        core::str::from_utf8(sec.get(off..off + len)?).ok()
    }

    pub fn palette(&self, id: u8) -> Option<[u16; 16]> {
        if u16::from(id) >= self.palette_count {
            return None;
        }
        let sec = self.section(SEC_PALETTES);
        let base = usize::from(id) * PALETTE_BYTES;
        let mut pal = [0u16; 16];
        for (i, slot) in pal.iter_mut().enumerate() {
            *slot = rd_u16(sec, base + i * 2);
        }
        Some(pal)
    }

    pub fn palette_count(&self) -> u16 {
        self.palette_count
    }

    pub fn tile(&self, id: u8) -> Option<&'a [u8]> {
        if u16::from(id) >= self.tile_count {
            return None;
        }
        let sec = self.section(SEC_TILES);
        let base = usize::from(id) * TILE_BYTES;
        sec.get(base..base + TILE_BYTES)
    }

    pub fn sprite_count(&self) -> u16 {
        self.sprite_count
    }

    pub fn sprite(&self, id: u16) -> Option<&'a [u8]> {
        if id >= self.sprite_count {
            return None;
        }
        let sec = self.section(SEC_SPRITES);
        let base = usize::from(id) * SPRITE_BYTES;
        sec.get(base..base + SPRITE_BYTES)
    }

    pub fn area_count(&self) -> u16 {
        self.area_count
    }

    pub fn area(&self, id: u8) -> Option<AreaDef> {
        if u16::from(id) >= self.area_count {
            return None;
        }
        let sec = self.section(SEC_AREAS);
        let b = &sec[usize::from(id) * AREA_RECORD_BYTES..];
        Some(AreaDef {
            id: b[0],
            palette_id: b[1],
            bgm_id: b[2],
            parallax_style: b[3],
            name_str: rd_u16(b, 4),
            sky_top: rd_u16(b, 6),
            sky_bottom: rd_u16(b, 8),
            hill_far: rd_u16(b, 10),
            hill_near: rd_u16(b, 12),
            accent_color: rd_u16(b, 14),
        })
    }

    pub fn room_count(&self) -> u16 {
        self.room_count
    }

    pub fn room(&self, id: u8) -> Option<RoomHeader> {
        if u16::from(id) >= self.room_count {
            return None;
        }
        let sec = self.section(SEC_ROOMS);
        let b = &sec[4 + usize::from(id) * ROOM_HEADER_BYTES..];
        Some(RoomHeader {
            id: b[0],
            area_id: b[1],
            width: b[2],
            height: b[3],
            map_x: b[4],
            map_y: b[5],
            flags: rd_u16(b, 6),
            name_str: rd_u16(b, 8),
            tiles_offset: rd_u32(b, 12),
            kind_offset: rd_u32(b, 16),
        })
    }

    pub fn room_data(&self, id: u8) -> Option<(&'a [u8], &'a [u8])> {
        let r = self.room(id)?;
        let count = usize::from(r.width) * usize::from(r.height);
        let sec = self.section(SEC_ROOMS);
        let t_off = r.tiles_offset as usize;
        let k_off = r.kind_offset as usize;
        let tiles = sec.get(t_off..t_off + count)?;
        let kinds = sec.get(k_off..k_off + count)?;
        Some((tiles, kinds))
    }

    pub fn transition_count(&self) -> u16 {
        self.transition_count
    }

    pub fn transition(&self, idx: u16) -> Option<TransitionDef> {
        if idx >= self.transition_count {
            return None;
        }
        let sec = self.section(SEC_TRANSITIONS);
        let b = &sec[usize::from(idx) * TRANSITION_BYTES..];
        Some(TransitionDef {
            from_room: b[0],
            edge: b[1],
            to_room: b[2],
            req_ability: b[3],
            req_flag: rd_u16(b, 4),
            src_x: rd_u16(b, 6),
            src_y: rd_u16(b, 8),
            dst_x: rd_u16(b, 10),
            dst_y: rd_u16(b, 12),
            gate_id: b[14],
            reserved: b[15],
        })
    }

    pub fn spawn_count(&self) -> u16 {
        self.spawn_count
    }

    fn spawn_checked(&self, idx: u16) -> Result<SpawnDef, ValidationError> {
        let sec = self.section(SEC_SPAWNS);
        let b = &sec[usize::from(idx) * SPAWN_BYTES..];
        let kind = SpawnKind::from_u8(b[1]).ok_or(ValidationError::InvalidEnumValue)?;
        Ok(SpawnDef {
            room_id: b[0],
            kind,
            subtype: b[2],
            id: b[3],
            x: rd_u16(b, 4),
            y: rd_u16(b, 6),
            param0: rd_u16(b, 8),
            param1: rd_u16(b, 10),
            req_flag: rd_u16(b, 12),
            hide_flag: rd_u16(b, 14),
            extra: rd_u32(b, 16),
        })
    }

    pub fn spawn(&self, idx: u16) -> Option<SpawnDef> {
        if idx >= self.spawn_count {
            return None;
        }
        self.spawn_checked(idx).ok()
    }

    pub fn dialogue_count(&self) -> u16 {
        self.dialogue_count
    }

    pub fn dialogue(&self, idx: u16) -> Option<DialogueDef> {
        if idx >= self.dialogue_count {
            return None;
        }
        let sec = self.section(SEC_DIALOGUES);
        let b = &sec[usize::from(idx) * DIALOGUE_BYTES..];
        Some(DialogueDef {
            id: rd_u16(b, 0),
            speaker_str: rd_u16(b, 2),
            line1_str: rd_u16(b, 4),
            line2_str: rd_u16(b, 6),
            alt_flag: rd_u16(b, 8),
            next_id: rd_u16(b, 10),
            on_finish_event: rd_u16(b, 12),
            portrait_sprite: rd_u16(b, 14),
        })
    }

    pub fn event_count(&self) -> u16 {
        self.event_count
    }

    fn event_checked(&self, idx: u16) -> Result<EventDef, ValidationError> {
        let sec = self.section(SEC_EVENTS);
        let b = &sec[usize::from(idx) * EVENT_BYTES..];
        let cond = EventCond::from_u8(b[2]).ok_or(ValidationError::InvalidEnumValue)?;
        let action = EventAction::from_u8(b[3]).ok_or(ValidationError::InvalidEnumValue)?;
        Ok(EventDef {
            id: rd_u16(b, 0),
            cond,
            action,
            cond_param: rd_u16(b, 4),
            action_param0: rd_u16(b, 6),
            action_param1: rd_u16(b, 8),
            action_param2: rd_u16(b, 10),
            next_event: rd_u16(b, 12),
            once_flag: rd_u16(b, 14),
            reserved: rd_u16(b, 16),
        })
    }

    pub fn event(&self, idx: u16) -> Option<EventDef> {
        if idx >= self.event_count {
            return None;
        }
        self.event_checked(idx).ok()
    }

    pub fn item_count(&self) -> u16 {
        self.item_count
    }

    fn item_checked(&self, idx: u8) -> Result<ItemDef, ValidationError> {
        let sec = self.section(SEC_ITEMS);
        let b = &sec[usize::from(idx) * ITEM_BYTES..];
        let kind = ItemKind::from_u8(b[1]).ok_or(ValidationError::InvalidEnumValue)?;
        let mut reserved = [0u8; 6];
        reserved.copy_from_slice(&b[10..16]);
        Ok(ItemDef {
            id: b[0],
            kind,
            power: rd_u16(b, 2),
            sprite_id: rd_u16(b, 4),
            name_str: rd_u16(b, 6),
            desc_str: rd_u16(b, 8),
            reserved,
        })
    }

    pub fn item(&self, idx: u8) -> Option<ItemDef> {
        if u16::from(idx) >= self.item_count {
            return None;
        }
        self.item_checked(idx).ok()
    }

    pub fn quest_count(&self) -> u16 {
        self.quest_count
    }

    pub fn quest(&self, idx: u8) -> Option<QuestDef> {
        if u16::from(idx) >= self.quest_count {
            return None;
        }
        let sec = self.section(SEC_QUESTS);
        let b = &sec[usize::from(idx) * QUEST_BYTES..];
        Some(QuestDef {
            id: b[0],
            reserved: b[1],
            name_str: rd_u16(b, 2),
            start_flag: rd_u16(b, 4),
            complete_flag: rd_u16(b, 6),
            hint_str: rd_u16(b, 8),
            pad: rd_u16(b, 10),
        })
    }

    pub fn boss_count(&self) -> u16 {
        self.boss_count
    }

    fn boss_checked(&self, idx: u16) -> Result<BossDef, ValidationError> {
        let sec = self.section(SEC_BOSSES);
        let b = &sec[usize::from(idx) * BOSS_BYTES..];
        let enemy_kind = EnemyKind::from_u8(b[0]).ok_or(ValidationError::InvalidEnumValue)?;
        Ok(BossDef {
            enemy_kind,
            room_id: b[1],
            max_hp: rd_u16(b, 2),
            atk: b[4],
            def: b[5],
            bgm_id: b[6],
            reward_ability: b[7],
            defeat_flag: rd_u16(b, 8),
            name_str: rd_u16(b, 10),
            reward_event: rd_u16(b, 12),
            pad: rd_u16(b, 14),
        })
    }

    pub fn boss(&self, idx: u16) -> Option<BossDef> {
        if idx >= self.boss_count {
            return None;
        }
        self.boss_checked(idx).ok()
    }

    pub fn boss_for_room(&self, room_id: u8) -> Option<BossDef> {
        for i in 0..self.boss_count {
            if let Some(b) = self.boss(i) {
                if b.room_id == room_id {
                    return Some(b);
                }
            }
        }
        None
    }

    pub fn audio_bank(&self) -> &'a [u8] {
        self.section(SEC_AUDIO)
    }

    pub fn portrait_count(&self) -> u16 {
        self.portrait_count
    }

    pub fn portrait(&self, idx: u16) -> Option<PortraitRef<'a>> {
        if idx >= self.portrait_count {
            return None;
        }
        let sec = Self::slice_of(self.bytes, self.header.portraits_sec);
        let base = usize::from(idx) * PORTRAIT_RECORD_BYTES;
        let rec = sec.get(base..base + PORTRAIT_RECORD_BYTES)?;
        Some(PortraitRef {
            id: rd_u16(rec, 0),
            width: rec[2],
            height: rec[3],
            mood: rec[4],
            flags: rec[5],
            palette_bytes: &rec[PORTRAIT_HEADER_BYTES..PORTRAIT_HEADER_BYTES + PALETTE_BYTES],
            pixels: &rec[PORTRAIT_HEADER_BYTES + PALETTE_BYTES..PORTRAIT_RECORD_BYTES],
        })
    }

    /// Look up a 48x48 portrait by its data-driven portrait ID (returns `None` to trigger safe fallback).
    pub fn portrait_by_id(&self, id: u16) -> Option<PortraitRef<'a>> {
        for i in 0..self.portrait_count {
            if let Some(p) = self.portrait(i) {
                if p.id == id {
                    return Some(p);
                }
            }
        }
        None
    }
}
