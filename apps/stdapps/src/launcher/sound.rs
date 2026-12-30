//! Optional key sounds on the existing Audio 1.0 ABI. Off unless chosen, and
//! then short: one request per turn, the session is given back half a second
//! after the last sound, and before another app starts. No sound while the
//! screen protection runs. A Core or board without audio: the setting shows
//! "Unavailable" and nothing else changes.
use crate::sys::System;
use littledors_sdk::audio as a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Move,
    Open,
    Error,
}

/// Frequency (Hz) and length (ms) of the two parts of a sound.
const fn shape(n: Note) -> [(u32, u32); 2] {
    match n {
        Note::Move => [(1320, 12), (1320, 0)],
        Note::Open => [(880, 30), (1320, 40)],
        Note::Error => [(330, 60), (220, 80)],
    }
}

/// Mono frames per write: a small buffer for the 8 KiB stack.
const FRAMES: usize = 128;
const KEEP_MS: u64 = 500;
/// Of 256. The peak is a quarter of full scale before this.
const VOLUME: u32 = 160;

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// No session.
    Free,
    Volume,
    /// Queue frames, then start.
    Fill,
    Start,
    /// Playing or waiting for the next sound.
    Held,
}

pub struct Sound {
    probed: bool,
    rate: u32,
    session: u32,
    state: State,
    note: Option<Note>,
    /// Part, frame within the part, phase of the wave.
    part: usize,
    frame: u32,
    phase: u32,
    last: u64,
}

impl Sound {
    pub const fn new() -> Self {
        Self { probed: false, rate: 0, session: 0, state: State::Free, note: None, part: 0, frame: 0, phase: 0, last: 0 }
    }

    /// Ask once whether there is any PCM output.
    pub fn probe(&mut self, sys: &mut dyn System) {
        if !self.probed {
            self.probed = true;
            let mut reply = [0; a::RESPONSE];
            if sys.audio(&a::header(a::QUERY, 0, 0, 0), &mut reply).is_ok()
                && let Ok(c) = a::Caps::decode(&reply)
                && c.flags & a::CAP_PCM != 0
            {
                self.rate = c.rate;
            }
        }
    }

    pub fn unavailable(&self) -> bool {
        self.rate == 0
    }

    /// Replaces a sound that has not been queued yet.
    pub fn play(&mut self, n: Note, sys: &mut dyn System) {
        self.probe(sys);
        if !self.unavailable() {
            self.note = Some(n);
            (self.part, self.frame, self.phase) = (0, 0, 0);
        }
    }

    pub fn busy(&self) -> bool {
        self.note.is_some() || self.session != 0
    }

    /// Silence, and give the output back.
    pub fn release(&mut self, sys: &mut dyn System) {
        self.note = None;
        if self.session != 0 {
            let _ = self.request(sys, a::RELEASE, 0, 0);
        }
        self.session = 0;
        self.state = State::Free;
    }

    fn request(&self, sys: &mut dyn System, op: u8, x: u32, y: u32) -> Result<u32, i32> {
        let mut reply = [0; a::RESPONSE];
        sys.audio(&a::header(op, self.session, x, y), &mut reply)?;
        Ok(a::Status::decode(&reply).value)
    }

    /// At most one audio request.
    pub fn tick(&mut self, sys: &mut dyn System, now: u64) {
        let result = match self.state {
            State::Free if self.note.is_none() => return,
            // Rate 0: native; one channel of PCM.
            State::Free => self.request(sys, a::ACQUIRE, 0, 1 | u32::from(a::SOURCE_PCM) << 8).map(|s| {
                self.session = s;
                self.state = State::Volume;
            }),
            State::Volume => self.request(sys, a::VOLUME, VOLUME, 0).map(|_| self.state = State::Fill),
            State::Fill => self.fill(sys),
            State::Start => self.request(sys, a::START, 0, 0).map(|_| self.state = State::Held),
            State::Held if self.note.is_some() => {
                self.state = State::Fill;
                Ok(())
            }
            State::Held => {
                if now >= self.last + KEEP_MS {
                    self.release(sys);
                }
                return;
            }
        };
        self.last = now;
        match result {
            Ok(()) | Err(crate::sys::status::BUSY) => {}
            // Another owner, or a fault: this sound is dropped.
            Err(_) => self.release(sys),
        }
    }

    fn fill(&mut self, sys: &mut dyn System) -> Result<(), i32> {
        let Some(note) = self.note else {
            self.state = State::Start;
            return Ok(());
        };
        let mut out = [0u8; a::HEADER + 2 * FRAMES];
        out[..a::HEADER].copy_from_slice(&a::header(a::WRITE, self.session, 0, 0));
        let (mut part, mut frame, mut phase) = (self.part, self.frame, self.phase);
        let mut n = 0;
        while n < FRAMES && part < 2 {
            let (hz, ms) = shape(note)[part];
            let (len, step) = (self.rate * ms / 1000, (hz << 16) / self.rate);
            // One division per part; a falling triangle wave.
            let fall = (8191 << 8) / len.max(1);
            while n < FRAMES && frame < len {
                let p = (phase & 0xFFFF) as i32;
                let wave = if p < 0x8000 { p - 0x4000 } else { 0xC000 - p };
                let level = ((len - frame) * fall >> 8) as i32;
                let v = (wave * level >> 14) as i16;
                out[a::HEADER + 2 * n..][..2].copy_from_slice(&v.to_le_bytes());
                (n, frame, phase) = (n + 1, frame + 1, phase + step);
            }
            if frame >= len {
                (part, frame) = (part + 1, 0);
            }
        }
        if n > 0 {
            let mut reply = [0; a::RESPONSE];
            sys.audio(&out[..a::HEADER + 2 * n], &mut reply)?;
            if (a::Status::decode(&reply).value as usize) < n {
                // A full ring: enough for a key sound.
                part = 2;
            }
        }
        (self.part, self.frame, self.phase) = (part, frame, phase);
        if part >= 2 {
            self.note = None;
            self.state = State::Start;
        }
        Ok(())
    }
}
