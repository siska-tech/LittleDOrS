use crate::Host;
use littledors_sdk::{
    INVALID, IO,
    input::{self, Event, Focus},
};
use littlevanguard::{DOWN, ESC, FIRE, Input, LEFT, PAUSE, RIGHT, SPECIAL, SWITCH, UP};

pub struct Keys {
    focus: Option<Focus>,
    generations: [u32; 4],
    sources: [u16; 4],
    pressed: u16,
}

impl Keys {
    pub const fn new() -> Self {
        Self {
            focus: None,
            generations: [0; 4],
            sources: [0; 4],
            pressed: 0,
        }
    }

    pub fn acquire(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.focus.is_none() {
            self.focus = Some(host.input().acquire()?);
        }
        Ok(())
    }

    pub fn poll(&mut self, host: &Host<'_>) -> Result<(), i32> {
        let input = host.input();
        for _ in 0..24 {
            match input.poll(self.focus.as_ref().ok_or(IO)?) {
                Ok(Some(event)) => self.accept(event),
                Ok(None) => break,
                Err(INVALID) => {
                    self.sources.fill(0);
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn accept(&mut self, event: Event) {
        let source = usize::from(event.source);
        if source == 0 {
            self.sources.fill(0);
            return;
        }
        if event.source_generation < self.generations[source] {
            return;
        }
        if event.source_generation != self.generations[source] {
            self.generations[source] = event.source_generation;
            self.sources[source] = 0;
        }
        match event.kind {
            input::RESET | input::DISCONNECT | input::CONNECT => {
                self.sources[source] = 0;
                if event.kind == input::DISCONNECT {
                    self.pressed |= PAUSE;
                }
            }
            input::KEY if event.flags & input::REPEAT == 0 => {
                let bit = key(event.code, event.flags & input::USAGE != 0);
                if event.flags & input::DOWN == 0 {
                    self.sources[source] &= !bit;
                } else {
                    self.pressed |= bit;
                    if event.flags & input::TRANSLATED == 0 {
                        self.sources[source] |= bit;
                    }
                }
            }
            _ => {}
        }
    }

    pub fn controls(&mut self) -> Input {
        let pressed = core::mem::take(&mut self.pressed);
        let held = self.sources.iter().fold(pressed, |held, bits| held | bits);
        Input { held, pressed }
    }

    pub fn release(&mut self, host: &Host<'_>) {
        if let Some(focus) = self.focus.take() {
            let _ = host.input().release(focus);
        }
    }
}

fn key(code: u16, hid: bool) -> u16 {
    if hid {
        return match code {
            0x52 => UP,
            0x51 => DOWN,
            0x50 => LEFT,
            0x4f => RIGHT,
            0x3e | 0x1d | 0x28 => FIRE,    // F5 (primary), Z, Enter
            0x3d | 0x1b => SPECIAL,        // F4 (primary), X
            0x3c | 0x06 => SWITCH,         // F3 (primary), C
            0x3b | 0x2c | 0x13 => PAUSE,   // F2, Space, P
            0x29 => ESC,
            _ => 0,
        };
    }
    match code {
        0xb5 => UP,
        0xb6 => DOWN,
        0xb4 => LEFT,
        0xb7 => RIGHT,
        0x85 | 90 | 122 | 10 | 13 => FIRE,    // PicoCalc F5 (primary), Z, Enter
        0x84 | 88 | 120 => SPECIAL,           // PicoCalc F4 (primary), X
        0x83 | 67 | 99 => SWITCH,             // PicoCalc F3 (primary), C
        0x82 | 32 | 80 | 112 => PAUSE,        // PicoCalc F2, Space, P
        27 | 0xb1 => ESC,
        _ => 0,
    }
}
