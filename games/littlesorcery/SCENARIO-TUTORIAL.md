# LittleSorcery Developer Tutorials

Eight hands-on tutorials showing how to build, customize, and author original adventures for LittleDOʳS using only the public SDK and `littlesorcery-cli`.

---

## Tutorial 1: サンプルをビルドする (Build the Sample)

```powershell
# 1. HOST tests + authoring CLI
cargo test --offline --manifest-path games/littlesorcery/Cargo.toml
cargo build --offline --release --manifest-path games/littlesorcery/Cargo.toml -p littlesorcery-cli

# 2. The files for the PicoCalc, in Git Bash, Linux or macOS
bash games/littlesorcery/build.sh
```

This gives `target/examples/LSORCERY.XAP`, and `scenarios/` and `lang/` in `target/examples/lsorcery/`.

---

## Tutorial 2: プレイヤーの移動速度を変更する (Modify Player Movement Speed)

Open `games/littlesorcery/engine/src/player.rs` and adjust the fixed-point physics constants (`SUB = 16` sub-pixels per pixel at 60 Hz):

```rust
const MAX_RUN_SPEED: i32 = 34; // ~2.125 px/tick -> try 42 for snappier sprint feel
const GROUND_ACCEL: i32 = 9;   // increase to 12 for tighter acceleration
const JUMP_VEL: i32 = -78;     // try -84 for higher jumps
```

Re-run `cargo test` and `games/littlesorcery/build.sh`. Both HOST and PicoCalc ARM XAP immediately share the exact same movement feel.

---

## Tutorial 3: 新しい敵を追加する (Add a New Enemy)

1. **In a Scenario (using existing enemy archetypes)**: Add an entry to `"spawns"` in `scenario.json` (`"slime"`, `"bat"`, `"golem"`, `"wisp"`, or `"sentinel"`):
   ```json
   { "room": 2, "kind": "enemy", "subtype": "wisp", "x": 240, "y": 56 }
   ```
   Recompile with `littlesorcery-cli compile` — **no engine rebuild required**!
2. **Adding a brand-new AI archetype to the engine**:
   - Add a variant to `EnemyKind` in `engine/src/format.rs` (and `parse_enemy_kind` in `cli/src/compiler.rs`).
   - Add stats in `Enemy::spawn` and behavior state machine in `Enemy::step` (`engine/src/entity.rs`).
   - Add two 16×16 4bpp animation frames in `cli/src/art.rs` (`build_sprites`) and map them in `engine/src/renderer.rs`.

---

## Tutorial 4: マップを変更する (Modify a Room Map)

Open `games/littlesorcery/scenarios/001-forgotten-sanctuary/scenario.json`, find room `2` (`WHISPERING TRAIL`), and edit its `"grid"` ASCII art directly:

- Add `-` characters to place a new one-way timber platform.
- Add `C` blocks to hide a breakable secret alcove, or `B` blocks for a Flame Bolt gate.
- Ensure every row in the room has identical length (`1..=40` tiles wide, `1..=14` tiles tall).

Compile and verify zero softlocks:
```powershell
./target/host/release/littlesorcery-cli compile `
    games/littlesorcery/scenarios/001-forgotten-sanctuary/scenario.json `
    out/SCEN001.LSC
```

---

## Tutorial 5: NPCと会話を追加する (Add an NPC and Dialogue)

1. Add a dialogue record in `"dialogues"` (each line fits cleanly up to ~40 characters):
   ```json
   {
     "id": 6,
     "speaker": "SCOUT LYRA",
     "line1": "I HEARD FOOTSTEPS BEYOND THE NORTH ARCH.",
     "line2": "WATCH FOR SHIELDED SENTINELS INSIDE!",
     "portrait": 31
   }
   ```
2. Place the NPC in `"spawns"` pointing `param0` to dialogue `6`:
   ```json
   { "room": 1, "kind": "npc", "subtype": 31, "x": 152, "y": 112, "param0": 6 }
   ```
3. To make the NPC react to story progress, set `"alt_flag"` and `"next"` to a second dialogue ID, or trigger an item gift/heal via `"on_finish_event"`.

---

## Tutorial 6: 新しい能力と通行条件を定義する (Define an Ability & Gate Condition)

1. **Ability Shrine**: Place a shrine in `"spawns"` with `"kind": "ability_shrine"` and `"subtype": "flame"` (or `"feather"`, `"boots"`), plus optional `"param0"` event to set a story flag.
2. **Gated Room Transition**: Add `"req_ability"` or `"gate_id"` / `"req_flag"` to `"transitions"`:
   ```json
   {
     "from": 3, "edge": "right", "to": 8,
     "src_y": 112, "dst_x": 20, "dst_y": 112,
     "req_ability": "flame"
   }
   ```
3. **Verify Reachability**: Run `littlesorcery-cli reachability out/SCEN001.LSC`. The BFS fixed-point solver automatically verifies that the required ability can be obtained *before* any room gated by it and that no room traps the player!

---

## Tutorial 7: シナリオを複製して独自の冒険を作る (Clone & Create Your Own Adventure)

```powershell
Copy-Item -Recurse games/littlesorcery/scenarios/002-crypt-trial games/littlesorcery/scenarios/003-my-quest
```

1. Change `"id"` (max 16 ASCII bytes, e.g. `"scen003-quest"`), `"title"`, `"author"`, `"description"`.
2. Edit `"areas"`, `"rooms"`, `"transitions"`, `"spawns"`, `"dialogues"`, `"events"`, and `"bosses"`.
3. Compile, test, and capture screenshots without recompiling `LSORCERY.XAP`:
   ```powershell
   $cli = './target/host/release/littlesorcery-cli.exe'
   & $cli compile games/littlesorcery/scenarios/003-my-quest/scenario.json out/SCEN003.LSC
   & $cli test-suite out/SCEN003.LSC
   & $cli render-shots out/SCEN003.LSC out/shots-003
   ```

---

## Tutorial 8: XAPとシナリオをPicoCalc向けにパッケージングする (Package for PicoCalc)

1. Run `games/littlesorcery/build.sh`.
2. Put the files from `target/examples/` on the card like this:
   ```text
   (SD card)
   ├── bin/
   │   └── LSORCERY.XAP       # Relocatable Native XAP (72.6 KiB code, 192 KiB RAM)
   ├── scenarios/
   │   ├── SCEN001.LSC        # The Forgotten Sanctuary + 14-track FM OST (34.8 KiB)
   │   └── SCEN002.LSC        # Crypt of the Embers (26.0 KiB)
   ├── lang/
   │   ├── EN.LSL             # English UI + Scenario 001 + subset glyphs (6.9 KiB)
   │   ├── JA.LSL             # Japanese UI + Scenario 001 + 443 glyphs (20.1 KiB)
   │   ├── VI.LSL             # Vietnamese UI + Scenario 001 + 160 glyphs (10.0 KiB)
   │   └── SCEN002.{EN,JA,VI}.LSL # Scenario 002 multilingual packs
   └── data/                  # Writable save directory (LSAVE01.SAV created on save)
   ```
3. Start the game from the home screen, or with `RUN /sd/bin/lsorcery.xap` on the command line. The game loads `SCEN001.LSC`: give your own scenario this name to play it.

---

## Tutorial 9: 言語パックと独自BGMを追加する (Add Translations & Custom FM Music)

- **Translate without Rust**: Follow [TRANSLATION-GUIDE.md](TRANSLATION-GUIDE.md) (`extract-strings` → edit JSON → `compile-lang` → copy `.LSL` to `lang/` on the card).
- **Replace or compose FM tracks without engine recompile**: Follow [MUSIC-GUIDE.md](MUSIC-GUIDE.md) (`export-ost` → edit `ost/soundtrack.json` → set `"music_file"` in `scenario.json` → `compile` → audition via `render-wav`).

---

## Tutorial 10: 独自NPCポートレートを追加する (Add Custom `48×48` NPC Bust Portraits)

LittleSorcery loads `48×48` 16-color NPC/Hero portraits directly from `SEC_PORTRAITS` inside your `.LSC` scenario—**no engine recompile required!**

1. **Create or quantize a `48×48` `.px` file**:
   - **Hand-edit** an existing `.px` file (16 RGB hex palette lines `pal 0..f` followed by 48 rows of 48 hex nibbles `.` / `1..f`, where `.` is transparent and `1` is the dark ink outline).
   - **Or convert a cropped RGB24 portrait** using `ffmpeg` + `littlesorcery-cli`:
     ```powershell
     ffmpeg -y -i my-npc.png -f rawvideo -pix_fmt rgb24 tmp.rgb
     ./target/host/release/littlesorcery-cli.exe quantize-portrait `
         tmp.rgb 256 256 "Scout Lyra" art/portraits/lyra.px preview-lyra-4x.png
     ```
   - Inspect `preview-lyra-4x.png` (`192×192` integer-scaled) and hand-tweak `art/portraits/lyra.px` pixels or palette entries as needed; re-verify anytime with:
     ```powershell
     ./target/host/release/littlesorcery-cli.exe preview-px art/portraits/lyra.px preview-lyra-4x.png
     ```
2. **Register the portrait in `scenario.json`**:
   ```json
   "portraits": [
     { "id": 140, "mood": "neutral", "file": "art/portraits/lyra.px" },
     { "id": 141, "mood": "joy",     "file": "art/portraits/lyra_happy.px" }
   ]
   ```
   - Use `"id": 0` to replace the Hero portrait shown in the Inventory status header.
   - Use `"id": 29..32` (or any unique `u16`, e.g. `140`, `141` for expression variants) and reference that exact ID in `"dialogues"[i].portrait`.
3. **Compile & verify**:
   ```powershell
   ./target/host/release/littlesorcery-cli.exe compile scenario.json out/MYSCEN.LSC
   ```
   Each `48×48` portrait uses `1,200 B` inside the `65,536 B` scenario budget. If an NPC omits a portrait or a legacy `LSC1` has no `SEC_PORTRAITS`, the engine safely falls back to a `2×` centered `16×16` NPC sprite.

---

## Tutorial 11: 独自環境アセット・ボス原画を差し替える (Customize Area Environments & `48×48` Boss Art)

1. **Choose Area Architecture & Parallax Style in `scenario.json`** (zero engine recompile):
   - Set each area's `"parallax"` (`0` = Village timber/cobble, `1` = Woods mossy bark/branches, `2` = Aqueduct wet flagstones/arches, `3` = Sanctuary gilded marble/stained glass, `4` = Guardian volcanic obsidian/braziers) and `"palette"` (`0..4`), plus custom RGB sky/hill/accent colors (`sky_top`, `sky_bottom`, `hill_far`, `hill_near`, `accent`).
   - `littlesorcery-cli compile` automatically maps your room ASCII grid (`# = | - L A`) onto that area's bespoke architectural tile set (`SEC_TILES` indices `0..39`) while keeping `TileKind` collision identical.
2. **Override `48×48` Boss Sprites per Scenario** (zero engine recompile):
   - Create or quantize a `48×48` `.px` mapped onto `PAL_BOSS` using `littlesorcery-cli quantize-boss` and point `"boss_sprites"` in `scenario.json` to your custom `.px` files:
     ```json
     "boss_sprites": {
       "warden": "art/sprites/my_miniboss_48.px",
       "aegis":  "art/sprites/my_finalboss_48.px"
     }
     ```
   - Recompile with `littlesorcery-cli compile`—the compiler splits each `48×48` `.px` into 9×`16×16` 4bpp sub-tiles (`SEC_SPRITES` `64..81`) automatically.
3. **Add Brand-New Tiles to the Shared Tileset (Optional Engine/CLI Extension)**:
   - Edit `cli/src/art.rs` (`build_tileset()` / `build_palettes()`), map new ASCII glyphs in `cli/src/compiler.rs` (`ascii_tile_for_style`), and keep total scenario size under `65,536 B`. See [ART-DIRECTION.md](ART-DIRECTION.md).
