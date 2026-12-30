//! Metroidvania reachability and softlock verifier (LS-3, LS-10).
//!
//! Performs fixed-point progression search over rooms, abilities, flags,
//! levers, bramble gates, boss rewards, and return-to-start connectivity
//! to guarantee a scenario cannot softlock the player.

use littlesorcery_engine::format::{
    EventAction, NONE_U8, NONE_U16, Scenario, SpawnKind, TileKind,
};
use std::collections::BTreeSet;

#[derive(Debug)]
pub struct ReachabilityReport {
    pub reachable_rooms: BTreeSet<u8>,
    pub unreachable_rooms: Vec<u8>,
    pub trapped_rooms: Vec<u8>,
    pub obtained_abilities: u8,
    pub obtained_flags: BTreeSet<u16>,
    pub clear_reachable: bool,
}

pub fn analyze_reachability(scenario: &Scenario<'_>) -> ReachabilityReport {
    let mut visited: BTreeSet<u8> = BTreeSet::new();
    let mut abilities: u8 = scenario.header.start_abilities;
    let mut flags: BTreeSet<u16> = BTreeSet::new();
    let mut gates: BTreeSet<u8> = BTreeSet::new();
    visited.insert(scenario.header.start_room);

    // Fixed-point progression closure
    loop {
        let prev_v = visited.len();
        let prev_a = abilities;
        let prev_f = flags.len();
        let prev_g = gates.len();

        // Collect abilities, levers, bosses, NPC/event flags inside currently reachable rooms
        for i in 0..scenario.spawn_count() {
            let Some(sp) = scenario.spawn(i) else {
                continue;
            };
            if !visited.contains(&sp.room_id) {
                continue;
            }
            if sp.req_flag != NONE_U16 && !flags.contains(&sp.req_flag) {
                continue;
            }
            match sp.kind {
                SpawnKind::AbilityShrine => {
                    abilities |= sp.subtype;
                    collect_event_effects(scenario, sp.param0, &mut abilities, &mut flags, &mut gates);
                }
                SpawnKind::Lever => {
                    gates.insert(sp.id);
                    collect_event_effects(scenario, sp.param0, &mut abilities, &mut flags, &mut gates);
                }
                SpawnKind::Chest | SpawnKind::EventTrigger => {
                    collect_event_effects(scenario, sp.param0, &mut abilities, &mut flags, &mut gates);
                }
                SpawnKind::Npc => {
                    collect_dialogue_events(scenario, sp.param0, &mut abilities, &mut flags, &mut gates);
                }
                SpawnKind::Boss => {
                    if let Some(bdef) = scenario.boss_for_room(sp.room_id) {
                        if bdef.defeat_flag != NONE_U16 {
                            flags.insert(bdef.defeat_flag);
                        }
                        abilities |= bdef.reward_ability;
                        collect_event_effects(
                            scenario,
                            bdef.reward_event,
                            &mut abilities,
                            &mut flags,
                            &mut gates,
                        );
                    }
                }
                _ => {}
            }
        }

        // If player has Flame Bolt (bit 1), any BrambleGate tile in a reachable room can be burned -> opens room's gate bit
        if (abilities & littlesorcery_engine::types::ABILITY_FLAME) != 0 {
            let rooms_now: Vec<u8> = visited.iter().copied().collect();
            for rid in rooms_now {
                if let Some((_, kinds)) = scenario.room_data(rid) {
                    if kinds.iter().any(|&k| k == TileKind::BrambleGate as u8) {
                        gates.insert(rid);
                    }
                }
            }
        }

        // Traverse transitions whose requirements are now satisfied
        for i in 0..scenario.transition_count() {
            let Some(tr) = scenario.transition(i) else {
                continue;
            };
            if !visited.contains(&tr.from_room) {
                continue;
            }
            let ab_ok = (abilities & tr.req_ability) == tr.req_ability;
            let fl_ok = tr.req_flag == NONE_U16 || flags.contains(&tr.req_flag);
            let gt_ok = tr.gate_id == NONE_U8 || gates.contains(&tr.gate_id);
            if ab_ok && fl_ok && gt_ok {
                visited.insert(tr.to_room);
            }
        }

        if visited.len() == prev_v
            && abilities == prev_a
            && flags.len() == prev_f
            && gates.len() == prev_g
        {
            break;
        }
    }

    let mut unreachable_rooms = Vec::new();
    for r in 0..scenario.room_count() {
        let rid = r as u8;
        if !visited.contains(&rid) {
            unreachable_rooms.push(rid);
        }
    }

    // Reverse reachability check: can every reachable room return to start_room once all reachable abilities/gates are unlocked?
    let mut can_return: BTreeSet<u8> = BTreeSet::new();
    can_return.insert(scenario.header.start_room);
    loop {
        let before = can_return.len();
        for i in 0..scenario.transition_count() {
            let Some(tr) = scenario.transition(i) else {
                continue;
            };
            if !can_return.contains(&tr.to_room) {
                continue;
            }
            let ab_ok = (abilities & tr.req_ability) == tr.req_ability;
            let fl_ok = tr.req_flag == NONE_U16 || flags.contains(&tr.req_flag);
            let gt_ok = tr.gate_id == NONE_U8 || gates.contains(&tr.gate_id);
            if ab_ok && fl_ok && gt_ok {
                can_return.insert(tr.from_room);
            }
        }
        if can_return.len() == before {
            break;
        }
    }

    let mut trapped_rooms = Vec::new();
    for &rid in &visited {
        if !can_return.contains(&rid) {
            trapped_rooms.push(rid);
        }
    }

    let clear_reachable = scenario.header.clear_flag == NONE_U16
        || flags.contains(&scenario.header.clear_flag);

    ReachabilityReport {
        reachable_rooms: visited,
        unreachable_rooms,
        trapped_rooms,
        obtained_abilities: abilities,
        obtained_flags: flags,
        clear_reachable,
    }
}

fn collect_dialogue_events(
    scenario: &Scenario<'_>,
    mut dlg_id: u16,
    abilities: &mut u8,
    flags: &mut BTreeSet<u16>,
    gates: &mut BTreeSet<u8>,
) {
    for _ in 0..16 {
        if dlg_id == NONE_U16 {
            break;
        }
        let Some(d) = scenario.dialogue(dlg_id) else {
            break;
        };
        collect_event_effects(scenario, d.on_finish_event, abilities, flags, gates);
        dlg_id = d.next_id;
    }
}

fn collect_event_effects(
    scenario: &Scenario<'_>,
    mut ev_id: u16,
    abilities: &mut u8,
    flags: &mut BTreeSet<u16>,
    gates: &mut BTreeSet<u8>,
) {
    for _ in 0..16 {
        if ev_id == NONE_U16 {
            break;
        }
        let Some(ev) = scenario.event(ev_id) else {
            break;
        };
        if ev.once_flag != NONE_U16 {
            flags.insert(ev.once_flag);
        }
        match ev.action {
            EventAction::SetFlag => {
                flags.insert(ev.action_param0);
            }
            EventAction::GiveAbility => {
                *abilities |= ev.action_param0 as u8;
            }
            EventAction::UnlockGate => {
                gates.insert(ev.action_param0 as u8);
            }
            EventAction::ClearScenario => {
                if scenario.header.clear_flag != NONE_U16 {
                    flags.insert(scenario.header.clear_flag);
                }
            }
            EventAction::StartDialogue => {
                collect_dialogue_events(scenario, ev.action_param0, abilities, flags, gates);
            }
            _ => {}
        }
        ev_id = ev.next_event;
    }
}
