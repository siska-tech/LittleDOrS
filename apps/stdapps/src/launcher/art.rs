//! Optional title art beside an app: `NAME.lda` next to `NAME.xap`.
//!
//! The art is never part of a XAP and nothing needs it: a missing, short or
//! foreign file means the built-in tile and a drawn title band. Files are
//! read in small steps from `tick` into one fixed pool that the shell lends
//! (no pool: no art), so a slow or pulled card never blocks a key.
//!
//! ```text
//! 0    "LDA1", u16 width 320, u16 height 112, u8 icon colours 64, 7 x 0
//! 16   64 x RGB565 LE            icon palette
//! 144  16 x 16, 40 x 40, 48 x 48, 56 x 56 indices, one byte each
//! 7440 256 x RGB565 LE           title palette
//! 7952 320 x 112 indices         title band
//! ```
use super::skin::Picture;
use crate::sys::{System, status};

const PALETTE: usize = 128;
const HERO_AT: u32 = 7440;
const HERO_PALETTE: usize = 512;
pub const HERO_H: i16 = 112;
const HERO: usize = HERO_PALETTE + 320 * HERO_H as usize;
const THUMBS: usize = 5;
/// Title band and five 48 px icons; every other page needs less.
pub const POOL: usize = HERO + THUMBS * (PALETTE + 48 * 48);
/// Bytes per read and reads per turn.
const STEP: usize = 512;
const READS: usize = 4;
pub const SLOTS: usize = 12;
const NONE: u8 = 0xff;

const fn icon_at(size: i16) -> u32 {
    match size {
        16 => 144,
        40 => 400,
        48 => 2000,
        _ => 4304,
    }
}

#[derive(Clone, Copy)]
struct Load {
    file: u64,
    /// Pool range still to fill.
    at: usize,
    end: usize,
    /// File offset to jump to after the palette (icons only).
    then: u32,
    /// Slot number, or `SLOTS` for the title band.
    slot: usize,
}

/// What a finished step changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    None,
    /// The picture of this app is complete.
    Icon(u8),
    /// Rows `[from, to)` of the title band arrived.
    Hero(i16, i16),
    /// This app's art cannot be used.
    Bad(u8),
}

pub struct Art {
    pool: &'static mut [u8],
    size: i16,
    /// App whose picture each slot holds or is loading.
    slots: [u8; SLOTS],
    ready: u16,
    hero: u8,
    /// Bytes of the title band present, palette included.
    hero_len: usize,
    load: Option<Load>,
}

impl Art {
    pub const fn new() -> Self {
        Self { pool: &mut [], size: 0, slots: [NONE; SLOTS], ready: 0, hero: NONE, hero_len: 0, load: None }
    }

    pub fn lend(&mut self, pool: &'static mut [u8]) {
        if pool.len() >= POOL {
            self.pool = pool;
        }
    }

    pub fn available(&self) -> bool {
        !self.pool.is_empty()
    }

    fn slot_bytes(&self) -> usize {
        PALETTE + self.size as usize * self.size as usize
    }

    /// 48 px icons share the pool with the title band.
    fn base(&self) -> usize {
        if self.size == 48 { HERO } else { 0 }
    }

    fn capacity(&self) -> usize {
        ((self.pool.len() - self.base()) / self.slot_bytes()).min(SLOTS)
    }

    /// Forget everything (rescan, new order, other icon size).
    pub fn reset(&mut self, sys: &mut dyn System) {
        self.cancel(sys);
        self.slots = [NONE; SLOTS];
        self.ready = 0;
        self.hero = NONE;
        self.hero_len = 0;
    }

    /// Stop reading; a half-read picture is dropped.
    pub fn cancel(&mut self, sys: &mut dyn System) {
        if let Some(l) = self.load.take() {
            let _ = sys.close(l.file);
            if l.slot < SLOTS {
                self.slots[l.slot] = NONE;
            } else {
                self.hero = NONE;
                self.hero_len = 0;
            }
        }
    }

    pub fn picture(&self, app: u8, size: i16) -> Option<Picture<'_>> {
        if size != self.size || self.pool.is_empty() {
            return None;
        }
        let slot = self.slots.iter().position(|&a| a == app).filter(|&s| self.ready >> s & 1 != 0)?;
        let at = self.base() + slot * self.slot_bytes();
        let (palette, index) = self.pool.get(at..at + self.slot_bytes())?.split_at(PALETTE);
        Some(Picture { palette, index, size })
    }

    /// Title band of `app`: palette, indices and the rows present.
    pub fn hero(&self, app: u8) -> Option<(&[u8], &[u8], i16)> {
        let rows = (self.hero_len.saturating_sub(HERO_PALETTE) / 320) as i16;
        if self.hero != app || rows == 0 {
            return None;
        }
        let (palette, index) = self.pool.get(..HERO)?.split_at(HERO_PALETTE);
        Some((palette, index, rows))
    }

    /// True while something of `want` / `hero` is still to be read.
    pub fn wanted(&self, size: i16, want: &[u8], hero: Option<u8>) -> bool {
        self.available() && (self.load.is_some() || self.next(size, want, hero).is_some())
    }

    /// The next thing to read: `Some(None)` = the title band.
    fn next(&self, size: i16, want: &[u8], hero: Option<u8>) -> Option<Option<u8>> {
        if hero.is_some_and(|h| h != self.hero) {
            return Some(None);
        }
        want.iter().find(|&&a| size != self.size || !self.slots.contains(&a)).map(|&a| Some(a))
    }

    /// One bounded step. `path` opens the art file of an app.
    pub fn step(&mut self, sys: &mut dyn System, size: i16, want: &[u8], hero: Option<u8>, open: impl Fn(&mut dyn System, u8) -> Result<u64, i32>) -> News {
        if !self.available() {
            return News::None;
        }
        if size != self.size {
            self.reset(sys);
            self.size = size;
        }
        // The focus moved on: a band nobody looks at is not worth finishing.
        if self.load.is_some_and(|l| l.slot == SLOTS) && hero != Some(self.hero) {
            self.cancel(sys);
        }
        if self.load.is_none() {
            let Some(target) = self.next(size, want, hero) else { return News::None };
            let app = target.or(hero).unwrap_or(NONE);
            return match self.begin(sys, target, app, want, open) {
                Ok(()) | Err(status::BUSY) => News::None,
                Err(_) => News::Bad(app),
            };
        }
        let before = self.hero_len;
        for _ in 0..READS {
            let Some(mut l) = self.load else { break };
            let end = l.end.min(l.at + STEP);
            // An icon's palette and indices are apart in the file.
            let split = l.at < l.end - self.size as usize * self.size as usize && l.slot < SLOTS;
            let end = if split { end.min(l.end - self.size as usize * self.size as usize) } else { end };
            let n = match sys.read(l.file, &mut self.pool[l.at..end]) {
                Ok(n) if n > 0 => n,
                Err(status::BUSY) => break,
                _ => {
                    let app = if l.slot < SLOTS { self.slots[l.slot] } else { self.hero };
                    self.cancel(sys);
                    return News::Bad(app);
                }
            };
            l.at += n;
            if split && l.at == end && end == l.end - self.size as usize * self.size as usize && sys.seek(l.file, l.then).is_err() {
                let app = self.slots[l.slot];
                self.cancel(sys);
                return News::Bad(app);
            }
            if l.slot == SLOTS {
                self.hero_len = l.at;
            }
            self.load = Some(l);
            if l.at == l.end {
                self.load = None;
                let _ = sys.close(l.file);
                if l.slot < SLOTS {
                    self.ready |= 1 << l.slot;
                    return News::Icon(self.slots[l.slot]);
                }
            }
        }
        let rows = |len: usize| (len.saturating_sub(HERO_PALETTE) / 320) as i16;
        if rows(self.hero_len) > rows(before) { News::Hero(rows(before), rows(self.hero_len)) } else { News::None }
    }

    fn begin(&mut self, sys: &mut dyn System, target: Option<u8>, app: u8, want: &[u8], open: impl Fn(&mut dyn System, u8) -> Result<u64, i32>) -> Result<(), i32> {
        let slot = match target {
            None => SLOTS,
            Some(_) => match (0..self.capacity()).find(|&s| !want.contains(&self.slots[s])) {
                Some(s) => s,
                None => return Err(status::NO_SPACE),
            },
        };
        let file = open(sys, app)?;
        let mut head = [0u8; 16];
        let ok = sys.read(file, &mut head) == Ok(16) && head[..9] == *b"LDA1\x40\x01\x70\x00\x40";
        let ok = ok && (slot < SLOTS || sys.seek(file, HERO_AT).is_ok());
        if !ok {
            let _ = sys.close(file);
            return Err(status::INVALID);
        }
        let (at, end) = if slot < SLOTS {
            self.slots[slot] = app;
            self.ready &= !(1 << slot);
            let at = self.base() + slot * self.slot_bytes();
            (at, at + self.slot_bytes())
        } else {
            self.hero = app;
            self.hero_len = 0;
            (0, HERO)
        };
        self.load = Some(Load { file, at, end, then: icon_at(self.size), slot });
        Ok(())
    }
}
