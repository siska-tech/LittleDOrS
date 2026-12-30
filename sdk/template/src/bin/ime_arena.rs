#![no_std]
#![no_main]

use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, LOG, STEP, STOP, ime, input,
    memory_inventory as mem, text,
};

struct Probe {
    focus: Option<input::Focus>,
    session: ime::Session,
    stage: u8,
    engine: usize,
    start: Option<mem::Summary>,
    seq: u32,
}

const ENGINES: [u32; 4] = [ime::JP_SERVICE, ime::VI_SERVICE, ime::JP_SERVICE, 0];
static mut PROBE: Probe = Probe {
    focus: None,
    session: ime::Session {
        focus: 0,
        generation: 0,
        id: 0,
    },
    stage: 0,
    engine: 0,
    start: None,
    seq: 0,
};
static mut ARENA_TRACE: [u32; 5] = [0; 5];

fn trace(index: usize, value: u32) {
    unsafe {
        core::ptr::addr_of_mut!(ARENA_TRACE)
            .cast::<u32>()
            .add(index)
            .write_volatile(value)
    };
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

type Call<'a> = dyn Fn(u32, &[u8], &mut [u8]) -> i32 + 'a;

fn exchange(call: &Call<'_>, op: u32, request: &[u8], reply: &mut [u8]) -> Result<i32, i32> {
    let count = call(ime::FOREGROUND + op, request, reply);
    if count < 0 { Err(count) } else { Ok(count) }
}

fn summary(call: &Call<'_>) -> Result<mem::Summary, i32> {
    let mut reply = [0; mem::SUMMARY_BYTES];
    if call(mem::SUMMARY, &[1, 0, 4, mem::FAST], &mut reply) != reply.len() as i32 {
        return Err(INVALID);
    }
    mem::Summary::decode(&reply).ok_or(INVALID)
}

impl Probe {
    fn step(&mut self, call: &Call<'_>) -> Result<i32, i32> {
        let focus = self.focus.as_ref().ok_or(INVALID)?.generation();
        let id = ENGINES[self.engine];
        let mut selector = [0; 8];
        selector[..4].copy_from_slice(&focus.to_le_bytes());
        let mut binding = [0; 16];
        ime::binding(self.session, &mut binding)?;
        let mut response = [0; 64];
        match self.stage {
            0 => {
                if self.start.is_none() {
                    let start = summary(call)?;
                    if !matches!(start.profile, mem::GENERAL | mem::LARGE_APP) {
                        return Err(INVALID);
                    }
                    trace(2, start.largest);
                    self.start = Some(start);
                }
                selector[4..].copy_from_slice(&id.to_le_bytes());
                exchange(call, ime::SELECT, &selector, &mut [])?;
            }
            1 => {
                if exchange(call, ime::STATUS, &selector[..4], &mut response)? != 16 {
                    return Err(INVALID);
                }
                if response[12] == 1 {
                    return Ok(CONTINUE);
                }
                if word(&response, 0) != id || (id != 0 && response[12] != 2) {
                    return Err(INVALID);
                }
                let start = self.start.ok_or(INVALID)?;
                let current = summary(call)?;
                if id == 0 {
                    trace(4, current.largest);
                    if current != start {
                        return Err(INVALID);
                    }
                    trace(0, 0x1A7E0001);
                    self.stage = 6;
                    return Ok(CONTINUE);
                }
                trace(3, current.largest);
                if start.free.checked_sub(current.free) != Some(16384)
                    || current.live.checked_sub(start.live) != Some(16384)
                    || current.isolated != start.isolated
                {
                    return Err(INVALID);
                }
                let generation = word(&response, 8);
                if generation <= self.session.generation {
                    return Err(INVALID);
                }
                if self.session.id != 0
                    && call(ime::FOREGROUND + ime::POLL, &binding[..12], &mut response) != INVALID
                {
                    return Err(INVALID);
                }
                self.session = ime::Session {
                    focus,
                    generation,
                    id: 0,
                };
            }
            2 => {
                selector[4..].copy_from_slice(&self.session.generation.to_le_bytes());
                if exchange(call, ime::OPEN, &selector, &mut response)? != 4 {
                    return Err(INVALID);
                }
                self.session.id = word(&response, 0);
            }
            3 => {
                let action = ime::action(self.session, ime::Action::Insert, 'a', false);
                exchange(call, ime::SUBMIT, &action, &mut [])?;
            }
            4 => {
                let count = exchange(call, ime::POLL, &binding[..12], &mut response)?;
                if count <= 1 {
                    return Ok(CONTINUE);
                }
                let fragment =
                    text::Fragment::decode(&response[..count as usize]).map_err(|_| INVALID)?;
                let expected = if id == ime::JP_SERVICE { "あ" } else { "a" };
                if fragment.kind != text::Kind::Preedit || fragment.payload != expected {
                    return Err(INVALID);
                }
                self.seq = fragment.sequence;
            }
            5 => {
                binding[12..].copy_from_slice(&self.seq.to_le_bytes());
                exchange(call, ime::ACK, &binding, &mut [])?;
                self.engine += 1;
                self.stage = 0;
                return Ok(CONTINUE);
            }
            6..=20 => {}
            21 => {
                return Ok(call(
                    LOG,
                    b"IMEARENA OK: JP VI JP Direct; 16384 bytes recovered\n",
                    &mut [],
                ));
            }
            _ => return Err(INVALID),
        }
        self.stage += 1;
        Ok(CONTINUE)
    }
}

/// # Safety
/// The native loader supplies the API table and serializes the entry calls.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let probe = unsafe { &mut *core::ptr::addr_of_mut!(PROBE) };
    let keys = unsafe { input::Client::new(api, owner) };
    match op {
        INIT => match keys.acquire() {
            Ok(focus) => {
                probe.focus = Some(focus);
                trace(0, 0x1A7E0000);
                0
            }
            Err(error) => {
                probe.stage = u8::MAX;
                trace(0, (error as u32) ^ 0x1A7E0000);
                0
            }
        },
        STEP => {
            if probe.stage == u8::MAX {
                return CONTINUE;
            }
            trace(
                0,
                if probe.stage < 6 {
                    0x1A7E0000
                } else {
                    0x1A7E0001
                },
            );
            trace(1, (probe.engine as u32) << 8 | u32::from(probe.stage));
            let call = |op, input: &[u8], output: &mut [u8]| unsafe {
                (api.dispatch)(
                    owner,
                    op,
                    input.as_ptr(),
                    input.len() as u32,
                    output.as_mut_ptr(),
                    output.len() as u32,
                )
            };
            match probe.step(&call) {
                Ok(result) => result,
                Err(BUSY) => CONTINUE,
                Err(error) => {
                    trace(0, (error as u32) ^ 0x1A7E0000);
                    probe.stage = u8::MAX;
                    CONTINUE
                }
            }
        }
        STOP | DEINIT => probe.focus.take().map_or(0, |focus| {
            keys.release(focus).map_or_else(|error| error, |_| 0)
        }),
        _ => INVALID,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
