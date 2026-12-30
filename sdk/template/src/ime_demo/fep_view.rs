//! Display owner for the FEP demonstration. Keeps text, never a pixel frame.
use littledors_sdk::{
    IO,
    display::Rect,
    font::{
        Face,
        fep::{self, Frame, Position, Regions, Status, Tile},
        render::{self, Cell, Layout},
    },
    text,
};

const TITLE: &str = "EDIT  NOTES.TXT\n";
pub const TITLE_ROWS: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Direct,
    #[cfg(not(feature = "vi-fep-demo"))]
    Hiragana,
    #[cfg(not(feature = "vi-fep-demo"))]
    Katakana,
    #[cfg(any(feature = "vi-fep-demo", feature = "i18n-demo"))]
    Telex,
    Off,
}

#[cfg_attr(feature = "stage4d-audio-load", derive(Clone))]
struct Page {
    body: [u8; 384],
    len: usize,
    caret_space: bool,
    preedit: (usize, usize),
    status: [u8; 112],
    status_len: usize,
    visible: bool,
    top: u16,
}

impl Page {
    const EMPTY: Self = Self {
        body: [0; 384],
        len: 0,
        caret_space: false,
        preedit: (0, 0),
        status: [0; 112],
        status_len: 0,
        visible: false,
        top: 0,
    };

    fn frame(&self) -> Frame<'_> {
        Frame {
            body: core::str::from_utf8(&self.body[..self.len]).unwrap_or(""),
            preedit: self.preedit.0..self.preedit.1,
            status: self
                .visible
                .then(|| core::str::from_utf8(&self.status[..self.status_len]).unwrap_or("")),
            scroll: self.top,
        }
    }
}

enum Draw {
    Clear(u16, u16),
    Text,
    Present,
}

pub enum Job {
    Paint(Tile, Rect),
    Present(Rect),
    Done,
}

pub struct View {
    visible: Page,
    next: Page,
    damage: [Option<Rect>; 2],
    region: usize,
    phase: Draw,
    layout: Layout,
    pub mode: Mode,
    pub candidate: Option<Position>,
    pub tile: Option<(Tile, Rect)>,
}

impl View {
    pub const fn new() -> Self {
        Self {
            visible: Page::EMPTY,
            next: Page::EMPTY,
            damage: [None, None],
            region: 2,
            phase: Draw::Present,
            layout: Layout::new(
                Face::DEFAULT,
                Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
            ),
            #[cfg(not(any(feature = "vi-fep-demo", feature = "i18n-demo")))]
            mode: Mode::Hiragana,
            #[cfg(feature = "vi-fep-demo")]
            mode: Mode::Telex,
            #[cfg(feature = "i18n-demo")]
            mode: Mode::Off,
            candidate: None,
            tile: None,
        }
    }

    pub fn update(
        &mut self,
        committed: &str,
        cursor: usize,
        preedit: &str,
        face: Face,
        bounds: Rect,
    ) -> Result<(), i32> {
        let preedit = if matches!(self.mode, Mode::Direct | Mode::Off) {
            ""
        } else {
            preedit
        };
        self.next.body[..TITLE.len()].copy_from_slice(TITLE.as_bytes());
        let (bytes, under) = fep::inline(
            committed,
            cursor,
            preedit,
            &mut self.next.body[TITLE.len()..],
        )
        .ok_or(IO)?;
        self.next.len = TITLE.len() + bytes;
        self.next.preedit = (TITLE.len() + under.start, TITLE.len() + under.end);
        self.next.caret_space = false;
        let cursor = self.next.preedit.1;
        if preedit.is_empty() {
            if cursor == self.next.len {
                // The block occupies an empty display cell at end of line.
                self.next.body[self.next.len] = b' ';
                self.next.len += 1;
                self.next.preedit.1 += 1;
                self.next.caret_space = true;
            } else if let Some(unit) = text::Units::new(
                core::str::from_utf8(&self.next.body[cursor..self.next.len]).map_err(|_| IO)?,
            )
            .next()
            {
                self.next.preedit.1 += unit.len();
            }
        }
        self.next.visible = self.mode != Mode::Off;
        let geometry = Regions::new(bounds, face, self.next.visible).ok_or(IO)?;
        let (tag, mode) = match self.mode {
            #[cfg(any(feature = "vi-fep-demo", feature = "i18n-demo"))]
            Mode::Direct | Mode::Off => ("[A]", "ASCII"),
            #[cfg(any(feature = "vi-fep-demo", feature = "i18n-demo"))]
            Mode::Telex => ("[VI]", "Telex"),
            #[cfg(not(any(feature = "vi-fep-demo", feature = "i18n-demo")))]
            Mode::Direct | Mode::Off => ("[A]", "英数"),
            #[cfg(not(feature = "vi-fep-demo"))]
            Mode::Hiragana if self.candidate.is_some() => ("[JP]", "R漢"),
            #[cfg(not(feature = "vi-fep-demo"))]
            Mode::Hiragana => ("[JP]", "ひらがな R漢"),
            #[cfg(not(feature = "vi-fep-demo"))]
            Mode::Katakana => ("[JP]", "カタカナ"),
        };
        let status = Status {
            tag,
            mode,
            candidate: if self.candidate.is_some() {
                preedit
            } else {
                ""
            },
            position: self.candidate,
        };
        self.next.status_len = if self.next.visible {
            status.write(geometry.columns, &mut self.next.status)
        } else {
            0
        };
        let position = text::position(
            self.next.frame().body,
            self.next.preedit.1,
            geometry.columns,
            false,
        )
        .ok_or(IO)?;
        let rows = usize::from(geometry.body.height / u16::from(face.metrics().1));
        self.next.top = usize::from(self.visible.top)
            .min(position.row)
            .max(position.row.saturating_add(1).saturating_sub(rows))
            as u16;
        self.damage = self
            .next
            .frame()
            .damage(&self.visible.frame(), face, bounds)
            .ok_or(IO)?;
        self.region = 0;
        self.seek_damage();
        Ok(())
    }

    #[cfg(feature = "stage4d-audio-load")]
    pub fn refresh_test_tile(&mut self) {
        self.next.clone_from(&self.visible);
        self.damage = [Some(Rect { x: 0, y: 0, width: 16, height: 16 }), None];
        self.region = 0;
        self.seek_damage();
    }

    pub fn pending(&self) -> bool {
        self.region < 2 || self.tile.is_some()
    }

    pub fn report(&self) -> (&str, &str) {
        let frame = self.visible.frame();
        (
            if self.visible.caret_space {
                frame.body.strip_suffix(' ').unwrap_or(frame.body)
            } else {
                frame.body
            },
            frame.status.unwrap_or(""),
        )
    }

    fn seek_damage(&mut self) {
        while self.region < 2 && self.damage[self.region].is_none() {
            self.region += 1;
        }
        if self.region == 2 {
            core::mem::swap(&mut self.visible, &mut self.next);
        } else if let Some(rect) = self.damage[self.region] {
            self.phase = Draw::Clear(rect.x, rect.y);
        }
    }

    pub fn job(&mut self, face: Face, bounds: Rect) -> Job {
        let Some(&Some(dirty)) = self.damage.get(self.region) else {
            return Job::Done;
        };
        let band = self.region == 1 && self.next.visible;
        let geometry = Regions::new(bounds, face, self.next.visible).unwrap();
        match self.phase {
            Draw::Clear(x, y) => {
                let width = (dirty.x + dirty.width - x).min(16);
                let height = (dirty.y + dirty.height - y).min(u16::from(face.metrics().1));
                let rect = Rect {
                    x,
                    y,
                    width,
                    height,
                };
                let end = x + width;
                let bottom = y + height;
                if end < dirty.x + dirty.width {
                    self.phase = Draw::Clear(end, y);
                } else if bottom < dirty.y + dirty.height {
                    self.phase = Draw::Clear(dirty.x, bottom);
                } else {
                    self.phase = Draw::Text;
                    self.layout = if band {
                        Layout::new(face, geometry.band)
                    } else {
                        Layout::scrolled(face, geometry.body, self.next.top)
                    };
                }
                Job::Paint(
                    Tile {
                        cell: Cell {
                            rect,
                            scalar: Some(' '),
                            voicing: None,
                        },
                        inverse: band,
                    },
                    dirty,
                )
            }
            Draw::Text => {
                let frame = self.next.frame();
                let value = if band {
                    frame.status.unwrap_or("")
                } else {
                    frame.body
                };
                while let Some(cell) = self.layout.next(value) {
                    if render::intersect(cell.rect, dirty).is_none() {
                        continue;
                    }
                    let range = self.layout.last_unit();
                    let inline = !frame.preedit.is_empty()
                        && range.start < frame.preedit.end
                        && range.end > frame.preedit.start;
                    return Job::Paint(
                        Tile {
                            cell,
                            inverse: band || inline,
                        },
                        dirty,
                    );
                }
                self.phase = Draw::Present;
                Job::Present(dirty)
            }
            Draw::Present => Job::Present(dirty),
        }
    }

    pub fn presented(&mut self) {
        self.region += 1;
        self.seek_damage();
    }
}
