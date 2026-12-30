use super::*;
use littledors_sdk::BUSY;

struct Keyboard {
    bus: u32,
    ticket: u32,
    phase: u8,
    deadline: u64,
    control: bool,
}

static mut KEYBOARD: Keyboard = Keyboard {
    bus: 0,
    ticket: 0,
    phase: 0,
    deadline: 0,
    control: false,
};

impl Keyboard {
    fn submit(&mut self, host: &Host<'_>, data: &[u8]) -> Result<(), i32> {
        let mut ticket = [0; 4];
        host.io(io::I2C_SLOW_SUBMIT, self.bus, data, &mut ticket)?;
        self.ticket = u32::from_le_bytes(ticket);
        Ok(())
    }

    fn step(&mut self, host: &Host<'_>, raw: bool) -> Result<i32, i32> {
        let mut event = [0; 2];
        match self.phase {
            0 => self.submit(host, &[0x1f, 0, 0x09])?,
            1 => {
                host.io(io::BUS_POLL, self.bus, &self.ticket.to_le_bytes(), &mut [])?;
                self.deadline = host.now()?.saturating_add(16_000);
            }
            2 => {
                if host.now()? < self.deadline {
                    return Ok(if raw { 1 << 24 } else { 0 });
                }
                self.submit(host, &[0x1f, 2])?;
            }
            3 => {
                host.io(
                    io::BUS_POLL,
                    self.bus,
                    &self.ticket.to_le_bytes(),
                    &mut event,
                )?;
            }
            _ => return Err(INVALID),
        }
        self.phase = (self.phase + 1) % 4;
        let legacy = self.key(event);
        if !raw {
            return Ok(i32::from(legacy));
        }
        if self.phase != 0 {
            return Ok(1 << 24);
        }
        let [state, key] = event;
        let modifiers = u8::from(self.control);
        let cancel = (i32::from(legacy == 3) << 25) | (1 << 26);
        Ok(i32::from_le_bytes([key, state, modifiers, 1]) | cancel)
    }

    fn key(&mut self, [state, key]: [u8; 2]) -> u8 {
        // Both Ctrl encodings occur in the reference firmware generations.
        if matches!(key, 0x7e | 0xa5) && (state != 1 || key == 0xa5) {
            if matches!(state, 1 | 2 | 3) {
                self.control = state != 3;
            }
            return 0;
        }
        if state != 1 {
            return 0;
        }
        match key {
            10 | 13 => 13,
            8 | 127 => 8,
            0xb1 => 27,
            b'a'..=b'z' if self.control => key - b'a' + 1,
            b'A'..=b'Z' if self.control => key - b'A' + 1,
            b' '..=b'~' => key,
            _ => 0,
        }
    }
}

pub fn entry(host: &Host<'_>, op: u32, arg: u32) -> Result<i32, i32> {
    // Only the service registry invokes this module.
    let state = unsafe { &mut *core::ptr::addr_of_mut!(KEYBOARD) };
    match op {
        INIT => state.bus = host.acquire(b"KEYBOARD")?,
        STOP | DEINIT => {
            state.phase = 0;
            state.control = false;
            host.release(&mut state.bus)?;
        }
        IPC if arg <= 1 && state.bus != 0 => {
            return match state.step(host, arg == 1) {
                Ok(key) => Ok(key),
                Err(BUSY) => Ok(if arg == 1 { 1 << 24 } else { 0 }),
                Err(error) => {
                    state.phase = 0;
                    state.control = false;
                    Err(error)
                }
            };
        }
        _ => {}
    }
    Ok(0)
}
