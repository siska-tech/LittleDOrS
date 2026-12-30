use crate::{Direction, Error, REPLY_MAX, Record, native, v7};

pub const SEND_MIN_US: u64 = 240;
pub const SEND_GUARD_US: u64 = 300;
pub const FRESH_US: u64 = 250_000;
pub const PARTIAL_US: u64 = 100_000;
pub const LEGACY_ACK_TIMEOUT_US: u64 = 800_000;
pub const OWNER_CAP_US: u64 = 24_000;
pub const CPU_FIFO: usize = 64;
pub const XIAO_FIFO: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rx {
    Empty,
    Byte(u8),
    Loss,
}

/// A turn samples time before RX, and writes at most one byte to a ready UART.
/// Implementations refund neither elapsed time nor bytes already queued.
pub trait Transport {
    fn now_us(&self) -> u64;
    fn receive(&mut self) -> Rx;
    fn try_send(&mut self, byte: u8) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Legacy,
    Protected,
}

pub trait Responder {
    /// Supply the boot-query vote and whether a compatible boot image exists.
    fn boot_available(&self) -> bool;

    /// Drop the protected DOS session, replay cache and open handles at a
    /// link boundary, even if the peer's old session ID is still in flight.
    fn invalidate_session(&mut self) {}

    /// Legacy BOOT/MENU reply, prefixed with its native type. Zero is silent.
    fn legacy_boot(&mut self, _request: &Record, _reply: &mut [u8; REPLY_MAX]) -> usize {
        0
    }

    /// Receives registered input configuration and returns bytes from a
    /// read-only DOS backend for admitted requests.
    fn command(&mut self, mode: Mode, request: &Record, reply: &mut [u8; REPLY_MAX]) -> usize;
}

struct Writer {
    bytes: [u8; v7::MAX_WIRE],
    length: usize,
    sent: usize,
    witness: Option<u64>,
    last: Option<u64>,
}

impl Writer {
    const fn new() -> Self {
        Self {
            bytes: [0; v7::MAX_WIRE],
            length: 0,
            sent: 0,
            witness: None,
            last: None,
        }
    }

    fn busy(&self) -> bool {
        self.sent < self.length
    }

    fn cancel(&mut self) {
        self.length = 0;
        self.sent = 0;
        self.last = None;
        self.witness = None;
    }

    fn prepare(&mut self, kind: u8, payload: &[u8], witness: Option<u64>) -> Result<(), Error> {
        let length = match witness {
            None => native::encode(Direction::ToCpu, kind, payload, &mut self.bytes)?,
            Some(_) => v7::encode(kind, payload, &mut self.bytes)?,
        };
        self.length = length;
        self.sent = 0;
        self.witness = witness;
        self.last = None;
        Ok(())
    }

    fn pump(&mut self, transport: &mut impl Transport) {
        if !self.busy() {
            return;
        }
        let now = transport.now_us();
        if self
            .witness
            .is_some_and(|w| now.saturating_sub(w) >= FRESH_US)
            || self
                .last
                .is_some_and(|last| now.saturating_sub(last) > SEND_GUARD_US)
        {
            self.cancel();
            return;
        }
        if self
            .last
            .is_some_and(|last| now.saturating_sub(last) < SEND_MIN_US)
        {
            return;
        }
        if transport.try_send(self.bytes[self.sent]) {
            self.sent += 1;
            if self.witness.is_some() {
                self.last = Some(now);
            }
        }
    }
}

/// Pure link state. Protected mode defaults off. The opt-in constructor is
/// intended for models with an independently implemented reset interlock.
pub struct Link {
    protected_enabled: bool,
    mode: Mode,
    legacy: native::Decoder,
    protected: v7::Decoder,
    writer: Writer,
    pending_boot_vote: Option<u8>,
    empty_before: Option<u64>,
    witness: Option<u64>,
    start: Option<u64>,
    discard_until_empty: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Link {
    pub const fn new(protected_enabled: bool) -> Self {
        Self {
            protected_enabled,
            mode: Mode::Legacy,
            legacy: native::Decoder::new(Direction::ToXiao),
            protected: v7::Decoder::new(Direction::ToXiao),
            writer: Writer::new(),
            pending_boot_vote: None,
            empty_before: None,
            witness: None,
            start: None,
            discard_until_empty: false,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Invalidate all software admissions. The caller must retire stale
    /// hardware TX and coordinate session/handle release across peer reset.
    pub fn reset(&mut self) {
        *self = Self::new(self.protected_enabled);
        self.discard_until_empty = true;
    }

    /// The platform observes a peer reset and retires any queued hardware TX
    /// before invoking this transition.
    pub fn peer_reset(&mut self, responder: &mut impl Responder) {
        self.reset();
        responder.invalidate_session();
    }

    pub fn poll(&mut self, transport: &mut impl Transport, responder: &mut impl Responder) {
        // A caller may turn repeatedly, but even sustained input leaves time
        // for TX. RX loss drains only bytes remaining after its observation.
        for _ in 0..=XIAO_FIFO {
            let now = transport.now_us();
            match transport.receive() {
                Rx::Empty => {
                    self.empty_before = Some(now);
                    self.discard_until_empty = false;
                    break;
                }
                Rx::Loss => {
                    if !self.discard_until_empty {
                        self.peer_reset(responder);
                    }
                }
                Rx::Byte(_) if self.discard_until_empty => {}
                Rx::Byte(byte) => self.receive(now, byte, responder),
            }
        }
        if !self.writer.busy()
            && let Some(vote) = self.pending_boot_vote.take()
        {
            let _ = self.writer.prepare(0xc2, &[vote], None);
        }
        self.writer.pump(transport);
    }

    fn receive(&mut self, now: u64, byte: u8, responder: &mut impl Responder) {
        if self
            .start
            .is_some_and(|start| now.saturating_sub(start) > PARTIAL_US)
        {
            self.legacy.reset();
            self.protected.reset();
            self.start = None;
            self.witness = None;
        }
        if self.legacy.active() || byte == native::START {
            if !self.legacy.active() {
                self.protected.reset();
                self.start = Some(now);
            }
            if let Ok(Some(record)) = self.legacy.feed(byte) {
                self.start = None;
                if let Some(command) = NativeCommand::parse(record) {
                    if self.mode == Mode::Protected
                        && command == NativeCommand::Boot
                        && record.kind != 0x81
                    {
                        return;
                    }
                    if self.mode == Mode::Protected || command == NativeCommand::BootQuery {
                        responder.invalidate_session();
                    }
                    self.mode = Mode::Legacy;
                    if self.writer.witness.is_some() {
                        self.writer.cancel();
                    }
                    match command {
                        NativeCommand::BootQuery => {
                            // Reserve C2 behind any frame already visible to
                            // the native parser.
                            self.pending_boot_vote = Some(u8::from(responder.boot_available()));
                        }
                        NativeCommand::Boot
                            if !self.writer.busy() && self.pending_boot_vote.is_none() =>
                        {
                            let mut reply = [0; REPLY_MAX];
                            let length = responder.legacy_boot(record, &mut reply);
                            if let Some([kind, payload @ ..]) = reply.get(..length) {
                                let _ = self.writer.prepare(*kind, payload, None);
                            } else if record.kind == 0x81 && responder.boot_available() {
                                let _ = self.writer.prepare(0xc1, &[2, 0, 1], None);
                            }
                        }
                        NativeCommand::Boot => {}
                        NativeCommand::InputConfiguration => {
                            responder.command(Mode::Legacy, record, &mut [0; REPLY_MAX]);
                        }
                    }
                }
            }
            return;
        }
        if !self.protected_enabled {
            return;
        }
        if self.protected.restart_symbol(byte) {
            self.start = Some(now);
            self.witness = self.empty_before;
        }
        let Ok(Some(record)) = self.protected.feed(byte) else {
            return;
        };
        self.start = None;
        let Some(witness) = self.witness.take() else {
            return;
        };
        if now.saturating_sub(witness) >= FRESH_US {
            return;
        }
        match record.kind {
            v7::LEAVE => {
                responder.invalidate_session();
                self.mode = Mode::Legacy;
                if self.writer.witness.is_some() {
                    self.writer.cancel();
                }
            }
            v7::ENTER if !self.writer.busy() && self.pending_boot_vote.is_none() => {
                responder.invalidate_session();
                self.mode = Mode::Protected;
                let _ = self.writer.prepare(v7::ENTERED, &[0; 180], Some(witness));
            }
            v7::REQUEST if self.mode == Mode::Protected && !self.writer.busy() => {
                let request = record.payload();
                if request.len() < 8 {
                    return;
                }
                let mut reply = [0; REPLY_MAX];
                let length = if request.len() > 128 || request[0] != 1 {
                    reply[..8].copy_from_slice(&request[..8]);
                    reply[8] = if request.len() > 128 { 3 } else { 1 };
                    9
                } else {
                    responder.command(Mode::Protected, record, &mut reply)
                };
                if let Some(payload) = reply.get(..length).filter(|_| length >= 9) {
                    let _ = self.writer.prepare(v7::REPLY, payload, Some(witness));
                }
            }
            0x83 | 0x84
                if self.mode == Mode::Protected && valid_input(record.kind, record.payload()) =>
            {
                responder.command(Mode::Protected, record, &mut [0; REPLY_MAX]);
            }
            _ => {}
        }
    }
}

fn valid_input(kind: u8, payload: &[u8]) -> bool {
    match (kind, payload) {
        (0x83, [enabled, 1, dl, dh, il, ih, 0, rest @ ..]) => {
            *enabled <= 1
                && matches!(rest, [] | [1])
                && (250..=2000).contains(&u16::from_le_bytes([*dl, *dh]))
                && (10..=500).contains(&u16::from_le_bytes([*il, *ih]))
        }
        (0x84, [enabled]) => *enabled <= 1,
        _ => false,
    }
}

#[derive(PartialEq, Eq)]
enum NativeCommand {
    BootQuery,
    Boot,
    InputConfiguration,
}

impl NativeCommand {
    fn parse(record: &Record) -> Option<Self> {
        match (record.kind, record.payload()) {
            (0x82, []) => Some(Self::BootQuery),
            (0x81, [b'K', b'6', b'5', 2, _])
            | (0xa0 | native::ACK | native::NAK, [])
            | (0xa1 | 0xa2, [_]) => Some(Self::Boot),
            (0x83 | 0x84, bytes) if valid_input(record.kind, bytes) => {
                Some(Self::InputConfiguration)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    Waiting,
    Advance,
    Retransmit,
    Abort,
}

/// Tracks the legacy DATA/END acknowledgement independently of frame encoding.
pub struct StopAndWait {
    start: u64,
    retries: u8,
    max_retries: u8,
    armed: bool,
}

impl StopAndWait {
    pub const fn new(max_retries: u8) -> Self {
        Self {
            start: 0,
            retries: 0,
            max_retries,
            armed: false,
        }
    }

    pub fn sent(&mut self, now: u64) {
        self.start = now;
        self.armed = true;
    }

    pub fn poll(&mut self, now: u64, reply: Option<u8>) -> Ack {
        if !self.armed {
            return Ack::Waiting;
        }
        if now.saturating_sub(self.start) >= LEGACY_ACK_TIMEOUT_US {
            self.armed = false;
            return Ack::Abort;
        }
        match reply {
            Some(native::ACK) => {
                self.retries = 0;
                self.armed = false;
                Ack::Advance
            }
            Some(native::NAK) if self.retries < self.max_retries => {
                self.retries += 1;
                self.armed = false;
                Ack::Retransmit
            }
            Some(native::NAK) => {
                self.armed = false;
                Ack::Abort
            }
            _ => Ack::Waiting,
        }
    }
}

/// Models the CPU-side rule: release after idle, or forcibly at the W1 cap.
pub fn owner_decision(since_assertion_us: u64, tx_idle: bool) -> Ack {
    if since_assertion_us >= OWNER_CAP_US {
        Ack::Abort
    } else if tx_idle {
        Ack::Advance
    } else {
        Ack::Waiting
    }
}
