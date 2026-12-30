//! Read-only system VFS access for the development XLINK service.

use core::cell::RefCell;
use critical_section::Mutex;
use embassy_time::Instant;
use littledors_sdk::{BUSY, IO};
use littledors_xlink::{
    REPLY_MAX,
    vfs::{Backend, Handles},
    wire::Session,
};

const CORRUPT: u8 = 8;

struct WireState {
    session: Session,
    handles: Handles,
}

static STATE: Mutex<RefCell<Option<WireState>>> = Mutex::new(RefCell::new(None));

pub fn begin() {
    critical_section::with(|cs| {
        *STATE.borrow_ref_mut(cs) = Some(WireState {
            session: Session::new(Instant::now().as_micros() as u16),
            handles: Handles::new(),
        });
    });
}

pub fn end() {
    critical_section::with(|cs| {
        *STATE.borrow_ref_mut(cs) = None;
    });
}

pub fn invalidate() {
    critical_section::with(|cs| {
        if let Some(state) = STATE.borrow_ref_mut(cs).as_mut() {
            state.session.clear();
            state.handles = Handles::new();
        }
    });
}

pub fn dispatch(request: &[u8], output: &mut [u8; REPLY_MAX]) -> i32 {
    let Some(mut state) = critical_section::with(|cs| STATE.borrow_ref_mut(cs).take()) else {
        return BUSY;
    };
    // VFS runs with interrupts enabled. The active XSV entry is synchronous
    // and the lease cannot be released until this call returns.
    let result = crate::storage::with(|vfs| {
        Ok(state.session.handle(
            request,
            output,
            &mut Backend {
                vfs,
                handles: &mut state.handles,
            },
        ))
    });
    critical_section::with(|cs| {
        *STATE.borrow_ref_mut(cs) = Some(state);
    });
    match result {
        Ok(count) => count as i32,
        Err(_) if request.len() >= 8 => {
            output[..8].copy_from_slice(&request[..8]);
            output[8] = CORRUPT;
            9
        }
        Err(_) if !request.is_empty() => 0,
        Err(_) => IO,
    }
}
