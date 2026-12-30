// SPDX-License-Identifier: Apache-2.0
//! Lines, boxes, circles, sprites, text and colours that change.
use littledors_kit::{App, Canvas, Flow, H, Os, W, keys};

/// 8 x 8 pixels, see [`Canvas::sprite`].
const SHIP: &[u8; 64] = b"\
...77...\
...77...\
..7cc7..\
..7cc7..\
.777777.\
77788777\
7..99..7\
...aa...";

/// The first of 32 colours that this sample defines itself.
const RAINBOW: u8 = 32;

pub struct Drawing {
    time: i32,
}

impl Drawing {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { time: 0 }
    }
}

/// A wave from -100 to 100 that repeats after 128 steps, without floating
/// point (the build is for Armv6-M, which has none).
fn wave(t: i32) -> i32 {
    let t = t & 127;
    let half = (t & 63) * (64 - (t & 63)) * 100 / 1024;
    if t < 64 { half } else { -half }
}

impl App for Drawing {
    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        self.time += 1;
        if os.keys.pressed(keys::ESC) { Flow::Exit } else { Flow::Continue }
    }

    fn draw(&mut self, c: &mut Canvas) {
        let t = self.time;
        for i in 0..32 {
            let level = |shift: i32| (128 + wave((i + shift) * 4) * 5 / 4).clamp(0, 255) as u8;
            c.color(RAINBOW + i as u8, level(0), level(11), level(22));
        }
        c.clear(1);
        c.text_center(8, 2, 7, "DRAWING");
        // Lines from a moving point.
        for i in 0..=16 {
            c.line(24 + wave(t) / 5, 100, 8 + i * 9, 168, 12);
        }
        c.frame(8, 40, 146, 130, 6);
        // A circle with a border.
        let (x, y) = (237 + wave(t + 32) / 3, 105 + wave(t * 2) / 4);
        c.disc(x, y, 34, 9);
        c.disc(x, y, 30, 10);
        c.frame(166, 40, 146, 130, 6);
        // Coloured bars: `& 31` keeps the colour number in the 32 above.
        for i in 0..32 {
            c.fill(i * 10, 186, 10, 30, RAINBOW + (i + t / 2 & 31) as u8);
        }
        // Sprites, half of them mirrored. Pixels outside are cut off.
        for i in 0..9 {
            c.sprite((t * 2 + i * 40) % (W as i32 + 40) - 20, 236 + wave(t * 2 + i * 14) / 8, 8, SHIP, i & 1 != 0);
        }
        let x = c.text(8, H as i32 - 12, 1, 6, "FRAME ");
        c.number(x, H as i32 - 12, 1, 7, t as u32, 5);
        c.text(W as i32 - 56, H as i32 - 12, 1, 6, "ESC EXIT");
    }
}
