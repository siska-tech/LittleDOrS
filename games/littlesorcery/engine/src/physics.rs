//! Room tilemap state and AABB tile collision resolution.

use crate::format::{RoomHeader, Scenario, TileKind};
use crate::types::{MAX_ROOM_H, MAX_ROOM_TILES, MAX_ROOM_W, RectSub, TILE_SUB};

/// Active mutable copy of the current room's tilemap (allows breaking cracked walls,
/// burning brambles, and unlocking doors cleanly without mutating immutable `.LSC` data).
pub struct RoomMap {
    pub room_id: u8,
    pub area_id: u8,
    pub width: usize,
    pub height: usize,
    pub tiles: [u8; MAX_ROOM_TILES],
    pub kinds: [TileKind; MAX_ROOM_TILES],
}

impl RoomMap {
    pub const fn new() -> Self {
        Self {
            room_id: 0,
            area_id: 0,
            width: 20,
            height: 10,
            tiles: [0; MAX_ROOM_TILES],
            kinds: [TileKind::Empty; MAX_ROOM_TILES],
        }
    }

    pub fn load(&mut self, scenario: &Scenario<'_>, room_id: u8, open_gates: u64) -> Option<RoomHeader> {
        let header = scenario.room(room_id)?;
        let (tiles, kinds) = scenario.room_data(room_id)?;
        let w = usize::from(header.width).min(MAX_ROOM_W);
        let h = usize::from(header.height).min(MAX_ROOM_H);
        let count = w * h;
        self.room_id = room_id;
        self.area_id = header.area_id;
        self.width = w;
        self.height = h;
        self.tiles[..count].copy_from_slice(&tiles[..count]);
        for i in 0..count {
            let mut k = TileKind::from_u8(kinds[i]).unwrap_or(TileKind::Empty);
            // If this room's persistent gate bit is already open, clear locked doors/brambles
            if matches!(k, TileKind::LockedDoor) && (open_gates & (1u64 << (room_id as u32 & 63))) != 0 {
                k = TileKind::Empty;
                self.tiles[i] = 0;
            }
            self.kinds[i] = k;
        }
        Some(header)
    }

    #[inline]
    pub fn in_bounds(&self, tx: i32, ty: i32) -> bool {
        tx >= 0 && ty >= 0 && (tx as usize) < self.width && (ty as usize) < self.height
    }

    #[inline]
    pub fn tile_at(&self, tx: i32, ty: i32) -> u8 {
        if !self.in_bounds(tx, ty) {
            return 0;
        }
        self.tiles[ty as usize * self.width + tx as usize]
    }

    #[inline]
    pub fn kind_at(&self, tx: i32, ty: i32) -> TileKind {
        if !self.in_bounds(tx, ty) {
            // Treat top/bottom out-of-bounds cleanly; side exits handled by transition checks
            return TileKind::Empty;
        }
        self.kinds[ty as usize * self.width + tx as usize]
    }

    pub fn clear_tile(&mut self, tx: i32, ty: i32) {
        if self.in_bounds(tx, ty) {
            let idx = ty as usize * self.width + tx as usize;
            self.tiles[idx] = 0;
            self.kinds[idx] = TileKind::Empty;
        }
    }

    /// Open all LockedDoor tiles in the current room.
    pub fn open_all_locked_doors(&mut self) {
        let count = self.width * self.height;
        for i in 0..count {
            if self.kinds[i] == TileKind::LockedDoor {
                self.kinds[i] = TileKind::Empty;
                self.tiles[i] = 0;
            }
        }
    }

    pub fn width_sub(&self) -> i32 {
        self.width as i32 * TILE_SUB
    }

    pub fn height_sub(&self) -> i32 {
        self.height as i32 * TILE_SUB
    }

    /// Check if an AABB overlaps any tile of a given kind.
    pub fn overlaps_kind(&self, rect: RectSub, target: TileKind) -> bool {
        let min_tx = (rect.x / TILE_SUB).max(0);
        let max_tx = ((rect.right() - 1) / TILE_SUB).min(self.width as i32 - 1);
        let min_ty = (rect.y / TILE_SUB).max(0);
        let max_ty = ((rect.bottom() - 1) / TILE_SUB).min(self.height as i32 - 1);
        for ty in min_ty..=max_ty {
            for tx in min_tx..=max_tx {
                if self.kind_at(tx, ty) == target {
                    return true;
                }
            }
        }
        false
    }

    /// Break destructible tiles (`CrackedWall` or `BrambleGate`) overlapping `rect`.
    /// Returns number of tiles destroyed and center of last destroyed tile (sub-px).
    pub fn break_tiles(&mut self, rect: RectSub, is_fire: bool) -> (u8, i32, i32) {
        let min_tx = (rect.x / TILE_SUB).max(0);
        let max_tx = ((rect.right() - 1) / TILE_SUB).min(self.width as i32 - 1);
        let min_ty = (rect.y / TILE_SUB).max(0);
        let max_ty = ((rect.bottom() - 1) / TILE_SUB).min(self.height as i32 - 1);
        let mut broken = 0u8;
        let mut lx = 0;
        let mut ly = 0;
        for ty in min_ty..=max_ty {
            for tx in min_tx..=max_tx {
                let kind = self.kind_at(tx, ty);
                let can_break = kind == TileKind::CrackedWall
                    || (is_fire && kind == TileKind::BrambleGate);
                if can_break {
                    self.clear_tile(tx, ty);
                    broken = broken.saturating_add(1);
                    lx = tx * TILE_SUB + TILE_SUB / 2;
                    ly = ty * TILE_SUB + TILE_SUB / 2;
                }
            }
        }
        (broken, lx, ly)
    }

    /// Resolve horizontal then vertical movement for an AABB against the tilemap.
    /// Returns `(on_ground, hit_wall, hit_ceiling)`.
    pub fn move_and_collide(
        &self,
        rect: &mut RectSub,
        vx: &mut i32,
        vy: &mut i32,
        drop_through: bool,
    ) -> (bool, bool, bool) {
        let mut on_ground = false;
        let mut hit_wall = false;
        let mut hit_ceiling = false;

        // Horizontal sweep
        rect.x += *vx;
        if *vx > 0 {
            let max_tx = (rect.right() - 1).div_euclid(TILE_SUB);
            let min_ty = rect.y.div_euclid(TILE_SUB);
            let max_ty = (rect.bottom() - 1).div_euclid(TILE_SUB);
            for ty in min_ty..=max_ty {
                if self.kind_at(max_tx, ty).is_solid() {
                    rect.x = max_tx * TILE_SUB - rect.w;
                    *vx = 0;
                    hit_wall = true;
                    break;
                }
            }
        } else if *vx < 0 {
            let min_tx = rect.x.div_euclid(TILE_SUB);
            let min_ty = rect.y.div_euclid(TILE_SUB);
            let max_ty = (rect.bottom() - 1).div_euclid(TILE_SUB);
            for ty in min_ty..=max_ty {
                if self.kind_at(min_tx, ty).is_solid() {
                    rect.x = (min_tx + 1) * TILE_SUB;
                    *vx = 0;
                    hit_wall = true;
                    break;
                }
            }
        }

        // Vertical sweep
        let prev_bottom = rect.bottom();
        rect.y += *vy;
        if *vy >= 0 {
            let max_ty = (rect.bottom() - 1).div_euclid(TILE_SUB);
            let min_tx = rect.x.div_euclid(TILE_SUB);
            let max_tx = (rect.right() - 1).div_euclid(TILE_SUB);
            for tx in min_tx..=max_tx {
                let kind = self.kind_at(tx, max_ty);
                let solid_floor = kind.is_solid()
                    || (kind == TileKind::OneWay
                        && !drop_through
                        && prev_bottom <= max_ty * TILE_SUB + 32);
                if solid_floor {
                    rect.y = max_ty * TILE_SUB - rect.h;
                    *vy = 0;
                    on_ground = true;
                    break;
                }
            }
        } else if *vy < 0 {
            let min_ty = rect.y.div_euclid(TILE_SUB);
            let min_tx = rect.x.div_euclid(TILE_SUB);
            let max_tx = (rect.right() - 1).div_euclid(TILE_SUB);
            for tx in min_tx..=max_tx {
                if self.kind_at(tx, min_ty).is_solid() {
                    rect.y = (min_ty + 1) * TILE_SUB;
                    *vy = 0;
                    hit_ceiling = true;
                    break;
                }
            }
        }

        (on_ground, hit_wall, hit_ceiling)
    }
}
