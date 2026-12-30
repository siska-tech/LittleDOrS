//! Bounded 16 kHz mono mixer. Asset bytes may live in immutable mapped storage.

pub const RATE: u32 = 16_000;
pub const BANK_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const SHOT: u32 = 1 << 0;
pub const MISSILE: u32 = 1 << 1;
pub const EXPLOSION: u32 = 1 << 2;
pub const SPLASH: u32 = 1 << 3;
pub const HIT: u32 = 1 << 4;
pub const PICKUP: u32 = 1 << 5;
pub const ALARM: u32 = 1 << 6;
pub const BOSS_DOWN: u32 = 1 << 7;
pub const UI: u32 = 1 << 8;
pub const LAUNCH: u32 = 1 << 9;
pub const FLEET: u32 = 1 << 10;
pub const TARGETS: u32 = 1 << 11;
pub const UPGRADED: u32 = 1 << 12;
pub const MASSIVE: u32 = 1 << 13;
pub const HOSTILE: u32 = 1 << 14;
pub const CRITICAL: u32 = 1 << 15;
pub const ASSAULT: u32 = 1 << 16;
pub const DESTROYED: u32 = 1 << 17;
pub const ACCOMPLISHED: u32 = 1 << 18;

const MUSIC: usize = 6;
const RADIO: usize = 10;
const CLIPS: usize = MUSIC + RADIO;
pub const DIRECTORY_BYTES: usize = 8 + CLIPS * 8;
const BLOCK_SAMPLES: usize = 256;
const BLOCK_BYTES: usize = 132;

const STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const INDEX_DELTA: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

pub const STREAM_BYTES: usize = 3 * BLOCK_BYTES;

#[derive(Clone, Copy)]
struct Clip {
    offset: usize,
    samples: usize,
}

impl Clip {
    const EMPTY: Self = Self {
        offset: 0,
        samples: 0,
    };

    fn bytes(self) -> usize {
        self.samples.div_ceil(BLOCK_SAMPLES) * BLOCK_BYTES
    }
}

struct Bank {
    clips: [Clip; CLIPS],
    mapped: &'static [u8],
}

impl Bank {
    const EMPTY: Self = Self {
        clips: [Clip::EMPTY; CLIPS],
        mapped: &[],
    };

    fn parse(directory: &[u8], total: usize) -> Option<Self> {
        if !(DIRECTORY_BYTES..=BANK_MAX_BYTES).contains(&total)
            || directory.get(..8)? != b"LVA1\x10\0\x80\x3e"
        {
            return None;
        }
        let mut bank = Self::EMPTY;
        let mut end = DIRECTORY_BYTES;
        for (slot, entry) in bank
            .clips
            .iter_mut()
            .zip(directory[8..DIRECTORY_BYTES].chunks_exact(8))
        {
            let offset = u32::from_le_bytes(entry[..4].try_into().ok()?) as usize;
            let samples = u32::from_le_bytes(entry[4..].try_into().ok()?) as usize;
            if samples == 0 {
                if offset != 0 {
                    return None;
                }
                continue;
            }
            if offset != end {
                return None;
            }
            let clip = Clip { offset, samples };
            end = offset.checked_add(clip.bytes())?;
            if end > total {
                return None;
            }
            *slot = clip;
        }
        (end == total).then_some(bank)
    }
}

struct Window {
    data: [u8; STREAM_BYTES],
    offset: usize,
    length: usize,
}

impl Window {
    const EMPTY: Self = Self {
        data: [0; STREAM_BYTES],
        offset: 0,
        length: 0,
    };

    fn block(&self, offset: usize) -> Option<&[u8]> {
        let at = offset.checked_sub(self.offset)?;
        self.data[..self.length].get(at..at + BLOCK_BYTES)
    }
}

struct Stream {
    windows: [Window; 2],
}

impl Stream {
    const EMPTY: Self = Self {
        windows: [Window::EMPTY, Window::EMPTY],
    };

    fn clear(&mut self) {
        for window in &mut self.windows {
            window.length = 0;
        }
    }

    fn block<'a>(&'a self, offset: usize, mapped: &'a [u8]) -> Option<&'a [u8]> {
        mapped
            .get(offset..offset + BLOCK_BYTES)
            .or_else(|| self.windows.iter().find_map(|window| window.block(offset)))
    }

    fn request(&self, cursor: &Cursor, looping: bool) -> Option<(u32, usize)> {
        let current = cursor.current_window(looping)?;
        let end = cursor.clip.offset + cursor.clip.bytes();
        let fetch = if self.block(current, &[]).is_none() {
            current
        } else {
            let mut next = current + STREAM_BYTES;
            if next >= end {
                if !looping {
                    return None;
                }
                next = cursor.clip.offset;
            }
            if self.block(next, &[]).is_some() {
                return None;
            }
            next
        };
        Some((fetch as u32, (end - fetch).min(STREAM_BYTES)))
    }

    fn supply(&mut self, cursor: &Cursor, looping: bool, offset: u32, data: &[u8]) -> bool {
        if self.request(cursor, looping) != Some((offset, data.len())) || !valid_blocks(data) {
            return false;
        }
        let current = cursor.current_window(looping).unwrap();
        let index = usize::from(self.windows[0].block(current).is_some());
        let window = &mut self.windows[index];
        window.data[..data.len()].copy_from_slice(data);
        window.offset = offset as usize;
        window.length = data.len();
        true
    }
}

fn valid_blocks(bytes: &[u8]) -> bool {
    bytes
        .chunks_exact(BLOCK_BYTES)
        .all(|block| block[2] <= 88 && block[3] == 0)
}

struct Cursor {
    clip: Clip,
    sample: usize,
    predictor: i32,
    index: usize,
    block: [u8; BLOCK_BYTES],
}

impl Cursor {
    const fn new(clip: Clip) -> Self {
        Self {
            clip,
            sample: 0,
            predictor: 0,
            index: 0,
            block: [0; BLOCK_BYTES],
        }
    }

    fn current_window(&self, looping: bool) -> Option<usize> {
        if self.clip.samples == 0 {
            return None;
        }
        let position = if self.sample == self.clip.samples {
            if !looping {
                return None;
            }
            0
        } else {
            self.sample
        };
        Some(self.clip.offset + position / (3 * BLOCK_SAMPLES) * STREAM_BYTES)
    }

    fn next(&mut self, looping: bool, mapped: &[u8], stream: &Stream) -> i32 {
        if !self.active() {
            if !looping || self.clip.samples == 0 {
                return 0;
            }
            self.sample = 0;
        }

        let within = self.sample % BLOCK_SAMPLES;
        if within == 0 {
            let offset = self.clip.offset + self.sample / BLOCK_SAMPLES * BLOCK_BYTES;
            let Some(block) = stream.block(offset, mapped) else {
                return 0;
            };
            self.block.copy_from_slice(block);
            self.sample += 1;
            self.predictor = i32::from(i16::from_le_bytes([block[0], block[1]]));
            self.index = usize::from(block[2]);
            return self.predictor;
        }
        self.sample += 1;

        let nibble = within - 1;
        let byte = self.block[4 + nibble / 2];
        let code = usize::from((byte >> ((nibble & 1) * 4)) & 15);
        let step = STEP[self.index];
        let mut delta = step >> 3;
        if code & 1 != 0 {
            delta += step >> 2;
        }
        if code & 2 != 0 {
            delta += step >> 1;
        }
        if code & 4 != 0 {
            delta += step;
        }
        if code & 8 != 0 {
            delta = -delta;
        }
        self.predictor = (self.predictor + delta).clamp(-32_768, 32_767);
        self.index = (self.index as i32 + INDEX_DELTA[code & 7]).clamp(0, 88) as usize;
        self.predictor
    }

    fn active(&self) -> bool {
        self.sample < self.clip.samples
    }
}
#[derive(Clone, Copy)]
struct EffectSpec {
    samples: u16,
    frequency: u16,
    slide: i16,
    amplitude: i16,
    noise: i16,
}

const EFFECTS: [EffectSpec; 9] = [
    EffectSpec {
        samples: 864,
        frequency: 1240,
        slide: -42,
        amplitude: 3700,
        noise: 18,
    },
    EffectSpec {
        samples: 3400,
        frequency: 175,
        slide: 6,
        amplitude: 5100,
        noise: 112,
    },
    EffectSpec {
        samples: 4800,
        frequency: 92,
        slide: -5,
        amplitude: 7000,
        noise: 184,
    },
    EffectSpec {
        samples: 3000,
        frequency: 275,
        slide: -8,
        amplitude: 5400,
        noise: 228,
    },
    EffectSpec {
        samples: 1920,
        frequency: 240,
        slide: -13,
        amplitude: 6100,
        noise: 148,
    },
    EffectSpec {
        samples: 2400,
        frequency: 520,
        slide: 17,
        amplitude: 4000,
        noise: 0,
    },
    EffectSpec {
        samples: 8192,
        frequency: 760,
        slide: -4,
        amplitude: 4400,
        noise: 0,
    },
    EffectSpec {
        samples: 13_800,
        frequency: 118,
        slide: -6,
        amplitude: 7500,
        noise: 180,
    },
    EffectSpec {
        samples: 600,
        frequency: 720,
        slide: 8,
        amplitude: 2700,
        noise: 0,
    },
];

#[derive(Clone, Copy)]
struct Effect {
    id: u8,
    elapsed: u16,
    remaining: u16,
    phase: u32,
    phase_step: i32,
    noise_state: u32,
    filtered_noise: i32,
}

impl Effect {
    const SILENT: Self = Self {
        id: 0,
        elapsed: 0,
        remaining: 0,
        phase: 0,
        phase_step: 0,
        noise_state: 1,
        filtered_noise: 0,
    };

    fn new(id: usize) -> Self {
        let spec = EFFECTS[id];
        Self {
            id: id as u8,
            remaining: spec.samples,
            phase_step: i32::from(spec.frequency) * 1049,
            noise_state: 0x1e53_7ab9 ^ (id as u32 * 313),
            ..Self::SILENT
        }
    }

    fn next(&mut self) -> i32 {
        if self.remaining == 0 {
            return 0;
        }
        let spec = EFFECTS[usize::from(self.id)];
        self.remaining -= 1;
        self.elapsed += 1;
        self.phase = self.phase.wrapping_add(self.phase_step as u32);
        self.phase_step = (self.phase_step + i32::from(spec.slide)).max(38_000);
        let ramp = ((self.phase >> 15) & 511) as i32;
        let tone = 255 - (ramp - 255).abs() * 2;
        let mut sample = tone;

        if spec.noise > 0 {
            self.noise_state ^= self.noise_state << 13;
            self.noise_state ^= self.noise_state >> 17;
            self.noise_state ^= self.noise_state << 5;
            let raw = (self.noise_state >> 24) as i32 * 2 - 255;
            self.filtered_noise += (raw - self.filtered_noise) >> 1;
            sample += ((self.filtered_noise - tone) * i32::from(spec.noise)) >> 8;
        }
        if self.id == 6 && self.elapsed & 2048 != 0 {
            return 0;
        }
        let envelope = i32::from(self.remaining.min(self.elapsed.saturating_mul(64)));
        (sample * i32::from(spec.amplitude) >> 8) * envelope / i32::from(spec.samples)
    }
}

/// Owns no storage handles. Call clear_bank before releasing its backing lease.
pub struct Mixer {
    bank: Bank,
    scene: u8,
    music: Cursor,
    radio: Cursor,
    music_stream: Stream,
    radio_stream: Stream,
    pending_radio: u16,
    effects: [Effect; 4],
    duck: i32,
}

impl Mixer {
    pub const fn new() -> Self {
        Self {
            bank: Bank::EMPTY,
            scene: 0,
            music: Cursor::new(Clip::EMPTY),
            radio: Cursor::new(Clip::EMPTY),
            music_stream: Stream::EMPTY,
            radio_stream: Stream::EMPTY,
            pending_radio: 0,
            effects: [Effect::SILENT; 4],
            duck: 256,
        }
    }

    pub fn set_bank(&mut self, bytes: &'static [u8]) -> bool {
        let Some(directory) = bytes.get(..DIRECTORY_BYTES) else {
            return false;
        };
        let Some(mut bank) = Bank::parse(directory, bytes.len()) else {
            return false;
        };
        if !valid_blocks(&bytes[DIRECTORY_BYTES..]) {
            return false;
        }
        bank.mapped = bytes;
        self.install(bank);
        true
    }

    pub fn set_directory(&mut self, directory: &[u8; DIRECTORY_BYTES], total_bytes: usize) -> bool {
        let Some(bank) = Bank::parse(directory, total_bytes) else {
            return false;
        };
        self.install(bank);
        true
    }

    fn install(&mut self, bank: Bank) {
        self.clear_bank();
        self.bank = bank;
        self.music = Cursor::new(self.bank.clips[usize::from(self.scene)]);
    }

    pub fn clear_bank(&mut self) {
        self.bank = Bank::EMPTY;
        self.music = Cursor::new(Clip::EMPTY);
        self.radio = Cursor::new(Clip::EMPTY);
        self.music_stream.clear();
        self.radio_stream.clear();
        self.pending_radio = 0;
    }

    /// A requested range is absolute within the bank. Supply it before
    /// advancing the decoder so that seek/read and PCM scheduling stay separate.
    pub fn request(&mut self, channel: usize) -> Option<(u32, usize)> {
        if !self.bank.mapped.is_empty() {
            return None;
        }
        match channel {
            0 => self.music_stream.request(&self.music, true),
            1 => {
                self.start_radio();
                self.radio_stream.request(&self.radio, false)
            }
            _ => None,
        }
    }

    /// Rejects short reads, an obsolete range or a malformed ADPCM header.
    pub fn supply(&mut self, channel: usize, offset: u32, bytes: &[u8]) -> bool {
        if !self.bank.mapped.is_empty() {
            return false;
        }
        match channel {
            0 => self.music_stream.supply(&self.music, true, offset, bytes),
            1 => self.radio_stream.supply(&self.radio, false, offset, bytes),
            _ => false,
        }
    }
    pub fn scene(&mut self, scene: u8) {
        if usize::from(scene) < MUSIC && scene != self.scene {
            self.scene = scene;
            self.music_stream.clear();
            self.music = Cursor::new(self.bank.clips[usize::from(scene)]);
        }
    }

    pub fn cue(&mut self, bits: u32) {
        for (id, _) in EFFECTS.iter().enumerate() {
            if bits & (1 << id) == 0 {
                continue;
            }
            if let Some(slot) = self
                .effects
                .iter_mut()
                .find(|v| v.remaining == 0 || usize::from(v.id) == id)
            {
                *slot = Effect::new(id);
            } else if id != 0 {
                let slot = self.effects.iter_mut().min_by_key(|v| v.remaining).unwrap();
                *slot = Effect::new(id);
            }
        }

        let radiomask = (bits >> EFFECTS.len()) as u16 & ((1 << RADIO) - 1);
        self.pending_radio |= radiomask;
    }

    fn start_radio(&mut self) {
        while !self.radio.active() && self.pending_radio != 0 {
            let id = self.pending_radio.trailing_zeros() as usize;
            self.pending_radio &= !(1 << id);
            self.radio = Cursor::new(self.bank.clips[MUSIC + id]);
            self.radio_stream.clear();
        }
    }

    pub fn render(&mut self, out: &mut [i16]) {
        for output in out {
            self.start_radio();
            let spoken = self.radio.active();
            let target = if spoken { 136 } else { 256 };
            match self.duck.cmp(&target) {
                core::cmp::Ordering::Less => self.duck += 1,
                core::cmp::Ordering::Greater => self.duck -= 1,
                core::cmp::Ordering::Equal => {}
            }
            let mut mixed =
                self.music.next(true, self.bank.mapped, &self.music_stream) * self.duck >> 9;
            mixed += self.radio.next(false, self.bank.mapped, &self.radio_stream) * 3 >> 2;
            for effect in &mut self.effects {
                mixed += effect.next();
            }
            *output = mixed.clamp(-32_768, 32_767) as i16;
        }
    }
}

impl Default for Mixer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_sample_limit_and_loop() {
        let mut pack = [0; DIRECTORY_BYTES + BLOCK_BYTES];
        pack[..8].copy_from_slice(b"LVA1\x10\0\x80\x3e");
        pack[8..12].copy_from_slice(&(DIRECTORY_BYTES as u32).to_le_bytes());
        pack[12..16].copy_from_slice(&3u32.to_le_bytes());
        pack[DIRECTORY_BYTES..DIRECTORY_BYTES + 2].copy_from_slice(&1200i16.to_le_bytes());
        pack[DIRECTORY_BYTES + 4] = 0x97;
        let bank = Bank::parse(&pack[..DIRECTORY_BYTES], pack.len()).unwrap();
        let mut cursor = Cursor::new(bank.clips[0]);
        assert_eq!(cursor.next(true, &pack, &Stream::EMPTY), 1200);
        assert_eq!(cursor.next(true, &pack, &Stream::EMPTY), 1211);
        assert_eq!(cursor.next(true, &pack, &Stream::EMPTY), 1205);
        assert_eq!(cursor.next(true, &pack, &Stream::EMPTY), 1200);
    }

    #[test]
    fn bounded_stream_matches_mapped_across_windows_and_loops() {
        let mut pack = [0; DIRECTORY_BYTES + BLOCK_BYTES * 8];
        pack[..8].copy_from_slice(b"LVA1\x10\0\x80\x3e");
        pack[8..12].copy_from_slice(&(DIRECTORY_BYTES as u32).to_le_bytes());
        pack[12..16].copy_from_slice(&(BLOCK_SAMPLES as u32 * 8 - 7).to_le_bytes());
        let directory = pack[..DIRECTORY_BYTES].try_into().unwrap();
        for (i, block) in pack[DIRECTORY_BYTES..]
            .chunks_exact_mut(BLOCK_BYTES)
            .enumerate()
        {
            block[..2].copy_from_slice(&(200 + 400 * i as i16).to_le_bytes());
            block[2] = 30;
            block[4..].fill(0x4a);
        }

        let mut streamed = Mixer::new();
        let mut mapped = Mixer::new();
        assert!(streamed.set_directory(&directory, pack.len()));
        assert!(mapped.set_bank(std::boxed::Box::leak(std::boxed::Box::new(pack))));
        assert!(!streamed.supply(0, DIRECTORY_BYTES as u32, &[0; 1]));

        let mut expected = [0; 128];
        let mut actual = [0; 128];
        for _ in 0..48 {
            if let Some((offset, length)) = streamed.request(0) {
                let at = offset as usize;
                assert!(streamed.supply(0, offset, &pack[at..at + length]));
            }
            assert_eq!(streamed.request(1), None);
            streamed.render(&mut actual);
            mapped.render(&mut expected);
            assert_eq!(actual, expected);
        }
        streamed.clear_bank();
        assert_eq!(streamed.request(0), None);
    }

    #[test]
    fn effects_work_without_media_and_decay() {
        let mut mixer = Mixer::new();
        let mut output = [0; 128];
        assert!(!mixer.set_bank(b"invalid"));
        mixer.cue(SHOT | SPLASH | UI | MASSIVE);
        mixer.render(&mut output);
        assert!(output.iter().any(|&sample| sample != 0));
        for _ in 0..32 {
            mixer.render(&mut output);
        }
        assert!(output.iter().all(|&sample| sample == 0));
        assert!(core::mem::size_of::<Mixer>() < 2560);
    }

    #[test]
    fn distribution_bank_has_all_non_silent_tracks() {
        const DATA: &[u8] = include_bytes!("../assets/audio/LVAUDIO.PAK");
        let bank = Bank::parse(&DATA[..DIRECTORY_BYTES], DATA.len()).unwrap();
        assert!(valid_blocks(&DATA[DIRECTORY_BYTES..]));
        for (id, clip) in bank.clips.into_iter().enumerate() {
            let mut cursor = Cursor::new(clip);
            assert!((RATE as usize / 2..=RATE as usize * 30).contains(&clip.samples));
            let first = cursor.next(false, DATA, &Stream::EMPTY);
            let mut peak = first.abs();
            let mut last = first;
            let mut square_sum = i64::from(first).pow(2);
            while cursor.active() {
                last = cursor.next(false, DATA, &Stream::EMPTY);
                peak = peak.max(last.abs());
                square_sum += i64::from(last).pow(2);
            }
            let rms = (square_sum as f64 / clip.samples as f64).sqrt();
            let seam = (last - first).abs();
            std::eprintln!(
                "slot {id}: {} samples, peak {peak}, RMS {rms:.0}, seam delta {seam}",
                clip.samples
            );
            assert!(rms > 500.0 && peak < 32_768);
            if id < MUSIC {
                assert!(seam < 2200);
            }
        }
    }
}
