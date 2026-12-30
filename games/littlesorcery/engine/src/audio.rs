//! Audio re-exports from the standalone `littlesorcery-fm` `#![no_std]` synthesizer (LS-8).
//!
//! Kept in `engine::audio` so game code and XAP consume a clean, stable API while
//! third-party developers can also reuse `littlesorcery-fm` directly in other XAPs.

pub use littlesorcery_fm::{
    AUDIO_MAGIC, AudioBank, AudioMixer, CMD_BEND, CMD_END, CMD_INST, CMD_PAN, CMD_PORTA, CMD_VIB,
    CMD_VOL, INST_BELL, INST_CHOIR_PAD, INST_CYMBAL, INST_ELECTRIC_PIANO, INST_FM_BRASS,
    INST_FM_FINGER_BASS, INST_FM_GUITAR, INST_FM_LEAD, INST_FM_SLAP_BASS, INST_HARPSICHORD,
    INST_HIHAT, INST_KICK, INST_ORGAN, INST_PSG_LEAD, INST_SNARE, INST_SYNTH_STRINGS, INST_TOM,
    NUM_CHANNELS, PRESET_COUNT, SFX_ABILITY, SFX_CLEAR, SFX_DASH, SFX_DOOR, SFX_DOUBLE_JUMP,
    SFX_FLAME, SFX_HIT, SFX_HURT, SFX_JUMP, SFX_MENU, SFX_PICKUP, SFX_SLASH, SongMeta,
};
