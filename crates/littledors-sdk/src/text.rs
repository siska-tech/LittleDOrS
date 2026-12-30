//! Fixed-capacity text processing for Text ABI 1.0.
mod ucd;
mod wire;

pub use wire::*;

pub const LINE_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Capacity,
    Stale,
    Sequence,
}

/// Streaming UTF-8, with one replacement character per maximal invalid subpart.
#[derive(Default)]
pub struct Utf8Stream {
    scalar: u32,
    left: u8,
    low: u8,
    high: u8,
}

impl Utf8Stream {
    pub const fn new() -> Self {
        Self {
            scalar: 0,
            left: 0,
            low: 0,
            high: 0,
        }
    }

    pub fn push(&mut self, byte: u8, mut emit: impl FnMut(char)) {
        match self.accept(byte) {
            Ok(Some(scalar)) => emit(scalar),
            Ok(None) => {}
            Err(replay) => {
                emit(char::REPLACEMENT_CHARACTER);
                if replay {
                    match self.accept(byte) {
                        Ok(Some(scalar)) => emit(scalar),
                        Ok(None) => {}
                        Err(_) => emit(char::REPLACEMENT_CHARACTER),
                    }
                }
            }
        }
    }

    // The error flag indicates that this byte follows the invalid subpart and
    // is also the first byte of the next decoding attempt.
    #[inline(never)]
    fn accept(&mut self, byte: u8) -> Result<Option<char>, bool> {
        if self.left != 0 {
            if !(self.low..=self.high).contains(&byte) {
                self.reset();
                return Err(true);
            }
            self.scalar = (self.scalar << 6) | u32::from(byte & 0x3F);
            self.left -= 1;
            self.low = 0x80;
            self.high = 0xBF;
            // The leading byte and restricted second byte validate the scalar.
            return Ok((self.left == 0).then(|| unsafe { char::from_u32_unchecked(self.scalar) }));
        }
        let (left, value) = match byte {
            0..=0x7F => return Ok(Some(char::from(byte))),
            0xC2..=0xDF => (1, byte & 0x1F),
            0xE0..=0xEF => (2, byte & 0x0F),
            0xF0..=0xF4 => (3, byte & 7),
            _ => return Err(false),
        };
        self.left = left;
        self.scalar = u32::from(value);
        self.low = match byte {
            0xE0 => 0xA0,
            0xF0 => 0x90,
            _ => 0x80,
        };
        self.high = match byte {
            0xED => 0x9F,
            0xF4 => 0x8F,
            _ => 0xBF,
        };
        Ok(None)
    }

    pub fn finish(&mut self, mut emit: impl FnMut(char)) {
        if self.left != 0 {
            self.reset();
            emit(char::REPLACEMENT_CHARACTER);
        }
    }

    pub fn reset(&mut self) {
        self.left = 0;
    }
}

fn permitted(c: char) -> bool {
    !matches!(c, '\0'..='\u{1F}' | '\u{7F}'..='\u{9F}') || matches!(c, '\t' | '\r' | '\n')
}

fn checked_text(bytes: &[u8]) -> Result<&str, Error> {
    let mut decoder = Utf8Stream::new();
    for &byte in bytes {
        match decoder.accept(byte) {
            Ok(None) => {}
            Ok(Some(c)) if permitted(c) => {}
            _ => return Err(Error::Invalid),
        }
    }
    if decoder.left != 0 {
        return Err(Error::Invalid);
    }
    // Strict mode rejected every malformed or incomplete scalar.
    Ok(unsafe { core::str::from_utf8_unchecked(bytes) })
}

fn mark(c: char) -> u8 {
    ucd::MARKS
        .iter()
        .position(|&(scalar, _)| u32::from(scalar) == c as u32)
        .map_or(0, |index| index as u8 + 1)
}

fn unit_bytes(text: &str) -> usize {
    let mut chars = text.chars();
    let Some(base) = chars.next() else { return 0 };
    let base_bytes = base.len_utf8();
    let rest = chars.as_str();
    if base == '\r' {
        return 1 + usize::from(rest.as_bytes().first() == Some(&b'\n'));
    }
    if rest.is_empty() {
        return base_bytes;
    }
    let half_kana = matches!(base, '\u{FF66}'..='\u{FF9D}');
    let starter = matches!(base as u32, 0x20..=0x7E | 0xA0..=0x2FF | 0x1E00..=0x1EFF
        | 0x3000..=0x3029 | 0x3030..=0x3098 | 0x309B..=0x30FF | 0x3400..=0x9FFF | 0xFF01..=0xFF9D);
    let mut bytes = base_bytes;
    if starter {
        for next in chars {
            if mark(next) == 0 && !(half_kana && matches!(next, '\u{FF9E}' | '\u{FF9F}')) {
                break;
            }
            bytes += next.len_utf8();
        }
    }
    bytes
}

/// Tailored editing units, retaining the original UTF-8 slices.
pub struct Units<'a>(&'a str);

impl<'a> Units<'a> {
    pub const fn new(text: &'a str) -> Self {
        Self(text)
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let bytes = unit_bytes(self.0);
        if bytes == 0 {
            return None;
        }
        let (unit, rest) = self.0.split_at_checked(bytes)?;
        self.0 = rest;
        Some(unit)
    }
}

fn ceil_boundary(text: &str, offset: usize) -> usize {
    let mut at = 0;
    for unit in Units::new(text) {
        if at >= offset {
            break;
        }
        at += unit.len();
    }
    at
}

pub fn is_boundary(text: &str, offset: usize) -> bool {
    ceil_boundary(text, offset) == offset
}

/// Size in cells of one scalar, before control and combining-unit handling.
pub fn scalar_width(scalar: char) -> u8 {
    let value = scalar as u32;
    let ranges = match value >> 16 {
        0 => ucd::WIDE_BMP,
        // Unicode 17.0.0 assigns W to these ranges even for unassigned scalars.
        2 | 3 if value as u16 <= 0xFFFD => return 2,
        _ => return 1,
    };
    width(ranges, value as u16)
}

fn width(ranges: &[(u16, u16)], value: u16) -> u8 {
    for &(start, end) in ranges {
        if value <= end {
            return 1 + u8::from(start <= value);
        }
    }
    1
}

fn base_key(c: char) -> Option<u16> {
    Some(match c {
        'A'..='Z' => c as u16 - u16::from(b'A'),
        'a'..='z' => c as u16 - u16::from(b'a') + 26,
        '\u{3040}'..='\u{30FF}' => c as u16 - 0x3040 + 64,
        _ => return None,
    })
}

/// Optional single-glyph composition for one editing unit. The input is never
/// rewritten. Only the canonical decompositions in the generated subset apply.
pub fn composed_scalar(unit: &str) -> Option<char> {
    let mut chars = unit.chars();
    let base = chars.next()?;
    let Some(next) = chars.next() else {
        return Some(base);
    };
    let first = mark(next);
    if first == 0 {
        return None;
    }
    let mut key = if let Some(key) = base_key(base) {
        key
    } else {
        let base = u16::try_from(base as u32).ok()?;
        ucd::COMPOSE.iter().find(|&&(_, scalar)| scalar == base)?.0
    };
    for id in core::iter::once(first).chain(chars.map(mark)) {
        if id == 0 || key >> 12 != 0 {
            return None;
        }
        let previous = ((key >> 8) & 15) as u8;
        if previous != 0
            && ucd::MARKS.get(usize::from(previous - 1))?.1 > ucd::MARKS.get(usize::from(id - 1))?.1
        {
            key = (key & 255) | (u16::from(id) << 8) | (u16::from(previous) << 12);
        } else {
            key |= u16::from(id) << if previous == 0 { 8 } else { 12 };
        }
    }
    let &(_, scalar) = ucd::COMPOSE
        .iter()
        .find(|&&(candidate, _)| key == candidate)?;
    char::from_u32(u32::from(scalar))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Position {
    pub byte: usize,
    pub unit: usize,
    pub row: usize,
    pub column: usize,
}

/// Position at an editing boundary, with four-cell tabs and whole-unit wrapping.
/// A terminal treats bare CR as a return to column zero. A document uses a cell.
pub fn position(text: &str, byte: usize, columns: u16, terminal: bool) -> Option<Position> {
    if columns == 0 {
        return None;
    }
    let columns = usize::from(columns);
    let mut pos = Position::default();
    for unit in Units::new(text) {
        if pos.byte >= byte {
            break;
        }
        let scalar = unit.chars().next()?;
        match scalar {
            '\n' => {
                pos.row += 1;
                pos.column = 0;
            }
            '\r' if unit.len() == 2 => {
                pos.row += 1;
                pos.column = 0;
            }
            '\r' if terminal => pos.column = 0,
            _ => {
                let cells = if scalar == '\t' {
                    if pos.column == columns {
                        pos.row += 1;
                        pos.column = 0;
                    }
                    (4 - pos.column % 4).min(columns - pos.column)
                } else {
                    usize::from(scalar_width(scalar))
                };
                if cells > columns {
                    return None;
                }
                if pos.column + cells > columns {
                    pos.row += 1;
                    pos.column = 0;
                }
                pos.column += cells;
            }
        }
        pos.byte += unit.len();
        pos.unit += 1;
    }
    (pos.byte == byte).then_some(pos)
}

/// A UTF-8 line in caller-owned storage. Failed edits preserve text and cursor.
pub struct Editor<'a> {
    bytes: &'a mut [u8],
    len: usize,
    cursor: usize,
}

impl<'a> Editor<'a> {
    pub const fn new(bytes: &'a mut [u8]) -> Self {
        Self {
            bytes,
            len: 0,
            cursor: 0,
        }
    }

    /// Resume an edit buffer saved by its owner between input events.
    pub fn resume(bytes: &'a mut [u8], len: usize, cursor: usize) -> Result<Self, Error> {
        let value = checked_text(bytes.get(..len).ok_or(Error::Invalid)?)?;
        if !is_boundary(value, cursor) {
            return Err(Error::Invalid);
        }
        Ok(Self { bytes, len, cursor })
    }

    pub fn text(&self) -> &str {
        // All edits copy entire UTF-8 units from validated strings.
        unsafe { core::str::from_utf8_unchecked(self.bytes.get_unchecked(..self.len)) }
    }

    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn set_cursor(&mut self, offset: usize) -> Result<(), Error> {
        if !is_boundary(self.text(), offset) {
            return Err(Error::Invalid);
        }
        self.cursor = offset;
        Ok(())
    }

    fn previous(&self) -> usize {
        let mut at = 0;
        for unit in Units::new(self.text()) {
            if at + unit.len() >= self.cursor {
                break;
            }
            at += unit.len();
        }
        at
    }

    pub fn left(&mut self) {
        self.cursor = self.previous();
    }

    pub fn right(&mut self) {
        self.cursor += unit_bytes(self.suffix());
    }

    pub fn replace(&mut self, start: usize, end: usize, text: &str) -> Result<(), Error> {
        if start > end
            || !is_boundary(self.text(), start)
            || !is_boundary(self.text(), end)
            || !text.chars().all(permitted)
        {
            return Err(Error::Invalid);
        }
        self.replace_valid(start, end, text)
    }

    fn replace_valid(&mut self, start: usize, end: usize, text: &str) -> Result<(), Error> {
        let remaining = self.len - (end - start);
        if text.len() > self.bytes.len() - remaining {
            return Err(Error::Capacity);
        }
        let after = start + text.len();
        // The old tail is in bounds and the capacity test above covers its
        // new position. Copy backwards when the two ranges overlap to the right.
        unsafe { move_tail(self.bytes.as_mut_ptr(), end, after, self.len - end) };
        copy(
            self.bytes.get_mut(start..).ok_or(Error::Invalid)?,
            text.as_bytes(),
        );
        self.len = remaining + text.len();
        self.cursor = ceil_boundary(self.text(), after);
        Ok(())
    }

    pub fn insert(&mut self, text: &str) -> Result<(), Error> {
        if !text.chars().all(permitted) {
            return Err(Error::Invalid);
        }
        self.replace_valid(self.cursor, self.cursor, text)
    }

    pub fn backspace(&mut self) {
        let _ = self.replace_valid(self.previous(), self.cursor, "");
    }

    pub fn delete(&mut self) {
        let end = self.cursor + unit_bytes(self.suffix());
        let _ = self.replace_valid(self.cursor, end, "");
    }

    fn suffix(&self) -> &str {
        // Cursor setters and edits keep the cursor on a valid editing boundary.
        unsafe { self.text().get_unchecked(self.cursor..) }
    }
}

#[inline(never)]
unsafe fn move_tail(bytes: *mut u8, from: usize, to: usize, len: usize) {
    let source = unsafe { bytes.add(from) };
    let destination = unsafe { bytes.add(to) };
    if to > from {
        for index in (0..len).rev() {
            unsafe { destination.add(index).write(source.add(index).read()) };
        }
    } else if to < from {
        for index in 0..len {
            unsafe { destination.add(index).write(source.add(index).read()) };
        }
    }
}

// Small windows on ARMv6-M benefit from one bounded byte copy.
#[inline(never)]
fn copy(output: &mut [u8], input: &[u8]) {
    for (cell, &byte) in output.iter_mut().zip(input) {
        *cell = byte;
    }
}
