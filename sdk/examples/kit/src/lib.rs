// SPDX-License-Identifier: Apache-2.0
//! A small helper for LittleDOrS sample applications.
//!
//! The Core calls an application again and again (`STEP`). Every call must be
//! short: ask for one thing, return, and look at the answer in a later call.
//! This crate does that bookkeeping and offers a plain frame loop:
//!
//! * [`App::update`] runs [`TICKS`] times a second,
//! * [`App::draw`] paints a 320 x 320 [`Canvas`]; only the rows that changed
//!   are sent to the display,
//! * [`Os`] has the keys, the sound and the files.
//!
//! It uses the public ABI only (`littledors-sdk`) and is meant to be read,
//! copied and changed.
#![no_std]

pub mod canvas;
pub mod files;
pub mod keys;
pub mod sound;

pub use canvas::{Canvas, H, W};
pub use files::{Files, Save};
pub use keys::Keys;
pub use sound::{Sound, Wave};

pub use littledors_sdk::Api;
use littledors_sdk::{BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, UNSUPPORTED};
use littledors_sdk::{display as d, io};

/// Updates in one second.
pub const TICKS: u32 = 30;
const TICK_US: u64 = 1_000_000 / TICKS as u64;

pub enum Flow {
    Continue,
    Exit,
}

pub trait App {
    /// Once, before the first update.
    fn start(&mut self, _os: &mut Os<'_>) {}
    /// Game rules and input, [`TICKS`] times a second.
    fn update(&mut self, os: &mut Os<'_>) -> Flow;
    /// Paint the whole picture. Called at most once after an update.
    fn draw(&mut self, canvas: &mut Canvas);
}

/// What an application may use in `start` and `update`.
pub struct Os<'a> {
    pub keys: &'a mut Keys,
    pub sound: &'a mut Sound,
    pub files: &'a mut Files,
    /// Microseconds since the device started. There is no calendar clock.
    pub now_us: u64,
    pub(crate) host: Host<'a>,
}

impl Os<'_> {
    /// A line for the console, shown when the application has ended.
    pub fn log(&self, text: &str) {
        let _ = self.host.call(LOG, text.as_bytes(), &mut []);
    }
    /// Read a file of `/sd/data` (or its unfinished replacement, see
    /// [`Files`]). Returns its length.
    pub fn load(&self, name: &str, into: &mut [u8]) -> Result<usize, i32> {
        files::load(&self.host, name, into)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Host<'a> {
    pub api: &'a Api,
    pub owner: u32,
}

impl Host<'_> {
    /// Every service of the Core is reached through this one function.
    pub fn call(&self, op: u32, request: &[u8], reply: &mut [u8]) -> Result<usize, i32> {
        let status = unsafe {
            (self.api.dispatch)(self.owner, op, request.as_ptr(), request.len() as u32, reply.as_mut_ptr(), reply.len() as u32)
        };
        if status < 0 { Err(status) } else { Ok(status as usize) }
    }
    fn now(&self) -> Result<u64, i32> {
        let mut bytes = [0; 8];
        self.call(io::MONOTONIC, &io::VERSION, &mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }
    fn display(&self, packet: &[u8]) -> Result<[u8; d::RESPONSE], i32> {
        let mut answer = [0; d::RESPONSE];
        self.call(d::DISPATCH, packet, &mut answer)?;
        Ok(answer)
    }
}

const EMPTY: d::Rect = d::Rect { x: 0, y: 0, width: 0, height: 0 };

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    /// Look for the next changed row and send it.
    Row,
    RowSent,
    Shown,
}

/// All state of the loop. It is zero at the start, so it costs no room in
/// the application file.
pub struct Kit {
    canvas: Canvas,
    /// One checksum for each row the display shows now.
    shown: [u32; H],
    packet: [u8; d::HEADER + d::MAX_TRANSFER],
    keys: Keys,
    sound: Sound,
    files: Files,
    display: u32,
    ticket: u32,
    phase: Phase,
    row: usize,
    first: usize,
    last: usize,
    next_tick: u64,
    ready: bool,
    exit: bool,
}

impl Kit {
    pub const fn new() -> Self {
        Self {
            canvas: Canvas::new(),
            shown: [0; H],
            packet: [0; d::HEADER + d::MAX_TRANSFER],
            keys: Keys::new(),
            sound: Sound::new(),
            files: Files::new(),
            display: 0,
            ticket: 0,
            phase: Phase::Idle,
            row: 0,
            first: 0,
            last: 0,
            next_tick: 0,
            ready: false,
            exit: false,
        }
    }

    fn open<A: App>(&mut self, app: &mut A, host: Host<'_>) -> Result<(), i32> {
        self.keys.open(&host)?;
        let caps = host.display(&d::header(d::QUERY, 0, 0, 0, EMPTY, 0))?;
        let field = |at: usize| usize::from(u16::from_le_bytes([caps[at], caps[at + 1]]));
        if caps[3] != d::Format::Rgb565 as u8 || field(8) != W || field(10) < H || field(16) < d::MAX_TRANSFER {
            return Err(UNSUPPORTED);
        }
        let answer = host.display(&d::header(d::ACQUIRE, 0, 0, 0, EMPTY, 0))?;
        self.display = word(&answer, 8);
        // No sound is not an error: the application runs silently.
        self.sound.open(&host);
        self.canvas.default_colors();
        let now_us = host.now()?;
        self.next_tick = now_us;
        app.start(&mut Os { keys: &mut self.keys, sound: &mut self.sound, files: &mut self.files, now_us, host });
        self.ready = true;
        Ok(())
    }

    /// Give everything back. Safe to call more than once.
    fn close(&mut self, host: Host<'_>) {
        self.ready = false;
        self.files.close(&host);
        self.sound.close(&host);
        if self.display != 0 {
            let _ = host.display(&d::header(d::STOP, 0, self.display, 0, EMPTY, 0));
            self.display = 0;
        }
        self.keys.close(&host);
    }

    fn step<A: App>(&mut self, app: &mut A, host: Host<'_>) -> Result<i32, i32> {
        if !self.ready {
            return Err(INVALID);
        }
        self.keys.poll(&host)?;
        self.sound.fill(&host);
        let now_us = host.now()?;
        self.files.step(&host, now_us);
        let mut ran = 0;
        while !self.exit && now_us >= self.next_tick {
            let mut os = Os { keys: &mut self.keys, sound: &mut self.sound, files: &mut self.files, now_us, host };
            if let Flow::Exit = app.update(&mut os) {
                self.exit = true;
            }
            self.keys.next_tick();
            self.next_tick += TICK_US;
            ran += 1;
            if ran == 4 {
                // Too slow to catch up: go on from here.
                self.next_tick = now_us + TICK_US;
            }
        }
        self.pump(app, &host, ran != 0)?;
        // A file that is being written is finished first.
        if self.exit && self.phase == Phase::Idle && !self.files.busy() {
            return Ok(0);
        }
        Ok(CONTINUE)
    }

    /// One display request at most in each call.
    fn pump<A: App>(&mut self, app: &mut A, host: &Host<'_>, updated: bool) -> Result<(), i32> {
        match self.phase {
            Phase::Idle => {
                if !updated || self.exit {
                    return Ok(());
                }
                app.draw(&mut self.canvas);
                (self.row, self.first, self.last) = (0, H, 0);
                self.phase = Phase::Row;
            }
            Phase::Row => {
                while self.row < H {
                    let sum = self.canvas.row_sum(self.row);
                    if sum != self.shown[self.row] {
                        self.shown[self.row] = sum;
                        break;
                    }
                    self.row += 1;
                }
                if self.row == H {
                    if self.first > self.last {
                        self.phase = Phase::Idle;
                        return Ok(());
                    }
                    let rect = d::Rect { x: 0, y: self.first as u16, width: W as u16, height: (self.last - self.first + 1) as u16 };
                    let answer = host.display(&d::header(d::PRESENT, 0, self.display, 0, rect, 0))?;
                    self.ticket = word(&answer, 4);
                    self.phase = Phase::Shown;
                    return Ok(());
                }
                let rect = d::Rect { x: 0, y: self.row as u16, width: W as u16, height: 1 };
                self.packet[..d::HEADER].copy_from_slice(&d::header(
                    d::TRANSFER,
                    d::Format::Rgb565 as u8,
                    self.display,
                    0,
                    rect,
                    2 * W as u32,
                ));
                self.canvas.row_pixels(self.row, &mut self.packet[d::HEADER..]);
                self.ticket = word(&host.display(&self.packet)?, 4);
                self.first = self.first.min(self.row);
                self.last = self.row;
                self.row += 1;
                self.phase = Phase::RowSent;
            }
            Phase::RowSent => {
                if self.done(host, d::Kind::Transfer)? {
                    self.phase = Phase::Row;
                }
            }
            Phase::Shown => {
                if self.done(host, d::Kind::Present)? {
                    self.phase = Phase::Idle;
                }
            }
        }
        Ok(())
    }

    fn done(&self, host: &Host<'_>, kind: d::Kind) -> Result<bool, i32> {
        match host.display(&d::header(d::POLL, kind as u8, self.display, self.ticket, EMPTY, 0))?[3] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(IO),
        }
    }
}

impl Default for Kit {
    fn default() -> Self {
        Self::new()
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The entry point behind [`app!`].
///
/// # Safety
/// `api` is the table that the Core passes to the module entry, and the Core
/// makes one call at a time.
pub unsafe fn entry<A: App>(kit: &mut Kit, app: &mut A, api: *const Api, owner: u32, op: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let host = Host { api, owner };
    let result = match op {
        INIT => kit.open(app, host).map(|()| 0),
        STEP => kit.step(app, host),
        STOP | DEINIT => {
            kit.close(host);
            Ok(0)
        }
        _ => Ok(0),
    };
    match result {
        Ok(status) => status,
        Err(BUSY) if op == STEP => CONTINUE,
        Err(error) => {
            kit.close(host);
            error
        }
    }
}

/// Makes an application file (XAP) of an [`App`]. Use it once, in a crate
/// with `#![no_std]` and `#![no_main]`:
///
/// ```ignore
/// littledors_kit::app!(MyGame, MyGame::new());
/// ```
/// The second part must be a constant expression.
#[macro_export]
macro_rules! app {
    ($app:ty, $new:expr) => {
        static mut KIT: $crate::Kit = $crate::Kit::new();
        static mut APP: $app = $new;

        /// # Safety
        /// Called by the Core only, one call at a time.
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text.module_entry")]
        pub unsafe extern "C" fn module_entry(api: *const $crate::Api, owner: u32, op: u32, _argument: u32) -> i32 {
            unsafe { $crate::entry(&mut *core::ptr::addr_of_mut!(KIT), &mut *core::ptr::addr_of_mut!(APP), api, owner, op) }
        }

        #[panic_handler]
        fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
            loop {
                core::hint::spin_loop();
            }
        }
    };
}
