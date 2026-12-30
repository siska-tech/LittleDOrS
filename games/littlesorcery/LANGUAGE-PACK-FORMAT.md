# LittleSorcery Language Pack Binary Specification (`LSL1`)

External `.LSL` language packs are treated as **untrusted binary input** by `littlesorcery_engine::i18n::LangPack::parse`. Every length, version, offset, key ordering, UTF-8 byte sequence, Unicode scalar, and IEEE CRC32 checksum is verified before rendering a single pixel.

## 1. Fixed Header (64 Bytes, Little-Endian)

| Offset | Size | Field | Validation Rule |
| --- | --- | --- | --- |
| `0x00` | 4 | `magic` | Must equal `b"LSL1"` |
| `0x04` | 2 | `format_major` | Must equal `1` |
| `0x06` | 2 | `format_minor` | Must be `<= 0` |
| `0x08` | 2 | `min_engine_major` | Must be `<= ENGINE_VERSION_MAJOR` (`0`) |
| `0x0A` | 2 | `min_engine_minor` | Must be `<= ENGINE_VERSION_MINOR` (`1`) |
| `0x0C` | 4 | `lang_code` | Lowercase ASCII ISO code, zero-padded (e.g. `b"ja\0\0"`) |
| `0x10` | 16 | `scenario_id` | Target scenario ID (e.g. `b"scen001-sanctum\0"`) or `b"*"` for UI-only |
| `0x20` | 4 | `total_bytes` | Must equal file length (`64..=24576`) |
| `0x24` | 4 | `crc32` | IEEE 802.3 CRC32 over full file with bytes `0x24..0x28` zeroed |
| `0x28` | 4 | `meta_off` | Offset to 4 metadata string descriptors (`16 B`) |
| `0x2C` | 4 | `ui_table_off` | Offset to sorted UI string table (`ui_count * 6 B`) |
| `0x30` | 2 | `ui_count` | Number of engine UI entries |
| `0x32` | 2 | `scen_count` | Number of scenario string override entries |
| `0x34` | 4 | `scen_table_off` | Offset to sorted scenario string table (`scen_count * 6 B`) |
| `0x38` | 4 | `glyph_table_off` | Offset to sorted subset glyph table (`glyph_count * 36 B`) |
| `0x3C` | 2 | `glyph_count` | Number of embedded 8×16/16×16 glyphs |
| `0x3E` | 2 | `flags` | Bit 0 = 16px Unifont enabled; Bit 1 = CJK kinsoku rules |

## 2. Metadata Block (`meta_off`, 16 Bytes)

Four consecutive `(offset: u16, len: u16)` descriptors pointing into the UTF-8 string blob:
0. `native_name` (e.g. `"日本語"`, `"Tiếng Việt"`)
1. `translator` (e.g. `"Siska Tech Lab."`)
2. `license` (e.g. `"MIT / Apache-2.0"`)
3. `font_name` (e.g. `"LittleDO Text (OFL-1.1)"`)

## 3. Sorted String Tables (`ui_table_off`, `scen_table_off`)

Each entry is 6 bytes: `(key: u16, str_off: u16, str_len: u16)`.
- Keys MUST be strictly ascending (`key[i] > key[i-1]`); duplicate or unsorted keys are rejected with `LangError::DuplicateOrUnsortedKey`.
- Enables O(log N) binary search with zero RAM unpacking.
- Every referenced slice must be valid UTF-8 (NFC normalized at compile time).

## 4. Embedded Subset Glyph Table (`glyph_table_off`)

Each record is **36 bytes** (directly compatible with LittleDOʳS `LDF1` bitmaps):
- `[0..4]`: `raw_scalar: u32` — bits `0..30` hold the Unicode scalar value (`char`); **bit 31** is `1` for full-width (16×16 px) and `0` for half-width (8×16 px).
- `[4..36]`: 16 rows × 2 bytes big-endian 1bpp bitmap (MSB = leftmost pixel).
- Records MUST be strictly ascending by scalar value (`cp[i] > cp[i-1]`).
- Every `.LSL` pack embeds ASCII `0x20..=0x7E`, all scalars used by its UI & scenario strings, and all scalars needed to display every built-in language's native name (`English`, `日本語`, `Tiếng Việt`) simultaneously on the Language Select screen.

## 5. Measured Pack Sizes (Budget: 24,576 B static `.bss`)

| Pack | Total Size | UI Strings | Scenario Strings | Embedded Glyphs |
| --- | --- | --- | --- | --- |
| `EN.LSL` (Scenario 001) | 6,888 B | 80 | 59 | 100 (3,600 B) |
| `JA.LSL` (Scenario 001) | 20,116 B | 80 | 59 | 443 (15,948 B) |
| `VI.LSL` (Scenario 001) | 9,984 B | 80 | 59 | 160 (5,760 B) |
| `SCEN002.EN.LSL` | 5,788 B | 80 | 16 | 100 (3,600 B) |
| `SCEN002.JA.LSL` | 15,048 B | 80 | 16 | 343 (12,348 B) |
| `SCEN002.VI.LSL` | 8,336 B | 80 | 16 | 155 (5,580 B) |
