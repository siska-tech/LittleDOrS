//! Standard applications on the existing `littledors-gui` (Phase 10-A).
//!
//! Each app is plain `no_std` state plus `key` / `tick` / `paint`. Painting
//! targets a `littledors-gui` `PixelBuffer` band, so the same code runs under
//! the per-turn `BandPresenter` in a XAP and the `VirtualDisplay` on the
//! host. All OS access goes through [`sys::System`], which maps one-to-one
//! onto existing SDK ABI calls.
#![no_std]
#![forbid(unsafe_code)]

pub mod calc;
pub mod edit;
pub mod files;
pub mod graph;
pub mod icons;
pub mod ime;
pub mod jobs;
pub mod launcher;
pub mod organizer;
pub mod prefs;
pub mod sheet;
pub mod sys;
pub mod text;
pub mod ui;

use littledors_gui::render::{PixelBuffer, Rect};
pub use sys::System;
use ui::{Ctx, Key};

/// Up to four screen rectangles to redraw (more becomes a full repaint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damage {
    rects: [Rect; DAMAGE_RECTS],
    len: u8,
}

/// Damage rectangles one turn can report (APP-7: a focus move uses 7).
pub const DAMAGE_RECTS: usize = 8;

impl Damage {
    pub const fn new() -> Self {
        Self { rects: [Rect::EMPTY; DAMAGE_RECTS], len: 0 }
    }
    /// `false` when full: the caller should repaint everything instead.
    pub fn push(&mut self, r: Rect) -> bool {
        if r.is_empty() {
            return true;
        }
        let Some(slot) = self.rects.get_mut(usize::from(self.len)) else { return false };
        *slot = r;
        self.len += 1;
        true
    }
    pub fn as_slice(&self) -> &[Rect] {
        &self.rects[..usize::from(self.len)]
    }
}

impl Default for Damage {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Repaint,
    /// Redraw only these rectangles (focus moves, a single panel).
    Damage(Damage),
    /// Finish normally; whatever was emitted becomes the app's output.
    Exit,
}

impl Effect {
    pub fn or(self, other: Self) -> Self {
        match (self, other) {
            (Self::Exit, _) | (_, Self::Exit) => Self::Exit,
            (Self::Repaint, _) | (_, Self::Repaint) => Self::Repaint,
            (Self::Damage(mut a), Self::Damage(b)) => {
                for &r in b.as_slice() {
                    if !a.push(r) {
                        return Self::Repaint;
                    }
                }
                Self::Damage(a)
            }
            (Self::Damage(d), Self::None) | (Self::None, Self::Damage(d)) => Self::Damage(d),
            _ => Self::None,
        }
    }
}

pub trait App {
    fn start(&mut self, _sys: &mut dyn System) -> Effect {
        Effect::Repaint
    }
    fn key(&mut self, key: Key, sys: &mut dyn System, ctx: &Ctx<'_>) -> Effect;
    /// Background work (graph sampling, file jobs). Bounded per call.
    fn tick(&mut self, _sys: &mut dyn System, _ctx: &Ctx<'_>) -> Effect {
        Effect::None
    }
    /// True while `tick` has work, so the host keeps scheduling turns.
    fn busy(&self) -> bool {
        false
    }
    /// Draw everything that intersects `band` (screen coordinates).
    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>);
    /// APP-8: the language and theme this app wants the shell to use, when
    /// it owns the settings (System Manager). Checked after every turn.
    fn ui_prefs(&self) -> Option<(crate::ui::Lang, crate::ui::Theme)> {
        None
    }
}
