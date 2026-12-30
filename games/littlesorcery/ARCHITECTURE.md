# LittleSorcery Engine Architecture

## 1. Design Principles

1. **Strict Engine / Platform Separation**: `littlesorcery-engine` and `littlesorcery-fm` are pure `#![no_std]` Rust with zero `alloc` and zero `unsafe`. They know nothing about SPI, I²C, PWM, Flash, or `littledors-sdk`. The platform adapter lives strictly in `xap/`.
2. **Strict Engine / Scenario & Language Separation**: All maps, area palettes, sprites, enemy spawns, NPCs, dialogues, declarative events, quests, items, bosses, and FM soundtrack banks live in validated `.LSC` (`LSC1`) packages; all translations and subset fonts live in external `.LSL` (`LSL1`) language packs.
3. **Deterministic Fixed-Step Simulation**: Logic runs at a fixed **60 Hz** using integer sub-pixel coordinates (`SUB = 16`, i.e., `1/16 px` units). Rendering runs decoupled at **30 FPS** (2 logic ticks/frame, catch-up capped at 4 ticks).
4. **Native Full-Screen 320×320 Without Full Framebuffer**: The renderer composites one 320-pixel RGB565 scanline (`640 B`) at a time directly into the Display 1.0 packet buffer (`664 B`), saving `204.8 KiB` of SRAM (`PSRAM = 0 B`, `alloc = 0 B`).
5. **Fixed Memory Budget**: Every simulation array has a compile-time constant bound (`MAX_ACTIVE_ENEMIES = 12`, `MAX_ACTIVE_PROJECTILES = 16`, `MAX_ACTIVE_PARTICLES = 32`, `MAX_ROOM_W = 40`, `MAX_ROOM_H = 24`, `MAX_SCENARIO_BYTES = 65,536`, `MAX_LANG_BYTES = 24,576`). Memory usage cannot grow over hours of play.

---

## 2. The full 320×320 screen

The panel of the PicoCalc and Display 1.0 give a canvas of 320×320 pixels in RGB565. This game uses all of it: 24 lines of status and 296 lines of playfield. A game may also draw any smaller rectangle.

### Coordinate Space Separation (`engine/src/types.rs`)

LittleSorcery explicitly decouples all seven coordinate domains so viewport dimensions can be changed cleanly without rewriting physics or scenario data:

1. **Physical Screen**: `SCREEN_W = 320`, `SCREEN_H = 320` (Display 1.0 hardware panel).
2. **Logical Viewport**: `VIEW_W = 320`, `VIEW_H = 320` (native 1:1 pixels, zero scaling).
3. **HUD Band**: `y = 0..HUD_H` (`HUD_H = 24 px`, full unclipped 16 px multilingual text + 3 px margins; skipped via Display 1.0 contiguous partial update when unchanged).
4. **Playfield Viewport**: `y = PLAY_Y..VIEW_H` (`PLAY_Y = 24`, `PLAY_H = 296 px`).
5. **UI Overlay Layout**: Full `320×320` menus (Title, Language Select, Scenario Archive, Options, Credits, Game Over, Scenario Clear) and full-playfield overlays (`y = 28..312` Inventory/Automap, `y = 216..312` 3-line Dialogue, `y = 86..234` Ability Banner).
6. **World & Collision Coordinates**: Integer tile grid (`TILE_SIZE = 16 px`, rooms up to `40×24` tiles = `640×384 px`) and fixed-point sub-pixels (`SUB = 16`).
7. **Camera Coordinates**: `(cam_x, cam_y)` in world pixels mapping world `(wx, wy)` to playfield `(wx - cam_x, wy - cam_y)`.

### Vertical Metroidvania Camera & Off-Screen Entity Bounds

- **Horizontal Tracking**: `±18 px` deadzone with `+20 px` facing lookahead, clamped strictly to `[0, room_w - VIEW_W]`.
- **Vertical Tracking**:
  - Legacy shorter rooms (`room_h <= PLAY_H`, e.g. `SCEN002.LSC` 10-tile rooms) anchor cleanly to the bottom (`cam_y = room_h - PLAY_H`), letting parallax sky fill naturally above with zero broken terrain.
  - Vertical chambers (`room_h > PLAY_H`, Scenario 001's 19–22 tile rooms) maintain a grounded `cam_y_anchor` (`58%` down the playfield) and use a generous airborne vertical deadzone (`[+52, PLAY_H - 64]`) so normal jumps never cause jarring camera bounce.
- **Boss Arena Framing**: Smoothly frames both player and active boss (`3:2` horizontal blend, `1:1` vertical blend) while keeping the player comfortably inside screen margins.
- **Viewport-Independent Combat Balance**: Non-boss enemy AI activation checks fixed world-space thresholds (`|dx| <= 260 px`, `|dy| <= 176 px`) in `engine/src/entity.rs` so expanding the display from 176 px to 320 px never causes off-screen enemies to ambush or desync combat balance.

---

## 3. Crate & Module Structure

```text
games/littlesorcery/
├── fm-synth/               # Standalone #![no_std] 17-preset FM + PSG + Drum engine (LSA2, 32-sample block mixer)
├── engine/                 # #![no_std], zero-alloc, zero-unsafe core engine
│   └── src/
│       ├── lib.rs          # Engine orchestrator, ScreenMode SM, vertical camera, zero-parse audio flush
│       ├── types.rs        # Coordinate constants, InputState, RectSub, Rng, nibble-LUT CRC32
│       ├── format.rs       # LSC1 zero-copy parser & strict untrusted validator
│       ├── i18n.rs         # LSL1 language pack parser, UiKey table, fallback chain
│       ├── physics.rs      # Mutable room tilemap (up to 40x24 tiles), solid/one-way/destructible/hazard AABB
│       ├── player.rs       # Accel/decel, coyote time, jump buffer, variable jump, dash, double-jump, slash, fire
│       ├── combat.rs       # Projectiles, particles, hitstop, screen shake, damage math
│       ├── entity.rs       # 5 enemy AIs (fixed activation range) + Mini-Boss + Final Boss + NPCs + Interactables
│       ├── rpg.rs          # HP/MP/ATK/DEF, equipment, consumables, abilities, flags, checkpoints
│       ├── event.rs        # Cycle-safe declarative event executor
│       ├── dialogue.rs     # Branching flag-reactive 3-line/page UTF-8 dialogue controller
│       ├── save.rs         # LSV1 128-byte CRC32 language-independent save encoder/decoder
│       ├── font.rs         # 5x7 ASCII + 8x16/16x16 LSL1 UTF-8 renderer, wrapping & Japanese kinsoku
│       └── renderer.rs     # Native 320x320 scanline compositor (sky LUT, span parallax, Y-culled sprites/particles)
├── xap/                    # Native PicoCalc RP2350 GENERAL XAP (#![no_std], #![no_main])
│   └── src/
│       ├── main.rs         # module_entry, cached AudioBank, Display 1.0 partial HUD transfer, Input/Audio 1.0 loops
│       └── storage.rs      # VFS 1.0 streaming / immutable scenario loader, LangLoader, atomic VFS 1.1 save SM
├── cli/                    # Zero-dependency HOST authoring, i18n, OST WAV, screenshot & video CLI
├── scenarios/
│   ├── 001-forgotten-sanctuary/  # 5 areas, 15 vertical rooms (19-22 tiles tall), EN/JA/VI packs
│   └── 002-crypt-trial/          # Extensibility scenario (10-tile legacy rooms, zero engine recompile), EN/JA/VI
├── i18n/                   # Shared engine UI translations (ui.{en,ja,vi}.json)
├── ost/                    # Editable FM soundtrack source (soundtrack.json, 14 tracks)
└── build.sh                # application, scenarios and language packs
```

---

## 4. Data Flow Per Cooperative `STEP` Turn

```mermaid
flowchart LR
    KBD["Input 1.0 Poll (<=8 ev)"] --> SIM["Engine::step_with_lang (60 Hz fixed)"]
    SIM --> FLUSH["flush_audio_with_bank (0 parse)"]
    FLUSH --> AUD["AudioMixer::render_pcm (32-sample block, 4 ms cadence)"]
    SIM --> CAP["RenderScene::capture (30 FPS, sky LUT, empty-row & Y-bounds)"]
    CAP --> PART["HUD sig check: y=0..320 or partial y=24..320"]
    PART --> SCAN["render_line_lang x 24/STEP -> Display 1.0 Transfer"]
    SCAN --> PRES["Display 1.0 Present(frame_rect) + Fence"]
```

---

## 5. Memory Budget (PicoCalc RP2350 GENERAL)

| Component | Measured Size | Budget | Notes |
| --- | ---: | ---: | --- |
| `.text` (ARMv6-M PIC code) | `78,080 B` | `≤ 96 KiB` | `opt-level = "s"`, `lto = "fat"` |
| `.rodata` (font, LUTs, CRC nibble LUT, strings) | `3,784 B` | `≤ 16 KiB` | Zero `.rodata` relocations (`relocatable=true`) |
| `.data` (`APP` static state: Engine + Scene + FM Mixer) | `8,856 B` | `≤ 16 KiB` | Includes `592 B` sky LUT & `40×24` tilemap buffer |
| `.bss` (`SCENARIO_BUF` 64 KiB + `LANG_BUF` 24 KiB) | `90,112 B` | `88 KiB` | Holds active `.LSC` + active `.LSL` pack |
| PSP Stack Reservation | `8,192 B` | `8 KiB` | Observed peak in ARM model: **`2,836 B`** (`34.6%`) |
| **Total XAP Arena Reservation** | **`196,608 B` (192 KiB)** | `≤ 328 KiB` | **`136 KiB` free** in 328 KiB GENERAL Arena |
| Dynamic Heap (`alloc`) / PSRAM | `0 B` / `0 B` | `0 B` / `0 B` | Zero fragmentation, zero PSRAM dependency |
| Scenario 001 (`SCEN001.LSC`, 15 vertical rooms + 14 FM tracks) | `41,959 B` | `≤ 64 KiB` | `23.6 KiB` headroom |
| Scenario 002 (`SCEN002.LSC`, 3 rooms + 14 FM tracks) | `25,995 B` | `≤ 64 KiB` | Zero-recompile add-on proof |
| Language Packs (`EN` / `JA` / `VI` `.LSL`) | `6.9 / 20.1 / 10.0 KiB` | `≤ 24 KiB` | Embedded OFL-1.1 glyph subsets |
