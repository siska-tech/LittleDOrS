# LittleSorcery Localization Architecture

LittleSorcery is designed as a language-independent official LittleDOʳS SDK reference engine so community authors can ship scenarios and translations worldwide without recompiling the engine or modifying LittleDOʳS Core.

## 1. Five-Layer Separation

| Layer | Artifact / Location | Responsibility |
| --- | --- | --- |
| 1. Game Engine | `engine/`, `xap/` (`LSORCERY.XAP`) | Simulation, physics, combat, events, rendering, audio. References **only** stable integer IDs (`UiKey`, `item_id`, `room_id`, `flag_id`, `dialogue_id`). Never inspects translated text in game logic. |
| 2. Language-Independent Scenario | `scenarios/*/scenario.json` -> `*.LSC` | Rooms, tiles, spawns, transitions, events, flags, bosses, audio bank, plus embedded English fallback string pool. |
| 3. Engine Common UI Translations | `i18n/ui.<lang>.json` | 80 hierarchical UI keys (`ui.menu.*`, `ui.inventory.*`, `ability.*`, `ui.toast.*`, `ui.error.*`, etc.). Updatable independently of scenarios. |
| 4. Scenario-Specific Translations | `scenarios/*/lang/<lang>.json` | Semantic scenario keys (`scenario.title`, `area.*.name`, `room.*.name`, `item.*`, `quest.*`, `boss.*`, `dlg.*`). |
| 5. Font Assets & Subset Glyphs | `sdk/template/assets/phase9/mixed.ldf` (OFL-1.1) -> embedded subset in `*.LSL` | Minimal sorted 8×16 / 16×16 1bpp glyph subset compiled into each `.LSL` pack so new Kanji or scripts require **zero** engine recompile. |

## 2. Supported Languages & Fallback Chain

Initial release (+ i18n/FM update) fully supports:

- **English (`en`)** — Default fallback language
- **日本語 (`ja`)** — Classic Japanese PC RPG style (AI draft; pending native-speaker review)
- **Tiếng Việt (`vi`)** — Natural modern Vietnamese fantasy style (AI draft; pending native-speaker review)

Runtime resolution order (`engine/src/i18n.rs`):
1. Active validated `LSL1` pack in static 24 KiB `LANG_BUF` (`ui_str(key)` / `scenario_str(scenario, id)`).
2. If the scenario ID in `.LSL` does not match the active `.LSC` (and is not `*`), scenario strings automatically fall back to the `.LSC` embedded English pool while UI strings remain translated.
3. If a key or `.LSL` pack is missing or corrupt (CRC32/version/bounds failure), the engine falls back cleanly to embedded English with zero crashes or resource leaks.

## 3. Language Persistence & Save Compatibility

- `RpgState.lang_code: [u8; 4]` persists the selected ISO code (`"en\0\0"`, `"ja\0\0"`, `"vi\0\0"`) in reserved bytes `118..122` of the 128-byte `LSV1` save format (`engine/src/save.rs`).
- Pre-i18n `LSV1` saves (`bytes[118..122] == [0, 0, 0, 0]`) remain 100% readable and default to `"en"`.
- Starting a new game or switching scenarios preserves `lang_code`.
- Saves store only numeric IDs (`room_id`, `abilities`, `flags`, `inventory[].item_id`, `visited_rooms`), so games started in English can be saved and continued seamlessly in Japanese or Vietnamese (and vice versa).
- Public LittleDOʳS SDK 1.0/1.1 does not expose an OS locale query API; LittleSorcery therefore defaults to English on first boot without requesting any Core API changes.

## 4. Extensibility & Current Script Constraints

- **Adding new LTR scripts** (French, German, Spanish, Portuguese, Korean Hangul, Simplified/Traditional Chinese, Cyrillic): supply `ui.<lang>.json` + scenario `<lang>.json` and an `LDF1` source font containing the required glyphs; compile to `.LSL` via `littlesorcery-cli compile-lang`. No engine recompile is required.
- **Explicitly out of scope for `LittleSorcery 0.1.0`**: Right-to-Left (RTL) bidirectional layout (Arabic, Hebrew) and complex OpenType/HarfBuzz shaping (Devanagari, Thai, Khmer, Arabic ligatures). Only precomposed Unicode NFC scalar-to-glyph scripts are supported by the fixed-grid 8×16/16×16 scanline renderer.
