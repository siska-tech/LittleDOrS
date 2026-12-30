use crate::REPLY_MAX;

pub const REQUEST_MAX: usize = 128;
pub const VERSION: u8 = 1;
pub const UNSUPPORTED: u8 = 2;
pub const INVALID: u8 = 3;
pub const IO: u8 = 7;
pub const BUSY: u8 = 9;
pub const READ_ONLY: u8 = 11;
pub const STALE: u8 = 13;
const HEADER: usize = 8;
const REPLY_HEADER: usize = 9;
pub const BODY_MAX: usize = REPLY_MAX - REPLY_HEADER;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub block_size: u16,
    pub total: u16,
    pub used: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command<'a> {
    Open { flags: u8, path: &'a [u8] },
    Close(u8),
    Read { handle: u8, offset: u32, count: u8 },
    Seek { handle: u8, offset: u32 },
    Stat(&'a [u8]),
    OpenDir(&'a [u8]),
    ReadDir(u8),
    CloseDir(u8),
    Hash(&'a [u8]),
}

pub trait Backend {
    fn geometry(&mut self) -> Result<Option<Geometry>, u8>;
    fn reset_handles(&mut self);
    /// Return the number of initialized reply bytes, or a nonzero status.
    fn execute(&mut self, command: Command<'_>, output: &mut [u8; BODY_MAX]) -> Result<usize, u8>;
}

pub struct Session {
    prefix: u16,
    counter: u16,
    current: u32,
    sequence: u16,
    request: [u8; REQUEST_MAX],
    request_length: usize,
    reply: [u8; REPLY_MAX],
    reply_length: usize,
}

impl Session {
    pub const fn new(prefix: u16) -> Self {
        Self {
            prefix,
            counter: 0,
            current: 0,
            sequence: 0,
            request: [0; REQUEST_MAX],
            request_length: 0,
            reply: [0; REPLY_MAX],
            reply_length: 0,
        }
    }

    pub fn invalidate(&mut self, backend: &mut impl Backend) {
        self.clear();
        backend.reset_handles();
    }

    /// Forget the current session and replay state while preserving the
    /// session ID counter. The owner must also discard all open handles.
    pub fn clear(&mut self) {
        self.current = 0;
        self.sequence = 0;
        self.request_length = 0;
        self.reply_length = 0;
    }

    pub fn handle(
        &mut self,
        request: &[u8],
        output: &mut [u8; REPLY_MAX],
        backend: &mut impl Backend,
    ) -> usize {
        let [major, operation, a, b, c, d, low, high, body @ ..] = request else {
            return 0;
        };
        output[..HEADER].copy_from_slice(&request[..HEADER]);
        let session = u32::from_le_bytes([*a, *b, *c, *d]);
        let sequence = u16::from_le_bytes([*low, *high]);
        let result = if request.len() > REQUEST_MAX {
            Err(INVALID)
        } else if *major != 1 {
            Err(VERSION)
        } else if *operation == 1 {
            self.info(
                session,
                sequence,
                body,
                &mut output[REPLY_HEADER..],
                backend,
            )
        } else if self.current == 0 || self.current != session {
            Err(STALE)
        } else if &self.request[..self.request_length] == request {
            output[..self.reply_length].copy_from_slice(&self.reply[..self.reply_length]);
            return self.reply_length;
        } else if sequence <= self.sequence {
            Err(INVALID)
        } else {
            self.sequence = sequence;
            let result = decode(*operation, body).and_then(|command| {
                let mut bytes = [0; BODY_MAX];
                let length = backend.execute(command, &mut bytes)?;
                if length > BODY_MAX {
                    return Err(IO);
                }
                output[REPLY_HEADER..REPLY_HEADER + length].copy_from_slice(&bytes[..length]);
                Ok(length)
            });
            let length = reply(result, output);
            self.request_length = request.len();
            self.request[..self.request_length].copy_from_slice(request);
            self.reply_length = length;
            self.reply[..length].copy_from_slice(&output[..length]);
            return length;
        };
        reply(result, output)
    }

    fn info(
        &mut self,
        session: u32,
        sequence: u16,
        request: &[u8],
        output: &mut [u8],
        backend: &mut impl Backend,
    ) -> Result<usize, u8> {
        if session != 0 || sequence == 0 || !request.is_empty() {
            return Err(INVALID);
        }
        let next = self.counter.checked_add(1).ok_or(BUSY)?;
        let geometry = backend.geometry()?;
        self.invalidate(backend);
        self.counter = next;
        self.current = (u32::from(self.prefix) << 16) | u32::from(next);
        output[..4].copy_from_slice(&self.current.to_le_bytes());
        output[4] = 0;
        let caps = if geometry.is_some() { 7_u32 } else { 5 };
        output[5..9].copy_from_slice(&caps.to_le_bytes());
        output[9..11].copy_from_slice(&[REQUEST_MAX as u8, REPLY_MAX as u8]);
        output[11..17].fill(0);
        if let Some(geometry) = geometry {
            output[11..13].copy_from_slice(&geometry.block_size.to_le_bytes());
            output[13..15].copy_from_slice(&geometry.total.to_le_bytes());
            output[15..17].copy_from_slice(&geometry.used.to_le_bytes());
        }
        Ok(17)
    }
}

fn reply(result: Result<usize, u8>, output: &mut [u8; REPLY_MAX]) -> usize {
    match result {
        Ok(length) => {
            output[HEADER] = 0;
            REPLY_HEADER + length
        }
        Err(status) => {
            output[HEADER] = if status == 0 { IO } else { status };
            REPLY_HEADER
        }
    }
}

fn path(body: &[u8]) -> Result<&[u8], u8> {
    match body {
        [length, bytes @ ..] if usize::from(*length) == bytes.len() => Ok(bytes),
        _ => Err(INVALID),
    }
}

fn decode(operation: u8, body: &[u8]) -> Result<Command<'_>, u8> {
    match (operation, body) {
        (0x02, [flags, rest @ ..]) => Ok(Command::Open {
            flags: *flags,
            path: path(rest)?,
        }),
        (0x03, [handle]) => Ok(Command::Close(*handle)),
        (0x04, [handle, a, b, c, d, count]) => Ok(Command::Read {
            handle: *handle,
            offset: u32::from_le_bytes([*a, *b, *c, *d]),
            count: *count,
        }),
        (0x06, [handle, a, b, c, d]) => Ok(Command::Seek {
            handle: *handle,
            offset: u32::from_le_bytes([*a, *b, *c, *d]),
        }),
        (0x07, body) => Ok(Command::Stat(path(body)?)),
        (0x08, body) => Ok(Command::OpenDir(path(body)?)),
        (0x09, [handle]) => Ok(Command::ReadDir(*handle)),
        (0x0a, [handle]) => Ok(Command::CloseDir(*handle)),
        (0x11, body) => Ok(Command::Hash(path(body)?)),
        (0x05 | 0x0b..=0x0e, _) => Err(READ_ONLY),
        (0x02..=0x0a, _) => Err(INVALID),
        _ => Err(UNSUPPORTED),
    }
}

pub trait PlatformBackend: Backend {
    fn boot_available(&self) -> bool;
    fn input_configuration(&mut self, mode: crate::link::Mode, kind: u8, payload: &[u8]);
}

/// Binds the protocol's DOS session and replay state to an OS backend.
pub struct WireResponder<B> {
    backend: B,
    session: Session,
}

impl<B: PlatformBackend> WireResponder<B> {
    pub const fn new(backend: B, session_prefix: u16) -> Self {
        Self {
            backend,
            session: Session::new(session_prefix),
        }
    }

    pub fn invalidate(&mut self) {
        self.session.invalidate(&mut self.backend);
    }
}

impl<B: PlatformBackend> crate::link::Responder for WireResponder<B> {
    fn boot_available(&self) -> bool {
        self.backend.boot_available()
    }

    fn invalidate_session(&mut self) {
        self.invalidate();
    }

    fn command(
        &mut self,
        mode: crate::link::Mode,
        request: &crate::Record,
        reply: &mut [u8; REPLY_MAX],
    ) -> usize {
        match request.kind {
            crate::v7::REQUEST => self
                .session
                .handle(request.payload(), reply, &mut self.backend),
            0x83 | 0x84 => {
                self.backend
                    .input_configuration(mode, request.kind, request.payload());
                0
            }
            _ => 0,
        }
    }
}
