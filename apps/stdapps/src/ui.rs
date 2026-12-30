//! App-side glue over the existing `littledors-gui` (Phase 10-A).
//!
//! Nothing here is a second GUI library: pixels go through
//! `render::PixelBuffer`, text through `font::draw_text` / `FontProvider`,
//! and every piece of chrome (status bar, softkey bar, list, text field,
//! dialog, button, progress bar) is drawn by the existing `WidgetTree`
//! renderer, so native apps look exactly like Littwren's GUI demos. What is
//! left is app vocabulary: key decoding, list selection state, a line
//! editor on the SDK `text::Editor`, and a few geometry helpers.
use littledors_gui::font::{self, FontProvider};
use littledors_gui::input::{EventKind, GuiEvent, key};
use littledors_gui::render::{Color, PixelBuffer, Rect};
use littledors_gui::widget::{WidgetKind, WidgetTemplate, WidgetTree, wflags};
use littledors_sdk::input::Action;
use littledors_sdk::text;

pub const SCREEN_W: i16 = 320;
pub const SCREEN_H: i16 = 320;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Ja,
    Vi,
}

impl Lang {
    pub const ALL: [Self; 3] = [Self::En, Self::Ja, Self::Vi];
}

/// Per-app string tables: `strings! { pub enum S { Key => [en, ja, vi], } }`.
#[macro_export]
macro_rules! strings {
    ($vis:vis enum $name:ident { $($key:ident => [$en:expr, $ja:expr, $vi:expr],)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        $vis enum $name { $($key,)* }
        impl $name {
            pub const fn get(self, lang: $crate::ui::Lang) -> &'static str {
                match lang {
                    $crate::ui::Lang::En => match self { $(Self::$key => $en,)* },
                    $crate::ui::Lang::Ja => match self { $(Self::$key => $ja,)* },
                    $crate::ui::Lang::Vi => match self { $(Self::$key => $vi,)* },
                }
            }
        }
    };
}

strings! {
    pub enum Common {
        Ok => ["OK", "OK", "OK"],
        Cancel => ["Cancel", "取消", "Hủy"],
        Yes => ["Yes", "はい", "Có"],
        No => ["No", "いいえ", "Không"],
        Empty => ["(empty)", "（空）", "(trống)"],
        NoClock => ["No RTC", "時計なし", "Không có RTC"],
        ReadOnly => ["Read-only", "読取り専用", "Chỉ đọc"],
        Search => ["Search:", "検索:", "Tìm:"],
        Uptime => ["Up", "稼働", "Chạy"],
        Error => ["Error", "エラー", "Lỗi"],
        Busy => ["Working", "処理中", "Đang xử lý"],
    }
}

/// Colors follow the Phase 10-A widget contract: `WidgetTree` dark/light/
/// e-paper themes; apps add only series colors for plots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    /// Monochrome / e-paper rendering: no fills for focus, patterns for series.
    pub mono: bool,
    pub series: [Color; 8],
}

impl Theme {
    pub const LIGHT: Self = Self {
        dark: false,
        mono: false,
        series: [
            Color::from_rgb565(0x001F), Color::ACCENT_RED, Color::from_rgb565(0x0400), Color::from_rgb565(0x801F),
            Color::from_rgb565(0xC300), Color::from_rgb565(0x0410), Color::DARK_GRAY, Color::from_rgb565(0xF81F),
        ],
    };
    pub const MONO: Self = Self { dark: false, mono: true, series: [Color::BLACK; 8] };

    pub const fn bg(&self) -> Color {
        if self.dark { Color::BLACK } else { Color::WHITE }
    }
    pub const fn fg(&self) -> Color {
        if self.dark { Color::WHITE } else { Color::BLACK }
    }
    pub const fn dim(&self) -> Color {
        if self.mono { self.fg() } else { Color::DARK_GRAY }
    }
    pub const fn grid(&self) -> Color {
        if self.mono { self.bg() } else { Color::from_rgb565(0xDEFB) }
    }
    pub const fn accent(&self) -> Color {
        if self.mono { self.fg() } else { Color::ACCENT_BLUE }
    }
    pub const fn error(&self) -> Color {
        if self.mono { self.fg() } else { Color::ACCENT_RED }
    }
}

/// Sized view of a `dyn FontProvider` for the generic `littledors-gui` text API.
#[derive(Clone, Copy)]
pub struct DynFont<'a>(pub &'a dyn FontProvider);

impl FontProvider for DynFont<'_> {
    fn half_width(&self) -> u8 {
        self.0.half_width()
    }
    fn full_width(&self) -> u8 {
        self.0.full_width()
    }
    fn height(&self) -> u8 {
        self.0.height()
    }
    fn line_pitch(&self) -> u8 {
        self.0.line_pitch()
    }
    fn rasterize_glyph(&self, scalar: char, out: &mut [u8; 32]) -> (u8, u8) {
        self.0.rasterize_glyph(scalar, out)
    }
    fn glyph_size(&self, scalar: char) -> Option<(u8, u8)> {
        self.0.glyph_size(scalar)
    }
}

pub struct Ctx<'a> {
    pub font: &'a dyn FontProvider,
    pub lang: Lang,
    pub theme: Theme,
}

impl Ctx<'_> {
    pub fn face(&self) -> DynFont<'_> {
        DynFont(self.font)
    }
    pub fn width(&self, s: &str) -> i16 {
        font::measure_text_px(&self.face(), s)
    }
    pub fn line_h(&self) -> i16 {
        i16::from(self.font.line_pitch())
    }
    pub fn cell_w(&self) -> i16 {
        i16::from(self.font.half_width())
    }
    pub fn bar_h(&self) -> i16 {
        self.line_h() + 2
    }
    pub fn status_rect(&self) -> Rect {
        Rect::new(0, 0, SCREEN_W, self.bar_h())
    }
    pub fn softkey_rect(&self) -> Rect {
        Rect::new(0, SCREEN_H - self.bar_h(), SCREEN_W, self.bar_h())
    }
    pub fn body(&self) -> Rect {
        let top = self.bar_h();
        Rect::new(0, top, SCREEN_W, SCREEN_H - 2 * top)
    }
}

/// Display columns (East Asian width) of `s`.
pub fn columns(s: &str) -> i16 {
    text::Units::new(s).map(crate::text::unit_columns).sum()
}

/// Longest prefix of `s` that fits `cols` columns, plus its width.
pub fn fit(s: &str, cols: i16) -> (&str, i16) {
    let (mut used, mut at) = (0, 0);
    for unit in text::Units::new(s) {
        let w = crate::text::unit_columns(unit);
        if used + w > cols {
            return (&s[..at], used);
        }
        used += w;
        at += unit.len();
    }
    (s, used)
}

/// Longest suffix of `s` that fits `cols` columns (paths keep their tail).
/// Whole display units only; looks at the last 64 units at most.
pub fn tail(s: &str, cols: i16) -> &str {
    let mut table = [(0usize, 0i16); 64];
    let (mut n, mut at) = (0, 0);
    for unit in text::Units::new(s) {
        table[n % 64] = (at, crate::text::unit_columns(unit));
        n += 1;
        at += unit.len();
    }
    let (mut used, mut keep) = (0, s.len());
    for k in (n.saturating_sub(64)..n).rev() {
        let (start, w) = table[k % 64];
        if used + w > cols {
            return &s[keep..];
        }
        used += w;
        keep = start;
    }
    &s[keep..]
}

pub fn touches(band: Rect, r: Rect) -> bool {
    !band.intersect(r).is_empty()
}

/// Clip to a screen-space rectangle (PixelBuffer clips in buffer space).
pub fn clip(pb: &mut PixelBuffer<'_>, r: Rect) -> Rect {
    let prev = pb.clip();
    pb.set_clip(pb.transform().apply_rect(r).intersect(prev));
    prev
}

pub fn restore(pb: &mut PixelBuffer<'_>, prev: Rect) {
    pb.set_clip(prev);
}

/// One line of text, no wrap. Returns the advance in pixels.
/// Draw without measuring: for text whose width nobody asks for.
pub fn draw(pb: &mut PixelBuffer<'_>, ctx: &Ctx<'_>, x: i16, y: i16, s: &str, fg: Color) {
    let h = i16::from(ctx.font.height());
    font::draw_text(pb, &ctx.face(), Rect::new(x, y, 8192, h), s, fg, None, false);
}

pub fn text(pb: &mut PixelBuffer<'_>, ctx: &Ctx<'_>, x: i16, y: i16, s: &str, fg: Color, bg: Option<Color>) -> i16 {
    let w = ctx.width(s);
    let h = i16::from(ctx.font.height());
    font::draw_text(pb, &ctx.face(), Rect::new(x, y, w.max(1), h), s, fg, bg, false);
    w
}

/// Where `new` drawn left-aligned at (x, y) can differ from `old`: from the
/// first differing display unit (when the ink is the same) to the end of the
/// wider of the two, each widened by a trailing extra (a mark after the text).
/// Glyph rows only. APP-7 damage helper; empty when nothing changes.
#[allow(clippy::too_many_arguments)]
pub fn text_change(ctx: &Ctx<'_>, x: i16, y: i16, old: &str, new: &str, extra_old: i16, extra_new: i16, same_ink: bool) -> Rect {
    if same_ink && old == new && extra_old == extra_new {
        return Rect::EMPTY;
    }
    let end = (ctx.width(old) + extra_old).max(ctx.width(new) + extra_new);
    let same = if same_ink { common_prefix(old, new) } else { 0 };
    let start = ctx.width(&old[..same]);
    Rect::new(x + start, y, end - start, i16::from(ctx.font.height()))
}

/// As `text_change` for text right-aligned to `right`: when both have the same
/// width only the span between the common prefix and suffix; otherwise from
/// the left edge of the wider one to `right`.
pub fn right_text_change(ctx: &Ctx<'_>, right: i16, y: i16, old: &str, new: &str) -> Rect {
    if old == new {
        return Rect::EMPTY;
    }
    let (ow, nw) = (ctx.width(old), ctx.width(new));
    let h = i16::from(ctx.font.height());
    if ow != nw {
        let w = ow.max(nw);
        return Rect::new(right - w, y, w, h);
    }
    let head = common_prefix(old, new);
    let tail = common_suffix(&old[head..], &new[head..]);
    let x0 = right - ow + ctx.width(&old[..head]);
    let x1 = right - ctx.width(&old[old.len() - tail..]);
    Rect::new(x0, y, x1 - x0, h)
}

/// Bytes of the longest run of equal leading display units.
fn common_prefix(a: &str, b: &str) -> usize {
    let mut same = 0;
    for (x, y) in text::Units::new(a).zip(text::Units::new(b)) {
        if x != y {
            break;
        }
        same += x.len();
    }
    same
}

/// Bytes of the longest run of equal trailing display units. Strings with
/// more than 64 units are treated as having no common suffix.
fn common_suffix(a: &str, b: &str) -> usize {
    fn starts(s: &str, out: &mut [usize; 64]) -> Option<usize> {
        let (mut n, mut at) = (0, 0);
        for unit in text::Units::new(s) {
            *out.get_mut(n)? = at;
            n += 1;
            at += unit.len();
        }
        Some(n)
    }
    let (mut sa, mut sb) = ([0; 64], [0; 64]);
    let (Some(mut i), Some(mut j)) = (starts(a, &mut sa), starts(b, &mut sb)) else { return 0 };
    let (mut ea, mut eb) = (a.len(), b.len());
    while i > 0 && j > 0 && a[sa[i - 1]..ea] == b[sb[j - 1]..eb] {
        i -= 1;
        j -= 1;
        ea = sa[i];
        eb = sb[j];
    }
    a.len() - ea
}

/// Draw one widget with the existing `WidgetTree` renderer, clipped to its
/// rectangle (so `render_band`'s background fill stays inside it).
pub fn widget(pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, kind: WidgetKind, r: Rect, s: &str, focused: bool, aux: u8, value: u16) {
    let area = band.intersect(r);
    if area.is_empty() {
        return;
    }
    let mut tree: WidgetTree<1> = WidgetTree::new(ctx.theme.mono, ctx.theme.dark);
    let mut tpl = WidgetTemplate::new(1, kind, r, 0);
    tpl.max_val = 1000;
    if !focused {
        tpl.flags &= !wflags::FOCUSABLE;
    }
    if tree.add(tpl).is_err() {
        return;
    }
    let mut dirty: littledors_gui::render::DirtyList<1> = littledors_gui::render::DirtyList::new(SCREEN_W as u16, SCREEN_H as u16, 1);
    if aux != 0 {
        let _ = tree.set_aux(0, aux, &mut dirty);
    }
    if value != 0 {
        let _ = tree.set_value(0, value, &mut dirty);
    }
    let prev = clip(pb, area);
    tree.render_band(pb, area, &ctx.face(), |_| s, &[]);
    restore(pb, prev);
}

pub fn status_bar(pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, left: &str, right: &str) {
    let r = ctx.status_rect();
    widget(pb, band, ctx, WidgetKind::StatusBar, r, left, false, 0, 0);
    if !right.is_empty() && touches(band, r) {
        let fg = if ctx.theme.mono { ctx.theme.fg() } else { ctx.theme.bg() };
        let w = ctx.width(right);
        text(pb, ctx, r.right() as i16 - w - 4, r.y + 1, right, fg, None);
    }
}

/// Softkey bar: `[("F1", "Y="), ...]`.
pub fn softkeys(pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, keys: &[(&str, &str)]) {
    let r = ctx.softkey_rect();
    if !touches(band, r) {
        return;
    }
    // Long labels (ja/vi) first lose the double spacing, then whole trailing
    // keys: a key is never shown with its label cut off.
    let build = |n: usize, gap: &str| {
        let mut line = crate::text::Buf::<160>::new();
        for (i, (k, label)) in keys.iter().take(n).enumerate() {
            if i > 0 {
                line.push(gap);
            }
            line.push(k);
            line.push(" ");
            line.push(label);
        }
        line
    };
    let room = r.w - 8;
    let mut line = build(keys.len(), "  ");
    'fit: for n in (1..=keys.len()).rev() {
        for gap in ["  ", " "] {
            line = build(n, gap);
            if ctx.width(line.as_str()) <= room {
                break 'fit;
            }
        }
    }
    widget(pb, band, ctx, WidgetKind::SoftkeyBar, r, line.as_str(), false, 0, 0);
}

pub fn progress(pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, r: Rect, permille: u16) {
    widget(pb, band, ctx, WidgetKind::ProgressBar, r, "", false, 0, permille.min(1000));
}

pub fn button(pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, r: Rect, label: &str, focused: bool) {
    widget(pb, band, ctx, WidgetKind::Button, r, label, focused, 0, 0);
}

/// Line pattern variant of `PixelBuffer::draw_line` (bit 15 first).
pub fn pattern_line(pb: &mut PixelBuffer<'_>, x0: i16, y0: i16, x1: i16, y1: i16, color: Color, pattern: u16) {
    if pattern == 0xffff {
        pb.draw_line(x0, y0, x1, y1, color);
        return;
    }
    let (mut x, mut y) = (i32::from(x0), i32::from(y0));
    let (dx, dy) = ((i32::from(x1) - x).abs(), -(i32::from(y1) - y).abs());
    let (sx, sy) = (if x < i32::from(x1) { 1 } else { -1 }, if y < i32::from(y1) { 1 } else { -1 });
    let mut err = dx + dy;
    let mut n = 0u32;
    for _ in 0..2048 {
        if pattern & (0x8000 >> (n % 16)) != 0 {
            pb.set_pixel(x as i16, y as i16, color);
        }
        n += 1;
        if x == i32::from(x1) && y == i32::from(y1) {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

pub fn center(outer: Rect, w: i16, h: i16) -> Rect {
    Rect::new(outer.x + (outer.w - w) / 2, outer.y + (outer.h - h) / 2, w, h)
}

pub fn screen() -> Rect {
    Rect::new(0, 0, SCREEN_W, SCREEN_H)
}

// ---------------------------------------------------------------- keys ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Esc,
    Tab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1..F10.
    F(u8),
}

/// PicoCalc native codes. Arrows 0xB4–0xB7 and Esc 0xB1 are used by existing
/// repository code (Border Guard, KEYBOARD.XSV). Function and navigation codes
/// follow the PicoCalc keyboard firmware convention and are **not observed on
/// hardware in this repository** (HW-PENDING); every action they trigger also
/// has a letter, Ctrl or Tab alternative.
pub mod native {
    pub const LEFT: u16 = 0xb4;
    pub const UP: u16 = 0xb5;
    pub const DOWN: u16 = 0xb6;
    pub const RIGHT: u16 = 0xb7;
    pub const ESC: u16 = 0xb1;
    pub const F10: u16 = 0x90;
    pub const HOME: u16 = 0xd2;
    pub const DELETE: u16 = 0xd4;
    pub const END: u16 = 0xd5;
    pub const PAGE_UP: u16 = 0xd6;
    pub const PAGE_DOWN: u16 = 0xd7;
}

impl Key {
    /// From the SDK `Keymap` action (XAP path).
    pub fn from_action(action: Action) -> Option<Self> {
        Some(match action {
            Action::Character(c) => Self::Char(c),
            Action::Backspace => Self::Backspace,
            Action::Delete => Self::Delete,
            Action::Enter => Self::Enter,
            Action::Escape => Self::Esc,
            Action::Tab => Self::Tab,
            Action::Left => Self::Left,
            Action::Right => Self::Right,
            Action::Up => Self::Up,
            Action::Down => Self::Down,
            Action::Reset => return None,
            Action::Command(code) => Self::command(code)?,
            Action::Chord { code, modifiers } => {
                if modifiers & 0x11 == 0 {
                    return None;
                }
                let letter = match code {
                    0x04..=0x1d => (b'a' + (code - 0x04) as u8) as char,
                    0x41..=0x5a => (code as u8 + 32) as char,
                    0x61..=0x7a => code as u8 as char,
                    // Ctrl+Space (HID 0x2c, ASCII 0x20): the IME toggle of the command line.
                    0x20 | 0x2c => ' ',
                    _ => return Self::command(code),
                };
                Self::Ctrl(letter)
            }
        })
    }

    /// From a `littledors-gui` event (virtual key codes; host and Littwren path).
    pub fn from_gui(ev: GuiEvent) -> Option<Self> {
        if !matches!(ev.kind, EventKind::KeyDown | EventKind::KeyRepeat) {
            return None;
        }
        if ev.modifiers & littledors_gui::input::MOD_CTRL != 0 {
            let c = char::from_u32(u32::from(ev.code))?.to_ascii_lowercase();
            return c.is_ascii_alphanumeric().then_some(Self::Ctrl(c));
        }
        Some(match ev.code {
            key::BACKSPACE => Self::Backspace,
            key::TAB => Self::Tab,
            key::ENTER => Self::Enter,
            key::ESC => Self::Esc,
            key::UP => Self::Up,
            key::DOWN => Self::Down,
            key::LEFT => Self::Left,
            key::RIGHT => Self::Right,
            key::HOME => Self::Home,
            key::END => Self::End,
            key::PAGE_UP => Self::PageUp,
            key::PAGE_DOWN => Self::PageDown,
            key::DELETE => Self::Delete,
            c @ key::F1..=key::F10 => Self::F((c - 0x110) as u8),
            c => Self::Char(char::from_u32(u32::from(c))?),
        })
    }

    fn command(code: u16) -> Option<Self> {
        use native::*;
        Some(match code {
            LEFT => Self::Left,
            UP => Self::Up,
            DOWN => Self::Down,
            RIGHT => Self::Right,
            ESC => Self::Esc,
            HOME | 0x4a => Self::Home,
            END | 0x4d => Self::End,
            PAGE_UP | 0x4b => Self::PageUp,
            PAGE_DOWN | 0x4e => Self::PageDown,
            DELETE => Self::Delete,
            0x81..=0x89 => Self::F((code - 0x80) as u8),
            F10 => Self::F(10),
            0x3a..=0x43 => Self::F((code - 0x39) as u8),
            _ => return None,
        })
    }
}

// ------------------------------------------------------------ list state ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListState {
    pub len: usize,
    pub sel: usize,
    pub top: usize,
}

impl ListState {
    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        self.sel = self.sel.min(len.saturating_sub(1));
        self.top = self.top.min(self.sel);
    }

    /// Navigation keys. Returns true if the selection changed.
    pub fn key(&mut self, key: Key, visible: usize) -> bool {
        let before = self.sel;
        let last = self.len.saturating_sub(1);
        match key {
            Key::Up => self.sel = self.sel.saturating_sub(1),
            Key::Down => self.sel = (self.sel + 1).min(last),
            Key::PageUp => self.sel = self.sel.saturating_sub(visible.max(1)),
            Key::PageDown => self.sel = (self.sel + visible.max(1)).min(last),
            Key::Home => self.sel = 0,
            Key::End => self.sel = last,
            _ => return false,
        }
        self.follow(visible);
        before != self.sel
    }

    pub fn follow(&mut self, visible: usize) {
        let visible = visible.max(1);
        if self.sel < self.top {
            self.top = self.sel;
        } else if self.sel >= self.top + visible {
            self.top = self.sel + 1 - visible;
        }
    }
}

/// List drawn by the existing List widget: rows are `'\n'`-joined, the
/// selected row is the widget's `aux`.
pub fn list<'s>(
    pb: &mut PixelBuffer<'_>,
    band: Rect,
    ctx: &Ctx<'_>,
    r: Rect,
    state: &ListState,
    focused: bool,
    mut row: impl FnMut(usize, &mut crate::text::Buf<96>),
) {
    if !touches(band, r) {
        return;
    }
    let visible = rows_in(ctx, r);
    let mut joined = crate::text::Buf::<1536>::new();
    for i in state.top..(state.top + visible).min(state.len) {
        let mut line = crate::text::Buf::<96>::new();
        row(i, &mut line);
        if i > state.top {
            joined.push("\n");
        }
        joined.push(line.as_str());
    }
    if state.len == 0 {
        joined.push(Common::Empty.get(ctx.lang));
    }
    let aux = if state.len == 0 { 0xff } else { (state.sel - state.top) as u8 };
    widget(pb, band, ctx, WidgetKind::List, r, joined.as_str(), focused, aux, 0);
}

pub fn rows_in(ctx: &Ctx<'_>, r: Rect) -> usize {
    ((r.h - 4) / i16::from(ctx.font.line_pitch().max(8))).max(1) as usize
}

// ------------------------------------------------------------ text field ----

/// Single-line UTF-8 input on the SDK `text::Editor`, drawn by the
/// existing TextField widget (plus a caret, which that widget lacks).
pub struct LineEdit<const N: usize> {
    bytes: [u8; N],
    len: usize,
    cursor: usize,
    scroll: usize,
}

impl<const N: usize> Default for LineEdit<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LineEdit<N> {
    pub const fn new() -> Self {
        Self { bytes: [0; N], len: 0, cursor: 0, scroll: 0 }
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.cursor = 0;
        self.scroll = 0;
    }

    pub fn set(&mut self, s: &str) {
        self.clear();
        let _ = self.insert(s);
    }

    fn edit<T>(&mut self, f: impl FnOnce(&mut text::Editor<'_>) -> T) -> Option<T> {
        let mut editor = text::Editor::resume(&mut self.bytes, self.len, self.cursor).ok()?;
        let out = f(&mut editor);
        let (len, cursor) = (editor.text().len(), editor.cursor());
        self.len = len;
        self.cursor = cursor;
        Some(out)
    }

    /// Insert committed text (direct keys or an IME commit). False if full.
    pub fn insert(&mut self, s: &str) -> bool {
        self.edit(|e| e.insert(s).is_ok()).unwrap_or(false)
    }

    /// Editing keys. Returns true if the text or caret changed.
    pub fn key(&mut self, key: Key) -> bool {
        let before = (self.len, self.cursor);
        match key {
            Key::Char(ch) => {
                let mut buf = [0; 4];
                self.insert(ch.encode_utf8(&mut buf));
            }
            Key::Backspace => {
                self.edit(|e| e.backspace());
            }
            Key::Delete => {
                self.edit(|e| e.delete());
            }
            Key::Left => {
                self.edit(|e| e.left());
            }
            Key::Right => {
                self.edit(|e| e.right());
            }
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.len,
            _ => return false,
        }
        before != (self.len, self.cursor)
    }

    /// Keep the caret visible in a field `cols` columns wide.
    pub fn follow(&mut self, cols: i16) {
        let text = core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("");
        let mut scroll = self.scroll.min(self.cursor);
        while scroll < self.cursor && columns(&text[scroll..self.cursor]) >= cols.max(1) {
            scroll += text::Units::new(&text[scroll..]).next().map_or(1, str::len);
        }
        self.scroll = scroll;
    }

    pub fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, r: Rect, focused: bool) {
        if !touches(band, r) {
            return;
        }
        let text = self.text();
        let scroll = self.scroll.min(self.cursor);
        widget(pb, band, ctx, WidgetKind::TextField, r, &text[scroll..], focused, 0, 0);
        if focused {
            let x = r.x + 3 + ctx.width(&text[scroll..self.cursor]);
            pb.draw_vline(x, r.y + 2, i16::from(ctx.font.height()), ctx.theme.accent());
        }
    }
}

// ------------------------------------------------------------ message box ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buttons {
    Ok,
    OkCancel,
    YesNo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Accept,
    Reject,
}

/// Modal message, drawn by the existing Dialog and Button widgets.
pub struct MessageBox {
    pub title: &'static str,
    message: crate::text::Buf<160>,
    pub buttons: Buttons,
    /// 0 = accept button focused. Confirmations default to the safe choice.
    pub focus: u8,
    pub error: bool,
}

impl MessageBox {
    pub fn new(title: &'static str, message: &str, buttons: Buttons) -> Self {
        Self { title, message: crate::text::Buf::from(message), buttons, focus: u8::from(buttons == Buttons::YesNo), error: false }
    }

    pub fn message(&self) -> &str {
        self.message.as_str()
    }

    pub fn key(&mut self, key: Key) -> Option<Answer> {
        let two = self.buttons != Buttons::Ok;
        match key {
            Key::Left | Key::Right | Key::Tab if two => {
                self.focus ^= 1;
                None
            }
            Key::Enter => Some(if self.focus == 0 { Answer::Accept } else { Answer::Reject }),
            Key::Esc => Some(if two { Answer::Reject } else { Answer::Accept }),
            Key::Char('y' | 'Y') if self.buttons == Buttons::YesNo => Some(Answer::Accept),
            Key::Char('n' | 'N') if self.buttons == Buttons::YesNo => Some(Answer::Reject),
            _ => None,
        }
    }

    const W: i16 = 280;

    /// The message with line breaks at spaces where a word would cross the
    /// Dialog text area (the widget itself breaks anywhere); returns the
    /// text and its line count. Text without spaces (Japanese) still
    /// breaks where it reaches the edge.
    fn wrapped(&self, ctx: &Ctx<'_>) -> (crate::text::Buf<200>, i16) {
        let room = Self::W - 8;
        let mut out = crate::text::Buf::<200>::new();
        let (mut x, mut lines) = (0i16, 1i16);
        for (i, word) in self.message().split(' ').enumerate() {
            let w = ctx.width(word);
            let space = if i == 0 { 0 } else { ctx.width(" ") };
            if i > 0 && x > 0 && x + space + w > room {
                out.push("\n");
                x = 0;
                lines += 1;
            } else if i > 0 {
                out.push(" ");
                x += space;
            }
            out.push(word);
            x += w;
            while x > room {
                // A word wider than the line: the widget wraps it.
                x -= room;
                lines += 1;
            }
        }
        (out, lines)
    }

    pub fn rect(&self, ctx: &Ctx<'_>) -> Rect {
        let lines = self.wrapped(ctx).1.max(2);
        center(screen(), Self::W, ctx.line_h() * (lines + 4) + 12)
    }

    pub fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>) {
        let r = self.rect(ctx);
        if !touches(band, r) {
            return;
        }
        let lh = ctx.line_h();
        let mut body = crate::text::Buf::<200>::new();
        body.push(self.title);
        body.push("\n\n");
        body.push(self.wrapped(ctx).0.as_str());
        widget(pb, band, ctx, WidgetKind::Dialog, r, body.as_str(), false, 0, 0);
        if self.error {
            pb.fill_rect(Rect::new(r.x + 2, r.y + 2, 4, lh), ctx.theme.error());
        }
        let labels: [&str; 2] = match self.buttons {
            Buttons::Ok => [Common::Ok.get(ctx.lang), ""],
            Buttons::OkCancel => [Common::Ok.get(ctx.lang), Common::Cancel.get(ctx.lang)],
            Buttons::YesNo => [Common::Yes.get(ctx.lang), Common::No.get(ctx.lang)],
        };
        let by = r.bottom() as i16 - lh - 8;
        let mut x = r.x + r.w / 2 - 70;
        for (i, label) in labels.iter().enumerate() {
            if label.is_empty() {
                break;
            }
            let w = ((columns(label) + 2) * ctx.cell_w()).max(60);
            button(pb, band, ctx, Rect::new(x, by, w, lh + 4), label, self.focus as usize == i);
            x += w + 20;
        }
    }
}
