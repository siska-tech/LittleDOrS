// SPDX-License-Identifier: Apache-2.0
//! Four voices of simple waves, mixed into the PCM ring of the Core.
use crate::Host;
use littledors_sdk::audio as au;

const VOICES: usize = 4;
/// Frames (left and right sample) of one request.
const CHUNK: usize = au::MAX_WRITE / 4;
/// Sound is made this far ahead: 64 ms at 16 kHz. More would delay effects,
/// less could leave gaps while a picture is drawn.
const AHEAD: u32 = 1024;

#[derive(Clone, Copy, PartialEq)]
pub enum Wave {
    Square,
    Triangle,
    Noise,
}

#[derive(Clone, Copy)]
struct Voice {
    wave: Wave,
    step: u32,
    phase: u32,
    left: u32,
    total: u32,
    volume: i32,
}

pub struct Sound {
    session: u32,
    rate: u32,
    voices: [Voice; VOICES],
    noise: u32,
    next: usize,
}

impl Sound {
    pub(crate) const fn new() -> Self {
        Self {
            session: 0,
            rate: 0,
            voices: [Voice { wave: Wave::Square, step: 0, phase: 0, left: 0, total: 0, volume: 0 }; VOICES],
            noise: 0,
            next: 0,
        }
    }

    /// Is there a sound output?
    pub fn available(&self) -> bool {
        self.session != 0
    }

    /// Start a tone of `hz` for `ms` milliseconds. It fades out. `volume` is
    /// 0 to 100. The oldest voice is replaced when all are in use.
    pub fn play(&mut self, wave: Wave, hz: u32, ms: u32, volume: u32) {
        if self.session == 0 {
            return;
        }
        let total = (self.rate * ms.min(4000) / 1000).max(1);
        let free = self.voices.iter().position(|v| v.left == 0).unwrap_or(self.next);
        self.next = (free + 1) % VOICES;
        self.voices[free] = Voice {
            wave,
            // One whole wave is 2^32.
            step: (u64::from(hz) * (1 << 32) / u64::from(self.rate)) as u32,
            phase: 0,
            left: total,
            total,
            volume: volume.min(100) as i32 * 60,
        };
    }

    fn sample(&mut self) -> i16 {
        let mut sum = 0;
        for v in self.voices.iter_mut().filter(|v| v.left != 0) {
            let wave = match v.wave {
                Wave::Square => if v.phase >> 31 == 0 { 256 } else { -256 },
                Wave::Triangle => ((v.phase >> 22) as i32 - 512).abs() * 2 - 512,
                Wave::Noise => (self.noise >> 23) as i32 - 256,
            };
            let before = v.phase;
            v.phase = v.phase.wrapping_add(v.step);
            if v.wave == Wave::Noise && v.phase < before {
                self.noise = self.noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            }
            // 0 to 256, from the time that is left.
            let fade = ((v.left << 8) / v.total) as i32;
            sum += (wave * v.volume >> 8) * fade >> 8;
            v.left -= 1;
        }
        sum.clamp(-32768, 32767) as i16
    }

    fn call(&self, host: &Host<'_>, op: u8, arg0: u32, arg1: u32) -> Result<[u8; au::RESPONSE], i32> {
        let mut reply = [0; au::RESPONSE];
        host.call(au::DISPATCH, &au::header(op, self.session, arg0, arg1), &mut reply)?;
        Ok(reply)
    }

    pub(crate) fn open(&mut self, host: &Host<'_>) {
        let Ok(caps) = self.call(host, au::QUERY, 0, 0).and_then(|r| au::Caps::decode(&r)) else { return };
        let Ok(rate) = caps.check(0, 2, au::SOURCE_PCM) else { return };
        let Ok(reply) = self.call(host, au::ACQUIRE, rate, 2) else { return };
        self.session = au::Status::decode(&reply).value;
        self.rate = rate;
        self.noise = 1;
        self.fill(host);
        if self.call(host, au::START, 0, 0).is_err() {
            self.close(host);
        }
    }

    /// Keep the ring of the Core filled. Called in every step.
    pub(crate) fn fill(&mut self, host: &Host<'_>) {
        for _ in 0..4 {
            if self.session == 0 {
                return;
            }
            let Ok(reply) = self.call(host, au::STATUS, 0, 0) else { return self.close(host) };
            let status = au::Status::decode(&reply);
            if status.state == au::STATE_FAULTED {
                return self.close(host);
            }
            if status.queued >= AHEAD || (status.free as usize) < CHUNK {
                return;
            }
            let mut request = [0; au::HEADER + au::MAX_WRITE];
            request[..au::HEADER].copy_from_slice(&au::header(au::WRITE, self.session, 0, 0));
            for frame in request[au::HEADER..].chunks_exact_mut(4) {
                let sample = self.sample().to_le_bytes();
                frame[..2].copy_from_slice(&sample);
                frame[2..].copy_from_slice(&sample);
            }
            if host.call(au::DISPATCH, &request, &mut [0; au::RESPONSE]).is_err() {
                return self.close(host);
            }
        }
    }

    pub(crate) fn close(&mut self, host: &Host<'_>) {
        if self.session != 0 {
            let _ = self.call(host, au::STOP, 0, 0);
            let _ = self.call(host, au::RELEASE, 0, 0);
            self.session = 0;
        }
    }
}
