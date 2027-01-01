//! The pages of System Manager: header and navigation, the icon grid, the
//! games shelf, recent apps, system cards, the dense list, and the pages
//! opened over them. One layout for every theme; geometry is in constants
//! shared by painting, damage and keys.
use super::art::HERO_H;
use super::skin::{self, Cv, Face, Glyph, Look, clip, wrap2};
use super::{Category, Detail, FAVORITES, LIST_ROWS, Launcher, Overlay, S, Settings, TABS, Tile, View};
use crate::sys::System;
use crate::text::Buf;
use crate::ui::{self, Common, Ctx, Key, Lang, LineEdit};
use crate::{Damage, Effect};
use littledors_gui::render::{Color, PixelBuffer, Rect};

/// Navigation order (Tab). F1..F6 follow [`View::ALL`] instead.
pub const NAV: [View; 6] = [View::Home, View::Apps, View::Games, View::Recent, View::System, View::List];

/// Content area: x 10..310, y 46..296.
const X: i16 = 10;
const Y: i16 = 46;
const W: i16 = 300;
const CELL_W: i16 = 75;
const KEYS_Y: i16 = 302;
/// Info card of the grid views, and of Games.
const CARD: Rect = Rect::new(X, 230, W, 66);
const GAME_CARD: Rect = Rect::new(X, 220, W, 78);
const THUMB_Y: i16 = 164;
const TOOLS_Y: i16 = 240;
const ROW_H: i16 = 48;
const LIST_Y: i16 = 96;
const LIST_H: i16 = 21;
const SET_Y: i16 = 68;
const SET_H: i16 = 25;
const GUARD_Y: i16 = 167;
const GUARD_H: i16 = 21;
/// Live saver picture on the screen protection page.
pub const PREVIEW: Rect = Rect::new(40, 70, 240, 88);

pub const SETTINGS_ROWS: u8 = 8;
pub const GUARD_ROWS: u8 = 4;

/// 16 x 14 navigation glyphs in [`NAV`] order, MSB first.
static NAVI: [[u16; 14]; 6] = [
    [0x0180, 0x03C0, 0x07E0, 0x0FF0, 0x1FF8, 0x3FFC, 0x7FFE, 0x1FF8, 0x1FF8, 0x1E78, 0x1E78, 0x1E78, 0x1E78, 0x0000],
    [0x0000, 0x3E7C, 0x3E7C, 0x3E7C, 0x3E7C, 0x3E7C, 0x0000, 0x0000, 0x3E7C, 0x3E7C, 0x3E7C, 0x3E7C, 0x3E7C, 0x0000],
    [0x0000, 0x0000, 0x1FF8, 0x3FFC, 0x77F6, 0x63E2, 0x77F6, 0x7FFE, 0x7FFE, 0x7C3E, 0x781E, 0x300C, 0x0000, 0x0000],
    [0x07E0, 0x1FF8, 0x3E7C, 0x3E7C, 0x7E7E, 0x7E7E, 0x7E0E, 0x7FFE, 0x7FFE, 0x3FFC, 0x3FFC, 0x1FF8, 0x07E0, 0x0000],
    [0x0db0, 0x0db0, 0x3FFC, 0x3FFC, 0xF00F, 0x37EC, 0xF7EF, 0x37EC, 0xF7EF, 0x300C, 0x3FFC, 0x3FFC, 0x0db0, 0x0db0],
    [0x0000, 0x6FFE, 0x6FFE, 0x0000, 0x0000, 0x6FFE, 0x6FFE, 0x0000, 0x0000, 0x6FFE, 0x6FFE, 0x0000, 0x0000, 0x0000],
];

/// What the info card says about the selection.
struct CardText<'s> {
    name: Buf<96>,
    star: bool,
    desc: &'s str,
    error: bool,
    meta: Buf<96>,
}

fn navi(cv: &mut Cv<'_, '_>, k: usize, x: i16, y: i16, c: u32) {
    let color = Color::from_rgb565(skin::to565(c));
    for (j, row) in NAVI[k].iter().enumerate() {
        if cv.sees(x, y + j as i16, 16, 1) {
            cv.pb.draw_bitmap_1bpp(x, y + j as i16, 16, 1, &row.to_be_bytes(), color, None);
        }
    }
}

/// Where the time text of the header can be.
pub fn clock_rect() -> Rect {
    Rect::new(130, 0, 190, 22)
}

/// Header clock: only the characters that changed.
pub fn clock_change(ui: &Ctx<'_>, before: &str, after: &str) -> Rect {
    if ui.width(before) != ui.width(after) {
        return clock_rect();
    }
    ui::right_text_change(ui, 310, 2, before, after)
}

pub fn keys_rect() -> Rect {
    Rect::new(0, 300, 320, 20)
}

/// The clock row of the Status page.
pub fn status_time() -> Rect {
    Rect::new(X, Y + 209, W, 17)
}

impl Launcher {
    pub(super) fn skin(&self, ui: &Ctx<'_>) -> &'static skin::Skin {
        if ui.theme.mono { &skin::MONO } else { self.set.look.skin() }
    }

    /// Icon size, columns a vertical key moves by, and items per page.
    pub(super) fn shape(&self) -> (i16, usize, usize) {
        match self.view {
            View::Home | View::Apps if self.set.compact => (40, 4, 12),
            View::Home | View::Apps => (56, 4, 8),
            View::Games => (48, 5, 5),
            View::Recent => (40, 1, 5),
            View::System => (40, 4, 4),
            View::List => (16, 1, LIST_ROWS),
        }
    }

    /// Top left of the tile in `slot` of the page.
    fn tile_at(&self, slot: usize) -> (i16, i16) {
        let (size, cols, _) = self.shape();
        let (c, r) = ((slot % cols) as i16, (slot / cols) as i16);
        match self.view {
            View::Games => (12 + c * 61, THUMB_Y),
            View::Recent => (X + 8, Y + 5 + r * ROW_H),
            View::System => (X + c * CELL_W + (CELL_W - size) / 2, TOOLS_Y),
            View::List => (X + 6, LIST_Y + 2 + r * LIST_H),
            _ if self.set.compact => (X + c * CELL_W + (CELL_W - size) / 2, Y + 3 + r * 61),
            _ => (X + c * CELL_W + (CELL_W - size) / 2, Y + 8 + r * 88),
        }
    }

    /// Everything that focus changes in `slot`.
    fn slot_rect(&self, slot: usize) -> Rect {
        let (x, y) = self.tile_at(slot);
        match self.view {
            View::Games => Rect::new(x - 12, y - 12, 72, 72),
            View::Recent => Rect::new(X, y - 3, W, ROW_H - 2),
            View::System => Rect::new(x - 17, y - 4, 74, 62),
            View::List => Rect::new(X, y - 2, W, 20),
            _ if self.set.compact => Rect::new(x - 18, y - 12, 76, 71),
            _ => Rect::new(x - 12, y - 12, 80, 90),
        }
    }

    fn card_rect(&self) -> Option<Rect> {
        match self.view {
            View::Home | View::Apps => Some(CARD),
            View::Games => Some(GAME_CARD),
            _ => None,
        }
    }

    // ----------------------------------------------------- tile content ----

    fn tile_name(&self, t: Tile, l: Lang) -> &str {
        match t {
            Tile::App(i) => self.apps[usize::from(i)].as_ref().map_or("", |e| self.name_of(e, l)),
            Tile::Command => S::Command.get(l),
            Tile::Status => S::Status.get(l),
            Tile::Settings => S::Settings.get(l),
        }
    }

    fn tile_short(&self, t: Tile, l: Lang) -> &str {
        match t {
            Tile::App(i) => self.apps[usize::from(i)].as_ref().map_or("", |e| self.short_of(e, l)),
            Tile::Command => S::Command.get(l),
            Tile::Status => S::StatusShort.get(l),
            Tile::Settings => S::SettingsShort.get(l),
        }
    }

    fn tile_file(&self, t: Tile) -> Option<&str> {
        match t {
            Tile::App(i) => self.apps[usize::from(i)].as_ref().map(|e| e.file.as_str()),
            _ => None,
        }
    }

    fn starred(&self, t: Tile) -> bool {
        self.tile_file(t).is_some_and(|f| self.is_favorite(f))
    }

    pub(super) fn current(&self) -> Option<Tile> {
        if self.view == View::List {
            return (self.list.len > 0).then(|| Tile::App(self.list_view[self.list.sel]));
        }
        (self.grid_len > 0).then(|| self.grid[self.sel[self.view as usize].min(self.grid_len - 1)])
    }

    /// The first item on the visible page, and how many there are.
    fn page_start(&self) -> usize {
        if self.view == View::List {
            return self.list.top;
        }
        let per = self.shape().2;
        self.sel[self.view as usize] / per * per
    }

    /// The tile in `slot` of the visible page.
    pub(super) fn visible(&self, slot: usize) -> Option<Tile> {
        let i = self.page_start() + slot;
        if self.view == View::List {
            return (i < self.list.len && slot < LIST_ROWS).then(|| Tile::App(self.list_view[i]));
        }
        (i < self.grid_len && slot < self.shape().2).then(|| self.grid[i])
    }

    /// App whose title art Games shows; Mono never loads any.
    pub(super) fn hero_app(&self) -> Option<u8> {
        match self.current() {
            Some(Tile::App(i)) if self.view == View::Games && !self.mono_seen && self.has_art(i) => Some(i),
            _ => None,
        }
    }

    fn face(&self, t: Tile, size: i16, ui: &Ctx<'_>) -> Face<'_> {
        match t {
            Tile::App(i) => {
                if let Some(p) = self.art.picture(i, size).filter(|_| !ui.theme.mono && self.has_art(i)) {
                    return Face::Picture(p);
                }
                self.apps[usize::from(i)].as_ref().map_or(Face::Glyph(Glyph::Generic), |e| self.face_of(e))
            }
            Tile::Command => Face::Glyph(Glyph::Shell),
            Tile::Status => Face::Glyph(Glyph::System),
            Tile::Settings => Face::Glyph(Glyph::Settings),
        }
    }

    // ----------------------------------------------------------- damage ----

    pub(super) fn hero_damage(from: i16, to: i16) -> Rect {
        Rect::new(0, Y + from, 320, to - from)
    }

    /// Tiles on screen that show `app`.
    pub(super) fn art_damage(&self, app: u8, d: &mut Damage) {
        if matches!(self.overlay, Some(Overlay::Detail(_))) {
            d.push(Rect::new(X + 6, Y + 8, 56, 56));
            return;
        }
        let size = self.shape().0;
        for slot in 0..self.shape().2 {
            if self.visible(slot) == Some(Tile::App(app)) {
                let (x, y) = self.tile_at(slot);
                // The favorite badge may stick out of the tile.
                d.push(Rect::new(x, y - 3, size + 6, size + 3));
            }
        }
    }

    /// Move the focus; the same page needs only the two tiles and the card.
    fn focus(&mut self, to: usize, ui: &Ctx<'_>) -> Effect {
        let v = self.view as usize;
        let from = self.sel[v];
        if to == from || to >= self.grid_len {
            return Effect::None;
        }
        let per = self.shape().2;
        let same_page = from / per == to / per && self.message.is_none();
        if !same_page {
            self.sel[v] = to;
            self.message = None;
            return Effect::Repaint;
        }
        let mut d = Damage::new();
        // Where the focus is comes first, then what belongs to it.
        d.push(self.slot_rect(to % per));
        d.push(self.slot_rect(from % per));
        if self.view == View::Home || self.view == View::Apps {
            let old = self.card_text(ui).map(|c| (c.name, c.star, Buf::<96>::from(clip(ui, c.desc, W - 18).as_str()), c.meta));
            self.sel[v] = to;
            if let (Some((name, star, desc, meta)), Some(new)) = (old, self.card_text(ui)) {
                let mark = |on: bool| if on { 14 } else { 1 };
                let x = CARD.x + 9;
                d.push(ui::text_change(ui, x, CARD.y + 5, name.as_str(), new.name.as_str(), mark(star), mark(new.star), true));
                d.push(ui::text_change(ui, x, CARD.y + 23, desc.as_str(), clip(ui, new.desc, W - 18).as_str(), 0, 0, true));
                d.push(ui::text_change(ui, x, CARD.y + 47, meta.as_str(), new.meta.as_str(), 0, 0, true));
            }
        } else {
            self.sel[v] = to;
            if let Some(c) = self.card_rect() {
                d.push(c);
            }
            // Art still to be read replaces the band row by row; what is in
            // memory already (or has none) is painted now.
            if self.view == View::Games && self.hero_app().is_none_or(|i| self.art.hero(i).is_some_and(|h| h.2 > 0)) {
                d.push(Self::hero_damage(0, HERO_H));
            }
        }
        Effect::Damage(d)
    }

    fn card_text(&self, ui: &Ctx<'_>) -> Option<CardText<'_>> {
        let l = ui.lang;
        let t = self.current()?;
        let desc = match (self.message, t) {
            (Some(m), _) => m.get(l),
            (None, Tile::Command) => S::CommandDesc.get(l),
            (None, Tile::Status) => S::StatusDesc.get(l),
            (None, Tile::Settings) => S::SettingsDesc.get(l),
            (None, Tile::App(i)) => self.apps[usize::from(i)].as_ref().and_then(|e| self.desc_of(e, l)).unwrap_or(S::NoDesc.get(l)),
        };
        let mut meta = Buf::<96>::new();
        if let Tile::App(i) = t
            && let Some(e) = self.apps[usize::from(i)].as_ref()
        {
            let m = self.manifest(e);
            meta.push(m.and_then(|m| m.genre(l as usize)).unwrap_or(super::tab_label(e.category).get(l)));
            if let Some(v) = m.and_then(|m| m.version()) {
                meta.push(" · ");
                meta.push(v);
            }
            if e.sd {
                meta.push(" · SD");
            }
        }
        Some(CardText { name: clip(ui, self.tile_name(t, l), W - 40), star: self.starred(t), desc, error: self.message.is_some(), meta: clip(ui, meta.as_str(), W - 18) })
    }

    // ------------------------------------------------------------- keys ----

    pub(super) fn toggle_favorite(&mut self) -> Effect {
        let Some(file) = self.current().and_then(|t| self.tile_file(t)).map(Buf::<48>::from) else {
            return Effect::None;
        };
        if let Some(pos) = self.favorites.iter().position(|f| f.as_str() == file.as_str()) {
            let mut next = [Buf::<48>::new(); FAVORITES];
            let mut n = 0;
            for (i, f) in self.favorites.iter().enumerate() {
                if i != pos && !f.is_empty() {
                    next[n] = *f;
                    n += 1;
                }
            }
            self.favorites = next;
        } else if let Some(slot) = self.favorites.iter_mut().find(|f| f.is_empty()) {
            *slot = file;
        } else {
            self.message = Some(S::FavFull);
            return Effect::Repaint;
        }
        self.message = None;
        self.save_soon();
        if self.view == View::Home {
            // Home order follows the favorites: keep the focus on this app.
            self.want[View::Home as usize] = file;
            self.rebuild();
            return Effect::Repaint;
        }
        if self.overlay.is_some() {
            return Effect::Repaint;
        }
        let mut d = Damage::new();
        d.push(self.slot_rect(self.sel[self.view as usize] % self.shape().2));
        if let Some(c) = self.card_rect() {
            d.push(c);
        }
        d.push(clock_rect());
        Effect::Damage(d)
    }

    /// Letter / digit shortcut: next tile whose name or file starts with it.
    fn jump(&mut self, c: char, ui: &Ctx<'_>) -> Effect {
        let n = self.grid_len;
        let start = self.sel[self.view as usize];
        let hit = |t: Tile| {
            let first = |s: &str| s.chars().next().is_some_and(|f| f.to_lowercase().eq(c.to_lowercase()));
            first(self.tile_name(t, self.lang)) || self.tile_file(t).is_some_and(first)
        };
        match (1..=n).map(|k| (start + k) % n).find(|&i| hit(self.grid[i])) {
            Some(i) => self.focus(i, ui),
            None => Effect::None,
        }
    }

    pub(super) fn open_detail(&mut self, sys: &mut dyn System) -> Effect {
        let Some(Tile::App(app)) = self.current() else { return Effect::None };
        let Some(e) = self.apps[usize::from(app)] else { return Effect::None };
        let size = sys.stat(self.path_of(e.file.as_str()).as_str()).ok().map(|m| m.size);
        self.overlay = Some(Overlay::Detail(Detail { app, size, favorite: false }));
        Effect::Repaint
    }

    pub(super) fn key_grid(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        let v = self.view as usize;
        let (_, cols, per) = self.shape();
        let sel = self.sel[v];
        let n = self.grid_len;
        match key {
            Key::Right if sel + 1 < n => self.focus(sel + 1, ui),
            Key::Left if sel > 0 => self.focus(sel - 1, ui),
            Key::Down if sel + cols < n => self.focus(sel + cols, ui),
            // Last row: Down still moves to the last tile of the next page.
            Key::Down if (sel / per + 1) * per < n => self.focus(n - 1, ui),
            Key::Up if sel >= cols => self.focus(sel - cols, ui),
            Key::PageDown | Key::Char(']') if (sel / per + 1) * per < n => self.focus((sel + per).min(n - 1), ui),
            Key::PageUp | Key::Char('[') if sel >= per => self.focus(sel - per, ui),
            Key::Home => self.focus(0, ui),
            Key::End if n > 0 => self.focus(n - 1, ui),
            Key::Enter => match self.current() {
                Some(Tile::App(i)) => {
                    let file = self.apps[usize::from(i)].map(|e| e.file);
                    file.map_or(Effect::None, |f| self.launch(sys, f.as_str()))
                }
                // Under the lifecycle no Shell text leaves this app: the
                // command line is the IME command editor itself.
                Some(Tile::Command) if self.lifecycle => self.leave(sys, crate::sys::CONSOLE),
                Some(Tile::Command) => {
                    self.overlay = Some(Overlay::Command(LineEdit::new()));
                    Effect::Repaint
                }
                Some(Tile::Status) => {
                    self.info = sys.info();
                    self.overlay = Some(Overlay::Status);
                    Effect::Repaint
                }
                Some(Tile::Settings) => {
                    self.open_settings(sys);
                    Effect::Repaint
                }
                None => Effect::None,
            },
            Key::Char(' ') => self.toggle_favorite(),
            Key::Char('.') => self.open_detail(sys),
            Key::Char('/') => {
                self.search.clear();
                self.set_view(View::List, sys);
                Effect::Repaint
            }
            Key::Delete | Key::Backspace if self.view == View::Recent && n > 0 => {
                self.recent = [Buf::new(); super::RECENT];
                self.want[v] = Buf::new();
                self.rebuild();
                self.save(false);
                Effect::Repaint
            }
            Key::Esc if self.view != View::Home => {
                self.set_view(View::Home, sys);
                Effect::Repaint
            }
            Key::Esc => self.finish(),
            Key::Char(c) if c.is_alphanumeric() => self.jump(c, ui),
            _ => Effect::None,
        }
    }

    pub(super) fn key_overlay(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        match &mut self.overlay {
            Some(Overlay::Settings(s)) if s.guard.is_some() => return self.key_guard(key, sys),
            Some(Overlay::Settings(_)) => return self.key_settings(key, sys),
            _ => {}
        }
        match (&mut self.overlay, key) {
            (Some(Overlay::Status | Overlay::Command(_)), Key::Esc) | (Some(Overlay::Status), Key::Enter | Key::Backspace) => {
                self.overlay = None;
                Effect::Repaint
            }
            (Some(Overlay::Detail(_)), Key::Esc | Key::Backspace | Key::Char('.')) => {
                self.overlay = None;
                Effect::Repaint
            }
            (Some(Overlay::Detail(d)), Key::Left | Key::Right) => {
                d.favorite = !d.favorite;
                let mut dmg = Damage::new();
                dmg.push(Rect::new(X, Y + 210, W, 28));
                Effect::Damage(dmg)
            }
            (Some(Overlay::Detail(d)), Key::Enter) if !d.favorite => {
                let file = self.apps[usize::from(d.app)].map(|e| e.file);
                self.overlay = None;
                file.map_or(Effect::Repaint, |f| self.launch(sys, f.as_str()))
            }
            (Some(Overlay::Detail(_)), Key::Enter | Key::Char(' ')) => self.toggle_favorite(),
            (Some(Overlay::Command(edit)), Key::Enter) => {
                let line = Buf::<128>::from(edit.text().trim());
                if line.is_empty() {
                    self.overlay = None;
                    return Effect::Repaint;
                }
                // The editor-slot contract: the output line is the command.
                if sys.emit(line.as_str()).is_err() {
                    return Effect::None;
                }
                self.overlay = None;
                self.finish()
            }
            (Some(Overlay::Command(edit)), k) => {
                let cols = (W - 16) / ui.cell_w();
                if edit.key(k) {
                    edit.follow(cols);
                    let mut d = Damage::new();
                    d.push(command_field());
                    return Effect::Damage(d);
                }
                Effect::None
            }
            _ => Effect::None,
        }
    }

    pub(super) fn settings_row(row: u8) -> Rect {
        Rect::new(X, SET_Y + i16::from(row) * SET_H, W, SET_H - 1)
    }

    pub(super) fn guard_row(row: u8) -> Rect {
        Rect::new(X, GUARD_Y + i16::from(row) * GUARD_H, W, GUARD_H - 1)
    }

    /// Row of the list view, for moves that do not scroll.
    pub(super) fn list_row(slot: usize) -> Rect {
        Rect::new(X, LIST_Y + slot as i16 * LIST_H, W, 20)
    }

    // --------------------------------------------------------- painting ----

    #[inline(never)]
    pub(super) fn paint_page(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let s = self.skin(ui);
        let mut cv = Cv { pb, band, ui, s };
        let cv = &mut cv;
        if self.guard.asleep() {
            return self.saver.paint(cv);
        }
        cv.background();
        if cv.sees(0, 0, 320, 22) {
            cv.brand();
            cv.header_text(310, self.bar_text(ui.lang).as_str());
        }
        self.paint_nav(cv);
        match &self.overlay {
            Some(o) => self.paint_overlay(cv, o),
            None => match self.view {
                View::Home | View::Apps => self.paint_grid(cv),
                View::Games => self.paint_games(cv),
                View::Recent => self.paint_recent(cv),
                View::System => self.paint_system(cv),
                View::List => self.paint_list(cv),
            },
        }
        if cv.sees(0, KEYS_Y, 320, 16) {
            self.paint_keys(cv);
        }
    }

    /// Icon tabs; only the active one is spelled out, so any language fits.
    fn paint_nav(&self, cv: &mut Cv<'_, '_>) {
        if !cv.sees(0, 22, 320, 20) {
            return;
        }
        let s = cv.s;
        let label = self.view.label().get(cv.ui.lang);
        let lw = cv.ui.width(label);
        let mut x = X + (W - (lw + 34) - 5 * 30) / 2;
        for (k, &v) in NAV.iter().enumerate() {
            if v == self.view {
                cv.round(x, 22, lw + 32, 20, 10, s.pill);
                navi(cv, k, x + 8, 25, s.ink);
                cv.text(x + 27, 24, label, s.ink);
                x += lw + 34;
            } else {
                navi(cv, k, x + 7, 25, skin::mix(s.dim, s.panel[0], if s.look == Look::Mono { 0 } else { 50 }));
                x += 30;
            }
        }
    }

    #[inline(never)]
    fn paint_keys(&self, cv: &mut Cv<'_, '_>) {
        let (s, l) = (cv.s, cv.ui.lang);
        if let Some(m) = self.message.filter(|_| self.card_rect().is_none() || self.overlay.is_some()) {
            cv.fit(8, KEYS_Y, m.get(l), 304, s.error);
            return;
        }
        let run = ("ENTER", S::Run);
        let fav = ("SPC", S::Fav);
        let home = ("ESC", S::Home);
        let info = (".", S::Info);
        let keys: &[(&str, S)] = match (&self.overlay, self.view) {
            (Some(Overlay::Command(_)), _) => &[("ENTER", S::Run), ("ESC", S::Back)],
            (Some(Overlay::Status), _) => &[("ESC", S::Back)],
            (Some(Overlay::Settings(p)), _) if p.guard.is_some() => &[("< >", S::Change), ("P", S::Preview), ("ENTER", S::Save), ("ESC", S::Back)],
            (Some(Overlay::Settings(p)), _) if p.sel == 5 => &[("< >", S::Open), ("ENTER", S::Save), ("ESC", S::Cancel)],
            (Some(Overlay::Settings(_)), _) => &[("< >", S::Change), ("ENTER", S::Save), ("ESC", S::Cancel)],
            (Some(Overlay::Detail(_)), _) => &[("ENTER", S::Select), ("SPC", S::Fav), ("ESC", S::Back)],
            (None, View::Home) => &[run, fav, info, ("TAB", S::ViewKey)],
            (None, View::Recent) => &[run, ("DEL", S::Clear), info, home],
            (None, View::System) => &[("ENTER", S::Open), ("TAB", S::ViewKey), home],
            (None, View::List) => &[run, ("< >", S::Category), home],
            (None, _) => &[run, fav, info, home],
        };
        // Page dots: shape and colour.
        let per = self.shape().2;
        let pages = if self.overlay.is_some() || self.view == View::List { 1 } else { self.grid_len.div_ceil(per).max(1) };
        let mut limit = 314;
        if pages > 8 {
            // Too many for dots.
            let at = Buf::<8>::format(format_args!("{}/{pages}", self.page_start() / per + 1));
            limit -= cv.ui.width(at.as_str()) + 6;
            cv.right(314, KEYS_Y, at.as_str(), s.accent);
        } else if pages > 1 {
            limit -= pages as i16 * 9 + 4;
            for k in 0..pages {
                let c = if k == self.page_start() / per { s.accent } else { s.off };
                let (x, n) = (315 - (pages - k) as i16 * 9, if s.look == Look::Mono && k != self.page_start() / per { 2 } else { 6 });
                cv.round(x + (6 - n) / 2, KEYS_Y + 5 + (6 - n) / 2, n, n, 3, [c; 2]);
            }
        }
        // A key is shown whole or not at all; the last one always stays.
        let width = |k: &(&str, S)| k.0.len() as i16 * 6 + 7 + 5 + cv.ui.width(k.1.get(l));
        let total = |list: &[(&str, S)], gap: i16| list.iter().map(|k| width(k) + gap).sum::<i16>() - gap;
        let mut skip = usize::MAX;
        let mut gap = 12;
        if total(keys, 12) > limit - 8 {
            gap = 7;
            if total(keys, 7) > limit - 8 && keys.len() > 2 {
                skip = keys.len() - 2;
            }
        }
        let mut x = 8;
        for (i, k) in keys.iter().enumerate() {
            let w = width(k);
            if i == skip || x + w > limit {
                continue;
            }
            let cap = k.0.len() as i16 * 6 + 7;
            cv.round(x, KEYS_Y + 2, cap, 13, 3, [s.keycap[0]; 2]);
            cv.small(x + 4, KEYS_Y + 5, k.0, s.keycap[1]);
            cv.text(x + cap + 5, KEYS_Y, k.1.get(l), if s.look == Look::Light { s.fg } else { s.dim });
            x += w + gap;
        }
    }

    fn paint_tile(&self, cv: &mut Cv<'_, '_>, slot: usize, t: Tile, on: bool) {
        let size = self.shape().0;
        let (x, y) = self.tile_at(slot);
        if on {
            cv.focus(x, y, size);
        }
        cv.tile(self.face(t, size, cv.ui), x, y, size, on);
        if self.starred(t) {
            cv.badge(x + size - 7, y - 3, on);
        }
    }

    fn paint_grid(&self, cv: &mut Cv<'_, '_>) {
        let s = cv.s;
        self.paint_empty(cv);
        let (size, _, per) = self.shape();
        let sel = self.sel[self.view as usize] % per;
        for slot in 0..per {
            let Some(t) = self.visible(slot) else { break };
            let r = self.slot_rect(slot);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            self.paint_tile(cv, slot, t, slot == sel);
            let (x, y) = self.tile_at(slot);
            let y = y + size + if self.set.compact { 3 } else { 5 };
            if cv.sees(r.x, y, r.w, 16) {
                let label = clip(cv.ui, self.tile_short(t, cv.ui.lang), CELL_W - 3);
                let on = slot == sel;
                let c = if on { s.accent } else if s.look == Look::Light { s.fg } else { skin::mix(s.fg, s.dim, 90) };
                if on && s.look == Look::Mono {
                    // A shape cue besides the inverted tile.
                    let w = cv.ui.width(label.as_str()) + 4;
                    cv.fill(x + size / 2 - w / 2, y, w, 16, 0);
                    cv.center(x + size / 2, y, label.as_str(), 0xFFFFFF);
                } else {
                    cv.center(x + size / 2, y, label.as_str(), c);
                }
            }
        }
        self.paint_card(cv, CARD);
    }

    fn paint_empty(&self, cv: &mut Cv<'_, '_>) {
        if self.grid_len == 0 && cv.sees(X, 60, W, 16) {
            let m = if self.error { S::NoBin } else { S::NoApps };
            cv.center(160, 60, m.get(cv.ui.lang), cv.s.dim);
        }
    }

    #[inline(never)]
    fn paint_card(&self, cv: &mut Cv<'_, '_>, r: Rect) {
        if !cv.sees(r.x, r.y, r.w, r.h) {
            return;
        }
        cv.card(r.x, r.y, r.w, r.h);
        if !cv.sees(r.x, r.y + 5, r.w, r.h - 8) {
            return;
        }
        let Some(c) = self.card_text(cv.ui) else { return };
        let s = cv.s;
        let (x, room) = (r.x + 9, r.w - 18);
        if cv.sees(r.x, r.y + 5, r.w, 16) {
            let w = cv.bold(x, r.y + 5, c.name.as_str(), s.fg);
            if c.star {
                cv.star(x + w + 6, r.y + 9, if s.look == Look::Light { 0xD98A00 } else { s.star });
            }
        }
        let ink = if c.error { s.error } else { s.dim };
        if r.h >= 74 {
            let (a, b) = wrap2(cv.ui, c.desc, room);
            cv.text(x, r.y + 23, a, ink);
            if !b.is_empty() {
                cv.fit(x, r.y + 40, b, room, ink);
            }
        } else if cv.sees(x, r.y + 23, room, 16) {
            cv.fit(x, r.y + 23, c.desc, room, ink);
        }
        let meta = if s.look == Look::Light { s.accent } else { skin::mix(s.accent, s.fg, 50) };
        cv.text(x, r.y + r.h - 19, c.meta.as_str(), meta);
    }

    #[inline(never)]
    fn paint_games(&self, cv: &mut Cv<'_, '_>) {
        self.paint_hero(cv);
        self.paint_empty(cv);
        let per = self.shape().2;
        let sel = self.sel[View::Games as usize] % per;
        // The glow of the focused one lies under its neighbours.
        if let Some(t) = self.visible(sel) {
            self.paint_tile(cv, sel, t, true);
        }
        for slot in (0..per).filter(|&k| k != sel) {
            if let Some(t) = self.visible(slot) {
                self.paint_tile(cv, slot, t, false);
            }
        }
        if self.grid_len > 0 {
            self.paint_card(cv, GAME_CARD);
        }
    }

    /// Title art, or a band in the colours of the app's tile with its name.
    fn paint_hero(&self, cv: &mut Cv<'_, '_>) {
        if !cv.sees(0, Y, 320, HERO_H) {
            return;
        }
        let Some(t) = self.current() else { return };
        let art = match t {
            Tile::App(i) if !cv.ui.theme.mono && self.has_art(i) => self.art.hero(i),
            _ => None,
        };
        let ready = art.map_or(0, |a| a.2);
        if let Some((palette, index, rows)) = art {
            cv.band(Y, palette, index, rows);
        }
        if ready >= HERO_H || cv.band.bottom() as i16 <= Y + ready {
            return;
        }
        let prev = ui::clip(cv.pb, Rect::new(0, Y + ready, 320, HERO_H - ready));
        let face = self.face(t, 0, cv.ui);
        let ramp = Cv::ramp(match face { Face::Glyph(g) | Face::Bits(_, g) => g, Face::Picture(_) => Glyph::Games });
        let mono = cv.s.look == Look::Mono;
        if mono {
            cv.fill(0, Y + 2, 320, HERO_H - 14, 0);
        } else {
            // The last rows fade like title art does, by ramping to the page.
            let page = match cv.s.look { Look::Light => 0xF2F3F0, Look::Retro => 0x230F46, _ => 0x18265A };
            cv.round(0, Y, 320, 88, 0, [skin::mix(ramp[1], 0, 110), ramp[0]]);
            cv.round(0, Y + 88, 320, 24, 0, [ramp[0], page]);
        }
        cv.tile(face, 20, Y + 24, 56, false);
        let name = self.tile_name(t, cv.ui.lang);
        let room = 320 - 92 - 10;
        if cv.ui.width(name) * 2 <= room {
            if !mono {
                cv.title(94, Y + 38, name, skin::mix(ramp[1], 0, 160));
            }
            cv.title(92, Y + 36, name, 0xFFFFFF);
        } else {
            cv.bold(92, Y + 44, clip(cv.ui, name, room).as_str(), 0xFFFFFF);
        }
        ui::restore(cv.pb, prev);
    }

    #[inline(never)]
    fn paint_recent(&self, cv: &mut Cv<'_, '_>) {
        self.paint_empty(cv);
        let (s, l) = (cv.s, cv.ui.lang);
        let per = self.shape().2;
        let sel = self.sel[View::Recent as usize] % per;
        for slot in 0..per {
            let Some(t) = self.visible(slot) else { break };
            let r = self.slot_rect(slot);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            let on = slot == sel;
            if on {
                cv.select_row(r.x, r.y, r.w, r.h);
            }
            let (x, y) = self.tile_at(slot);
            cv.tile(self.face(t, 40, cv.ui), x, y, 40, false);
            let (fg, dim) = if on { (s.on_select[0], skin::mix(s.on_select[0], s.select[0], 50)) } else { (s.fg, s.dim) };
            if cv.sees(x, y + 2, W, 16) {
                cv.bold(x + 48, y + 2, clip(cv.ui, self.tile_name(t, l), W - 90).as_str(), fg);
            }
            if let Tile::App(i) = t && cv.sees(x, y + 20, W, 16) {
                let e = self.apps[usize::from(i)].as_ref();
                let desc = e.and_then(|e| self.desc_of(e, l)).unwrap_or(S::NoDesc.get(l));
                cv.fit(x + 48, y + 20, desc, W - 64, dim);
            }
            let rank = Buf::<8>::format(format_args!("#{}", self.page_start() + slot + 1));
            cv.small(r.x + r.w - 20, y + 6, rank.as_str(), if on { s.on_select[1] } else { s.off });
        }
    }

    #[inline(never)]
    fn paint_system(&self, cv: &mut Cv<'_, '_>) {
        let (s, l) = (cv.s, cv.ui.lang);
        let info = &self.info;
        let na = S::Unavailable.get(l);
        for k in 0..6 {
            let (x, y) = (X + (k % 2) * 152, Y + 2 + (k / 2) * 60);
            if !cv.sees(x, y, 148, 56) {
                continue;
            }
            cv.card(x, y, 148, 56);
            let mut bar = None;
            let mut missing = false;
            let mut some = |v: Option<Buf<48>>| {
                missing = v.is_none();
                v.unwrap_or(Buf::from(na))
            };
            let (title, value) = match k {
                0 => {
                    if let (Some(f), Some(t)) = (info.arena_free, info.arena_total) {
                        bar = Some((u64::from(t.saturating_sub(f)) * 1000 / u64::from(t.max(1))) as u32);
                    }
                    (S::SecMemory, some(info.arena_free.map(|f| match (l, info.psram_total) {
                        (Lang::En, Some(pt)) => Buf::format(format_args!("{}K + {}M PSRAM", f / 1024, pt / (1024 * 1024))),
                        (_, Some(pt)) => Buf::format(format_args!("{} {}K +{}M", S::Free.get(l), f / 1024, pt / (1024 * 1024))),
                        (Lang::En, None) => Buf::format(format_args!("{} KiB free", f / 1024)),
                        (_, None) => Buf::format(format_args!("{} {} KiB", S::Free.get(l), f / 1024)),
                    })))
                }
                1 => {
                    let d = if info.device.is_empty() { info.board } else { info.device };
                    (S::SecDevice, some((!d.is_empty()).then(|| Buf::from(d))))
                }
                2 => (S::SdCard, match self.sd {
                    Some(true) if self.locked => Buf::from(S::SdLocked.get(l)),
                    Some(true) => Buf::format(format_args!("{} {}", self.sd_apps, S::Apps.get(l))),
                    Some(false) => Buf::from(S::SdNone.get(l)),
                    None => some(None),
                }),
                3 => (S::Storage, Buf::from(self.root_text(l))),
                4 => match self.clock {
                    Some(_) => (S::Clock, self.clock_text(l)),
                    None => (S::UptimeLong, Buf::format(format_args!("{}:{:02}", self.now_ms / 3_600_000, self.now_ms / 60_000 % 60))),
                },
                _ => (S::Battery, some(self.battery.map(|b| Buf::format(format_args!("{b}%"))))),
            };
            cv.text(x + 9, y + 5, title.get(l), s.dim);
            cv.fit(x + 9, y + 24, value.as_str(), 132, if missing { s.off } else { s.fg });
            if let Some(b) = bar {
                cv.meter(x + 9, y + 43, 130, b);
            }
        }
        let sel = self.sel[View::System as usize] % 4;
        for slot in 0..4 {
            let Some(t) = self.visible(slot) else { break };
            let r = self.slot_rect(slot);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            let on = slot == sel;
            if on {
                cv.select_row(r.x, r.y, r.w, r.h);
            }
            let (x, y) = self.tile_at(slot);
            cv.tile(self.face(t, 40, cv.ui), x, y, 40, false);
            if cv.sees(x, y + 41, 40, 16) {
                cv.center(x + 20, y + 41, clip(cv.ui, self.tile_short(t, l), 72).as_str(), if on { s.on_select[1] } else { s.fg });
            }
        }
    }

    /// Damage of the time card when the shown minute changes.
    pub(super) fn time_card() -> Rect {
        Rect::new(X + 9, Y + 2 + 120 + 24, 132, 16)
    }

    #[inline(never)]
    fn paint_list(&self, cv: &mut Cv<'_, '_>) {
        let (s, l) = (cv.s, cv.ui.lang);
        if cv.sees(X, Y + 1, W, 19) {
            // The strip scrolls so the active category stays visible.
            let width = |c: Category| cv.ui.width(super::tab_label(c).get(l)) + 12;
            let mut first = 0;
            while TABS[first..=self.tab].iter().map(|&c| width(c) + 4).sum::<i16>() > W + 4 {
                first += 1;
            }
            let mut x = X;
            for (i, &c) in TABS.iter().enumerate().skip(first) {
                let label = super::tab_label(c).get(l);
                let w = cv.ui.width(label) + 12;
                if x + w > X + W {
                    break;
                }
                let on = i == self.tab;
                cv.round(x, Y + 1, w, 19, 9, if on { s.pill } else { [s.panel[0]; 2] });
                cv.text(x + 6, Y + 2, label, if on { s.ink } else { s.dim });
                x += w + 4;
            }
        }
        if cv.sees(X, Y + 24, W, 22) {
            cv.card(X, Y + 24, W, 22);
            if self.search.is_empty() {
                cv.text(X + 8, Y + 27, Common::Search.get(l), s.off);
            } else {
                let w = cv.text(X + 8, Y + 27, self.search.as_str(), s.fg);
                cv.fill(X + 9 + w, Y + 28, 1, 14, s.accent);
            }
            let n = Buf::<16>::format(format_args!("{}", self.list.len));
            cv.right(X + W - 8, Y + 27, n.as_str(), s.dim);
        }
        if self.list.len == 0 {
            cv.center(160, LIST_Y + 20, if self.error { S::NoBin } else { S::NoApps }.get(l), s.dim);
        }
        for slot in 0..LIST_ROWS {
            let Some(t @ Tile::App(i)) = self.visible(slot) else { break };
            let r = Self::list_row(slot);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            let on = self.list.top + slot == self.list.sel;
            if on {
                cv.select_row(r.x, r.y, r.w, r.h);
            }
            cv.mini(self.face(t, 16, cv.ui), r.x + 6, r.y + 2, on);
            let Some(e) = self.apps[usize::from(i)].as_ref() else { continue };
            let mut file = Buf::<24>::from(if e.sd { "sd:" } else { "" });
            file.push(e.file.as_str());
            let fw = file.len() as i16 * 6;
            let room = W - 44 - fw - if self.starred(t) { 12 } else { 0 };
            let w = cv.fit(r.x + 28, r.y + 1, self.name_of(e, l), room, if on { s.on_select[0] } else { s.fg });
            if self.starred(t) {
                cv.star(r.x + 32 + w, r.y + 6, if on || s.look != Look::Light { if on { s.on_select[1] } else { s.star } } else { 0xD98A00 });
            }
            cv.small(r.x + W - fw - 8, r.y + 6, file.as_str(), if on { s.on_select[0] } else { s.dim });
        }
    }

    // --------------------------------------------------- pages over all ----

    /// Label left, value right; the selected value sits between arrows.
    fn option_row(&self, cv: &mut Cv<'_, '_>, r: Rect, label: &str, value: &str, on: bool, off: bool) {
        if !cv.sees(r.x, r.y, r.w, r.h) {
            return;
        }
        let s = cv.s;
        if on {
            cv.select_row(r.x, r.y, r.w, r.h);
        }
        let y = r.y + (r.h - 16) / 2;
        if !cv.sees(r.x, y, r.w, 16) {
            return;
        }
        let ink = if off { s.off } else if on { s.on_select[0] } else { s.fg };
        let w = cv.text(r.x + 10, y, label, ink);
        let vc = if off { s.off } else if on { s.on_select[1] } else { s.dim };
        let v = clip(cv.ui, value, r.w - w - 34 - if on { 32 } else { 0 });
        if on {
            let v = Buf::<128>::format(format_args!("< {} >", v.as_str()));
            cv.right(r.x + r.w - 10, y, v.as_str(), vc);
        } else {
            cv.right(r.x + r.w - 10, y, v.as_str(), vc);
        }
    }

    #[inline(never)]
    fn paint_settings(&self, cv: &mut Cv<'_, '_>, p: &Settings) {
        let l = cv.ui.lang;
        cv.bold(X + 4, Y + 2, S::Settings.get(l), cv.s.fg);
        if !self.writable && cv.sees(X, Y + 2, W, 16) {
            let note = clip(cv.ui, S::SessionOnly.get(l), 190);
            cv.right(X + W - 4, Y + 2, note.as_str(), cv.s.error);
        }
        let favs = self.favorites.iter().filter(|f| !f.is_empty()).count();
        for row in 0..=SETTINGS_ROWS {
            let r = Self::settings_row(row);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            let mut text = Buf::<64>::new();
            let mut off = false;
            let (label, value) = match row {
                0 => (S::Language, crate::prefs::lang_name(self.pref_lang.unwrap_or(l))),
                1 => (S::Theme, look_name(self.shown_look(cv.ui.theme.mono)).get(l)),
                2 => (S::Grid, if self.set.compact { S::Compact } else { S::Standard }.get(l)),
                3 => (S::Order, [S::OrderUsual, S::OrderName, S::OrderGroup][usize::from(self.set.order)].get(l)),
                4 => (S::StartView, self.start_view.unwrap_or(View::Home).label().get(l)),
                5 => {
                    minutes(&mut text, super::IDLE[usize::from(self.set.idle)], l);
                    text.push(" …");
                    (S::Protection, text.as_str())
                }
                6 => {
                    off = self.sound.unavailable();
                    (S::Sounds, if off { S::Unavailable } else if self.set.sound { S::On } else { S::Off }.get(l))
                }
                7 => {
                    let _ = core::fmt::Write::write_fmt(&mut text, format_args!("{}{favs}", if p.clear_favorites { "→ 0 / " } else { "" }));
                    (S::ClearFav, text.as_str())
                }
                // This board gives apps no brightness control.
                _ => {
                    off = true;
                    (S::Brightness, S::Unavailable.get(l))
                }
            };
            self.option_row(cv, r, label.get(l), value, p.sel == row, off);
        }
    }

    #[inline(never)]
    fn paint_guard(&self, cv: &mut Cv<'_, '_>, sel: u8) {
        let l = cv.ui.lang;
        cv.bold(X + 4, Y + 2, S::Protection.get(l), cv.s.fg);
        cv.card(PREVIEW.x - 3, PREVIEW.y - 3, PREVIEW.w + 6, PREVIEW.h + 6);
        self.saver.paint(cv);
        for row in 0..GUARD_ROWS + 2 {
            let r = Self::guard_row(row);
            if !cv.sees(r.x, r.y, r.w, r.h) {
                continue;
            }
            let mut text = Buf::<64>::new();
            let off = row >= GUARD_ROWS;
            let (label, value) = match row {
                0 => (S::SaverKind, saver_name(self.set.saver).get(l)),
                1 => {
                    minutes(&mut text, super::IDLE[usize::from(self.set.idle)], l);
                    (S::SaverAfter, text.as_str())
                }
                2 => {
                    minutes(&mut text, super::BLACK[usize::from(self.set.black)], l);
                    (S::BlackAfter, text.as_str())
                }
                3 => (S::Motion, [S::Eco, S::Standard, S::Showcase][usize::from(self.set.level)].get(l)),
                4 => (S::Dimming, S::Unavailable.get(l)),
                _ => (S::PanelOff, S::Unavailable.get(l)),
            };
            self.option_row(cv, r, label.get(l), value, sel == row, off);
        }
    }

    #[inline(never)]
    fn paint_detail(&self, cv: &mut Cv<'_, '_>, d: &Detail) {
        let (s, l) = (cv.s, cv.ui.lang);
        let t = Tile::App(d.app);
        let Some(e) = self.apps[usize::from(d.app)].as_ref() else { return };
        let m = self.manifest(e);
        cv.tile(self.face(t, 56, cv.ui), X + 6, Y + 8, 56, false);
        if cv.sees(X, Y + 8, W, 72) {
            let star = self.starred(t);
            let w = cv.bold(X + 74, Y + 8, clip(cv.ui, self.name_of(e, l), W - 94).as_str(), s.fg);
            if star {
                cv.star(X + 82 + w, Y + 12, if s.look == Look::Light { 0xD98A00 } else { s.star });
            }
            let kind = m.and_then(|m| m.genre(l as usize)).unwrap_or(super::tab_label(e.category).get(l));
            cv.text(X + 74, Y + 26, kind, s.accent);
            let (a, b) = wrap2(cv.ui, self.desc_of(e, l).unwrap_or(S::NoDesc.get(l)), W - 80);
            cv.text(X + 74, Y + 44, a, s.dim);
            cv.fit(X + 74, Y + 60, b, W - 80, s.dim);
        }
        let y0 = Y + 84;
        if cv.sees(X, y0, W, 118) {
            cv.card(X, y0, W, 118);
            for k in 0..5 {
                let y = y0 + 6 + k * 22;
                if !cv.sees(X, y, W, 16) {
                    continue;
                }
                let mut v = Buf::<64>::new();
                let label = match k {
                    0 => {
                        v = self.path_of(e.file.as_str());
                        S::Location
                    }
                    1 => {
                        if let Some(n) = d.size {
                            v.push(crate::text::size(n).as_str());
                        }
                        S::Size
                    }
                    2 => {
                        v.push(m.and_then(|m| m.version()).unwrap_or(""));
                        S::Version
                    }
                    3 => {
                        v.push(if e.sd { S::SdCard } else { S::Internal }.get(l));
                        S::StoredOn
                    }
                    _ => {
                        if let Some(n) = self.recent.iter().position(|r| r.as_str() == e.file.as_str()) {
                            let _ = core::fmt::Write::write_fmt(&mut v, format_args!("#{}", n + 1));
                        } else {
                            v.push("-");
                        }
                        S::Recent
                    }
                };
                let missing = v.is_empty();
                if missing {
                    v.push(S::Unavailable.get(l));
                }
                let w = cv.text(X + 10, y, label.get(l), s.dim);
                cv.right(X + W - 10, y, clip(cv.ui, v.as_str(), W - w - 30).as_str(), if missing { s.off } else { s.fg });
            }
        }
        let y = Y + 210;
        if cv.sees(X, y, W, 28) {
            let half = W / 2 - 4;
            cv.select_row(X + if d.favorite { W / 2 + 4 } else { 0 }, y, half, 28);
            let ink = |on: bool| if on { s.on_select[1] } else { s.fg };
            cv.center(X + W / 4, y + 6, S::Run.get(l), ink(!d.favorite));
            let fav = if self.starred(t) { S::Unfav } else { S::AddFav };
            cv.center(X + W * 3 / 4, y + 6, fav.get(l), ink(d.favorite));
        }
    }

    fn paint_overlay(&self, cv: &mut Cv<'_, '_>, o: &Overlay) {
        match o {
            Overlay::Settings(p) => match p.guard {
                Some(sel) => self.paint_guard(cv, sel),
                None => self.paint_settings(cv, p),
            },
            Overlay::Detail(d) => self.paint_detail(cv, d),
            Overlay::Status => self.paint_status(cv),
            Overlay::Command(edit) => {
                let l = cv.ui.lang;
                cv.bold(X + 4, Y + 2, S::Command.get(l), cv.s.fg);
                let f = command_field();
                cv.card(f.x - 4, f.y - 4, f.w + 8, f.h + 8);
                edit.paint(cv.pb, cv.band, cv.ui, f, true);
                cv.text(X + 4, f.y + f.h + 12, S::CommandDesc.get(l), cv.s.dim);
            }
        }
    }

    /// What the OS reports, in words. A missing source is said so.
    #[inline(never)]
    fn paint_status(&self, cv: &mut Cv<'_, '_>) {
        let (s, l) = (cv.s, cv.ui.lang);
        let na = S::Unavailable.get(l);
        let info = &self.info;
        let mut y = Y + 1;
        for k in 0..14 {
            let mut v = Buf::<128>::new();
            let head = match k {
                0 => Some(S::SecOs),
                4 => Some(S::SecDevice),
                6 => Some(S::SecMemory),
                8 => Some(S::SecStorage),
                11 => Some(S::SecPower),
                _ => None,
            };
            if head.is_some() && k > 0 {
                y += 2;
            }
            let at = y;
            y += 16;
            if k == 7 {
                y += 13;
            }
            if !cv.sees(X, at, W, 30) {
                continue;
            }
            if let Some(h) = head {
                cv.text(X, at, h.get(l), s.accent);
                continue;
            }
            use core::fmt::Write;
            let _ = match k {
                1 => match (info.os_version(), info.abi, info.lifecycle) {
                    (Some(n), Some([a0, a1]), Some([l0, l1])) => write!(v, "LittleDOrS {n}  ABI {a0}.{a1}  LC {l0}.{l1}"),
                    (Some(n), _, _) => write!(v, "LittleDOrS {n}"),
                    _ => write!(v, "LittleDOrS ({})", S::VersionNone.get(l)),
                },
                2 => write!(v, "{} {}", S::Title.get(l), super::VERSION),
                3 => write!(v, "(C) 2026 Siska Tech Lab."),
                5 => {
                    let d = if info.device.is_empty() { info.board } else { info.device };
                    write!(v, "{}  {}  {}", if d.is_empty() { na } else { d }, info.cpu().unwrap_or(""), info.profile.unwrap_or(""))
                }
                7 => match (info.arena_free, info.arena_total, info.psram_free, info.psram_total) {
                    (Some(f), Some(t), Some(pf), Some(pt)) => write!(
                        v,
                        "SRAM {}/{}K  PSRAM {}/{}K {} e:{}",
                        f / 1024, t / 1024, pf / 1024, pt / 1024,
                        info.psram_profile.unwrap_or(""), info.psram_errors
                    ),
                    (Some(f), Some(t), _, _) => write!(v, "Arena {}/{} KiB {}", f / 1024, t / 1024, S::Free.get(l)),
                    (Some(f), None, _, _) => write!(v, "Arena {} KiB {}", f / 1024, S::Free.get(l)),
                    _ => write!(v, "Arena {na}"),
                },
                9 => write!(v, "{}: {}  SD: {}", S::Storage.get(l), self.root_text(l), self.sd_text(l)),
                10 => write!(v, "{}: {na}", S::Flash.get(l)),
                12 => write!(v, "{}", self.clock_text(l).as_str()),
                _ => match self.battery {
                    Some(b) => write!(v, "{}: {b}%", S::Battery.get(l)),
                    None => write!(v, "{}: {na}", S::Battery.get(l)),
                },
            };
            cv.fit(X + 12, at, v.as_str(), W - 14, s.fg);
            if k == 7
                && let (Some(f), Some(t)) = (info.arena_free, info.arena_total)
            {
                cv.meter(X + 12, at + 19, W - 24, (u64::from(t.saturating_sub(f)) * 1000 / u64::from(t.max(1))) as u32);
            }
        }
    }
}

fn command_field() -> Rect {
    Rect::new(X + 4, Y + 30, W - 8, 22)
}

fn look_name(l: Look) -> S {
    match l {
        Look::Dark => S::ThemeDark,
        Look::Light => S::ThemeLight,
        Look::Retro => S::ThemeRetro,
        Look::Mono => S::ThemeMono,
    }
}

fn saver_name(k: super::saver::Kind) -> S {
    use super::saver::Kind;
    match k {
        Kind::Stars => S::SaverStars,
        Kind::Logo => S::SaverLogo,
        Kind::Plasma => S::SaverPlasma,
        Kind::Aurora => S::SaverAurora,
        Kind::Orbit => S::SaverOrbit,
        Kind::Clock => S::SaverClock,
        Kind::Black => S::SaverBlack,
    }
}

fn minutes(out: &mut Buf<64>, n: u8, l: Lang) {
    if n == 0 {
        out.push(S::Off.get(l));
    } else {
        let _ = core::fmt::Write::write_fmt(out, format_args!("{n}{}", S::Minutes.get(l)));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// Width in the 8 x 16 face, the wider one: ASCII and Vietnamese take one
    /// cell, Japanese two.
    fn w(s: &str) -> i16 {
        s.chars().map(|c| if matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}') { 16 } else { 8 }).sum()
    }

    /// No label of the shell itself is cut, in any language and setting.
    #[test]
    fn every_label_fits_its_place_in_every_language() {
        let mut bad = std::vec::Vec::new();
        for l in Lang::ALL {
            let mut fits = |what: &str, s: &str, px: i16, room: i16| {
                if px > room {
                    bad.push(std::format!("{l:?} {what}: {s} {px} > {room}"));
                }
            };
            // "< value >" beside its label.
            let row = |label: S, value: &str| w(label.get(l)) + w(value) + 34 + 32;
            for look in Look::ALL {
                fits("theme", look_name(look).get(l), row(S::Theme, look_name(look).get(l)), W);
            }
            for (label, values) in [
                (S::Grid, &[S::Compact, S::Standard][..]),
                (S::Order, &[S::OrderUsual, S::OrderName, S::OrderGroup]),
                (S::StartView, &[S::Home, S::AppsView, S::Games, S::Recent, S::System, S::List]),
                (S::Sounds, &[S::On, S::Off, S::Unavailable]),
                (S::Brightness, &[S::Unavailable]),
                (S::Dimming, &[S::Unavailable]),
                (S::PanelOff, &[S::Unavailable]),
                (S::Motion, &[S::Eco, S::Standard, S::Showcase]),
            ] {
                for v in values {
                    fits("row", v.get(l), row(label, v.get(l)), W);
                }
            }
            for k in super::super::Kind::ALL {
                fits("saver", saver_name(k).get(l), row(S::SaverKind, saver_name(k).get(l)), W);
            }
            for n in 0..6 {
                for (label, list) in [(S::SaverAfter, super::super::IDLE), (S::BlackAfter, super::super::BLACK), (S::Protection, super::super::IDLE)] {
                    let mut v = Buf::<64>::new();
                    minutes(&mut v, list[n], l);
                    v.push(" …");
                    fits("time", v.as_str(), row(label, v.as_str()), W);
                }
            }
            fits("read-only note", S::SessionOnly.get(l), w(S::SessionOnly.get(l)), 190);
            for v in NAV {
                fits("tab", v.label().get(l), w(v.label().get(l)) + 34 + 5 * 30, W);
            }
            for t in [S::Command, S::StatusShort, S::SettingsShort] {
                fits("tile", t.get(l), w(t.get(l)), CELL_W - 3);
            }
            for t in [S::CommandDesc, S::StatusDesc, S::SettingsDesc, S::NoDesc, S::Missing, S::FavFull, S::NotFound, S::StartFailed, S::TooDeep, S::AppError, S::CheckCard] {
                fits("card", t.get(l), w(t.get(l)), W - 18);
            }
            for t in [S::SecMemory, S::SecDevice, S::SdCard, S::Storage, S::Clock, S::UptimeLong, S::Battery, S::SdNone, S::Unavailable, S::Writable, S::SdLocked] {
                fits("system", t.get(l), w(t.get(l)), 132);
            }
            fits("header", S::Saving.get(l), w(S::Saving.get(l)), 160);
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }
}
