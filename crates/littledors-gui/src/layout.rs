//! A4 — Adaptive Layout Engine (Single Pane, VStack, HStack, Grid, Split Pane,
//! and Research-04 Responsive 3-Band HMI Layout).

use crate::capability::{HmiCapabilities, HmiProfile};
use crate::render::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutMode {
    SinglePane,
    VStack,
    HStack,
    Grid { cols: u8 },
    SplitPane { left_pct: u8 },
}

/// Research-04 standard 3-band layout (Status Bar / Content Area / Softkey Bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreeBandLayout {
    pub status_bar: Rect,
    pub content: Rect,
    pub softkey_bar: Rect,
    pub multi_pane_capable: bool,
}

impl ThreeBandLayout {
    /// Compute responsive 3-band rects for any queried `HmiCapabilities`.
    pub const fn for_capabilities(caps: &HmiCapabilities) -> Self {
        let w = caps.width as i16;
        let h = caps.height as i16;
        match caps.classify_profile() {
            HmiProfile::H0Headless => Self {
                status_bar: Rect::new(0, 0, w, 1),
                content: Rect::new(0, 1, w, h - 2),
                softkey_bar: Rect::new(0, h - 1, w, 1),
                multi_pane_capable: w >= 80,
            },
            HmiProfile::H1Oled128x64 => {
                // High-density 128x64 OLED: 9 px top, 46 px content, 9 px softkey.
                Self {
                    status_bar: Rect::new(0, 0, w, 9),
                    content: Rect::new(0, 9, w, h - 18),
                    softkey_bar: Rect::new(0, h - 9, w, 9),
                    multi_pane_capable: false,
                }
            }
            HmiProfile::H2Epaper => {
                // Logical 400-480 x 240-300: 18 px bars (20 px on 480x280 -> exact 240 px content).
                let bar_h = if h >= 280 { 20 } else { 18 };
                Self {
                    status_bar: Rect::new(0, 0, w, bar_h),
                    content: Rect::new(0, bar_h, w, h - bar_h * 2),
                    softkey_bar: Rect::new(0, h - bar_h, w, bar_h),
                    multi_pane_capable: w >= 400,
                }
            }
            HmiProfile::H3aColorLcd => Self {
                status_bar: Rect::new(0, 0, w, 18),
                content: Rect::new(0, 18, w, h - 36),
                softkey_bar: Rect::new(0, h - 18, w, 18),
                multi_pane_capable: true,
            },
            HmiProfile::H3bFpga => Self {
                status_bar: Rect::new(0, 0, w, 18),
                content: Rect::new(0, 18, w, h - 36),
                softkey_bar: Rect::new(0, h - 18, w, 18),
                multi_pane_capable: true,
            },
        }
    }
}

/// Compute child rectangles inside `container` into caller-owned `out` slice.
/// Zero allocation, panic-free. Returns number of computed slots.
pub fn compute_layout(
    container: Rect,
    mode: LayoutMode,
    gap: i16,
    out: &mut [Rect],
) -> usize {
    let n = out.len();
    if n == 0 || container.is_empty() {
        return 0;
    }
    let g = gap.max(0);
    match mode {
        LayoutMode::SinglePane => {
            for r in out.iter_mut() {
                *r = container;
            }
            n
        }
        LayoutMode::VStack => {
            let total_gap = g.saturating_mul((n - 1) as i16);
            let avail_h = container.h.saturating_sub(total_gap).max(0);
            let item_h = avail_h.checked_div(n as i16).unwrap_or(0);
            let mut y = container.y;
            for r in out.iter_mut() {
                *r = Rect::new(container.x, y, container.w, item_h);
                y = y.saturating_add(item_h).saturating_add(g);
            }
            n
        }
        LayoutMode::HStack => {
            let total_gap = g.saturating_mul((n - 1) as i16);
            let avail_w = container.w.saturating_sub(total_gap).max(0);
            let item_w = avail_w.checked_div(n as i16).unwrap_or(0);
            let mut x = container.x;
            for r in out.iter_mut() {
                *r = Rect::new(x, container.y, item_w, container.h);
                x = x.saturating_add(item_w).saturating_add(g);
            }
            n
        }
        LayoutMode::Grid { cols } => {
            let c = (cols.max(1) as usize).min(n);
            let rows = n.div_ceil(c);
            let avail_w = container.w.saturating_sub(g.saturating_mul((c - 1) as i16)).max(0);
            let avail_h = container
                .h
                .saturating_sub(g.saturating_mul((rows - 1) as i16))
                .max(0);
            let cw = avail_w.checked_div(c as i16).unwrap_or(0);
            let ch = avail_h.checked_div(rows as i16).unwrap_or(0);
            for (i, r) in out.iter_mut().enumerate() {
                let col = i.checked_rem(c).unwrap_or(0) as i16;
                let row = i.checked_div(c).unwrap_or(0) as i16;
                *r = Rect::new(
                    container.x.saturating_add(col.saturating_mul(cw + g)),
                    container.y.saturating_add(row.saturating_mul(ch + g)),
                    cw,
                    ch,
                );
            }
            n
        }
        LayoutMode::SplitPane { left_pct } => {
            let pct = left_pct.clamp(10, 90) as i32;
            let avail_w = container.w.saturating_sub(g).max(0) as i32;
            let left_w = ((avail_w * pct) / 100) as i16;
            let right_w = (avail_w as i16).saturating_sub(left_w);
            if let Some(first) = out.get_mut(0) {
                *first = Rect::new(container.x, container.y, left_w, container.h);
            }
            if let Some(second) = out.get_mut(1) {
                *second = Rect::new(
                    container.x.saturating_add(left_w).saturating_add(g),
                    container.y,
                    right_w,
                    container.h,
                );
                2
            } else {
                1
            }
        }
    }
}
