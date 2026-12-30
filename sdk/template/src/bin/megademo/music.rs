//! "SCANLINE DRIVE": original MEGADEMO music (LittleDOrS, Apache-2.0).
//!
//! A small chip-style synthesizer rendered inside the XAP: 16 kHz stereo,
//! signed 16-bit, 120 BPM, one 16th note = 125 ms = 2000 frames. The song has
//! one section per scene, and each section is exactly `DURATION_MS / 125`
//! 16ths long, so the music and the scene timeline share one grid. The voice
//! count follows the Audio capability hint: four voices (bass, lead, arpeggio,
//! drums) everywhere, plus harmony and echo when the platform offers six.
//! Melodies, patterns and sounds were written for this project.
use super::SCENES;

pub const RATE: u32 = 16_000;
pub const STEP_MS: u32 = 125;
const STEP_FRAMES: u16 = 2000;
const BLOCK: usize = 16;
pub const VOICES: usize = 6;
pub const SECTION_STEPS: [u16; SCENES] = [48, 56, 64, 64, 56, 56, 96, 80, 96];
pub const ENDED: u8 = 0xff;

/// Phase increments of MIDI notes 120..=131 at 16 kHz; lower octaves shift.
const INC: [u32; 12] = [
    2247346494, 2380980670, 2522561148, 2672560440, 2831479154, 2999847666, 3178227890, 3367215155,
    3567440188, 3779571220, 4004316221, 4242425254,
];
const KICK_INC: u32 = 40_265_318; // 150 Hz

/// Half-bar chords (four bars): Am Am F F C C G E. Roots are MIDI notes.
const ROOT: [u8; 8] = [57, 57, 53, 53, 48, 48, 55, 52];
const MINOR: u8 = 0b0000_0011;

/// Lead patterns, one nibble per 16th: 0..=5 chord tones over two octaves,
/// 6 passing second, 7 low fifth, 14 tie, 15 rest.
const MELODY: [[u8; 16]; 4] = [
    [3, 14, 14, 14, 2, 14, 14, 14, 1, 14, 14, 14, 2, 14, 14, 15],
    [3, 15, 4, 15, 5, 4, 3, 15, 2, 15, 3, 4, 3, 15, 2, 15],
    [0, 1, 2, 3, 2, 1, 2, 3, 4, 3, 2, 1, 2, 3, 4, 5],
    [5, 14, 4, 14, 3, 14, 6, 0, 1, 14, 2, 14, 3, 14, 14, 15],
];
/// Bass: hit mask and octave-up mask over 16 steps.
const BASS: [(u16, u16); 3] = [
    (0x0101, 0x0000),
    (0x5555, 0x0000),
    (0xffff, 0xaaaa),
];
/// Drums, two bits per step: 1 kick, 2 snare, 3 hat.
const DRUMS: [u32; 4] = [0, 0x0301_0301, 0x3211_3231, 0x7edd_fefd];
/// Per section: melody, bass, drums, arpeggio on.
const SECTION: [[u8; 4]; SCENES] = [
    [0, 0, 0, 1],
    [1, 1, 1, 0],
    [1, 2, 2, 1],
    [3, 1, 2, 0],
    [0, 0, 1, 1],
    [2, 2, 2, 0],
    [3, 2, 3, 1],
    [0, 1, 1, 0],
    [1, 2, 2, 1],
];
const PAN: [i32; VOICES] = [128, 96, 176, 128, 72, 196];

const OFF: u8 = 0;
const TRI: u8 = 1;
const PULSE: u8 = 2;
const SAW: u8 = 3;
const NOISE: u8 = 4;
const KICK: u8 = 5;

#[derive(Clone, Copy)]
struct Voice {
    mode: u8,
    decay: u8,
    duty: u32,
    inc: u32,
    phase: u32,
    vol: u16,
    floor: u16,
}

/// Every field is valid when zeroed (the demo state lives in .bss).
pub struct Synth {
    v: [Voice; VOICES],
    pub voices: u8,
    pub section: u8,
    step: u16,
    frame: u16,
    noise: u32,
    echo: [u8; 4],
}

fn note_inc(note: u8) -> u32 {
    INC[usize::from(note % 12)] >> (10 - note / 12).min(31)
}

fn tone(root: u8, minor: bool, n: u8) -> u8 {
    let third = if minor { 3 } else { 4 };
    root + match n {
        0 => 0,
        1 => third,
        2 => 7,
        3 => 12,
        4 => 12 + third,
        5 => 19,
        6 => 2,
        _ => 0,
    }
}

impl Synth {
    /// Start `section` at `ms` (rounded down to 1 ms) with all voices silent.
    pub fn seek(&mut self, section: usize, ms: u32) {
        for v in self.v.iter_mut() {
            v.vol = 0;
            v.mode = OFF;
        }
        self.section = section.min(SCENES - 1) as u8;
        let steps = u32::from(SECTION_STEPS[usize::from(self.section)]);
        let ms = ms.min(steps * STEP_MS - 1);
        self.step = (ms / STEP_MS) as u16;
        self.frame = ((ms % STEP_MS) * (RATE / 1000)) as u16;
        self.echo = [0; 4];
        self.noise |= 1;
    }

    fn hit(&mut self, i: usize, mode: u8, note: u8, peak: u16, decay: u8, floor: u16, duty: u32) {
        if i >= usize::from(self.voices) {
            return;
        }
        let v = &mut self.v[i];
        v.mode = mode;
        v.inc = if mode == KICK { KICK_INC } else { note_inc(note) };
        v.duty = duty;
        v.vol = peak;
        v.decay = decay;
        v.floor = floor;
    }

    fn gate_off(&mut self, i: usize) {
        self.v[i].floor = 0;
        self.v[i].decay = 3;
    }

    /// Advance the section at its end, then trigger the notes of this 16th.
    fn tick(&mut self, hold: bool, looping: bool) {
        let mut s = usize::from(self.section);
        if self.step >= SECTION_STEPS[s] {
            self.step = 0;
            if !hold {
                if s + 1 < SCENES {
                    s += 1;
                } else if looping {
                    s = 0;
                } else {
                    self.section = ENDED;
                    for i in 0..VOICES {
                        self.gate_off(i);
                    }
                    return;
                }
            }
            self.section = s as u8;
        }
        let [melody, bass, drums, arp] = SECTION[s];
        let step = usize::from(self.step);
        let k = step % 16;
        let chord = (step / 8) % 8;
        let (root, minor) = (ROOT[chord], MINOR >> chord & 1 != 0);
        let (hits, up) = BASS[usize::from(bass)];
        if hits >> k & 1 != 0 {
            let note = root - 12 + if up >> k & 1 != 0 { 12 } else { 0 };
            self.hit(0, TRI, note, 2400, if bass == 0 { 8 } else { 6 }, 0, 0);
        }
        let n = MELODY[usize::from(melody)][k];
        let mut lead = 0;
        match n {
            15 => self.gate_off(1),
            14 => {}
            _ => {
                lead = tone(root, minor, n) + 12;
                self.hit(1, PULSE, lead, 1800, 6, 700, 1 << 30);
                if n > 0 {
                    self.hit(4, SAW, tone(root, minor, n - 1) + 12, 700, 7, 300, 0);
                }
            }
        }
        if arp != 0 {
            self.hit(2, PULSE, tone(root, minor, [0, 1, 2, 1][k % 4]) + 24, 700, 5, 0, 1 << 29);
        }
        match DRUMS[usize::from(drums)] >> (2 * k) & 3 {
            1 => self.hit(3, KICK, 0, 3200, 5, 0, 0),
            2 => self.hit(3, NOISE, 0, 1800, 5, 0, 0),
            3 => self.hit(3, NOISE, 0, 600, 3, 0, 0),
            _ => {}
        }
        // Echo: the lead from three 16ths ago, on the other side.
        let slot = step % 4;
        let past = self.echo[(slot + 1) % 4];
        self.echo[slot] = lead;
        if past != 0 {
            self.hit(5, PULSE, past, 700, 6, 0, 1 << 31);
        }
    }

    /// Fill `out` (interleaved i16 LE stereo, a whole number of 16-frame
    /// blocks) and advance the song. After the last section: silence.
    pub fn render(&mut self, out: &mut [u8], hold: bool, looping: bool) {
        for block in out.chunks_exact_mut(BLOCK * 4) {
            if self.section != ENDED && self.frame == 0 {
                self.tick(hold, looping);
            }
            let mut master = 288;
            if usize::from(self.section) == SCENES - 1 {
                // Fade with the credits (last 1.5 s).
                let left = u32::from(SECTION_STEPS[SCENES - 1]).saturating_sub(u32::from(self.step)) as i32;
                master = master * left.min(12) / 12;
            }
            for v in self.v.iter_mut() {
                v.vol -= (v.vol - v.floor.min(v.vol)) >> v.decay;
                if v.mode == KICK {
                    v.inc -= v.inc >> 5;
                }
            }
            let mut noise = self.noise;
            for frame in block.chunks_exact_mut(4) {
                let (mut l, mut r) = (0i32, 0i32);
                for (i, v) in self.v.iter_mut().enumerate() {
                    if v.mode == OFF || v.vol == 0 {
                        continue;
                    }
                    v.phase = v.phase.wrapping_add(v.inc);
                    let p = (v.phase >> 16) as i32;
                    let wave = match v.mode {
                        TRI | KICK => {
                            if p < 32768 {
                                2 * p - 32768
                            } else {
                                98303 - 2 * p
                            }
                        }
                        PULSE => {
                            if v.phase < v.duty {
                                24000
                            } else {
                                -24000
                            }
                        }
                        SAW => p - 32768,
                        _ => {
                            noise ^= noise << 13;
                            noise ^= noise >> 17;
                            noise ^= noise << 5;
                            (noise >> 16) as i32 - 32768
                        }
                    };
                    let s = wave * i32::from(v.vol) >> 12;
                    l += s * (256 - PAN[i]) >> 8;
                    r += s * PAN[i] >> 8;
                }
                let l = (l * master >> 8).clamp(-32767, 32767) as i16;
                let r = (r * master >> 8).clamp(-32767, 32767) as i16;
                frame[..2].copy_from_slice(&l.to_le_bytes());
                frame[2..].copy_from_slice(&r.to_le_bytes());
            }
            self.noise = noise;
            if self.section != ENDED {
                self.frame += BLOCK as u16;
                if self.frame >= STEP_FRAMES {
                    self.frame = 0;
                    self.step += 1;
                }
            }
        }
    }
}
