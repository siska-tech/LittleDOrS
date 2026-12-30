#![no_std]

use littledors_sdk::{self as abi, vfs};
pub use abi::usbfile::wire::*;

pub const MAGIC: &[u8; 4] = b"LDUF";
pub const VERSION: u8 = 1;
pub const HEADER: usize = 20;
pub const FRAME: usize = HEADER + MAX_PAYLOAD + 4;

pub const HELLO: u8 = 1;
pub const GET_CAPABILITIES: u8 = 2;
pub const GET_DEVICE_INFO: u8 = 3;
pub const LIST_VOLUMES: u8 = 4;
pub const LIST_DIR: u8 = 5;
pub const STAT: u8 = 6;
pub const OPEN_READ: u8 = 7;
pub const READ: u8 = 8;
pub const CLOSE: u8 = 9;
pub const RENAME: u8 = 16;
pub const GET_SPACE: u8 = 17;
pub const DISCONNECT: u8 = 19;

pub const VERSION_ERROR: u16 = 2;
pub const CRC_ERROR: u16 = 3;
pub const STALE_SESSION: u16 = 4;
pub const SEQUENCE: u16 = 5;
pub const UNSUPPORTED: u16 = 11;

const READ_OPERATIONS: u32 = ((1 << CLOSE) - 1) | (7 << (GET_SPACE - 1));
const UPLOAD_OPERATIONS: u32 = 15 << (BEGIN_WRITE - 1);

pub fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(!0, bytes)
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// Bounds are checked before the VFS resolver can canonicalize the path.
fn path(bytes: &[u8]) -> Result<&[u8], u16> {
    if bytes.len() > MAX_PATH {
        return Err(TOO_LARGE);
    }
    let name = core::str::from_utf8(bytes).map_err(|_| INVALID)?;
    let rest = name.strip_prefix('/').ok_or(INVALID)?;
    if name
        .bytes()
        .any(|b| b < 32 || matches!(b, 127 | b'\\' | b':'))
        || (!rest.is_empty() && rest.split('/').any(|part| matches!(part, "" | "." | "..")))
    {
        return Err(INVALID);
    }
    Ok(bytes)
}

fn filesystem_error(error: i32) -> u16 {
    match error {
        abi::INVALID => INVALID,
        abi::BUSY | abi::NO_RESOURCE => BUSY,
        abi::NOT_FOUND => NOT_FOUND,
        abi::UNSUPPORTED => UNSUPPORTED,
        _ => IO,
    }
}

pub trait Backend {
    fn vfs(&mut self, operation: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32>;

    fn write_mode(&mut self) -> bool {
        false
    }

    fn submit_write(&mut self, _: &[u8]) -> Result<(), u16> {
        Err(READ_ONLY)
    }

    fn poll_write(&mut self, _: &mut [u8]) -> Option<Result<usize, u16>> {
        Some(Err(IO))
    }
}

pub enum Ingest {
    More,
    Reply,
    Pending,
    Broken,
}

#[derive(Clone, Copy)]
struct Request {
    operation: u8,
    generation: u32,
    id: u32,
}

pub struct Session {
    generation: u32,
    board: u8,
    last_id: u32,
    last_crc: u32,
    last_size: usize,
    negotiated: bool,
    connected: bool,
    handle: Option<[u8; 8]>,
    read_crc: u32,
    received: usize,
    reply_size: usize,
    sent: usize,
    pending: Option<Request>,
    rx: [u8; FRAME],
    tx: [u8; FRAME],
}

impl Session {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            board: 0,
            last_id: 0,
            last_crc: 0,
            last_size: 0,
            negotiated: false,
            connected: false,
            handle: None,
            read_crc: !0,
            received: 0,
            reply_size: 0,
            sent: 0,
            pending: None,
            rx: [0; FRAME],
            tx: [0; FRAME],
        }
    }

    pub fn start(&mut self, generation: u32, board: u8) {
        self.generation = generation;
        self.board = board;
        self.last_id = 0;
        self.negotiated = false;
        self.connected = true;
        self.handle = None;
        self.received = 0;
        self.reply_size = 0;
        self.sent = 0;
        self.pending = None;
    }

    pub fn end(&mut self) {
        self.connected = false;
        self.handle = None;
        self.received = 0;
        self.reply_size = 0;
        self.sent = 0;
        self.pending = None;
    }

    pub fn disconnected(&self) -> bool {
        !self.connected
    }

    pub fn take(&mut self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.reply_size - self.sent);
        output[..count].copy_from_slice(&self.tx[self.sent..self.sent + count]);
        self.sent += count;
        count
    }

    pub fn ingest(&mut self, packet: &[u8], backend: &mut impl Backend) -> Ingest {
        if self.pending.is_some() {
            return Ingest::Broken;
        }
        let Some(target) = self.rx.get_mut(self.received..self.received + packet.len()) else {
            return Ingest::Broken;
        };
        target.copy_from_slice(packet);
        self.received += packet.len();
        if self.received < HEADER {
            return Ingest::More;
        }
        let payload_size = usize::from(u16_at(&self.rx, 16));
        let end = HEADER + payload_size;
        if &self.rx[..4] != MAGIC || payload_size > MAX_PAYLOAD || self.received > end + 4 {
            return Ingest::Broken;
        }
        if self.received < end + 4 {
            return Ingest::More;
        }
        self.received = 0;
        let request = Request {
            operation: self.rx[5],
            generation: u32_at(&self.rx, 8),
            id: u32_at(&self.rx, 12),
        };
        let checksum = u32_at(&self.rx, end);
        let error = if checksum != crc32(&self.rx[..end]) {
            CRC_ERROR
        } else if self.rx[4] != VERSION {
            VERSION_ERROR
        } else if request.operation & 0x80 != 0
            || u16_at(&self.rx, 6) != 0
            || u16_at(&self.rx, 18) != 0
        {
            INVALID
        } else {
            0
        };
        // Retain only the last reply. Invalid or out-of-order frames close the
        // session after an error so they can never overwrite its replay record.
        if error != 0 {
            return self.reject(request, error);
        }
        if self.last_id != 0
            && request.id == self.last_id
            && checksum == self.last_crc
            && end == self.last_size
            && (request.generation == self.generation
                || (request.operation == HELLO && request.id == 1 && request.generation == 0))
        {
            self.sent = 0;
            return Ingest::Reply;
        }
        let generation = if request.operation == HELLO && !self.negotiated {
            0
        } else {
            self.generation
        };
        if request.generation != generation || (!self.negotiated && request.operation != HELLO) {
            return self.reject(request, STALE_SESSION);
        }
        if self.last_id.checked_add(1) != Some(request.id) {
            return self.reject(request, SEQUENCE);
        }
        self.last_id = request.id;
        self.last_crc = checksum;
        self.last_size = end;
        let cancel_write = request.operation == CANCEL && end == HEADER && self.handle.is_none();
        if (matches!(request.operation, BEGIN_WRITE..=ABORT_WRITE) || cancel_write) && backend.write_mode() {
            // Prefix the original payload with the already validated opcode.
            self.rx[HEADER - 1] = request.operation;
            match backend.submit_write(&self.rx[HEADER - 1..end]) {
                Ok(()) => {
                    self.pending = Some(request);
                    return Ingest::Pending;
                }
                Err(error) => {
                    self.reply(request, Err(error));
                    return Ingest::Reply;
                }
            }
        }
        let result = self.operation(request.operation, end, backend);
        self.reply(request, result);
        Ingest::Reply
    }

    pub fn resume_write(&mut self, backend: &mut impl Backend) -> bool {
        let Some(request) = self.pending else { return true; };
        let Some(result) = backend.poll_write(&mut self.tx[HEADER..HEADER + 8]) else {
            return false;
        };
        self.pending = None;
        self.reply(request, result.and_then(|len| if len <= 8 { Ok(len) } else { Err(IO) }));
        true
    }

    fn reject(&mut self, request: Request, error: u16) -> Ingest {
        self.connected = false;
        self.reply(request, Err(error));
        Ingest::Reply
    }

    fn reply(&mut self, request: Request, result: Result<usize, u16>) {
        let (length, error) = match result {
            Ok(length) => (length, 0),
            Err(error) => (0, error),
        };
        self.tx[..4].copy_from_slice(MAGIC);
        self.tx[4] = VERSION;
        self.tx[5] = request.operation | 0x80;
        self.tx[6..8].copy_from_slice(&error.to_le_bytes());
        self.tx[8..12].copy_from_slice(&self.generation.to_le_bytes());
        self.tx[12..16].copy_from_slice(&request.id.to_le_bytes());
        self.tx[16..18].copy_from_slice(&(length as u16).to_le_bytes());
        self.tx[18..20].fill(0);
        let end = HEADER + length;
        let checksum = crc32(&self.tx[..end]);
        self.tx[end..end + 4].copy_from_slice(&checksum.to_le_bytes());
        self.reply_size = end + 4;
        self.sent = 0;
    }

    fn operation(&mut self, op: u8, end: usize, backend: &mut impl Backend) -> Result<usize, u16> {
        let input = &self.rx[HEADER..end];
        let output = &mut self.tx[HEADER..HEADER + MAX_PAYLOAD];
        let mut call = |op, input: &[u8], output: &mut [u8]| {
            backend.vfs(op, input, output).map_err(filesystem_error)
        };
        match op {
            HELLO if !self.negotiated => {
                if input.len() != 2 || input[0] == 0 || input[0] > VERSION || input[1] < VERSION {
                    self.connected = false;
                    return Err(VERSION_ERROR);
                }
                self.negotiated = true;
                output[0] = VERSION;
                Ok(1)
            }
            GET_CAPABILITIES if input.is_empty() => {
                let writable = backend.write_mode();
                output[0] = if writable { 2 } else { 1 };
                let operations = READ_OPERATIONS | if writable { UPLOAD_OPERATIONS } else { 0 };
                output[1..5].copy_from_slice(&operations.to_le_bytes());
                output[5..7].copy_from_slice(&(CHUNK as u16).to_le_bytes());
                output[7..9].copy_from_slice(&(MAX_PATH as u16).to_le_bytes());
                output[9..13].copy_from_slice(&MAX_FILE.to_le_bytes());
                Ok(13)
            }
            GET_DEVICE_INFO if input.is_empty() => {
                output[..2].copy_from_slice(&[self.board, 1]); // board, CDC ACM
                Ok(2)
            }
            LIST_VOLUMES if input.is_empty() => {
                call(abi::usbfile::VOLUMES, input, &mut output[..1])
            }
            LIST_DIR => {
                if input.len() < 5 || u32_at(input, 0) > 65535 {
                    return Err(INVALID);
                }
                path(&input[4..])?;
                let count = call(vfs::READDIR, input, output)?;
                if count != 0 {
                    output[1] = vfs::READ_ONLY;
                }
                Ok(count)
            }
            STAT => {
                let count = call(vfs::STAT, path(input)?, output)?;
                output[1] = vfs::READ_ONLY;
                Ok(count)
            }
            OPEN_READ => {
                if self.handle.is_some() {
                    return Err(BUSY);
                }
                let input = path(input)?;
                call(vfs::STAT, input, &mut output[6..12])?;
                if output[6] != vfs::FILE {
                    return Err(INVALID);
                }
                if u32_at(output, 8) > MAX_FILE {
                    return Err(TOO_LARGE);
                }
                call(vfs::OPEN, input, &mut output[..8])?;
                self.handle = Some(output[..8].try_into().unwrap());
                self.read_crc = !0;
                Ok(12)
            }
            READ if input.len() == 10 => {
                if self.handle.as_ref().map(|h| &h[..]) != Some(&input[..8]) {
                    return Err(STALE_HANDLE);
                }
                let count = usize::from(u16_at(input, 8));
                if count == 0 || count > CHUNK {
                    return Err(INVALID);
                }
                let read = call(vfs::READ, &input[..8], &mut output[..count]).map_err(|error| {
                    if error == INVALID {
                        STALE_HANDLE
                    } else {
                        error
                    }
                })?;
                self.read_crc = crc32_update(self.read_crc, &output[..read]);
                Ok(read)
            }
            CLOSE if input.len() == 8 => {
                if self.handle.as_ref().map(|h| &h[..]) != Some(input) {
                    return Err(STALE_HANDLE);
                }
                call(vfs::CLOSE, input, &mut [])?;
                self.handle = None;
                output[..4].copy_from_slice(&(!self.read_crc).to_le_bytes());
                Ok(4)
            }
            BEGIN_WRITE..=RENAME => Err(READ_ONLY),
            GET_SPACE if matches!(input, [1 | 2 | 4]) => {
                call(abi::usbfile::SPACE, input, &mut output[..9])
            }
            CANCEL if input.is_empty() => {
                if let Some(handle) = self.handle {
                    let result = call(vfs::CLOSE, &handle, &mut []);
                    if !matches!(result, Ok(_) | Err(INVALID)) {
                        return result;
                    }
                    self.handle = None;
                }
                Ok(0)
            }
            DISCONNECT if input.is_empty() => {
                self.connected = false;
                Ok(0)
            }
            HELLO..=DISCONNECT => Err(INVALID),
            _ => Err(UNSUPPORTED),
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}
