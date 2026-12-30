# OVERDRIVE — License & Provenance Audit

**Project OVERDRIVE (`demos/overdrive/`)** is 100% original code and procedurally generated audiovisual content created for the LittleDOʳS repository.

## Component Audit

| Component | Source | License / Provenance |
| --- | --- | --- |
| Core Engine (`src/lib.rs`, `math.rs`, `palette.rs`, `timeline.rs`, `telemetry.rs`) | Original Pure Rust (`no_std`, `no_alloc`) | Repository license (Apache-2.0 / MIT as applicable to LittleDOʳS) |
| 8×8 Bitmap Font (`src/font.rs`) | Original pixel glyphs drawn for Project OVERDRIVE | Original (no third-party font) |
| 8 Visual Scenes (`src/scenes/s01..s08`) | Original fixed-point procedural graphics & textures | Original (no copied demoscene code, images, or logos) |
| 6-Channel Synth & *"OVERDRIVE"* Soundtrack (`src/music.rs`) | Original 128 BPM D-minor composition & synthesizer | Original (no external samples, MOD/XM files, or scores) |
| Native XAP Entrypoint (`xap/main.rs`) | Original, links only `core` + workspace `littledors-sdk` | Repository license |
| Windows Host Runner (`examples/host_runner.rs`) | Original Rust `std` only (built-in uncompressed PNG & PCM WAV writers) | Original (zero third-party crates) |

## External Dependencies

- **Core library & `OVERDRIVE.XAP`**: `0` crates.io dependencies (links only Rust `core` and workspace `littledors-sdk`).
- **Host Runner**: `0` crates.io dependencies (uses only Rust `std`).
- **Build & Model Scripts**: Uses existing repository tools (`littledors-pack`, `littledors-mksys`, `scripts/m6-model-sram.cjs`).

## Cultural Attribution

Visual themes (Copper Bars, Starfield, Plasma, 3D solids, Tunnel/Rotozoom, checkered bouncing sphere, Voxel Space terrain, Fire/Metaballs) pay homage to classic 1980s–1990s Amiga, Atari ST, and PC DOS demoscene traditions using entirely original implementations and assets.
