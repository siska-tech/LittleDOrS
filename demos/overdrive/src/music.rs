//! Original 6-channel stereo tracker/synthesizer for Project OVERDRIVE.
//! Candidate for extraction as `LittleMOD`.
//!
//! Composition: "OVERDRIVE" — 128 BPM, D Minor / F Major, 16,000 Hz stereo 16-bit PCM.
//! Zero external samples, zero heap allocation, exact integer alignment with
//! the visual timeline (1,875 frames per 16th-note row).

use crate::math::sin256;
use crate::timeline::{SAMPLES_PER_ROW, SCENE_COUNT, SCENE_START_SAMPLES, SceneId, TOTAL_SAMPLES};

pub const CHANNELS: usize = 6;
const ECHO_LEN: usize = 512; // 32 ms stereo slapback/chorus delay (2 KiB RAM)

/// MIDI notes 120..=131 phase increments at 16,000 Hz (32-bit phase accumulator).
const NOTE_INC: [u32; 12] = [
    2247346494, 2380980670, 2522561148, 2672560440, 2831479154, 2999847666, 3178227890, 3367215155,
    3567440188, 3779571220, 4004316221, 4242425254,
];

#[inline]
fn midi_inc(note: u8) -> u32 {
    if note < 12 {
        return 0;
    }
    let octave = note / 12;
    let semi = (note % 12) as usize;
    let shift = 10u8.saturating_sub(octave).min(31);
    NOTE_INC[semi] >> shift
}

#[repr(u8)]
#[derive(Clone, Copy, Eq, PartialEq)]
enum Wave {
    Off = 0,
    Pulse = 1,
    Saw = 2,
    Tri = 3,
    Sine = 4,
    Noise = 5,
    Kick = 6,
}

#[derive(Clone, Copy)]
struct Voice {
    wave: Wave,
    phase: u32,
    inc: u32,
    target_inc: u32,
    portamento: u8,
    duty: u32,
    vol: u16,
    sustain: u16,
    decay: u8,
    vib_depth: u8,
    vib_phase: u8,
    arp_notes: [u8; 3],
    arp_idx: u8,
    arp_active: bool,
}

const VOICE_PAN: [i16; CHANNELS] = [0, -40, 56, -80, 0, 48];

impl Voice {
    const fn zeroed() -> Self {
        Self {
            wave: Wave::Off,
            phase: 0,
            inc: 0,
            target_inc: 0,
            portamento: 0,
            duty: 0,
            vol: 0,
            sustain: 0,
            decay: 0,
            vib_depth: 0,
            vib_phase: 0,
            arp_notes: [0; 3],
            arp_idx: 0,
            arp_active: false,
        }
    }
}

/// Real-time 6-channel tracker/synthesizer with stereo echo.
pub struct Synth {
    voices: [Voice; CHANNELS],
    pub sample_pos: u32,
    sub_row: u16,
    tick_div: u8,
    noise: u32,
    echo_l: [i16; ECHO_LEN],
    echo_r: [i16; ECHO_LEN],
    echo_pos: usize,
    pub kick_env: u8,
    pub snare_env: u8,
    pub lead_env: u8,
}

/// Chord progressions (4 bars = 4 chords, 1 bar per chord).
/// Each entry: (root MIDI note, is_minor).
/// Progression A (Heroic D minor): Dm - Bb - C - Am
const PROG_A: [(u8, bool); 4] = [(50, true), (46, false), (48, false), (45, true)];
/// Progression B (Driving): Dm - F - C - G
const PROG_B: [(u8, bool); 4] = [(50, true), (53, false), (48, false), (43, false)];
/// Progression C (Climax): Bb - C - Dm - Dm
const PROG_C: [(u8, bool); 4] = [(46, false), (48, false), (50, true), (50, true)];
/// Progression D (Outro warm): F - C - Dm - Bb
const PROG_D: [(u8, bool); 4] = [(53, false), (48, false), (50, true), (46, false)];

/// Scale degree offsets relative to chord root (0..5 chord tones, 6=2nd, 7=low5th, 14=tie, 15=rest).
fn chord_note(root: u8, minor: bool, deg: u8) -> u8 {
    let third = if minor { 3 } else { 4 };
    match deg {
        0 => root,
        1 => root + third,
        2 => root + 7,
        3 => root + 12,
        4 => root + 12 + third,
        5 => root + 19,
        6 => root + 2,
        7 => root.saturating_sub(5),
        8 => root + 14,
        _ => root,
    }
}

/// Lead melodies (16 steps = 1 bar). 14 = sustain/tie, 15 = rest.
const LEAD_PATTERNS: [[u8; 16]; 8] = [
    // 0: Awakening pulse motif
    [3, 14, 15, 3, 2, 14, 15, 1, 0, 14, 14, 14, 2, 14, 15, 15],
    // 1: Chromatic driving hook
    [3, 15, 4, 15, 5, 14, 4, 3, 2, 15, 3, 4, 3, 14, 2, 15],
    // 2: Dimension heroic theme
    [5, 14, 4, 3, 4, 14, 2, 15, 3, 14, 2, 1, 2, 3, 4, 15],
    // 3: Hyperspace rapid arpeggiated lead
    [0, 2, 3, 4, 5, 4, 3, 2, 3, 4, 5, 8, 5, 4, 3, 2],
    // 4: Boing playful staccato
    [3, 15, 15, 4, 15, 3, 15, 1, 2, 15, 3, 15, 0, 15, 2, 15],
    // 5: Terraform soaring melody
    [5, 14, 14, 4, 3, 14, 14, 14, 4, 14, 5, 14, 8, 14, 5, 14],
    // 6: Overdrive climax anthem
    [5, 5, 4, 3, 5, 14, 8, 14, 5, 4, 3, 4, 5, 8, 5, 4],
    // 7: Greetings gentle resolution
    [3, 14, 14, 14, 2, 14, 14, 14, 1, 14, 14, 14, 0, 14, 14, 15],
];

/// Bass patterns (16 steps): 0=rest, 1=root, 2=octave up, 3=fifth, 4=seventh/passing.
const BASS_PATTERNS: [[u8; 16]; 6] = [
    [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], // 0: Sparse pulse
    [1, 0, 2, 0, 1, 0, 2, 0, 1, 0, 2, 0, 1, 0, 3, 0], // 1: Classic octave
    [1, 1, 2, 1, 1, 2, 1, 3, 1, 1, 2, 1, 3, 2, 1, 3], // 2: Driving 16ths
    [1, 0, 0, 2, 0, 1, 2, 0, 1, 0, 3, 0, 2, 0, 1, 0], // 3: Funky syncopated (Boing)
    [1, 0, 1, 0, 2, 0, 1, 0, 1, 0, 1, 0, 3, 0, 2, 0], // 4: Cinematic pulse
    [1, 2, 1, 2, 3, 2, 1, 2, 1, 2, 3, 2, 4, 3, 2, 1], // 5: Overdrive acid bass
];

/// Drum patterns (16 steps): bit0=kick, bit1=snare, bit2=closed hat, bit3=open hat.
const DRUM_PATTERNS: [[u8; 16]; 6] = [
    [1, 0, 4, 0, 0, 0, 4, 0, 1, 0, 4, 0, 0, 0, 4, 4], // 0: Intro build
    [1, 0, 4, 0, 3, 0, 4, 0, 1, 0, 4, 0, 3, 0, 8, 4], // 1: Four-on-floor
    [1, 4, 4, 1, 2, 4, 4, 4, 1, 4, 1, 4, 2, 4, 8, 2], // 2: Driving break
    [1, 0, 4, 1, 2, 0, 4, 0, 0, 1, 4, 0, 2, 0, 8, 4], // 3: Funky Boing groove
    [1, 4, 4, 4, 3, 4, 4, 4, 1, 4, 4, 4, 3, 4, 2, 2], // 4: Overdrive double-time
    [1, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 4, 0], // 5: Outro gentle
];

impl Synth {
    pub const fn new() -> Self {
        Self {
            voices: [Voice::zeroed(); CHANNELS],
            sample_pos: 0,
            sub_row: 0,
            tick_div: 0,
            noise: 0,
            echo_l: [0; ECHO_LEN],
            echo_r: [0; ECHO_LEN],
            echo_pos: 0,
            kick_env: 0,
            snare_env: 0,
            lead_env: 0,
        }
    }

    pub fn seek_sample(&mut self, sample: u32) {
        let s = sample % TOTAL_SAMPLES;
        for v in &mut self.voices {
            v.wave = Wave::Off;
            v.vol = 0;
            v.arp_active = false;
        }
        self.echo_l.fill(0);
        self.echo_r.fill(0);
        self.echo_pos = 0;
        self.sample_pos = s;
        self.sub_row = (s % SAMPLES_PER_ROW) as u16;
        self.tick_div = 0;
        self.kick_env = 0;
        self.snare_env = 0;
        self.lead_env = 0;
        // Trigger current row immediately if seeking onto a boundary
        if self.sub_row == 0 {
            self.trigger_row(s / SAMPLES_PER_ROW);
        }
    }

    fn trigger_row(&mut self, global_row: u32) {
        let sample = global_row * SAMPLES_PER_ROW;
        let mut s_idx = 0usize;
        while s_idx + 1 < SCENE_COUNT && sample >= SCENE_START_SAMPLES[s_idx + 1] {
            s_idx += 1;
        }
        let scene = SceneId::from_index(s_idx);
        let local_sample = sample - SCENE_START_SAMPLES[s_idx];
        let local_row = local_sample / SAMPLES_PER_ROW;
        let local_bar = (local_row / 16) as usize;
        let step = (local_row % 16) as usize;
        let pat_idx = local_bar / 4; // 0..3

        let prog = match scene {
            SceneId::Awakening | SceneId::Dimension => &PROG_A,
            SceneId::Chromatic | SceneId::Hyperspace | SceneId::Boing => &PROG_B,
            SceneId::Terraform | SceneId::Overdrive => &PROG_C,
            SceneId::Greetings => &PROG_D,
        };
        let (root, minor) = prog[local_bar % 4];

        let (lead_pat, bass_pat, drum_pat, use_arp, use_pad) = match scene {
            SceneId::Awakening => (0, if pat_idx == 0 { 0 } else { 1 }, 0, pat_idx >= 1, true),
            SceneId::Chromatic => (1, 2, 1, true, pat_idx >= 1),
            SceneId::Dimension => (2, 1, 2, pat_idx >= 2, true),
            SceneId::Hyperspace => (3, 2, 2, true, false),
            SceneId::Boing => (4, 3, 3, pat_idx >= 1, false),
            SceneId::Terraform => (5, 4, 1, pat_idx >= 2, true),
            SceneId::Overdrive => (6, 5, 4, true, true),
            SceneId::Greetings => (7, 0, 5, pat_idx < 3, true),
        };

        // Ch 0: Bass
        let b_step = BASS_PATTERNS[bass_pat][step];
        if b_step != 0 {
            let b_note = match b_step {
                1 => root.saturating_sub(12),
                2 => root,
                3 => root.saturating_sub(5),
                _ => root.saturating_sub(2),
            };
            let v = &mut self.voices[0];
            v.wave = if matches!(scene, SceneId::Overdrive | SceneId::Hyperspace) {
                Wave::Saw
            } else {
                Wave::Pulse
            };
            v.duty = 0x5000_0000;
            v.inc = midi_inc(b_note);
            v.target_inc = v.inc;
            v.vol = 12_000;
            v.sustain = 1_500;
            v.decay = 7;
            v.vib_depth = 0;
        }

        // Ch 1: Lead (with subtle portamento & vibrato)
        let l_step = LEAD_PATTERNS[lead_pat][step];
        if l_step < 14 {
            let note = chord_note(root + 12, minor, l_step);
            let v = &mut self.voices[1];
            v.wave = match scene {
                SceneId::Terraform | SceneId::Greetings => Wave::Tri,
                SceneId::Overdrive | SceneId::Hyperspace => Wave::Saw,
                _ => Wave::Pulse,
            };
            v.duty = 0x4000_0000;
            let new_inc = midi_inc(note);
            if v.inc == 0 || matches!(scene, SceneId::Boing | SceneId::Hyperspace) {
                v.inc = new_inc;
            }
            v.target_inc = new_inc;
            v.portamento = if matches!(scene, SceneId::Terraform) { 3 } else { 6 };
            v.vol = 10_500;
            v.sustain = 4_000;
            v.decay = 5;
            v.vib_depth = if matches!(scene, SceneId::Terraform | SceneId::Dimension) {
                4
            } else {
                2
            };
            self.lead_env = 255;
        } else if l_step == 15 {
            self.voices[1].sustain = 0;
            self.voices[1].decay = 12;
        }

        // Ch 2: Pad / Harmony (triggered on beat 0 & beat 2 of each bar)
        if use_pad && (step == 0 || step == 8) {
            let note = chord_note(root + 12, minor, if step == 0 { 1 } else { 2 });
            let v = &mut self.voices[2];
            v.wave = if matches!(scene, SceneId::Awakening | SceneId::Greetings) {
                Wave::Sine
            } else {
                Wave::Tri
            };
            v.inc = midi_inc(note);
            v.target_inc = v.inc;
            v.vol = 6_800;
            v.sustain = 3_600;
            v.decay = 2;
            v.vib_depth = 1;
        } else if !use_pad {
            self.voices[2].sustain = 0;
            self.voices[2].decay = 8;
        }

        // Ch 3: Fast Amiga 3-note Arpeggio
        if use_arp && (step % 2 == 0) {
            let v = &mut self.voices[3];
            v.wave = Wave::Pulse;
            v.duty = 0x3000_0000;
            v.arp_notes = [
                chord_note(root + 12, minor, 0),
                chord_note(root + 12, minor, 1),
                chord_note(root + 12, minor, 2),
            ];
            v.arp_active = true;
            v.inc = midi_inc(v.arp_notes[0]);
            v.target_inc = v.inc;
            v.vol = 5_800;
            v.sustain = 2_200;
            v.decay = 6;
        } else if !use_arp {
            self.voices[3].arp_active = false;
            self.voices[3].sustain = 0;
            self.voices[3].decay = 10;
        }

        // Ch 4 & Ch 5: Drums (with final-bar snare fill before scene transitions!)
        let is_fill = (local_bar % 4 == 3) && step >= 12 && scene != SceneId::Greetings;
        let d_mask = if is_fill {
            if step % 2 == 0 { 0b0011 } else { 0b0110 }
        } else {
            DRUM_PATTERNS[drum_pat][step]
        };

        if d_mask & 1 != 0 {
            // Punchy pitch-swept kick
            let v = &mut self.voices[4];
            v.wave = Wave::Kick;
            v.phase = 0;
            v.inc = 48_000_000; // ~180 Hz start sweep
            v.target_inc = 13_000_000; // ~48 Hz body
            v.vol = 15_500;
            v.sustain = 0;
            v.decay = 9;
            self.kick_env = 255;
        }
        if d_mask & 2 != 0 {
            // Crisp noise snare
            let v = &mut self.voices[5];
            v.wave = Wave::Noise;
            v.vol = 11_000;
            v.sustain = 0;
            v.decay = 11;
            self.snare_env = 255;
        } else if d_mask & 8 != 0 {
            // Open hi-hat
            let v = &mut self.voices[5];
            v.wave = Wave::Noise;
            v.vol = 5_200;
            v.sustain = 0;
            v.decay = 7;
        } else if d_mask & 4 != 0 {
            // Closed hi-hat
            let v = &mut self.voices[5];
            v.wave = Wave::Noise;
            v.vol = 4_200;
            v.sustain = 0;
            v.decay = 20;
        }
    }

    fn control_tick(&mut self) {
        // Called every 64 audio samples (~250 Hz control rate)
        self.kick_env = self.kick_env.saturating_sub(14);
        self.snare_env = self.snare_env.saturating_sub(16);
        self.lead_env = self.lead_env.saturating_sub(8);
        self.tick_div = self.tick_div.wrapping_add(1);

        for v in &mut self.voices {
            if v.vol > v.sustain {
                let drop = ((v.vol - v.sustain) as u32 * v.decay as u32) >> 7;
                v.vol = v.vol.saturating_sub(drop.max(1) as u16);
            }
            if v.wave == Wave::Kick {
                // Fast exponential pitch drop
                if v.inc > v.target_inc {
                    v.inc -= (v.inc - v.target_inc) >> 2;
                }
            } else if v.arp_active && self.tick_div % 5 == 0 {
                v.arp_idx = (v.arp_idx + 1) % 3;
                v.inc = midi_inc(v.arp_notes[v.arp_idx as usize]);
                v.target_inc = v.inc;
            } else if v.portamento > 0 && v.inc != v.target_inc {
                let diff = v.target_inc as i64 - v.inc as i64;
                v.inc = (v.inc as i64 + (diff >> 2)) as u32;
            }
            v.vib_phase = v.vib_phase.wrapping_add(5);
        }
    }

    /// Render interleaved stereo signed 16-bit little-endian PCM bytes (`out.len()` must be a multiple of 4).
    pub fn render_pcm_bytes(&mut self, out: &mut [u8]) {
        for frame in out.chunks_exact_mut(4) {
            if self.sub_row == 0 {
                let row = self.sample_pos / SAMPLES_PER_ROW;
                self.trigger_row(row);
            }
            if (self.sub_row & 63) == 0 {
                self.control_tick();
            }

            let mut acc_l: i32 = 0;
            let mut acc_r: i32 = 0;

            // Update LFSR noise once per sample
            if self.noise == 0 {
                self.noise = 0xACE1_1337;
            }
            let bit = ((self.noise >> 0) ^ (self.noise >> 2) ^ (self.noise >> 3) ^ (self.noise >> 5)) & 1;
            self.noise = (self.noise >> 1) | (bit << 31);
            let noise_val = if self.noise & 1 != 0 { 16384i32 } else { -16384i32 };

            for (ch_idx, v) in self.voices.iter_mut().enumerate() {
                if v.vol == 0 || v.wave == Wave::Off {
                    continue;
                }
                let eff_inc = if v.vib_depth > 0 {
                    let mod_v = (sin256(v.vib_phase) * v.vib_depth as i32) >> 14;
                    v.inc.wrapping_add((mod_v * (v.inc >> 10) as i32) as u32)
                } else {
                    v.inc
                };
                v.phase = v.phase.wrapping_add(eff_inc);
                let s: i32 = match v.wave {
                    Wave::Off => 0,
                    Wave::Pulse => {
                        if v.phase < v.duty {
                            16384
                        } else {
                            -16384
                        }
                    }
                    Wave::Saw => ((v.phase >> 17) as i32) - 16384,
                    Wave::Tri => {
                        let p = (v.phase >> 17) as i32; // 0..32767
                        if p < 16384 {
                            (p * 2) - 16384
                        } else {
                            49152 - (p * 2)
                        }
                    }
                    Wave::Sine | Wave::Kick => sin256((v.phase >> 24) as u8),
                    Wave::Noise => noise_val,
                };
                let amp = (s * v.vol as i32) >> 15;
                let pan = VOICE_PAN[ch_idx] as i32;
                let gain_l = 128 - pan;
                let gain_r = 128 + pan;
                acc_l += (amp * gain_l) >> 7;
                acc_r += (amp * gain_r) >> 7;
            }

            // Lightweight stereo cross-echo (25% wet)
            let dl = self.echo_l[self.echo_pos] as i32;
            let dr = self.echo_r[self.echo_pos] as i32;
            let out_l = (acc_l + (dr >> 2)).clamp(-32767, 32767) as i16;
            let out_r = (acc_r + (dl >> 2)).clamp(-32767, 32767) as i16;
            self.echo_l[self.echo_pos] = ((acc_l + (dl >> 1)) >> 1).clamp(-32767, 32767) as i16;
            self.echo_r[self.echo_pos] = ((acc_r + (dr >> 1)) >> 1).clamp(-32767, 32767) as i16;
            self.echo_pos = (self.echo_pos + 1) & (ECHO_LEN - 1);

            let lb = out_l.to_le_bytes();
            let rb = out_r.to_le_bytes();
            frame[0] = lb[0];
            frame[1] = lb[1];
            frame[2] = rb[0];
            frame[3] = rb[1];

            self.sub_row += 1;
            if self.sub_row >= SAMPLES_PER_ROW as u16 {
                self.sub_row = 0;
            }
            self.sample_pos += 1;
            if self.sample_pos >= TOTAL_SAMPLES {
                self.sample_pos = 0;
            }
        }
    }
}
