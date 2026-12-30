#![no_std]
#![no_main]

use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, display as w,
    font::{
        Face,
        render::{self, Cell, Display, Ink, Packet},
    },
    input::{self, Action, Event, Focus, Keymap, Layout},
    io,
};

const ASCII: &[u8; 1024] = include_bytes!("picocalc/font8x8.bin");
const VIEW: w::Rect = w::Rect {
    x: 16,
    y: 56,
    width: 136,
    height: 16,
};
static mut INPUT_TRACE: [u32; 8] = [0; 8];

struct Fixture {
    focus: Option<Focus>,
    map: Keymap,
    stage: u8,
    source: u8,
    source_generation: u32,
    first_generation: u32,
    release: bool,
    shifted: bool,
    resets: u32,
    hold_until: u32,
    checked_action: bool,
    translated: bool,
    disconnected: bool,
    caps: Option<w::Caps>,
    handle: Option<w::Handle>,
    ticket: Option<w::Fence>,
    column: usize,
    line: [u8; 17],
    packet: Packet,
}

static mut FIXTURE: Fixture = Fixture {
    focus: None,
    map: Keymap::new(Layout::Jis, 0),
    stage: 0,
    source: 0,
    source_generation: 0,
    first_generation: 0,
    release: false,
    shifted: false,
    resets: 0,
    hold_until: 0,
    checked_action: false,
    translated: false,
    disconnected: false,
    caps: None,
    handle: None,
    ticket: None,
    column: 0,
    line: *b"F00000000 M00 K00",
    packet: [0; w::WORKER_BYTES],
};

fn publish(stage: u32, position: usize, value: u32) {
    let target = core::ptr::addr_of_mut!(INPUT_TRACE).cast::<u32>();
    unsafe {
        if position != 0 {
            target.add(position).write_volatile(value);
        }
        target.write_volatile(stage);
    }
}

fn call(api: &Api, ctx: u32, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
    unsafe {
        (api.dispatch)(
            ctx,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    }
}

fn hex(out: &mut [u8], value: u32) {
    for (i, byte) in out.iter_mut().rev().enumerate() {
        *byte = b"0123456789ABCDEF"[((value >> (4 * i)) & 15) as usize];
    }
}

impl Fixture {
    fn read(&mut self, api: &Api, ctx: u32, now: u32) -> Result<Option<Event>, i32> {
        let client = unsafe { input::Client::new(api, ctx) };
        let event = client.poll(self.focus.as_ref().ok_or(INVALID)?)?;
        if let Some(event) = event {
            match self.map.event(event, u64::from(now)) {
                Some(Action::Reset) => self.resets += 1,
                Some(Action::Character('"'))
                    if self.source == input::KHD1 && event.flags & input::REPEAT != 0 =>
                {
                    self.checked_action = true
                }
                Some(Action::Chord {
                    code: 0x70,
                    modifiers: 1,
                }) if self.source == input::PICOCALC => self.checked_action = true,
                Some(Action::Character('p'))
                    if self.source == input::PICOCALC && event.flags & input::TRANSLATED != 0 =>
                {
                    if self.map.tick(u64::from(now) + 500).is_some() {
                        return Err(IO);
                    }
                    self.translated = true;
                    publish(1, 1, u32::from(self.source) | 0x100);
                }
                _ => {}
            }
        }
        Ok(event)
    }

    fn step(&mut self, api: &Api, ctx: u32) -> Result<i32, i32> {
        let mut bytes = [0; 8];
        if call(api, ctx, io::MONOTONIC, &io::VERSION, &mut bytes) != 0 {
            return Err(IO);
        }
        let now = (u64::from_le_bytes(bytes) / 1000) as u32;
        match self.stage {
            0 => {
                if let Some(event) = self.read(api, ctx, now)? {
                    if event.kind == input::CONNECT {
                        self.source_generation = event.source_generation;
                    }
                    if matches!(event.kind, input::MODIFIERS | input::KEY) && event.modifiers != 0 {
                        self.shifted = true;
                    }
                    if event.kind == input::KEY && event.flags & input::DOWN == 0 {
                        self.release = true;
                    }
                    if (self.translated || self.shifted && self.release && self.checked_action)
                        && self.source_generation != 0
                    {
                        self.hold_until = now + 150;
                        self.stage = 1;
                        publish(2, 3, self.source_generation);
                    }
                }
            }
            1 if now < self.hold_until => {}
            1 => {
                self.read(api, ctx, now)?;
                if self.resets >= 2 {
                    let old = self.focus.take().ok_or(INVALID)?;
                    let old_generation = old.generation();
                    let client = unsafe { input::Client::new(api, ctx) };
                    client.release(old)?;
                    let new = client.acquire()?;
                    let mut guard = [0x55; 16];
                    if new.generation() <= old_generation
                        || call(
                            api,
                            ctx,
                            input::POLL,
                            &old_generation.to_le_bytes(),
                            &mut guard,
                        ) != INVALID
                        || guard != [0x55; 16]
                    {
                        return Err(IO);
                    }
                    self.map = Keymap::new(Layout::Jis, new.generation());
                    self.focus = Some(new);
                    self.stage = 2;
                    publish(3, 4, old_generation);
                }
            }
            2 | 3 => {
                if let Some(event) = self.read(api, ctx, now)? {
                    if event.kind == input::DISCONNECT && self.stage == 3 {
                        self.disconnected = true;
                    }
                    if event.kind == input::KEY && event.flags & input::DOWN != 0 {
                        if event.source_generation <= self.source_generation
                            || event.source != self.source
                        {
                            return Err(IO);
                        }
                        if self.stage == 2 && self.source == input::KHD1 {
                            self.source_generation = event.source_generation;
                            self.stage = 3;
                            publish(6, 0, 0);
                            return Ok(CONTINUE);
                        }
                        if self.stage == 3 && !self.disconnected {
                            return Err(IO);
                        }
                        self.first_generation = event.focus_generation;
                        hex(&mut self.line[1..9], event.focus_generation);
                        hex(&mut self.line[11..13], u32::from(event.modifiers));
                        hex(&mut self.line[15..17], u32::from(event.code));
                        self.stage = 4;
                        publish(
                            if self.source == input::KHD1 { 6 } else { 3 },
                            5,
                            event.source_generation,
                        );
                    }
                }
            }
            _ => return self.draw(api, ctx),
        }
        Ok(CONTINUE)
    }

    fn draw(&mut self, api: &Api, ctx: u32) -> Result<i32, i32> {
        let display = unsafe { Display::new(api, ctx) };
        if let Some(ticket) = self.ticket {
            match display.poll(ticket)? {
                Some(w::Outcome::Complete) => self.ticket = None,
                Some(_) => return Err(IO),
                None => return Ok(CONTINUE),
            }
        }
        if self.handle.is_none() {
            self.caps = Some(display.query()?);
            self.handle = Some(display.acquire()?);
        }
        let handle = self.handle.ok_or(INVALID)?;
        let caps = self.caps.ok_or(INVALID)?;
        if let Some(&byte) = self.line.get(self.column) {
            let ink = if caps.format == w::Format::Index4 {
                Ink {
                    foreground: 0,
                    background: 7,
                }
            } else {
                Ink {
                    foreground: 0xffff,
                    background: 0,
                }
            };
            let cell = Cell {
                rect: w::Rect {
                    x: VIEW.x + self.column as u16 * 8,
                    y: VIEW.y,
                    width: 8,
                    height: 16,
                },
                scalar: Some(char::from(byte)),
                voicing: None,
            };
            let count = render::raster(
                &mut self.packet,
                caps,
                handle.generation,
                cell,
                VIEW,
                Face::DEFAULT,
                None,
                Some(ASCII),
                ink,
            )?;
            self.ticket = Some(display.transfer(handle, &self.packet[..count])?);
            self.column += 1;
        } else if self.column == self.line.len() {
            self.ticket = Some(display.present(handle, VIEW)?);
            self.column += 1;
        } else {
            display.stop(handle)?;
            publish(3, 6, self.first_generation);
            publish(4, 7, self.resets);
            call(api, ctx, LOG, b"INPUT-DONE\r\n", &mut []);
            // Focus remains acquired so the next run exercises forced recovery.
            return Ok(0);
        }
        Ok(CONTINUE)
    }
}

/// # Safety
/// The foreground loader validates the table and serializes all module calls.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, ctx: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|table| table.compatible(0)) else {
        return INVALID;
    };
    let app = unsafe { &mut *core::ptr::addr_of_mut!(FIXTURE) };
    let result = match op {
        INIT => (|| {
            let client = unsafe { input::Client::new(api, ctx) };
            let caps = client.discover()?;
            app.source = caps[3].trailing_zeros() as u8 + 1;
            let focus = client.acquire()?;
            if !matches!(client.acquire(), Err(BUSY)) {
                return Err(IO);
            }
            let mut shared = [0x55; 16];
            shared[..4].copy_from_slice(&focus.generation().to_le_bytes());
            let original = shared;
            let ptr = shared.as_mut_ptr();
            let rc = unsafe { (api.dispatch)(ctx, input::POLL, ptr, 4, ptr, 16) };
            if rc != INVALID || shared != original {
                return Err(IO);
            }
            app.map = Keymap::new(Layout::Jis, focus.generation());
            publish(1, 1, u32::from(app.source));
            publish(1, 2, focus.generation());
            app.focus = Some(focus);
            if cfg!(feature = "input-init-fail") {
                call(api, ctx, LOG, b"INPUT-INIT-FAIL\r\n", &mut []);
                return Err(IO);
            }
            Ok(0)
        })(),
        STEP => app.step(api, ctx),
        STOP | DEINIT => {
            let client = unsafe { input::Client::new(api, ctx) };
            // Reacquisition during teardown must be rejected.
            if matches!(client.acquire(), Err(INVALID)) {
                Ok(0)
            } else {
                Err(IO)
            }
        }
        _ => Err(INVALID),
    };
    match result {
        Ok(status) => status,
        Err(BUSY) => CONTINUE,
        Err(status) => {
            if !cfg!(feature = "input-init-fail") {
                publish(255, 7, status as u32);
            }
            status
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
