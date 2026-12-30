use crate::stage::triangle;

#[derive(Clone, Copy)]
pub struct Boss {
    pub age: u16,
    pub health: [u16; 3],
    pub max: [u16; 3],
    pub x: i16,
    pub y: i16,
    pub dying: u16,
    pub flash: u8,
}
impl Boss {
    pub fn new(stage: u8, difficulty: u8) -> Self {
        let scale = u16::from(stage) * 19 + u16::from(difficulty) * 10;
        let health = [105 + scale * 2, 33 + scale, 40 + scale];
        Self {
            age: 0,
            health,
            max: health,
            x: 385,
            y: 79,
            dying: 0,
            flash: 0,
        }
    }
    pub fn phase(self) -> u8 {
        let lost = u8::from(self.health[1] == 0) + u8::from(self.health[2] == 0);
        lost + u8::from(self.health[0] < self.max[0] / 2)
    }
    pub fn advance(&mut self, stage: u8) {
        self.age = self.age.wrapping_add(1);
        self.flash = self.flash.saturating_sub(1);
        if self.dying > 0 {
            self.dying += 1;
            if stage == 0 && self.dying % 3 == 0 {
                self.y += 1;
            }
            return;
        }
        self.x = (self.x - 2).max(253);
        self.y = match stage {
            0 => 117 + triangle(i32::from(self.age), 124) / 18,
            1 => 81 + triangle(i32::from(self.age), 142) / 3,
            _ => 82 + triangle(i32::from(self.age), 178) / 5,
        };
    }
    pub fn part(self, stage: u8, part: usize) -> (i16, i16) {
        let t = i32::from(self.age);
        let (dx, dy) = match (stage, part) {
            (_, 0) => (-8, 0),
            (0, 1) => (-29, -15),
            (0, _) => (14, -20),
            (1, 1) => (-27, -20 + triangle(t, 95) / 9),
            (1, _) => (-24, 19 - triangle(t, 95) / 9),
            (_, 1) => (-37, -24),
            (_, _) => (-37, 24),
        };
        (self.x + dx, self.y + dy)
    }
    pub fn laser(self, stage: u8) -> Option<(i16, i16, bool)> {
        let cycle = self.age % 164;
        if stage == 2 && self.phase() > 0 && self.dying == 0 && (103..151).contains(&cycle) {
            let y = self.y + if (self.age / 164) % 2 == 0 { -15 } else { 15 };
            Some((self.x - 36, y, cycle >= 132))
        } else {
            None
        }
    }
}
