// SPDX-License-Identifier: Apache-2.0
//! A counter that is still there after the device was switched off. It is
//! kept in `/sd/data/COUNTER.TXT`, so an SD card is needed.
use littledors_kit::{App, Canvas, Flow, Os, Save, keys};

const FILE: &str = "COUNTER.TXT";

pub struct Storage {
    count: u32,
    note: &'static str,
}

impl Storage {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self { count: 0, note: "" }
    }
}

/// `COUNT=00042` and a check digit, as text that a PC can show.
pub fn encode(count: u32) -> [u8; 16] {
    let mut out = *b"COUNT=00000 C0\r\n";
    let mut rest = count % 100_000;
    let mut sum = 0;
    for digit in out[6..11].iter_mut().rev() {
        *digit += (rest % 10) as u8;
        sum = sum * 3 + rest % 10;
        rest /= 10;
    }
    out[13] += (sum % 10) as u8;
    out
}

/// `None` for anything that [`encode`] did not write: a file on a card can be
/// cut short or changed by someone.
pub fn decode(bytes: &[u8]) -> Option<u32> {
    let mut count = 0;
    for &digit in bytes.get(6..11)?.iter() {
        count = count * 10 + u32::from(digit.checked_sub(b'0').filter(|d| *d < 10)?);
    }
    (encode(count) == bytes).then_some(count)
}

impl App for Storage {
    fn start(&mut self, os: &mut Os<'_>) {
        let mut bytes = [0; 32];
        self.note = match os.load(FILE, &mut bytes) {
            Ok(n) => match decode(&bytes[..n]) {
                Some(count) => {
                    self.count = count;
                    "LOADED FROM THE CARD"
                }
                None => "THE FILE IS DAMAGED: STARTED AT 0",
            },
            Err(_) => "NO FILE YET (OR NO CARD): STARTED AT 0",
        };
    }

    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        let running = os.files.state() == Save::Running;
        if !running {
            if os.keys.pressed(keys::UP) {
                self.count = (self.count + 1) % 100_000;
                self.note = "NOT SAVED";
            }
            if os.keys.pressed(keys::DOWN) {
                self.count = self.count.saturating_sub(1);
                self.note = "NOT SAVED";
            }
            if os.keys.pressed(keys::A) && os.files.save(FILE, &encode(self.count)) {
                self.note = "SAVING... DO NOT SWITCH OFF";
            }
        }
        if self.note.starts_with("SAVING") {
            match os.files.state() {
                Save::Done => self.note = "SAVED",
                Save::Failed(-12) => self.note = "NOT SAVED: READ ONLY, OR NO CARD",
                Save::Failed(-10) => self.note = "NOT SAVED: THE CARD IS FULL",
                Save::Failed(_) => self.note = "NOT SAVED: CARD ERROR",
                Save::Idle | Save::Running => {}
            }
        }
        // The kit finishes a running save before the application ends.
        if os.keys.pressed(keys::ESC) { Flow::Exit } else { Flow::Continue }
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        c.text_center(8, 2, 7, "STORAGE");
        c.number(70, 110, 6, 10, self.count, 5);
        c.text_center(190, 1, 7, self.note);
        c.text(8, 240, 1, 6, "UP DOWN  CHANGE THE NUMBER");
        c.text(8, 254, 1, 6, "SPACE    SAVE");
        c.text(8, 268, 1, 6, "ESC      EXIT");
    }
}
