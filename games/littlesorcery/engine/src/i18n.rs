//! Language-independent localization runtime and untrusted `LSL1` binary pack parser (LS-I18N).
//!
//! Architecture:
//! - Engine logic references ONLY stable `UiKey` IDs and scenario integer string IDs.
//! - Translated text is NEVER used in game logic, collision, event conditions, or saves.
//! - `LSL1` binary packs contain UTF-8 NFC UI strings, scenario-specific overrides,
//!   translator/license metadata, and a compact sorted subset glyph table extracted from
//!   LittleDOʳS's public OFL-1.1 `mixed.ldf` (8x16 half-width / 16x16 full-width).
//! - Missing keys or missing/corrupt packs seamlessly fall back to embedded English.

use crate::format::{ENGINE_VERSION_MAJOR, ENGINE_VERSION_MINOR, Scenario};

pub const LSL_MAGIC: [u8; 4] = *b"LSL1";
pub const LSL_FORMAT_MAJOR: u16 = 1;
pub const LSL_FORMAT_MINOR: u16 = 0;
pub const LSL_HEADER_BYTES: usize = 64;
pub const LSL_CRC_OFFSET: usize = 36;
pub const MAX_LANG_PACK_BYTES: usize = 24_576;
pub const GLYPH_RECORD_BYTES: usize = 36; // u32 scalar_with_width_flag + 32 B 16x16 1bpp bitmap

/// Supported built-in language selector slots (extensible via external `.LSL` files).
pub const BUILTIN_LANG_COUNT: usize = 3;

pub fn builtin_lang_code(idx: usize) -> [u8; 4] {
    match idx {
        1 => *b"ja\0\0",
        2 => *b"vi\0\0",
        _ => *b"en\0\0",
    }
}

pub fn builtin_lang_index(code: [u8; 4]) -> usize {
    if code[0] == b'j' && code[1] == b'a' {
        1
    } else if code[0] == b'v' && code[1] == b'i' {
        2
    } else {
        0
    }
}

/// Native display names shown on the Language Select screen (always in their own script!).
/// Sliced from a single UTF-8 blob to guarantee zero `.data.rel.ro` pointer tables on ARMv6-M.
pub fn builtin_lang_native_name(idx: usize) -> &'static str {
    const BLOB: &str = "English日本語Tiếng Việt";
    match idx {
        1 => &BLOB[7..16],
        2 => &BLOB[16..],
        _ => &BLOB[0..7],
    }
}

/// Stable engine UI string keys (`0..=83`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum UiKey {
    MenuNewGame = 0,
    MenuContinue = 1,
    MenuScenarios = 2,
    MenuLanguage = 3,
    MenuOptions = 4,
    TitleControls = 5,
    LangTitle = 6,
    LangHint = 7,
    LangActive = 8,
    OptionsTitle = 9,
    OptionsSound = 10,
    OptionsOn = 11,
    OptionsOff = 12,
    OptionsLanguage = 13,
    OptionsControls = 14,
    OptionsCredits = 15,
    OptionsBackHint = 16,
    CreditsTitle = 17,
    CreditsEngine = 18,
    CreditsFont = 19,
    CreditsTranslator = 20,
    ScenSelectTitle = 21,
    ScenSelectHint = 22,
    ScenSelectBy = 23,
    ScenSelectId = 24,
    ScenSelectRooms = 25,
    ScenSelectAreas = 26,
    ScenSelectSdNote = 27,
    InvTitle = 28,
    InvHint = 29,
    InvRelics = 30,
    InvItems = 31,
    InvEmpty = 32,
    InvQuest = 33,
    InvLocked = 34,
    InvEquipped = 35,
    MapTitle = 36,
    MapHint = 37,
    MapProgress = 38,
    HudBoss = 39,
    PromptTalk = 40,
    PromptOpen = 41,
    PromptClaim = 42,
    PromptRest = 43,
    PromptPull = 44,
    PromptEnter = 45,
    PromptSealed = 46,
    ToastItemUsed = 47,
    ToastPotion = 48,
    ToastWallBroken = 49,
    ToastBramblesBurned = 50,
    ToastSaved = 51,
    ToastShortcut = 52,
    ToastGateUnlocked = 53,
    ToastRestored = 54,
    ToastSealed = 55,
    ToastLangSwitched = 56,
    AbilitySwordName = 57,
    AbilityFlameName = 58,
    AbilityFlameDesc1 = 59,
    AbilityFlameDesc2 = 60,
    AbilityFeatherName = 61,
    AbilityFeatherDesc1 = 62,
    AbilityFeatherDesc2 = 63,
    AbilityBootsName = 64,
    AbilityBootsDesc1 = 65,
    AbilityBootsDesc2 = 66,
    AbilityAcquiredPrefix = 67,
    AbilityContinue = 68,
    GameOverTitle = 69,
    GameOverPrompt = 70,
    GameOverSub = 71,
    ClearTitle = 72,
    ClearTime = 73,
    ClearMap = 74,
    ClearFoes = 75,
    ClearPrompt = 76,
    ErrInvalidScenario = 77,
    ErrMissingLang = 78,
    ErrSaveFailed = 79,
    OptionsReturnTitle = 80,
    BossDefeatedTitle = 81,
    BossDefeatedDesc1 = 82,
    BossDefeatedDesc2 = 83,
}

pub const UI_KEY_COUNT: usize = 84;

impl UiKey {
    pub const fn from_u16(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::MenuNewGame),
            1 => Some(Self::MenuContinue),
            2 => Some(Self::MenuScenarios),
            3 => Some(Self::MenuLanguage),
            4 => Some(Self::MenuOptions),
            5 => Some(Self::TitleControls),
            6 => Some(Self::LangTitle),
            7 => Some(Self::LangHint),
            8 => Some(Self::LangActive),
            9 => Some(Self::OptionsTitle),
            10 => Some(Self::OptionsSound),
            11 => Some(Self::OptionsOn),
            12 => Some(Self::OptionsOff),
            13 => Some(Self::OptionsLanguage),
            14 => Some(Self::OptionsControls),
            15 => Some(Self::OptionsCredits),
            16 => Some(Self::OptionsBackHint),
            17 => Some(Self::CreditsTitle),
            18 => Some(Self::CreditsEngine),
            19 => Some(Self::CreditsFont),
            20 => Some(Self::CreditsTranslator),
            21 => Some(Self::ScenSelectTitle),
            22 => Some(Self::ScenSelectHint),
            23 => Some(Self::ScenSelectBy),
            24 => Some(Self::ScenSelectId),
            25 => Some(Self::ScenSelectRooms),
            26 => Some(Self::ScenSelectAreas),
            27 => Some(Self::ScenSelectSdNote),
            28 => Some(Self::InvTitle),
            29 => Some(Self::InvHint),
            30 => Some(Self::InvRelics),
            31 => Some(Self::InvItems),
            32 => Some(Self::InvEmpty),
            33 => Some(Self::InvQuest),
            34 => Some(Self::InvLocked),
            35 => Some(Self::InvEquipped),
            36 => Some(Self::MapTitle),
            37 => Some(Self::MapHint),
            38 => Some(Self::MapProgress),
            39 => Some(Self::HudBoss),
            40 => Some(Self::PromptTalk),
            41 => Some(Self::PromptOpen),
            42 => Some(Self::PromptClaim),
            43 => Some(Self::PromptRest),
            44 => Some(Self::PromptPull),
            45 => Some(Self::PromptEnter),
            46 => Some(Self::PromptSealed),
            47 => Some(Self::ToastItemUsed),
            48 => Some(Self::ToastPotion),
            49 => Some(Self::ToastWallBroken),
            50 => Some(Self::ToastBramblesBurned),
            51 => Some(Self::ToastSaved),
            52 => Some(Self::ToastShortcut),
            53 => Some(Self::ToastGateUnlocked),
            54 => Some(Self::ToastRestored),
            55 => Some(Self::ToastSealed),
            56 => Some(Self::ToastLangSwitched),
            57 => Some(Self::AbilitySwordName),
            58 => Some(Self::AbilityFlameName),
            59 => Some(Self::AbilityFlameDesc1),
            60 => Some(Self::AbilityFlameDesc2),
            61 => Some(Self::AbilityFeatherName),
            62 => Some(Self::AbilityFeatherDesc1),
            63 => Some(Self::AbilityFeatherDesc2),
            64 => Some(Self::AbilityBootsName),
            65 => Some(Self::AbilityBootsDesc1),
            66 => Some(Self::AbilityBootsDesc2),
            67 => Some(Self::AbilityAcquiredPrefix),
            68 => Some(Self::AbilityContinue),
            69 => Some(Self::GameOverTitle),
            70 => Some(Self::GameOverPrompt),
            71 => Some(Self::GameOverSub),
            72 => Some(Self::ClearTitle),
            73 => Some(Self::ClearTime),
            74 => Some(Self::ClearMap),
            75 => Some(Self::ClearFoes),
            76 => Some(Self::ClearPrompt),
            77 => Some(Self::ErrInvalidScenario),
            78 => Some(Self::ErrMissingLang),
            79 => Some(Self::ErrSaveFailed),
            80 => Some(Self::OptionsReturnTitle),
            81 => Some(Self::BossDefeatedTitle),
            82 => Some(Self::BossDefeatedDesc1),
            83 => Some(Self::BossDefeatedDesc2),
            _ => None,
        }
    }

    /// Canonical hierarchical key name used in JSON translation files.
    pub const fn key_name(self) -> &'static str {
        match self {
            Self::MenuNewGame => "ui.menu.new_game",
            Self::MenuContinue => "ui.menu.continue",
            Self::MenuScenarios => "ui.menu.scenarios",
            Self::MenuLanguage => "ui.menu.language",
            Self::MenuOptions => "ui.menu.options",
            Self::TitleControls => "ui.title.controls",
            Self::LangTitle => "ui.lang.title",
            Self::LangHint => "ui.lang.hint",
            Self::LangActive => "ui.lang.active",
            Self::OptionsTitle => "ui.options.title",
            Self::OptionsSound => "ui.options.sound",
            Self::OptionsOn => "ui.options.on",
            Self::OptionsOff => "ui.options.off",
            Self::OptionsLanguage => "ui.options.language",
            Self::OptionsControls => "ui.options.controls",
            Self::OptionsCredits => "ui.options.credits",
            Self::OptionsBackHint => "ui.options.back_hint",
            Self::CreditsTitle => "ui.credits.title",
            Self::CreditsEngine => "ui.credits.engine",
            Self::CreditsFont => "ui.credits.font",
            Self::CreditsTranslator => "ui.credits.translator",
            Self::ScenSelectTitle => "ui.scenario_select.title",
            Self::ScenSelectHint => "ui.scenario_select.hint",
            Self::ScenSelectBy => "ui.scenario_select.by",
            Self::ScenSelectId => "ui.scenario_select.id",
            Self::ScenSelectRooms => "ui.scenario_select.rooms",
            Self::ScenSelectAreas => "ui.scenario_select.areas",
            Self::ScenSelectSdNote => "ui.scenario_select.sd_note",
            Self::InvTitle => "ui.inventory.title",
            Self::InvHint => "ui.inventory.hint",
            Self::InvRelics => "ui.inventory.relics",
            Self::InvItems => "ui.inventory.items",
            Self::InvEmpty => "ui.inventory.empty",
            Self::InvQuest => "ui.inventory.quest",
            Self::InvLocked => "ui.inventory.locked",
            Self::InvEquipped => "ui.inventory.equipped",
            Self::MapTitle => "ui.automap.title",
            Self::MapHint => "ui.automap.hint",
            Self::MapProgress => "ui.automap.progress",
            Self::HudBoss => "ui.hud.boss",
            Self::PromptTalk => "ui.prompt.talk",
            Self::PromptOpen => "ui.prompt.open",
            Self::PromptClaim => "ui.prompt.claim",
            Self::PromptRest => "ui.prompt.rest",
            Self::PromptPull => "ui.prompt.pull",
            Self::PromptEnter => "ui.prompt.enter",
            Self::PromptSealed => "ui.prompt.sealed",
            Self::ToastItemUsed => "ui.toast.item_used",
            Self::ToastPotion => "ui.toast.potion",
            Self::ToastWallBroken => "ui.toast.wall_broken",
            Self::ToastBramblesBurned => "ui.toast.brambles_burned",
            Self::ToastSaved => "ui.toast.saved",
            Self::ToastShortcut => "ui.toast.shortcut",
            Self::ToastGateUnlocked => "ui.toast.gate_unlocked",
            Self::ToastRestored => "ui.toast.restored",
            Self::ToastSealed => "ui.toast.sealed",
            Self::ToastLangSwitched => "ui.toast.lang_switched",
            Self::AbilitySwordName => "ability.sword.name",
            Self::AbilityFlameName => "ability.flame.name",
            Self::AbilityFlameDesc1 => "ability.flame.desc1",
            Self::AbilityFlameDesc2 => "ability.flame.desc2",
            Self::AbilityFeatherName => "ability.feather.name",
            Self::AbilityFeatherDesc1 => "ability.feather.desc1",
            Self::AbilityFeatherDesc2 => "ability.feather.desc2",
            Self::AbilityBootsName => "ability.boots.name",
            Self::AbilityBootsDesc1 => "ability.boots.desc1",
            Self::AbilityBootsDesc2 => "ability.boots.desc2",
            Self::AbilityAcquiredPrefix => "ui.ability.acquired",
            Self::AbilityContinue => "ui.ability.continue",
            Self::GameOverTitle => "ui.gameover.title",
            Self::GameOverPrompt => "ui.gameover.prompt",
            Self::GameOverSub => "ui.gameover.sub",
            Self::ClearTitle => "ui.clear.title",
            Self::ClearTime => "ui.clear.time",
            Self::ClearMap => "ui.clear.map",
            Self::ClearFoes => "ui.clear.foes",
            Self::ClearPrompt => "ui.clear.prompt",
            Self::ErrInvalidScenario => "ui.error.invalid_scenario",
            Self::ErrMissingLang => "ui.error.missing_lang",
            Self::ErrSaveFailed => "ui.error.save_failed",
            Self::OptionsReturnTitle => "ui.options.return_title",
            Self::BossDefeatedTitle => "ui.boss.defeated_title",
            Self::BossDefeatedDesc1 => "ui.boss.defeated_desc1",
            Self::BossDefeatedDesc2 => "ui.boss.defeated_desc2",
        }
    }

    /// Built-in English fallback string sliced from a single packed UTF-8 blob so LLVM
    /// never emits a pointer lookup table in `.data.rel.ro` (keeps LDM1 XAP 100% relocatable!).
    pub fn fallback_en(self) -> &'static str {
        const BLOB: &str = concat!(
            "New Adventure\0",                           // 0
            "Continue Save\0",                           // 1
            "Scenarios\0",                               // 2
            "Language\0",                                // 3
            "Options & Credits\0",                       // 4
            "F5:JUMP F4:ATK DEL:MAG BK:DASH\0",          // 5
            "Language\0",                                // 6
            "[F5]OK [BK]Back\0",                         // 7
            "*\0",                                       // 8
            "Options\0",                                 // 9
            "FM Audio:\0",                               // 10
            "ON\0",                                      // 11
            "OFF\0",                                     // 12
            "Language:\0",                               // 13
            "F5:Jump F4:Atk Del:Flame Bk:Dash\0",        // 14
            "Credits\0",                                 // 15
            "[F5]Toggle [BK]Back\0",                     // 16
            "Credits\0",                                 // 17
            "LittleSorcery - Siska Tech Lab.\0",         // 18
            "Font: LittleDO Text (OFL-1.1)\0",           // 19
            "Translation:\0",                            // 20
            "Scenario Archive\0",                        // 21
            "[F5]Load [BK]Back\0",                       // 22
            "By:\0",                                     // 23
            "ID:\0",                                     // 24
            "Rooms:\0",                                  // 25
            "Areas:\0",                                  // 26
            "Drop .LSC in /scenarios/ on SD\0",          // 27
            "Inventory\0",                               // 28
            "[TAB]Map [BK]Close\0",                      // 29
            "Relics\0",                                  // 30
            "Items [F5]\0",                              // 31
            "(No Items)\0",                              // 32
            "Quest:\0",                                  // 33
            "- Locked\0",                                // 34
            "[E]\0",                                     // 35
            "Automap\0",                                 // 36
            "[TAB]Opt [BK]Close\0",                      // 37
            "Map:\0",                                    // 38
            "BOSS\0",                                    // 39
            "[UP] Talk\0",                               // 40
            "[UP] Open\0",                               // 41
            "[UP] Claim\0",                              // 42
            "[UP] Rest\0",                               // 43
            "[UP] Pull\0",                               // 44
            "[UP] Enter\0",                              // 45
            "Sealed\0",                                  // 46
            "Item used\0",                               // 47
            "Drank potion\0",                            // 48
            "Wall shattered!\0",                         // 49
            "Brambles burned!\0",                        // 50
            "Rested & saved!\0",                         // 51
            "Shortcut opened!\0",                        // 52
            "Gate unlocked!\0",                          // 53
            "HP & MP restored!\0",                       // 54
            "Passage is sealed\0",                       // 55
            "Language updated\0",                        // 56
            "Iron Blade\0",                              // 57
            "Flame Bolt\0",                              // 58
            "Press [Del/C] to cast fire (3 MP).\0",      // 59
            "Burns bramble gates & weak foes!\0",        // 60
            "Spirit Feather\0",                          // 61
            "Press [F5/Z] mid-air: double jump!\0",      // 62
            "Reach high ledges & hidden vaults.\0",      // 63
            "Gale Boots\0",                              // 64
            "Press [Back/V] for an evade dash!\0",       // 65
            "Cross wide gaps & dodge attacks.\0",        // 66
            "Acquired:\0",                               // 67
            "Press [F5 / Enter]\0",                      // 68
            "Fallen in Battle\0",                        // 69
            "Press [F5] to revive\0",                    // 70
            "at last checkpoint\0",                      // 71
            "Scenario Complete\0",                       // 72
            "Time:\0",                                   // 73
            "Explored:\0",                               // 74
            "Foes:\0",                                   // 75
            "Press [F5] for Title\0",                    // 76
            "Invalid scenario package\0",                // 77
            "Language pack missing (EN)\0",              // 78
            "Save data unreadable\0",                    // 79
            "Return to Title\0",                         // 80
            "Guardian Vanquished!\0",                    // 81
            "The dark seal has shattered!\0",            // 82
            "Report to Elder Rowan in Village.\0",       // 83
        );
        let target = self as usize;
        let bytes = BLOB.as_bytes();
        let mut idx = 0usize;
        let mut start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == 0 {
                if idx == target {
                    return &BLOB[start..i];
                }
                idx += 1;
                start = i + 1;
            }
            i += 1;
        }
        ""
    }
}

/// Errors returned when validating an untrusted `LSL1` binary language pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangError {
    TooShort,
    TooLarge,
    BadMagic,
    UnsupportedFormatVersion,
    UnsupportedEngineVersion,
    BadLength,
    BadCrc,
    BadLangCode,
    SectionOutOfBounds,
    DuplicateOrUnsortedKey,
    InvalidUtf8,
    InvalidGlyphScalar,
}

#[inline]
fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Validated zero-copy view over an `LSL1` binary language pack.
#[derive(Clone, Copy)]
pub struct LangPack<'a> {
    bytes: &'a [u8],
    pub lang_code: [u8; 4],
    pub scenario_id: [u8; 16],
    meta_off: usize,
    ui_table_off: usize,
    ui_count: u16,
    scen_table_off: usize,
    scen_count: u16,
    glyph_table_off: usize,
    glyph_count: u16,
    pub flags: u16,
}

impl<'a> LangPack<'a> {
    /// Strictly validate an untrusted `LSL1` binary buffer.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, LangError> {
        if bytes.len() < LSL_HEADER_BYTES {
            return Err(LangError::TooShort);
        }
        if bytes.len() > MAX_LANG_PACK_BYTES {
            return Err(LangError::TooLarge);
        }
        if bytes[0..4] != LSL_MAGIC {
            return Err(LangError::BadMagic);
        }
        let fmaj = rd_u16(bytes, 4);
        let fmin = rd_u16(bytes, 6);
        if fmaj != LSL_FORMAT_MAJOR || fmin > LSL_FORMAT_MINOR {
            return Err(LangError::UnsupportedFormatVersion);
        }
        let emaj = rd_u16(bytes, 8);
        let emin = rd_u16(bytes, 10);
        if emaj > ENGINE_VERSION_MAJOR || (emaj == ENGINE_VERSION_MAJOR && emin > ENGINE_VERSION_MINOR)
        {
            return Err(LangError::UnsupportedEngineVersion);
        }
        let total_bytes = rd_u32(bytes, 32) as usize;
        if total_bytes != bytes.len() {
            return Err(LangError::BadLength);
        }
        // Verify CRC32 with CRC field zeroed (fast branchless nibble LUT)
        let stored_crc = rd_u32(bytes, LSL_CRC_OFFSET);
        if crate::types::crc32_zero_u32(bytes, LSL_CRC_OFFSET) != stored_crc {
            return Err(LangError::BadCrc);
        }

        let mut lang_code = [0u8; 4];
        lang_code.copy_from_slice(&bytes[12..16]);
        if !lang_code[0].is_ascii_lowercase() || !lang_code[1].is_ascii_lowercase() {
            return Err(LangError::BadLangCode);
        }
        let mut scenario_id = [0u8; 16];
        scenario_id.copy_from_slice(&bytes[16..32]);

        let meta_off = rd_u32(bytes, 40) as usize;
        let ui_table_off = rd_u32(bytes, 44) as usize;
        let ui_count = rd_u16(bytes, 48);
        let scen_count = rd_u16(bytes, 50);
        let scen_table_off = rd_u32(bytes, 52) as usize;
        let glyph_table_off = rd_u32(bytes, 56) as usize;
        let glyph_count = rd_u16(bytes, 60);
        let flags = rd_u16(bytes, 62);

        // Validate 4 metadata string entries (each u16 off + u16 len = 16 B)
        if meta_off < LSL_HEADER_BYTES || meta_off.saturating_add(16) > bytes.len() {
            return Err(LangError::SectionOutOfBounds);
        }
        for m in 0..4 {
            let off = usize::from(rd_u16(bytes, meta_off + m * 4));
            let len = usize::from(rd_u16(bytes, meta_off + m * 4 + 2));
            let s = bytes
                .get(off..off.saturating_add(len))
                .ok_or(LangError::SectionOutOfBounds)?;
            core::str::from_utf8(s).map_err(|_| LangError::InvalidUtf8)?;
        }

        // Validate UI string table: sorted strictly increasing u16 keys (6 bytes/entry)
        Self::validate_str_table(bytes, ui_table_off, ui_count)?;
        // Validate Scenario string table: sorted strictly increasing u16 IDs (6 bytes/entry)
        Self::validate_str_table(bytes, scen_table_off, scen_count)?;

        // Validate sorted glyph table (36 bytes/record)
        let glyph_bytes = usize::from(glyph_count) * GLYPH_RECORD_BYTES;
        if glyph_table_off < LSL_HEADER_BYTES
            || glyph_table_off.saturating_add(glyph_bytes) > bytes.len()
        {
            return Err(LangError::SectionOutOfBounds);
        }
        let mut prev_scalar: Option<u32> = None;
        for g in 0..usize::from(glyph_count) {
            let raw = rd_u32(bytes, glyph_table_off + g * GLYPH_RECORD_BYTES);
            let cp = raw & 0x7FFF_FFFF;
            if char::from_u32(cp).is_none() {
                return Err(LangError::InvalidGlyphScalar);
            }
            if let Some(prev) = prev_scalar {
                if cp <= prev {
                    return Err(LangError::DuplicateOrUnsortedKey);
                }
            }
            prev_scalar = Some(cp);
        }

        Ok(Self {
            bytes,
            lang_code,
            scenario_id,
            meta_off,
            ui_table_off,
            ui_count,
            scen_table_off,
            scen_count,
            glyph_table_off,
            glyph_count,
            flags,
        })
    }

    fn validate_str_table(bytes: &[u8], table_off: usize, count: u16) -> Result<(), LangError> {
        let len_bytes = usize::from(count) * 6;
        if table_off < LSL_HEADER_BYTES || table_off.saturating_add(len_bytes) > bytes.len() {
            return Err(LangError::SectionOutOfBounds);
        }
        let mut prev_key: Option<u16> = None;
        for i in 0..usize::from(count) {
            let base = table_off + i * 6;
            let key = rd_u16(bytes, base);
            if let Some(prev) = prev_key {
                if key <= prev {
                    return Err(LangError::DuplicateOrUnsortedKey);
                }
            }
            prev_key = Some(key);
            let s_off = usize::from(rd_u16(bytes, base + 2));
            let s_len = usize::from(rd_u16(bytes, base + 4));
            let slice = bytes
                .get(s_off..s_off.saturating_add(s_len))
                .ok_or(LangError::SectionOutOfBounds)?;
            core::str::from_utf8(slice).map_err(|_| LangError::InvalidUtf8)?;
        }
        Ok(())
    }

    fn lookup_table(&self, table_off: usize, count: u16, key: u16) -> Option<&'a str> {
        let mut lo = 0usize;
        let mut hi = usize::from(count);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let base = table_off + mid * 6;
            let k = rd_u16(self.bytes, base);
            if k == key {
                let s_off = usize::from(rd_u16(self.bytes, base + 2));
                let s_len = usize::from(rd_u16(self.bytes, base + 4));
                return core::str::from_utf8(&self.bytes[s_off..s_off + s_len]).ok();
            } else if k < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }

    fn meta_str(&self, idx: usize) -> &'a str {
        let off = usize::from(rd_u16(self.bytes, self.meta_off + idx * 4));
        let len = usize::from(rd_u16(self.bytes, self.meta_off + idx * 4 + 2));
        core::str::from_utf8(&self.bytes[off..off + len]).unwrap_or("")
    }

    pub fn native_name(&self) -> &'a str {
        self.meta_str(0)
    }

    pub fn translator(&self) -> &'a str {
        self.meta_str(1)
    }

    pub fn license(&self) -> &'a str {
        self.meta_str(2)
    }

    pub fn font_name(&self) -> &'a str {
        self.meta_str(3)
    }

    pub fn ui_count(&self) -> u16 {
        self.ui_count
    }

    pub fn scen_count(&self) -> u16 {
        self.scen_count
    }

    pub fn glyph_count(&self) -> u16 {
        self.glyph_count
    }

    pub fn ui_str(&self, key: UiKey) -> Option<&'a str> {
        self.lookup_table(self.ui_table_off, self.ui_count, key as u16)
    }

    pub fn matches_scenario(&self, scenario: &Scenario<'_>) -> bool {
        self.scenario_id[0] == b'*' || self.scenario_id == scenario.header.scenario_id
    }

    pub fn scenario_str(&self, scenario: &Scenario<'_>, str_id: u16) -> Option<&'a str> {
        if !self.matches_scenario(scenario) {
            return None;
        }
        self.lookup_table(self.scen_table_off, self.scen_count, str_id)
    }

    /// Binary search embedded subset glyph table. Returns `(is_full_width_16px, &bitmap_32b)`.
    pub fn glyph(&self, ch: char) -> Option<(bool, &'a [u8; 32])> {
        let target = ch as u32;
        let mut lo = 0usize;
        let mut hi = usize::from(self.glyph_count);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let off = self.glyph_table_off + mid * GLYPH_RECORD_BYTES;
            let raw = rd_u32(self.bytes, off);
            let cp = raw & 0x7FFF_FFFF;
            if cp == target {
                let wide = (raw & 0x8000_0000) != 0;
                let bmp: &'a [u8; 32] = self.bytes[off + 4..off + 36].try_into().ok()?;
                return Some((wide, bmp));
            } else if cp < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }

    /// Lookup glyph index for scanline glyph caching.
    pub fn glyph_index(&self, ch: char) -> Option<u16> {
        let target = ch as u32;
        let mut lo = 0usize;
        let mut hi = usize::from(self.glyph_count);
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let off = self.glyph_table_off + mid * GLYPH_RECORD_BYTES;
            let cp = rd_u32(self.bytes, off) & 0x7FFF_FFFF;
            if cp == target {
                return Some(mid as u16);
            } else if cp < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        None
    }

    /// O(1) fetch by pre-resolved glyph index.
    #[inline]
    pub fn glyph_by_index(&self, idx: u16) -> Option<(bool, &'a [u8; 32])> {
        if idx >= self.glyph_count {
            return None;
        }
        let off = self.glyph_table_off + usize::from(idx) * GLYPH_RECORD_BYTES;
        let raw = rd_u32(self.bytes, off);
        let wide = (raw & 0x8000_0000) != 0;
        let bmp: &'a [u8; 32] = self.bytes[off + 4..off + 36].try_into().ok()?;
        Some((wide, bmp))
    }
}

/// Resolve an engine UI string with automatic fallback to embedded English.
#[inline]
pub fn tr_ui<'a>(lang: Option<LangPack<'a>>, key: UiKey) -> &'a str {
    lang.and_then(|l| l.ui_str(key))
        .unwrap_or_else(|| key.fallback_en())
}

/// Resolve a scenario string with automatic fallback to the scenario's embedded English string.
#[inline]
pub fn tr_scen<'a>(
    lang: Option<LangPack<'a>>,
    scenario: &Scenario<'a>,
    str_id: u16,
) -> &'a str {
    lang.and_then(|l| l.scenario_str(scenario, str_id))
        .or_else(|| scenario.string(str_id))
        .unwrap_or("")
}
