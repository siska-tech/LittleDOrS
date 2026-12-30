//! LDJ1 reader. The window never owns more than one bucket fragment.
use littledors_sdk::{BUSY, INVALID, IO};

pub trait Media {
    fn validate(&mut self) -> Result<(), i32>;
    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32>;
}

#[derive(Clone, Copy)]
enum Stage {
    Idle,
    Header,
    Index,
    Records,
    Found,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Pending,
    Missing,
    Found,
}

pub struct Dictionary {
    stage: Stage,
    bytes: [u8; 512],
    used: usize,
    cursor: usize,
    base: u32,
    size: u32,
    index_end: u32,
    end: u32,
    previous_scalar: u32,
    previous_end: u32,
    span: Option<(u32, u32)>,
    previous_key: [u8; 49],
    previous_len: u8,
    matches: [u16; 8],
    count: u8,
    selected: u8,
    limit: u64,
    attempts: u8,
    busy: u8,
}

impl Dictionary {
    pub const fn new() -> Self {
        Self {
            stage: Stage::Idle,
            bytes: [0; 512],
            used: 0,
            cursor: 0,
            base: 0,
            size: 0,
            index_end: 0,
            end: 0,
            previous_scalar: 0,
            previous_end: 0,
            span: None,
            previous_key: [0; 49],
            previous_len: 0,
            matches: [0; 8],
            count: 0,
            selected: 0,
            limit: 0,
            attempts: 0,
            busy: 0,
        }
    }

    pub fn start(&mut self, size: u32, now: u64) {
        self.stop();
        self.size = size;
        self.end = size;
        self.base = 0;
        self.limit = now.saturating_add(750_000);
        self.attempts = 0;
        self.busy = 0;
        self.stage = Stage::Header;
    }

    pub fn stop(&mut self) {
        self.stage = Stage::Idle;
        self.used = 0;
        self.cursor = 0;
        self.count = 0;
        self.selected = 0;
        self.previous_len = 0;
        self.span = None;
    }

    fn need(&mut self, media: &mut impl Media, length: usize) -> Result<bool, i32> {
        if self.used - self.cursor >= length {
            return Ok(true);
        }
        self.bytes.copy_within(self.cursor..self.used, 0);
        self.base += self.cursor as u32;
        self.used -= self.cursor;
        self.cursor = 0;
        let offset = self.base + self.used as u32;
        let capacity = (self.end.checked_sub(offset).ok_or(INVALID)? as usize)
            .min(self.bytes.len() - self.used);
        if capacity == 0 || self.attempts == 64 {
            return Err(IO);
        }
        self.attempts += 1;
        match media.read_at(offset, &mut self.bytes[self.used..self.used + capacity]) {
            Ok(n @ 1..=512) if n <= capacity => {
                self.busy = 0;
                self.used += n;
                Ok(false)
            }
            Err(BUSY) if self.busy < 7 => {
                self.busy += 1;
                Ok(false)
            }
            Err(error) => Err(error),
            _ => Err(IO),
        }
    }

    pub fn step(&mut self, key: &str, media: &mut impl Media, now: u64) -> Result<Progress, i32> {
        if now >= self.limit {
            return Err(IO);
        }
        match media.validate() {
            Err(BUSY) if self.busy < 7 => {
                self.busy += 1;
                return Ok(Progress::Pending);
            }
            valid => valid?,
        }
        let first = key.chars().next().ok_or(INVALID)? as u32;
        match self.stage {
            Stage::Header => {
                if !self.need(media, 24)? {
                    return Ok(Progress::Pending);
                }
                let header = &self.bytes[..24];
                let entries = word(header, 8);
                self.index_end = word(header, 12);
                if &header[..8] != b"LDJ1\x01\0\0\0"
                    || !(1..=128).contains(&entries)
                    || self.index_end != 24 + entries * 12
                    || self.index_end >= self.size
                    || self.size > 262144
                    || self.size != word(header, 16)
                    || word(header, 20) != 0
                {
                    return Err(INVALID);
                }
                self.previous_scalar = 0;
                self.previous_end = self.index_end;
                self.cursor = 24;
                self.stage = Stage::Index;
            }
            Stage::Index => {
                if self.base + self.cursor as u32 == self.index_end {
                    if self.previous_end != self.size {
                        return Err(INVALID);
                    }
                    if let Some((start, end)) = self.span {
                        self.base = start;
                        self.end = end;
                        self.used = 0;
                        self.cursor = 0;
                        self.stage = Stage::Records;
                    } else {
                        return Ok(Progress::Missing);
                    }
                } else if self.need(media, 12)? {
                    let entry = &self.bytes[self.cursor..self.cursor + 12];
                    let scalar = word(entry, 0);
                    let start = word(entry, 4);
                    let end = word(entry, 8);
                    if char::from_u32(scalar).is_none()
                        || scalar <= self.previous_scalar
                        || start != self.previous_end
                        || start >= end
                        || end > self.size
                        || end - start > 16384
                    {
                        return Err(INVALID);
                    }
                    if scalar == first {
                        self.span = Some((start, end));
                    }
                    self.previous_scalar = scalar;
                    self.previous_end = end;
                    self.cursor += 12;
                }
            }
            Stage::Records => {
                let position = self.base + self.cursor as u32;
                if position == self.end {
                    return Ok(Progress::Missing);
                }
                if !self.need(media, 4)? {
                    return Ok(Progress::Pending);
                }
                let header = &self.bytes[self.cursor..self.cursor + 4];
                let key_len = usize::from(header[0]);
                let count = header[1];
                let length = usize::from(u16::from_le_bytes([header[2], header[3]]));
                if key_len == 0
                    || key_len > 49
                    || !(1..=8).contains(&count)
                    || !(4 + key_len + usize::from(count) * 2..=512).contains(&length)
                    || length as u32 > self.end - position
                {
                    return Err(INVALID);
                }
                if !self.need(media, length)? {
                    return Ok(Progress::Pending);
                }
                let start = self.cursor;
                let record = &self.bytes[start..start + length];
                let reading = clean(&record[4..4 + key_len])?;
                if reading.chars().next().map(|c| c as u32) != Some(first)
                    || reading.as_bytes() <= &self.previous_key[..usize::from(self.previous_len)]
                {
                    return Err(INVALID);
                }
                self.previous_key[..key_len].copy_from_slice(reading.as_bytes());
                self.previous_len = key_len as u8;
                let mut at = 4 + key_len;
                for item in &mut self.matches[..usize::from(count)] {
                    let size = usize::from(*record.get(at).ok_or(INVALID)?);
                    if !(1..=48).contains(&size) {
                        return Err(INVALID);
                    }
                    clean(record.get(at + 1..at + 1 + size).ok_or(INVALID)?)?;
                    *item = (start + at) as u16;
                    at += 1 + size;
                }
                if at != length {
                    return Err(INVALID);
                }
                match reading.cmp(key) {
                    core::cmp::Ordering::Greater => return Ok(Progress::Missing),
                    core::cmp::Ordering::Equal => {
                        self.count = count;
                        self.selected = 0;
                        self.stage = Stage::Found;
                        return Ok(Progress::Found);
                    }
                    core::cmp::Ordering::Less => self.cursor += length,
                }
            }
            _ => return Err(INVALID),
        }
        Ok(Progress::Pending)
    }

    pub fn cycle(&mut self, forward: bool) {
        if self.count != 0 {
            let step = if forward { 1 } else { self.count - 1 };
            self.selected = (self.selected + step) % self.count;
        }
    }

    pub fn position(&self) -> Option<(u8, u8)> {
        (self.count != 0).then(|| (self.selected + 1, self.count))
    }

    pub fn candidate(&self) -> Option<&str> {
        if self.count == 0 {
            return None;
        }
        let at = usize::from(self.matches[usize::from(self.selected)]);
        let size = usize::from(self.bytes[at]);
        clean(&self.bytes[at + 1..at + 1 + size]).ok()
    }
}

fn clean(bytes: &[u8]) -> Result<&str, i32> {
    let text = core::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.chars().any(char::is_control) {
        return Err(INVALID);
    }
    Ok(text)
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
