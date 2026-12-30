//! Versioned binary save data (`LSV1`) with scenario ID binding and CRC32 check.

use crate::format::Scenario;
use crate::rpg::RpgState;
use crate::types::{MAX_INVENTORY_SLOTS, crc32};

pub const SAVE_MAGIC: [u8; 4] = *b"LSV1";
pub const SAVE_VERSION: u16 = 1;
pub const SAVE_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveError {
    BadLength,
    BadMagic,
    UnsupportedVersion,
    ScenarioMismatch,
    BadCrc,
    InvalidRoom,
}

fn wr_u16(dst: &mut [u8], off: usize, v: u16) {
    dst[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn wr_u32(dst: &mut [u8], off: usize, v: u32) {
    dst[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn wr_u64(dst: &mut [u8], off: usize, v: u64) {
    dst[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn rd_u16(src: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([src[off], src[off + 1]])
}
fn rd_u32(src: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}
fn rd_u64(src: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        src[off],
        src[off + 1],
        src[off + 2],
        src[off + 3],
        src[off + 4],
        src[off + 5],
        src[off + 6],
        src[off + 7],
    ])
}

/// Encode current RPG progress into a fixed 128-byte CRC-protected buffer.
pub fn encode_save(scenario: &Scenario<'_>, rpg: &RpgState) -> [u8; SAVE_BYTES] {
    let mut out = [0u8; SAVE_BYTES];
    out[0..4].copy_from_slice(&SAVE_MAGIC);
    wr_u16(&mut out, 4, SAVE_VERSION);
    out[6] = rpg.checkpoint_room;
    out[7] = rpg.abilities;
    out[8..24].copy_from_slice(&scenario.header.scenario_id);
    wr_u16(&mut out, 24, rpg.checkpoint_x);
    wr_u16(&mut out, 26, rpg.checkpoint_y);
    wr_u16(&mut out, 28, rpg.hp);
    wr_u16(&mut out, 30, rpg.max_hp);
    wr_u16(&mut out, 32, rpg.mp);
    wr_u16(&mut out, 34, rpg.max_mp);
    out[36] = rpg.base_atk;
    out[37] = rpg.base_def;
    out[38] = rpg.bonus_atk;
    out[39] = rpg.bonus_def;
    out[40] = rpg.equipped_weapon;
    out[41] = rpg.equipped_armor;
    out[42] = u8::from(rpg.scenario_cleared);
    out[43] = 0;
    wr_u16(&mut out, 44, rpg.enemies_defeated);
    wr_u32(&mut out, 46, rpg.play_ticks);
    wr_u32(&mut out, 50, rpg.visited_rooms);
    wr_u64(&mut out, 54, rpg.collected_pickups);
    wr_u64(&mut out, 62, rpg.open_gates);
    out[70..86].copy_from_slice(&rpg.flags);
    for i in 0..MAX_INVENTORY_SLOTS {
        out[86 + i * 2] = rpg.inventory[i].item_id;
        out[87 + i * 2] = rpg.inventory[i].count;
    }
    // 86 + 32 = 118; 118..122 persisted 4-byte ASCII language code (0 = default "en"); 122..124 reserved; 124..128 CRC32
    out[118..122].copy_from_slice(&rpg.lang_code);
    let checksum = crc32(&out[..124]);
    wr_u32(&mut out, 124, checksum);
    out
}

/// Validate and decode a 128-byte save buffer against the active scenario.
pub fn decode_save(scenario: &Scenario<'_>, bytes: &[u8]) -> Result<RpgState, SaveError> {
    if bytes.len() != SAVE_BYTES {
        return Err(SaveError::BadLength);
    }
    if bytes[0..4] != SAVE_MAGIC {
        return Err(SaveError::BadMagic);
    }
    if rd_u16(bytes, 4) != SAVE_VERSION {
        return Err(SaveError::UnsupportedVersion);
    }
    let stored = rd_u32(bytes, 124);
    if crc32(&bytes[..124]) != stored {
        return Err(SaveError::BadCrc);
    }
    if bytes[8..24] != scenario.header.scenario_id {
        return Err(SaveError::ScenarioMismatch);
    }
    let room_id = bytes[6];
    let Some(room) = scenario.room(room_id) else {
        return Err(SaveError::InvalidRoom);
    };
    let cx = rd_u16(bytes, 24);
    let cy = rd_u16(bytes, 26);
    if usize::from(cx) >= usize::from(room.width) * 16
        || usize::from(cy) >= usize::from(room.height) * 16
    {
        return Err(SaveError::InvalidRoom);
    }

    let mut rpg = RpgState::new();
    rpg.checkpoint_room = room_id;
    rpg.abilities = bytes[7];
    rpg.checkpoint_x = cx;
    rpg.checkpoint_y = cy;
    rpg.max_hp = rd_u16(bytes, 30).clamp(1, 250);
    rpg.hp = rd_u16(bytes, 28).clamp(1, rpg.max_hp);
    rpg.max_mp = rd_u16(bytes, 34).clamp(0, 150);
    rpg.mp = rd_u16(bytes, 32).min(rpg.max_mp);
    rpg.base_atk = bytes[36].max(1);
    rpg.base_def = bytes[37];
    rpg.bonus_atk = bytes[38];
    rpg.bonus_def = bytes[39];
    rpg.equipped_weapon = bytes[40];
    rpg.equipped_armor = bytes[41];
    rpg.scenario_cleared = bytes[42] != 0;
    rpg.enemies_defeated = rd_u16(bytes, 44);
    rpg.play_ticks = rd_u32(bytes, 46);
    rpg.visited_rooms = rd_u32(bytes, 50) | (1u32 << room_id.min(31));
    rpg.collected_pickups = rd_u64(bytes, 54);
    rpg.open_gates = rd_u64(bytes, 62);
    rpg.flags.copy_from_slice(&bytes[70..86]);
    for i in 0..MAX_INVENTORY_SLOTS {
        let item_id = bytes[86 + i * 2];
        let count = bytes[87 + i * 2];
        if count > 0 && scenario.item(item_id).is_some() {
            rpg.inventory[i].item_id = item_id;
            rpg.inventory[i].count = count.min(9);
        }
    }
    if bytes[118].is_ascii_lowercase() && bytes[119].is_ascii_lowercase() {
        rpg.lang_code.copy_from_slice(&bytes[118..122]);
    } else {
        rpg.lang_code = *b"en\0\0";
    }
    Ok(rpg)
}
