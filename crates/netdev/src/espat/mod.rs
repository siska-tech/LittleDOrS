//! SocketOffload provider for an ESP32-C3 running ESP-AT v4.2.0.0.
//!
//! Session boundaries: AT responses carry no tag, so the Core generation can
//! never tell an old reply from a new one. The driver therefore keeps exactly
//! one command outstanding, treats any terminal reply without an outstanding
//! command as desynchronisation, and recovers only through a reset fence:
//! assert the modem reset (or send `AT+RST`), discard every byte until the
//! `ready` banner, re-run the configuration, and advance the modem epoch,
//! which invalidates every socket handle issued before.

pub mod parser;

use crate::contract::{Error, Lifecycle, Link, Phase, Result, Session};
use crate::power::{Hints, StopState};
use parser::{Event, Parser};

pub trait Uart {
    /// Non-blocking. `Err(Io)` reports a framing/overrun error: bytes were lost.
    fn read(&mut self, out: &mut [u8]) -> Result<usize>;
    /// Non-blocking, may accept fewer bytes (TX backpressure).
    fn write(&mut self, data: &[u8]) -> Result<usize>;
}

pub trait Pins {
    /// Drive the modem EN/RST line. `Err(Unsupported)` when the board has none.
    fn reset(&mut self, asserted: bool) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Tcp,
    Udp,
    Ssl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SocketId {
    pub index: u8,
    pub serial: u16,
    pub epoch: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SockState {
    Free,
    Connecting,
    Open,
    Closing,
    /// Closed by peer or by request; data already received stays readable.
    Closed,
    Failed(Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetEvent {
    FirmwareIdentified,
    LinkUp,
    LinkDown,
    Connected(u8),
    Closed(u8),
    Readable(u8),
    Sent(u8),
    ModemReset(u32),
    ModemFailed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub commands: u32,
    pub timeouts: u32,
    pub fences: u32,
    pub stale_discarded: u32,
    pub desync: u32,
    pub busy: u32,
    pub uart_errors: u32,
    pub rx_payload: u32,
    pub tx_payload: u32,
    pub uart_rx: u32,
    pub uart_tx: u32,
    pub events_lost: u32,
    pub rejoins: u32,
}

/// Timeouts in microseconds.
pub mod timeout {
    pub const RESET_PULSE: u64 = 20_000;
    pub const BOOT: u64 = 5_000_000;
    pub const BASIC: u64 = 2_000_000;
    pub const JOIN: u64 = 20_000_000;
    pub const START: u64 = 10_000_000;
    pub const PROMPT: u64 = 2_000_000;
    pub const SEND: u64 = 10_000_000;
    pub const RECV: u64 = 2_000_000;
    pub const CLOSE: u64 = 5_000_000;
    pub const BACKOFF_MIN: u64 = 1_000_000;
    pub const BACKOFF_MAX: u64 = 32_000_000;
}

/// Modem firmware accepted by this driver (AT+GMR `AT version:` prefix).
pub const FIRMWARE_PREFIX: &[u8] = b"AT version:4.";
pub const FIRMWARE_PINNED: &[u8] = b"AT version:4.2.0.0";
const MAX_FENCES: u8 = 3;
const RECV_CHUNK: usize = 256;
/// Worst case: `AT+CWJAP=` + quoted 32 B SSID + `,` + quoted 63 B passphrase,
/// every byte escaped, + CRLF = 9 + 66 + 1 + 128 + 2 = 206.
const CMD_BYTES: usize = 208;
const EVENTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Echo,
    Gmr,
    Mux,
    RecvType(u8),
    DInfo,
    Mode,
    Join,
    Start(u8),
    SendPrompt(u8),
    SendData(u8),
    SendDone(u8),
    Recv(u8),
    Close(u8),
    CloseAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modem {
    Off,
    ResetLow { until: u64 },
    Booting { deadline: u64 },
    Configuring,
    Idle,
    Failed,
}

struct Ring<const N: usize> {
    bytes: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Self { bytes: [0; N], head: 0, len: 0 }
    }
    fn free(&self) -> usize {
        N - self.len
    }
    fn push(&mut self, data: &[u8]) -> usize {
        let n = data.len().min(self.free());
        for &b in &data[..n] {
            self.bytes[(self.head + self.len) % N] = b;
            self.len += 1;
        }
        n
    }
    fn pop(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.len);
        for slot in &mut out[..n] {
            *slot = self.bytes[self.head];
            self.bytes[self.head] = 0;
            self.head = (self.head + 1) % N;
            self.len -= 1;
        }
        n
    }
    fn clear(&mut self) {
        self.bytes.fill(0);
        self.head = 0;
        self.len = 0;
    }
}

struct Sock<const RXB: usize> {
    state: SockState,
    serial: u16,
    proto: Proto,
    host: [u8; 64],
    host_len: u8,
    port: u16,
    rx: Ring<RXB>,
    /// Bytes buffered inside the modem (latest passive `+IPD` total).
    avail: u32,
    want_close: bool,
}

impl<const RXB: usize> Sock<RXB> {
    const fn new() -> Self {
        Self {
            state: SockState::Free,
            serial: 0,
            proto: Proto::Tcp,
            host: [0; 64],
            host_len: 0,
            port: 0,
            rx: Ring::new(),
            avail: 0,
            want_close: false,
        }
    }
    fn scrub(&mut self) {
        self.host.fill(0);
        self.host_len = 0;
        self.rx.clear();
        self.avail = 0;
        self.want_close = false;
    }
}

pub struct Driver<const SOCKETS: usize, const RXB: usize, const TXB: usize> {
    life: Lifecycle,
    modem: Modem,
    modem_epoch: u32,
    fences: u8,
    parser: Parser,
    out: [u8; CMD_BYTES],
    out_len: usize,
    out_pos: usize,
    outstanding: Option<(Cmd, u64)>,
    configure_next: u8,
    ssid: [u8; 32],
    ssid_len: u8,
    pass: [u8; 64],
    pass_len: u8,
    want_join: bool,
    join_at: u64,
    backoff: u64,
    close_all: bool,
    link: Link,
    socks: [Sock<RXB>; SOCKETS],
    tx: [u8; TXB],
    tx_len: usize,
    tx_pos: usize,
    tx_owner: Option<u8>,
    recv_len: u32,
    recv_want: u32,
    disarm: bool,
    events: [Option<NetEvent>; EVENTS],
    event_head: usize,
    firmware: [u8; 40],
    firmware_len: u8,
    firmware_ok: bool,
    rr: u8,
    hold: bool,
    failure: Option<Error>,
    pub stats: Stats,
}

fn printable(b: u8) -> bool {
    (0x20..=0x7e).contains(&b)
}

struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
    ok: bool,
}

impl Writer<'_> {
    fn bytes(&mut self, data: &[u8]) -> &mut Self {
        if self.len + data.len() > self.buf.len() {
            self.ok = false;
        } else {
            self.buf[self.len..self.len + data.len()].copy_from_slice(data);
            self.len += data.len();
        }
        self
    }
    fn num(&mut self, mut value: u32) -> &mut Self {
        let mut digits = [0u8; 10];
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        self.bytes(&digits[i..])
    }
    /// Quoted AT string. ESP-AT escapes `"`, `,` and `\` with a backslash.
    fn quoted(&mut self, data: &[u8]) -> &mut Self {
        self.bytes(b"\"");
        for &b in data {
            if matches!(b, b'"' | b',' | b'\\') {
                self.bytes(&[b'\\', b]);
            } else {
                self.bytes(&[b]);
            }
        }
        self.bytes(b"\"")
    }
}

impl<const SOCKETS: usize, const RXB: usize, const TXB: usize> Driver<SOCKETS, RXB, TXB> {
    pub const fn new() -> Self {
        Self {
            life: Lifecycle::new(),
            modem: Modem::Off,
            modem_epoch: 0,
            fences: 0,
            parser: Parser::new(),
            out: [0; CMD_BYTES],
            out_len: 0,
            out_pos: 0,
            outstanding: None,
            configure_next: 0,
            ssid: [0; 32],
            ssid_len: 0,
            pass: [0; 64],
            pass_len: 0,
            want_join: false,
            join_at: 0,
            backoff: timeout::BACKOFF_MIN,
            close_all: false,
            link: Link::Down,
            socks: [const { Sock::new() }; SOCKETS],
            tx: [0; TXB],
            tx_len: 0,
            tx_pos: 0,
            tx_owner: None,
            recv_len: 0,
            recv_want: 0,
            disarm: false,
            events: [None; EVENTS],
            event_head: 0,
            firmware: [0; 40],
            firmware_len: 0,
            firmware_ok: false,
            rr: 0,
            hold: false,
            failure: None,
            stats: Stats {
                commands: 0,
                timeouts: 0,
                fences: 0,
                stale_discarded: 0,
                desync: 0,
                busy: 0,
                uart_errors: 0,
                rx_payload: 0,
                tx_payload: 0,
                uart_rx: 0,
                uart_tx: 0,
                events_lost: 0,
                rejoins: 0,
            },
        }
    }

    pub fn phase(&self) -> Phase {
        self.life.phase()
    }

    pub fn link(&self) -> Link {
        self.link
    }

    pub fn modem_epoch(&self) -> u32 {
        self.modem_epoch
    }

    pub fn modem_ready(&self) -> bool {
        self.modem == Modem::Idle
    }

    pub fn modem_failed(&self) -> bool {
        self.modem == Modem::Failed
    }

    /// Flash-window preparation: while held no new command is issued, so the
    /// only bytes the modem can send are URCs (passive receive mode).
    pub fn hold(&mut self, on: bool) {
        self.hold = on;
    }

    /// No command outstanding, no command bytes pending, no payload arriving.
    pub fn line_quiet(&self) -> bool {
        self.outstanding.is_none() && self.out_pos >= self.out_len && !self.parser.in_payload()
    }

    /// `AT version:` line from AT+GMR, once identified.
    pub fn firmware(&self) -> &[u8] {
        &self.firmware[..usize::from(self.firmware_len)]
    }

    /// START: take the modem through a reset fence and configure it. The
    /// lifecycle becomes Running when configuration completes in `step`.
    pub fn begin(&mut self, session: Session, now: u64, pins: &mut impl Pins) -> Result<()> {
        self.life.begin(session)?;
        self.fences = 0;
        self.failure = None;
        self.fence(now, pins, false);
        Ok(())
    }

    fn push_event(&mut self, event: NetEvent) {
        let slot = (self.event_head
            + self.events.iter().filter(|e| e.is_some()).count())
            % EVENTS;
        if self.events.iter().all(|e| e.is_some()) {
            // Events are hints; socket state stays authoritative.
            self.stats.events_lost += 1;
            return;
        }
        self.events[slot] = Some(event);
    }

    pub fn event(&mut self) -> Option<NetEvent> {
        let event = self.events[self.event_head].take()?;
        self.event_head = (self.event_head + 1) % EVENTS;
        Some(event)
    }

    /// Reset fence: everything before the next `ready` belongs to an old session.
    fn fence(&mut self, now: u64, pins: &mut impl Pins, counted: bool) {
        if counted {
            self.stats.fences += 1;
            self.fences += 1;
        }
        self.modem_epoch = self.modem_epoch.wrapping_add(1).max(1);
        self.life.advance_epoch();
        self.parser.reset();
        self.outstanding = None;
        self.out_len = 0;
        self.out_pos = 0;
        self.configure_next = 0;
        self.close_all = false;
        self.firmware_ok = false;
        self.tx_len = 0;
        self.tx_pos = 0;
        self.tx_owner = None;
        self.tx.fill(0);
        if self.link == Link::Up {
            self.push_event(NetEvent::LinkDown);
        }
        self.link = Link::Down;
        for sock in &mut self.socks {
            if sock.state != SockState::Free {
                sock.state = SockState::Failed(Error::Stale);
            }
            sock.avail = 0;
            sock.want_close = false;
        }
        if self.fences > MAX_FENCES {
            self.fail(Error::Timeout, pins);
            return;
        }
        if counted {
            self.push_event(NetEvent::ModemReset(self.modem_epoch));
        }
        match pins.reset(true) {
            Ok(()) => self.modem = Modem::ResetLow { until: now + timeout::RESET_PULSE },
            Err(_) => {
                // No reset line: software reset; the `ready` banner is still the fence.
                self.queue_raw(b"\r\nAT+RST\r\n");
                self.modem = Modem::Booting { deadline: now + timeout::BOOT };
            }
        }
        if self.want_join {
            self.join_at = now;
        }
    }

    /// The device is unavailable until the next START. The service itself
    /// finishes INIT so the OS and other services are unaffected, and every
    /// request reports `reason`.
    fn fail(&mut self, reason: Error, pins: &mut impl Pins) {
        self.modem = Modem::Failed;
        self.failure = Some(reason);
        let _ = pins.reset(true);
        self.push_event(NetEvent::ModemFailed);
        if self.life.phase() == Phase::Initializing
            && let Some(session) = self.life.session()
        {
            let _ = self.life.ready(session);
        }
    }

    /// Why the device is unavailable, if it is.
    pub fn failure(&self) -> Option<Error> {
        self.failure
    }

    fn queue_raw(&mut self, data: &[u8]) {
        self.out[..data.len()].copy_from_slice(data);
        self.out_len = data.len();
        self.out_pos = 0;
    }

    fn issue(&mut self, cmd: Cmd, now: u64, build: impl FnOnce(&mut Writer<'_>)) -> bool {
        let mut writer = Writer { buf: &mut self.out, len: 0, ok: true };
        build(&mut writer);
        writer.bytes(b"\r\n");
        if !writer.ok {
            return false;
        }
        self.out_len = writer.len;
        self.out_pos = 0;
        let limit = match cmd {
            Cmd::Join => timeout::JOIN,
            Cmd::Start(_) => timeout::START,
            Cmd::SendPrompt(_) => timeout::PROMPT,
            Cmd::Recv(_) => timeout::RECV,
            Cmd::Close(_) | Cmd::CloseAll => timeout::CLOSE,
            _ => timeout::BASIC,
        };
        self.outstanding = Some((cmd, now + limit));
        self.stats.commands += 1;
        if matches!(cmd, Cmd::SendPrompt(_)) {
            self.parser.arm_prompt(true);
        }
        true
    }

    pub fn join(&mut self, session: Session, ssid: &[u8], pass: &[u8]) -> Result<()> {
        self.life.admit(session)?;
        if let Some(reason) = self.failure {
            return Err(reason);
        }
        if ssid.is_empty()
            || ssid.len() > 32
            || pass.len() > 63
            || !ssid.iter().chain(pass).copied().all(printable)
        {
            return Err(Error::Invalid);
        }
        self.ssid.fill(0);
        self.pass.fill(0);
        self.ssid[..ssid.len()].copy_from_slice(ssid);
        self.pass[..pass.len()].copy_from_slice(pass);
        self.ssid_len = ssid.len() as u8;
        self.pass_len = pass.len() as u8;
        self.want_join = true;
        self.join_at = 0;
        self.backoff = timeout::BACKOFF_MIN;
        Ok(())
    }

    fn sock(&mut self, session: Session, id: SocketId) -> Result<&mut Sock<RXB>> {
        self.life.admit(session)?;
        if id.epoch != self.modem_epoch {
            return Err(Error::Stale);
        }
        let sock = self.socks.get_mut(usize::from(id.index)).ok_or(Error::Invalid)?;
        if sock.serial != id.serial || sock.state == SockState::Free {
            return Err(Error::Stale);
        }
        Ok(sock)
    }

    pub fn open(&mut self, session: Session, proto: Proto, host: &[u8], port: u16) -> Result<SocketId> {
        self.life.admit(session)?;
        // Hosts reach the modem inside a quoted AT argument: no escapes, no controls.
        if host.is_empty()
            || host.len() > 64
            || port == 0
            || !host.iter().all(|&b| printable(b) && !matches!(b, b'"' | b',' | b'\\'))
        {
            return Err(Error::Invalid);
        }
        if let Some(reason) = self.failure {
            return Err(reason);
        }
        if self.link == Link::Down || self.modem != Modem::Idle {
            return Err(Error::LinkDown);
        }
        let index = self
            .socks
            .iter()
            .position(|s| s.state == SockState::Free)
            .ok_or(Error::NoResource)?;
        let sock = &mut self.socks[index];
        sock.scrub();
        sock.serial = sock.serial.wrapping_add(1).max(1);
        sock.proto = proto;
        sock.host[..host.len()].copy_from_slice(host);
        sock.host_len = host.len() as u8;
        sock.port = port;
        sock.state = SockState::Connecting;
        Ok(SocketId {
            index: index as u8,
            serial: sock.serial,
            epoch: self.modem_epoch,
        })
    }

    pub fn state(&mut self, session: Session, id: SocketId) -> Result<SockState> {
        Ok(self.sock(session, id)?.state)
    }

    /// Copy into the single TX staging buffer. The bytes are committed: once
    /// the modem has prompted, they are sent even if the caller goes away.
    pub fn send(&mut self, session: Session, id: SocketId, data: &[u8]) -> Result<usize> {
        let state = self.sock(session, id)?.state;
        match state {
            SockState::Open => {}
            SockState::Connecting => return Err(Error::WouldBlock),
            SockState::Failed(e) => return Err(e),
            _ => return Err(Error::Closed),
        }
        if self.tx_owner.is_some() {
            return Err(Error::WouldBlock);
        }
        let n = data.len().min(TXB);
        if n == 0 {
            return Err(Error::Invalid);
        }
        self.tx[..n].copy_from_slice(&data[..n]);
        self.tx_len = n;
        self.tx_pos = 0;
        self.tx_owner = Some(id.index);
        Ok(n)
    }

    /// `true` when the staging buffer is free again (send credit).
    pub fn writable(&self) -> bool {
        self.tx_owner.is_none()
    }

    pub fn recv(&mut self, session: Session, id: SocketId, out: &mut [u8]) -> Result<usize> {
        let sock = self.sock(session, id)?;
        let n = sock.rx.pop(out);
        if n != 0 {
            return Ok(n);
        }
        match sock.state {
            SockState::Open | SockState::Connecting => Err(Error::WouldBlock),
            SockState::Failed(e) => Err(e),
            _ => Err(Error::Closed),
        }
    }

    pub fn close(&mut self, session: Session, id: SocketId) -> Result<()> {
        let sock = self.sock(session, id)?;
        match sock.state {
            SockState::Open | SockState::Connecting => {
                sock.want_close = true;
                sock.state = SockState::Closing;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Return a closed or failed handle. The link ID is reused only after the
    /// modem reported CLOSED or a reset fence erased it.
    pub fn release(&mut self, session: Session, id: SocketId) -> Result<()> {
        let sock = self.sock(session, id)?;
        match sock.state {
            SockState::Closed | SockState::Failed(_) => {
                sock.scrub();
                sock.state = SockState::Free;
                Ok(())
            }
            _ => Err(Error::WouldBlock),
        }
    }

    /// Cancel a request that has not reached the modem yet.
    pub fn cancel(&mut self, session: Session, id: SocketId) -> Result<()> {
        let issued = self.outstanding.is_some_and(|(cmd, _)| {
            matches!(cmd, Cmd::Start(i) | Cmd::SendPrompt(i) | Cmd::SendData(i) | Cmd::SendDone(i) if i == id.index)
        });
        let sock = self.sock(session, id)?;
        if sock.state == SockState::Connecting && !issued {
            sock.state = SockState::Failed(Error::Cancelled);
            return Ok(());
        }
        if self.tx_owner == Some(id.index) {
            if issued {
                return Err(Error::WouldBlock);
            }
            self.tx_owner = None;
            self.tx_len = 0;
            self.tx.fill(0);
            return Ok(());
        }
        Err(Error::WouldBlock)
    }

    pub fn hints(&self) -> Hints {
        let mut hints = Hints {
            link: self.link,
            tx_busy: self.tx_owner.is_some() || self.out_pos < self.out_len,
            rx_busy: self.parser.in_payload(),
            resetting: matches!(self.modem, Modem::ResetLow { .. } | Modem::Booting { .. } | Modem::Configuring),
            wake_request: self.events.iter().any(Option::is_some),
            stop: match self.life.phase() {
                Phase::Stopping => StopState::Stopping,
                Phase::Quarantined => StopState::Unconfirmed,
                Phase::Running | Phase::Initializing => StopState::Running,
                _ => StopState::Quiet,
            },
            ..Hints::default()
        };
        if let Some((_, deadline)) = self.outstanding {
            hints.earliest(deadline);
        }
        match self.modem {
            Modem::ResetLow { until } => hints.earliest(until),
            Modem::Booting { deadline } => hints.earliest(deadline),
            _ => {}
        }
        if self.want_join && self.link == Link::Down && self.join_at != 0 {
            hints.earliest(self.join_at);
        }
        hints
    }

    /// One bounded STEP. `budget` caps UART bytes read in this call.
    /// `io` is the exclusive UART + reset-pin lease of this driver.
    pub fn step<IO: Uart + Pins>(&mut self, now: u64, io: &mut IO, budget: usize) {
        if !matches!(self.life.phase(), Phase::Initializing | Phase::Running) {
            return;
        }
        match self.modem {
            Modem::ResetLow { until } if now >= until => {
                if io.reset(false).is_err() {
                    self.fail(Error::Io, io);
                    return;
                }
                self.modem = Modem::Booting { deadline: now + timeout::BOOT };
            }
            Modem::ResetLow { .. } | Modem::Failed | Modem::Off => return,
            Modem::Booting { deadline } if now >= deadline => {
                self.stats.timeouts += 1;
                self.fence(now, io, true);
                return;
            }
            _ => {}
        }
        // Drain pending output first (command or payload).
        self.flush(io);
        // Read a bounded number of bytes.
        let mut chunk = [0u8; 32];
        let mut read = 0;
        while read < budget {
            let want = chunk.len().min(budget - read);
            match io.read(&mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    read += n;
                    self.stats.uart_rx += n as u32;
                    if self.consume(now, &chunk[..n], io) {
                        return;
                    }
                }
                Err(_) => {
                    // Lost bytes: the reply stream can no longer be attributed.
                    self.stats.uart_errors += 1;
                    self.fence(now, io, true);
                    return;
                }
            }
        }
        if let Some((_, deadline)) = self.outstanding
            && now >= deadline
        {
            self.stats.timeouts += 1;
            self.fence(now, io, true);
            return;
        }
        if self.outstanding.is_none() && self.out_pos >= self.out_len && !self.hold {
            self.schedule(now);
            self.flush(io);
        }
    }

    fn flush(&mut self, uart: &mut impl Uart) {
        if self.out_pos < self.out_len {
            if let Ok(n) = uart.write(&self.out[self.out_pos..self.out_len]) {
                self.out_pos += n;
                self.stats.uart_tx += n as u32;
            }
        }
        if let Some((Cmd::SendData(index), _)) = self.outstanding
            && self.out_pos >= self.out_len
            && self.tx_owner == Some(index)
        {
            if let Ok(n) = uart.write(&self.tx[self.tx_pos..self.tx_len]) {
                self.tx_pos += n;
                self.stats.uart_tx += n as u32;
            }
            if self.tx_pos >= self.tx_len {
                let deadline = self.outstanding.map_or(0, |(_, d)| d);
                self.outstanding = Some((Cmd::SendDone(index), deadline));
            }
        }
    }

    /// Returns true when a fence happened (stop processing this chunk).
    fn consume(&mut self, now: u64, data: &[u8], pins: &mut impl Pins) -> bool {
        // The parser is moved out while its events are applied; parser
        // controls requested meanwhile are deferred to `disarm`.
        let mut parser = core::mem::take(&mut self.parser);
        let mut fenced = false;
        self.disarm = false;
        parser.feed(data, &mut |event| {
            if !fenced {
                fenced = self.on_event(now, event, pins);
            }
        });
        self.parser = parser;
        if fenced {
            self.parser.reset();
        } else if self.disarm {
            self.parser.arm_prompt(false);
        }
        fenced
    }

    fn on_event(&mut self, now: u64, event: Event<'_>, pins: &mut impl Pins) -> bool {
        // Before the banner every byte belongs to the previous modem session.
        if let Modem::Booting { .. } = self.modem {
            if event == Event::Ready {
                self.modem = Modem::Configuring;
                self.configure_next = 0;
            } else {
                self.stats.stale_discarded += 1;
            }
            return false;
        }
        match event {
            Event::Ready => {
                // Spontaneous reboot: all modem state is gone.
                self.stats.desync += 1;
                self.fence(now, pins, true);
                return true;
            }
            Event::Malformed | Event::Overflow => {
                self.stats.desync += 1;
                self.fence(now, pins, true);
                return true;
            }
            Event::WifiConnected => {}
            Event::WifiGotIp => {
                if self.link == Link::Down {
                    self.link = Link::Up;
                    self.backoff = timeout::BACKOFF_MIN;
                    self.push_event(NetEvent::LinkUp);
                }
            }
            Event::WifiDisconnect => {
                if self.link == Link::Up {
                    self.link = Link::Down;
                    self.life.advance_epoch();
                    self.push_event(NetEvent::LinkDown);
                    for sock in &mut self.socks {
                        if !matches!(sock.state, SockState::Free | SockState::Closed) {
                            sock.state = SockState::Failed(Error::LinkDown);
                        }
                    }
                    self.close_all = true;
                    if self.want_join {
                        self.join_at = now + self.backoff;
                        self.backoff = (self.backoff * 2).min(timeout::BACKOFF_MAX);
                        self.stats.rejoins += 1;
                    }
                }
            }
            Event::Connect(id) => {
                if let Some(sock) = self.socks.get_mut(usize::from(id))
                    && sock.state == SockState::Connecting
                {
                    sock.state = SockState::Open;
                    self.push_event(NetEvent::Connected(id));
                }
            }
            Event::Closed(id) => {
                if let Some(sock) = self.socks.get_mut(usize::from(id))
                    && !matches!(sock.state, SockState::Free)
                {
                    if !matches!(sock.state, SockState::Failed(_)) {
                        sock.state = SockState::Closed;
                    }
                    sock.avail = 0;
                    sock.want_close = false;
                    self.push_event(NetEvent::Closed(id));
                }
            }
            Event::Ipd { link, len } => {
                if let Some(sock) = self.socks.get_mut(usize::from(link)) {
                    sock.avail = len;
                }
            }
            Event::Busy => {
                self.stats.busy += 1;
            }
            Event::RecvBegin { len } => {
                self.recv_len = len;
            }
            Event::Data(bytes) => {
                if let Some((Cmd::Recv(index), _)) = self.outstanding {
                    let sock = &mut self.socks[usize::from(index)];
                    // The parser only admitted `len <= granted credit <= free`.
                    let pushed = sock.rx.push(bytes);
                    self.stats.rx_payload += pushed as u32;
                } else {
                    self.stats.desync += 1;
                    self.fence(now, pins, true);
                    return true;
                }
            }
            Event::RecvEnd => {}
            Event::Line(line) => {
                if matches!(self.outstanding, Some((Cmd::Gmr, _))) && line.starts_with(b"AT version:") {
                    let n = line.len().min(self.firmware.len());
                    self.firmware[..n].copy_from_slice(&line[..n]);
                    self.firmware_len = n as u8;
                    self.firmware_ok = line.starts_with(FIRMWARE_PREFIX);
                }
            }
            Event::Prompt => {
                if let Some((Cmd::SendPrompt(index), _)) = self.outstanding {
                    self.outstanding = Some((Cmd::SendData(index), now + timeout::SEND));
                } else {
                    self.stats.desync += 1;
                    self.fence(now, pins, true);
                    return true;
                }
            }
            Event::Ok | Event::Error | Event::SendOk | Event::SendFail => {
                return self.complete(now, event, pins);
            }
        }
        false
    }

    fn complete(&mut self, now: u64, event: Event<'_>, pins: &mut impl Pins) -> bool {
        let Some((cmd, _)) = self.outstanding else {
            // A terminal reply nobody is waiting for: the channel is not in step.
            self.stats.desync += 1;
            self.fence(now, pins, true);
            return true;
        };
        let ok = event == Event::Ok;
        match (cmd, event) {
            (Cmd::SendPrompt(_), Event::Ok) => return false, // OK precedes '>'
            (Cmd::SendDone(index), Event::SendOk | Event::SendFail) => {
                self.disarm = true;
                self.tx.fill(0);
                self.tx_len = 0;
                self.tx_owner = None;
                if event == Event::SendOk {
                    self.stats.tx_payload += self.tx_pos as u32;
                    self.push_event(NetEvent::Sent(index));
                } else if let Some(sock) = self.socks.get_mut(usize::from(index)) {
                    sock.state = SockState::Failed(Error::Io);
                }
                self.outstanding = None;
                return false;
            }
            (Cmd::SendData(_) | Cmd::SendDone(_), Event::Ok) => return false,
            (Cmd::SendPrompt(index) | Cmd::SendData(index) | Cmd::SendDone(index), _) => {
                self.disarm = true;
                self.tx.fill(0);
                self.tx_len = 0;
                self.tx_owner = None;
                if let Some(sock) = self.socks.get_mut(usize::from(index)) {
                    sock.state = SockState::Failed(Error::Io);
                }
            }
            (Cmd::Echo | Cmd::Mux | Cmd::RecvType(_) | Cmd::DInfo | Cmd::Mode, _) => {
                if !ok {
                    self.fence(now, pins, true);
                    return true;
                }
                self.configure_next += 1;
            }
            (Cmd::Gmr, _) => {
                if !ok || !self.firmware_ok {
                    // Unsupported firmware: the network stays unavailable, OS unaffected.
                    self.outstanding = None;
                    self.fail(Error::Firmware, pins);
                    return true;
                }
                self.push_event(NetEvent::FirmwareIdentified);
                self.configure_next += 1;
            }
            (Cmd::Join, _) => {
                if !ok {
                    self.join_at = now + self.backoff;
                    self.backoff = (self.backoff * 2).min(timeout::BACKOFF_MAX);
                    self.stats.rejoins += 1;
                } else if self.link == Link::Down {
                    // Some firmware prints GOT IP before OK; either order is accepted.
                    self.link = Link::Up;
                    self.push_event(NetEvent::LinkUp);
                }
            }
            (Cmd::Start(index), _) => {
                let sock = &mut self.socks[usize::from(index)];
                if ok && sock.state == SockState::Connecting {
                    sock.state = SockState::Open;
                    self.push_event(NetEvent::Connected(index));
                } else if !ok && sock.state == SockState::Connecting {
                    sock.state = SockState::Failed(Error::Io);
                }
            }
            (Cmd::Recv(index), _) => {
                let sock = &mut self.socks[usize::from(index)];
                // A short read proves the modem buffer drained. A full read
                // leaves at least one more probe, because a `+IPD` total that
                // raced with this read cannot be attributed.
                sock.avail = if self.recv_len < self.recv_want {
                    0
                } else {
                    sock.avail.saturating_sub(self.recv_len).max(1)
                };
                if self.recv_len != 0 {
                    self.push_event(NetEvent::Readable(index));
                }
                self.recv_len = 0;
            }
            (Cmd::Close(index), _) => {
                let sock = &mut self.socks[usize::from(index)];
                if sock.state == SockState::Closing {
                    sock.state = SockState::Closed;
                }
            }
            (Cmd::CloseAll, _) => {
                self.close_all = false;
            }
        }
        self.outstanding = None;
        false
    }

    fn schedule(&mut self, now: u64) {
        match self.modem {
            Modem::Configuring => {
                let step = self.configure_next;
                let sockets = SOCKETS as u8;
                let issued = match step {
                    0 => self.issue(Cmd::Echo, now, |w| {
                        w.bytes(b"ATE0");
                    }),
                    1 => self.issue(Cmd::Gmr, now, |w| {
                        w.bytes(b"AT+GMR");
                    }),
                    2 => self.issue(Cmd::Mux, now, |w| {
                        w.bytes(b"AT+CIPMUX=1");
                    }),
                    n if n >= 3 && n < 3 + sockets => {
                        let link = n - 3;
                        self.issue(Cmd::RecvType(link), now, |w| {
                            w.bytes(b"AT+CIPRECVTYPE=").num(u32::from(link)).bytes(b",1");
                        })
                    }
                    n if n == 3 + sockets => self.issue(Cmd::DInfo, now, |w| {
                        w.bytes(b"AT+CIPDINFO=0");
                    }),
                    n if n == 4 + sockets => self.issue(Cmd::Mode, now, |w| {
                        w.bytes(b"AT+CWMODE=1");
                    }),
                    _ => {
                        self.modem = Modem::Idle;
                        self.fences = 0;
                        if self.life.phase() == Phase::Initializing
                            && let Some(session) = self.life.session()
                        {
                            let _ = self.life.ready(session);
                        }
                        false
                    }
                };
                let _ = issued;
            }
            Modem::Idle => self.schedule_idle(now),
            _ => {}
        }
    }

    fn schedule_idle(&mut self, now: u64) {
        if self.close_all {
            self.issue(Cmd::CloseAll, now, |w| {
                w.bytes(b"AT+CIPCLOSE=5");
            });
            return;
        }
        if self.want_join && self.link == Link::Down && now >= self.join_at {
            let (ssid, pass) = (self.ssid, self.pass);
            let (sl, pl) = (usize::from(self.ssid_len), usize::from(self.pass_len));
            self.issue(Cmd::Join, now, |w| {
                w.bytes(b"AT+CWJAP=").quoted(&ssid[..sl]).bytes(b",").quoted(&pass[..pl]);
            });
            return;
        }
        if self.link == Link::Down {
            return;
        }
        // Round-robin across sockets: close, open, send, receive.
        for k in 0..SOCKETS {
            let index = (usize::from(self.rr) + k) % SOCKETS;
            let link = index as u8;
            let sock = &self.socks[index];
            let (want_close, state, avail, free) = (sock.want_close, sock.state, sock.avail, sock.rx.free());
            let (host, len, port, proto) = (sock.host, usize::from(sock.host_len), sock.port, sock.proto);
            let issued = if want_close {
                self.socks[index].want_close = false;
                self.issue(Cmd::Close(link), now, |w| {
                    w.bytes(b"AT+CIPCLOSE=").num(u32::from(link));
                })
            } else if state == SockState::Connecting {
                self.issue(Cmd::Start(link), now, |w| {
                    let kind: &[u8] = match proto {
                        Proto::Tcp => b"\"TCP\"",
                        Proto::Udp => b"\"UDP\"",
                        Proto::Ssl => b"\"SSL\"",
                    };
                    w.bytes(b"AT+CIPSTART=").num(u32::from(link)).bytes(b",").bytes(kind).bytes(b",")
                        .quoted(&host[..len]).bytes(b",").num(u32::from(port));
                })
            } else if state == SockState::Open && self.tx_owner == Some(link) && self.tx_pos == 0 {
                let len = self.tx_len as u32;
                self.issue(Cmd::SendPrompt(link), now, |w| {
                    w.bytes(b"AT+CIPSEND=").num(u32::from(link)).bytes(b",").num(len);
                })
            } else if matches!(state, SockState::Open | SockState::Closing) && avail != 0 && free != 0 {
                // Receive credit: never request more than the ring can hold.
                let want = (avail as usize).min(free).min(RECV_CHUNK) as u32;
                let issued = self.issue(Cmd::Recv(link), now, |w| {
                    w.bytes(b"AT+CIPRECVDATA=").num(u32::from(link)).bytes(b",").num(want);
                });
                if issued {
                    self.parser.grant(want);
                    self.recv_want = want;
                    self.recv_len = 0;
                }
                issued
            } else {
                false
            };
            if issued {
                self.rr = ((index + 1) % SOCKETS) as u8;
                return;
            }
        }
    }

    /// STOP. New requests fail with `Stopping`; the modem is held in reset so
    /// it emits nothing; staging, sockets and credentials are scrubbed. The
    /// caller releases the UART lease only after the Core confirms the line
    /// is quiet. Returns whether the provider side is quiet.
    pub fn stop(&mut self, session: Session, pins: &mut impl Pins) -> Result<bool> {
        self.life.stop(session)?;
        let reset = pins.reset(true);
        let quiet = match reset {
            Ok(()) => true,
            // No reset line: the next START fences with AT+RST/`ready`.
            Err(Error::Unsupported) => true,
            Err(_) => false,
        };
        self.parser.reset();
        self.outstanding = None;
        self.out.fill(0);
        self.out_len = 0;
        self.out_pos = 0;
        self.tx.fill(0);
        self.tx_len = 0;
        self.tx_pos = 0;
        self.tx_owner = None;
        self.ssid.fill(0);
        self.pass.fill(0);
        self.ssid_len = 0;
        self.pass_len = 0;
        self.want_join = false;
        for sock in &mut self.socks {
            sock.scrub();
            sock.state = SockState::Free;
        }
        self.events = [None; EVENTS];
        self.link = Link::Down;
        self.modem = Modem::Off;
        self.modem_epoch = self.modem_epoch.wrapping_add(1).max(1);
        self.life.stopped(session, quiet)?;
        Ok(quiet)
    }

    /// Provider state contains no secret or payload after STOP.
    pub fn is_scrubbed(&self) -> bool {
        self.ssid.iter().all(|&b| b == 0)
            && self.pass.iter().all(|&b| b == 0)
            && self.tx.iter().all(|&b| b == 0)
            && self.out.iter().all(|&b| b == 0)
            && self.socks.iter().all(|s| s.rx.len == 0 && s.rx.bytes.iter().all(|&b| b == 0) && s.state == SockState::Free)
    }
}

impl<const SOCKETS: usize, const RXB: usize, const TXB: usize> Default for Driver<SOCKETS, RXB, TXB> {
    fn default() -> Self {
        Self::new()
    }
}
