//! A4 — Minimal Widget Set (Hybrid Flash Template 24 B + RAM State 12 B).

use crate::font::{self, FontProvider};
use crate::input::{EventKind, GuiEvent, key};
use crate::render::{Color, DirtyList, PixelBuffer, Rect};
use littledors_sdk::{INVALID, NO_RESOURCE};

pub type WidgetId = u8;
pub const WIDGET_NONE: WidgetId = 0xFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WidgetKind {
    Label = 0,
    Button = 1,
    List = 2,
    Menu = 3,
    TextField = 4,
    Checkbox = 5,
    ProgressBar = 6,
    StatusBar = 7,
    SoftkeyBar = 8,
    Dialog = 9,
    ScrollView = 10,
    SimpleGraph = 11,
    CandidateBar = 12,
}

pub mod wflags {
    pub const VISIBLE: u8 = 1 << 0;
    pub const ENABLED: u8 = 1 << 1;
    pub const FOCUSABLE: u8 = 1 << 2;
    pub const FOCUSED: u8 = 1 << 3;
    pub const CHECKED: u8 = 1 << 4;
    pub const DIRTY: u8 = 1 << 5;
    pub const INVERT: u8 = 1 << 6;
}

/// Immutable Flash/XIP widget template: strictly 24 bytes (Research-02 target).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetTemplate {
    pub id: WidgetId,
    pub kind: WidgetKind,
    pub parent: WidgetId,
    pub flags: u8,
    pub rect: Rect,
    pub text_id: u16,
    pub key: u8,
    pub style: u8,
    pub min_val: u16,
    pub max_val: u16,
    pub extra: u32,
}

const _: () = assert!(core::mem::size_of::<WidgetTemplate>() == 24);

impl WidgetTemplate {
    pub const fn new(id: WidgetId, kind: WidgetKind, rect: Rect, text_id: u16) -> Self {
        let focusable = matches!(
            kind,
            WidgetKind::Button
                | WidgetKind::List
                | WidgetKind::Menu
                | WidgetKind::TextField
                | WidgetKind::Checkbox
                | WidgetKind::ScrollView
        );
        Self {
            id,
            kind,
            parent: WIDGET_NONE,
            flags: wflags::VISIBLE | wflags::ENABLED | if focusable { wflags::FOCUSABLE } else { 0 },
            rect,
            text_id,
            key: 0,
            style: 0,
            min_val: 0,
            max_val: 100,
            extra: 0,
        }
    }
}

/// Mutable RAM widget state: strictly 12 bytes (Research-02 target).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WidgetState {
    pub abs: Rect,
    pub flags: u8,
    pub aux: u8,
    pub value: u16,
}

const _: () = assert!(core::mem::size_of::<WidgetState>() == 12);

/// Fixed-capacity widget tree (`N` widgets, zero heap, panic-free).
pub struct WidgetTree<const N: usize> {
    templates: [Option<WidgetTemplate>; N],
    states: [WidgetState; N],
    count: usize,
    focus: WidgetId,
    pub epaper_mode: bool,
    pub dark_theme: bool,
}

impl<const N: usize> WidgetTree<N> {
    pub const fn new(epaper_mode: bool, dark_theme: bool) -> Self {
        Self {
            templates: [None; N],
            states: [WidgetState {
                abs: Rect::EMPTY,
                flags: 0,
                aux: 0,
                value: 0,
            }; N],
            count: 0,
            focus: WIDGET_NONE,
            epaper_mode,
            dark_theme,
        }
    }

    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    pub const fn focused(&self) -> WidgetId {
        self.focus
    }

    pub fn clear(&mut self) {
        for i in 0..N {
            self.templates[i] = None;
            self.states[i] = WidgetState::default();
        }
        self.count = 0;
        self.focus = WIDGET_NONE;
    }

    pub fn add(&mut self, mut tpl: WidgetTemplate) -> Result<usize, i32> {
        if tpl.id == WIDGET_NONE || self.index_of(tpl.id).is_some() {
            return Err(INVALID);
        }
        if self.index_of(tpl.parent).is_none() {
            tpl.parent = WIDGET_NONE;
        }
        let idx = self.templates.iter().position(Option::is_none).ok_or(NO_RESOURCE)?;
        self.templates[idx] = Some(tpl);
        self.states[idx] = WidgetState {
            abs: tpl.rect,
            flags: (tpl.flags & !wflags::FOCUSED) | wflags::DIRTY,
            aux: 0,
            value: tpl.min_val,
        };
        self.count += 1;
        if self.focus == WIDGET_NONE && self.can_focus(idx) {
            self.focus = tpl.id;
            self.states[idx].flags |= wflags::FOCUSED;
        }
        Ok(idx)
    }

    /// Remove one widget and reparent its direct children without moving them.
    pub fn remove<const D: usize>(
        &mut self,
        idx: usize,
        dirty: &mut DirtyList<D>,
    ) -> Result<WidgetTemplate, i32> {
        let tpl = self.templates.get_mut(idx).and_then(Option::take).ok_or(INVALID)?;
        dirty.push(self.states[idx].abs);
        self.states[idx] = WidgetState::default();
        self.count -= 1;
        if self.focus == tpl.id {
            self.focus = WIDGET_NONE;
        }
        for child in self.templates.iter_mut().flatten() {
            if child.parent == tpl.id {
                child.parent = tpl.parent;
            }
        }
        Ok(tpl)
    }

    fn index_of(&self, id: WidgetId) -> Option<usize> {
        self.templates.iter().position(|tpl| tpl.is_some_and(|tpl| tpl.id == id))
    }

    pub fn state(&self, idx: usize) -> Option<WidgetState> {
        self.templates.get(idx)?.as_ref()?;
        Some(self.states[idx])
    }

    pub fn set_value<const D: usize>(
        &mut self,
        idx: usize,
        value: u16,
        dirty: &mut DirtyList<D>,
    ) -> Result<(), i32> {
        if self.state(idx).is_none() {
            return Err(INVALID);
        }
        let Some(st) = self.states.get_mut(idx) else {
            return Err(INVALID);
        };
        if st.value != value {
            st.value = value;
            st.flags |= wflags::DIRTY;
            dirty.push(st.abs);
        }
        Ok(())
    }

    pub fn set_aux<const D: usize>(
        &mut self,
        idx: usize,
        aux: u8,
        dirty: &mut DirtyList<D>,
    ) -> Result<(), i32> {
        if self.state(idx).is_none() {
            return Err(INVALID);
        }
        let Some(st) = self.states.get_mut(idx) else {
            return Err(INVALID);
        };
        if st.aux != aux {
            st.aux = aux;
            st.flags |= wflags::DIRTY;
            dirty.push(st.abs);
        }
        Ok(())
    }

    pub fn toggle_checked<const D: usize>(
        &mut self,
        idx: usize,
        dirty: &mut DirtyList<D>,
    ) -> Result<bool, i32> {
        if self.state(idx).is_none() {
            return Err(INVALID);
        }
        let Some(st) = self.states.get_mut(idx) else {
            return Err(INVALID);
        };
        st.flags ^= wflags::CHECKED;
        st.flags |= wflags::DIRTY;
        dirty.push(st.abs);
        Ok((st.flags & wflags::CHECKED) != 0)
    }

    pub fn focus_next<const D: usize>(&mut self, dirty: &mut DirtyList<D>) -> WidgetId {
        self.move_focus(1, dirty)
    }

    pub fn focus_prev<const D: usize>(&mut self, dirty: &mut DirtyList<D>) -> WidgetId {
        self.move_focus(-1, dirty)
    }

    fn can_focus(&self, idx: usize) -> bool {
        const REQUIRED: u8 = wflags::VISIBLE | wflags::ENABLED | wflags::FOCUSABLE;
        self.state(idx).is_some_and(|state| state.flags & REQUIRED == REQUIRED)
    }

    pub fn clear_focus<const D: usize>(&mut self, dirty: &mut DirtyList<D>) {
        if let Some(old) = self.index_of(self.focus) {
            self.states[old].flags &= !wflags::FOCUSED;
            dirty.push(self.states[old].abs);
        }
        self.focus = WIDGET_NONE;
    }

    pub fn set_focus<const D: usize>(
        &mut self,
        idx: usize,
        dirty: &mut DirtyList<D>,
    ) -> Result<(), i32> {
        if !self.can_focus(idx) {
            return Err(INVALID);
        }
        let id = self.templates[idx].ok_or(INVALID)?.id;
        if self.focus != id {
            self.clear_focus(dirty);
            self.focus = id;
            self.states[idx].flags |= wflags::FOCUSED;
            dirty.push(self.states[idx].abs);
        }
        Ok(())
    }

    fn move_focus<const D: usize>(&mut self, step: isize, dirty: &mut DirtyList<D>) -> WidgetId {
        if self.count == 0 {
            return WIDGET_NONE;
        }
        let mut next = self.index_of(self.focus).unwrap_or(if step > 0 { N - 1 } else { 0 });
        for _ in 0..N {
            next = if step > 0 { (next + 1) % N } else { (next + N - 1) % N };
            if self.set_focus(next, dirty).is_ok() {
                break;
            }
        }
        self.focus
    }

    /// Handle a GUI event, updating focus/values and marking dirty rects.
    /// Returns `Some(activated_widget_id)` if a Button/Menu/Checkbox was triggered.
    pub fn handle_event<const D: usize>(
        &mut self,
        ev: GuiEvent,
        dirty: &mut DirtyList<D>,
    ) -> Option<WidgetId> {
        match ev.kind {
            EventKind::PointerDown | EventKind::TouchDown => {
                for i in 0..N {
                    if let Some(t) = self.templates[i]
                        && (self.states[i].flags & (wflags::VISIBLE | wflags::ENABLED))
                            == (wflags::VISIBLE | wflags::ENABLED)
                        && self.states[i].abs.contains_point(ev.x, ev.y)
                    {
                        let _ = self.set_focus(i, dirty);
                        if t.kind == WidgetKind::Checkbox {
                            let _ = self.toggle_checked(i, dirty);
                        }
                        return Some(t.id);
                    }
                }
                None
            }
            EventKind::KeyDown | EventKind::KeyRepeat => {
                if ev.code == key::TAB {
                    self.focus_next(dirty);
                    return None;
                }
                let cur_idx = self.index_of(self.focus)?;
                let tpl = self.templates[cur_idx]?;
                match ev.code {
                    key::UP => {
                        if matches!(tpl.kind, WidgetKind::List | WidgetKind::Menu | WidgetKind::ScrollView) {
                            let next_aux = self.states[cur_idx].aux.saturating_sub(1);
                            let _ = self.set_aux(cur_idx, next_aux, dirty);
                        } else {
                            self.focus_prev(dirty);
                        }
                        None
                    }
                    key::DOWN => {
                        if matches!(tpl.kind, WidgetKind::List | WidgetKind::Menu | WidgetKind::ScrollView) {
                            let max_items = tpl.max_val.min(255) as u8;
                            let next_aux = (self.states[cur_idx].aux.saturating_add(1)).min(max_items);
                            let _ = self.set_aux(cur_idx, next_aux, dirty);
                        } else {
                            self.focus_next(dirty);
                        }
                        None
                    }
                    key::ENTER | key::SPACE => {
                        if tpl.kind == WidgetKind::Checkbox {
                            let _ = self.toggle_checked(cur_idx, dirty);
                        }
                        Some(tpl.id)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Render all visible widgets intersecting `band_rect` into `pb`.
    pub fn render_band<'a, F, T>(
        &self,
        pb: &mut PixelBuffer<'_>,
        band_rect: Rect,
        font: &F,
        mut text_for: T,
        graph_samples: &[u8],
    ) where
        F: FontProvider,
        T: FnMut(u16) -> &'a str,
    {
        let (bg, fg, accent) = if self.dark_theme {
            (Color::BLACK, Color::WHITE, Color::ACCENT_BLUE)
        } else {
            (Color::WHITE, Color::BLACK, Color::DARK_GRAY)
        };
        pb.fill_rect(band_rect, bg);

        for (tpl_opt, &st) in self.templates.iter().zip(self.states.iter()) {
            let Some(tpl) = *tpl_opt else {
                continue;
            };
            if (st.flags & wflags::VISIBLE) == 0 || st.abs.intersect(band_rect).is_empty() {
                continue;
            }
            let focused = (st.flags & wflags::FOCUSED) != 0;
            let text = text_for(tpl.text_id);
            let r = st.abs;

            match tpl.kind {
                WidgetKind::StatusBar | WidgetKind::SoftkeyBar => {
                    let bar_bg = if self.epaper_mode { Color::LIGHT_GRAY } else { fg };
                    let bar_fg = if self.epaper_mode { fg } else { bg };
                    pb.fill_rect(r, bar_bg);
                    pb.draw_hline(r.x, r.y + r.h - 1, r.w, fg);
                    font::draw_text(
                        pb,
                        font,
                        Rect::new(r.x + 2, r.y + 1, r.w.saturating_sub(4), r.h.saturating_sub(1)),
                        text,
                        bar_fg,
                        None,
                        false,
                    );
                }
                WidgetKind::Label => {
                    font::draw_text(pb, font, r, text, fg, None, true);
                }
                WidgetKind::Button => {
                    if focused && !self.epaper_mode {
                        pb.fill_rect(r, accent);
                        font::draw_text(
                            pb,
                            font,
                            Rect::new(r.x + 3, r.y + 2, r.w.saturating_sub(6), r.h.saturating_sub(3)),
                            text,
                            Color::WHITE,
                            None,
                            false,
                        );
                    } else {
                        pb.fill_rect(r, bg);
                        // H2 E-Paper rule: 2 px border focus (never invert!).
                        pb.draw_border(r, if focused { 2 } else { 1 }, fg);
                        font::draw_text(
                            pb,
                            font,
                            Rect::new(r.x + 3, r.y + 2, r.w.saturating_sub(6), r.h.saturating_sub(3)),
                            text,
                            fg,
                            None,
                            false,
                        );
                    }
                }
                WidgetKind::Checkbox => {
                    let box_sz = r.h.min(12).max(8);
                    let bx = Rect::new(r.x + 1, r.y + (r.h - box_sz) / 2, box_sz, box_sz);
                    pb.draw_border(bx, if focused { 2 } else { 1 }, fg);
                    if (st.flags & wflags::CHECKED) != 0 {
                        pb.fill_rect(
                            Rect::new(bx.x + 2, bx.y + 2, bx.w - 4, bx.h - 4),
                            if self.epaper_mode { fg } else { accent },
                        );
                    }
                    font::draw_text(
                        pb,
                        font,
                        Rect::new(r.x + box_sz + 4, r.y + 1, r.w.saturating_sub(box_sz + 5), r.h),
                        text,
                        fg,
                        None,
                        false,
                    );
                }
                WidgetKind::ProgressBar => {
                    pb.draw_border(r, 1, fg);
                    let span = tpl.max_val.saturating_sub(tpl.min_val).max(1) as u32;
                    let val = st.value.saturating_sub(tpl.min_val) as u32;
                    let inner_w = r.w.saturating_sub(4).max(0) as u32;
                    let fill_w = (inner_w * val.min(span)).checked_div(span).unwrap_or(0) as i16;
                    if fill_w > 0 {
                        pb.fill_rect(
                            Rect::new(r.x + 2, r.y + 2, fill_w, r.h.saturating_sub(4)),
                            if self.epaper_mode { fg } else { accent },
                        );
                    }
                }
                WidgetKind::TextField => {
                    pb.draw_border(r, if focused { 2 } else { 1 }, fg);
                    font::draw_text(
                        pb,
                        font,
                        Rect::new(r.x + 3, r.y + 2, r.w.saturating_sub(6), r.h.saturating_sub(3)),
                        text,
                        fg,
                        None,
                        false,
                    );
                }
                WidgetKind::List | WidgetKind::Menu | WidgetKind::ScrollView => {
                    pb.draw_border(r, if focused { 2 } else { 1 }, fg);
                    let pitch = font.line_pitch().max(8) as i16;
                    let mut row_y = r.y + 2;
                    let mut idx = 0u8;
                    for line in text.split('\n') {
                        if row_y + pitch > r.bottom() as i16 {
                            break;
                        }
                        let selected = idx == st.aux;
                        let row_r = Rect::new(r.x + 2, row_y, r.w.saturating_sub(4), pitch);
                        if selected && !self.epaper_mode {
                            pb.fill_rect(row_r, accent);
                            font::draw_text(pb, font, row_r, line, Color::WHITE, None, false);
                        } else {
                            if selected {
                                pb.draw_border(row_r, 1, fg);
                            }
                            font::draw_text(pb, font, row_r, line, fg, None, false);
                        }
                        row_y += pitch;
                        idx = idx.saturating_add(1);
                    }
                }
                WidgetKind::Dialog => {
                    pb.fill_rect(r, bg);
                    pb.draw_border(r, 2, fg);
                    font::draw_text(
                        pb,
                        font,
                        Rect::new(r.x + 4, r.y + 4, r.w.saturating_sub(8), r.h.saturating_sub(8)),
                        text,
                        fg,
                        None,
                        true,
                    );
                }
                WidgetKind::CandidateBar => {
                    pb.fill_rect(r, if self.epaper_mode { Color::LIGHT_GRAY } else { bg });
                    pb.draw_border(r, 1, fg);
                    font::draw_text(
                        pb,
                        font,
                        Rect::new(r.x + 2, r.y + 1, r.w.saturating_sub(4), r.h.saturating_sub(2)),
                        text,
                        fg,
                        None,
                        false,
                    );
                }
                WidgetKind::SimpleGraph => {
                    pb.draw_border(r, 1, fg);
                    let inner_w = r.w.saturating_sub(4).max(1) as usize;
                    let inner_h = r.h.saturating_sub(4).max(1) as i32;
                    let n = graph_samples.len().min(inner_w);
                    if n >= 2 {
                        let step = inner_w.checked_div(n).unwrap_or(1).max(1) as i16;
                        for k in 1..n {
                            let (Some(&s0), Some(&s1)) = (graph_samples.get(k - 1), graph_samples.get(k)) else {
                                break;
                            };
                            let x0 = r.x + 2 + ((k - 1) as i16) * step;
                            let x1 = r.x + 2 + (k as i16) * step;
                            let y0 = r.y + r.h - 2 - ((s0 as i32 * inner_h) / 255) as i16;
                            let y1 = r.y + r.h - 2 - ((s1 as i32 * inner_h) / 255) as i16;
                            pb.draw_line(x0, y0, x1, y1, if self.epaper_mode { fg } else { accent });
                        }
                    }
                }
            }
        }
    }
}
