//! Fixed-capacity UTF-8 buffers for composing labels and paths.
use core::fmt::{self, Write};

#[derive(Clone, Copy)]
pub struct Buf<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Buf<N> {
    pub const fn new() -> Self {
        Self { bytes: [0; N], len: 0 }
    }

    /// Compile-time copy (statics); text longer than N is cut at a char boundary.
    pub const fn from_const(s: &str) -> Self {
        let src = s.as_bytes();
        let mut len = if src.len() < N { src.len() } else { N };
        while len > 0 && len < src.len() && (src[len] & 0xc0) == 0x80 {
            len -= 1;
        }
        let mut bytes = [0; N];
        let mut i = 0;
        while i < len {
            bytes[i] = src[i];
            i += 1;
        }
        Self { bytes, len }
    }

    pub fn from(s: &str) -> Self {
        let mut b = Self::new();
        b.push(s);
        b
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn truncate(&mut self, len: usize) {
        if len <= self.len && self.as_str().is_char_boundary(len) {
            self.len = len;
        }
    }

    /// Appends as much of `s` as fits on a char boundary. Returns false if cut.
    /// Append as much of `s` as fits, never splitting a display unit (a
    /// base letter and its combining marks stay together; APP-8).
    pub fn push(&mut self, s: &str) -> bool {
        let room = N - self.len;
        let take = if s.len() <= room { s.len() } else { fit_units(s, room) };
        self.bytes[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        take == s.len()
    }

    pub fn format(args: fmt::Arguments<'_>) -> Self {
        let mut b = Self::new();
        let _ = b.write_fmt(args);
        b
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.push(s) { Ok(()) } else { Err(fmt::Error) }
    }
}

/// `1.5 KiB` style sizes.
pub fn size(bytes: u32) -> Buf<16> {
    if bytes < 1024 {
        Buf::format(format_args!("{bytes} B"))
    } else if bytes < 1024 * 1024 {
        Buf::format(format_args!("{}.{} KiB", bytes / 1024, bytes % 1024 * 10 / 1024))
    } else {
        Buf::format(format_args!("{}.{} MiB", bytes >> 20, (bytes & 0xf_ffff) * 10 >> 20))
    }
}

/// Join a directory and a name with exactly one separator.
pub fn join<const N: usize>(dir: &str, name: &str) -> Option<Buf<N>> {
    let mut b = Buf::from(dir);
    if !dir.ends_with('/') && !b.push("/") {
        return None;
    }
    b.push(name).then_some(b)
}

/// Parent directory of an absolute path ("/" stays "/").
pub fn parent(path: &str) -> &str {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

pub fn extension(name: &str) -> &str {
    name.rfind('.').map_or("", |i| &name[i + 1..])
}

/// Display columns of one editing unit, as `littledors-gui` draws it: the
/// composed scalar when the marks compose, otherwise the base scalar.
pub fn unit_columns(unit: &str) -> i16 {
    if unit.len() == 1 {
        return 1;
    }
    let scalar = littledors_sdk::text::composed_scalar(unit).or_else(|| unit.chars().next());
    scalar.map_or(0, |c| 1 + i16::from(littledors_gui::font::wide(c)))
}

/// Length in bytes and display columns of each editing unit of `s`: `Units`
/// with `unit_columns`, with ASCII and plain kana and kanji found directly.
pub fn cells(mut s: &str) -> impl Iterator<Item = (usize, i16)> {
    core::iter::from_fn(move || {
        let b = s.as_bytes();
        let first = *b.first()?;
        let cell = if first < 0x80 && first != b'\r' && b.get(1).is_none_or(|&n| n < 0x80) {
            (1, 1)
        } else if littledors_gui::font::plain_cjk(b) {
            (3, 1 + i16::from(littledors_gui::font::wide(s.chars().next()?)))
        } else {
            let unit = littledors_sdk::text::Units::new(s).next()?;
            (unit.len(), unit_columns(unit))
        };
        s = s.get(cell.0..)?;
        Some(cell)
    })
}

/// Byte offset where the last editing unit of `s` starts (0 when empty), so
/// Backspace and truncation never leave a base letter without its marks.
pub fn last_unit_start(s: &str) -> usize {
    let mut start = 0;
    let mut at = 0;
    for unit in littledors_sdk::text::Units::new(s) {
        start = at;
        at += unit.len();
    }
    start
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn truncation_keeps_combining_marks_with_their_base() {
        // "Việt" with a decomposed ệ (e + U+0323 + U+0302).
        let s = "Vie\u{323}\u{302}t";
        let mut b = Buf::<4>::new();
        assert!(!b.push(s));
        assert_eq!(b.as_str(), "Vi");
        assert_eq!(last_unit_start("Vie\u{323}\u{302}"), 2);
        assert_eq!(unit_columns("e\u{323}\u{302}"), 1);
        assert_eq!(unit_columns("漢"), 2);
        // The direct ways agree with the tables for every pair of kinds.
        let pool = ["a", " ", "\n", "\r", "\t", "か", "ガ", "漢", "。", "〪", "\u{3099}", "\u{309a}", "ｶ", "\u{ff9e}", "e", "\u{323}", "\u{302}", "ệ", "đ", "ʳ", "ー", "😀"];
        for a in pool {
            for b in pool {
                for c in pool {
                    let mut s = Buf::<16>::new();
                    [a, b, c].iter().for_each(|p| assert!(s.push(p)));
                    let s = s.as_str();
                    let slow = littledors_sdk::text::Units::new(s).map(|u| {
                        let c = littledors_sdk::text::composed_scalar(u).or_else(|| u.chars().next()).unwrap();
                        (u.len(), i16::from(littledors_sdk::text::scalar_width(c)))
                    });
                    assert!(cells(s).eq(slow), "{s:?}");
                }
            }
        }
    }
}

/// Bytes of the longest run of whole editing units of `s` within `room`
/// bytes. Shared by every `Buf<N>` (one copy, not one per N).
#[inline(never)]
pub fn fit_units(s: &str, room: usize) -> usize {
    let mut take = 0;
    for unit in littledors_sdk::text::Units::new(s) {
        if take + unit.len() > room {
            break;
        }
        take += unit.len();
    }
    take
}
