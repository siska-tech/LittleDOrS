//! Language-neutral input chrome for a display-owning application.

use core::ops::Range;

use crate::{display::Rect, text};

use super::{
    Face,
    render::{Cell, Layout},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Regions {
    pub body: Rect,
    /// Physical bottom cell row. It belongs to the body while hidden.
    pub band: Rect,
    pub columns: u16,
    pub visible: bool,
}

impl Regions {
    pub fn new(screen: Rect, face: Face, visible: bool) -> Option<Self> {
        let (width, pitch, _) = face.metrics();
        let pitch = u16::from(pitch);
        let columns = screen.width / u16::from(width);
        if columns == 0 || screen.height < pitch * 2 {
            return None;
        }
        let top_inset = screen.height % pitch;
        screen.x.checked_add(screen.width)?;
        let bottom = screen.y.checked_add(screen.height)?;
        let band = Rect {
            y: bottom - pitch,
            height: pitch,
            ..screen
        };
        let body = Rect {
            y: screen.y + top_inset,
            height: screen.height - top_inset - if visible { pitch } else { 0 },
            ..screen
        };
        Some(Self {
            body,
            band,
            columns,
            visible,
        })
    }
}

/// Project composition into caller-owned scratch, preserving the backing document.
pub fn inline(
    document: &str,
    cursor: usize,
    preedit: &str,
    output: &mut [u8],
) -> Option<(usize, Range<usize>)> {
    if !text::is_boundary(document, cursor) {
        return None;
    }
    let end = cursor.checked_add(preedit.len())?;
    let length = document.len().checked_add(preedit.len())?;
    let bytes = output.get_mut(..length)?;
    bytes[..cursor].copy_from_slice(document.get(..cursor)?.as_bytes());
    bytes[cursor..end].copy_from_slice(preedit.as_bytes());
    bytes[end..].copy_from_slice(document.get(cursor..)?.as_bytes());
    Some((length, cursor..end))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub selected: u8,
    pub count: u8,
}

/// Caller supplies labels and candidate metadata from its active input method.
#[derive(Clone, Copy)]
pub struct Status<'a> {
    pub tag: &'a str,
    pub mode: &'a str,
    pub candidate: &'a str,
    pub position: Option<Position>,
}

impl Status<'_> {
    /// Fits one line in display cells; candidate numbers take priority over
    /// the end of the candidate. Clipping also respects editing units.
    pub fn write(self, columns: u16, output: &mut [u8]) -> usize {
        let mut line = Line {
            output,
            bytes: 0,
            cells: usize::from(columns),
        };
        if !line.part(self.tag)
            || !self.mode.is_empty() && (!line.part(" ") || !line.part(self.mode))
        {
            return line.bytes;
        }
        let start = line.bytes;
        if !self.candidate.is_empty() && line.cells >= 4 && line.part(" | ") {
            let mut number = [0; 8];
            let suffix = if let Some(pos) = self
                .position
                .filter(|p| p.selected > 0 && p.selected <= p.count)
            {
                number[0] = b' ';
                let slash = 1 + digits(pos.selected, &mut number[1..]);
                number[slash] = b'/';
                let end = slash + 1 + digits(pos.count, &mut number[slash + 1..]);
                core::str::from_utf8(&number[..end]).unwrap_or("")
            } else {
                ""
            };
            let reserve =
                if line.cells > suffix.len() && line.output.len() - line.bytes > suffix.len() {
                    suffix.len()
                } else {
                    0
                };
            line.cells -= reserve;
            let limit = line.output.len() - reserve;
            let mut candidate = Line {
                output: &mut line.output[..limit],
                bytes: line.bytes,
                cells: line.cells,
            };
            candidate.part(self.candidate);
            if candidate.bytes == line.bytes {
                return start;
            }
            line.bytes = candidate.bytes;
            if reserve > 0 {
                let end = line.bytes + reserve;
                line.output[line.bytes..end].copy_from_slice(suffix.as_bytes());
                line.bytes = end;
            }
        }
        line.bytes
    }
}

struct Line<'a> {
    output: &'a mut [u8],
    bytes: usize,
    cells: usize,
}

impl Line<'_> {
    fn part(&mut self, text: &str) -> bool {
        for unit in text::Units::new(text) {
            let Some(scalar) = unit.chars().next().filter(|ch| !ch.is_control()) else {
                return false;
            };
            let width = usize::from(text::scalar_width(scalar));
            let end = self.bytes + unit.len();
            if width > self.cells || end > self.output.len() {
                return false;
            }
            self.output[self.bytes..end].copy_from_slice(unit.as_bytes());
            self.bytes = end;
            self.cells -= width;
        }
        true
    }
}

fn digits(value: u8, output: &mut [u8]) -> usize {
    let mut length = 0;
    if value >= 100 {
        output[length] = b'0' + value / 100;
        length += 1;
    }
    if value >= 10 {
        output[length] = b'0' + value / 10 % 10;
        length += 1;
    }
    output[length] = b'0' + value % 10;
    length + 1
}

pub struct Frame<'a> {
    pub body: &'a str,
    pub preedit: Range<usize>,
    pub status: Option<&'a str>,
    pub scroll: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tile {
    pub cell: Cell,
    pub inverse: bool,
}

pub struct Tiles<'a> {
    layout: Layout,
    input: &'a str,
    inverse: Range<usize>,
}

impl Tiles<'_> {
    pub fn next(&mut self) -> Option<Tile> {
        let cell = self.layout.next(self.input)?;
        let bytes = self.layout.last_unit();
        Some(Tile {
            cell,
            inverse: !self.inverse.is_empty()
                && bytes.end > self.inverse.start
                && bytes.start < self.inverse.end,
        })
    }
}

impl<'a> Frame<'a> {
    pub fn tiles(&self, face: Face, regions: Regions, band: bool) -> Tiles<'a> {
        if let (true, Some(status)) = (band, self.status) {
            Tiles {
                layout: Layout::new(face, regions.band),
                input: status,
                inverse: 0..status.len(),
            }
        } else {
            Tiles {
                layout: Layout::scrolled(face, regions.body, self.scroll),
                input: self.body,
                inverse: self.preedit.clone(),
            }
        }
    }

    /// Compare visible text tiles in screen order. Return separate damage for
    /// the document and the physical bottom row, so the space between them
    /// does not become dirty.
    pub fn damage(&self, old: &Frame<'_>, face: Face, screen: Rect) -> Option<[Option<Rect>; 2]> {
        let regions = Regions::new(screen, face, self.status.is_some())?;
        let old_regions = Regions::new(screen, face, old.status.is_some())?;
        let mut previous = old.tiles(face, old_regions, false);
        let mut current = self.tiles(face, regions, false);
        let mut a = previous.next();
        let mut b = current.next();
        let mut rows = None::<(u16, u16)>;
        let mut band = old.status != self.status;
        let mut x_min = 0u16;
        let mut x_end = 0u16;
        while a.is_some() || b.is_some() {
            let key = |t: Tile| (t.cell.rect.y, t.cell.rect.x);
            let left = a.map_or((u16::MAX, u16::MAX), key);
            let right = b.map_or((u16::MAX, u16::MAX), key);
            if a != b {
                for tile in [a.filter(|_| left <= right), b.filter(|_| right <= left)]
                    .into_iter()
                    .flatten()
                {
                    let rect = tile.cell.rect;
                    if rect.y >= regions.band.y {
                        band = true;
                    } else if let Some((min, max)) = &mut rows {
                        *min = (*min).min(rect.y);
                        *max = (*max).max(rect.y + rect.height);
                        x_min = x_min.min(rect.x);
                        x_end = x_end.max(rect.x.saturating_add(rect.width));
                    } else {
                        rows = Some((rect.y, rect.y + rect.height));
                        x_min = rect.x;
                        x_end = rect.x.saturating_add(rect.width);
                    }
                }
            }
            if left <= right {
                a = previous.next();
            }
            if right <= left {
                b = current.next();
            }
        }
        Some([
            rows.map(|(top, bottom)| Rect {
                x: x_min,
                y: top,
                width: x_end.min(screen.x + screen.width) - x_min,
                height: bottom - top,
            }),
            band.then_some(regions.band),
        ])
    }
}
