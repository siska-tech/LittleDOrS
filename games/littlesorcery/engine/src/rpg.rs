//! Lightweight RPG stats, equipment, abilities, inventory, flags, and checkpoints (LS-7).

use crate::format::{ItemKind, Scenario};
use crate::types::{MAX_FLAGS, MAX_INVENTORY_SLOTS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InventorySlot {
    pub item_id: u8,
    pub count: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct RpgState {
    pub hp: u16,
    pub max_hp: u16,
    pub mp: u16,
    pub max_mp: u16,
    pub base_atk: u8,
    pub base_def: u8,
    pub bonus_atk: u8,
    pub bonus_def: u8,
    pub equipped_weapon: u8,
    pub equipped_armor: u8,
    pub abilities: u8,
    pub inventory: [InventorySlot; MAX_INVENTORY_SLOTS],
    pub flags: [u8; MAX_FLAGS / 8],
    pub collected_pickups: u64,
    pub open_gates: u64,
    pub visited_rooms: u32,
    pub checkpoint_room: u8,
    pub checkpoint_x: u16,
    pub checkpoint_y: u16,
    pub enemies_defeated: u16,
    pub scenario_cleared: bool,
    pub play_ticks: u32,
    pub lang_code: [u8; 4],
}

impl RpgState {
    pub const fn new() -> Self {
        Self {
            hp: 40,
            max_hp: 40,
            mp: 20,
            max_mp: 20,
            base_atk: 6,
            base_def: 1,
            bonus_atk: 0,
            bonus_def: 0,
            equipped_weapon: 0xFF,
            equipped_armor: 0xFF,
            abilities: 0,
            inventory: [InventorySlot { item_id: 0, count: 0 }; MAX_INVENTORY_SLOTS],
            flags: [0; MAX_FLAGS / 8],
            collected_pickups: 0,
            open_gates: 0,
            visited_rooms: 0,
            checkpoint_room: 0,
            checkpoint_x: 32,
            checkpoint_y: 112,
            enemies_defeated: 0,
            scenario_cleared: false,
            play_ticks: 0,
            lang_code: *b"en\0\0",
        }
    }

    pub fn init_from_scenario(&mut self, scenario: &Scenario<'_>) {
        let prev_lang = self.lang_code;
        *self = Self::new();
        self.lang_code = prev_lang;
        let h = &scenario.header;
        self.hp = h.start_hp;
        self.max_hp = h.start_hp;
        self.mp = h.start_mp;
        self.max_mp = h.start_mp;
        self.base_atk = h.start_atk;
        self.base_def = h.start_def;
        self.abilities = h.start_abilities;
        self.checkpoint_room = h.start_room;
        self.checkpoint_x = h.start_x;
        self.checkpoint_y = h.start_y;
        self.mark_room_visited(h.start_room);
    }

    pub const fn total_atk(&self) -> u16 {
        self.base_atk as u16 + self.bonus_atk as u16
    }

    pub const fn total_def(&self) -> u16 {
        self.base_def as u16 + self.bonus_def as u16
    }

    pub fn has_flag(&self, flag: u16) -> bool {
        let idx = usize::from(flag);
        if idx >= MAX_FLAGS {
            return false;
        }
        (self.flags[idx / 8] & (1 << (idx % 8))) != 0
    }

    pub fn set_flag(&mut self, flag: u16) {
        let idx = usize::from(flag);
        if idx < MAX_FLAGS {
            self.flags[idx / 8] |= 1 << (idx % 8);
        }
    }

    pub fn clear_flag(&mut self, flag: u16) {
        let idx = usize::from(flag);
        if idx < MAX_FLAGS {
            self.flags[idx / 8] &= !(1 << (idx % 8));
        }
    }

    pub fn is_pickup_collected(&self, id: u8) -> bool {
        id < 64 && (self.collected_pickups & (1u64 << id)) != 0
    }

    pub fn mark_pickup_collected(&mut self, id: u8) {
        if id < 64 {
            self.collected_pickups |= 1u64 << id;
        }
    }

    pub fn is_gate_open(&self, id: u8) -> bool {
        id < 64 && (self.open_gates & (1u64 << id)) != 0
    }

    pub fn mark_gate_open(&mut self, id: u8) {
        if id < 64 {
            self.open_gates |= 1u64 << id;
        }
    }

    pub fn mark_room_visited(&mut self, room_id: u8) {
        if room_id < 32 {
            self.visited_rooms |= 1u32 << room_id;
        }
    }

    pub fn is_room_visited(&self, room_id: u8) -> bool {
        room_id < 32 && (self.visited_rooms & (1u32 << room_id)) != 0
    }

    pub fn heal_full(&mut self) {
        self.hp = self.max_hp;
        self.mp = self.max_mp;
    }

    pub fn grant_ability(&mut self, bit: u8) -> bool {
        let is_new = (self.abilities & bit) == 0;
        self.abilities |= bit;
        is_new
    }

    pub fn has_item(&self, item_id: u8) -> bool {
        self.inventory
            .iter()
            .any(|s| s.count > 0 && s.item_id == item_id)
    }

    pub fn item_count(&self, item_id: u8) -> u8 {
        self.inventory
            .iter()
            .find(|s| s.count > 0 && s.item_id == item_id)
            .map_or(0, |s| s.count)
    }

    /// Add item to inventory or apply instant stat vessels / auto-equip upgrades.
    pub fn give_item(&mut self, scenario: &Scenario<'_>, item_id: u8) -> bool {
        let Some(def) = scenario.item(item_id) else {
            return false;
        };
        match def.kind {
            ItemKind::VitalityVessel => {
                self.max_hp = self.max_hp.saturating_add(def.power).min(250);
                self.hp = self.max_hp;
            }
            ItemKind::AetherChalice => {
                self.max_mp = self.max_mp.saturating_add(def.power).min(150);
                self.mp = self.max_mp;
            }
            ItemKind::Weapon => {
                let p = def.power as u8;
                if p > self.bonus_atk {
                    self.bonus_atk = p;
                    self.equipped_weapon = item_id;
                }
            }
            ItemKind::Armor => {
                let p = def.power as u8;
                if p > self.bonus_def {
                    self.bonus_def = p;
                    self.equipped_armor = item_id;
                }
            }
            _ => {}
        }

        for slot in &mut self.inventory {
            if slot.count > 0 && slot.item_id == item_id {
                slot.count = slot.count.saturating_add(1).min(9);
                return true;
            }
        }
        for slot in &mut self.inventory {
            if slot.count == 0 {
                slot.item_id = item_id;
                slot.count = 1;
                return true;
            }
        }
        false
    }

    /// Use a consumable item from inventory (or quick-use first HP potion).
    pub fn use_item(&mut self, scenario: &Scenario<'_>, slot_idx: usize) -> bool {
        let Some(slot) = self.inventory.get_mut(slot_idx) else {
            return false;
        };
        if slot.count == 0 {
            return false;
        }
        let Some(def) = scenario.item(slot.item_id) else {
            return false;
        };
        match def.kind {
            ItemKind::ConsumableHp => {
                if self.hp >= self.max_hp {
                    return false;
                }
                self.hp = self.hp.saturating_add(def.power).min(self.max_hp);
                slot.count -= 1;
                true
            }
            ItemKind::ConsumableMp => {
                if self.mp >= self.max_mp {
                    return false;
                }
                self.mp = self.mp.saturating_add(def.power).min(self.max_mp);
                slot.count -= 1;
                true
            }
            ItemKind::Weapon => {
                self.equipped_weapon = def.id;
                self.bonus_atk = def.power as u8;
                true
            }
            ItemKind::Armor => {
                self.equipped_armor = def.id;
                self.bonus_def = def.power as u8;
                true
            }
            _ => false,
        }
    }

    /// Quick-use first HP potion in inventory (for Q / I shortcut).
    pub fn quick_use_potion(&mut self, scenario: &Scenario<'_>) -> bool {
        for i in 0..MAX_INVENTORY_SLOTS {
            let slot = self.inventory[i];
            if slot.count > 0 {
                if let Some(def) = scenario.item(slot.item_id) {
                    if def.kind == ItemKind::ConsumableHp && self.hp < self.max_hp {
                        return self.use_item(scenario, i);
                    }
                }
            }
        }
        false
    }

    pub fn hp_potion_count(&self, scenario: &Scenario<'_>) -> u8 {
        let mut total = 0u8;
        for slot in &self.inventory {
            if slot.count > 0 {
                if let Some(def) = scenario.item(slot.item_id) {
                    if def.kind == ItemKind::ConsumableHp {
                        total = total.saturating_add(slot.count);
                    }
                }
            }
        }
        total
    }
}
