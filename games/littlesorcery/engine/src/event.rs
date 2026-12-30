//! Declarative event execution engine with hard cycle/step guards (LS-4).

use crate::format::{EventAction, EventCond, NONE_U16, Scenario};
use crate::rpg::RpgState;

/// Side effects requested by an event chain for the main Engine to apply.
#[derive(Clone, Copy, Debug, Default)]
pub struct EventOutcome {
    pub start_dialogue: Option<u16>,
    pub granted_ability: Option<u8>,
    pub granted_item: Option<u8>,
    pub unlocked_gate: Option<u8>,
    pub warp: Option<(u8, u16, u16)>,
    pub spawn_enemy: Option<(u8, u16, u16)>,
    pub play_sfx: Option<u8>,
    pub healed: bool,
    pub cleared_scenario: bool,
}

const MAX_CHAIN_STEPS: usize = 16;

pub fn execute_event_chain(
    scenario: &Scenario<'_>,
    rpg: &mut RpgState,
    current_room: u8,
    start_event_id: u16,
) -> EventOutcome {
    let mut out = EventOutcome::default();
    let mut cur = start_event_id;

    for _ in 0..MAX_CHAIN_STEPS {
        if cur == NONE_U16 {
            break;
        }
        let Some(ev) = scenario.event(cur) else {
            break;
        };

        if ev.once_flag != NONE_U16 && rpg.has_flag(ev.once_flag) {
            cur = ev.next_event;
            continue;
        }

        let cond_ok = match ev.cond {
            EventCond::Always => true,
            EventCond::FlagSet => rpg.has_flag(ev.cond_param),
            EventCond::FlagClear => !rpg.has_flag(ev.cond_param),
            EventCond::HasAbility => (rpg.abilities & (ev.cond_param as u8)) != 0,
            EventCond::HasItem => rpg.has_item(ev.cond_param as u8),
            EventCond::InRoom => u16::from(current_room) == ev.cond_param,
        };

        if cond_ok {
            if ev.once_flag != NONE_U16 {
                rpg.set_flag(ev.once_flag);
            }
            match ev.action {
                EventAction::Nop => {}
                EventAction::SetFlag => rpg.set_flag(ev.action_param0),
                EventAction::ClearFlag => rpg.clear_flag(ev.action_param0),
                EventAction::GiveItem => {
                    let id = ev.action_param0 as u8;
                    if rpg.give_item(scenario, id) {
                        out.granted_item = Some(id);
                    }
                }
                EventAction::GiveAbility => {
                    let bit = ev.action_param0 as u8;
                    if rpg.grant_ability(bit) {
                        out.granted_ability = Some(bit);
                    }
                }
                EventAction::StartDialogue => {
                    out.start_dialogue = Some(ev.action_param0);
                }
                EventAction::HealFull => {
                    rpg.heal_full();
                    out.healed = true;
                }
                EventAction::UnlockGate => {
                    let gid = ev.action_param0 as u8;
                    rpg.mark_gate_open(gid);
                    out.unlocked_gate = Some(gid);
                }
                EventAction::WarpRoom => {
                    out.warp = Some((ev.action_param0 as u8, ev.action_param1, ev.action_param2));
                }
                EventAction::ClearScenario => {
                    if scenario.header.clear_flag != NONE_U16 {
                        rpg.set_flag(scenario.header.clear_flag);
                    }
                    rpg.scenario_cleared = true;
                    out.cleared_scenario = true;
                }
                EventAction::SpawnEnemy => {
                    out.spawn_enemy = Some((
                        ev.action_param0 as u8,
                        ev.action_param1,
                        ev.action_param2,
                    ));
                }
                EventAction::PlaySfx => {
                    out.play_sfx = Some(ev.action_param0 as u8);
                }
            }
        }

        cur = ev.next_event;
    }

    out
}
