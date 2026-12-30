//! Localization Authoring, LDF1 Font Subsetting, Validation & LSL1 Compiler (LS-I18N-7).
//!
//! Capabilities:
//! - Extract translatable strings from scenario JSON into a translator template
//! - Detect missing keys, unused/unknown keys, duplicate JSON keys, placeholder mismatches
//! - Detect non-NFC combining sequences (ensuring Vietnamese & Latin diacritics match mixed.ldf)
//! - Extract minimal sorted glyph subset from LittleDOʳS public OFL-1.1 `mixed.ldf`
//! - Verify 100% font coverage (0 missing glyphs) and UI pixel-width overflow checks
//! - Compile & self-validate compact CRC32-protected `LSL1` language packs (<= 24 KiB)

use crate::json::Json;
use littlesorcery_engine::format::{ENGINE_VERSION_MAJOR, ENGINE_VERSION_MINOR, Scenario};
use littlesorcery_engine::i18n::{
    BUILTIN_LANG_COUNT, GLYPH_RECORD_BYTES, LSL_CRC_OFFSET, LSL_FORMAT_MAJOR, LSL_FORMAT_MINOR,
    LSL_HEADER_BYTES, LSL_MAGIC, LangPack, MAX_LANG_PACK_BYTES, UI_KEY_COUNT, UiKey,
    builtin_lang_native_name,
};
use littlesorcery_engine::types::crc32;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

/// Parsed `LDF1` font glyph table from `sdk/template/assets/phase9/mixed.ldf`.
pub struct LdfFont {
    glyphs: HashMap<u32, (bool, [u8; 32])>,
}

impl LdfFont {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        if bytes.len() < 24 || &bytes[0..4] != b"LDF1" {
            return Err(format!("{} is not a valid LDF1 font file", path.display()));
        }
        let count = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let off = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        if off + count * 36 > bytes.len() {
            return Err("LDF1 glyph table truncated".into());
        }
        let mut glyphs = HashMap::with_capacity(count);
        for i in 0..count {
            let p = off + i * 36;
            let cp = u32::from_le_bytes(bytes[p..p + 4].try_into().unwrap());
            let mut bmp = [0u8; 32];
            bmp.copy_from_slice(&bytes[p + 4..p + 36]);
            // Determine full-width (16px) vs half-width (8px): check right-byte ink OR CJK range
            let mut right_ink = false;
            for r in 0..16 {
                if bmp[r * 2 + 1] != 0 {
                    right_ink = true;
                    break;
                }
            }
            let wide = right_ink
                || matches!(
                    cp,
                    0x3000..=0x30FF
                        | 0x3400..=0x4DBF
                        | 0x4E00..=0x9FFF
                        | 0xAC00..=0xD7AF
                        | 0xF900..=0xFAFF
                        | 0xFF01..=0xFF60
                );
            glyphs.insert(cp, (wide, bmp));
        }
        Ok(Self { glyphs })
    }

    pub fn get(&self, ch: char) -> Option<(bool, [u8; 32])> {
        self.glyphs.get(&(ch as u32)).copied()
    }

    pub fn measure_px(&self, text: &str) -> i32 {
        let mut w = 0i32;
        for ch in text.chars() {
            let wide = self.get(ch).map_or(false, |(w, _)| w);
            w += if wide { 16 } else { 8 };
        }
        w
    }
}

/// Detect duplicate keys inside a JSON `"strings": { ... }` object using raw text scanning.
fn check_duplicate_json_keys(src: &str, file_label: &str) -> Result<(), String> {
    let Some(pos) = src.find("\"strings\"") else {
        return Ok(());
    };
    let tail = &src[pos..];
    let Some(open) = tail.find('{') else {
        return Ok(());
    };
    let mut seen = BTreeSet::new();
    let bytes = tail[open + 1..].as_bytes();
    let mut i = 0usize;
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => { depth += 1; i += 1; }
            b'}' => { depth -= 1; i += 1; }
            b'"' if depth == 1 => {
                let start = i + 1;
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' { i += 2; continue; }
                    if bytes[i] == b'"' { break; }
                    i += 1;
                }
                let key = &tail[open + 1 + start..open + 1 + i];
                i += 1;
                // Skip whitespace and check if followed by ':' (meaning it's a key, not a value)
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b':' {
                    if !seen.insert(key.to_string()) {
                        return Err(format!("{file_label}: duplicate translation key '{key}'"));
                    }
                }
            }
            _ => i += 1,
        }
    }
    Ok(())
}

/// Verify no combining diacritical marks (U+0300..=U+036F) remain uncomposed (enforces NFC!).
fn check_nfc(text: &str, key: &str) -> Result<(), String> {
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x0300..=0x036F).contains(&cp) {
            return Err(format!(
                "key '{key}' contains decomposed combining mark U+{cp:04X}; normalize to Unicode NFC!"
            ));
        }
    }
    Ok(())
}

/// Extract brace/printf placeholders (`{0}`, `{name}`, `%d`, `%s`) to verify parity across languages.
fn extract_placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(end) = s[i..].find('}') {
                out.push(s[i..=i + end].to_string());
                i += end + 1;
                continue;
            }
        } else if bytes[i] == b'%' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
            out.push(s[i..i + 2].to_string());
            i += 2;
            continue;
        }
        i += 1;
    }
    out.sort();
    out
}

/// Build the ordered list of `(semantic_key, scenario_string_pool_id, english_text)` from a scenario.
pub fn scenario_string_mapping(
    scen_json_src: &str,
    scenario: &Scenario<'_>,
) -> Result<Vec<(String, u16, String)>, String> {
    let root = Json::parse(scen_json_src)?;
    let mut out = Vec::new();

    let mut push = |key: String, str_id: u16| {
        let en = scenario.string(str_id).unwrap_or("").to_string();
        out.push((key, str_id, en));
    };

    push("scenario.title".into(), scenario.header.title_str);
    push("scenario.author".into(), scenario.header.author_str);
    push("scenario.description".into(), scenario.header.desc_str);

    for i in 0..scenario.area_count() {
        if let Some(a) = scenario.area(i as u8) {
            push(format!("area.{i}.name"), a.name_str);
        }
    }
    for i in 0..scenario.room_count() {
        if let Some(r) = scenario.room(i as u8) {
            push(format!("room.{i}.name"), r.name_str);
        }
    }
    for i in 0..scenario.item_count() {
        if let Some(it) = scenario.item(i as u8) {
            push(format!("item.{i}.name"), it.name_str);
            push(format!("item.{i}.desc"), it.desc_str);
        }
    }
    for i in 0..scenario.quest_count() {
        if let Some(q) = scenario.quest(i as u8) {
            push(format!("quest.{i}.name"), q.name_str);
            push(format!("quest.{i}.hint"), q.hint_str);
        }
    }
    let bosses_len = root.req("bosses")?.as_arr()?.len();
    for i in 0..bosses_len {
        if let Some(b) = scenario.boss(i as u16) {
            push(format!("boss.{i}.name"), b.name_str);
        }
    }
    let dlgs_len = root.req("dialogues")?.as_arr()?.len();
    for i in 0..dlgs_len {
        if let Some(d) = scenario.dialogue(i as u16) {
            push(format!("dlg.{i}.speaker"), d.speaker_str);
            push(format!("dlg.{i}.line1"), d.line1_str);
            if !scenario.string(d.line2_str).unwrap_or("").is_empty() {
                push(format!("dlg.{i}.line2"), d.line2_str);
            }
        }
    }

    Ok(out)
}

/// Extract a clean JSON translation template for translators from any scenario JSON + compiled LSC1.
pub fn extract_translation_template(
    scen_json_path: &Path,
    lsc_bytes: &[u8],
    out_path: &Path,
) -> Result<usize, String> {
    let scen_src = fs::read_to_string(scen_json_path)
        .map_err(|e| format!("read {}: {e}", scen_json_path.display()))?;
    let scenario = Scenario::parse(lsc_bytes).map_err(|e| format!("parse lsc: {e:?}"))?;
    let mapping = scenario_string_mapping(&scen_src, &scenario)?;

    let mut s = String::new();
    s.push_str("{\n");
    s.push_str("  \"format\": \"littlesorcery-scenario-lang-v1\",\n");
    s.push_str(&format!("  \"scenario_id\": \"{}\",\n", scenario.scenario_id_str()));
    s.push_str("  \"lang\": \"xx\",\n");
    s.push_str("  \"translator\": \"YOUR NAME HERE\",\n");
    s.push_str("  \"license\": \"MIT / Apache-2.0\",\n");
    s.push_str("  \"strings\": {\n");
    for (i, (key, _id, en)) in mapping.iter().enumerate() {
        let esc = en.replace('\\', "\\\\").replace('"', "\\\"");
        s.push_str(&format!(
            "    \"{key}\": \"{esc}\"{}\n",
            if i + 1 < mapping.len() { "," } else { "" }
        ));
    }
    s.push_str("  }\n}\n");

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(out_path, s).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok(mapping.len())
}

/// UI pixel-width limits per key to detect overflow at compile time (LS-I18N-7).
fn ui_max_width_px(key: UiKey) -> i32 {
    match key {
        UiKey::MenuNewGame
        | UiKey::MenuContinue
        | UiKey::MenuScenarios
        | UiKey::MenuLanguage
        | UiKey::MenuOptions => 164,
        UiKey::HudBoss => 40,
        UiKey::InvTitle => 144,
        UiKey::InvHint => 150,
        UiKey::MapTitle => 132,
        UiKey::MapHint => 176,
        UiKey::AbilityFlameDesc1
        | UiKey::AbilityFlameDesc2
        | UiKey::AbilityFeatherDesc1
        | UiKey::AbilityFeatherDesc2
        | UiKey::AbilityBootsDesc1
        | UiKey::AbilityBootsDesc2 => 272,
        UiKey::PromptTalk
        | UiKey::PromptOpen
        | UiKey::PromptClaim
        | UiKey::PromptRest
        | UiKey::PromptPull
        | UiKey::PromptEnter
        | UiKey::PromptSealed => 120,
        _ => 280,
    }
}

pub struct LangCompileReport {
    pub lang_code: String,
    pub scenario_id: String,
    pub total_bytes: usize,
    pub ui_strings: usize,
    pub scen_strings: usize,
    pub glyph_count: usize,
    pub glyph_bytes: usize,
    pub string_bytes: usize,
    pub missing_keys: Vec<String>,
    pub unused_keys: Vec<String>,
    pub width_warnings: Vec<String>,
}

/// Compile UI JSON + Scenario Lang JSON + LDF1 Font -> validated compact `LSL1` binary pack.
pub fn compile_lang_pack(
    ui_json_path: &Path,
    scen_lang_path: &Path,
    scen_json_path: &Path,
    lsc_bytes: &[u8],
    ldf_path: &Path,
    out_lsl_path: &Path,
) -> Result<LangCompileReport, String> {
    let ui_src = fs::read_to_string(ui_json_path)
        .map_err(|e| format!("read {}: {e}", ui_json_path.display()))?;
    let sc_lang_src = fs::read_to_string(scen_lang_path)
        .map_err(|e| format!("read {}: {e}", scen_lang_path.display()))?;
    let scen_src = fs::read_to_string(scen_json_path)
        .map_err(|e| format!("read {}: {e}", scen_json_path.display()))?;

    check_duplicate_json_keys(&ui_src, &ui_json_path.display().to_string())?;
    check_duplicate_json_keys(&sc_lang_src, &scen_lang_path.display().to_string())?;

    let ui_root = Json::parse(&ui_src)?;
    let sc_root = Json::parse(&sc_lang_src)?;
    let scenario = Scenario::parse(lsc_bytes).map_err(|e| format!("parse lsc: {e:?}"))?;
    let font = LdfFont::load(ldf_path)?;

    let lang_str = ui_root.req_str("lang")?;
    if lang_str.len() < 2 || lang_str.len() > 4 || !lang_str.is_ascii() {
        return Err(format!("invalid lang code '{lang_str}'"));
    }
    let sc_lang = sc_root.req_str("lang")?;
    if sc_lang != lang_str {
        return Err(format!("lang mismatch: ui='{lang_str}' vs scenario='{sc_lang}'"));
    }
    let mut lang_code = [0u8; 4];
    lang_code[..lang_str.len()].copy_from_slice(lang_str.as_bytes());

    let native_name = ui_root.req_str("native_name")?;
    let translator = sc_root
        .get("translator")
        .and_then(|v| v.as_str().ok())
        .or_else(|| ui_root.get("translator").and_then(|v| v.as_str().ok()))
        .unwrap_or("Unknown");
    let license = ui_root
        .get("license")
        .and_then(|v| v.as_str().ok())
        .unwrap_or("MIT / Apache-2.0");
    let font_name = ui_root
        .get("font")
        .and_then(|v| v.as_str().ok())
        .unwrap_or("LittleDO Text (OFL-1.1)");

    let mut missing_keys = Vec::new();
    let mut unused_keys = Vec::new();
    let mut width_warnings = Vec::new();

    // 1. Collect UI strings keyed by u16 UiKey
    let ui_obj = match ui_root.req("strings")? {
        Json::Object(m) => m,
        _ => return Err("ui strings must be an object".into()),
    };
    let mut known_ui_names = BTreeSet::new();
    let mut ui_entries: BTreeMap<u16, String> = BTreeMap::new();
    for id in 0..UI_KEY_COUNT as u16 {
        let key = UiKey::from_u16(id).unwrap();
        let kname = key.key_name();
        known_ui_names.insert(kname);
        if let Some(val) = ui_obj.get(kname) {
            let text = val.as_str()?.to_string();
            check_nfc(&text, kname)?;
            // Placeholder parity check against built-in English
            let en_ph = extract_placeholders(key.fallback_en());
            let tr_ph = extract_placeholders(&text);
            if en_ph != tr_ph {
                return Err(format!(
                    "placeholder mismatch for '{kname}': expected {en_ph:?}, got {tr_ph:?}"
                ));
            }
            let px = font.measure_px(&text);
            let max_px = ui_max_width_px(key);
            if px > max_px {
                width_warnings.push(format!("{kname}: {px}px > {max_px}px ('{text}')"));
            }
            ui_entries.insert(id, text);
        } else {
            missing_keys.push(kname.to_string());
        }
    }
    for k in ui_obj.keys() {
        if !known_ui_names.contains(k.as_str()) {
            unused_keys.push(format!("ui:{k}"));
        }
    }

    // 2. Collect Scenario strings keyed by compiled LSC1 string pool ID
    let sc_obj = match sc_root.req("strings")? {
        Json::Object(m) => m,
        _ => return Err("scenario strings must be an object".into()),
    };
    let mapping = scenario_string_mapping(&scen_src, &scenario)?;
    let mut known_sc_names = BTreeSet::new();
    let mut scen_entries: BTreeMap<u16, String> = BTreeMap::new();
    for (kname, str_id, en_text) in &mapping {
        known_sc_names.insert(kname.as_str());
        if let Some(val) = sc_obj.get(kname) {
            let text = val.as_str()?.to_string();
            check_nfc(&text, kname)?;
            let en_ph = extract_placeholders(en_text);
            let tr_ph = extract_placeholders(&text);
            if en_ph != tr_ph {
                return Err(format!(
                    "placeholder mismatch for '{kname}': expected {en_ph:?}, got {tr_ph:?}"
                ));
            }
            if kname.starts_with("area.") && font.measure_px(&text) > 96 {
                width_warnings.push(format!("{kname}: {}px > 96px HUD ('{text}')", font.measure_px(&text)));
            }
            if kname.starts_with("item.") && kname.ends_with(".name") && font.measure_px(&text) > 128 {
                width_warnings.push(format!("{kname}: {}px > 128px Inv ('{text}')", font.measure_px(&text)));
            }
            scen_entries.insert(*str_id, text);
        } else {
            missing_keys.push(kname.clone());
        }
    }
    for k in sc_obj.keys() {
        if !known_sc_names.contains(k.as_str()) {
            unused_keys.push(format!("scen:{k}"));
        }
    }

    // 3. Extract minimal required glyph set (including ALL native language names + ASCII basics!)
    let mut chars = BTreeSet::<char>::new();
    for ch in ' '..='~' {
        chars.insert(ch);
    }
    for i in 0..BUILTIN_LANG_COUNT {
        for ch in builtin_lang_native_name(i).chars() {
            chars.insert(ch);
        }
    }
    for s in [native_name, translator, license, font_name] {
        for ch in s.chars() {
            chars.insert(ch);
        }
    }
    for s in ui_entries.values().chain(scen_entries.values()) {
        for ch in s.chars() {
            if ch != '\n' && ch != '\r' {
                chars.insert(ch);
            }
        }
    }

    let mut missing_glyphs = Vec::new();
    let mut glyph_records: Vec<(u32, [u8; 32])> = Vec::with_capacity(chars.len());
    for ch in &chars {
        if let Some((wide, bmp)) = font.get(*ch) {
            let raw_cp = (*ch as u32) | if wide { 0x8000_0000 } else { 0 };
            glyph_records.push((raw_cp, bmp));
        } else {
            missing_glyphs.push(*ch);
        }
    }
    if !missing_glyphs.is_empty() {
        let list: Vec<String> = missing_glyphs
            .iter()
            .map(|c| format!("'{}' (U+{:04X})", c, *c as u32))
            .collect();
        return Err(format!(
            "font coverage error in {}: missing {} glyphs: {}",
            ldf_path.display(),
            missing_glyphs.len(),
            list.join(", ")
        ));
    }

    // 4. Encode LSL1 binary layout
    let meta_off = LSL_HEADER_BYTES;
    let ui_table_off = meta_off + 16;
    let scen_table_off = ui_table_off + ui_entries.len() * 6;
    let blob_start = scen_table_off + scen_entries.len() * 6;

    let mut blob = Vec::new();
    let mut intern_blob = |s: &str| -> (u16, u16) {
        let off = (blob_start + blob.len()) as u16;
        let len = s.len() as u16;
        blob.extend_from_slice(s.as_bytes());
        (off, len)
    };

    let meta_ptrs = [
        intern_blob(native_name),
        intern_blob(translator),
        intern_blob(license),
        intern_blob(font_name),
    ];
    let mut ui_ptrs = Vec::with_capacity(ui_entries.len());
    for (&k, v) in &ui_entries {
        let (off, len) = intern_blob(v);
        ui_ptrs.push((k, off, len));
    }
    let mut scen_ptrs = Vec::with_capacity(scen_entries.len());
    for (&k, v) in &scen_entries {
        let (off, len) = intern_blob(v);
        scen_ptrs.push((k, off, len));
    }

    let mut out = vec![0u8; LSL_HEADER_BYTES];
    for (off, len) in meta_ptrs {
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    for (k, off, len) in ui_ptrs {
        out.extend_from_slice(&k.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    for (k, off, len) in scen_ptrs {
        out.extend_from_slice(&k.to_le_bytes());
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    let string_bytes = blob.len();
    out.extend_from_slice(&blob);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    let glyph_table_off = out.len();
    for (raw_cp, bmp) in &glyph_records {
        out.extend_from_slice(&raw_cp.to_le_bytes());
        out.extend_from_slice(bmp);
    }

    if out.len() > MAX_LANG_PACK_BYTES {
        return Err(format!(
            "LSL1 pack too large: {} B > {} B budget",
            out.len(),
            MAX_LANG_PACK_BYTES
        ));
    }

    // Fill 64-byte header
    let flags: u16 = 1 | if lang_str == "ja" { 2 } else { 0 };
    out[0..4].copy_from_slice(&LSL_MAGIC);
    out[4..6].copy_from_slice(&LSL_FORMAT_MAJOR.to_le_bytes());
    out[6..8].copy_from_slice(&LSL_FORMAT_MINOR.to_le_bytes());
    out[8..10].copy_from_slice(&ENGINE_VERSION_MAJOR.to_le_bytes());
    out[10..12].copy_from_slice(&ENGINE_VERSION_MINOR.to_le_bytes());
    out[12..16].copy_from_slice(&lang_code);
    out[16..32].copy_from_slice(&scenario.header.scenario_id);
    let total_len = out.len() as u32;
    out[32..36].copy_from_slice(&total_len.to_le_bytes());
    out[LSL_CRC_OFFSET..LSL_CRC_OFFSET + 4].copy_from_slice(&[0; 4]);
    out[40..44].copy_from_slice(&(meta_off as u32).to_le_bytes());
    out[44..48].copy_from_slice(&(ui_table_off as u32).to_le_bytes());
    out[48..50].copy_from_slice(&(ui_entries.len() as u16).to_le_bytes());
    out[50..52].copy_from_slice(&(scen_entries.len() as u16).to_le_bytes());
    out[52..56].copy_from_slice(&(scen_table_off as u32).to_le_bytes());
    out[56..60].copy_from_slice(&(glyph_table_off as u32).to_le_bytes());
    out[60..62].copy_from_slice(&(glyph_records.len() as u16).to_le_bytes());
    out[62..64].copy_from_slice(&flags.to_le_bytes());

    let sum = crc32(&out);
    out[LSL_CRC_OFFSET..LSL_CRC_OFFSET + 4].copy_from_slice(&sum.to_le_bytes());

    // Self-verify through the exact untrusted engine parser!
    LangPack::parse(&out).map_err(|e| format!("compiled LSL1 failed self-validation: {e:?}"))?;

    if let Some(parent) = out_lsl_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    fs::write(out_lsl_path, &out).map_err(|e| format!("write {}: {e}", out_lsl_path.display()))?;

    Ok(LangCompileReport {
        lang_code: lang_str.to_string(),
        scenario_id: scenario.scenario_id_str().to_string(),
        total_bytes: out.len(),
        ui_strings: ui_entries.len(),
        scen_strings: scen_entries.len(),
        glyph_count: glyph_records.len(),
        glyph_bytes: glyph_records.len() * GLYPH_RECORD_BYTES,
        string_bytes,
        missing_keys,
        unused_keys,
        width_warnings,
    })
}
