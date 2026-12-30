use crate::{Direction, Error, Record};

pub const REQUEST: u8 = 0xb0;
pub const REPLY: u8 = 0xf0;
pub const ENTER: u8 = 0x70;
pub const ENTERED: u8 = 0x71;
pub const LEAVE: u8 = 0x72;
pub const MAX_WIRE: usize = 330;

pub const fn direction(kind: u8, length: usize) -> Option<Direction> {
    match (kind, length) {
        (REQUEST, 0..=240) | (ENTER | LEAVE, 0) | (0x83, 7 | 8) | (0x84, 1) => {
            Some(Direction::ToXiao)
        }
        (REPLY, 0..=60) | (ENTERED, 180) | (0x01, 4) | (0x02, 3 | 36) | (0x03, 7) => {
            Some(Direction::ToCpu)
        }
        _ => None,
    }
}

fn checksum(crc: u16, byte: u8) -> u16 {
    let mut crc = crc ^ (u16::from(byte) << 8);
    for _ in 0..8 {
        crc = (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 };
    }
    crc
}

fn header(value: u8) -> [u8; 2] {
    [0xd0 | value >> 4, 0xd0 | (value & 15)]
}

pub fn encode(kind: u8, payload: &[u8], output: &mut [u8]) -> Result<usize, Error> {
    if direction(kind, payload.len()).is_none() {
        return Err(Error::Length);
    }
    if kind == ENTERED && payload.iter().any(|&byte| byte != 0) {
        return Err(Error::Frame);
    }
    let (start, alphabet, fields) = match kind {
        REQUEST => (0xfa, 0x80, 3),
        REPLY => (0xfb, 0x80, 3),
        _ => (0xfc, 0x20, 5),
    };
    let groups = (payload.len() * 8).div_ceil(6);
    let length = fields + groups + 5;
    let wire = output.get_mut(..length).ok_or(Error::Capacity)?;
    wire[0] = start;
    if start == 0xfc {
        wire[1..3].copy_from_slice(&header(kind));
    }
    wire[fields - 2..fields].copy_from_slice(&header(payload.len() as u8));
    for (index, symbol) in wire[fields..fields + groups].iter_mut().enumerate() {
        let source = index * 6;
        let high = u16::from(payload[source / 8]) << 8;
        let low = payload.get(source / 8 + 1).copied().unwrap_or(0);
        *symbol = alphabet | (((high | u16::from(low)) >> (10 - source % 8)) & 63) as u8;
    }
    let crc = payload.iter().copied().fold(
        checksum(checksum(0xffff, kind), payload.len() as u8),
        checksum,
    );
    for (index, symbol) in wire[fields + groups..length - 1].iter_mut().enumerate() {
        *symbol = 0xe0 | ((crc >> (12 - index * 4)) & 15) as u8;
    }
    wire[length - 1] = 0xfd;
    Ok(length)
}

#[derive(Clone, Copy)]
enum Phase {
    Hunt,
    TypeHigh,
    TypeLow,
    LengthHigh,
    LengthLow,
    Body,
    Crc(u8),
    End,
}

pub struct Decoder {
    receiver: Direction,
    phase: Phase,
    alphabet: u8,
    record: Record,
    crc: u16,
    wire_crc: u16,
    written: usize,
    tail: u16,
    bits: usize,
}

impl Decoder {
    pub const fn new(receiver: Direction) -> Self {
        Self {
            receiver,
            phase: Phase::Hunt,
            alphabet: 0,
            record: Record::empty(),
            crc: 0,
            wire_crc: 0,
            written: 0,
            tail: 0,
            bits: 0,
        }
    }

    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Hunt)
    }

    pub fn reset(&mut self) {
        self.phase = Phase::Hunt;
    }

    pub fn restart_symbol(&self, byte: u8) -> bool {
        matches!(
            (self.receiver, byte),
            (_, 0xfc) | (Direction::ToXiao, 0xfa) | (Direction::ToCpu, 0xfb)
        )
    }

    pub fn feed(&mut self, byte: u8) -> Result<Option<&Record>, Error> {
        if self.restart_symbol(byte) {
            let explicit_kind = byte == 0xfc;
            self.alphabet = if explicit_kind { 0x20 } else { 0x80 };
            self.record.kind = if byte == 0xfa { REQUEST } else { REPLY };
            self.phase = if explicit_kind {
                Phase::TypeHigh
            } else {
                Phase::LengthHigh
            };
            self.written = 0;
            self.wire_crc = 0;
            self.tail = 0;
            self.bits = 0;
            return Ok(None);
        }
        match self.advance(byte) {
            Ok(true) => Ok(Some(&self.record)),
            Ok(false) => Ok(None),
            Err(error) => {
                self.reset();
                Err(error)
            }
        }
    }

    fn advance(&mut self, byte: u8) -> Result<bool, Error> {
        let nibble = |base| {
            if byte & 0xf0 == base {
                Ok(byte & 15)
            } else {
                Err(Error::Frame)
            }
        };
        self.phase = match self.phase {
            Phase::Hunt => Phase::Hunt,
            Phase::TypeHigh => {
                self.record.kind = nibble(0xd0)? << 4;
                Phase::TypeLow
            }
            Phase::TypeLow => {
                self.record.kind |= nibble(0xd0)?;
                if matches!(self.record.kind, REQUEST | REPLY) {
                    return Err(Error::Frame);
                }
                Phase::LengthHigh
            }
            Phase::LengthHigh => {
                self.record.length = usize::from(nibble(0xd0)?) << 4;
                Phase::LengthLow
            }
            Phase::LengthLow => {
                self.record.length |= usize::from(nibble(0xd0)?);
                if direction(self.record.kind, self.record.length) != Some(self.receiver) {
                    return Err(Error::Length);
                }
                self.crc = checksum(checksum(0xffff, self.record.kind), self.record.length as u8);
                if self.record.length == 0 {
                    Phase::Crc(0)
                } else {
                    Phase::Body
                }
            }
            Phase::Body => {
                let symbol = byte.checked_sub(self.alphabet).filter(|&s| s < 64);
                self.tail = (self.tail << 6) | u16::from(symbol.ok_or(Error::Frame)?);
                self.bits += 6;
                if self.bits >= 8 {
                    self.bits -= 8;
                    let decoded = (self.tail >> self.bits) as u8;
                    if self.record.kind == ENTERED && decoded != 0 {
                        return Err(Error::Frame);
                    }
                    self.tail &= (1 << self.bits) - 1;
                    self.record.bytes[self.written] = decoded;
                    self.written += 1;
                    self.crc = checksum(self.crc, decoded);
                }
                if self.written == self.record.length {
                    if self.tail != 0 {
                        return Err(Error::Frame);
                    }
                    Phase::Crc(0)
                } else {
                    Phase::Body
                }
            }
            Phase::Crc(index) => {
                self.wire_crc = (self.wire_crc << 4) | u16::from(nibble(0xe0)?);
                if index == 3 {
                    Phase::End
                } else {
                    Phase::Crc(index + 1)
                }
            }
            Phase::End => {
                if byte != 0xfd {
                    return Err(Error::Frame);
                }
                if self.crc != self.wire_crc {
                    return Err(Error::Checksum);
                }
                self.reset();
                return Ok(true);
            }
        };
        Ok(false)
    }
}
