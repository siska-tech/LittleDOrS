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
use crate::text::Buf;

/// Bytes read from one sidecar; longer files are cut at a line boundary.
pub const MAX_BYTES: usize = 768;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconRef {
    None,
    Builtin(Icon),
    Custom([u8; BYTES]),
}

#[derive(Clone, Copy)]
pub struct Manifest {
    pub names: [Buf<32>; 3],
    /// Grid labels (APP-8). 16 B holds 5 CJK or 16 ASCII characters.
    pub short: [Buf<16>; 3],
    pub desc: [Buf<64>; 3],
    pub genre: [Buf<32>; 3],
    pub version: Buf<16>,
    pub category: Option<Category>,
    pub icon: IconRef,
}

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

impl Manifest {
    pub const EMPTY: Self =
        Self { names: [Buf::new(); 3], short: [Buf::new(); 3], desc: [Buf::new(); 3], genre: [Buf::new(); 3], version: Buf::new(), category: None, icon: IconRef::None };

    pub fn parse(text: &str) -> Self {
        let mut m = Self::EMPTY;
        m.read(text);
        m
    }

    /// Fill in place: the value is too large for a small stack.
    pub fn read(&mut self, text: &str) {
        let m = self;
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
            match field {
                "name" => m.names[slot] = Buf::from(value),
                "short" => m.short[slot] = Buf::from(value),
                "desc" => m.desc[slot] = Buf::from(value),
                "genre" => m.genre[slot] = Buf::from(value),
                "version" => m.version = Buf::from(value),
                "category" => m.category = category(value),
                "icon" => {
                    m.icon = if let Some(hex) = value.strip_prefix("hex:") {
                        hex_icon(hex).map_or(IconRef::None, IconRef::Custom)
                    } else {
                        ICON_NAMES.iter().find(|(n, _)| *n == value).map_or(IconRef::None, |&(_, i)| IconRef::Builtin(i))
                    }
                }
                _ => {}
            }
        }
    }

    /// The text for `slot` (en 0, ja 1, vi 2), falling back to English.
    pub fn name(&self, slot: usize) -> Option<&str> {
        pick(&self.names, slot)
    }

    pub fn short(&self, slot: usize) -> Option<&str> {
        pick(&self.short, slot)
    }

    pub fn genre(&self, slot: usize) -> Option<&str> {
        pick(&self.genre, slot)
    }

    pub fn version(&self) -> Option<&str> {
        Some(self.version.as_str()).filter(|v| !v.is_empty())
    }

    pub fn description(&self, slot: usize) -> Option<&str> {
        pick(&self.desc, slot)
    }
}

fn pick<const N: usize>(list: &[Buf<N>; 3], slot: usize) -> Option<&str> {
    [slot, 0].into_iter().map(|i| list[i].as_str()).find(|s| !s.is_empty())
}
