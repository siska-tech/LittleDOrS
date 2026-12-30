//! Formation timelines and terrain profiles share a scrolling clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EnemyKind {
    Fighter,
    Skimmer,
    Boat,
    Destroyer,
    Rock,
    Turret,
    Gate,
}
#[derive(Clone, Copy)]
pub struct Wave {
    pub at: u16,
    pub kind: EnemyKind,
    pub lane: i16,
    pub count: u8,
    pub gap: i16,
}
const fn wave(at: u16, kind: EnemyKind, lane: i16, count: u8, gap: i16) -> Wave {
    Wave {
        at,
        kind,
        lane,
        count,
        gap,
    }
}
use EnemyKind::*;
const OCEAN: &[Wave] = &[
    wave(75, Fighter, 36, 4, 12),
    wave(218, Skimmer, 106, 3, -18),
    wave(355, Boat, 0, 2, 0),
    wave(482, Fighter, 49, 5, 14),
    wave(570, Skimmer, 112, 3, -12),
    wave(710, Destroyer, 0, 1, 0),
    wave(825, Fighter, 112, 4, -11),
    wave(921, Boat, 0, 2, 0),
    wave(1070, Skimmer, 40, 5, 15),
    wave(1170, Destroyer, 0, 1, 0),
];
const CAVERN: &[Wave] = &[
    wave(72, Fighter, 75, 4, 8),
    wave(187, Rock, 29, 3, 9),
    wave(300, Turret, 126, 2, 0),
    wave(432, Skimmer, 96, 3, -14),
    wave(530, Rock, 25, 4, 6),
    wave(670, Gate, 68, 2, 25),
    wave(770, Turret, 47, 2, 0),
    wave(925, Skimmer, 95, 5, 6),
    wave(1040, Rock, 29, 2, 9),
    wave(1160, Turret, 115, 3, -19),
];
const CITADEL: &[Wave] = &[
    wave(62, Fighter, 86, 5, 10),
    wave(191, Turret, 102, 3, -17),
    wave(305, Gate, 59, 3, 30),
    wave(420, Skimmer, 115, 4, -12),
    wave(552, Destroyer, 93, 2, -32),
    wave(660, Gate, 89, 2, -33),
    wave(762, Turret, 68, 3, 20),
    wave(872, Fighter, 96, 6, -9),
    wave(1045, Gate, 103, 3, -21),
    wave(1150, Destroyer, 100, 2, -28),
];
pub struct Stage {
    pub name: &'static str,
    pub theatre: &'static str,
    pub boss: &'static str,
    pub sector_frames: u16,
    pub sectors: u8,
    pub waves: &'static [Wave],
}
pub const STAGES: [Stage; 3] = [
    Stage {
        name: "OCEAN FRONT",
        theatre: "BREAK THE MARITIME BLOCKADE",
        boss: "TIDEBREAKER",
        sector_frames: 1300,
        sectors: 5,
        waves: OCEAN,
    },
    Stage {
        name: "INFERNO CAVERN",
        theatre: "CROSS THE GEOTHERMAL WORKS",
        boss: "BASALT AUGER",
        sector_frames: 1350,
        sectors: 5,
        waves: CAVERN,
    },
    Stage {
        name: "IRON CITADEL",
        theatre: "DISABLE THE MOBILE FORTRESS",
        boss: "HEART OF IRON",
        sector_frames: 1400,
        sectors: 5,
        waves: CITADEL,
    },
];

pub fn triangle(t: i32, period: i32) -> i16 {
    let t = t.rem_euclid(period);
    (t.min(period - t) * 256 / period - 64) as i16
}

/// World position is measured in pixels. Surface phase is measured in ticks.
/// Foreground geometry is queried by both the simulation and renderer.
pub fn terrain(stage: u8, world_x: i32, tick: u32) -> (i16, i16) {
    let x = world_x;
    let t = tick as i32;
    match stage {
        0 => (
            0,
            151 + triangle(x + t * 2, 88) / 16 + triangle(x - t, 43) / 24,
        ),
        1 => {
            let center = 88 + triangle(x, 467) / 3 + triangle(x - 51, 157) / 5;
            let squeeze = (44 - (x.rem_euclid(661) - 300).abs()).clamp(0, 22) as i16;
            let gap = 55 + triangle(x, 320) / 8 - squeeze;
            (
                center - gap + triangle(x, 27) / 19,
                center + gap + triangle(x + 12, 41) / 20,
            )
        }
        _ => {
            let bulkhead = (x + 80).rem_euclid(464);
            let mouth = (82 - (bulkhead - 89).abs()).clamp(0, 27) as i16;
            let motion = triangle(t * 2, 160) / 9;
            let top = 18 + mouth + if mouth > 0 { motion } else { 0 };
            let bottom = 155 - mouth + if mouth > 0 { motion } else { 0 };
            (top, bottom)
        }
    }
}

/// The tactical arena widens as its guardian enters.
pub fn arena(stage: u8, x: i16, tick: u32) -> (i16, i16) {
    match stage {
        0 => terrain(stage, i32::from(x), tick),
        1 => (14, 157),
        _ => (20, 155),
    }
}
