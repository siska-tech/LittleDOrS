use crate::{Direction, Error, Record};

pub const START: u8 = 0x7e;
pub const ACK: u8 = 0x06;
pub const NAK: u8 = 0x15;

fn checksum(crc: u8, byte: u8) -> u8 {
    let mut crc = crc ^ byte;
    for _ in 0..8 {
        crc = (crc << 1) ^ if crc & 0x80 != 0 { 7 } else { 0 };
    }
    crc
}

pub fn encode(
    direction: Direction,
    kind: u8,
    payload: &[u8],
    output: &mut [u8],
) -> Result<usize, Error> {
    if payload.len() > direction.limit() {
        return Err(Error::Length);
    }
    let end = payload.len() + 3;
    let frame = output.get_mut(..=end).ok_or(Error::Capacity)?;
    frame[0] = START;
    frame[1] = kind;
    frame[2] = payload.len() as u8;
    frame[3..end].copy_from_slice(payload);
    frame[end] = frame[1..end].iter().copied().fold(0, checksum);
    Ok(frame.len())
}

pub struct Decoder {
    direction: Direction,
    position: usize,
    crc: u8,
    record: Record,
}

impl Decoder {
    pub const fn new(direction: Direction) -> Self {
        Self {
            direction,
            position: 0,
            crc: 0,
            record: Record::empty(),
        }
    }

    pub fn active(&self) -> bool {
        self.position != 0
    }

    pub fn reset(&mut self) {
        self.position = 0;
    }

    pub fn feed(&mut self, byte: u8) -> Result<Option<&Record>, Error> {
        match self.position {
            0 => {
                if byte == START {
                    self.crc = 0;
                    self.position = 1;
                }
                return Ok(None);
            }
            1 => self.record.kind = byte,
            2 => {
                self.record.length = byte as usize;
                if self.record.length > self.direction.limit() {
                    self.reset();
                    return Err(Error::Length);
                }
            }
            index if index == self.record.length + 3 => {
                self.reset();
                return if byte == self.crc {
                    Ok(Some(&self.record))
                } else {
                    Err(Error::Checksum)
                };
            }
            index => self.record.bytes[index - 3] = byte,
        }
        self.position += 1;
        self.crc = checksum(self.crc, byte);
        Ok(None)
    }
}
