//! LittleSorcery Fixed-Point FM + PSG + Drum Synthesizer (`littlesorcery-fm`, LS-8).
//!
//! Reusable, game-independent `#![no_std]`, zero-alloc, zero-float audio engine
//! inspired by 1988–1994 Japanese PC RPG FM soundtracks (OPN/OPNA/OPM/OPN2 aesthetic).
//!
//! Features:
//! - 6 Melodic FM/PSG channels (2-op/4-op phase modulation, feedback, dual ADSR,
//!   delayed vibrato, portamento, pitch bend, stereo panning)
//! - 2 Dedicated Percussion channels (pitched Kick, Snare, Hi-Hat, Tom, Cymbal)
//! - 2 Priority Combat/UI SFX channels
//! - 17 Authentic Instrument Presets (`0..=16`)
//! - Compact Tracker-style Pattern/Order binary bank format (`LSA2`) with strict
//!   untrusted input validation and seamless intro + loop-point support
//! - Soft-clipping stereo 16-bit LE PCM output at 16,000 Hz (LittleDOʳS Audio 1.0)

#![no_std]

pub const AUDIO_MAGIC: [u8; 4] = *b"LSA2";
pub const MAX_SONGS: usize = 32;
pub const MAX_PATTERNS: usize = 1024;
pub const NUM_CHANNELS: usize = 8; // 6 melodic (0..6) + 2 percussion (6..8)
pub const NUM_MELODIC: usize = 6;
pub const PRESET_COUNT: usize = 17;

/// Instrument preset IDs (LS-8.4: all 17 required presets).
pub const INST_FM_LEAD: u8 = 0;
pub const INST_FM_BRASS: u8 = 1;
pub const INST_FM_GUITAR: u8 = 2;
pub const INST_FM_SLAP_BASS: u8 = 3;
pub const INST_FM_FINGER_BASS: u8 = 4;
pub const INST_ELECTRIC_PIANO: u8 = 5;
pub const INST_ORGAN: u8 = 6;
pub const INST_BELL: u8 = 7;
pub const INST_HARPSICHORD: u8 = 8;
pub const INST_SYNTH_STRINGS: u8 = 9;
pub const INST_CHOIR_PAD: u8 = 10;
pub const INST_PSG_LEAD: u8 = 11;
pub const INST_KICK: u8 = 12;
pub const INST_SNARE: u8 = 13;
pub const INST_HIHAT: u8 = 14;
pub const INST_TOM: u8 = 15;
pub const INST_CYMBAL: u8 = 16;

/// Pattern stream command bytes.
pub const CMD_INST: u8 = 0xF0;
pub const CMD_VOL: u8 = 0xF1;
pub const CMD_PAN: u8 = 0xF2;
pub const CMD_VIB: u8 = 0xF3;
pub const CMD_PORTA: u8 = 0xF4;
pub const CMD_BEND: u8 = 0xF5;
pub const CMD_END: u8 = 0xFF;

/// Built-in SFX IDs triggered by gameplay and events.
pub const SFX_SLASH: u8 = 1;
pub const SFX_FLAME: u8 = 2;
pub const SFX_JUMP: u8 = 3;
pub const SFX_DOUBLE_JUMP: u8 = 4;
pub const SFX_DASH: u8 = 5;
pub const SFX_HIT: u8 = 6;
pub const SFX_HURT: u8 = 7;
pub const SFX_PICKUP: u8 = 8;
pub const SFX_DOOR: u8 = 9;
pub const SFX_ABILITY: u8 = 10;
pub const SFX_CLEAR: u8 = 11;
pub const SFX_MENU: u8 = 12;

/// 256-entry signed 16-bit sine LUT (amplitude +/-16384) generated deterministically.
const fn build_sine_lut() -> [i16; 256] {
    // Bhaskara I approximation on [0, pi/2] mapped with 16-bit precision, then mirrored.
    // Exact enough for lush FM synthesis (<0.15% max error) and 100% const no_std!
    let mut lut = [0i16; 256];
    let mut i = 0usize;
    while i < 64 {
        // Angle x in [0, 64] represents [0, pi/2]; use sin(x) ~= 16*x*(pi - x) / (5*pi^2 - 4*x*(pi - x))
        // Scaled with pi = 128: num = 16 * x * (128 - x), den = 5 * 16384 - 4 * x * (128 - x)
        let x = i as i64;
        let p = x * (128 - x);
        let num = 16 * p * 16384;
        let den = 5 * 16384 - 4 * p;
        let v = (num / den) as i16;
        lut[i] = v;
        lut[128 - i] = v;
        if i > 0 {
            lut[128 + i] = -v;
            lut[256 - i] = -v;
        }
        i += 1;
    }
    lut[64] = 16384;
    lut[192] = -16384;
    lut
}

static SINE_LUT: [i16; 256] = build_sine_lut();

const PRESET_PLACEHOLDER: FmPreset = FmPreset {
    mode: SynthMode::Fm2Op,
    mod_mult_half: 2,
    mod_index: 0,
    feedback: 0,
    detune: 0,
    car_attack: 16384,
    car_decay: 0,
    car_sustain: 16384,
    car_release: 2000,
    mod_attack: 0,
    mod_decay: 0,
    mod_sustain: 0,
    vib_delay: 0,
    vib_depth: 0,
    gain: 8,
};

#[inline]
fn sine_phase(phase24: u32) -> i32 {
    i32::from(SINE_LUT[((phase24 >> 16) & 0xFF) as usize])
}

/// Phase increments at 16,000 Hz for octave 2 (C2..B2) in 24-bit fixed point (`freq * 2^24 / 16000`).
const OCTAVE2_STEPS: [u32; 12] = [
    68_585,  // C2  (65.41 Hz)
    72_663,  // C#2
    76_984,  // D2
    81_561,  // D#2
    86_411,  // E2
    91_549,  // F2
    96_993,  // F#2
    102_760, // G2
    108_871, // G#2
    115_343, // A2  (110.00 Hz)
    122_202, // A#2
    129_469, // B2
];

pub fn note_phase_step(note: u8) -> u32 {
    if note == 0 || note > 84 {
        return 0;
    }
    let idx = usize::from(note - 1);
    let oct = (idx / 12) as u32;
    let semi = idx % 12;
    OCTAVE2_STEPS[semi].wrapping_shl(oct)
}

#[derive(Clone, Copy)]
enum SynthMode {
    Fm2Op,       // Classic 2-op FM with feedback + dual ADSR
    FmChorus4Op, // Dual detuned 2-op FM (4-op chorus richness for Brass, Strings, Guitar, Choir)
    PsgPulse,    // Crisp OPNA SSG/PSG pulse wave
    DrumKick,
    DrumSnare,
    DrumHiHat,
    DrumTom,
    DrumCymbal,
}

/// Instrument patch definition (100% pure integer, zero `.data.rel.ro`).
#[derive(Clone, Copy)]
pub struct FmPreset {
    mode: SynthMode,
    /// Modulator frequency multiplier in half-steps (`2` = 1.0x, `4` = 2.0x, `7` = 3.5x, `14` = 7.0x).
    mod_mult_half: u8,
    /// Peak modulation index (0..=120; scaled into 24-bit phase offset).
    mod_index: u16,
    /// Self-feedback shift (0 = off, 1..=6 = mild to crunchy).
    feedback: u8,
    /// Detune amount for 4-op chorus (in phase step / 256).
    detune: u8,
    /// Carrier ADSR rates per 60 Hz tick (envelope range 0..=16384).
    car_attack: u16,
    car_decay: u16,
    car_sustain: u16,
    car_release: u16,
    /// Modulator ADSR rates per 60 Hz tick (0..=16384) — drives timbral evolution!
    mod_attack: u16,
    mod_decay: u16,
    mod_sustain: u16,
    /// Default vibrato delay (ticks) & depth (0..=12).
    vib_delay: u8,
    vib_depth: u8,
    /// Base mix gain (0..=16).
    gain: u8,
}

pub fn preset_of(id: u8) -> FmPreset {
    match id {
        INST_FM_LEAD => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 4, // 2.0x sharp Falcom lead harmonic
            mod_index: 54,
            feedback: 4,
            detune: 2,
            car_attack: 8192,
            car_decay: 260,
            car_sustain: 12000,
            car_release: 1400,
            mod_attack: 8192,
            mod_decay: 480,
            mod_sustain: 7800,
            vib_delay: 10,
            vib_depth: 5,
            gain: 13,
        },
        INST_FM_BRASS => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 2, // 1.0x saw-like brass
            mod_index: 62,
            feedback: 5,
            detune: 3,
            car_attack: 3200,
            car_decay: 180,
            car_sustain: 13200,
            car_release: 1600,
            mod_attack: 1900, // Rising modulator creates classic FM brass swell!
            mod_decay: 220,
            mod_sustain: 9600,
            vib_delay: 14,
            vib_depth: 3,
            gain: 12,
        },
        INST_FM_GUITAR => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 6, // 3.0x overdriven odd harmonics
            mod_index: 82,
            feedback: 6,
            detune: 3,
            car_attack: 16384,
            car_decay: 320,
            car_sustain: 11200,
            car_release: 1800,
            mod_attack: 16384,
            mod_decay: 520,
            mod_sustain: 8400,
            vib_delay: 12,
            vib_depth: 6,
            gain: 12,
        },
        INST_FM_SLAP_BASS => FmPreset {
            mode: SynthMode::Fm2Op,
            mod_mult_half: 4, // 2.0x iconic PC-88/98 slap pop!
            mod_index: 96,
            feedback: 5,
            detune: 0,
            car_attack: 16384,
            car_decay: 540,
            car_sustain: 9600,
            car_release: 2400,
            mod_attack: 16384,
            mod_decay: 1900, // Ultra-fast snap from metallic slap to deep thump
            mod_sustain: 3200,
            vib_delay: 30,
            vib_depth: 0,
            gain: 15,
        },
        INST_FM_FINGER_BASS => FmPreset {
            mode: SynthMode::Fm2Op,
            mod_mult_half: 2, // 1.0x warm fundamental
            mod_index: 34,
            feedback: 2,
            detune: 0,
            car_attack: 12000,
            car_decay: 380,
            car_sustain: 10400,
            car_release: 1800,
            mod_attack: 12000,
            mod_decay: 850,
            mod_sustain: 2400,
            vib_delay: 30,
            vib_depth: 0,
            gain: 15,
        },
        INST_ELECTRIC_PIANO => FmPreset {
            mode: SynthMode::Fm2Op,
            mod_mult_half: 14, // 7.0x DX7 crystalline tine chime
            mod_index: 44,
            feedback: 1,
            detune: 0,
            car_attack: 16384,
            car_decay: 340,
            car_sustain: 4200,
            car_release: 1200,
            mod_attack: 16384,
            mod_decay: 1200,
            mod_sustain: 1100,
            vib_delay: 16,
            vib_depth: 2,
            gain: 11,
        },
        INST_ORGAN => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 4, // 2.0x pipe/baroque drawbar
            mod_index: 40,
            feedback: 3,
            detune: 1,
            car_attack: 12000,
            car_decay: 60,
            car_sustain: 14400,
            car_release: 2600,
            mod_attack: 12000,
            mod_decay: 80,
            mod_sustain: 12800,
            vib_delay: 18,
            vib_depth: 2,
            gain: 10,
        },
        INST_BELL => FmPreset {
            mode: SynthMode::Fm2Op,
            mod_mult_half: 7, // 3.5x inharmonic crystal bell
            mod_index: 68,
            feedback: 2,
            detune: 0,
            car_attack: 16384,
            car_decay: 260,
            car_sustain: 1600,
            car_release: 650,
            mod_attack: 16384,
            mod_decay: 480,
            mod_sustain: 1200,
            vib_delay: 30,
            vib_depth: 0,
            gain: 10,
        },
        INST_HARPSICHORD => FmPreset {
            mode: SynthMode::Fm2Op,
            mod_mult_half: 6, // 3.0x baroque Sorcerian pluck
            mod_index: 72,
            feedback: 5,
            detune: 0,
            car_attack: 16384,
            car_decay: 620,
            car_sustain: 3000,
            car_release: 1800,
            mod_attack: 16384,
            mod_decay: 780,
            mod_sustain: 4600,
            vib_delay: 30,
            vib_depth: 0,
            gain: 11,
        },
        INST_SYNTH_STRINGS => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 2, // 1.0x rich detuned saw strings
            mod_index: 38,
            feedback: 4,
            detune: 4,
            car_attack: 1100,
            car_decay: 90,
            car_sustain: 13200,
            car_release: 850,
            mod_attack: 950,
            mod_decay: 100,
            mod_sustain: 9400,
            vib_delay: 14,
            vib_depth: 4,
            gain: 10,
        },
        INST_CHOIR_PAD => FmPreset {
            mode: SynthMode::FmChorus4Op,
            mod_mult_half: 4, // 2.0x ethereal vocal formant
            mod_index: 28,
            feedback: 2,
            detune: 3,
            car_attack: 850,
            car_decay: 80,
            car_sustain: 12800,
            car_release: 700,
            mod_attack: 750,
            mod_decay: 120,
            mod_sustain: 7200,
            vib_delay: 18,
            vib_depth: 3,
            gain: 9,
        },
        INST_PSG_LEAD => FmPreset {
            mode: SynthMode::PsgPulse,
            mod_mult_half: 2,
            mod_index: 0,
            feedback: 0,
            detune: 0,
            car_attack: 16384,
            car_decay: 320,
            car_sustain: 9600,
            car_release: 2000,
            mod_attack: 0,
            mod_decay: 0,
            mod_sustain: 0,
            vib_delay: 12,
            vib_depth: 4,
            gain: 9,
        },
        INST_KICK => FmPreset {
            mode: SynthMode::DrumKick,
            mod_mult_half: 2,
            mod_index: 24,
            feedback: 0,
            detune: 0,
            car_attack: 16384,
            car_decay: 1650,
            car_sustain: 0,
            car_release: 2400,
            mod_attack: 16384,
            mod_decay: 3200,
            mod_sustain: 0,
            vib_delay: 0,
            vib_depth: 0,
            gain: 16,
        },
        INST_SNARE => FmPreset {
            mode: SynthMode::DrumSnare,
            mod_mult_half: 3,
            mod_index: 48,
            feedback: 4,
            detune: 0,
            car_attack: 16384,
            car_decay: 1450,
            car_sustain: 0,
            car_release: 2000,
            mod_attack: 16384,
            mod_decay: 2200,
            mod_sustain: 0,
            vib_delay: 0,
            vib_depth: 0,
            gain: 14,
        },
        INST_HIHAT => FmPreset {
            mode: SynthMode::DrumHiHat,
            mod_mult_half: 11,
            mod_index: 80,
            feedback: 6,
            detune: 0,
            car_attack: 16384,
            car_decay: 3400,
            car_sustain: 0,
            car_release: 3800,
            mod_attack: 16384,
            mod_decay: 3800,
            mod_sustain: 0,
            vib_delay: 0,
            vib_depth: 0,
            gain: 9,
        },
        INST_TOM => FmPreset {
            mode: SynthMode::DrumTom,
            mod_mult_half: 2,
            mod_index: 30,
            feedback: 2,
            detune: 0,
            car_attack: 16384,
            car_decay: 1150,
            car_sustain: 0,
            car_release: 1600,
            mod_attack: 16384,
            mod_decay: 2100,
            mod_sustain: 0,
            vib_delay: 0,
            vib_depth: 0,
            gain: 14,
        },
        _ => FmPreset {
            mode: SynthMode::DrumCymbal,
            mod_mult_half: 13,
            mod_index: 96,
            feedback: 6,
            detune: 0,
            car_attack: 16384,
            car_decay: 480,
            car_sustain: 0,
            car_release: 900,
            mod_attack: 16384,
            mod_decay: 640,
            mod_sustain: 0,
            vib_delay: 0,
            vib_depth: 0,
            gain: 10,
        },
    }
}

#[inline]
fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Validated zero-copy view over an `LSA2` FM soundtrack bank.
#[derive(Clone, Copy)]
pub struct AudioBank<'a> {
    bytes: &'a [u8],
    songs: u16,
    patterns: u16,
    patterns_dir_off: usize,
}

#[derive(Clone, Copy)]
pub struct SongMeta {
    pub step_samples: u16,
    pub loops: bool,
    pub loop_orders: [u8; NUM_CHANNELS],
    pub ch_ranges: [(usize, usize); NUM_CHANNELS],
}

/// Bytes per song table entry: u16 step_samples, u8 flags, u8 reserved,
/// 9 x u32 order-list offsets (8 channels + end), 8 x u8 per-channel loop order index.
pub const SONG_ENTRY_BYTES: usize = 48;

impl<'a> AudioBank<'a> {
    pub fn validate(bytes: &'a [u8]) -> bool {
        Self::parse(bytes).is_some()
    }

    pub fn song_count(&self) -> u16 {
        self.songs
    }

    pub fn pattern_count(&self) -> u16 {
        self.patterns
    }

    /// Parse and strictly validate an untrusted `LSA2` binary bank.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < 16 || bytes[0..4] != AUDIO_MAGIC {
            return None;
        }
        let songs = rd_u16(bytes, 4);
        let patterns = rd_u16(bytes, 6);
        let patterns_dir_off = rd_u32(bytes, 8) as usize;
        let total_bytes = rd_u32(bytes, 12) as usize;
        if songs == 0
            || usize::from(songs) > MAX_SONGS
            || patterns == 0
            || usize::from(patterns) > MAX_PATTERNS
            || total_bytes != bytes.len()
        {
            return None;
        }
        let song_table_end = 16 + usize::from(songs) * SONG_ENTRY_BYTES;
        if song_table_end > bytes.len() || patterns_dir_off < song_table_end {
            return None;
        }
        let pat_dir_end = patterns_dir_off.checked_add((usize::from(patterns) + 1) * 4)?;
        if pat_dir_end > bytes.len() {
            return None;
        }

        // Validate every pattern offset range & command stream framing
        let mut prev_p = rd_u32(bytes, patterns_dir_off) as usize;
        if prev_p < pat_dir_end || prev_p > bytes.len() {
            return None;
        }
        for p in 0..usize::from(patterns) {
            let next_p = rd_u32(bytes, patterns_dir_off + (p + 1) * 4) as usize;
            if next_p < prev_p || next_p > bytes.len() {
                return None;
            }
            // Walk command stream to guarantee every command has valid operand bytes
            let mut cur = prev_p;
            let mut found_end = false;
            while cur < next_p {
                let op = bytes[cur];
                if op == CMD_END {
                    found_end = true;
                    break;
                }
                if cur + 2 > next_p {
                    return None;
                }
                let arg = bytes[cur + 1];
                match op {
                    0..=84 => {
                        if (arg & 0x7F) == 0 {
                            return None;
                        }
                    }
                    CMD_INST => {
                        if usize::from(arg) >= PRESET_COUNT {
                            return None;
                        }
                    }
                    CMD_VOL | CMD_PAN | CMD_VIB | CMD_PORTA | CMD_BEND => {}
                    _ => return None,
                }
                cur += 2;
            }
            if !found_end {
                return None;
            }
            prev_p = next_p;
        }

        // Validate every song entry and its channel order lists
        for s in 0..usize::from(songs) {
            let base = 16 + s * SONG_ENTRY_BYTES;
            let step_samples = rd_u16(bytes, base);
            if !(300..=16_000).contains(&step_samples) {
                return None;
            }
            let mut prev = song_table_end;
            for c in 0..=NUM_CHANNELS {
                let off = rd_u32(bytes, base + 4 + c * 4) as usize;
                if off < prev || off > patterns_dir_off {
                    return None;
                }
                if c > 0 {
                    let len = off - prev;
                    if len % 4 != 0 {
                        return None;
                    }
                    let count = len / 4;
                    let lo = usize::from(bytes[base + 40 + (c - 1)]);
                    if count > 0 && lo >= count {
                        return None;
                    }
                    // Validate each 4-byte order entry
                    let mut cur = prev;
                    while cur < off {
                        let pid = rd_u16(bytes, cur);
                        let inst = bytes[cur + 3];
                        if pid >= patterns {
                            return None;
                        }
                        if inst != 0xFF && usize::from(inst) >= PRESET_COUNT {
                            return None;
                        }
                        cur += 4;
                    }
                }
                prev = off;
            }
        }

        Some(Self {
            bytes,
            songs,
            patterns,
            patterns_dir_off,
        })
    }

    pub fn song_meta(&self, song_id: u8) -> Option<SongMeta> {
        if u16::from(song_id) >= self.songs {
            return None;
        }
        let base = 16 + usize::from(song_id) * SONG_ENTRY_BYTES;
        let step_samples = rd_u16(self.bytes, base);
        let loops = (self.bytes[base + 2] & 1) != 0;
        let mut loop_orders = [0u8; NUM_CHANNELS];
        loop_orders.copy_from_slice(&self.bytes[base + 40..base + 48]);
        let mut ch_ranges = [(0usize, 0usize); NUM_CHANNELS];
        for c in 0..NUM_CHANNELS {
            let a = rd_u32(self.bytes, base + 4 + c * 4) as usize;
            let b = rd_u32(self.bytes, base + 4 + (c + 1) * 4) as usize;
            ch_ranges[c] = (a, b);
        }
        Some(SongMeta {
            step_samples,
            loops,
            loop_orders,
            ch_ranges,
        })
    }

    #[inline]
    fn pattern_slice(&self, pid: u16) -> &'a [u8] {
        let p = usize::from(pid);
        let a = rd_u32(self.bytes, self.patterns_dir_off + p * 4) as usize;
        let b = rd_u32(self.bytes, self.patterns_dir_off + (p + 1) * 4) as usize;
        &self.bytes[a..b]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnvStage {
    Off,
    Attack,
    Decay,
    Release,
}

#[derive(Clone, Copy)]
struct FmVoice {
    // Sequencer cursor
    order_start: usize,
    order_end: usize,
    order_idx: usize,
    loop_idx: usize,
    pat_id: u16,
    pat_cursor: usize,
    transpose: i8,
    steps_left: u8,
    dur_total: u8,
    tied: bool,
    // Musical state
    inst_id: u8,
    preset: FmPreset,
    vol: u8,        // 0..=127
    pan: u8,        // 0..=16 (8 = center)
    vib_override: u8, // 0xFF = preset default
    porta: u8,      // 0 = off, 1..=15
    bend: i8,       // in 1/8 semitone units
    note_ticks: u16,
    // Oscillator state
    car_phase: u32,
    car_phase2: u32,
    mod_phase: u32,
    cur_step: u32,
    target_step: u32,
    drum_step: u32,
    prev_mod: i32,
    car_env: i32,   // 0..=16384
    mod_env: i32,   // 0..=16384
    // 60 Hz pre-computed DSP parameters (eliminates redundant per-sample math on ARMv6-M!)
    eff_step: u32,
    eff_mod_step: u32,
    eff_det_step: u32,
    eff_car_amp: i32,
    eff_mod_amp: i32,
    stage: EnvStage,
    mod_stage: EnvStage,
    vib_phase: u8,
}

impl FmVoice {
    const EMPTY: Self = Self {
        order_start: 0,
        order_end: 0,
        order_idx: 0,
        loop_idx: 0,
        pat_id: 0,
        pat_cursor: 0,
        transpose: 0,
        steps_left: 0,
        dur_total: 0,
        tied: false,
        inst_id: 0,
        preset: PRESET_PLACEHOLDER,
        vol: 112,
        pan: 8,
        vib_override: 0xFF,
        porta: 0,
        bend: 0,
        note_ticks: 0,
        car_phase: 0,
        car_phase2: 0,
        mod_phase: 0,
        cur_step: 0,
        target_step: 0,
        drum_step: 0,
        prev_mod: 0,
        car_env: 0,
        mod_env: 0,
        eff_step: 0,
        eff_mod_step: 0,
        eff_det_step: 0,
        eff_car_amp: 0,
        eff_mod_amp: 0,
        stage: EnvStage::Off,
        mod_stage: EnvStage::Off,
        vib_phase: 0,
    };

    fn set_inst(&mut self, id: u8) {
        let id = if usize::from(id) < PRESET_COUNT { id } else { 0 };
        self.inst_id = id;
        self.preset = preset_of(id);
    }

    fn trigger_note(&mut self, note: u8, legato: bool) {
        if note == 0 {
            if self.stage != EnvStage::Off {
                self.stage = EnvStage::Release;
                self.mod_stage = EnvStage::Release;
            }
            return;
        }
        let transposed = (i16::from(note) + i16::from(self.transpose)).clamp(1, 84) as u8;
        let base_step = note_phase_step(transposed);
        let step = if self.bend != 0 {
            // ~0.72% per 1/8 semitone -> step * (1024 + bend * 7) >> 10
            let factor = (1024 + i32::from(self.bend) * 7).clamp(512, 2048) as u32;
            ((u64::from(base_step) * u64::from(factor)) >> 10) as u32
        } else {
            base_step
        };
        self.target_step = step;
        if self.cur_step == 0 || self.porta == 0 || !legato {
            self.cur_step = step;
        }
        self.drum_step = step;
        if !legato || self.stage == EnvStage::Off || self.stage == EnvStage::Release {
            self.stage = EnvStage::Attack;
            self.mod_stage = EnvStage::Attack;
            self.note_ticks = 0;
            // For drums, reset phase for punchy consistent transients
            if self.inst_id >= INST_KICK {
                self.car_phase = 0;
                self.mod_phase = 0;
                self.car_env = 16384;
                self.mod_env = 16384;
                self.stage = EnvStage::Decay;
                self.mod_stage = EnvStage::Decay;
                if self.inst_id == INST_KICK {
                    self.drum_step = 185_000; // ~176 Hz initial punch
                } else if self.inst_id == INST_SNARE {
                    self.drum_step = 230_000; // ~220 Hz body
                } else if self.inst_id == INST_TOM {
                    self.drum_step = step.max(120_000);
                }
            }
        }
        self.recompute_dsp();
    }

    #[inline]
    fn recompute_dsp(&mut self) {
        if self.car_env <= 8 {
            self.eff_car_amp = 0;
            return;
        }
        let p = &self.preset;
        let mut step = self.cur_step;
        let vib_d = if self.vib_override != 0xFF {
            self.vib_override
        } else {
            p.vib_depth
        };
        if vib_d > 0 && self.note_ticks >= u16::from(p.vib_delay) && step != 0 {
            let lfo = i32::from(SINE_LUT[self.vib_phase as usize]);
            let mod_step = ((step >> 10) as i32 * lfo * i32::from(vib_d)) >> 13;
            step = (step as i32 + mod_step).max(1) as u32;
        }
        self.eff_step = step;
        self.eff_mod_step = (step >> 1).wrapping_mul(u32::from(p.mod_mult_half));
        let det = (step >> 9).wrapping_mul(u32::from(p.detune)).max(16);
        self.eff_det_step = step.wrapping_add(det);
        let c1 = (self.car_env * i32::from(self.vol)) >> 7;
        self.eff_car_amp = (c1 * i32::from(p.gain)) >> 6;
        self.eff_mod_amp = (self.mod_env * i32::from(p.mod_index)) >> 14;
    }

    fn tick_envelope(&mut self) {
        let p = self.preset;
        self.note_ticks = self.note_ticks.saturating_add(1);
        self.vib_phase = self.vib_phase.wrapping_add(20);

        // Portamento glide
        if self.porta > 0 && self.cur_step != self.target_step {
            let diff = self.target_step as i64 - self.cur_step as i64;
            let shift = (6u32).saturating_sub(u32::from(self.porta >> 2)).max(1);
            let delta = diff >> shift;
            if delta == 0 {
                self.cur_step = self.target_step;
            } else {
                self.cur_step = (self.cur_step as i64 + delta) as u32;
            }
        }

        // Drum pitch sweeps
        match p.mode {
            SynthMode::DrumKick => {
                // Fast exponential drop from 176 Hz to ~45 Hz
                self.drum_step = (self.drum_step * 5 + 47_000) / 6;
            }
            SynthMode::DrumTom => {
                self.drum_step = (self.drum_step * 11 + (self.target_step >> 1)) / 12;
            }
            _ => {}
        }

        // Carrier envelope
        match self.stage {
            EnvStage::Off => self.car_env = 0,
            EnvStage::Attack => {
                self.car_env = (self.car_env + i32::from(p.car_attack)).min(16384);
                if self.car_env >= 16384 {
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                let sus = i32::from(p.car_sustain);
                if self.car_env > sus {
                    self.car_env = (self.car_env - i32::from(p.car_decay)).max(sus);
                }
                if self.car_env == 0 {
                    self.stage = EnvStage::Off;
                }
            }
            EnvStage::Release => {
                self.car_env = (self.car_env - i32::from(p.car_release)).max(0);
                if self.car_env == 0 {
                    self.stage = EnvStage::Off;
                }
            }
        }

        // Modulator envelope (drives timbral evolution!)
        match self.mod_stage {
            EnvStage::Off => self.mod_env = 0,
            EnvStage::Attack => {
                self.mod_env = (self.mod_env + i32::from(p.mod_attack)).min(16384);
                if self.mod_env >= 16384 {
                    self.mod_stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                let sus = i32::from(p.mod_sustain);
                if self.mod_env > sus {
                    self.mod_env = (self.mod_env - i32::from(p.mod_decay)).max(sus);
                }
                if self.mod_env == 0 {
                    self.mod_stage = EnvStage::Off;
                }
            }
            EnvStage::Release => {
                self.mod_env = (self.mod_env - i32::from(p.car_release)).max(0);
                if self.mod_env == 0 {
                    self.mod_stage = EnvStage::Off;
                }
            }
        }
        self.recompute_dsp();
    }

    #[cfg(test)]
    #[inline]
    fn sample(&mut self, noise_i32: i32) -> i32 {
        let amp = self.eff_car_amp;
        if amp == 0 {
            return 0;
        }
        let fb_shift = self.preset.feedback;
        let raw = match self.preset.mode {
            SynthMode::Fm2Op => {
                self.mod_phase = self.mod_phase.wrapping_add(self.eff_mod_step) & 0x00FF_FFFF;
                let fb = if fb_shift > 0 {
                    (self.prev_mod << u32::from(fb_shift + 2)) as u32
                } else {
                    0
                };
                let m = sine_phase(self.mod_phase.wrapping_add(fb));
                self.prev_mod = m;
                let mod_offset = (m * self.eff_mod_amp) << 3;
                self.car_phase = self.car_phase.wrapping_add(self.eff_step) & 0x00FF_FFFF;
                sine_phase(self.car_phase.wrapping_add(mod_offset as u32))
            }
            SynthMode::FmChorus4Op => {
                self.mod_phase = self.mod_phase.wrapping_add(self.eff_mod_step) & 0x00FF_FFFF;
                let fb = if fb_shift > 0 {
                    (self.prev_mod << u32::from(fb_shift + 2)) as u32
                } else {
                    0
                };
                let m = sine_phase(self.mod_phase.wrapping_add(fb));
                self.prev_mod = m;
                let mod_offset = (m * self.eff_mod_amp) << 3;
                self.car_phase = self.car_phase.wrapping_add(self.eff_step) & 0x00FF_FFFF;
                self.car_phase2 = self.car_phase2.wrapping_add(self.eff_det_step) & 0x00FF_FFFF;
                let c1 = sine_phase(self.car_phase.wrapping_add(mod_offset as u32));
                let c2 = sine_phase(self.car_phase2.wrapping_add((mod_offset >> 1) as u32));
                (c1 + c2) >> 1
            }
            SynthMode::PsgPulse => {
                self.car_phase = self.car_phase.wrapping_add(self.eff_step) & 0x00FF_FFFF;
                if self.car_phase < 0x0040_0000 { 11_000 } else { -11_000 }
            }
            SynthMode::DrumKick => {
                self.car_phase = self.car_phase.wrapping_add(self.drum_step) & 0x00FF_FFFF;
                let body = sine_phase(self.car_phase);
                let click = if self.car_env > 13_000 { noise_i32 >> 2 } else { 0 };
                body + click
            }
            SynthMode::DrumSnare => {
                self.car_phase = self.car_phase.wrapping_add(self.drum_step) & 0x00FF_FFFF;
                (sine_phase(self.car_phase) >> 1) + ((noise_i32 * 3) >> 2)
            }
            SynthMode::DrumHiHat => {
                self.mod_phase = self.mod_phase.wrapping_add(1_120_000) & 0x00FF_FFFF;
                self.car_phase = self.car_phase.wrapping_add(1_890_000) & 0x00FF_FFFF;
                let metal = sine_phase(self.car_phase.wrapping_add((sine_phase(self.mod_phase) << 8) as u32));
                (metal >> 1) + (noise_i32 >> 1)
            }
            SynthMode::DrumTom => {
                self.car_phase = self.car_phase.wrapping_add(self.drum_step) & 0x00FF_FFFF;
                let m = sine_phase(self.car_phase.wrapping_mul(2));
                sine_phase(self.car_phase.wrapping_add((m << 6) as u32))
            }
            SynthMode::DrumCymbal => {
                self.mod_phase = self.mod_phase.wrapping_add(970_000) & 0x00FF_FFFF;
                self.car_phase = self.car_phase.wrapping_add(1_610_000) & 0x00FF_FFFF;
                let metal = sine_phase(self.car_phase.wrapping_add((sine_phase(self.mod_phase) << 9) as u32));
                (metal >> 1) + (noise_i32 >> 1)
            }
        };
        (raw * amp) >> 14
    }

    /// Mix `len` stereo samples (`<= 32`) directly into `mix_l`/`mix_r` keeping voice state in registers.
    /// Produces bit-exact output matching `sample()` while avoiding per-sample struct loads and mode branches.
    fn mix_block(&mut self, mix_l: &mut [i32], mix_r: &mut [i32], noise: &[i32]) {
        let amp = self.eff_car_amp;
        if amp == 0 {
            return;
        }
        let len = mix_l.len();
        let gain_r = 8 + i32::from(self.pan);
        let gain_l = 24 - i32::from(self.pan);
        let fb_shift = self.preset.feedback;
        let mod_amp = self.eff_mod_amp;

        match self.preset.mode {
            SynthMode::Fm2Op => {
                let mut mp = self.mod_phase;
                let mut cp = self.car_phase;
                let mut pm = self.prev_mod;
                let ms = self.eff_mod_step;
                let cs = self.eff_step;
                if fb_shift > 0 {
                    let sh = u32::from(fb_shift + 2);
                    for i in 0..len {
                        mp = mp.wrapping_add(ms) & 0x00FF_FFFF;
                        let m = sine_phase(mp.wrapping_add((pm << sh) as u32));
                        pm = m;
                        let mod_offset = (m * mod_amp) << 3;
                        cp = cp.wrapping_add(cs) & 0x00FF_FFFF;
                        let s = (sine_phase(cp.wrapping_add(mod_offset as u32)) * amp) >> 14;
                        mix_l[i] += (s * gain_l) >> 4;
                        mix_r[i] += (s * gain_r) >> 4;
                    }
                } else {
                    for i in 0..len {
                        mp = mp.wrapping_add(ms) & 0x00FF_FFFF;
                        let m = sine_phase(mp);
                        pm = m;
                        let mod_offset = (m * mod_amp) << 3;
                        cp = cp.wrapping_add(cs) & 0x00FF_FFFF;
                        let s = (sine_phase(cp.wrapping_add(mod_offset as u32)) * amp) >> 14;
                        mix_l[i] += (s * gain_l) >> 4;
                        mix_r[i] += (s * gain_r) >> 4;
                    }
                }
                self.mod_phase = mp;
                self.car_phase = cp;
                self.prev_mod = pm;
            }
            SynthMode::FmChorus4Op => {
                let mut mp = self.mod_phase;
                let mut cp = self.car_phase;
                let mut cp2 = self.car_phase2;
                let mut pm = self.prev_mod;
                let ms = self.eff_mod_step;
                let cs = self.eff_step;
                let ds = self.eff_det_step;
                let sh = u32::from(fb_shift + 2);
                for i in 0..len {
                    mp = mp.wrapping_add(ms) & 0x00FF_FFFF;
                    let fb = if fb_shift > 0 { (pm << sh) as u32 } else { 0 };
                    let m = sine_phase(mp.wrapping_add(fb));
                    pm = m;
                    let mod_offset = (m * mod_amp) << 3;
                    cp = cp.wrapping_add(cs) & 0x00FF_FFFF;
                    cp2 = cp2.wrapping_add(ds) & 0x00FF_FFFF;
                    let c1 = sine_phase(cp.wrapping_add(mod_offset as u32));
                    let c2 = sine_phase(cp2.wrapping_add((mod_offset >> 1) as u32));
                    let s = (((c1 + c2) >> 1) * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.mod_phase = mp;
                self.car_phase = cp;
                self.car_phase2 = cp2;
                self.prev_mod = pm;
            }
            SynthMode::PsgPulse => {
                let mut cp = self.car_phase;
                let cs = self.eff_step;
                let hi = (11_000 * amp) >> 14;
                let hi_l = (hi * gain_l) >> 4;
                let hi_r = (hi * gain_r) >> 4;
                let lo = (-11_000 * amp) >> 14;
                let lo_l = (lo * gain_l) >> 4;
                let lo_r = (lo * gain_r) >> 4;
                for i in 0..len {
                    cp = cp.wrapping_add(cs) & 0x00FF_FFFF;
                    if cp < 0x0040_0000 {
                        mix_l[i] += hi_l;
                        mix_r[i] += hi_r;
                    } else {
                        mix_l[i] += lo_l;
                        mix_r[i] += lo_r;
                    }
                }
                self.car_phase = cp;
            }
            SynthMode::DrumKick => {
                let mut cp = self.car_phase;
                let ds = self.drum_step;
                let has_click = self.car_env > 13_000;
                for i in 0..len {
                    cp = cp.wrapping_add(ds) & 0x00FF_FFFF;
                    let body = sine_phase(cp);
                    let click = if has_click { noise[i] >> 2 } else { 0 };
                    let s = ((body + click) * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.car_phase = cp;
            }
            SynthMode::DrumSnare => {
                let mut cp = self.car_phase;
                let ds = self.drum_step;
                for i in 0..len {
                    cp = cp.wrapping_add(ds) & 0x00FF_FFFF;
                    let raw = (sine_phase(cp) >> 1) + ((noise[i] * 3) >> 2);
                    let s = (raw * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.car_phase = cp;
            }
            SynthMode::DrumHiHat => {
                let mut mp = self.mod_phase;
                let mut cp = self.car_phase;
                for i in 0..len {
                    mp = mp.wrapping_add(1_120_000) & 0x00FF_FFFF;
                    cp = cp.wrapping_add(1_890_000) & 0x00FF_FFFF;
                    let metal = sine_phase(cp.wrapping_add((sine_phase(mp) << 8) as u32));
                    let s = (((metal >> 1) + (noise[i] >> 1)) * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.mod_phase = mp;
                self.car_phase = cp;
            }
            SynthMode::DrumTom => {
                let mut cp = self.car_phase;
                let ds = self.drum_step;
                for i in 0..len {
                    cp = cp.wrapping_add(ds) & 0x00FF_FFFF;
                    let m = sine_phase(cp.wrapping_mul(2));
                    let s = (sine_phase(cp.wrapping_add((m << 6) as u32)) * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.car_phase = cp;
            }
            SynthMode::DrumCymbal => {
                let mut mp = self.mod_phase;
                let mut cp = self.car_phase;
                for i in 0..len {
                    mp = mp.wrapping_add(970_000) & 0x00FF_FFFF;
                    cp = cp.wrapping_add(1_610_000) & 0x00FF_FFFF;
                    let metal = sine_phase(cp.wrapping_add((sine_phase(mp) << 9) as u32));
                    let s = (((metal >> 1) + (noise[i] >> 1)) * amp) >> 14;
                    mix_l[i] += (s * gain_l) >> 4;
                    mix_r[i] += (s * gain_r) >> 4;
                }
                self.mod_phase = mp;
                self.car_phase = cp;
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SfxSlot {
    active: bool,
    life: u16,
    max_life: u16,
    phase: u32,
    mod_phase: u32,
    step: u32,
    sweep: i32,
    volume: i32,
    noise: bool,
    fm_index: i32,
    arpeggio: [u8; 4],
}

impl SfxSlot {
    const EMPTY: Self = Self {
        active: false,
        life: 0,
        max_life: 1,
        phase: 0,
        mod_phase: 0,
        step: 0,
        sweep: 0,
        volume: 0,
        noise: false,
        fm_index: 0,
        arpeggio: [0; 4],
    };
}

/// Real-time 8-channel FM/PSG/Drum BGM + 2-channel SFX mixer.
pub struct AudioMixer {
    current_song: u8,
    step_samples: u32,
    loops: bool,
    voices: [FmVoice; NUM_CHANNELS],
    sfx: [SfxSlot; 2],
    lfsr: u16,
    sample_rate: u32,
    step_sample_accum: u32,
    env_sample_accum: u32,
    muted: bool,
    fade_gain: i32, // 0..=256 smooth song transition fade
    loop_count: u32,
    song_finished: bool,
}

impl AudioMixer {
    pub const fn new() -> Self {
        Self {
            current_song: 0xFF,
            step_samples: 1600,
            loops: true,
            voices: [FmVoice::EMPTY; NUM_CHANNELS],
            sfx: [SfxSlot::EMPTY; 2],
            lfsr: 0xACE1,
            sample_rate: 16_000,
            step_sample_accum: 0,
            env_sample_accum: 0,
            muted: false,
            fade_gain: 256,
            loop_count: 0,
            song_finished: false,
        }
    }

    pub fn set_rate(&mut self, rate: u32) {
        self.sample_rate = rate.max(8_000);
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn current_song(&self) -> u8 {
        self.current_song
    }

    pub fn loop_count(&self) -> u32 {
        self.loop_count
    }

    pub fn song_finished(&self) -> bool {
        self.song_finished
    }

    pub fn reset_song(&mut self, bank: AudioBank<'_>, song_id: u8) {
        self.current_song = 0xFF;
        self.set_song(bank, song_id);
    }

    pub fn set_song(&mut self, bank: AudioBank<'_>, song_id: u8) {
        if self.current_song == song_id {
            return;
        }
        let Some(meta) = bank.song_meta(song_id) else {
            return;
        };
        self.current_song = song_id;
        self.step_samples = ((u64::from(meta.step_samples) * u64::from(self.sample_rate)) / 16_000)
            .max(100) as u32;
        self.loops = meta.loops;
        self.step_sample_accum = self.step_samples; // trigger first step immediately
        self.env_sample_accum = 0;
        self.fade_gain = 16; // gentle 15 ms click-free fade-in on area switch
        self.loop_count = 0;
        self.song_finished = false;

        let default_pans = [6u8, 10, 11, 8, 5, 9, 8, 9];
        let default_insts = [
            INST_FM_LEAD,
            INST_FM_BRASS,
            INST_HARPSICHORD,
            INST_FM_SLAP_BASS,
            INST_SYNTH_STRINGS,
            INST_PSG_LEAD,
            INST_KICK,
            INST_SNARE,
        ];

        for c in 0..NUM_CHANNELS {
            let (os, oe) = meta.ch_ranges[c];
            let mut v = FmVoice::EMPTY;
            v.order_start = os;
            v.order_end = oe;
            v.order_idx = 0;
            v.loop_idx = usize::from(meta.loop_orders[c]);
            v.set_inst(default_insts[c]);
            v.pan = default_pans[c];
            if os + 4 <= oe {
                v.pat_id = rd_u16(bank.bytes, os);
                v.transpose = bank.bytes[os + 2] as i8;
                let ov = bank.bytes[os + 3];
                if ov != 0xFF {
                    v.set_inst(ov);
                }
            }
            self.voices[c] = v;
        }
    }

    pub fn trigger_sfx(&mut self, id: u8) {
        let slot = if !self.sfx[0].active {
            0
        } else if !self.sfx[1].active {
            1
        } else {
            0
        };
        let s = match id {
            SFX_SLASH => SfxSlot {
                active: true,
                life: 8,
                max_life: 8,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(58),
                sweep: -72_000,
                volume: 4_600,
                noise: true,
                fm_index: 48,
                arpeggio: [0; 4],
            },
            SFX_FLAME => SfxSlot {
                active: true,
                life: 16,
                max_life: 16,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(40),
                sweep: 22_000,
                volume: 4_800,
                noise: true,
                fm_index: 64,
                arpeggio: [0; 4],
            },
            SFX_JUMP => SfxSlot {
                active: true,
                life: 9,
                max_life: 9,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(38),
                sweep: 60_000,
                volume: 3_600,
                noise: false,
                fm_index: 24,
                arpeggio: [0; 4],
            },
            SFX_DOUBLE_JUMP => SfxSlot {
                active: true,
                life: 12,
                max_life: 12,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(48),
                sweep: 72_000,
                volume: 3_800,
                noise: false,
                fm_index: 36,
                arpeggio: [0; 4],
            },
            SFX_DASH => SfxSlot {
                active: true,
                life: 10,
                max_life: 10,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(62),
                sweep: -32_000,
                volume: 3_400,
                noise: true,
                fm_index: 20,
                arpeggio: [0; 4],
            },
            SFX_HIT => SfxSlot {
                active: true,
                life: 9,
                max_life: 9,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(30),
                sweep: -36_000,
                volume: 5_200,
                noise: true,
                fm_index: 70,
                arpeggio: [0; 4],
            },
            SFX_HURT => SfxSlot {
                active: true,
                life: 16,
                max_life: 16,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(26),
                sweep: -20_000,
                volume: 5_400,
                noise: false,
                fm_index: 80,
                arpeggio: [0; 4],
            },
            SFX_PICKUP => SfxSlot {
                active: true,
                life: 18,
                max_life: 18,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(52),
                sweep: 0,
                volume: 4_400,
                noise: false,
                fm_index: 42,
                arpeggio: [52, 56, 59, 64],
            },
            SFX_DOOR => SfxSlot {
                active: true,
                life: 20,
                max_life: 20,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(28),
                sweep: 14_000,
                volume: 4_600,
                noise: true,
                fm_index: 56,
                arpeggio: [0; 4],
            },
            SFX_ABILITY => SfxSlot {
                active: true,
                life: 36,
                max_life: 36,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(48),
                sweep: 0,
                volume: 5_000,
                noise: false,
                fm_index: 48,
                arpeggio: [48, 52, 55, 60],
            },
            SFX_CLEAR => SfxSlot {
                active: true,
                life: 44,
                max_life: 44,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(50),
                sweep: 0,
                volume: 5_200,
                noise: false,
                fm_index: 50,
                arpeggio: [50, 54, 57, 62],
            },
            _ => SfxSlot {
                active: true,
                life: 5,
                max_life: 5,
                phase: 0,
                mod_phase: 0,
                step: note_phase_step(57),
                sweep: 0,
                volume: 3_000,
                noise: false,
                fm_index: 28,
                arpeggio: [0; 4],
            },
        };
        self.sfx[slot] = s;
    }

    fn tick_envelopes(&mut self) {
        if self.fade_gain < 256 {
            self.fade_gain = (self.fade_gain + 32).min(256);
        }
        for s in &mut self.sfx {
            if !s.active {
                continue;
            }
            if s.arpeggio[0] != 0 {
                let elapsed = s.max_life.saturating_sub(s.life);
                let idx = ((elapsed as usize * 4) / s.max_life.max(1) as usize).min(3);
                s.step = note_phase_step(s.arpeggio[idx]);
            } else {
                s.step = (s.step as i64 + s.sweep as i64).clamp(15_000, 3_000_000) as u32;
            }
            s.life = s.life.saturating_sub(1);
            if s.life == 0 {
                s.active = false;
            }
        }
        for v in &mut self.voices {
            v.tick_envelope();
        }
    }

    fn step_sequencer(&mut self, bank: AudioBank<'_>) {
        if self.current_song == 0xFF {
            return;
        }
        let mut active_channels = 0usize;
        let mut finished_channels = 0usize;

        for c in 0..NUM_CHANNELS {
            let v = &mut self.voices[c];
            if v.order_start >= v.order_end {
                continue;
            }
            active_channels += 1;
            if v.steps_left > 1 {
                v.steps_left -= 1;
                // Release non-tied melodic note on its final step boundary for crisp articulation
                if v.steps_left == 1
                    && v.dur_total >= 3
                    && !v.tied
                    && v.inst_id < INST_KICK
                    && v.stage != EnvStage::Off
                {
                    v.stage = EnvStage::Release;
                    v.mod_stage = EnvStage::Release;
                }
                continue;
            }

            let order_count = (v.order_end - v.order_start) / 4;
            if v.order_idx >= order_count {
                finished_channels += 1;
                continue;
            }

            // Consume commands until a note or rest advances time
            let mut guard = 0usize;
            while guard < 16 {
                guard += 1;
                let pat = bank.pattern_slice(v.pat_id);
                if v.pat_cursor >= pat.len() || pat[v.pat_cursor] == CMD_END {
                    // Advance to next order entry
                    v.order_idx += 1;
                    if v.order_idx >= order_count {
                        if self.loops {
                            v.order_idx = v.loop_idx.min(order_count.saturating_sub(1));
                            if c == 0 {
                                self.loop_count = self.loop_count.saturating_add(1);
                            }
                        } else {
                            v.trigger_note(0, false);
                            finished_channels += 1;
                            break;
                        }
                    }
                    let off = v.order_start + v.order_idx * 4;
                    v.pat_id = rd_u16(bank.bytes, off);
                    v.transpose = bank.bytes[off + 2] as i8;
                    let ov = bank.bytes[off + 3];
                    if ov != 0xFF {
                        v.set_inst(ov);
                    }
                    v.pat_cursor = 0;
                    continue;
                }

                let op = pat[v.pat_cursor];
                let arg = pat[v.pat_cursor + 1];
                v.pat_cursor += 2;
                match op {
                    0..=84 => {
                        let dur = (arg & 0x7F).max(1);
                        let tie = (arg & 0x80) != 0;
                        let was_tied = v.tied;
                        v.tied = tie;
                        v.steps_left = dur;
                        v.dur_total = dur;
                        v.trigger_note(op, was_tied);
                        break;
                    }
                    CMD_INST => v.set_inst(arg),
                    CMD_VOL => v.vol = arg.min(127),
                    CMD_PAN => v.pan = arg.min(16),
                    CMD_VIB => v.vib_override = if arg == 0xFF { 0xFF } else { arg.min(15) },
                    CMD_PORTA => v.porta = arg.min(15),
                    CMD_BEND => v.bend = (arg as i8).clamp(-64, 63),
                    _ => break,
                }
            }
        }

        if active_channels > 0 && finished_channels == active_channels {
            self.song_finished = true;
        }
    }

    /// Soft saturation curve preventing harsh digital clipping while keeping punchy loudness.
    #[inline]
    fn soft_clip(x: i32) -> i16 {
        const KNEE: i32 = 24_576;
        const LIMIT: i32 = 30_720;
        if x > KNEE {
            let over = x - KNEE;
            (KNEE + (over >> 2)).min(LIMIT) as i16
        } else if x < -KNEE {
            let over = -x - KNEE;
            -(KNEE + (over >> 2)).min(LIMIT) as i16
        } else {
            x as i16
        }
    }

    /// Synthesize interleaved 16-bit LE stereo PCM frames into `out` (length multiple of 4 bytes).
    /// Uses 32-sample voice-outer block mixing split at exact sequencer/envelope boundaries
    /// (zero divisions inside the 16 kHz audio loop, bit-exact with per-sample synthesis).
    pub fn render_pcm(&mut self, bank: AudioBank<'_>, out: &mut [u8]) {
        if self.muted {
            out.fill(0);
            return;
        }
        let env_period = (self.sample_rate / 60).max(1);
        let total_frames = out.len() / 4;
        let mut frame_pos = 0usize;
        let mut mix_l = [0i32; 32];
        let mut mix_r = [0i32; 32];
        let mut noise_buf = [0i32; 32];

        while frame_pos < total_frames {
            // Advance sequencer/envelope if due on this sample boundary
            if self.step_sample_accum + 1 >= self.step_samples {
                self.step_sample_accum = 0;
                self.step_sequencer(bank);
            } else {
                self.step_sample_accum += 1;
            }
            if self.env_sample_accum + 1 >= env_period {
                self.env_sample_accum = 0;
                self.tick_envelopes();
            } else {
                self.env_sample_accum += 1;
            }

            // Compute contiguous block length before the next sequencer or envelope event
            let until_step = self.step_samples.saturating_sub(self.step_sample_accum) as usize;
            let until_env = env_period.saturating_sub(self.env_sample_accum) as usize;
            let rem = total_frames - frame_pos;
            // Already consumed 1 sample worth of accum above; add extra contiguous samples safely
            let extra = rem
                .saturating_sub(1)
                .min(31)
                .min(until_step.saturating_sub(1))
                .min(until_env.saturating_sub(1));
            let n = 1 + extra;
            self.step_sample_accum += extra as u32;
            self.env_sample_accum += extra as u32;

            // Advance LFSR noise for the block (exact 16-bit sequence)
            let mut lfsr = self.lfsr;
            for i in 0..n {
                let bit = (lfsr ^ (lfsr >> 2) ^ (lfsr >> 3) ^ (lfsr >> 5)) & 1;
                lfsr = (lfsr >> 1) | (bit << 15);
                noise_buf[i] = (i32::from(lfsr) - 32_768) >> 1;
            }
            self.lfsr = lfsr;

            let ml = &mut mix_l[..n];
            let mr = &mut mix_r[..n];
            ml.fill(0);
            mr.fill(0);

            for v in &mut self.voices {
                v.mix_block(ml, mr, &noise_buf[..n]);
            }

            if self.fade_gain < 256 {
                let fg = self.fade_gain;
                for i in 0..n {
                    ml[i] = (ml[i] * fg) >> 8;
                    mr[i] = (mr[i] * fg) >> 8;
                }
            }

            // Priority FM/Noise SFX slots (env computed once per block — 0 divisions per sample!)
            for sfx in &mut self.sfx {
                if !sfx.active {
                    continue;
                }
                let env = (sfx.volume * i32::from(sfx.life)) / i32::from(sfx.max_life.max(1));
                let mut ph = sfx.phase;
                let mut mph = sfx.mod_phase;
                let st = sfx.step;
                let mst = st.wrapping_mul(2);
                let fmi = sfx.fm_index;
                if sfx.noise {
                    for i in 0..n {
                        ph = ph.wrapping_add(st) & 0x00FF_FFFF;
                        mph = mph.wrapping_add(mst) & 0x00FF_FFFF;
                        let m = (sine_phase(mph) * fmi) << 4;
                        let tone = (sine_phase(ph.wrapping_add(m as u32)) * env) >> 14;
                        let sample = (tone >> 1) + ((noise_buf[i] * env) >> 15);
                        ml[i] += sample;
                        mr[i] += sample;
                    }
                } else {
                    for i in 0..n {
                        ph = ph.wrapping_add(st) & 0x00FF_FFFF;
                        mph = mph.wrapping_add(mst) & 0x00FF_FFFF;
                        let m = (sine_phase(mph) * fmi) << 4;
                        let sample = (sine_phase(ph.wrapping_add(m as u32)) * env) >> 14;
                        ml[i] += sample;
                        mr[i] += sample;
                    }
                }
                sfx.phase = ph;
                sfx.mod_phase = mph;
            }

            let out_slice = &mut out[frame_pos * 4..(frame_pos + n) * 4];
            for (i, frame) in out_slice.chunks_exact_mut(4).enumerate() {
                let l16 = Self::soft_clip(ml[i]).to_le_bytes();
                let r16 = Self::soft_clip(mr[i]).to_le_bytes();
                frame[0] = l16[0];
                frame[1] = l16[1];
                frame[2] = r16[0];
                frame[3] = r16[1];
            }
            frame_pos += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_lut_symmetry_and_range() {
        assert_eq!(SINE_LUT[0], 0);
        assert_eq!(SINE_LUT[64], 16384);
        assert_eq!(SINE_LUT[128], 0);
        assert_eq!(SINE_LUT[192], -16384);
    }

    #[test]
    fn all_17_presets_produce_audio() {
        for id in 0..PRESET_COUNT as u8 {
            let mut v = FmVoice::EMPTY;
            v.set_inst(id);
            v.vol = 120;
            v.trigger_note(36, false);
            let mut peak = 0i32;
            for tick in 0..10 {
                let _ = tick;
                v.tick_envelope();
                for s in 0..64 {
                    let n = if (s & 1) == 0 { 12000 } else { -12000 };
                    peak = peak.max(v.sample(n).abs());
                }
            }
            assert!(peak > 100, "preset {id} produced silence (peak={peak})");
        }
    }
}
