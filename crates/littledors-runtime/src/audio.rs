//! Single-output Audio 1.0 supervisor. Hardware access stays in the board.
//!
//! The supervisor owns a fixed ring of interleaved signed 16-bit samples at the
//! session rate. Producers are the foreground module (WRITE) or the Core's FM
//! pump. Consumers are a board backend: a PWM interrupt pulls stereo frames at
//! the session rate, a KFB1 worker pulls 48 kHz signed 8-bit pairs. Neither
//! consumer can observe module memory: WRITE copies into the ring.
use crate::lifecycle::{Lifecycle, Session, State};
use littledors_sdk::audio::{self as wire, Caps, Status};
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND, UNSUPPORTED};

pub const UNITY: u16 = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Active {
    session: Session,
    channels: u8,
    source: u8,
    playing: bool,
    volume: u16,
}

/// Linear 1:3 interpolator state for 16 kHz to 48 kHz conversion.
#[derive(Clone, Copy)]
struct Up3 {
    phase: u8,
    prev: [i16; 2],
    cur: [i16; 2],
}

/// Averaging 3:1 decimator state for 48 kHz FM input.
#[derive(Clone, Copy)]
struct Down3 {
    count: u8,
    acc: [i32; 2],
}

pub struct Audio<'r> {
    caps: Caps,
    life: Lifecycle,
    online: bool,
    active: Option<Active>,
    ring: &'r mut [i16],
    read: usize,
    len: usize,
    played: u32,
    underruns: u32,
    events: u32,
    error: i32,
    starved: bool,
    up: Up3,
    down: Down3,
}

impl<'r> Audio<'r> {
    /// `ring` is the fixed sample store (an even number of samples); it is
    /// cleared here and never grows.
    pub fn new(ring: &'r mut [i16], caps: Caps) -> Self {
        assert!(ring.len() >= 2 && ring.len().is_multiple_of(2));
        ring.fill(0);
        Self {
            caps,
            life: Lifecycle::new(),
            online: true,
            active: None,
            ring,
            read: 0,
            len: 0,
            played: 0,
            underruns: 0,
            events: 0,
            error: 0,
            starved: false,
            up: Up3 {
                phase: 0,
                prev: [0; 2],
                cur: [0; 2],
            },
            down: Down3 {
                count: 0,
                acc: [0; 2],
            },
        }
    }

    pub fn capabilities(&self) -> Caps {
        self.caps
    }

    /// Board detection result. Rejected while a session exists.
    pub fn set_capabilities(&mut self, caps: Caps) -> Result<(), i32> {
        if self.active.is_some() {
            return Err(BUSY);
        }
        self.caps = caps;
        Ok(())
    }

    pub fn state(&self) -> State {
        self.life.state()
    }

    pub fn set_online(&mut self, online: bool) {
        self.online = online;
    }

    fn reset_stream(&mut self) {
        self.read = 0;
        self.len = 0;
        self.starved = false;
        self.up = Up3 {
            phase: 0,
            prev: [0; 2],
            cur: [0; 2],
        };
        self.down = Down3 {
            count: 0,
            acc: [0; 2],
        };
    }

    pub fn acquire(&mut self, owner: u32, rate: u32, channels: u8, source: u8) -> Result<u32, i32> {
        if owner == 0 {
            return Err(INVALID);
        }
        if self.caps.backend == wire::Backend::None {
            return Err(UNSUPPORTED);
        }
        if !self.online {
            return Err(IO);
        }
        self.caps.check(rate, channels, source)?;
        let session = self.life.begin(owner)?;
        self.life.ready(session);
        self.active = Some(Active {
            session,
            channels,
            source,
            playing: false,
            volume: UNITY,
        });
        self.reset_stream();
        self.ring.fill(0);
        self.played = 0;
        self.underruns = 0;
        self.events = 0;
        self.error = 0;
        Ok(session.generation)
    }

    fn running(&mut self, owner: u32, generation: u32) -> Result<&mut Active, i32> {
        let session = Session { owner, generation };
        if self.life.state() != State::Running(session) {
            return Err(NOT_FOUND);
        }
        self.active
            .as_mut()
            .filter(|active| active.session == session)
            .ok_or(NOT_FOUND)
    }

    fn frame_samples(&self) -> usize {
        self.active.map_or(2, |active| usize::from(active.channels))
    }

    pub fn queued_frames(&self) -> usize {
        self.len / self.frame_samples()
    }

    pub fn free_frames(&self) -> usize {
        (self.ring.len() - self.len) / self.frame_samples()
    }

    fn push(&mut self, sample: i16) {
        let at = (self.read + self.len) % self.ring.len();
        self.ring[at] = sample;
        self.len += 1;
    }

    fn pop_frame(&mut self) -> [i16; 2] {
        let channels = self.frame_samples();
        let left = self.ring[self.read];
        let right = if channels == 2 {
            self.ring[(self.read + 1) % self.ring.len()]
        } else {
            left
        };
        self.read = (self.read + channels) % self.ring.len();
        self.len -= channels;
        [left, right]
    }

    pub fn write(&mut self, owner: u32, generation: u32, bytes: &[u8]) -> Result<u32, i32> {
        let active = *self.running(owner, generation)?;
        if active.source != wire::SOURCE_PCM {
            return Err(UNSUPPORTED);
        }
        let frame = 2 * usize::from(active.channels);
        if bytes.len() > wire::MAX_WRITE || !bytes.len().is_multiple_of(frame) {
            return Err(INVALID);
        }
        let frames = (bytes.len() / frame).min(self.free_frames());
        for pair in bytes[..frames * frame].as_chunks::<2>().0 {
            self.push(i16::from_le_bytes(*pair));
        }
        if frames != 0 {
            self.starved = false;
        }
        Ok(frames as u32)
    }

    pub fn status(&mut self, owner: u32, generation: u32) -> Result<Status, i32> {
        let playing = self.running(owner, generation)?.playing;
        let status = Status {
            state: if playing {
                wire::STATE_PLAYING
            } else {
                wire::STATE_STOPPED
            },
            value: generation,
            queued: self.queued_frames() as u32,
            free: self.free_frames() as u32,
            played: self.played,
            underruns: self.underruns,
            events: self.events,
            error: self.error,
        };
        self.events = 0;
        Ok(status)
    }

    pub fn start(&mut self, owner: u32, generation: u32) -> Result<(), i32> {
        self.running(owner, generation)?.playing = true;
        self.starved = false;
        Ok(())
    }

    pub fn stop(&mut self, owner: u32, generation: u32) -> Result<(), i32> {
        self.running(owner, generation)?.playing = false;
        self.reset_stream();
        self.events |= wire::EVENT_STOPPED;
        Ok(())
    }

    pub fn volume(&mut self, owner: u32, generation: u32, volume: u32) -> Result<(), i32> {
        if volume > u32::from(UNITY) {
            return Err(INVALID);
        }
        self.running(owner, generation)?.volume = volume as u16;
        Ok(())
    }

    /// Enter the stop window. Output becomes silence immediately; the board
    /// must quiesce its backend and then call `stopped`.
    pub fn release(&mut self, owner: u32, generation: u32) -> Result<(), i32> {
        let session = self.running(owner, generation)?.session;
        self.life.stop(session);
        self.reset_stream();
        Ok(())
    }

    /// Owner teardown. Returns the generation that now needs a quiet backend.
    pub fn retire(&mut self, owner: u32) -> Option<u32> {
        let State::Running(session) = self.life.state() else {
            return None;
        };
        if session.owner != owner {
            return None;
        }
        self.life.stop(session);
        self.reset_stream();
        Some(session.generation)
    }

    pub fn stopping(&self) -> Option<u32> {
        match self.life.state() {
            State::Stopping(session) => Some(session.generation),
            _ => None,
        }
    }

    /// Trusted supervisor entry. `release_if_quiet` must prove that no DMA,
    /// interrupt, Core 1 or backend worker can still read the ring, and only
    /// then return the backend resources. False quarantines the output until
    /// reboot: no later session can acquire it.
    pub fn stopped(
        &mut self,
        generation: u32,
        release_if_quiet: impl FnOnce() -> bool,
    ) -> Result<(), i32> {
        let State::Stopping(session) = self.life.state() else {
            return Err(NOT_FOUND);
        };
        if session.generation != generation {
            return Err(NOT_FOUND);
        }
        let quiet = release_if_quiet();
        self.life.stopped(session, quiet);
        if !quiet {
            return Err(BUSY);
        }
        self.active = None;
        self.reset_stream();
        self.ring.fill(0);
        Ok(())
    }

    /// Generation while a session is playing, else zero.
    pub fn playing_generation(&self) -> u32 {
        match (self.life.state(), self.active) {
            (State::Running(session), Some(active)) if active.playing => session.generation,
            _ => 0,
        }
    }

    pub fn source(&self) -> Option<u8> {
        self.active
            .filter(|_| matches!(self.life.state(), State::Running(_)))
            .map(|active| active.source)
    }

    fn scale(&self, sample: i16) -> i16 {
        let volume = i32::from(self.active.map_or(0, |active| active.volume));
        ((i32::from(sample) * volume) >> 8) as i16
    }

    fn starve(&mut self) {
        if !self.starved {
            self.starved = true;
            self.underruns = self.underruns.wrapping_add(1);
            self.events |= wire::EVENT_UNDERRUN | wire::EVENT_DRAINED;
        }
    }

    /// Session-rate consumer (PWM). Always fills `out`; missing frames are
    /// silence. Returns how many frames came from the ring.
    pub fn pull(&mut self, out: &mut [[i16; 2]]) -> usize {
        let playing = self.playing_generation() != 0;
        let mut real = 0;
        for frame in out.iter_mut() {
            if playing && self.len >= self.frame_samples() {
                let [l, r] = self.pop_frame();
                *frame = [self.scale(l), self.scale(r)];
                real += 1;
            } else {
                *frame = [0, 0];
            }
        }
        if playing {
            self.played = self.played.wrapping_add(real as u32);
            if real < out.len() {
                self.starve();
            }
        }
        real
    }

    /// Device-rate consumer (KFB1): 256 frames of interleaved signed 8-bit at
    /// three times the session rate. All-or-nothing: BUSY leaves the ring and
    /// returns a zeroed buffer, so the worker decides when silence is due.
    pub fn pull_s8_triple(&mut self, out: &mut [u8; wire::WORKER_PAIR_BYTES]) -> Result<u32, i32> {
        out.fill(0);
        let generation = self.playing_generation();
        if generation == 0 {
            return Ok(0);
        }
        let frames = wire::WORKER_PAIR_BYTES / 2;
        let needed = (usize::from(self.up.phase) + frames) / 3;
        if self.queued_frames() < needed {
            return Err(BUSY);
        }
        for pair in out.as_chunks_mut::<2>().0 {
            let p = i32::from(self.up.phase);
            for (lane, byte) in pair.iter_mut().enumerate() {
                let a = i32::from(self.up.prev[lane]);
                let b = i32::from(self.up.cur[lane]);
                let value = i32::from(self.scale((a + (b - a) * p / 3) as i16));
                *byte = (value >> 8).clamp(-128, 127) as i8 as u8;
            }
            self.up.phase += 1;
            if self.up.phase == 3 {
                self.up.phase = 0;
                self.up.prev = self.up.cur;
                self.up.cur = self.pop_frame();
            }
        }
        self.played = self.played.wrapping_add(needed as u32);
        Ok(generation)
    }

    /// Worker-reported silence fills, folded into the session counters.
    pub fn report_underruns(&mut self, count: u32) {
        if count != 0 && self.playing_generation() != 0 {
            self.underruns = self.underruns.wrapping_add(count);
            self.events |= wire::EVENT_UNDERRUN;
        }
    }

    pub fn fault(&mut self, error: i32) {
        if self.active.is_some() {
            self.error = error;
            self.events |= wire::EVENT_ERROR;
        }
    }

    /// FM producer: 48 kHz interleaved signed 8-bit stereo, averaged 3:1 into
    /// the session ring. Returns frames pushed. The caller only offers a pair
    /// when `free_frames` can hold it (86 frames).
    pub fn push_fm(&mut self, pair: &[u8]) -> usize {
        let Some(active) = self.active.filter(|active| {
            active.source == wire::SOURCE_FM && matches!(self.life.state(), State::Running(_))
        }) else {
            return 0;
        };
        let mut pushed = 0;
        for frame in pair.as_chunks::<2>().0 {
            self.down.acc[0] += i32::from(frame[0] as i8);
            self.down.acc[1] += i32::from(frame[1] as i8);
            self.down.count += 1;
            if self.down.count < 3 {
                continue;
            }
            let [l, r] = self.down.acc.map(|sum| (sum * 256 / 3) as i16);
            self.down = Down3 {
                count: 0,
                acc: [0; 2],
            };
            if self.free_frames() == 0 {
                continue;
            }
            if active.channels == 2 {
                self.push(l);
                self.push(r);
            } else {
                self.push(((i32::from(l) + i32::from(r)) / 2) as i16);
            }
            pushed += 1;
        }
        if pushed != 0 {
            self.starved = false;
        }
        pushed
    }

    /// The transport supplies the authenticated caller and prevalidated
    /// slices. Input and output must be disjoint at the transport boundary.
    pub fn dispatch(&mut self, caller: u32, input: &[u8], output: &mut [u8]) -> Result<(), i32> {
        let header = input.get(..wire::HEADER).ok_or(INVALID)?;
        if header[..2] != wire::VERSION {
            return Err(UNSUPPORTED);
        }
        if caller == 0 || output.len() != wire::RESPONSE {
            return Err(INVALID);
        }
        let op = header[2];
        let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let (generation, arg0, arg1) = (word(4), word(8), word(12));
        let body = &input[wire::HEADER..];
        if (op != wire::WRITE && !body.is_empty()) || header[3] != 0 {
            return Err(INVALID);
        }
        let uses_args = match op {
            wire::ACQUIRE => 2,
            wire::VOLUME => 1,
            _ => 0,
        };
        if (uses_args < 1 && arg0 != 0) || (uses_args < 2 && arg1 != 0) {
            return Err(INVALID);
        }
        let mut value = generation;
        match op {
            wire::QUERY => {
                if header[4..] != [0; 12] {
                    return Err(INVALID);
                }
                output.copy_from_slice(&self.caps.encode());
                return Ok(());
            }
            wire::ACQUIRE => {
                if generation != 0 || arg1 >> 16 != 0 {
                    return Err(INVALID);
                }
                value = self.acquire(caller, arg0, arg1 as u8, (arg1 >> 8) as u8)?;
            }
            wire::WRITE => value = self.write(caller, generation, body)?,
            wire::STATUS => {}
            wire::START => self.start(caller, generation)?,
            wire::STOP => self.stop(caller, generation)?,
            wire::VOLUME => self.volume(caller, generation, arg0)?,
            wire::RELEASE => {
                self.release(caller, generation)?;
                let status = Status {
                    value: generation,
                    ..Status::default()
                };
                output.copy_from_slice(&status.encode(op));
                return Ok(());
            }
            _ => return Err(UNSUPPORTED),
        }
        let generation = if op == wire::ACQUIRE {
            value
        } else {
            generation
        };
        let mut status = self.status(caller, generation)?;
        status.value = value;
        output.copy_from_slice(&status.encode(op));
        Ok(())
    }
}
