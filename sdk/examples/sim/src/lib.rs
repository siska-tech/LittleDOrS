// SPDX-License-Identifier: Apache-2.0
//! A LittleDOrS device for one application, in the memory of a PC.
//!
//! The application talks to it through the same `Api` table as on the
//! device. The display and sound sessions are those of the Core
//! (`littledors-runtime`), so a wrong request gets the same error here.
//! Files live in memory. Time is made up: a step takes [`STEP_US`], a
//! display transfer [`ROW_US`]. **Speed measured here says nothing about the
//! device.**
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use littledors_kit::{App, Kit};
use littledors_runtime::{audio::Audio, display::Display};
use littledors_sdk::vfs::{self, v11};
use littledors_sdk::{Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, LOG, NOT_FOUND, STEP, STOP, UNSUPPORTED};
use littledors_sdk::{audio as au, display as d, input, io};

pub const W: usize = 320;
pub const H: usize = 320;
pub const STEP_US: u64 = 100;
pub const ROW_US: u64 = 160;
const OWNER: u32 = 7;
const RATE: u32 = 16_000;

/// PicoCalc key codes for [`Device::key`].
pub mod key {
    pub const LEFT: u16 = 0xb4;
    pub const UP: u16 = 0xb5;
    pub const DOWN: u16 = 0xb6;
    pub const RIGHT: u16 = 0xb7;
    pub const ESC: u16 = 0xb1;
    pub const SPACE: u16 = 32;
}

struct State {
    now: u64,
    display: Display,
    gram: Vec<u8>,
    visible: Vec<u8>,
    frames: u32,
    transfer_ready: u64,
    audio: Audio<'static>,
    sound: Vec<[i16; 2]>,
    focus: u32,
    events: VecDeque<(u16, bool)>,
    files: BTreeMap<String, Vec<u8>>,
    folders: Vec<String>,
    open: Vec<(u64, String, usize, bool)>,
    next: u64,
    pending: Option<(u64, u64, i32, u64)>,
    writable: bool,
    log: String,
    errors: Vec<(u32, i32)>,
}

impl State {
    /// The display works between the calls, one request at a time.
    fn turn(&mut self) {
        if self.now >= self.transfer_ready
            && let Some(work) = self.display.take_work()
        {
            let (fence, rect) = (work.fence, work.rect);
            let (x, y) = (usize::from(rect.x) * 2, usize::from(rect.y));
            let n = usize::from(rect.width) * 2;
            for row in 0..usize::from(rect.height) {
                let at = (y + row) * W * 2 + x;
                if fence.kind == d::Kind::Transfer {
                    let from = row * work.stride as usize;
                    self.gram[at..at + n].copy_from_slice(&work.bytes[from..from + n]);
                } else {
                    self.visible[at..at + n].copy_from_slice(&self.gram[at..at + n]);
                }
            }
            if fence.kind == d::Kind::Present {
                self.frames += 1;
            } else {
                self.transfer_ready = self.now + ROW_US;
            }
            let _ = self.display.complete(fence, d::Outcome::Complete);
        }
        let due = (self.now * u64::from(RATE) / 1_000_000) as usize - self.sound.len();
        let mut out = vec![[0; 2]; due];
        self.audio.pull(&mut out);
        self.sound.extend(out);
    }

    fn vfs(&mut self, op: u32, input: &[u8], out: &mut [u8]) -> i32 {
        let path = |bytes: &[u8]| std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| INVALID);
        let token = |bytes: &[u8]| bytes.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
        // Only /sd/data belongs to applications.
        let own = |p: &str| p == "/sd/data" || p.starts_with("/sd/data/");
        let result = (|| -> Result<i32, i32> {
            Ok(match op {
                vfs::OPEN => {
                    let p = path(input)?;
                    if !self.files.contains_key(&p) {
                        return Err(NOT_FOUND);
                    }
                    if self.open.iter().any(|f| f.1 == p && f.3) {
                        return Err(BUSY);
                    }
                    self.next += 1;
                    self.open.push((self.next, p, 0, false));
                    out.get_mut(..8).ok_or(INVALID)?.copy_from_slice(&self.next.to_le_bytes());
                    8
                }
                vfs::CLOSE => {
                    let at = self.open.iter().position(|f| f.0 == token(input)).ok_or(NOT_FOUND)?;
                    self.open.remove(at);
                    0
                }
                vfs::READ => {
                    let f = self.open.iter_mut().find(|f| f.0 == token(input)).ok_or(NOT_FOUND)?;
                    let data = &self.files[&f.1][f.2..];
                    let n = data.len().min(out.len()).min(512);
                    out[..n].copy_from_slice(&data[..n]);
                    f.2 += n;
                    n as i32
                }
                vfs::STAT => {
                    let p = path(input)?;
                    let (kind, size) = match self.files.get(&p) {
                        Some(data) => (vfs::FILE, data.len() as u32),
                        None if self.folders.contains(&p) => (vfs::DIRECTORY, 0),
                        None => return Err(NOT_FOUND),
                    };
                    let out = out.get_mut(..vfs::STAT_BYTES).ok_or(INVALID)?;
                    out[..2].copy_from_slice(&[kind, u8::from(!own(&p))]);
                    out[2..].copy_from_slice(&size.to_le_bytes());
                    vfs::STAT_BYTES as i32
                }
                v11::POLL => {
                    let (id, ready, result, value) = self.pending.ok_or(v11::STALE)?;
                    if id != token(input) {
                        return Err(v11::STALE);
                    }
                    if self.now < ready {
                        return Ok(CONTINUE);
                    }
                    self.pending = None;
                    if result == 8 {
                        out.get_mut(..8).ok_or(INVALID)?.copy_from_slice(&value.to_le_bytes());
                    }
                    result
                }
                v11::OPEN_EX | v11::WRITE | v11::SYNC | v11::MKDIR | v11::REMOVE | v11::RENAME => {
                    if self.pending.is_some() {
                        return Err(BUSY);
                    }
                    if !self.writable {
                        return Err(v11::READ_ONLY);
                    }
                    let mut value = 0;
                    // The result comes later, with POLL, also when it is an error.
                    let done = (|| -> Result<i32, i32> {
                        let allowed = |p: &str| if own(p) { Ok(()) } else { Err(v11::READ_ONLY) };
                        Ok(match op {
                            v11::OPEN_EX => {
                                let flags = u32::from_le_bytes(input[..4].try_into().unwrap());
                                let p = path(&input[4..])?;
                                allowed(&p)?;
                                if !self.open.is_empty() {
                                    return Err(BUSY);
                                }
                                let exists = self.files.contains_key(&p);
                                if exists && flags & v11::OPEN_EXCLUSIVE != 0 {
                                    return Err(v11::EXISTS);
                                }
                                if !exists && flags & v11::OPEN_CREATE == 0 {
                                    return Err(NOT_FOUND);
                                }
                                if !exists && !self.folders.contains(&p[..p.rfind('/').unwrap()].to_owned()) {
                                    return Err(NOT_FOUND);
                                }
                                if !exists || flags & v11::OPEN_TRUNCATE != 0 {
                                    self.files.insert(p.clone(), Vec::new());
                                }
                                self.next += 1;
                                self.open.push((self.next, p, 0, true));
                                value = self.next;
                                8
                            }
                            v11::WRITE => {
                                let f = self.open.iter_mut().find(|f| f.0 == token(input) && f.3).ok_or(INVALID)?;
                                let data = self.files.get_mut(&f.1).unwrap();
                                data.truncate(f.2);
                                data.extend_from_slice(&input[8..]);
                                f.2 = data.len();
                                input.len() as i32 - 8
                            }
                            v11::SYNC => 0,
                            v11::MKDIR => {
                                let p = path(input)?;
                                allowed(&p)?;
                                if self.folders.contains(&p) {
                                    return Err(v11::EXISTS);
                                }
                                self.folders.push(p);
                                0
                            }
                            v11::REMOVE => {
                                let p = path(input)?;
                                allowed(&p)?;
                                if self.open.iter().any(|f| f.1 == p) {
                                    return Err(BUSY);
                                }
                                self.files.remove(&p).ok_or(NOT_FOUND)?;
                                0
                            }
                            _ => {
                                let split = 2 + usize::from(u16::from_le_bytes([input[0], input[1]]));
                                let (old, new) = (path(&input[2..split])?, path(&input[split..])?);
                                allowed(&old)?;
                                allowed(&new)?;
                                // As on a card: an existing name is not replaced.
                                if self.files.contains_key(&new) {
                                    return Err(v11::EXISTS);
                                }
                                let data = self.files.remove(&old).ok_or(NOT_FOUND)?;
                                self.files.insert(new, data);
                                0
                            }
                        })
                    })();
                    self.next += 1;
                    self.pending = Some((self.next, self.now + 5000, done.unwrap_or_else(|e| e), value));
                    out.get_mut(..8).ok_or(INVALID)?.copy_from_slice(&self.next.to_le_bytes());
                    CONTINUE
                }
                _ => return Err(UNSUPPORTED),
            })
        })();
        result.unwrap_or_else(|error| error)
    }

    fn call(&mut self, op: u32, input: &[u8], out: &mut [u8]) -> i32 {
        let status = |result: Result<(), i32>| result.err().unwrap_or(0);
        match op {
            LOG => {
                self.log.push_str(&String::from_utf8_lossy(input));
                0
            }
            io::MONOTONIC if input == io::VERSION && out.len() == 8 => {
                out.copy_from_slice(&self.now.to_le_bytes());
                8
            }
            d::DISPATCH => status(self.display.dispatch(OWNER, input, out)),
            au::DISPATCH => status(self.audio.dispatch(OWNER, input, out)),
            input::ACQUIRE if out.len() == 4 => {
                if self.focus != 0 {
                    return BUSY;
                }
                self.focus = 1;
                out.copy_from_slice(&1u32.to_le_bytes());
                4
            }
            input::POLL if input == self.focus.to_le_bytes() && out.len() == 16 => {
                let Some((code, down)) = self.events.pop_front() else { return 0 };
                let mut event = [1, 0, input::KEY, input::PICOCALC, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, input::NATIVE | u8::from(down)];
                event[12..14].copy_from_slice(&code.to_le_bytes());
                out.copy_from_slice(&event);
                16
            }
            input::RELEASE if input == self.focus.to_le_bytes() => {
                self.focus = 0;
                0
            }
            vfs::DISCOVER..=v11::POLL => self.vfs(op, input, out),
            _ => UNSUPPORTED,
        }
    }
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|s| f(s.as_mut().expect("a running device")))
}

unsafe extern "C" fn dispatch(owner: u32, op: u32, input: *const u8, n: u32, output: *mut u8, m: u32) -> i32 {
    assert_eq!(owner, OWNER, "the application must pass the owner it was given");
    let input = if n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(input, n as usize) } };
    let output = if m == 0 { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(output, m as usize) } };
    with(|s| {
        let status = s.call(op, input, output);
        // "Not found", "busy" and "exists" are ordinary answers.
        if status < 0 && !matches!(status, NOT_FOUND | BUSY | v11::EXISTS) {
            s.errors.push((op, status));
        }
        status
    })
}

static API: Api = Api { table_bytes: core::mem::size_of::<Api>() as u16, major: littledors_sdk::ABI_MAJOR, minor: littledors_sdk::ABI_MINOR, dispatch };

/// The files that stay on the card between two runs.
#[derive(Clone, Default)]
pub struct Card {
    pub files: BTreeMap<String, Vec<u8>>,
    /// A card that is missing or locked: nothing can be written.
    pub read_only: bool,
}

/// One application that runs. Only one at a time in each thread.
pub struct Device<A: App> {
    pub app: Box<A>,
    kit: Box<Kit>,
    /// What the last call returned: `CONTINUE` while it runs, 0 at the end.
    pub status: i32,
}

impl<A: App> Device<A> {
    pub fn start(app: A, card: Card) -> Self {
        let caps = d::Caps { format: d::Format::Rgb565, width: W as u16, height: H as u16, cell_pixels: None, max_bytes: 640, partial: true };
        let sound = au::Caps {
            backend: au::Backend::Virtual,
            rate: RATE,
            ring_frames: 2048,
            channels: 2,
            voices: 8,
            output_bits: 10,
            flags: au::CAP_PCM | au::CAP_VOLUME | au::CAP_STEREO,
            device_rate: RATE,
            latency_frames: 0,
        };
        STATE.set(Some(State {
            now: 1_000_000,
            display: Display::new(1, caps),
            gram: vec![0; W * H * 2],
            visible: vec![0; W * H * 2],
            frames: 0,
            transfer_ready: 0,
            audio: Audio::new(Box::leak(vec![0; 4096].into_boxed_slice()), sound),
            sound: vec![[0; 2]; RATE as usize],
            focus: 0,
            events: VecDeque::new(),
            folders: if card.files.is_empty() { vec!["/sd".into()] } else { vec!["/sd".into(), "/sd/data".into()] },
            files: card.files,
            open: Vec::new(),
            next: 0,
            pending: None,
            writable: !card.read_only,
            log: String::new(),
            errors: Vec::new(),
        }));
        // A kit is large: make it in a thread with a stack that has room.
        let kit = std::thread::Builder::new().stack_size(8 << 20).spawn(|| Box::new(Kit::new())).unwrap().join().unwrap();
        let mut device = Self { app: Box::new(app), kit, status: CONTINUE };
        let status = device.call(INIT);
        assert_eq!(status, 0, "INIT failed");
        device
    }

    fn call(&mut self, op: u32) -> i32 {
        // SAFETY: a live table, and one call at a time.
        unsafe { littledors_kit::entry(&mut *self.kit, &mut *self.app, &API, OWNER, op) }
    }

    /// Run for this long, or until the application ends.
    pub fn run_ms(&mut self, ms: u32) {
        let until = with(|s| s.now) + u64::from(ms) * 1000;
        while self.status == CONTINUE && with(|s| s.now) < until {
            self.status = self.call(STEP);
            with(|s| {
                s.now += STEP_US;
                s.turn();
            });
        }
    }

    pub fn key(&mut self, code: u16, down: bool) {
        with(|s| s.events.push_back((code, down)));
    }

    /// Hold a key for this long.
    pub fn hold(&mut self, code: u16, ms: u32) {
        self.key(code, true);
        self.run_ms(ms);
        self.key(code, false);
        self.run_ms(40);
    }

    /// RGB565, little endian, row by row: what the display shows.
    pub fn screen(&self) -> Vec<u8> {
        with(|s| s.visible.clone())
    }
    pub fn frames(&self) -> u32 {
        with(|s| s.frames)
    }
    /// Everything that was played so far, 16 kHz stereo.
    pub fn sound(&self) -> Vec<[i16; 2]> {
        with(|s| s.sound[RATE as usize..].to_vec())
    }
    pub fn log(&self) -> String {
        with(|s| s.log.clone())
    }
    /// Requests that the Core refused: operation and error.
    pub fn errors(&self) -> Vec<(u32, i32)> {
        with(|s| s.errors.clone())
    }

    /// End it as the Core does, check that everything was given back, and
    /// return the card.
    pub fn stop(mut self) -> Card {
        self.call(STOP);
        self.call(DEINIT);
        with(|s| {
            assert_eq!(s.focus, 0, "the keyboard was not released");
            // The Core itself closes a file whose number was not delivered yet.
            if let Some((_, _, 8, token)) = s.pending {
                s.open.retain(|f| f.0 != token);
            }
            assert!(s.open.is_empty(), "a file was left open");
            assert!(s.display.retire(OWNER).is_none(), "the display was not released");
            assert!(s.audio.retire(OWNER).is_none(), "the sound was not released");
            Card { files: std::mem::take(&mut s.files), read_only: !s.writable }
        })
    }
}

/// A PNG file without compression, enough for a screenshot.
pub fn png(rgb565: &[u8], width: usize) -> Vec<u8> {
    let height = rgb565.len() / 2 / width;
    let mut raw = Vec::new();
    for row in rgb565.chunks(width * 2) {
        raw.push(0);
        for p in row.chunks(2) {
            let v = u16::from_le_bytes([p[0], p[1]]);
            let (r, g, b) = ((v >> 11) as u8, (v >> 5 & 63) as u8, (v & 31) as u8);
            raw.extend([r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]);
        }
    }
    let mut z = vec![0x78, 1];
    let blocks = raw.chunks(65_535).count();
    for (i, block) in raw.chunks(65_535).enumerate() {
        z.push(u8::from(i + 1 == blocks));
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(name);
        out.extend(data);
        let mut crc = !0u32;
        for &byte in &out[from..] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { crc >> 1 ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        out.extend((!crc).to_be_bytes());
    };
    let mut head = Vec::new();
    head.extend((width as u32).to_be_bytes());
    head.extend((height as u32).to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

/// A WAV file, 16 kHz stereo.
pub fn wav(frames: &[[i16; 2]]) -> Vec<u8> {
    let bytes = frames.len() as u32 * 4;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 4).to_le_bytes());
    out.extend(b"\x04\0\x10\0data");
    out.extend(bytes.to_le_bytes());
    out.extend(frames.iter().flatten().flat_map(|s| s.to_le_bytes()));
    out
}
