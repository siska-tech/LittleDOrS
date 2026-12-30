# LittleSorcery Scenario Format Specification

LittleSorcery separates authoring from runtime execution:
- **Authoring Format (HOST)**: Human-readable JSON (`scenario.json`) with visual ASCII room grids.
- **Runtime Format (PicoCalc)**: Compact, zero-copy, CRC32-verified binary container **`LSC1`** (`.LSC`).

All external `.LSC` files are treated as **untrusted input** by `littlesorcery_engine::format::Scenario::parse`.

---

## 1. Binary Container Header (`LSC1`, 192 Bytes)

All multi-byte integers are **little-endian**.

| Offset | Size | Type | Field |
| ---: | ---: | --- | --- |
| `0` | 4 | `[u8; 4]` | Magic `"LSC1"` |
| `4` | 2 | `u16` | Format major (`1`) |
| `6` | 2 | `u16` | Format minor (`0`) |
| `8` | 2 | `u16` | Minimum engine major (`0`) |
| `10` | 2 | `u16` | Minimum engine minor (`1`) |
| `12` | 16 | `[u8; 16]` | ASCII Scenario ID (NUL-padded, e.g. `"scen001-sanctum"`) |
| `28` | 2 | `u16` | Title string ID |
| `30` | 2 | `u16` | Author string ID |
| `32` | 2 | `u16` | Description string ID |
| `34` | 1 | `u8` | Start room ID |
| `35` | 1 | `u8` | Starting abilities bitmask (`1=Sword, 2=Flame, 4=Feather, 8=Boots`) |
| `36` | 4 | `u16 × 2` | Start position `(start_x, start_y)` in pixels |
| `40` | 4 | `u16 × 2` | Starting `(start_hp, start_mp)` |
| `44` | 2 | `u8 × 2` | Starting `(start_atk, start_def)` |
| `46` | 2 | `u16` | Scenario clear flag index (`0xFFFF` = none) |
| `48` | 2 | `u8 × 2` | `(title_bgm, victory_bgm)` song IDs |
| `50` | 2 | `[u8; 2]` | Reserved (`0`) |
| `52` | 4 | `u32` | Total file length in bytes (must equal buffer length, `≤ 65,536`) |
| `56` | 4 | `u32` | IEEE 802.3 CRC32 over entire file with bytes `56..60` zeroed |
| `60` | 4 | `[u8; 4]` | Reserved (`0`) |
| `64` | 112 | `Section[14]` | 14 × `(offset: u32, length: u32)`, each 4-byte aligned |
| `176` | 16 | `[u8; 16]` | Reserved (`0`) |

## 2. Section Directory (14 Sections)

| Index | Name | Record Size / Layout |
| ---: | --- | --- |
| 0 | `STRINGS` | `u16 count`, `count × (u16 off, u16 len)`, UTF-8 string blob |
| 1 | `PALETTES` | `N × 32 B` (`16 × u16 RGB565 LE`; index 0 = transparent) |
| 2 | `TILES` | `N × 128 B` (`16×16` 4bpp, high nibble = left pixel) |
| 3 | `SPRITES` | `N × 128 B` (`16×16` 4bpp; bosses use 4 tiles = 32×32) |
| 4 | `AREAS` | `N × 16 B` (`id, palette, bgm, parallax, name_str, 5×RGB565`) |
| 5 | `ROOMS` | `u16 count, u16 pad`, `count × 20 B` room headers + tile & `TileKind` grids |
| 6 | `TRANSITIONS` | `N × 16 B` (`from, edge, to, req_ability, req_flag, src_xy, dst_xy, gate_id`) |
| 7 | `SPAWNS` | `N × 20 B` (Enemies, NPCs, Chests, Ability Shrines, Checkpoints, Levers, Bosses, Triggers) |
| 8 | `DIALOGUES` | `N × 16 B` (`id, speaker, line1, line2, alt_flag, next, on_finish_event, portrait`) |
| 9 | `EVENTS` | `N × 20 B` (`id, cond, action, cond_param, p0, p1, p2, next_event, once_flag`) |
| 10 | `ITEMS` | `N × 16 B` (`id, kind, power, sprite, name_str, desc_str`) |
| 11 | `QUESTS` | `N × 12 B` (`id, name_str, start_flag, complete_flag, hint_str`) |
| 12 | `BOSSES` | `N × 16 B` (`enemy_kind, room_id, max_hp, atk, def, bgm, reward_ability, defeat_flag, name, reward_event`) |
| 13 | `AUDIO` | `LSA1` 4-channel chiptune song bank |

## 3. Declarative Event System (No Arbitrary Scripts)

Events are strictly declarative and bounded:
- **Conditions (`EventCond`)**: `Always`, `FlagSet`, `FlagClear`, `HasAbility`, `HasItem`, `InRoom`.
- **Actions (`EventAction`)**: `Nop`, `SetFlag`, `ClearFlag`, `GiveItem`, `GiveAbility`, `StartDialogue`, `HealFull`, `UnlockGate`, `WarpRoom`, `ClearScenario`, `SpawnEnemy`, `PlaySfx`.
- **Cycle Safety**: Both the compiler and the untrusted runtime parser reject any cyclic `next_event` or `dialogue.next_id` chain (`ValidationError::EventCycleDetected`). Runtime execution is further hard-capped at `16` chained steps.

## 4. Untrusted Input Validation Guarantees

`Scenario::parse` guarantees before returning `Ok(Scenario)`:
1. Size within `[192, 65_536]` bytes, magic `"LSC1"`, supported format & engine versions, exact length match, valid IEEE CRC32.
2. Every section offset is 4-byte aligned and strictly within bounds with no arithmetic overflow.
3. Every string is valid UTF-8 and every string index across all sections is in range.
4. Every room has dimensions `1..=40 × 1..=14`, valid `area_id`, valid tile indices, and valid `TileKind` enums.
5. Every transition, spawn, dialogue, event, item, quest, and boss reference points to an existing target and valid enum value.
6. `LSA1` audio bank headers and channel stream offsets are strictly in-bounds and even-length.

Invalid binaries are rejected with a typed `ValidationError` and never crash Core or leak OS resources.

## 5. Authoring ASCII Tile Legend (`scenario.json`)

| Char | Tile ID | `TileKind` | Behavior |
| :---: | ---: | --- | --- |
| `.` | 0 | `Empty` | Passable air |
| `#` | 1 | `Solid` | Ground top (moss/cobble/gilded) |
| `=` | 2 | `Solid` | Deep masonry / sub-ground |
| `\|` | 3 | `Solid` | Carved pillar / wall |
| `-` | 4 | `OneWay` | Drop-through platform (`Down + Jump`) |
| `C` | 5 | `CrackedWall` | Breakable by **Iron Blade** or **Flame Bolt** |
| `B` | 6 | `BrambleGate` | Burnable by **Flame Bolt** |
| `^` | 7 | `HazardSpikes` | Deals contact hazard damage |
| `~` / `w` | 8 / 9 | `Water` | Slows movement & halves gravity |
| `D` | 10 | `LockedDoor` | Opens when room's lever/gate unlocks |
| `L` / `A` / `v` | 11 / 12 / 14 | `Decoration` | Lantern / Archway / Vine (non-solid) |
| `P` / `S` | 13 / 15 | `Solid` | Pedestal / Sacred Altar base |
