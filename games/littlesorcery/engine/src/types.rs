//! Core fixed-point types, constants, and input state for LittleSorcery.
//!
//! Pure `#![no_std]`, deterministic across HOST (x86_64) and PicoCalc RP2350 (ARMv6-M).

/// Fixed simulation tick rate (60 Hz). Rendering runs at 30 FPS (2 ticks/frame).
pub const TICK_HZ: u64 = 60;

/// Physical display resolution (PicoCalc 320x320 RGB565 native panel).
pub const SCREEN_W: usize = 320;
pub const SCREEN_H: usize = 320;
/// Active game viewport width in pixels.
pub const VIEW_W: usize = SCREEN_W;
/// Active game viewport height in pixels (native 320x320 full-screen, zero scaling).
pub const VIEW_H: usize = SCREEN_H;
/// Top HUD bar height in pixels (24 px: crisp 16px Unifont + HP/MP/Relic strip + gold trim).
pub const HUD_H: usize = 24;
/// Gameplay playfield vertical start & height in pixels (296 px = 18.5 tiles tall).
pub const PLAY_Y: usize = HUD_H;
pub const PLAY_H: usize = VIEW_H - HUD_H;

/// Tile dimensions in pixels.
pub const TILE_SIZE: i32 = 16;
/// Sub-pixel fixed-point scale (16 sub-pixels = 1 pixel).
pub const SUB: i32 = 16;
/// Sub-pixels per tile (16 * 16 = 256).
pub const TILE_SUB: i32 = TILE_SIZE * SUB;

/// Maximum room width / height in tiles (up to 640x384 px vertical Metroidvania chambers).
pub const MAX_ROOM_W: usize = 40;
pub const MAX_ROOM_H: usize = 24;
pub const MAX_ROOM_TILES: usize = MAX_ROOM_W * MAX_ROOM_H;

/// Maximum capacities for zero-allocation fixed-size simulation arrays.
pub const MAX_ROOMS: usize = 24;
pub const MAX_AREAS: usize = 8;
pub const MAX_FLAGS: usize = 128;
pub const MAX_ACTIVE_ENEMIES: usize = 12;
pub const MAX_ACTIVE_NPCS: usize = 6;
pub const MAX_ACTIVE_PICKUPS: usize = 16;
pub const MAX_ACTIVE_PROJECTILES: usize = 16;
pub const MAX_ACTIVE_PARTICLES: usize = 32;
pub const MAX_INVENTORY_SLOTS: usize = 16;
pub const MAX_OPEN_GATES: usize = 64;
pub const MAX_COLLECTED_PICKUPS: usize = 64;
pub const MAX_SCENARIO_BYTES: usize = 65_536;

/// Button bitmask shared between HOST, ARM model, and PicoCalc XAP.
pub const BTN_LEFT: u16 = 1 << 0;
pub const BTN_RIGHT: u16 = 1 << 1;
pub const BTN_UP: u16 = 1 << 2;
pub const BTN_DOWN: u16 = 1 << 3;
pub const BTN_JUMP: u16 = 1 << 4;
pub const BTN_ATTACK: u16 = 1 << 5;
pub const BTN_MAGIC: u16 = 1 << 6;
pub const BTN_DASH: u16 = 1 << 7;
pub const BTN_ITEM: u16 = 1 << 8;
pub const BTN_PAUSE: u16 = 1 << 9;
pub const BTN_CANCEL: u16 = 1 << 10;

/// Ability bitmask flags.
pub const ABILITY_SWORD: u8 = 1 << 0;
pub const ABILITY_FLAME: u8 = 1 << 1;
pub const ABILITY_FEATHER: u8 = 1 << 2;
pub const ABILITY_BOOTS: u8 = 1 << 3;

/// Damage element / source tag for enemy weakness and gate interactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DamageKind {
    Physical = 0,
    Fire = 1,
    Arcane = 2,
    Hazard = 3,
}

/// Facing direction on the horizontal axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i8)]
pub enum Facing {
    Left = -1,
    Right = 1,
}

impl Facing {
    pub const fn sign(self) -> i32 {
        self as i32
    }
}

/// Frame input snapshot with held state and rising-edge presses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputState {
    pub held: u16,
    pub pressed: u16,
}

impl InputState {
    pub const fn new(held: u16, prev_held: u16) -> Self {
        Self {
            held,
            pressed: held & !prev_held,
        }
    }

    pub const fn is_held(self, mask: u16) -> bool {
        self.held & mask != 0
    }

    pub const fn is_pressed(self, mask: u16) -> bool {
        self.pressed & mask != 0
    }
}

/// Axis-aligned bounding box in sub-pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RectSub {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl RectSub {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

/// Top-level screen / UI mode of the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenMode {
    Title,
    ScenarioSelect,
    LanguageSelect,
    Options,
    Credits,
    Playing,
    Dialogue,
    Inventory,
    Automap,
    AbilityBanner,
    GameOver,
    ScenarioClear,
}

/// Deterministic xorshift32 PRNG for visual particles and minor AI jitter.
#[derive(Clone, Copy, Debug)]
pub struct Rng {
    state: u32,
}

impl Rng {
    pub const fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0xA341_316C } else { seed },
        }
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    pub fn range_i32(&mut self, min: i32, max_inclusive: i32) -> i32 {
        if max_inclusive <= min {
            return min;
        }
        let span = (max_inclusive - min + 1) as u32;
        min + (self.next_u32() % span) as i32
    }
}

const CRC32_NIBBLE_LUT: [u32; 16] = [
    0x0000_0000, 0x1DB7_1064, 0x3B6E_20C8, 0x26D9_30AC,
    0x76DC_4190, 0x6B6B_51F4, 0x4DB2_6158, 0x5005_713C,
    0xEDB8_8320, 0xF00F_9344, 0xD6D6_A3E8, 0xCB61_B38C,
    0x9B64_C2B0, 0x86D3_D2D4, 0xA00A_E278, 0xBDBDF21C,
];

#[inline]
fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        crc = (crc >> 4) ^ CRC32_NIBBLE_LUT[(crc & 0x0F) as usize];
        crc = (crc >> 4) ^ CRC32_NIBBLE_LUT[(crc & 0x0F) as usize];
    }
    crc
}

/// Compute IEEE 802.3 CRC32 using a compact 16-entry nibble LUT (64 B `.rodata`, ~5x faster on Thumb-1).
pub fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFFu32, bytes)
}

/// Compute IEEE 802.3 CRC32 treating `bytes[zero_off..zero_off + 4]` as zero (zero branch per byte).
pub fn crc32_zero_u32(bytes: &[u8], zero_off: usize) -> u32 {
    let crc = crc32_update(0xFFFF_FFFFu32, &bytes[..zero_off]);
    let crc = crc32_update(crc, &[0u8; 4]);
    let crc = crc32_update(crc, &bytes[zero_off + 4..]);
    !crc
}
