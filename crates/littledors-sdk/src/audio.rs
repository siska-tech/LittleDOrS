//! Audio 1.0: a versioned, owner-checked PCM output session.
//!
//! A module never touches PWM, DMA, PIO or FPGA registers. It writes signed
//! 16-bit little-endian interleaved PCM at the session rate into a fixed Core
//! ring. A board backend drains the ring at the hardware rate and outputs
//! silence when the ring is empty (an underrun). Every request is one bounded
//! buffer: a 16-byte header, then at most `MAX_WRITE` payload bytes. Every
//! response is `RESPONSE` bytes.
//!
//! Header: `[major, minor, op, flags, generation u32, arg0 u32, arg1 u32]`.
//! Status response: `[major, minor, op, state, value u32, queued u32,
//! free u32, played u32, underruns u32, events u32, error i32]`, all frames
//! counted at the session rate. `played` wraps at 2^32 and is the audio clock.
use crate::{INVALID, UNSUPPORTED};

pub const DISPATCH: u32 = 0x0014_0000;
pub const VERSION: [u8; 2] = [1, 0];
pub const HEADER: usize = 16;
pub const RESPONSE: usize = 32;
pub const MAX_WRITE: usize = 512;

/// Capabilities. Value: backend kind in `state`, rate in `value`.
pub const QUERY: u8 = 0;
/// arg0: rate in Hz (0 selects the native rate), arg1: channels | source << 8.
/// Value: the new session generation. The session starts stopped.
pub const ACQUIRE: u8 = 1;
/// Payload: whole interleaved frames. Value: frames accepted (may be fewer).
pub const WRITE: u8 = 2;
pub const STATUS: u8 = 3;
pub const START: u8 = 4;
/// Stop playback, discard queued frames and output silence. The session and
/// its backend reservation stay valid; START resumes.
pub const STOP: u8 = 5;
/// arg0: 0..=256, where 256 is unity gain.
pub const VOLUME: u8 = 6;
/// End the session. The backend is quiesced before its resources return.
pub const RELEASE: u8 = 7;

pub const SOURCE_PCM: u8 = 0;
/// Core 1 FM synthesizer output (RP2350 RT FMSYNTH.XSV), mixed by the Core.
pub const SOURCE_FM: u8 = 1;

/// Session states reported in byte 3 of a status response.
pub const STATE_NONE: u8 = 0;
pub const STATE_STOPPED: u8 = 1;
pub const STATE_PLAYING: u8 = 2;
pub const STATE_FAULTED: u8 = 3;

/// Read-to-clear event bits.
pub const EVENT_DRAINED: u32 = 1;
pub const EVENT_UNDERRUN: u32 = 2;
pub const EVENT_ERROR: u32 = 4;
pub const EVENT_STOPPED: u32 = 8;

/// Capability flags, byte 15 of a QUERY response.
pub const CAP_PCM: u8 = 1;
pub const CAP_FM: u8 = 2;
pub const CAP_VOLUME: u8 = 4;
pub const CAP_STEREO: u8 = 8;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    None = 0,
    /// Host or model ring without a physical output.
    Virtual = 1,
    /// RP2040/RP2350 PWM pair paced by DMA (PicoCalc GP26/GP27).
    Pwm = 2,
    /// KAGURA-HD KFB1 PCM lanes in FPGA PSRAM, 48 kHz signed 8-bit.
    Kfb1 = 3,
}

/// QUERY response layout after the four-byte prefix:
/// `[4..8]` rate, `[8..12]` ring frames (stereo), `[12]` max channels,
/// `[13]` voice budget hint, `[14]` output bits, `[15]` flags,
/// `[16..20]` device rate, `[20..24]` backend latency in session frames,
/// `[24..26]` max write bytes, `[26..32]` reserved zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Caps {
    pub backend: Backend,
    pub rate: u32,
    pub ring_frames: u32,
    pub channels: u8,
    /// Advisory synthesizer voice count for the platform's spare CPU time.
    pub voices: u8,
    pub output_bits: u8,
    pub flags: u8,
    pub device_rate: u32,
    pub latency_frames: u32,
}

impl Caps {
    pub fn encode(&self) -> [u8; RESPONSE] {
        let mut out = [0; RESPONSE];
        out[..4].copy_from_slice(&[VERSION[0], VERSION[1], QUERY, self.backend as u8]);
        out[4..8].copy_from_slice(&self.rate.to_le_bytes());
        out[8..12].copy_from_slice(&self.ring_frames.to_le_bytes());
        out[12..16].copy_from_slice(&[self.channels, self.voices, self.output_bits, self.flags]);
        out[16..20].copy_from_slice(&self.device_rate.to_le_bytes());
        out[20..24].copy_from_slice(&self.latency_frames.to_le_bytes());
        out[24..26].copy_from_slice(&(MAX_WRITE as u16).to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8; RESPONSE]) -> Result<Self, i32> {
        if bytes[..3] != [VERSION[0], VERSION[1], QUERY] {
            return Err(UNSUPPORTED);
        }
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let backend = match bytes[3] {
            1 => Backend::Virtual,
            2 => Backend::Pwm,
            3 => Backend::Kfb1,
            _ => return Err(UNSUPPORTED),
        };
        Ok(Self {
            backend,
            rate: word(4),
            ring_frames: word(8),
            channels: bytes[12],
            voices: bytes[13],
            output_bits: bytes[14],
            flags: bytes[15],
            device_rate: word(16),
            latency_frames: word(20),
        })
    }

    /// Validate an ACQUIRE request against these capabilities.
    pub fn check(&self, rate: u32, channels: u8, source: u8) -> Result<u32, i32> {
        let rate = if rate == 0 { self.rate } else { rate };
        if rate != self.rate || !(1..=self.channels).contains(&channels) {
            return Err(UNSUPPORTED);
        }
        match source {
            SOURCE_PCM if self.flags & CAP_PCM != 0 => Ok(rate),
            SOURCE_FM if self.flags & CAP_FM != 0 => Ok(rate),
            SOURCE_PCM | SOURCE_FM => Err(UNSUPPORTED),
            _ => Err(INVALID),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Status {
    pub state: u8,
    pub value: u32,
    pub queued: u32,
    pub free: u32,
    pub played: u32,
    pub underruns: u32,
    pub events: u32,
    pub error: i32,
}

impl Status {
    pub fn encode(&self, op: u8) -> [u8; RESPONSE] {
        let mut out = [0; RESPONSE];
        out[..4].copy_from_slice(&[VERSION[0], VERSION[1], op, self.state]);
        for (i, v) in [
            self.value,
            self.queued,
            self.free,
            self.played,
            self.underruns,
            self.events,
            self.error as u32,
        ]
        .into_iter()
        .enumerate()
        {
            out[4 + 4 * i..8 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    pub fn decode(bytes: &[u8; RESPONSE]) -> Self {
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        Self {
            state: bytes[3],
            value: word(4),
            queued: word(8),
            free: word(12),
            played: word(16),
            underruns: word(20),
            events: word(24),
            error: word(28) as i32,
        }
    }
}

pub fn header(op: u8, generation: u32, arg0: u32, arg1: u32) -> [u8; HEADER] {
    let mut out = [0; HEADER];
    out[..4].copy_from_slice(&[VERSION[0], VERSION[1], op, 0]);
    out[4..8].copy_from_slice(&generation.to_le_bytes());
    out[8..12].copy_from_slice(&arg0.to_le_bytes());
    out[12..16].copy_from_slice(&arg1.to_le_bytes());
    out
}

/// Private Core <-> backend XSV transport, used only by a registered backend
/// service in a bounded IPC frame (same discipline as the Display worker).
/// PULL fills 512 bytes: 256 stereo frames of signed 8-bit PCM at the device
/// rate, or returns BUSY (zeroed) when the ring is empty. It returns the
/// session generation, or zero when no session is playing.
pub const WORKER_PULL: u32 = DISPATCH + 1;
/// No payload: acknowledges quiet output lanes, once, in the stop window.
pub const WORKER_ACK: u32 = DISPATCH + 2;
/// Read the active playing generation (four bytes, zero when idle).
pub const WORKER_GENERATION: u32 = DISPATCH + 3;
/// Report backend counters (16 bytes): generation u32, underruns u32 (total
/// for that generation), worst refill ms u32, error i32 (zero when healthy).
pub const WORKER_REPORT: u32 = DISPATCH + 4;
pub const WORKER_PAIR_BYTES: usize = 512;

/// IPC arguments from Core to the backend service.
pub const WORKER_PROBE: u32 = 0x4155_0000;
pub const WORKER_TURN: u32 = WORKER_PROBE + 1;
pub const WORKER_STOP: u32 = WORKER_PROBE + 2;
/// Probe answer of a KFB1 PCM backend.
pub const WORKER_KFB1: i32 = 0x4155_0001;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_and_status_round_trip() {
        let caps = Caps {
            backend: Backend::Pwm,
            rate: 16_000,
            ring_frames: 2048,
            channels: 2,
            voices: 4,
            output_bits: 8,
            flags: CAP_PCM | CAP_VOLUME | CAP_STEREO,
            device_rate: 16_000,
            latency_frames: 256,
        };
        assert_eq!(Caps::decode(&caps.encode()), Ok(caps));
        assert_eq!(caps.check(0, 2, SOURCE_PCM), Ok(16_000));
        assert_eq!(caps.check(22_050, 2, SOURCE_PCM), Err(UNSUPPORTED));
        assert_eq!(caps.check(16_000, 3, SOURCE_PCM), Err(UNSUPPORTED));
        assert_eq!(caps.check(16_000, 1, SOURCE_FM), Err(UNSUPPORTED));
        assert_eq!(caps.check(16_000, 1, 9), Err(INVALID));
        let status = Status {
            state: STATE_PLAYING,
            value: 7,
            queued: 100,
            free: 1948,
            played: u32::MAX,
            underruns: 3,
            events: EVENT_UNDERRUN,
            error: -6,
        };
        assert_eq!(Status::decode(&status.encode(STATUS)), status);
    }
}
