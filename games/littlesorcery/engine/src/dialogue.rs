//! NPC dialogue state machine with flag-aware branching, UTF-8 scalar typewriter reveal,
//! and automatic multi-page wrapping pagination (LS-I18N-4).

use crate::font::wrap_text;
use crate::format::{NONE_U16, Scenario};
use crate::i18n::{LangPack, tr_scen};
use crate::rpg::RpgState;

/// Dialogue text column width in pixels (with 48x48 portrait = 224 px, without = 276 px).
pub const DIALOGUE_MAX_W_PORTRAIT: i32 = 224;
pub const DIALOGUE_MAX_W_PLAIN: i32 = 276;

#[derive(Clone, Copy, Debug)]
pub struct DialogueState {
    pub active_id: u16,
    pub chars_shown: u16,
    pub page: u8,
    pub tick: u16,
}

impl DialogueState {
    pub const fn new() -> Self {
        Self {
            active_id: NONE_U16,
            chars_shown: 0,
            page: 0,
            tick: 0,
        }
    }

    pub fn start(&mut self, scenario: &Scenario<'_>, rpg: &RpgState, mut id: u16) -> bool {
        for _ in 0..8 {
            let Some(d) = scenario.dialogue(id) else {
                return false;
            };
            if d.alt_flag != NONE_U16 && rpg.has_flag(d.alt_flag) && d.next_id != NONE_U16 {
                id = d.next_id;
            } else {
                self.active_id = id;
                self.chars_shown = 0;
                self.page = 0;
                self.tick = 0;
                return true;
            }
        }
        false
    }

    pub fn tick_reveal(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        if self.chars_shown < 512 && (self.tick & 1 == 0) {
            self.chars_shown += 2;
        }
    }

    /// Compute wrapped display lines `(lines[0..count], count)` for the active dialogue node.
    pub fn wrapped_lines<'a>(
        &self,
        scenario: &Scenario<'a>,
        lang: Option<LangPack<'a>>,
    ) -> ([&'a str; 6], usize) {
        let Some(d) = scenario.dialogue(self.active_id) else {
            return ([""; 6], 0);
        };
        let max_w = if d.portrait_sprite != NONE_U16 {
            DIALOGUE_MAX_W_PORTRAIT
        } else {
            DIALOGUE_MAX_W_PLAIN
        };
        let l1 = tr_scen(lang, scenario, d.line1_str);
        let l2 = tr_scen(lang, scenario, d.line2_str);
        let (w1, c1) = wrap_text::<4>(lang, l1, max_w);
        let (w2, c2) = if !l2.is_empty() {
            wrap_text::<4>(lang, l2, max_w)
        } else {
            ([""; 4], 0)
        };
        let mut out = [""; 6];
        let mut n = 0usize;
        for i in 0..c1 {
            if n < 6 {
                out[n] = w1[i];
                n += 1;
            }
        }
        for i in 0..c2 {
            if n < 6 {
                out[n] = w2[i];
                n += 1;
            }
        }
        (out, n)
    }

    /// Advance dialogue on confirm press. Handles reveal completion, wrapped multi-page paging,
    /// and dialogue chain transitions. Returns `(finished, on_finish_event)`.
    pub fn advance(&mut self, scenario: &Scenario<'_>, lang: Option<LangPack<'_>>) -> (bool, Option<u16>) {
        let Some(d) = scenario.dialogue(self.active_id) else {
            self.active_id = NONE_U16;
            return (true, None);
        };
        let (lines, total_lines) = self.wrapped_lines(scenario, lang);
        let start_line = usize::from(self.page) * 3;
        let end_line = (start_line + 3).min(total_lines);
        let mut page_chars = 0usize;
        for l in &lines[start_line..end_line] {
            page_chars += l.chars().count();
        }
        if usize::from(self.chars_shown) < page_chars {
            self.chars_shown = page_chars as u16;
            return (false, None);
        }
        if end_line < total_lines {
            self.page = self.page.saturating_add(1);
            self.chars_shown = 0;
            self.tick = 0;
            return (false, None);
        }
        let finish_ev = if d.on_finish_event != NONE_U16 {
            Some(d.on_finish_event)
        } else {
            None
        };
        if d.alt_flag == NONE_U16 && d.next_id != NONE_U16 {
            self.active_id = d.next_id;
            self.chars_shown = 0;
            self.page = 0;
            self.tick = 0;
            (false, finish_ev)
        } else {
            self.active_id = NONE_U16;
            (true, finish_ev)
        }
    }
}
