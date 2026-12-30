// SPDX-License-Identifier: Apache-2.0
//! The start of a game: a title, play, pause, and the end. Copy this file.
use littledors_kit::{App, Canvas, Flow, H, Os, W, Wave, keys};

#[derive(Clone, Copy, PartialEq)]
enum Scene {
    Title,
    Play,
    Pause,
    Over,
}

pub struct Game {
    scene: Scene,
    /// Positions in 1/256 of a pixel: slow speeds stay smooth.
    x: i32,
    y: i32,
    seconds: u32,
    ticks: u32,
}

const PLAYER: i32 = 12;
const SPEED: i32 = 3 * 256;

impl Game {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { scene: Scene::Title, x: 0, y: 0, seconds: 0, ticks: 0 }
    }

    fn begin(&mut self) {
        *self = Self { scene: Scene::Play, x: (W as i32 / 2) << 8, y: (H as i32 / 2) << 8, seconds: 20, ticks: 0 };
    }

    fn play(&mut self, os: &mut Os<'_>) {
        let k = &os.keys;
        self.x += SPEED * (i32::from(k.held(keys::RIGHT)) - i32::from(k.held(keys::LEFT)));
        self.y += SPEED * (i32::from(k.held(keys::DOWN)) - i32::from(k.held(keys::UP)));
        self.x = self.x.clamp(PLAYER << 8, (W as i32 - PLAYER) << 8);
        self.y = self.y.clamp((24 + PLAYER) << 8, (H as i32 - PLAYER) << 8);
        // Your rules go here.
        self.ticks += 1;
        if self.ticks == littledors_kit::TICKS {
            self.ticks = 0;
            self.seconds -= 1;
            if self.seconds == 0 {
                self.scene = Scene::Over;
                os.sound.play(Wave::Square, 196, 600, 60);
            }
        }
    }
}

impl App for Game {
    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        let (go, back) = (os.keys.pressed(keys::A), os.keys.pressed(keys::ESC));
        match self.scene {
            Scene::Title if back => return Flow::Exit,
            Scene::Title | Scene::Over if go => {
                self.begin();
                os.sound.play(Wave::Square, 880, 120, 60);
            }
            Scene::Over if back => self.scene = Scene::Title,
            Scene::Pause if go => self.scene = Scene::Play,
            Scene::Pause if back => self.scene = Scene::Title,
            Scene::Play if back => self.scene = Scene::Pause,
            Scene::Play => self.play(os),
            _ => {}
        }
        Flow::Continue
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        match self.scene {
            Scene::Title => {
                c.text_center(110, 3, 10, "YOUR GAME");
                c.text_center(170, 1, 7, "SPACE START   ESC EXIT");
            }
            Scene::Over => {
                c.text_center(120, 3, 8, "THE END");
                c.text_center(170, 1, 7, "SPACE AGAIN   ESC TITLE");
            }
            Scene::Play | Scene::Pause => {
                let x = c.text(8, 8, 1, 6, "TIME ");
                c.number(x, 8, 1, 7, self.seconds, 2);
                c.fill(0, 20, W as i32, 1, 5);
                c.disc(self.x >> 8, self.y >> 8, PLAYER - 1, 11);
                if self.scene == Scene::Pause {
                    c.fill(90, 130, 140, 50, 0);
                    c.frame(90, 130, 140, 50, 7);
                    c.text_center(150, 1, 7, "SPACE GO ON");
                }
            }
        }
    }
}
