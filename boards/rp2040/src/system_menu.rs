use crate::{
    display_abi,
    maintenance::{self, Action},
    target_shell::Console,
};
use core::cell::Cell;
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use embassy_time::{Duration, Instant};

#[derive(Clone, Copy)]
struct State {
    menu: bool,
    redraw: bool,
    alt: bool,
    action: Option<(Action, Instant)>,
}
static STATE: Mutex<CriticalSectionRawMutex, Cell<State>> = Mutex::new(Cell::new(State {
    menu: false,
    redraw: false,
    alt: false,
    action: None,
}));

pub fn open() -> bool {
    STATE.lock(|slot| slot.get().menu)
}

fn update(transition: impl FnOnce(&mut State)) {
    STATE.lock(|slot| {
        let mut state = slot.get();
        transition(&mut state);
        slot.set(state);
    });
}

fn trigger(state: &mut State) {
    if !state.menu {
        state.menu = true;
        state.redraw = true;
        state.action = None;
    }
}

#[cfg(feature = "picocalc")]
pub fn observe_pico(event: u32) -> u32 {
    use littledors_sdk::input::*;
    let [kind, code, mods, flags] = event.to_le_bytes();
    let mut keep = true;
    update(|state| {
        if matches!(kind, CONNECT | DISCONNECT | RESET) {
            state.alt = false;
        }
        if kind == KEY && flags & NATIVE != 0 {
            // PicoCalc bridge assignments documented by KotoOS v0.3.0-alpha.
            if code == 0xa1 {
                state.alt = flags & DOWN != 0;
            }
            if code == 0xd4 && mods & 1 != 0 && state.alt && flags & (DOWN | REPEAT) == DOWN {
                trigger(state);
                keep = false;
            }
        }
    });
    if keep { event } else { 0 }
}

#[cfg(feature = "kagura-display")]
pub fn observe_hid(usage: u8, modifiers: u8, flags: u8) -> bool {
    use littledors_sdk::input::{DOWN, REPEAT};
    if usage == 0x4c
        && modifiers & 0x11 != 0
        && modifiers & 0x44 != 0
        && flags & (DOWN | REPEAT) == DOWN
    {
        update(trigger);
        return true;
    }
    false
}

/// Called by the physical Shell after the foreground has returned/retired.
pub fn turn(shell: &Console, key: Option<u8>) -> Option<u8> {
    if !open() {
        return key;
    }
    crate::ime_product::expire();
    let mut message = None;
    let mut confirmed = None;
    update(|state| {
        if state.redraw {
            message = Some(b"\r\nSystem menu\r\n1 Restart\r\n2 Restart in Safe Mode\r\n3 Enter USB BOOTSEL\r\nEsc Return to Shell\r\n".as_slice());
            state.redraw = false;
            return;
        }
        match key {
            Some(27) => {
                if state.action.take().is_some() {
                    state.redraw = true;
                } else {
                    state.menu = false;
                    message = Some(b"\r\nReturned to Shell\r\n");
                }
            }
            Some(13) => {
                confirmed = state
                    .action
                    .take()
                    .and_then(|(action, deadline)| (Instant::now() < deadline).then_some(action));
                if confirmed.is_none() {
                    state.redraw = true;
                }
            }
            Some(b'1'..=b'3') if state.action.is_none() => {
                let action = match key {
                    Some(b'1') => Action::Restart,
                    Some(b'2') => Action::Safe,
                    _ => Action::Bootsel,
                };
                state.action = Some((action, Instant::now() + Duration::from_secs(15)));
                message = Some(b"Enter to confirm, Esc to cancel\r\n");
            }
            _ => {}
        }
    });
    if let Some(action) = confirmed {
        if maintenance::queue(action) {
            message = Some(b"Maintenance accepted\r\n");
        } else {
            message = Some(b"Maintenance BUSY; Esc to return\r\n");
        }
    }
    if let Some(text) = message {
        display_abi::mirror(shell, text, false);
        if !open() {
            crate::picocalc_console::prompt(shell, b"");
        }
    }
    None
}
