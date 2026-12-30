// SPDX-License-Identifier: Apache-2.0
//! A short tune, and a sound for each arrow key.
use littledors_kit::{App, Canvas, Flow, Os, TICKS, Wave, keys};

/// Notes as MIDI numbers (69 is A at 440 Hz), 0 is a rest.
const MELODY: [u8; 32] =
    [72, 0, 76, 79, 84, 0, 79, 76, 77, 0, 81, 84, 79, 0, 0, 0, 76, 0, 74, 72, 74, 0, 79, 0, 71, 0, 74, 77, 76, 0, 72, 0];
const BASS: [u8; 8] = [48, 48, 53, 48, 45, 43, 43, 48];
/// One twelfth of an octave higher is 1.0595 times the frequency.
const OCTAVE: [u32; 12] = [8372, 8870, 9397, 9956, 10548, 11175, 11840, 12544, 13290, 14080, 14917, 15804];

fn hertz(note: u8) -> u32 {
    let shift = 10 - i32::from(note) / 12;
    (OCTAVE[usize::from(note) % 12] + (1 << shift >> 1)) >> shift
}

pub struct Audio {
    tick: u32,
    playing: bool,
    available: bool,
    bars: [i32; 32],
}

impl Audio {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { tick: 0, playing: true, available: false, bars: [0; 32] }
    }
}

impl App for Audio {
    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        self.available = os.sound.available();
        for bar in &mut self.bars {
            *bar -= *bar / 6;
        }
        if os.keys.pressed(keys::A) {
            self.playing = !self.playing;
        }
        // Each call starts one tone; the mixer runs by itself.
        if os.keys.pressed(keys::UP) {
            os.sound.play(Wave::Square, 1320, 120, 60);
        }
        if os.keys.pressed(keys::DOWN) {
            os.sound.play(Wave::Square, 220, 250, 60);
        }
        if os.keys.pressed(keys::LEFT) {
            os.sound.play(Wave::Noise, 900, 400, 70);
        }
        if os.keys.pressed(keys::RIGHT) {
            os.sound.play(Wave::Noise, 6000, 150, 70);
        }
        // Four notes in a second at 30 updates: one every 5 updates, and the
        // bass every 20.
        if self.playing {
            let step = TICKS / 6;
            if self.tick % step == 0 {
                let at = (self.tick / step) as usize;
                let note = MELODY[at % MELODY.len()];
                if note != 0 {
                    os.sound.play(Wave::Triangle, hertz(note), 300, 80);
                    self.bars[usize::from(note - 60) % 32] = 100;
                }
                if at % 4 == 0 {
                    let note = BASS[at / 4 % BASS.len()];
                    os.sound.play(Wave::Square, hertz(note), 600, 30);
                    self.bars[usize::from(note - 40) % 32] = 60;
                }
            }
            self.tick += 1;
        }
        if os.keys.pressed(keys::ESC) { Flow::Exit } else { Flow::Continue }
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        c.text_center(8, 2, 7, "AUDIO");
        for (i, &bar) in self.bars.iter().enumerate() {
            c.fill(i as i32 * 10 + 1, 220 - bar * 3 / 2, 8, 2 + bar * 3 / 2, 12);
        }
        c.text(8, 240, 1, 6, "ARROWS  SOUND EFFECTS");
        c.text(8, 254, 1, 6, if self.playing { "SPACE   STOP THE TUNE" } else { "SPACE   PLAY THE TUNE" });
        c.text(8, 268, 1, 6, "ESC     EXIT");
        if !self.available {
            c.text(8, 296, 1, 9, "NO SOUND OUTPUT: THE SAMPLE RUNS SILENTLY");
        }
    }
}
