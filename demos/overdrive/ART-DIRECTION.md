# OVERDRIVE — Art Direction & Production Bible (MD0)

## 1. Creative Vision

**OVERDRIVE — A LittleDOʳS Megademo** is a cohesive 3 minute 37.5 second audiovisual work inspired by 1987–1995 Amiga 500/1200, Atari ST, and PC DOS demos, reimagined for a crisp 320×320 RGB565 handheld screen powered by LittleDOʳS and Pure Rust.

Rather than a disconnected showcase of tech tricks, OVERDRIVE tells a visual arc: **Ignition → Spectrum → Geometry → Velocity → Playfulness → World-building → Singularity → Tribute**.

All code, graphics, textures, font glyphs, and music are 100% original and procedurally generated.

## 2. Visual Principles for 320×320 RGB565 LCD

- **Color Discipline**: Every scene owns a distinct, curated palette with high figure-ground contrast so details pop on a small handheld LCD without muddy midtones.
- **Cinematic Framing**: Intentional letterboxing (`320×224` or `320×200`) on selected high-density scenes serves both aesthetic widescreen drama and SPI bandwidth efficiency, while full `320×320` scenes deliver maximum immersion.
- **Beat-Locked Motion**: Every kick drum, snare hit, and bar boundary drives camera impulses, palette brightness pulses, star warp, or transition wipes.
- **Typography**: Original crisp 8×8 bold geometric pixel font with 2×/3× clean integer scaling, drop shadows, and copper/gradient raster fills for effortless legibility.
- **Transitions**: Every scene boundary uses a purposeful 0.5–1.0 s musical transition (scanline wipe, vertical shutter, brightness flash, or iris fade) timed to the final bar fill.

## 3. Scene-by-Scene Storyboard (128 BPM, 217.5 s)

| # | Scene | Time | Patterns (Bars) | Color Palette | Viewport | Visual & Musical Arc |
| --- | --- | --- | ---: | --- | --- | --- |
| 1 | **AWAKENING** | `0:00.0 – 0:22.5` | 3 (12) | Deep Obsidian, Electric Cyan, Copper Gold, Pure White | 320×320 | Power-on horizontal beam → 3-layer starfield → shimmering Copper Bars → `LittleDOʳS` logo → sine scroller → beat-drop `OVERDRIVE` title |
| 2 | **CHROMATIC** | `0:22.5 – 0:45.0` | 3 (12) | Ultraviolet, Magenta, Amber, Acid Cyan (animated 256-color LUT) | 320×224 | Four-on-the-floor kick enters; multi-layer sine plasma morphs into concentric ripple interference; beat-synced palette inversions |
| 3 | **DIMENSION** | `0:45.0 – 1:15.0` | 4 (16) | Midnight Indigo, Chrome Silver, Neon Coral, Cyan Rim-light | 320×240 | Fixed-point 3D evolution: wireframe cube → flat-shaded rotating cube → Gouraud-shaded torus → textured cube & dual orbiting solids |
| 4 | **HYPERSPACE** | `1:15.0 – 1:45.0` | 4 (16) | Deep Cobalt, Hyper-Cyan, Laser Magenta, White Core | 320×200 | Polar texture tunnel accelerating on every bar → beat-drop warp into infinite Rotozoomer with dynamic scale/rotation pulses |
| 5 | **BOING** | `1:45.0 – 2:07.5` | 3 (12) | Amiga Heritage Crimson & Ivory Checkers, Violet Grid, Warm Gold Sparks | 320×224 | Playful funk breakdown; shaded checkered Boing Ball with gravity & floor reflection, orbiting mini-spheres, bounce sparks, partial-update speed |
| 6 | **TERRAFORM** | `2:07.5 – 2:37.5` | 4 (16) | Sunset Peach/Violet Sky, Emerald/Ochre Peaks, Deep Teal Sea, Warm Mist | 320×200 | Sweeping Voxel Space flight over procedural alpine peaks & shimmering ocean; banking camera arcs synced to soaring melody |
| 7 | **OVERDRIVE** | `2:37.5 – 3:07.5` | 4 (16) | Molten Orange/Gold Fire, Plasma Violet, White-Hot Core, Electric Blue | 320×200 | Full-intensity climax: rotating 3D crystal over live fire & plasma backdrop, glowing metaballs, particle bursts, beat shockwaves |
| 8 | **GREETINGS** | `3:07.5 – 3:37.5` | 4 (16) | Starlight Navy, Soft Aurora Teal, Warm Silver, Amber Accent | 320×320 | Serene outro crediting `LittleDOʳS`, `LittleCore`, `LittleCore-LittleFS`, `Littwren`, `LittleIME`, `TinyCYW43`, `TinyBLE`, `TinyTLS`, `Siska Tech`, closing on *"SMALL MACHINE. BIG IDEAS."* |

## 4. Musical Direction (*"OVERDRIVE"*, Original Composition)

- **Key**: D Minor / F Major (heroic, driving European demoscene tonality).
- **Engine**: 6-channel software tracker/synthesizer at 16 kHz stereo:
  - Ch 0: **Sub/Acid Bass** (sawtooth/pulse with resonant-style envelope decay)
  - Ch 1: **Lead Synth** (variable-duty pulse with vibrato & portamento)
  - Ch 2: **Harmony / Pad** (detuned triangle/saw with soft attack/release)
  - Ch 3: **Fast Arpeggio** (classic 3-note Amiga/C64 chord arpeggio every 3 ticks)
  - Ch 4: **Percussion — Kick & Toms** (pitch-swept sine/triangle transient)
  - Ch 5: **Percussion — Snare & Hi-Hats** (LFSR white/metallic noise with crisp ADSR)
  - Master bus: Stereo panning + lightweight stereo feedback echo + soft saturation limiter.
- **Sync signals exported to visuals**:
  - `sample_pos`: exact sample position
  - `beat` (0..464), `bar` (0..116), `row` (0..1856), `row_frac` (`0..=255` within current 16th)
  - `kick_env`, `snare_env`, `lead_env` (`0..=255` real-time musical envelopes for organic audio-reactive visuals!)
