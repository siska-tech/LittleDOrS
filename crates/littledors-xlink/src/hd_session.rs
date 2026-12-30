//! Negotiated KHD session state. Transport code supplies fresh nonces and
//! resets the byte decoder and receive queues at transport boundaries.
use crate::{Direction, Error, native};

pub type Nonce = [u8; 16];
pub const PROBE: u8 = 0x86;
pub const OFFER: u8 = 0xc6;
pub const COMMIT: u8 = 0x87;
pub const READY: u8 = 0xc7;
pub const RESYNC: u8 = 0x88;
pub const EVENT: u8 = 0xc8;
pub const STATE: u8 = 0xc9;
pub const FRAME_BYTES: usize = 58;
const PREFIX: [u8; 6] = *b"KHS1\x01\x01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agreement {
    host: Nonce,
    peer: Nonce,
}

fn nonce(bytes: &[u8]) -> Option<Nonce> {
    let value: Nonce = bytes.try_into().ok()?;
    (value != [0; 16]).then_some(value)
}

fn probe(payload: &[u8]) -> Option<Nonce> {
    let [b'K', b'H', b'S', b'1', 1, capabilities, body @ ..] = payload else {
        return None;
    };
    if capabilities & PREFIX[5] == 0 {
        return None;
    }
    nonce(body)
}

impl Agreement {
    fn parse(payload: &[u8]) -> Option<Self> {
        let body = payload.strip_prefix(&PREFIX)?;
        if body.len() != 32 {
            return None;
        }
        Some(Self {
            host: nonce(&body[..16])?,
            peer: nonce(&body[16..])?,
        })
    }

    pub fn encode(self, kind: u8, frame: &mut [u8]) -> Result<usize, Error> {
        let direction = match kind {
            COMMIT => Direction::ToXiao,
            OFFER | READY => Direction::ToCpu,
            _ => return Err(Error::Frame),
        };
        let mut payload = [0; 38];
        payload[..6].copy_from_slice(&PREFIX);
        payload[6..22].copy_from_slice(&self.host);
        payload[22..].copy_from_slice(&self.peer);
        native::encode(direction, kind, &payload, frame)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub connected: bool,
    pub modifiers: u8,
    pub keys: [u8; 32],
}

impl Snapshot {
    pub const EMPTY: Self = Self {
        connected: false,
        modifiers: 0,
        keys: [0; 32],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Ignored,
    Clear,
    State(Snapshot),
    Key([u8; 4]),
}

#[derive(Clone, Copy)]
enum HostPhase {
    Closed,
    Probe(Nonce),
    Commit(Agreement),
    Active(Agreement),
}

pub struct Host {
    phase: HostPhase,
    highest: u32,
    synchronized: bool,
    connected: bool,
}

impl Host {
    pub const fn new() -> Self {
        Self {
            phase: HostPhase::Closed,
            highest: 0,
            synchronized: false,
            connected: false,
        }
    }

    /// The transport must clear local key/repeat state and supply a fresh,
    /// non-repeating nonce, including across boot.
    pub fn begin(&mut self, fresh: Nonce, frame: &mut [u8]) -> Result<usize, Error> {
        self.reset();
        if nonce(&fresh).is_none() {
            return Err(Error::Frame);
        }
        let mut payload = [0; 22];
        payload[..6].copy_from_slice(&PREFIX);
        payload[6..].copy_from_slice(&fresh);
        let length = native::encode(Direction::ToXiao, PROBE, &payload, frame)?;
        self.phase = HostPhase::Probe(fresh);
        Ok(length)
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn offer(&mut self, payload: &[u8], frame: &mut [u8]) -> Result<Option<usize>, Error> {
        let Some(agreement) = Agreement::parse(payload) else {
            return Ok(None);
        };
        match self.phase {
            HostPhase::Probe(expected) if expected == agreement.host => {}
            HostPhase::Commit(expected) if expected == agreement => {}
            _ => return Ok(None),
        }
        let length = agreement.encode(COMMIT, frame)?;
        self.phase = HostPhase::Commit(agreement);
        Ok(Some(length))
    }

    pub fn ready(&mut self, payload: &[u8]) -> bool {
        if let HostPhase::Commit(expected) = self.phase
            && Agreement::parse(payload) == Some(expected)
        {
            self.phase = HostPhase::Active(expected);
            return true;
        }
        false
    }

    pub fn resync(&self, frame: &mut [u8]) -> Result<usize, Error> {
        let HostPhase::Active(agreement) = self.phase else {
            return Err(Error::Frame);
        };
        native::encode(Direction::ToXiao, RESYNC, &agreement.host, frame)
    }

    pub fn input(&mut self, kind: u8, payload: &[u8]) -> Input {
        let HostPhase::Active(agreement) = self.phase else {
            return Input::Ignored;
        };
        let (length, body) = match kind {
            EVENT => (24, 4),
            STATE => (54, 34),
            _ => return Input::Ignored,
        };
        if payload.len() != length || payload[..16] != agreement.host {
            return Input::Ignored;
        }
        let sequence = u32::from_le_bytes(payload[16..20].try_into().unwrap());
        if sequence <= self.highest {
            return Input::Ignored;
        }
        if sequence == u32::MAX {
            self.reset();
            return Input::Clear;
        }
        let next = sequence == self.highest + 1;
        self.highest = sequence;
        let payload = &payload[length - body..];
        if kind == STATE && payload[0] <= 1 {
            let connected = payload[0] == 1;
            let keys = payload[2..].try_into().unwrap();
            if connected || (payload[1] == 0 && keys == [0; 32]) {
                self.synchronized = true;
                self.connected = connected;
                return Input::State(Snapshot {
                    connected,
                    modifiers: payload[1],
                    keys,
                });
            }
        }
        if kind == EVENT
            && next
            && self.synchronized
            && self.connected
            && payload[2] & 0xe0 == 0
            && (payload[2] & 2 == 0 || payload[2] & 1 != 0)
        {
            return Input::Key(payload.try_into().unwrap());
        }
        self.synchronized = false;
        self.connected = false;
        Input::Clear
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Peer {
    pending: Option<Agreement>,
    active: Option<Agreement>,
    sequence: u32,
}

impl Peer {
    pub const fn new() -> Self {
        Self {
            pending: None,
            active: None,
            sequence: 0,
        }
    }

    pub fn probe(
        &mut self,
        payload: &[u8],
        fresh: impl FnOnce() -> Option<Nonce>,
    ) -> Option<Agreement> {
        let host = probe(payload)?;
        if let Some(active) = self.active.filter(|active| active.host == host) {
            return Some(active);
        }
        if let Some(pending) = self.pending.filter(|pending| pending.host == host) {
            return Some(pending);
        }
        let agreement = Agreement {
            host,
            peer: nonce(&fresh()?)?,
        };
        self.pending = Some(agreement);
        Some(agreement)
    }

    /// A newly committed session requires a first STATE before any KEY.
    /// Duplicate commits may retransmit READY without resetting the sequence.
    pub fn commit(&mut self, payload: &[u8]) -> Option<(Agreement, bool)> {
        let agreement = Agreement::parse(payload)?;
        if self.active == Some(agreement) {
            return Some((agreement, false));
        }
        if self.pending != Some(agreement) {
            return None;
        }
        self.active = Some(agreement);
        self.pending = None;
        self.sequence = 0;
        Some((agreement, true))
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn accepts_resync(&self, payload: &[u8]) -> bool {
        self.active.is_some_and(|active| payload == active.host)
    }

    pub fn state(&mut self, snapshot: Snapshot, frame: &mut [u8]) -> Result<usize, Error> {
        let mut data = [0; 34];
        if snapshot.connected {
            data[0] = 1;
            data[1] = snapshot.modifiers;
            data[2..].copy_from_slice(&snapshot.keys);
        }
        self.send(STATE, &data, frame)
    }

    pub fn key(&mut self, key: [u8; 4], frame: &mut [u8]) -> Result<usize, Error> {
        if self.sequence == 0 {
            return Err(Error::Frame);
        }
        self.send(EVENT, &key, frame)
    }

    fn send(&mut self, kind: u8, data: &[u8], frame: &mut [u8]) -> Result<usize, Error> {
        let agreement = self.active.ok_or(Error::Frame)?;
        let sequence = self
            .sequence
            .checked_add(1)
            .filter(|&seq| seq != u32::MAX)
            .ok_or(Error::Capacity)?;
        let mut payload = [0; 54];
        payload[..16].copy_from_slice(&agreement.host);
        payload[16..20].copy_from_slice(&sequence.to_le_bytes());
        payload[20..20 + data.len()].copy_from_slice(data);
        let length = native::encode(Direction::ToCpu, kind, &payload[..20 + data.len()], frame)?;
        self.sequence = sequence;
        Ok(length)
    }
}

impl Default for Peer {
    fn default() -> Self {
        Self::new()
    }
}

/// Framed host-side UART receiver. The caller forwards Tx frames and applies
/// Clear/State to its key state atomically. A transport error closes reception;
/// the transport must flush its FIFOs before starting a new negotiation.
pub struct Receiver {
    decoder: native::Decoder,
    host: Host,
    deadline: Option<u64>,
    last_byte: Option<u64>,
    legacy: bool,
    ever_strict: bool,
    legacy_connected: bool,
    last_nonce: Option<Nonce>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Received {
    pub input: Input,
    pub tx: usize,
}

impl Receiver {
    pub const fn legacy_connected(&self) -> bool {
        self.legacy_connected
    }

    pub const fn new() -> Self {
        Self {
            decoder: native::Decoder::new(Direction::ToCpu),
            host: Host::new(),
            deadline: None,
            last_byte: None,
            legacy: false,
            ever_strict: false,
            legacy_connected: false,
            last_nonce: None,
        }
    }

    pub fn begin(
        &mut self,
        now_ms: u64,
        fresh: Nonce,
        frame: &mut [u8],
    ) -> Result<Received, Error> {
        self.transport_error();
        if self.last_nonce == Some(fresh) {
            return Err(Error::Frame);
        }
        let tx = self.host.begin(fresh, frame)?;
        self.last_nonce = Some(fresh);
        self.deadline = Some(now_ms.saturating_add(2_500));
        Ok(Received {
            input: Input::Clear,
            tx,
        })
    }

    /// Explicit compatibility policy after the hardware FIFO has been drained.
    /// A receiver which has seen a strict peer will never silently downgrade.
    pub fn allow_legacy(&mut self, now_ms: u64) -> Input {
        self.transport_error();
        if !self.ever_strict {
            self.legacy = true;
            self.deadline = Some(now_ms.saturating_add(2_500));
        }
        Input::Clear
    }

    pub fn transport_error(&mut self) -> Input {
        self.decoder.reset();
        self.host.reset();
        self.deadline = None;
        self.last_byte = None;
        self.legacy = false;
        self.legacy_connected = false;
        Input::Clear
    }

    pub fn tick(&mut self, now_ms: u64) -> Input {
        if self.deadline.is_some_and(|deadline| now_ms >= deadline) {
            return self.transport_error();
        }
        Input::Ignored
    }

    pub fn byte(&mut self, now_ms: u64, byte: u8, reply: &mut [u8]) -> Result<Received, Error> {
        let mut out = Received {
            input: self.tick(now_ms),
            tx: 0,
        };
        if self.deadline.is_none() {
            return Ok(out);
        }
        if self
            .last_byte
            .is_some_and(|last| now_ms.saturating_sub(last) > 100)
        {
            self.decoder.reset();
        }
        self.last_byte = Some(now_ms);
        let Ok(Some(record)) = self.decoder.feed(byte) else {
            return Ok(out);
        };
        let payload = record.payload();
        if self.legacy {
            match (record.kind, payload) {
                (0xc5, [b'K', b'H', b'D', b'K', 1, connected @ (0 | 1)]) => {
                    self.deadline = Some(now_ms.saturating_add(2_500));
                    self.legacy_connected = *connected == 1;
                    if !self.legacy_connected {
                        out.input = Input::Clear;
                    }
                }
                (1, &[usage, modifiers, flags, code]) if self.legacy_connected => {
                    out.input = Input::Key([usage, modifiers, flags, code]);
                }
                _ => {}
            }
            return Ok(out);
        }

        match record.kind {
            OFFER => {
                out.tx = self.host.offer(payload, reply)?.unwrap_or(0);
            }
            READY if self.host.ready(payload) => {
                self.ever_strict = true;
                self.deadline = Some(now_ms.saturating_add(2_500));
                out.tx = self.host.resync(reply)?;
            }
            EVENT | STATE => {
                out.input = self.host.input(record.kind, payload);
                if matches!(out.input, Input::State(_)) {
                    self.deadline = Some(now_ms.saturating_add(2_500));
                } else if out.input == Input::Clear {
                    out.tx = self.host.resync(reply).unwrap_or(0);
                }
            }
            _ => {}
        }
        Ok(out)
    }
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}
