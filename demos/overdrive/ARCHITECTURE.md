# OVERDRIVE — Architecture & Performance Budget (MD0)

## 1. Overview

**OVERDRIVE — A LittleDOʳS Megademo** is a Pure Rust (`no_std`, `no_alloc`) real-time audiovisual demoscene production running as a standard Native XAP (`OVERDRIVE.XAP`) on LittleDOʳS.

It preserves the LittleDOʳS ABI 1.0, service isolation, Display/Audio/Input/Monotonic contracts, and OS safety guarantees without bypassing the OS or taking bare-metal ownership of hardware.

## 2. Target Hardware & Profiles

| Profile | LCD Binding | SPI Clock | Pixel Format | Frame Cap | Status |
| --- | --- | ---: | --- | --- | --- |
| `SAFE` | `ST7365P_565_37` | 37.5 MHz | RGB565 | 30 fps (60 fps partial) | Verified on PicoCalc RP2350 (Border Guard) |
| `PERFORMANCE` | `ST7365P_565_75` | 75.0 MHz | RGB565 | 30 / 60 fps | Short-run verified on 1 unit; long-run/unit-variance `HW-PENDING` |
| `BENCHMARK` | `ST7365P_565_37` / `75` | 37.5 / 75.0 MHz | RGB565 | Uncapped | Measures raw CPU + DMA throughput |
| `COMPAT` | `ILI9488_DMA37` | 37.5 MHz | RGB666 (converted by Core) | 30 fps | Fallback for ILI9488 panels |

## 3. LCD Bandwidth Analysis (320×320 RGB565)

All wire-time figures below are **theoretical pixel-payload lower bounds** (excluding window setup `0x2A/0x2B/0x2C` and per-frame fence overhead):

| Viewport / Active Band | Payload (Bytes) | 37.5 MHz Wire Time (Est.) | 37.5 MHz Max FPS (Est.) | 75.0 MHz Wire Time (Est.) | 75.0 MHz Max FPS (Est.) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Full 320×320 | 204,800 B | 43.69 ms | 22.89 fps | 21.85 ms | 45.78 fps |
| Widescreen 320×240 | 153,600 B | 32.77 ms | 30.52 fps | 16.38 ms | 61.04 fps |
| Cinematic 320×200 | 128,000 B | 27.31 ms | 36.62 fps | 13.65 ms | 73.24 fps |
| Border Guard Ref 320×176 | 112,640 B | 24.03 ms | 41.61 fps | 12.01 ms | 83.23 fps |
| Active Band 320×160 | 102,400 B | 21.85 ms | 45.78 fps | 10.92 ms | 91.55 fps |

### Key Findings Inherited from Border Guard (Measured 2026-12-18)

- **Measured Border Guard results** (`320×176`, PicoCalc RP2350):
  - `ILI9488_DMA37` (RGB666, initial): **9.00 fps**
  - `ST7365P_565_37` (RGB565, 37.5 MHz): **25.48 fps** → **29.21 fps** (with partial update & 16-row batch)
  - `ST7365P_565_75` (RGB565, 75.0 MHz, non-fragmented partial update): **29.94 fps**, DMA wait **0.43 ms/frame**, audio underruns **0**, startup **71.0 ms**.
- **Direct-stream fast path (`boards/rp2040/src/display_abi.rs`)**:
  - Contiguous `TRANSFER` requests of height 1 (`x`, `y`, `w`, `h = 1`, `Format::Rgb565`) bypass `lcd.xsv` IPC completely and stream straight into Core double-buffered DMA (`spi_stream_direct`).
  - **Non-fragmented partial update rule**: Skipping individual interior rows breaks `fast_row` continuity and re-triggers `0x2A/0x2B/0x2C` window setup through `lcd.xsv` (which regressed Border Guard's worst frame from 40.67 ms to 47.29 ms). Therefore, OVERDRIVE only skips **contiguous top and bottom unchanged bands** (e.g., letterbox bars, static headers/footers, or inactive sky/floor rows) and streams the active region as one unbroken contiguous scanline run.
- **16-row batch per `STEP`**: Issuing up to 16 `TRANSFER` + `POLL` iterations per `App::step` amortizes `interactive_foreground::service_turn()` housekeeping overhead while keeping audio and input responsive.

## 4. Memory Budget (PicoCalc RP2350 GENERAL)

- **System SRAM**: 520 KiB total
  - Core: 128 KiB (includes LittleFS 48 KiB heap, 16 KiB Audio PCM ring, DMA staging)
  - Fixed XSVs: LCD 16 KiB + Keyboard 16 KiB = 32 KiB
  - Native Shell: 16 KiB
  - **GENERAL Arena**: **328 KiB (335,872 B)**
- **OVERDRIVE.XAP Target Budget**:
  - XAP capsule size: **≤ 96 KiB**
  - XAP RAM reservation: **≤ 128 KiB** (≥ 200 KiB free in GENERAL Arena)
  - Stack (PSP): **8,192 B** (target observed peak ≤ 4 KiB)
  - Heap (`alloc`): **0 B**
  - PSRAM: **0 B**

### Internal RAM Layout (Zero Full Framebuffer)

A full 320×320 RGB565 framebuffer requires 204,800 B and is intentionally avoided. Instead, OVERDRIVE uses scanline-streaming synthesis plus a shared fixed scratch pool:

| Component | Size (Bytes) | Purpose |
| --- | ---: | --- |
| `Display` packet buffer | 664 B | `HEADER (24) + 320 * 2` RGB565 scanline |
| Row hash table (`[u64; 320]`) | 2,560 B | Non-fragmented top/bottom unchanged band skipping |
| `Audio` PCM packet buffer | 528 B | `HEADER (16) + MAX_WRITE (512)` (128 stereo frames) |
| Tracker / Synth state | ~2,048 B | 6-channel synthesizer, envelopes, arpeggio, vibrato, echo delay |
| Shared Scene Scratch (`[u8; 32768]`) | 32,768 B | Reused exclusively by active scene (3D Z/span buffers, Fire buffer, Voxel heightmap/color cache, Tunnel/Rotozoom 64×64 textures) |
| Fixed-point & Palette LUTs | ~4,096 B | Active 256-color RGB565 palette (512 B), sin/cos & recip tables in `.rodata` (Flash XIP / code) |
| Telemetry & Runtime state | ~1,024 B | Per-scene FPS, p50/p95/p99/max histograms, audio sync drift |
| **Total Static BSS/Data** | **~44 KiB** | Well under 128 KiB RAM budget |

## 5. Audio & Master Timeline Architecture

- **Hardware format**: 16,000 Hz stereo signed 16-bit PCM (`Audio 1.0` ABI). Core ring holds 4,096 stereo frames (256 ms on RP2350).
- **Tempo**: **128 BPM** — exact integer alignment with 16 kHz sample rate:
  - 1 sixteenth-note tracker row = **1,875 stereo frames** (`117.1875 ms`)
  - 1 beat (quarter note) = **7,500 stereo frames** (`468.75 ms`)
  - 1 bar (16 rows) = **30,000 stereo frames** (`1.875 s`)
  - 1 pattern (64 rows / 4 bars) = **120,000 stereo frames** (`7.500 s`)
- **Master clock**:
  - Primary: Audio `STATUS.played.saturating_sub(latency_frames)` converted to exact sample/beat/row position.
  - Fallback (when audio is unavailable or in host headless mode): monotonic microsecond clock (`io::MONOTONIC`) mapped to `16,000` samples/sec.
  - Rendering load never stalls or slows the audio clock; frames are rendered for the current exact audio sample timestamp.
- **Audio pumping**: Called every ≤ 2 ms inside `App::step`, maintaining 512–1,024 queued frames (32–64 ms) in the Core ring to guarantee `audio_underruns == 0`.

## 6. Software Module Architecture

Located in `demos/overdrive/` as a standalone Cargo workspace:

- `src/math.rs` — Fixed-point `Q16.16` / `Q8.8` math, 256-entry sin/cos LUT, fast reciprocal, `Vec3`, `Mat3`, integer sqrt, RGB565 blending/packing (candidate for `LittleMath`).
- `src/font.rs` — Original 8×8 crisp demoscene bitmap font + scaled/sine-wave scanline text renderer (candidate for `LittleGFX`).
- `src/palette.rs` — Procedural 256-entry RGB565 gradient & cycling palette generator (candidate for `LittleFX`).
- `src/music.rs` — 6-channel tracker/synthesizer engine (pulse/saw/triangle/sine/noise/kick, ADSR, arpeggio, vibrato, portamento, stereo pan, delay echo) + original 217.5 s composition *"OVERDRIVE"* (candidate for `LittleMOD`).
- `src/timeline.rs` — 8-scene timeline, exact beat/bar/pattern synchronization, smooth transitions (iris/wipe/flash/fade), scene-jump & benchmark mode control.
- `src/scenes/` — Pure `no_std` scanline/frame renderers shared identically between XAP and Host Runner:
  - `s01_awakening.rs` — Starfield, Copper Bars, LittleDOʳS logo, sine scroller, title reveal.
  - `s02_chromatic.rs` — Multi-layer plasma, ripples, interference, palette cycling.
  - `s03_dimension.rs` — Fixed-point 3D engine (wireframe, flat, Gouraud, textured cube, torus, multi-object) (candidate for `Little3D`).
  - `s04_hyperspace.rs` — Polar texture tunnel + Rotozoomer with beat-synced warp.
  - `s05_boing.rs` — Original checkered Boing Ball, physics, shadow, reflection, particles, parallax grid.
  - `s06_terraform.rs` — Voxel Space terrain flyover, mountains, sea, sky gradient, horizon fog.
  - `s07_overdrive.rs` — Climax composite: 3D core + plasma/fire + metaballs + particles + beat shockwaves.
  - `s08_greetings.rs` — Project greetings & closing manifest (*"SMALL MACHINE. BIG IDEAS."*).
- `src/telemetry.rs` — Per-scene frame-time histogram (p50/p95/p99/max), min/avg/1% low FPS, deadline misses, audio sync error.
- `xap/main.rs` — LittleDOʳS Native XAP entrypoint (`Display 1.0`, `Audio 1.0`, `Input 1.0`, `MONOTONIC`, `LOG`).
- `examples/host_runner.rs` — Windows Host Runner using the exact same `overdrive` crate: RGB565 output, PNG export, WAV export, seek, single-scene mode, deterministic frame-hash regression, video frame dump.

## 7. Hardware & Verification Boundaries

- **Autonomously executed**: Software implementation, `no_std` cross-compilation (`thumbv6m-none-eabi`), `OVERDRIVE.XAP` packing, RP2350JS instruction model verification, Windows host runner rendering/WAV/PNG/hash regression, local Git commits.
- **Requires explicit user approval**: SDK ABI breaking changes (none planned), flashing physical hardware, Git push, external publishing.
- **Hardware-only checks**: Real-device FPS at 37.5 MHz / 75 MHz, 75 MHz visual/thermal/unit-variance stability, 30+ minute soak test, physical power measurement — tracked explicitly as `HW-PENDING` until executed on hardware.
