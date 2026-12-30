use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Us,
    Jis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Character(char),
    Command(u16),
    Chord { code: u16, modifiers: u8 },
    Backspace,
    Delete,
    Enter,
    Escape,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Reset,
}

#[derive(Clone, Copy)]
struct Repeat {
    event: Event,
    due: u64,
}

/// One selected input source per focus. Call with monotonic milliseconds.
/// KHD1 supplies repeat edges itself. USB and native PicoCalc edges use the
/// SDK timer; translated pulses never acquire held state.
pub struct Keymap {
    layout: Layout,
    focus: u32,
    source: u8,
    generation: u32,
    connected: bool,
    modifiers: u8,
    caps: bool,
    held: Option<Repeat>,
}

impl Keymap {
    pub const fn new(layout: Layout, focus: u32) -> Self {
        Self {
            layout,
            focus,
            source: 0,
            generation: 0,
            connected: false,
            modifiers: 0,
            caps: false,
            held: None,
        }
    }

    pub fn event(&mut self, event: Event, now: u64) -> Option<Action> {
        if event.focus_generation != self.focus {
            return None;
        }
        if event.kind == RESET && event.source == 0 {
            self.clear();
            return Some(Action::Reset);
        }
        if event.kind == CONNECT {
            if event.source_generation <= self.generation
                || self.source != 0 && event.source != self.source
            {
                return None;
            }
            self.source = event.source;
            self.generation = event.source_generation;
            self.clear();
            self.connected = true;
            self.modifiers = event.modifiers;
            return None;
        }
        if !self.connected
            || event.source != self.source
            || event.source_generation != self.generation
        {
            return None;
        }
        if matches!(event.kind, DISCONNECT | RESET) {
            self.clear();
            return Some(Action::Reset);
        }
        self.modifiers = event.modifiers;
        if event.kind != KEY {
            if self.modifiers & 0xdd != 0 {
                self.held = None;
            }
            return None;
        }
        let same = self.held.is_some_and(|held| held.event.code == event.code);
        if event.flags & DOWN == 0 {
            if same {
                self.held = None;
            }
            return None;
        }
        let namespace = event.flags & !3;
        if namespace == USAGE && event.code == 0x39 {
            if event.flags & REPEAT == 0 {
                self.caps = !self.caps;
            }
            return None;
        }
        let action = self.action(event)?;
        let repeatable = matches!(
            action,
            Action::Character(_)
                | Action::Backspace
                | Action::Delete
                | Action::Left
                | Action::Right
                | Action::Up
                | Action::Down
        );
        if event.flags & REPEAT != 0 {
            return (event.source == KHD1 && same && repeatable).then_some(action);
        }
        self.held = (repeatable && namespace != TRANSLATED).then_some(Repeat {
            event,
            due: now.saturating_add(400),
        });
        Some(action)
    }

    pub fn tick(&mut self, now: u64) -> Option<Action> {
        let held = self.held.as_mut()?;
        if held.event.source == KHD1 || now < held.due {
            return None;
        }
        held.due = now.saturating_add(50);
        let event = held.event;
        self.action(event)
    }

    fn clear(&mut self) {
        self.connected = false;
        self.modifiers = 0;
        self.caps = false;
        self.held = None;
    }

    fn action(&self, event: Event) -> Option<Action> {
        let code = event.code;
        let namespace = event.flags & !3;
        if self.modifiers & 0xdd != 0 {
            return Some(Action::Chord {
                code,
                modifiers: self.modifiers,
            });
        }
        if namespace != USAGE {
            return Some(match code {
                8 | 127 => Action::Backspace,
                9 => Action::Tab,
                10 | 13 => Action::Enter,
                27 | 0xb1 => Action::Escape,
                32..=126 => Action::Character(char::from(code as u8)),
                _ => Action::Command(code),
            });
        }
        let shift = self.modifiers & 0x22 != 0;
        let jis = self.layout == Layout::Jis;
        Some(match code {
            4..=29 => Action::Character(char::from(
                if shift != self.caps { b'A' } else { b'a' } + code as u8 - 4,
            )),
            30..=39 => Action::Character(char::from(
                match (jis, shift) {
                    (_, false) => b"1234567890",
                    (true, true) => b"!\"#$%&'()0",
                    (false, true) => b"!@#$%^&*()",
                }[usize::from(code - 30)],
            )),
            0x28 => Action::Enter,
            0x29 => Action::Escape,
            0x2a => Action::Backspace,
            0x2b => Action::Tab,
            0x2c => Action::Character(' '),
            0x2d..=0x38 if !jis || code != 0x35 => {
                let table = match (jis, shift) {
                    (true, false) => b"-^@[]\\;: ,./",
                    (true, true) => b"=~`{}|+* <>?",
                    (false, false) => b"-=[]\\\\;'`,./",
                    (false, true) => b"_+{}||:\"~<>?",
                };
                Action::Character(char::from(table[usize::from(code - 0x2d)]))
            }
            0x4c => Action::Delete,
            0x4f => Action::Right,
            0x50 => Action::Left,
            0x51 => Action::Down,
            0x52 => Action::Up,
            0x87 if jis => Action::Character(if shift { '_' } else { '\\' }),
            0x89 if jis => Action::Character(if shift { '|' } else { '\\' }),
            _ => Action::Command(code),
        })
    }
}
