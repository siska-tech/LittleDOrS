// SPDX-License-Identifier: Apache-2.0
//! Star Steps, a small platform game: collect the stars, reach the door.
//!
//! It shows the parts most games need: a tile map written as text, slopes,
//! a body that cannot pass through walls, simple opponents, sounds, several
//! levels, and a best time on the card. The way the ground is found (a height
//! for each column of a tile, see [`height`]) comes from LittlePuff, a larger
//! LittleDOrS game.
use littledors_kit::{App, Canvas, Flow, Os, Save, TICKS, W, Wave, keys};

pub const COLUMNS: usize = 20;
pub const ROWS: usize = 18;
const TILE: i32 = 16;
/// The map begins below the line with the time.
const TOP: i32 = 24;

/// `#` rock, `=` a ledge that can be passed from below, `/` and `\` slopes,
/// `*` star, `P` start, `D` door, `e` an opponent that walks to and fro.
pub static LEVELS: [&[u8; COLUMNS * ROWS]; 3] = [
    b"\
....................\
....................\
....................\
..*..............*..\
.===............===.\
....................\
......==....==......\
....................\
.........**.........\
...==...====...==...\
....................\
....................\
.*......./##\\.....*.\
###...../####\\...###\
......./######\\.....\
..P.../########\\..D.\
####################\
####################",
    b"\
....................\
.*..................\
.==..............*..\
................===.\
.....==.............\
...........==.......\
........*...........\
.......===..........\
..==............==..\
....................\
.....e....*.........\
...########....==...\
....................\
.*................*.\
/##\\.....==....../##\
####\\...........####\
#####..P..e...D.####\
####################",
    b"\
....................\
.........*..........\
........===.........\
....................\
...==.........==....\
.*................*.\
.==..............==.\
......=......=......\
....................\
..=......*.......=..\
.......#####........\
......./###\\........\
.==.../#####\\...==..\
....................\
....e...*....e......\
...##############...\
.P................D.\
####################",
];

const HERO: &[u8; 12 * 14] = b"\
....8888....\
...888888...\
..88888888..\
..88ffff88..\
..8f0ff0f8..\
..8ffffff8..\
....ffff....\
...cccccc...\
..cccccccc..\
..fccccccf..\
...cccccc...\
...11..11...\
...11..11...\
..444..444..";
const STAR: &[u8; 9 * 9] = b"\
....a....\
....a....\
...aaa...\
aaaaaaaaa\
.aaaaaaa.\
..aaaaa..\
..aaaaa..\
.aaa.aaa.\
.a.....a.";
const WALKER: &[u8; 12 * 10] = b"\
...eeeeee...\
..eeeeeeee..\
.ee77ee77ee.\
.ee70ee70ee.\
.eeeeeeeeee.\
.eeeeeeeeee.\
.ee222222ee.\
..eeeeeeee..\
..22....22..\
.222...222..";

/// How high column `u` (0 to 15) of a tile is filled, from below.
fn height(tile: u8, u: i32) -> i32 {
    match tile {
        b'#' => 16,
        b'/' => u + 1,
        b'\\' => 16 - u,
        b'=' => 16,
        _ => 0,
    }
}

struct Map<'a>(&'a [u8; COLUMNS * ROWS]);

impl Map<'_> {
    fn tile(&self, x: i32, y: i32) -> u8 {
        let (column, row) = (x >> 4, y >> 4);
        if !(0..COLUMNS as i32).contains(&column) {
            return b'#'; // the sides are walls
        }
        if !(0..ROWS as i32).contains(&row) {
            return b'.';
        }
        self.0[row as usize * COLUMNS + column as usize]
    }
    /// Rock at this pixel? A ledge is not: it only holds from above.
    fn solid(&self, x: i32, y: i32) -> bool {
        let tile = self.tile(x, y);
        tile != b'=' && 16 - (y & 15) <= height(tile, x & 15)
    }
    /// The surface in column `x` between `from` and `to`. `old` is where the
    /// feet were: a ledge above them does not count.
    fn ground(&self, x: i32, from: i32, to: i32, old: i32) -> Option<i32> {
        for row in from >> 4..=to >> 4 {
            let y = row * TILE;
            let tile = self.tile(x, y);
            let h = height(tile, x & 15);
            let top = y + 16 - h;
            if h == 0 || top < from || top > to || tile == b'=' && top < old {
                continue;
            }
            // Only a surface if the pixel above is free.
            if h == 16 && self.solid(x, top - 1) {
                continue;
            }
            return Some(top);
        }
        None
    }
}

/// Feet at (x, y), in 1/256 pixel; speeds are for one update.
#[derive(Clone, Copy)]
struct Body {
    x: i32,
    y: i32,
    vx: i32,
    vy: i32,
    standing: bool,
}

const HALF: i32 = 4;
const TALL: i32 = 13;
const WALK: i32 = 700;
const JUMP: i32 = -2600;
const GRAVITY: i32 = 230;
const FALL: i32 = 2300;
/// The feet follow the ground up and down this far in one update.
const SNAP: i32 = 5;

impl Body {
    const fn at(x: i32, y: i32) -> Self {
        Self { x: x << 8, y: y << 8, vx: 0, vy: 0, standing: false }
    }

    fn step(&mut self, map: &Map<'_>) {
        // Sideways: the side of the body, above what the feet can step over.
        let old = self.y >> 8;
        let next = self.x + self.vx;
        let edge = (next >> 8) + if self.vx > 0 { HALF } else { -HALF };
        let hit = [old - TALL, old - TALL / 2, old - SNAP - 1].into_iter().any(|y| map.solid(edge, y));
        if hit {
            self.vx = 0;
        } else {
            self.x = next;
        }
        let x = self.x >> 8;
        if self.standing && self.vy >= 0 {
            // Walk along slopes instead of flying off them.
            if let Some(top) = map.ground(x, old - SNAP, old + SNAP, old - SNAP) {
                (self.y, self.vy) = (top << 8, 0);
                return;
            }
            self.standing = false;
        }
        self.vy = (self.vy + GRAVITY).min(FALL);
        let next = self.y + self.vy;
        if self.vy >= 0 {
            // Every pixel between the old and the new place is looked at, so
            // that a fast fall cannot pass through a thin ledge. The corners
            // hold the body at an edge.
            let found = [0, -HALF + 1, HALF - 1].into_iter().find_map(|d| map.ground(x + d, old - if d == 0 { SNAP } else { 0 }, next >> 8, old));
            if let Some(top) = found {
                (self.y, self.vy, self.standing) = (top << 8, 0, true);
                return;
            }
        } else {
            let head = (next >> 8) - TALL;
            if map.solid(x - HALF + 1, head) || map.solid(x + HALF - 1, head) {
                self.vy = 0;
                return;
            }
        }
        self.y = next;
    }
}

const OPPONENTS: usize = 4;
#[derive(Clone, Copy)]
struct Walker {
    x: i32,
    y: i32,
    speed: i32,
    alive: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Scene {
    Title,
    Play,
    Won,
}

pub struct Stars {
    scene: Scene,
    level: usize,
    hero: Body,
    left: bool,
    /// One bit for each tile whose star was taken.
    taken: [u32; (COLUMNS * ROWS).div_ceil(32)],
    stars: u32,
    walkers: [Walker; OPPONENTS],
    /// Updates since the start of the game, and the best result (0: none).
    time: u32,
    best: u32,
    /// Updates left in which the hero cannot be hurt.
    safe: u32,
    clock: u32,
    saving: bool,
}

const RECORD: &str = "STARS.DAT";

fn record(best: u32) -> [u8; 12] {
    let mut out = *b"STR1........";
    out[4..8].copy_from_slice(&best.to_le_bytes());
    out[8..].copy_from_slice(&(!best).to_le_bytes());
    out
}

impl Stars {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            scene: Scene::Title,
            level: 0,
            hero: Body::at(0, 0),
            left: false,
            taken: [0; (COLUMNS * ROWS).div_ceil(32)],
            stars: 0,
            walkers: [Walker { x: 0, y: 0, speed: 0, alive: false }; OPPONENTS],
            time: 0,
            best: 0,
            safe: 0,
            clock: 0,
            saving: false,
        }
    }

    pub fn level(&self) -> usize {
        self.level
    }
    pub fn won(&self) -> bool {
        self.scene == Scene::Won
    }

    fn place(&mut self, level: usize) {
        self.level = level;
        self.taken = [0; (COLUMNS * ROWS).div_ceil(32)];
        self.stars = 0;
        let mut count = 0;
        for w in &mut self.walkers {
            w.alive = false;
        }
        for (i, tile) in LEVELS[level].iter().enumerate() {
            let (x, y) = ((i % COLUMNS) as i32 * TILE + 8, (i / COLUMNS) as i32 * TILE + 16);
            match tile {
                b'P' => self.hero = Body::at(x, y),
                b'*' => self.stars += 1,
                b'e' if count < OPPONENTS => {
                    self.walkers[count] = Walker { x, y, speed: 1, alive: true };
                    count += 1;
                }
                _ => {}
            }
        }
        self.safe = TICKS;
    }

    fn play(&mut self, os: &mut Os<'_>) {
        let map = Map(LEVELS[self.level]);
        self.time += 1;
        self.safe = self.safe.saturating_sub(1);
        let side = i32::from(os.keys.held(keys::RIGHT)) - i32::from(os.keys.held(keys::LEFT));
        if side != 0 {
            self.left = side < 0;
        }
        self.hero.vx = side * WALK;
        if self.hero.standing && os.keys.pressed(keys::A | keys::UP) {
            self.hero.vy = JUMP;
            self.hero.standing = false;
            os.sound.play(Wave::Square, 520, 120, 30);
        }
        self.hero.step(&map);
        let (x, y) = (self.hero.x >> 8, self.hero.y >> 8);

        // Tiles under the body: stars and the door.
        for (dx, dy) in [(-HALF, -2), (HALF, -2), (-HALF, -TALL), (HALF, -TALL)] {
            let (tx, ty) = (x + dx, y + dy);
            if !(0..W as i32).contains(&tx) || ty < 0 {
                continue;
            }
            let i = (ty >> 4) as usize * COLUMNS + (tx >> 4) as usize;
            match map.tile(tx, ty) {
                b'*' if self.taken[i / 32] >> (i % 32) & 1 == 0 => {
                    self.taken[i / 32] |= 1 << (i % 32);
                    self.stars -= 1;
                    os.sound.play(Wave::Triangle, 1568, 220, 80);
                }
                b'D' if self.stars == 0 => {
                    os.sound.play(Wave::Triangle, 1047, 500, 80);
                    if self.level + 1 < LEVELS.len() {
                        self.place(self.level + 1);
                    } else {
                        self.scene = Scene::Won;
                        if self.best == 0 || self.time < self.best {
                            self.best = self.time;
                            self.saving = os.files.save(RECORD, &record(self.best));
                        }
                    }
                    return;
                }
                _ => {}
            }
        }

        let mut hurt = y > ROWS as i32 * TILE + 20;
        for w in self.walkers.iter_mut().filter(|w| w.alive) {
            // Turn round at walls and at edges.
            let ahead = w.x + 7 * w.speed;
            if map.solid(ahead, w.y - 4) || map.ground(ahead, w.y, w.y + 2, w.y).is_none() {
                w.speed = -w.speed;
            }
            w.x += w.speed;
            if (x - w.x).abs() < 9 && y > w.y - 10 && y - TALL < w.y {
                if self.hero.vy > GRAVITY && y < w.y - 3 {
                    // From above: it is gone, and the hero bounces.
                    w.alive = false;
                    self.hero.vy = JUMP * 3 / 4;
                    os.sound.play(Wave::Noise, 3000, 200, 60);
                } else {
                    hurt |= self.safe == 0;
                }
            }
        }
        if hurt {
            os.sound.play(Wave::Noise, 700, 500, 80);
            self.place(self.level);
        }
    }
}

impl App for Stars {
    fn start(&mut self, os: &mut Os<'_>) {
        let mut bytes = [0; 12];
        if os.load(RECORD, &mut bytes) == Ok(12) {
            let best = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            if record(best) == bytes {
                self.best = best;
            }
        }
    }

    fn update(&mut self, os: &mut Os<'_>) -> Flow {
        self.clock += 1;
        match self.scene {
            Scene::Title if os.keys.pressed(keys::ESC) => return Flow::Exit,
            Scene::Title | Scene::Won if os.keys.pressed(keys::A) => {
                self.time = 0;
                self.place(0);
                self.scene = Scene::Play;
            }
            Scene::Won | Scene::Play if os.keys.pressed(keys::ESC) => self.scene = Scene::Title,
            Scene::Play => self.play(os),
            _ => {}
        }
        if self.saving && os.files.state() != Save::Running {
            self.saving = false;
        }
        Flow::Continue
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.clear(1);
        let tenths = |c: &mut Canvas, x, y, color, time: u32| {
            let x = c.number(x, y, 1, color, time / TICKS, 1);
            let x = c.text(x, y, 1, color, ".");
            c.number(x, y, 1, color, time % TICKS * 10 / TICKS, 1);
        };
        if self.scene != Scene::Play {
            for i in 0..24 {
                let x = i * 53 % 320;
                let y = (i * 97 + self.clock as i32 / 2) % 320;
                c.sprite(x, y, 9, STAR, false);
            }
            c.fill(40, 90, 240, 130, 0);
            c.frame(40, 90, 240, 130, 7);
            let won = self.scene == Scene::Won;
            c.text_center(106, 3, 10, if won { "WELL DONE" } else { "STAR STEPS" });
            if won {
                c.text(112, 142, 1, 7, "TIME");
                tenths(c, 160, 142, 7, self.time);
            }
            if self.best != 0 {
                c.text(112, 156, 1, 6, "BEST");
                tenths(c, 160, 156, 6, self.best);
            }
            c.text_center(180, 1, 7, "SPACE START");
            c.text_center(194, 1, 7, if won { "ESC TITLE" } else { "ESC EXIT" });
            if self.saving {
                c.text_center(208, 1, 9, "SAVING...");
            }
            return;
        }
        let x = c.text(8, 8, 1, 6, "LEVEL ");
        c.number(x, 8, 1, 7, self.level as u32 + 1, 1);
        let x = c.text(110, 8, 1, 6, "STARS LEFT ");
        c.number(x, 8, 1, 10, self.stars, 1);
        let x = c.text(230, 8, 1, 6, "TIME ");
        tenths(c, x, 8, 7, self.time);
        for (i, &tile) in LEVELS[self.level].iter().enumerate() {
            let (x, y) = ((i % COLUMNS) as i32 * TILE, (i / COLUMNS) as i32 * TILE + TOP);
            match tile {
                b'#' => {
                    c.fill(x, y, 16, 16, 4);
                    c.fill(x + 3, y + 5, 4, 2, 2);
                    c.fill(x + 10, y + 11, 3, 2, 2);
                    let above = i < COLUMNS || !matches!(LEVELS[self.level][i - COLUMNS], b'#' | b'/' | b'\\');
                    if above {
                        c.fill(x, y, 16, 4, 11);
                    }
                }
                b'/' | b'\\' => {
                    for u in 0..16 {
                        let h = height(tile, u);
                        c.fill(x + u, y + 16 - h, 1, h, 4);
                        c.fill(x + u, y + 16 - h, 1, 4.min(h), 11);
                    }
                }
                b'=' => {
                    c.fill(x, y, 16, 5, 9);
                    c.fill(x, y + 5, 16, 1, 4);
                }
                b'*' if self.taken[i / 32] >> (i % 32) & 1 == 0 => {
                    let bob = (self.clock as i32 / 6 + i as i32) % 4;
                    c.sprite(x + 3, y + 2 + (bob - 2).abs(), 9, STAR, false);
                }
                b'D' => {
                    let open = self.stars == 0;
                    c.fill(x + 1, y - 6, 14, 22, if open { 10 } else { 5 });
                    c.fill(x + 3, y - 4, 10, 20, if open { 0 } else { 13 });
                    c.fill(x + 10, y + 6, 2, 2, 7);
                }
                _ => {}
            }
        }
        for w in self.walkers.iter().filter(|w| w.alive) {
            c.sprite(w.x - 6, w.y - 10 + TOP, 12, WALKER, w.speed < 0);
        }
        if self.safe & 2 == 0 {
            c.sprite((self.hero.x >> 8) - 6, (self.hero.y >> 8) - 14 + TOP, 12, HERO, self.left);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::{HashMap, VecDeque};

    /// Every star and every door can be reached: try all ways to move.
    #[test]
    fn levels_can_be_finished() {
        for (n, level) in LEVELS.iter().enumerate() {
            let map = Map(level);
            let find = |t: u8| level.iter().enumerate().filter(move |(_, c)| **c == t).map(|(i, _)| i);
            let start = find(b'P').next().unwrap();
            assert_eq!(find(b'P').count(), 1);
            assert_eq!(find(b'D').count(), 1);
            let first = Body::at((start % COLUMNS) as i32 * 16 + 8, (start / COLUMNS) as i32 * 16 + 16);
            let mut seen = HashMap::new();
            let mut queue = VecDeque::from([first]);
            let mut reached = [false; COLUMNS * ROWS];
            while let Some(body) = queue.pop_front() {
                for side in [-1, 0, 1] {
                    for jump in [false, true] {
                        let mut b = body;
                        b.vx = side * WALK;
                        if jump {
                            if !b.standing {
                                continue;
                            }
                            (b.vy, b.standing) = (JUMP, false);
                        }
                        b.step(&map);
                        let (x, y) = (b.x >> 8, b.y >> 8);
                        assert!((0..320).contains(&x), "level {n}: left the map");
                        if y > 300 {
                            continue;
                        }
                        // Rising beside a step, the feet may be in it for a moment.
                        assert!(!map.solid(x, y - SNAP - 1), "level {n}: inside the rock at {x},{y}");
                        for dy in [2, TALL] {
                            if y >= dy {
                                reached[((y - dy) >> 4) as usize * COLUMNS + (x >> 4) as usize] = true;
                            }
                        }
                        if seen.insert((x / 2, y / 2, b.vy / 256, b.standing), ()).is_none() {
                            queue.push_back(b);
                        }
                    }
                }
            }
            for i in find(b'*').chain(find(b'D')) {
                assert!(reached[i], "level {n}: tile {},{} cannot be reached", i % COLUMNS, i / COLUMNS);
            }
        }
    }
}
