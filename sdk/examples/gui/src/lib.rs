// SPDX-License-Identifier: Apache-2.0
//! A tip calculator with a list, a text field and buttons, in English,
//! Japanese and Vietnamese.
//!
//! It implements [`stdapps::App`], as the Calculator and the Files app do.
//! The shell of the standard apps (`apps/xap/src/shim.rs`) gives it the keys,
//! the font, the language and the theme that the user chose, and sends to
//! the display only what changed.
#![no_std]

use littledors_gui::render::{PixelBuffer, Rect};
use stdapps::sys::System;
use stdapps::text::Buf;
use stdapps::ui::{self, Ctx, Key, LineEdit};
use stdapps::{App, Damage, Effect, strings};

strings! {
    pub enum S {
        Title => ["Tip calculator", "割り勘計算", "Tính tiền"],
        Bill => ["Bill", "合計", "Hóa đơn"],
        People => ["People", "人数", "Số người"],
        Tip => ["Tip %", "チップ %", "Tiền tip %"],
        Each => ["Each pays", "ひとり分", "Mỗi người trả"],
        Move => ["Move", "移動", "Di chuyển"],
        Change => ["Change", "変更", "Thay đổi"],
        Exit => ["Exit", "終了", "Thoát"],
        TooBig => ["Too large", "大きすぎます", "Quá lớn"],
    }
}

const FIELDS: usize = 3;

pub struct Tip {
    focus: usize,
    bill: LineEdit<9>,
    people: u32,
    tip: u32,
}

impl Tip {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { focus: 0, bill: LineEdit::new(), people: 2, tip: 10 }
    }

    /// Whole units, rounded up so that the bill is covered.
    pub fn each(&self) -> Option<u32> {
        let bill = self.bill.text().parse::<u64>().unwrap_or(0);
        let total = bill * u64::from(100 + self.tip);
        u32::try_from(total.div_ceil(100 * u64::from(self.people))).ok()
    }

    fn row(ctx: &Ctx<'_>, i: usize) -> Rect {
        let body = ctx.body();
        let h = ctx.line_h() + 14;
        Rect::new(body.x + 10, body.y + 12 + i as i16 * (h + 8), body.w - 20, h)
    }
}

impl App for Tip {
    fn key(&mut self, key: Key, _sys: &mut dyn System, ctx: &Ctx<'_>) -> Effect {
        let before = self.focus;
        match key {
            Key::Esc => return Effect::Exit,
            Key::Up => self.focus = (self.focus + FIELDS - 1) % FIELDS,
            Key::Down | Key::Tab | Key::Enter => self.focus = (self.focus + 1) % FIELDS,
            Key::Left if self.focus == 1 => self.people = (self.people - 1).max(1),
            Key::Right if self.focus == 1 => self.people = (self.people + 1).min(99),
            Key::Left if self.focus == 2 => self.tip = self.tip.saturating_sub(5),
            Key::Right if self.focus == 2 => self.tip = (self.tip + 5).min(100),
            // Only digits, and only when the field has the focus.
            Key::Char(c) if self.focus != 0 || !c.is_ascii_digit() => return Effect::None,
            other => {
                if self.focus != 0 || !self.bill.key(other) {
                    return Effect::None;
                }
            }
        }
        // Say what changed: the old and the new field, and the result.
        let mut damage = Damage::new();
        for i in [before, self.focus, FIELDS] {
            damage.push(Self::row(ctx, i));
        }
        Effect::Damage(damage)
    }

    /// Called once for each band of the screen, so it must not change
    /// anything and should skip what lies outside `band`.
    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>) {
        let theme = ctx.theme;
        pb.fill_rect(ui::screen(), theme.bg());
        ui::status_bar(pb, band, ctx, S::Title.get(ctx.lang), "");
        for i in 0..=FIELDS {
            let r = Self::row(ctx, i);
            if !ui::touches(band, r) {
                continue;
            }
            let y = r.y + 7;
            let value = r.x + r.w / 2;
            let label = [S::Bill, S::People, S::Tip, S::Each][i].get(ctx.lang);
            ui::text(pb, ctx, r.x + 6, y, label, if i == FIELDS { theme.accent() } else { theme.fg() }, None);
            match i {
                0 => self.bill.paint(pb, band, ctx, Rect::new(value, r.y + 2, r.w / 2 - 4, r.h - 4), self.focus == 0),
                1 | 2 => {
                    let number = if i == 1 { self.people } else { self.tip };
                    let text = Buf::<16>::format(format_args!("<  {number}  >"));
                    ui::button(pb, band, ctx, Rect::new(value, r.y + 2, r.w / 2 - 4, r.h - 4), text.as_str(), self.focus == i);
                }
                _ => match self.each() {
                    Some(each) => {
                        let text = Buf::<16>::format(format_args!("{each}"));
                        ui::text(pb, ctx, value, y, text.as_str(), theme.accent(), None);
                    }
                    None => {
                        ui::text(pb, ctx, value, y, S::TooBig.get(ctx.lang), theme.error(), None);
                    }
                },
            }
        }
        ui::softkeys(pb, band, ctx, &[("↑↓", S::Move.get(ctx.lang)), ("←→", S::Change.get(ctx.lang)), ("Esc", S::Exit.get(ctx.lang))]);
    }
}
