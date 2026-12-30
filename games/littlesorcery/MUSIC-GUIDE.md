# LittleSorcery Music Engine & Soundtrack Guide

LittleSorcery includes a standalone, reusable `#![no_std]` fixed-point FM + PSG + Drum synthesizer (`games/littlesorcery/fm-synth`, crate `littlesorcery-fm`) inspired by the golden age of 1988–1994 Japanese PC action RPG FM soundtracks (PC-88/98 OPN/OPNA, X68000 OPM, Mega Drive OPN2 aesthetics; 100% original compositions).

## 1. Architecture & 17 Instrument Presets

- **Zero floating point, zero heap allocation, zero external crates** (`#![no_std]`).
- **Channels**: 6 melodic FM/PSG channels + 2 dedicated percussion channels + 2 priority combat/UI SFX channels, mixed into 16,000 Hz stereo signed 16-bit LE PCM with soft-knee saturation (zero clipping).
- **60 Hz Pre-computed DSP**: Envelopes (independent Carrier & Modulator ADSR for timbral evolution), delayed LFO vibrato, portamento glide, pitch bend, and channel volume/gain are pre-computed at 60 Hz so the 16 kHz inner loop stays fast on ARMv6-M.
- **17 Instrument Presets (`0..=16`)**:
  - `0` FM Lead, `1` FM Brass, `2` FM Electric Guitar, `3` FM Slap Bass, `4` FM Finger Bass, `5` Electric Piano, `6` Organ, `7` Bell, `8` Harpsichord, `9` Synth Strings, `10` Choir Pad, `11` PSG Lead, `12` Kick, `13` Snare, `14` Hi-hat, `15` Tom, `16` Cymbal.

## 2. Original Soundtrack Tracklist (8 Main BGM + 6 Jingles)

A shared 4-bar **Main Leitmotif** unites Track 01 (*Overture of the Lost Realm*, D minor), Track 07 (*The Last Seal*, heroic battle rock climax), and Track 08 (*Beyond the Forgotten Sky*, radiant D major reprise).

| ID | File Slug | Title | Usage | Loop | Rendered Length | Peak | RMS | Clipped |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 00 | `01-overture-of-the-lost-realm.wav` | Overture of the Lost Realm | Title | Yes | 65.9s | 14,484 | 0.087 | 0 |
| 01 | `02-a-village-beyond-time.wav` | A Village Beyond Time | Frontier Village | Yes | 66.2s | 12,060 | 0.074 | 0 |
| 02 | `03-through-the-whispering-woods.wav` | Through the Whispering Woods | Whispering Woods | Yes | 61.6s | 14,388 | 0.102 | 0 |
| 03 | `04-echoes-beneath-the-earth.wav` | Echoes Beneath the Earth | Forgotten Aqueduct | Yes | 62.2s | 15,050 | 0.099 | 0 |
| 04 | `05-sanctuary-of-the-ancients.wav` | Sanctuary of the Ancients | Ancient Sanctuary | Yes | 64.8s | 14,990 | 0.104 | 0 |
| 05 | `06-trial-of-the-guardian.wav` | Trial of the Guardian | Mini-Boss | Yes | 56.6s | 16,200 | 0.108 | 0 |
| 06 | `07-the-last-seal.wav` | The Last Seal | Final Boss | Yes | 64.7s | 16,236 | 0.110 | 0 |
| 07 | `08-beyond-the-forgotten-sky.wav` | Beyond the Forgotten Sky | Ending | Yes | 69.1s | 14,778 | 0.086 | 0 |
| 08 | `jingle-01-ability.wav` | Ability Acquired | Jingle | No | 4.3s | 12,713 | 0.070 | 0 |
| 09 | `jingle-02-item.wav` | Item Discovered | Jingle | No | 2.4s | 7,521 | 0.051 | 0 |
| 10 | `jingle-03-secret.wav` | Secret Room Found | Jingle | No | 3.4s | 5,526 | 0.042 | 0 |
| 11 | `jingle-04-boss-defeated.wav` | Boss Defeated | Jingle | No | 4.1s | 12,264 | 0.081 | 0 |
| 12 | `jingle-05-scenario-clear.wav` | Scenario Clear | Jingle | No | 5.9s | 12,970 | 0.072 | 0 |
| 13 | `jingle-06-game-over.wav` | Game Over | Jingle | No | 4.9s | 8,009 | 0.061 | 0 |

## 3. Binary Format (`LSA2`) & Tracker Interoperability

- `LSA2` uses a **Tracker-style Pattern + Order List** architecture (203 deduplicated patterns across all 14 tracks = **15,615 B** total inside `SCEN001.LSC`), making conceptual conversion from Tracker formats straightforward.
- Editable JSON source is exported at `games/littlesorcery/ost/soundtrack.json`.
- Any scenario JSON can override the soundtrack **without recompiling the engine** by adding `"music_file": "../../ost/soundtrack.json"` (or a custom JSON path) and recompiling with `littlesorcery-cli compile`.

## 4. Auditioning & Rendering Custom Music on HOST

```powershell
# Export editable JSON soundtrack template
littlesorcery-cli export-ost ost\soundtrack.json

# Compile scenario with custom music_file and render all tracks to 16 kHz stereo WAV
littlesorcery-cli compile scenarios\001-forgotten-sanctuary\scenario.json target\out\SCEN001.LSC
littlesorcery-cli render-wav target\out\SCEN001.LSC target\out\ost-wav
```
