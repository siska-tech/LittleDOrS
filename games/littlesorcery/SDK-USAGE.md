# LittleDOʳS Public SDK Usage Guide

LittleSorcery is designed so third-party developers can build complete native **320×320** games on **LittleDOʳS** without ever reading Core internals. Every OS interaction goes through `crates/littledors-sdk` (`ABI 1.0`).

## 1. Module Entry & Cooperative Lifecycle

Every Native XAP exports `module_entry` placed in `.text.module_entry`:

```rust
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, argument: u32) -> i32
```

- Always validate `api.compatible(0)` before dispatching.
- Return `0` on `INIT`, `CONTINUE (0x100)` on `STEP` while running, `0` on normal exit, or a negative SDK error code on unrecoverable failure.
- Keep each `STEP` turn bounded (e.g., ≤24 display scanlines, ≤8 input events, ≤4 simulation catch-up ticks, and yield `CONTINUE` immediately after synchronous VFS language-pack hot-loads) so Core housekeeping, keyboard polling, audio DMA, and watchdog timers remain responsive.
- On `STOP` or `DEINIT`, release all leases in reverse order: Audio → Display → Input → VFS handles / immutable mappings.

## 2. Relocatable LDM1 Packaging Rules

PicoCalc RP2350 GENERAL loads apps into the dynamic `328 KiB` Arena (`0x20028000..0x2007a000`). To produce a valid `relocatable=true` XAP:
1. Build twice with `-C relocation-model=pic -C jump-tables=no` at two distinct bases (`0x20030000`, `0x20040000`) using `sdk/template/module.x`.
2. Avoid `const` arrays of `&str` or pointer-bearing tuples/tables that place unaligned `.rodata` pointers into `.data.rel.ro` — prefer single-blob NUL-delimited slicing or direct inline branches (zero `.data` relocations).
3. Pack with `littledors-pack pack-relocatable app <elf_a> <elf_b> <out.xap> <stack> <ram>`.

## 3. Display 1.0 (`0x0012_0000`) — Native 320×320 & Contiguous Partial Updates

PicoCalc's Display 1.0 service natively exposes a **320×320 RGB565** panel (`MAX_TRANSFER = 640 B`, `partial = true`):
- Query capabilities (`display::QUERY`) and verify `Format::Rgb565`, `width >= VIEW_W` (`320`), `height >= VIEW_H` (`320`), `max_bytes >= 640`, and `partial` bit (`caps[18] & 1 != 0`).
- Acquire a display generation lease (`display::ACQUIRE`).
- Stream contiguous 1-line `320×1` RGB565 LE packets (`24 B header + 640 B pixels = 664 B`) via `display::TRANSFER`, polling `display::POLL` before issuing the next line (only 1 in-flight Display transfer fence is permitted at a time).
- **Contiguous Partial Update Pattern**: Track a lightweight HUD signature (`hp`, `mp`, `abilities`, `potions`, `area_id`, `boss_hp`, `lang_code`). When gameplay is active and the 24 px HUD has not changed, start scanline streaming at `y = 24` and call `display::PRESENT` with `Rect { x: 0, y: 24, width: 320, height: 296 }`. This preserves contiguous LCD SPI DMA address-window streaming while saving 24 scanlines and 24 SDK IPC round-trips per frame (~7.5% LCD traffic reduction).
- **Important**: Never skip isolated mid-screen scanlines inside a single `PRESENT` rectangle — always keep transferred rows contiguous within the presented `Rect`.
- **Resolution Choice**: `320×176` is only needed for Kagura-6502 compatibility ports; new LittleDOʳS apps should target native `320×320` or an intentionally chosen contiguous viewport inside `320×320`.

## 4. Input Event 1.0 (`0x0013_0001..0x0013_0004`)

- Acquire foreground focus via `input::Client::acquire()`.
- Poll up to 8 events per `STEP` via `client.poll(&focus)`.
- Handle `input::RESET` and `input::DISCONNECT` by clearing held key masks to prevent stuck keys.
- Map both `input::USAGE` (USB HID) and native PicoCalc keycodes so the exact same XAP works with both PicoCalc's built-in keyboard and external USB keyboards.
- **PicoCalc ergonomic priority 4-key action layout**:
  - `F5` (`0x85` native / `0x3E` USB HID) -> `BTN_JUMP` (Jump / Menu Confirm)
  - `F4` (`0x84` native / `0x3D` USB HID) -> `BTN_ATTACK` (Iron Blade Melee Attack)
  - `Del` (`0xD4` native / `0x4C` USB HID) -> `BTN_MAGIC` (Flame Bolt Magic)
  - `Back` (`8 | 127` native / `0x2A` USB HID) -> `BTN_DASH` (in-game Dash) / `BTN_CANCEL` (Menu Back & Cancel)
  - Plus `F1`/`F3`/`Tab`/`Enter` (Pause/Inventory/Automap/Options), `F2`/`Q` (Quick Potion), `Esc` (Cancel/Exit), and desktop `Arrows`/`WASD` + `Z/X/C/V` aliases.

## 5. Audio 1.0 (`0x0014_0000`) & Coexistence With 320×320 Rendering

- Query `audio::QUERY`, validate stereo PCM (`caps.check(0, 2, audio::SOURCE_PCM)`), then call `audio::ACQUIRE`.
- Parse & validate your `AudioBank` **once** at startup (`App::start()`) and reuse the validated handle — never re-validate binary song banks inside per-tick or per-audio-turn callbacks.
- Every `~4 ms`, poll `audio::STATUS`, synthesize up to `min(free, 128)` stereo frames (`512 B` max) using block-based voice-outer DSP mixing (`littlesorcery-fm`), and write via `audio::WRITE`.
- Call `audio::START` once the first write succeeds.
- Monitor `status.underruns` and `status.state == STATE_FAULTED`; handle `UNSUPPORTED` gracefully by running silently.

## 6. VFS 1.0, Immutable Mapping & Atomic VFS 1.1 Saves

- **Read-Only Assets / Scenarios**:
  - Probe `vfs.discover_immutable()`. If supported, `vfs.map_immutable("/sd/scenarios/SCEN001.LSC")` gives zero-copy Flash access (unmap in `DEINIT`).
  - Otherwise stream in `512 B` chunks via `vfs.stat()`, `vfs.open()`, `vfs.read()`, `vfs.close()` into a static `.bss` buffer (1 chunk per `STEP` so the OS stays responsive).
- **Atomic Writable Saves (VFS 1.1)**:
  - Always check `vfs.features()` for `WRITABLE_VOLUME | WRITE_GRANTED`; if absent, skip saving cleanly without erroring.
  - Quiesce Display/Audio/Input before writing so Flash program windows do not contend with DMA.
  - Execute the async state machine: `OPEN_EX("/sd/data/LSAVE01.TMP", WRITE|CREATE|TRUNCATE)` → `WRITE` → `SYNC` → `CLOSE` → `REMOVE` the old save → `RENAME("/sd/data/LSAVE01.TMP", "/sd/data/LSAVE01.SAV")`, polling completions with `vfs.poll()`. On the card `RENAME` does not replace a file, so the old one goes first; a start that finds only the temporary file reads that.

## 7. Multilingual Localization & Font Rendering (`LSL1` + `OFL-1.1`)

LittleSorcery supports full UTF-8 multilingual UI and scenarios (`English`, `日本語`, `Tiếng Việt`, extensible to additional LTR languages with zero engine recompile):
- On startup (and live whenever the player switches language in Title or Options), `xap/src/storage.rs::LangLoader` reads `/sd/lang/{EN,JA,VI}.LSL` (`<= 24 KiB`) via VFS 1.0 into static `.bss` `LANG_BUF`, validates CRC32 via fast nibble-LUT CRC32, and yields `CONTINUE` before drawing.
- Each `.LSL` pack bundles only the subset of 8×16/16×16 glyphs needed from LittleDOʳS's public OFL-1.1 `sdk/template/assets/phase9/mixed.ldf` — zero per-frame VFS stall and zero heap allocation.
- If a `.LSL` file is missing or corrupt, the XAP gracefully falls back to embedded English without crashing or leaking VFS handles. See [LOCALIZATION-ARCHITECTURE.md](LOCALIZATION-ARCHITECTURE.md), [LANGUAGE-PACK-FORMAT.md](LANGUAGE-PACK-FORMAT.md), and [FONT-PIPELINE.md](FONT-PIPELINE.md).

## 8. Monotonic Timing (`io::MONOTONIC`)

Call `io::MONOTONIC` with `&io::VERSION` (`[1, 0]`) to read monotonic microseconds as `u64 LE`. Drive the fixed-step accumulator (`delta_us * 60 / 1_000_000`) and 30 FPS draw timer (`+ 33_333 µs`) directly from this clock.
