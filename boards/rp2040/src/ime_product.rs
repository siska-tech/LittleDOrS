//! Single-engine Core 0 supervisor. Native code is entered only after STEP.
use littledors_runtime::{
    Kind, Loaded, SERVICE_BASE, SERVICE_BYTES, SERVICE_SLOTS, arena::Allocation,
};
use littledors_sdk::{
    BUSY, DEINIT, DEPENDENCY, INIT, INVALID, IO, IPC, NO_RESOURCE, NOT_FOUND, START, STOP,
    UNSUPPORTED, ime as w,
};

use crate::target_shell::Console;

const JP: u32 = w::JP_SERVICE;
const VI: u32 = w::VI_SERVICE;
const JP_PATH: &str = "/sys/imejp.xsv";
#[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
const JP_SD_PATH: &str = "/sys/imejp-sd.xsv";
#[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
const JP_SD_ARENA: usize = 26 * 1024;
const VI_PATH: &str = "/sys/imevi.xsv";
pub const DICTIONARY: &[u8] = b"/imejp.ldj";

#[derive(Clone, Copy)]
struct Engine {
    image: Loaded,
    allocation: Option<Allocation>,
    id: u32,
    slot: usize,
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    sd: bool,
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    initialized: bool,
}

impl Engine {
    fn call(self, op: u32, arg: u32) -> i32 {
        crate::native_services::call_slot(self.slot, self.image, self.id, op, arg)
    }

    fn retire(self) -> bool {
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        if self.sd {
            let stopped = (!self.initialized || self.call(STOP, 0) == 0)
                && self.call(DEINIT, 0) == 0;
            let read_closed = crate::sd_storage::ime::retire().is_ok();
            let vfs_closed =
                crate::vfs_abi::try_retire(crate::vfs_abi::Slot::Service(self.slot), self.image)
                    .is_ok();
            let quiet = stopped && read_closed && vfs_closed;
            let code = crate::capsule::retire_xip(self.image, quiet).is_ok();
            return self.allocation.is_some_and(|allocation| {
                crate::load_arena::reclaim(allocation, quiet && code).is_ok() && quiet && code
            });
        }
        let stopped = self.call(STOP, 0) == 0 && self.call(DEINIT, 0) == 0;
        let closed =
            crate::vfs_abi::try_retire(crate::vfs_abi::Slot::Service(self.slot), self.image)
                .is_ok();
        let quiet = stopped && closed;
        if let Some(allocation) = self.allocation {
            return crate::load_arena::reclaim(allocation, quiet).is_ok() && quiet;
        }
        if quiet {
            // The slot is empty in the boot table and reserved exclusively by this supervisor.
            unsafe { (self.image.base as *mut u8).write_bytes(0, self.image.bytes) };
        }
        quiet
    }
}

struct Mailbox {
    request: [u8; 20],
    response: [u8; 64],
    phase: u8,
    op: u8,
    len: u8,
    used: u8,
    status: i32,
}

const IDLE: u8 = 0;
const QUEUED: u8 = 1;
const CALLING: u8 = 2;
const DONE: u8 = 3;

struct State {
    mailbox: Mailbox,
    engine: Option<Engine>,
    generation: u32,
    session: u32,
    next_session: u32,
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    opening: bool,
    #[cfg(feature = "imjp-extended")]
    acknowledged: u32,
    focus: u32,
    select: Option<u32>,
    requested: u32,
    preference: u32,
    error: i32,
    close: bool,
    quarantine: bool,
}

static mut STATE: State = State {
    mailbox: Mailbox {
        request: [0; 20],
        response: [0; 64],
        phase: IDLE,
        op: 0,
        len: 0,
        used: 0,
        status: 0,
    },
    engine: None,
    generation: 0,
    session: 0,
    next_session: 0,
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    opening: false,
    #[cfg(feature = "imjp-extended")]
    acknowledged: 0,
    focus: 0,
    select: None,
    requested: 0,
    preference: 0,
    error: 0,
    close: false,
    quarantine: false,
};

// All readers run synchronously on Core 0. No borrow spans a native invocation
// or a storage operation. The active CallFrame independently authenticates XSVs.
#[inline(always)]
fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    unsafe { f(&mut *core::ptr::addr_of_mut!(STATE)) }
}

pub fn engine_id() -> u32 {
    state(|s| s.engine.map_or(0, |e| e.id))
}

#[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
pub fn uses_sd() -> bool {
    state(|s| !s.quarantine && s.engine.is_some_and(|e| e.sd))
}

pub fn selected() -> u32 {
    state(|s| s.preference)
}

pub fn busy() -> bool {
    state(|s| s.select.is_some() || s.close || s.mailbox.phase == QUEUED)
}

pub fn prefer(id: u32) {
    state(|s| s.preference = id);
}

pub fn available(id: u32) -> bool {
    let path = if id == JP { JP_PATH } else { VI_PATH };
    crate::storage::with(|vfs| vfs.stat(path)).is_ok()
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn write(out: &mut [u8], bytes: &[u8]) -> i32 {
    if let Some(out) = out.get_mut(..bytes.len()) {
        out.copy_from_slice(bytes);
        bytes.len() as i32
    } else {
        NO_RESOURCE
    }
}

pub fn expire() {
    state(|s| {
        s.mailbox.phase = IDLE;
        s.close = s.session != 0;
        s.select = None;
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        if s.opening {
            s.select = Some(0);
            s.opening = false;
        }
    });
}

pub fn clear() {
    retire();
    state(|s| {
        s.mailbox.phase = IDLE;
        s.select = None;
        s.error = 0;
        s.requested = s.preference;
    });
}

fn retire() -> bool {
    let binding = state(|s| {
        (s.session != 0).then(|| {
            let mut binding = [0; 12];
            binding[..4].copy_from_slice(&s.focus.to_le_bytes());
            binding[4..8].copy_from_slice(&s.generation.to_le_bytes());
            binding[8..].copy_from_slice(&s.session.to_le_bytes());
            binding
        })
    });
    let engine = state(|s| {
        s.session = 0;
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        {
            s.opening = false;
        }
        #[cfg(feature = "imjp-extended")]
        {
            s.acknowledged = 0;
        }
        s.close = false;
        s.mailbox.phase = IDLE;
        (!s.quarantine).then_some(s.engine).flatten()
    });
    if let Some(engine) = engine {
        if let Some(binding) = binding {
            let _ = invoke(engine, w::CLOSE, &binding);
        }
        let quiet = engine.retire();
        return state(|s| {
            s.mailbox.phase = IDLE;
            if quiet {
                s.engine = None
            } else {
                s.quarantine = true
            }
            quiet
        });
    }
    state(|s| !s.quarantine)
}

fn install(console: &Console, id: u32) -> Result<(), i32> {
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if id == JP
        && crate::sd_storage::ime::available()
        && crate::storage::with(|vfs| vfs.stat(JP_SD_PATH)).is_ok()
    {
        let result = install_profile(console, id, true);
        if result.is_ok() || state(|s| s.quarantine) {
            return result;
        }
    }
    install_profile(
        console, id,
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        false,
    )
}

fn install_profile(
    console: &Console,
    id: u32,
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))] sd: bool,
) -> Result<(), i32> {
    let path = match id {
        JP => JP_PATH,
        VI => VI_PATH,
        _ => return Err(NOT_FOUND),
    };
    if (0..SERVICE_SLOTS).any(|slot| {
        console
            .inventory_module(2 + slot as u8)
            .is_some_and(|(_, owner, _)| owner == id)
    }) {
        return Err(DEPENDENCY);
    }
    let slot = (0..SERVICE_SLOTS)
        .rev()
        .find(|&slot| console.service_slot_free(slot))
        .ok_or(NO_RESOURCE)?;
    let generation = state(|s| s.generation.checked_add(1)).ok_or(NO_RESOURCE)?;
    let mut allocation = None;
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    let path = if sd { JP_SD_PATH } else { path };
    let (image, slot) = crate::capsule::open(path, Kind::Service, |capsule| {
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        if sd {
            if !capsule.stage4b_service() || capsule.plan.ram > JP_SD_ARENA {
                return Err(littledors_runtime::Error::NoMemory);
            }
            let (image, extent) = capsule.arena()?;
            allocation = Some(extent);
            return Ok((image, slot));
        }
        if !capsule.is_ram_capsule() || capsule.plan.ram > SERVICE_BYTES {
            return Err(littledors_runtime::Error::NoMemory);
        }
        if capsule.plan.relocatable {
            let (image, extent) = capsule.arena()?;
            allocation = Some(extent);
            return Ok((image, slot));
        }
        let base = capsule.plan.base;
        let index = base
            .checked_sub(SERVICE_BASE)
            .ok_or(littledors_runtime::Error::Address)? as usize;
        let fixed = index / SERVICE_BYTES;
        if index % SERVICE_BYTES != 0
            || fixed >= crate::load_arena::fixed_service_limit()
            || !console.service_slot_free(fixed)
        {
            return Err(littledors_runtime::Error::NoMemory);
        }
        capsule
            .fixed(base, SERVICE_BYTES)
            .map(|image| (image, fixed))
    })
    .map_err(|error| match error {
        crate::capsule::Failure::Open(littledors_storage::VfsError::Filesystem(
            littledors_storage::Error::NotFound,
        )) => NOT_FOUND,
        crate::capsule::Failure::Module(
            littledors_runtime::Error::NoMemory | littledors_runtime::Error::Address,
        ) => NO_RESOURCE,
        _ => IO,
    })?;
    let engine = Engine {
        image,
        allocation,
        id,
        slot,
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        sd,
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        initialized: false,
    };
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if sd && crate::sd_storage::ime::open().is_err() {
        let released = crate::capsule::retire_xip(image, true).is_ok();
        if !engine.allocation.is_some_and(|allocation| {
            crate::load_arena::reclaim(allocation, released).is_ok() && released
        }) {
            state(|s| s.quarantine = true);
        }
        return Err(IO);
    }
    state(|s| s.engine = Some(engine));
    let init = engine.call(INIT, 0);
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if init == 0 {
        state(|s| {
            if let Some(engine) = &mut s.engine {
                engine.initialized = true;
            }
        });
    }
    let start = if init == 0 {
        engine.call(START, 0)
    } else {
        init
    };
    if start != 0 {
        retire();
        return Err(IO);
    }
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if sd && !crate::sd_storage::ime::linked() {
        retire();
        return Err(DEPENDENCY);
    }
    let status = invoke(engine, w::ENGINE_CAPS, &[]);
    let valid = state(|s| {
        let bytes = &s.mailbox.response[..16];
        let signature = if id == JP { w::JP_ID } else { w::VI_ID };
        status == 16
            && bytes[..4] == [1, 0, 64, 0]
            && word(bytes, 4) == signature
            && bytes[12..] == [96, 0, 0, 0]
    });
    state(|s| s.mailbox.phase = IDLE);
    if !valid {
        retire();
        return Err(DEPENDENCY);
    }
    state(|s| s.generation = generation);
    Ok(())
}

fn invoke(engine: Engine, op: u32, bytes: &[u8]) -> i32 {
    state(|s| {
        s.mailbox.request[..bytes.len()].copy_from_slice(bytes);
        s.mailbox.len = bytes.len() as u8;
    });
    service_turn(engine, op)
}

fn service_turn(engine: Engine, op: u32) -> i32 {
    state(|s| {
        s.mailbox.op = op as u8;
        s.mailbox.phase = CALLING;
        s.mailbox.used = 0;
    });
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    crate::sd_storage::ime::begin_turn();
    let result = engine.call(IPC, op);
    state(|s| {
        if result < 0 {
            s.mailbox.used = 0;
            result
        } else if result == i32::from(s.mailbox.used)
            || (op == w::POLL && result == 1 && s.mailbox.used == 0)
        {
            result
        } else {
            s.mailbox.used = 0;
            INVALID
        }
    })
}

pub fn turn(console: Option<&Console>) {
    if let Some(id) = state(|s| s.select.take()) {
        let result = if !retire() {
            Err(BUSY)
        } else if id == 0 {
            Ok(())
        } else {
            console
                .ok_or(DEPENDENCY)
                .and_then(|console| install(console, id))
        };
        state(|s| s.error = result.err().unwrap_or(0));
        return;
    }
    let engine = state(|s| (!s.quarantine).then_some(s.engine).flatten());
    let Some(engine) = engine else { return };
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if engine.sd && !crate::sd_storage::ime::current() {
        // Withdraw the old engine generation before the next foreground
        // request. Its unacknowledged output dies with the mailbox.
        let clean = retire();
        state(|s| {
            s.preference = 0;
            s.requested = 0;
            s.error = if clean { IO } else { BUSY };
        });
        return;
    }
    if let Some(binding) = state(|s| {
        s.close.then(|| {
            let mut bytes = [0; 12];
            bytes[..4].copy_from_slice(&s.focus.to_le_bytes());
            bytes[4..8].copy_from_slice(&s.generation.to_le_bytes());
            bytes[8..].copy_from_slice(&s.session.to_le_bytes());
            s.close = false;
            s.session = 0;
            #[cfg(feature = "imjp-extended")]
            {
                s.acknowledged = 0;
            }
            bytes
        })
    }) {
        if invoke(engine, w::CLOSE, &binding) != 0 {
            retire();
        }
        state(|s| s.mailbox.phase = IDLE);
    }
    let queued = state(|s| (s.mailbox.phase == QUEUED).then_some(u32::from(s.mailbox.op)));
    if let Some(op) = queued {
        let result = service_turn(engine, op);
        #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
        if engine.sd && matches!(result, IO | w::SD_TIMED_OUT) {
            let _ = retire();
            state(|s| {
                s.preference = 0;
                s.requested = 0;
                s.error = result;
            });
            return;
        }
        state(|s| {
            #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
            if op == w::OPEN && result != BUSY {
                s.opening = false;
            }
            if op == w::OPEN && result == 0 {
                s.session = s.next_session;
                #[cfg(feature = "imjp-extended")]
                {
                    s.acknowledged = 0;
                }
                s.mailbox.response[..4].copy_from_slice(&s.session.to_le_bytes());
                s.mailbox.used = 4;
                s.mailbox.status = 4;
                // Match the original selector on the retry.
                s.mailbox.len = 8;
            } else {
                if op == w::CLOSE && result == 0 {
                    s.session = 0;
                }
                #[cfg(feature = "imjp-extended")]
                if result == 0 {
                    match op {
                        w::ACK => s.acknowledged = word(&s.mailbox.request, 12),
                        w::SUBMIT | w::CANCEL | w::CLOSE | w::EXTENSION_ACTION => {
                            s.acknowledged = 0;
                        }
                        _ => {}
                    }
                }
                if op == w::OPEN {
                    s.mailbox.len = 8;
                }
                if op == w::ENGINE_CAPS {
                    s.mailbox.len = 8;
                    if result == 16 {
                        s.mailbox.response[4..8].copy_from_slice(&engine.id.to_le_bytes());
                    }
                }
                // LDJ1 parses the binding before rejecting unknown operations.
                s.mailbox.status = if cfg!(feature = "imjp-extended")
                    && op == w::EXTENSION_CAPS
                    && result == INVALID
                {
                    UNSUPPORTED
                } else {
                    result
                };
            }
            s.mailbox.phase = DONE;
        });
    }
}

#[inline(never)]
pub fn app(image: Loaded, op: u32, input: *const u8, n: u32, output: *mut u8, cap: u32) -> i32 {
    let (n, cap) = (n as usize, cap as usize);
    let length = match op {
        w::DISCOVER => 0,
        w::ENUM | w::STATUS => 4,
        w::SELECT | w::ENGINE_CAPS | w::OPEN => 8,
        w::SUBMIT => 20,
        #[cfg(feature = "imjp-extended")]
        w::EXTENSION_CAPS => 8,
        #[cfg(feature = "imjp-extended")]
        w::EXTENSION_ACTION | w::EXTENSION_RANGE => 20,
        w::ACK => 16,
        w::POLL | w::CANCEL | w::CLOSE | w::CANDIDATE_POSITION => 12,
        _ => return UNSUPPORTED,
    };
    if n != length
        || cap > 64
        || !image.allows_buffer(input.addr(), n, false)
        || !image.allows_buffer(output.addr(), cap, true)
        || (n != 0
            && cap != 0
            && input.addr() < output.addr() + cap
            && output.addr() < input.addr() + n)
    {
        return INVALID;
    }
    let request = if n == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, n) }
    };
    let reply = if cap == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, cap) }
    };
    if op == w::DISCOVER {
        return write(reply, &[1, 0, 2, 64, 96, 0, 0, 0]);
    }
    if op == w::ENUM {
        return match word(request, 0) {
            0 => write(reply, &JP.to_le_bytes()),
            1 => write(reply, &VI.to_le_bytes()),
            _ => 0,
        };
    }
    let focus = word(request, 0);
    if !crate::input_abi::owns(focus) {
        return INVALID;
    }
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    if !matches!(op, w::STATUS | w::SELECT)
        && uses_sd()
        && !crate::sd_storage::ime::current()
    {
        return IO;
    }
    state(|s| {
        if s.close {
            return BUSY;
        }
        if s.focus != focus {
            s.focus = focus;
            #[cfg(feature = "imjp-extended")]
            {
                s.acknowledged = 0;
            }
            s.mailbox.phase = IDLE;
            s.requested = s.preference;
        }
        if op == w::STATUS {
            let active = s.select.is_none() && !s.quarantine && s.engine.is_some();
            let mut status = [0; 16];
            if active {
                status[..4].copy_from_slice(&s.engine.unwrap().id.to_le_bytes());
                status[8..12].copy_from_slice(&s.generation.to_le_bytes());
            }
            status[4..8].copy_from_slice(&s.requested.to_le_bytes());
            status[12] = if s.quarantine {
                4
            } else if s.select.is_some() {
                1
            } else if active {
                2
            } else if s.error != 0 {
                3
            } else {
                0
            };
            status[13] = s.error as i8 as u8;
            return write(reply, &status);
        }
        if s.quarantine {
            return DEPENDENCY;
        }
        if s.select.is_some() {
            return BUSY;
        }
        if op == w::SELECT {
            let id = word(request, 4);
            if !matches!(id, 0 | JP | VI) {
                return NOT_FOUND;
            }
            if id != s.engine.map_or(0, |engine| engine.id) {
                s.requested = id;
                s.mailbox.phase = IDLE;
                s.select = Some(id);
            }
            return 0;
        }
        if s.engine.is_none() || word(request, 4) != s.generation {
            return INVALID;
        }
        #[cfg(feature = "imjp-extended")]
        if matches!(op, w::EXTENSION_CAPS..=w::EXTENSION_RANGE)
            && !s.engine.is_some_and(|engine| engine.id == JP)
        {
            return UNSUPPORTED;
        }
        let m = &mut s.mailbox;
        if m.phase == DONE && m.op == op as u8 && m.request[..n] == *request {
            let copied = write(reply, &m.response[..usize::from(m.used)]);
            if copied < 0 {
                return copied;
            }
            m.phase = IDLE;
            return m.status;
        }
        if n >= 12 && (s.session == 0 || word(request, 8) != s.session) {
            return INVALID;
        }
        if m.phase != IDLE {
            return BUSY;
        }
        #[cfg(feature = "imjp-extended")]
        if matches!(op, w::EXTENSION_ACTION | w::EXTENSION_RANGE) {
            let sequence = word(request, 12);
            if sequence == 0 || request[16] != 1 {
                return INVALID;
            }
            // Withhold the worker turn while an earlier display is awaiting
            // ACK. POLL can still use the empty mailbox during that interval.
            if s.acknowledged == 0 {
                return BUSY;
            }
            if sequence != s.acknowledged {
                return INVALID;
            }
        }
        m.request[..n].copy_from_slice(request);
        m.len = n as u8;
        m.op = op as u8;
        if op == w::OPEN {
            if s.session != 0 {
                return BUSY;
            }
            #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
            let continuing = s.opening;
            #[cfg(not(all(feature = "stage4b-ime", littledors_rp2350)))]
            let continuing = false;
            if !continuing {
                let Some(id) = s.next_session.checked_add(1) else {
                    return NO_RESOURCE;
                };
                s.next_session = id;
                #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
                {
                    s.opening = s.engine.is_some_and(|engine| engine.sd);
                }
            }
            let id = s.next_session;
            m.request[8..12].copy_from_slice(&id.to_le_bytes());
            m.len = 12;
        }
        m.phase = QUEUED;
        BUSY
    })
}

#[inline(never)]
pub fn worker(
    image: Loaded,
    reply: bool,
    input: *const u8,
    n: u32,
    output: *mut u8,
    cap: u32,
) -> i32 {
    let (n, cap) = (n as usize, cap as usize);
    state(|s| {
        let m = &mut s.mailbox;
        if m.phase != CALLING {
            return INVALID;
        }
        if reply {
            if cap != 0
                || n == 0
                || n > 64
                || m.used != 0
                || !image.allows_buffer(input.addr(), n, false)
            {
                return INVALID;
            }
            unsafe { m.response.as_mut_ptr().copy_from_nonoverlapping(input, n) };
            m.used = n as u8;
            return 0;
        }
        let len = if m.op == w::ENGINE_CAPS as u8
            || cfg!(feature = "imjp-extended") && m.op == w::EXTENSION_CAPS as u8
        {
            0
        } else {
            usize::from(m.len)
        };
        if n != 0 || cap < len || cap > 64 || !image.allows_buffer(output.addr(), cap, true) {
            return INVALID;
        }
        if len != 0 {
            unsafe { output.copy_from_nonoverlapping(m.request.as_ptr(), len) };
        }
        len as i32
    })
}
