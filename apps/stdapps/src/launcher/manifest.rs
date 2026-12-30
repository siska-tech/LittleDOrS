//! Optional app metadata without an ABI change: a UTF-8 sidecar next to the
//! XAP (`/bin/NAME.xai`), read once at start. The LDM1/XAP header has no
//! metadata area and the loader rejects trailing bytes, so the sidecar keeps
//! every existing module loadable as is. Unknown keys are ignored, so the
//! format can grow.
//!
//! ```text
//! name=Pocket Sheet
//! name.ja=表計算
//! name.vi=Bảng tính
//! short=Sheet            # grid label (optional; falls back to name)
//! short.ja=表計算
//! category=office          # system|tools|office|media|games|other
//! desc=Spreadsheet for the pocket
//! desc.ja=ポケット表計算
//! genre=Roguelike          # shown for games (optional; .ja .vi)
//! version=1.0.0            # shown as written (optional)
//! icon=sheet               # a built-in icon name, or
//! icon=hex:<256 hex digits> # a 32x32 1bpp bitmap, MSB first
//! ```
use super::Category;
use crate::icons::{BYTES, Icon};
use crate::text::fit_units;

/// Bytes read from one sidecar; longer files are cut at a line boundary.
pub const MAX_BYTES: usize = 768;

/// The most that one sidecar takes after [Sidecar::shorten].
pub const NAMES: usize = 1 + TEXTS + 3 * (32 + 16);
/// Room for the sidecars. Each takes what its texts need, mostly 100 to 300
/// bytes, and the names of every app always fit.
pub const POOL: usize = NAMES * super::MAX_APPS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconRef<'a> {
    None,
    Builtin(Icon),
    Custom(&'a [u8; BYTES]),
}

// The texts of a sidecar, three languages each, and the bytes kept of one.
const NAME: usize = 0;
/// Grid labels (APP-8). 16 B holds 5 CJK or 16 ASCII characters.
const SHORT: usize = 3;
const DESC: usize = 6;
const GENRE: usize = 9;
const VERSION: usize = 12;
const TEXTS: usize = 13;
const KEPT: [usize; TEXTS] = [32, 32, 32, 16, 16, 16, 64, 64, 64, 32, 32, 32, 16];
/// First byte of a kept sidecar: no icon, a built-in one (1 + index), or a
/// bitmap that follows.
const BITMAP: u8 = 255;

const ICON_NAMES: [(&str, Icon); 15] = [
    ("generic", Icon::Generic),
    ("files", Icon::Files),
    ("settings", Icon::Settings),
    ("memory", Icon::Memory),
    ("calc", Icon::Calc),
    ("littwren", Icon::Littwren),
    ("hello", Icon::Hello),
    ("editor", Icon::Editor),
    ("notes", Icon::Notes),
    ("sheet", Icon::Sheet),
    ("media", Icon::Media),
    ("graphics", Icon::Graphics),
    ("game", Icon::Game),
    ("command", Icon::Command),
    ("info", Icon::Info),
];

fn category(value: &str) -> Option<Category> {
    Some(match value {
        "system" => Category::System,
        "tools" => Category::Tools,
        "office" => Category::Office,
        "media" => Category::Media,
        "games" => Category::Games,
        "other" => Category::Other,
        _ => return None,
    })
}

fn hex_icon(digits: &str) -> Option<[u8; BYTES]> {
    let d = digits.as_bytes();
    if d.len() != BYTES * 2 {
        return None;
    }
    let mut out = [0; BYTES];
    for (i, pair) in d.chunks(2).enumerate() {
        let nib = |c: u8| (c as char).to_digit(16);
        out[i] = (nib(pair[0])? << 4 | nib(pair[1])?) as u8;
    }
    Some(out)
}

/// A sidecar as its file has it.
pub struct Sidecar<'a> {
    pub category: Option<Category>,
    /// See [BITMAP].
    icon: u8,
    bits: [u8; BYTES],
    text: [&'a str; TEXTS],
}

impl<'a> Sidecar<'a> {
    pub fn read(text: &'a str) -> Self {
        let mut m = Self { category: None, icon: 0, bits: [0; BYTES], text: [""; TEXTS] };
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            let (field, lang) = key.split_once('.').unwrap_or((key, "en"));
            let slot = match lang {
                "en" => 0,
                "ja" => 1,
                "vi" => 2,
                _ => continue,
            };
            let at = match field {
                "name" => NAME + slot,
                "short" => SHORT + slot,
                "desc" => DESC + slot,
                "genre" => GENRE + slot,
                "version" => VERSION,
                "category" => {
                    m.category = category(value);
                    continue;
                }
                "icon" => {
                    m.icon = if let Some(hex) = value.strip_prefix("hex:") {
                        hex_icon(hex).map_or(0, |bits| {
                            m.bits = bits;
                            BITMAP
                        })
                    } else {
                        ICON_NAMES.iter().position(|(n, _)| *n == value).map_or(0, |i| i as u8 + 1)
                    };
                    continue;
                }
                _ => continue,
            };
            m.text[at] = if value.len() > KEPT[at] { &value[..fit_units(value, KEPT[at])] } else { value };
        }
        m
    }

    /// Only the names, for a pool that is nearly full.
    pub fn shorten(&mut self) {
        self.icon = 0;
        self.text[DESC..].fill("");
    }

    /// Write it to the start of `out`: the icon, then each text after its
    /// length. The bytes used, or `None` when there is no room.
    pub fn pack(&self, out: &mut [u8]) -> Option<usize> {
        let bits: &[u8] = if self.icon == BITMAP { &self.bits } else { &[] };
        let need = 1 + bits.len() + self.text.iter().map(|t| 1 + t.len()).sum::<usize>();
        let out = out.get_mut(..need)?;
        out[0] = self.icon;
        out[1..][..bits.len()].copy_from_slice(bits);
        let mut at = 1 + bits.len();
        for t in self.text {
            out[at] = t.len() as u8;
            out[at + 1..][..t.len()].copy_from_slice(t.as_bytes());
            at += 1 + t.len();
        }
        Some(need)
    }
}

/// A sidecar in the pool, see [Sidecar::pack].
#[derive(Clone, Copy)]
pub struct Manifest<'a>(pub &'a [u8]);

impl<'a> Manifest<'a> {
    fn text(self, n: usize) -> Option<&'a str> {
        let mut at = if self.0[0] == BITMAP { 1 + BYTES } else { 1 };
        for _ in 0..n {
            at += 1 + usize::from(self.0[at]);
        }
        core::str::from_utf8(&self.0[at + 1..][..usize::from(self.0[at])]).ok().filter(|t| !t.is_empty())
    }

    /// The text for `slot` (en 0, ja 1, vi 2), falling back to English.
    pub fn name(self, slot: usize) -> Option<&'a str> {
        self.text(NAME + slot).or_else(|| self.text(NAME))
    }

    pub fn short(self, slot: usize) -> Option<&'a str> {
        self.text(SHORT + slot).or_else(|| self.text(SHORT))
    }

    pub fn genre(self, slot: usize) -> Option<&'a str> {
        self.text(GENRE + slot).or_else(|| self.text(GENRE))
    }

    pub fn description(self, slot: usize) -> Option<&'a str> {
        self.text(DESC + slot).or_else(|| self.text(DESC))
    }

    pub fn version(self) -> Option<&'a str> {
        self.text(VERSION)
    }

    pub fn icon(self) -> IconRef<'a> {
        match self.0[0] {
            0 => IconRef::None,
            BITMAP => self.0[1..].first_chunk().map_or(IconRef::None, IconRef::Custom),
            n => IconRef::Builtin(ICON_NAMES[usize::from(n) - 1].1),
        }
    }
}
