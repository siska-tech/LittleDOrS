#[derive(Clone, Copy)]
pub struct Player {
    pub x: i16,
    pub y: i16,
    pub bank: i8,
    pub thrust: i8,
    pub shield: u8,
    pub lives: u8,
    pub mode: u8,
    pub power: u8,
    pub cells: u8,
    pub charge: u8,
    pub invuln: u16,
    pub cool: u8,
    pub special: u8,
}
pub const WEAPONS: [&str; 3] = ["PULSE", "SPREAD", "LASER"];
pub const GADGETS: [&str; 3] = ["HOMING", "PLASMA", "DRONE"];
pub const INITIAL: Player = Player {
    x: 48 * 16,
    y: 80 * 16,
    bank: 0,
    thrust: 0,
    shield: 3,
    lives: 3,
    mode: 0,
    power: 0,
    cells: 0,
    charge: 100,
    invuln: 0,
    cool: 0,
    special: 0,
};
impl Player {
    pub fn pos(self) -> (i16, i16) {
        (self.x / 16, self.y / 16)
    }
}
