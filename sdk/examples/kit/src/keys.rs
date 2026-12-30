// SPDX-License-Identifier: Apache-2.0
//! Keys that are held, and keys that went down since the last update.
use crate::Host;
use littledors_sdk::{INVALID, input};

pub const LEFT: u16 = 1;
pub const RIGHT: u16 = 2;
pub const UP: u16 = 4;
pub const DOWN: u16 = 8;
/// Space, Z or Enter.
pub const A: u16 = 16;
/// X or Backspace.
pub const B: u16 = 32;
/// The usual way to leave an application.
pub const ESC: u16 = 64;

/// PicoCalc keyboard codes. A USB keyboard sends HID usage numbers instead.
const NATIVE: [(u16, u16); 13] = [
    (0xb4, LEFT),
    (0xb7, RIGHT),
    (0xb5, UP),
    (0xb6, DOWN),
    (b' ' as u16, A),
    (b'z' as u16, A),
    (13, A),
    (10, A),
    (b'x' as u16, B),
    (8, B),
    (127, B),
    (0xb1, ESC),
    (27, ESC),
];
const USAGE: [(u16, u16); 10] =
    [(0x50, LEFT), (0x4f, RIGHT), (0x52, UP), (0x51, DOWN), (0x2c, A), (0x1d, A), (0x28, A), (0x1b, B), (0x2a, B), (0x29, ESC)];

pub struct Keys {
    focus: Option<input::Focus>,
    held: u16,
    pressed: u16,
    /// The last key that went down: its code, for applications that need
    /// more than the game keys.
    pub last: Option<input::Event>,
}

impl Keys {
    pub(crate) const fn new() -> Self {
        Self { focus: None, held: 0, pressed: 0, last: None }
    }
    /// Is one of these keys down now?
    pub fn held(&self, keys: u16) -> bool {
        self.held & keys != 0
    }
    /// Did one of these keys go down since the last update? A short tap is
    /// never lost, also when it began and ended between two updates.
    pub fn pressed(&self, keys: u16) -> bool {
        self.pressed & keys != 0
    }

    pub(crate) fn next_tick(&mut self) {
        self.pressed = 0;
        self.last = None;
    }

    pub(crate) fn open(&mut self, host: &Host<'_>) -> Result<(), i32> {
        // SAFETY: the table and owner of the running call.
        self.focus = Some(unsafe { input::Client::new(host.api, host.owner) }.acquire()?);
        Ok(())
    }

    pub(crate) fn close(&mut self, host: &Host<'_>) {
        if let Some(focus) = self.focus.take() {
            // SAFETY: as above.
            let _ = unsafe { input::Client::new(host.api, host.owner) }.release(focus);
        }
    }

    pub(crate) fn poll(&mut self, host: &Host<'_>) -> Result<(), i32> {
        // SAFETY: as above.
        let client = unsafe { input::Client::new(host.api, host.owner) };
        for _ in 0..8 {
            let Some(event) = client.poll(self.focus.as_ref().ok_or(INVALID)?)? else { break };
            match event.kind {
                // The keyboard went away: no key is held any more.
                input::RESET | input::DISCONNECT => self.held = 0,
                input::KEY => {
                    let usage = event.flags & input::USAGE != 0;
                    let code = if !usage && (65..=90).contains(&event.code) { event.code + 32 } else { event.code };
                    let table: &[(u16, u16)] = if usage { &USAGE } else { &NATIVE };
                    let bit = table.iter().find(|key| key.0 == code).map_or(0, |key| key.1);
                    if event.flags & input::DOWN == 0 {
                        self.held &= !bit;
                    } else if event.flags & input::REPEAT == 0 {
                        self.pressed |= bit;
                        self.last = Some(event);
                        // A translated source never tells when a key goes up.
                        if event.flags & input::TRANSLATED == 0 {
                            self.held |= bit;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
