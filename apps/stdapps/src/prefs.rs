//! APP-8: UI preferences, kept in System Manager's existing settings file
//! (`/etc/sysmgr.cfg`, next to `view=` / `fav=` / `run=`). CONFIG.SYS is not
//! used: an unknown directive there sends the boot to recovery. Missing or
//! unknown values mean "not set", never an error.
//!
//! ```text
//! lang=ja        # en | ja | vi
//! theme=mono     # color | mono (monochrome / e-paper, high contrast)
//! start=home     # System Manager view at boot: home | apps | recent | system | list
//! ```
//!
//! Where the internal volume is read-only, they live on the card instead:
//! [`crate::jobs::settings`].
use crate::jobs::{CHUNK, settings};
use crate::sys::System;
use crate::ui::{Lang, Theme};

/// The file shared with System Manager's state.
pub const PATH: &str = "/etc/sysmgr.cfg";

/// The settings text: the newest valid file on the card where the internal
/// volume is read-only (the product), else `PATH`. Never an error: a damaged
/// file on the card means the one before it, then what the medium came with.
#[inline(never)]
pub fn read<'a>(sys: &mut dyn System, bytes: &'a mut [u8; CHUNK]) -> &'a str {
    let mut range = 0..0;
    if on_card(sys)
        && let Some((_, _, len)) = settings::newest(sys, bytes)
    {
        range = settings::HEAD..settings::HEAD + len;
    } else if let Ok(file) = sys.open(PATH) {
        range = 0..sys.read(file, bytes).unwrap_or(0);
        let _ = sys.close(file);
    }
    core::str::from_utf8(&bytes[range]).unwrap_or("")
}

/// Settings are kept on the card.
pub fn on_card(sys: &mut dyn System) -> bool {
    !crate::jobs::writable(sys, "/")
}

/// A value for the lines the user set on purpose. What only follows from
/// moving around (`view`, `tab`, `run`, the selections) is written with them,
/// but is no reason to write to the card.
pub fn sum(text: &str) -> u32 {
    text.lines()
        .filter(|l| l.split_once('=').is_some_and(|(k, _)| matches!(k, "lang" | "theme" | "skin" | "grid" | "order" | "saver" | "sound" | "start" | "fav")))
        .fold(0, |sum, l| crate::jobs::crc32(crate::jobs::crc32(sum, l.as_bytes()), b"\n"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prefs {
    pub lang: Option<Lang>,
    /// `Some(true)` = monochrome / e-paper.
    pub mono: Option<bool>,
}

impl Prefs {
    pub fn parse(text: &str) -> Self {
        let mut p = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match (key.trim(), value.trim()) {
                ("lang", v) => p.lang = lang_from(v).or(p.lang),
                ("theme", "color") => p.mono = Some(false),
                ("theme", "mono") => p.mono = Some(true),
                _ => {}
            }
        }
        p
    }

    /// Nothing set when there are no readable settings.
    pub fn load(sys: &mut dyn System) -> Self {
        let mut bytes = [0u8; CHUNK];
        Self::parse(read(sys, &mut bytes))
    }

    pub fn theme(self) -> Option<Theme> {
        self.mono.map(theme_for)
    }
}

pub const fn theme_for(mono: bool) -> Theme {
    if mono { Theme::MONO } else { Theme::LIGHT }
}

pub fn lang_from(v: &str) -> Option<Lang> {
    Some(match v {
        "en" => Lang::En,
        "ja" => Lang::Ja,
        "vi" => Lang::Vi,
        _ => return None,
    })
}

pub const fn lang_key(l: Lang) -> &'static str {
    match l {
        Lang::En => "en",
        Lang::Ja => "ja",
        Lang::Vi => "vi",
    }
}

/// Each language's own name (the same in every UI language).
pub const fn lang_name(l: Lang) -> &'static str {
    match l {
        Lang::En => "English",
        Lang::Ja => "日本語",
        Lang::Vi => "Tiếng Việt",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ignores_unknown_and_keeps_the_rest() {
        let p = Prefs::parse("view=home\nlang=ja\ntheme=sepia\nfav=calc.xap\ntheme=mono\nlang=xx\n");
        assert_eq!(p, Prefs { lang: Some(Lang::Ja), mono: Some(true) });
        assert_eq!(Prefs::parse(""), Prefs::default());
    }
}
