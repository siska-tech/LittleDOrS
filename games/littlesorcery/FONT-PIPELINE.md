# LittleSorcery Multilingual Font Pipeline

## 1. Source Font Asset & Primary-Source License Audit

LittleSorcery reuses the public multilingual bitmap font shipped in the LittleDOʳS SDK template:

- **Source file**: `sdk/template/assets/phase9/mixed.ldf` (`260,592 B`, `LDF1` format)
- **Font family**: **LittleDO Text** (derived from **GNU Unifont-JP 17.0.01**, `source_sha256: a9024c6525f6a1bd32993616c1b30195cf69180795f61882a23f8e68443483b5`)
- **Primary-source license**: **SIL Open Font License 1.1** (verified against `sdk/template/assets/phase9/NOTICE.md`, `manifest.json`, and `OFL-1.1.txt`; `Jiskan16` glyphs Public Domain)
- **Subsetting obligation**: Under SIL OFL 1.1 Clauses 2 and 5, `.LSL` language packs embedding subset glyphs from `mixed.ldf` are Modified Versions of the Font Software. Accordingly:
  1. `OFL-1.1.txt` is shipped verbatim both at the package root and inside `sd/lang/OFL-1.1.txt` alongside all `*.LSL` packs.
  2. Each `.LSL` pack header declares `"OFL-1.1 (glyphs) / MIT-Apache-2.0 (text)"`.
  3. Full upstream copyright (`1998–2025 Roman Czyborra, Paul Hardy, ...`) is preserved in `THIRD-PARTY-NOTICES.md`.
  4. `LSORCERY.XAP` itself contains **zero** OFL-1.1 glyphs (only its original 5×7 ASCII fallback).
- **Coverage**: 7,238 precomposed glyphs — ASCII (95), Latin-1 (96), Vietnamese extended NFC (102), Hiragana/Katakana (252), JIS X 0208 Kanji (6,879), symbols (22).

## 2. Why Per-Pack Subset Embedding Was Chosen

| Strategy | RAM Footprint | VFS I/O per Frame | Supports Future Kanji/Scripts Without Engine Recompile? |
| --- | --- | --- | --- |
| Full `mixed.ldf` in RAM | 260 KiB (exceeds arena headroom) | 0 | Only JIS X 0208 |
| On-demand SD glyph streaming | ~4 KiB cache | Stalls 30 FPS scanline loop | Yes, with SD latency risk |
| **Subset glyphs embedded in `.LSL` (Chosen)** | **24 KiB static `.bss` (`LANG_BUF`)** | **0 B/frame (loaded once on boot/switch)** | **Yes — 100% zero engine recompile!** |

## 3. Exact Vertical Ink Bounds & Diacritic Safety (Native 320×320 UI)

Empirical inspection of `mixed.ldf` confirmed that Vietnamese stacked diacritics and Japanese Kanji span the full 16-pixel vertical cell:
- Upper marks (`Ắ`, `ắ`, `Ờ`, `Ử`, `本`, `域`, `険`): ink begins at **row 0**.
- Lower dots & descenders (`Ệ`, `ệ`, `Ậ`, `ậ`, `g`, `y`): ink extends to **row 15**.

In `LittleSorcery 0.1.0` (native **320×320**), `engine/src/font.rs::draw_utf8_line` renders all 16 vertical rows (`dy in 0..16`) without clipping, and every full-screen UI surface reserves generous vertical bands (24 px HUD with 3 px top/bottom margins, 96 px Dialogue window with 20 px line pitch across 3 lines, 284 px Inventory and Automap sheets).

## 4. Text Layout Features (`engine/src/font.rs`, `engine/src/dialogue.rs`)

- **Half-width / full-width measurement**: 8 px for ASCII & Vietnamese NFC; 16 px for Kana & Kanji (encoded directly in bit 31 of each `LSL1` glyph record).
- **Word & character wrapping (`wrap_text`)**: Space-boundary wrapping for English/Vietnamese, character wrapping with basic Japanese line-start kinsoku (`、。！？）」』・ー` and small Kana forbidden at line start), and clean UTF-8 boundary splitting for overlong words.
- **Multi-page 3-line dialogue pagination (`engine/src/dialogue.rs`)**: Automatically paginates long translated dialogues into **3-line pages** in the bottom 96 px dialogue window and reveals text by Unicode scalar count (`take_chars`), never slicing inside multi-byte UTF-8 sequences.
- **Missing glyph fallback**: Draws an explicit hollow rectangle `□` (8×16 or 16×16) if a runtime string ever contains a scalar absent from the active `.LSL` pack; if no `.LSL` pack is loaded, falls back cleanly to the built-in 5×7 ASCII bitmap font.
