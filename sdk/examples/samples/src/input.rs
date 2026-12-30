// SPDX-License-Identifier: Apache-2.0
//! Keys: which are held, and the code of the last one.
use littledors_kit::{App, Canvas, Flow, Os, keys};

const PADS: [(u16, i32, i32, &str); 6] = [
    (keys::UP, 80, 70, "UP"),
    (keys::LEFT, 30, 120, "LEFT"),
    (keys::RIGHT, 130, 120, "RIGHT"),
    (keys::DOWN, 80, 170, "DOWN"),
    (keys::B, 200, 145, "B: X"),
    (keys::A, 255, 105, "A: Z"),
];

pub struct Input {
    held: u16,
    code: u32,
    count: u32,
    x: i32,
    y: i32,
}

impl Input {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { held: 0, code: 0, count: 0, x: 160, y: 262 }
    }
}

impl App for Input {
    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        self.held = 0;
        for (key, ..) in PADS {
            // `held` is for moving, `pressed` for things that happen once.
            // A short tap shows for one frame thanks to `pressed`.
            if os.keys.held(key) || os.keys.pressed(key) {
                self.held |= key;
            }
        }
        self.x += 3 * (i32::from(os.keys.held(keys::RIGHT)) - i32::from(os.keys.held(keys::LEFT)));
        self.y += 3 * (i32::from(os.keys.held(keys::DOWN)) - i32::from(os.keys.held(keys::UP)));
        (self.x, self.y) = (self.x.clamp(14, 305), self.y.clamp(236, 289));
        if let Some(event) = os.keys.last {
            self.code = u32::from(event.code);
            self.count += 1;
        }
        if os.keys.pressed(keys::ESC) { Flow::Exit } else { Flow::Continue }
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        c.text_center(8, 2, 7, "INPUT");
        c.text_center(34, 1, 6, "PRESS KEYS. ESC EXITS");
        for (key, x, y, name) in PADS {
            let on = self.held & key != 0;
            c.fill(x, y, 48, 40, if on { 10 } else { 5 });
            c.frame(x, y, 48, 40, 7);
            c.text(x + 24 - 3 * name.len() as i32, y + 16, 1, if on { 0 } else { 7 }, name);
        }
        c.frame(8, 230, 304, 66, 6);
        c.disc(self.x, self.y, 5, 11);
        let x = c.text(8, 304, 1, 6, "LAST CODE ");
        let x = c.number(x, 304, 1, 7, self.code, 3);
        let x = c.text(x, 304, 1, 6, "  KEYS ");
        c.number(x, 304, 1, 7, self.count, 1);
    }
}
