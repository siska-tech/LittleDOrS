//! Multilingual UTF-8 bitmap font renderer (5x7 compact ASCII + 8x16/16x16 Unifont LSL1)
//! plus 8x8 RPG HUD icons, pixel-width measurement, wrapping, and Japanese kinsoku (LS-I18N-4).

use crate::i18n::LangPack;

/// Returns 7 rows of 5-bit-wide glyph data (MSB = left pixel at bit 4) for ultra-compact HUD numerals.
pub fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        b',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        b'!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        b'?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        b'/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        b'[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        b']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        b'\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        b'>' => [0x10, 0x08, 0x04, 0x02, 0x04, 0x08, 0x10],
        b'<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        b'*' => [0x00, 0x15, 0x0E, 0x1F, 0x0E, 0x15, 0x00],
        b'%' => [0x19, 0x1A, 0x02, 0x04, 0x08, 0x0B, 0x13],
        b'&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        _ => [0; 7],
    }
}

/// 8x8 1-bit HUD icons (MSB = left pixel at bit 7).
pub const ICON_HEART: [u8; 8] = [0x00, 0x66, 0xFF, 0xFF, 0xFF, 0x7E, 0x3C, 0x18];
pub const ICON_MP: [u8; 8] = [0x18, 0x3C, 0x7E, 0xFF, 0xFF, 0x7E, 0x3C, 0x18];
pub const ICON_SWORD: [u8; 8] = [0x03, 0x07, 0x0E, 0x1C, 0x78, 0x30, 0x58, 0x80];
pub const ICON_FLAME: [u8; 8] = [0x10, 0x18, 0x3C, 0x7E, 0x7E, 0x7E, 0x3C, 0x18];
pub const ICON_FEATHER: [u8; 8] = [0x06, 0x0F, 0x1E, 0x3C, 0x78, 0x70, 0x60, 0x80];
pub const ICON_BOOTS: [u8; 8] = [0x30, 0x30, 0x38, 0x3C, 0x7E, 0xFF, 0xFF, 0x00];
pub const ICON_POTION: [u8; 8] = [0x3C, 0x18, 0x3C, 0x7E, 0xFF, 0xFF, 0x7E, 0x3C];

/// Compact direct-mapped glyph cache (32 entries = 256 bytes) accelerating 16-row scanline rendering.
#[derive(Clone, Copy)]
pub struct GlyphCache {
    keys: [u32; 32],
    indices: [u16; 32], // 0xFFFF = miss / not in pack
}

impl GlyphCache {
    pub const fn new() -> Self {
        Self {
            keys: [0xFFFF_FFFF; 32],
            indices: [0xFFFF; 32],
        }
    }

    pub fn clear(&mut self) {
        self.keys.fill(0xFFFF_FFFF);
        self.indices.fill(0xFFFF);
    }

    #[inline]
    pub fn lookup<'a>(&mut self, lang: LangPack<'a>, ch: char) -> Option<(bool, &'a [u8; 32])> {
        let cp = ch as u32;
        let slot = ((cp ^ (cp >> 5) ^ (cp >> 10)) & 31) as usize;
        if self.keys[slot] == cp {
            let idx = self.indices[slot];
            return if idx == 0xFFFF {
                None
            } else {
                lang.glyph_by_index(idx)
            };
        }
        let idx = lang.glyph_index(ch).unwrap_or(0xFFFF);
        self.keys[slot] = cp;
        self.indices[slot] = idx;
        if idx == 0xFFFF {
            None
        } else {
            lang.glyph_by_index(idx)
        }
    }
}

/// Returns true if a Unicode scalar is full-width (CJK / Kana / fullwidth punctuation).
#[inline]
pub const fn is_wide_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
    )
}

/// Basic Japanese line-start kinsoku (characters forbidden at start of a wrapped line).
#[inline]
pub const fn is_kinsoku_no_start(ch: char) -> bool {
    matches!(
        ch,
        '、' | '。' | '！' | '？' | '）' | '」' | '』' | '】' | '・' | 'ー'
            | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ'
            | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ'
            | '.' | ',' | '!' | '?' | ')' | ']' | ':'
    )
}

/// Advance width in pixels of a single character in the active font mode.
#[inline]
pub fn char_width_px(lang: Option<LangPack<'_>>, ch: char) -> i32 {
    if let Some(lp) = lang {
        if lp.glyph_count() > 0 {
            if ch.is_ascii() {
                return 8;
            }
            if let Some((wide, _)) = lp.glyph(ch) {
                return if wide { 16 } else { 8 };
            }
            return if is_wide_char(ch) { 16 } else { 8 };
        }
    }
    6 // Built-in 5x7 ASCII fallback cell width
}

/// Measure total rendered pixel width of a UTF-8 string.
pub fn measure_text_px(lang: Option<LangPack<'_>>, text: &str) -> i32 {
    let mut w = 0i32;
    for ch in text.chars() {
        w += char_width_px(lang, ch);
    }
    w
}

/// Prefix of `text` containing at most `max_chars` Unicode scalars (UTF-8 boundary safe!).
pub fn take_chars(text: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    for (i, (byte_idx, _)) in text.char_indices().enumerate() {
        if i == max_chars {
            return &text[..byte_idx];
        }
    }
    text
}

/// Split UTF-8 `text` into up to `MAX_LINES` wrapped lines fitting `max_px` width.
/// Supports word-boundary wrapping for English/Vietnamese, character wrapping with
/// Japanese kinsoku rules for CJK, and clean breaking of overlong unbroken words.
pub fn wrap_text<'a, const MAX_LINES: usize>(
    lang: Option<LangPack<'_>>,
    text: &'a str,
    max_px: i32,
) -> ([&'a str; MAX_LINES], usize) {
    let mut lines = [""; MAX_LINES];
    let mut count = 0usize;
    let mut rest = text.trim_start_matches(' ');

    while !rest.is_empty() && count < MAX_LINES {
        if let Some(nl) = rest.find('\n') {
            let seg = &rest[..nl];
            if measure_text_px(lang, seg) <= max_px {
                lines[count] = seg;
                count += 1;
                rest = rest[nl + 1..].trim_start_matches(' ');
                continue;
            }
        }

        let mut width = 0i32;
        let mut last_space_byte: Option<usize> = None;
        let mut last_cjk_break: Option<usize> = None;
        let mut split_byte = rest.len();
        let mut overflowed = false;

        for (bidx, ch) in rest.char_indices() {
            if ch == '\n' {
                split_byte = bidx;
                overflowed = true;
                break;
            }
            let cw = char_width_px(lang, ch);
            if width + cw > max_px {
                overflowed = true;
                if ch == ' ' {
                    split_byte = bidx;
                } else if let Some(sp) = last_space_byte {
                    split_byte = sp;
                } else if let Some(cb) = last_cjk_break {
                    split_byte = cb;
                } else if bidx > 0 {
                    // Long unbroken word: hard-break cleanly at scalar boundary
                    split_byte = bidx;
                } else {
                    split_byte = ch.len_utf8();
                }
                break;
            }
            width += cw;
            let next_byte = bidx + ch.len_utf8();
            if ch == ' ' {
                last_space_byte = Some(bidx);
            } else if is_wide_char(ch) {
                // Allow break after CJK char unless next char is kinsoku no-start
                let next_ch = rest[next_byte..].chars().next();
                if !next_ch.is_some_and(is_kinsoku_no_start) {
                    last_cjk_break = Some(next_byte);
                }
            }
        }

        let line_seg = rest[..split_byte].trim_end_matches(' ');
        lines[count] = line_seg;
        count += 1;
        if !overflowed {
            break;
        }
        rest = rest[split_byte..].trim_start_matches(|c| c == ' ' || c == '\n');
    }

    (lines, count)
}

/// Draw compact 5x7 ASCII text into an RGB565 scanline buffer (used for HUD numerals & badges).
#[inline]
pub fn draw_text_line(
    line: &mut [u16; 320],
    row_y: i32,
    x: i32,
    y: i32,
    text: &str,
    fg: u16,
    shadow: Option<u16>,
) {
    let dy = row_y - y;
    let dy_shadow = row_y - (y + 1);
    let draw_fg = (0..7).contains(&dy);
    let draw_sh = shadow.is_some() && (0..7).contains(&dy_shadow);
    if !draw_fg && !draw_sh {
        return;
    }

    let mut cx = x;
    for &b in text.as_bytes() {
        if cx >= 320 {
            break;
        }
        if cx + 6 > 0 {
            let g = glyph_5x7(b);
            if let Some(sh) = shadow {
                if draw_sh {
                    let bits = g[dy_shadow as usize];
                    for bit in 0..5 {
                        if (bits & (0x10 >> bit)) != 0 {
                            let px = cx + bit + 1;
                            if (0..320).contains(&px) {
                                line[px as usize] = sh;
                            }
                        }
                    }
                }
            }
            if draw_fg {
                let bits = g[dy as usize];
                for bit in 0..5 {
                    if (bits & (0x10 >> bit)) != 0 {
                        let px = cx + bit;
                        if (0..320).contains(&px) {
                            line[px as usize] = fg;
                        }
                    }
                }
            }
        }
        cx += 6;
    }
}

/// Draw full UTF-8 multilingual text (8x16 half-width / 16x16 full-width Unifont from `LangPack`,
/// with graceful 5x7 ASCII fallback when no pack is loaded and visible missing-glyph box `□`).
/// Preserves ALL 16 vertical rows (`0..16`) so Vietnamese stacked diacritics and Kanji NEVER clip!
#[inline]
pub fn draw_utf8_line(
    line: &mut [u16; 320],
    row_y: i32,
    x: i32,
    y: i32,
    max_x: i32,
    text: &str,
    lang: Option<LangPack<'_>>,
    fg: u16,
    shadow: Option<u16>,
) {
    let Some(lp) = lang.filter(|l| l.glyph_count() > 0) else {
        // No LSL1 glyph table loaded: fallback to crisp 5x7 centered vertically in the 16px band
        draw_text_line(line, row_y, x, y + 4, text, fg, shadow);
        return;
    };

    let dy = row_y - y;
    let dy_sh = row_y - (y + 1);
    let draw_fg = (0..16).contains(&dy);
    let draw_sh = shadow.is_some() && (0..16).contains(&dy_sh);
    if !draw_fg && !draw_sh {
        return;
    }

    let limit_x = max_x.min(320);
    let mut cx = x;
    for ch in text.chars() {
        if cx >= limit_x {
            break;
        }
        if let Some((wide, bmp)) = lp.glyph(ch) {
            let adv = if wide { 16 } else { 8 };
            if cx + adv > 0 {
                if let Some(sh) = shadow {
                    if draw_sh {
                        let r = dy_sh as usize * 2;
                        let bits = ((bmp[r] as u16) << 8) | (bmp[r + 1] as u16);
                        if bits != 0 {
                            for bit in 0..adv {
                                if (bits & (0x8000u16 >> bit)) != 0 {
                                    let px = cx + bit + 1;
                                    if px >= 0 && px < limit_x {
                                        line[px as usize] = sh;
                                    }
                                }
                            }
                        }
                    }
                }
                if draw_fg {
                    let r = dy as usize * 2;
                    let bits = ((bmp[r] as u16) << 8) | (bmp[r + 1] as u16);
                    if bits != 0 {
                        for bit in 0..adv {
                            if (bits & (0x8000u16 >> bit)) != 0 {
                                let px = cx + bit;
                                if px >= 0 && px < limit_x {
                                    line[px as usize] = fg;
                                }
                            }
                        }
                    }
                }
            }
            cx += adv;
        } else {
            // Visible missing-glyph replacement box (8x16 hollow rectangle)
            let adv = if is_wide_char(ch) { 16 } else { 8 };
            if draw_fg && cx + adv > 0 && (2..14).contains(&dy) {
                let border = dy == 2 || dy == 13;
                for bit in 1..(adv - 1) {
                    if border || bit == 1 || bit == adv - 2 {
                        let px = cx + bit;
                        if px >= 0 && px < limit_x {
                            line[px as usize] = fg;
                        }
                    }
                }
            }
            cx += adv;
        }
    }
}

/// Draw an 8x8 icon into an RGB565 scanline buffer.
#[inline]
pub fn draw_icon_line(
    line: &mut [u16; 320],
    row_y: i32,
    x: i32,
    y: i32,
    icon: &[u8; 8],
    color: u16,
) {
    let dy = row_y - y;
    if !(0..8).contains(&dy) {
        return;
    }
    let bits = icon[dy as usize];
    for bit in 0..8 {
        if (bits & (0x80 >> bit)) != 0 {
            let px = x + bit;
            if (0..320).contains(&px) {
                line[px as usize] = color;
            }
        }
    }
}

/// Format an unsigned integer into a stack ASCII buffer without `core::fmt` bloat.
pub fn format_u16(mut v: u16, buf: &mut [u8; 6]) -> &str {
    if v == 0 {
        buf[5] = b'0';
        return core::str::from_utf8(&buf[5..6]).unwrap_or("0");
    }
    let mut i = 6usize;
    while v > 0 && i > 0 {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    core::str::from_utf8(&buf[i..6]).unwrap_or("0")
}
