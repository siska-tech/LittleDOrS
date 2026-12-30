# MEGADEMO notices

LittleDOrS Universal MEGADEMO (`sdk/template/src/bin/megademo.rs` and
`sdk/template/src/bin/megademo/music.rs`) is original code of this repository.

- Effect ideas (16-colour palette ramps and keys, copper bars, plasma, flat 3D
  look) were studied in the read-only KAGURA-HD "FOUR OPERATORS" demo
  (`software/fm_megademo`, Apache-2.0, commit c20395d0fcbedcb3fd17602beae39d6621bd2d3f).
  No source text, glyph table, image or music from it is included. The colour
  key values in `K_PLASMA`, `K_RAINBOW`, `K_COPPER` and `K_SHADE` follow the
  reference's idea of cyclic RGB444 gradients and are attributed here to
  honour the Apache-2.0 notice.
- The 5x7 font table was drawn for this project; it contains no third-party glyphs.
- Music (Phase 8 M4.4): "SCANLINE DRIVE" (120 BPM, A minor) was composed for
  this project. Its melodies, chord sequence, bass, drum patterns and the
  small oscillator/envelope synthesizer in `music.rs` are original and use no
  sample, tracker module or score from another work.
- Optional `MEGADEMO 2` plays the existing FMSYNTH.XSV song instead (RP2350
  only, Core 1). That service is built from the read-only KAGURA-HD
  `software/fm_megademo` sources under Apache-2.0; its notice is kept with the
  service (`licenses/KAGURA-HD-LICENSE-APACHE-2.0` in the hardware kit).
- The PicoCalc PWM audio backend in the Core (`boards/rp2040/src/audio_pwm.rs`)
  adapts the KotoOS `koto-pico` audio pattern (MIT, see `KOTOOS-LICENSE-MIT`).
- No external image, audio or font asset is used.
- Rust `core` is the only library linked into the XAP.
