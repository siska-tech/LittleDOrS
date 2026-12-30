#![no_std]
#![no_main]

use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, display as w,
    font::{
        Counters, Face, Font, Glyph, VfsSource,
        render::{self, Cell, Display, Ink, Layout, Packet},
    },
    io, vfs,
};

const FACE_PATH: &str = "/face.ldf";
const ASCII: &[u8; 1024] = include_bytes!("picocalc/font8x8.bin");
const HOT: &str = "Tiếng Việt / đường";
const TEXT: &str = concat!(
    "Hello, World!\n",
    "こんにちは、世界！\n",
    "日本語・半角ｶﾅ ｶﾞ ぱ か\u{3099} は\u{309a}\n",
    "Xin chào Việt Nam!\n",
    "Tiếng Việt / Tie\u{302}\u{301}ng Vie\u{323}\u{302}t\n",
    "đường / đu\u{31b}o\u{31b}\u{300}ng\n",
    "EN / 日本語 / Việt Nam\n",
    "12345678901234567890123456789012345界Z\n",
    "Missing:𠀀\tControl:\u{1b}\n",
    "Tiếng Việt / đường",
);
const VIEW: w::Rect = w::Rect {
    x: 16,
    y: 16,
    width: 288,
    height: 176,
};
const DIRTY: w::Rect = w::Rect {
    x: 16,
    y: 176,
    width: 152,
    height: 16,
};

#[derive(Clone, Copy)]
enum Stage {
    Caps,
    Acquire,
    Stat,
    Open,
    Header,
    Clear,
    Cold,
    ColdPresent,
    Warm,
    WarmPresent,
    Close,
    Stop,
    Done,
    Failed,
}

struct Demo {
    stage: Stage,
    caps: w::Caps,
    lease: Option<w::Handle>,
    file: Option<vfs::FileId>,
    size: u32,
    font: Font,
    face: Face,
    layout: Layout,
    cell: Option<Cell>,
    packet: Packet,
    ticket: Option<w::Fence>,
    clear_y: u16,
    totals: [u32; 2],
    base: Counters,
    started: u64,
    error: i32,
}

static mut DEMO: Demo = Demo {
    stage: Stage::Caps,
    caps: w::Caps {
        format: w::Format::Rgb565,
        width: 0,
        height: 0,
        cell_pixels: None,
        max_bytes: 0,
        partial: false,
    },
    lease: None,
    file: None,
    size: 0,
    font: Font::new(),
    face: Face::DEFAULT,
    layout: Layout::new(Face::DEFAULT, VIEW),
    cell: None,
    packet: [0; w::WORKER_BYTES],
    ticket: None,
    clear_y: 0,
    totals: [0; 2],
    base: Counters {
        hits: 0,
        misses: 0,
        reads: 0,
        bytes: 0,
    },
    started: 0,
    error: 0,
};

// Completed phase, elapsed µs, hits, misses, read calls, bytes, transfer calls,
// payload bytes. CPU model reads this without adding a product telemetry ABI.
static mut TEXTFONT_TRACE: [u32; 8] = [0; 8];

fn clock(api: &Api, owner: u32) -> Result<u64, i32> {
    let mut bytes = [0; 8];
    let rc = unsafe {
        (api.dispatch)(
            owner,
            io::MONOTONIC,
            io::VERSION.as_ptr(),
            2,
            bytes.as_mut_ptr(),
            8,
        )
    };
    if rc == 0 {
        Ok(u64::from_le_bytes(bytes))
    } else {
        Err(rc)
    }
}

fn trace(demo: &Demo, phase: u32, now: u64) {
    let counts = demo.font.counters();
    let base = demo.base;
    let values = [
        phase,
        now.saturating_sub(demo.started) as u32,
        counts.hits - base.hits,
        counts.misses - base.misses,
        counts.reads - base.reads,
        counts.bytes - base.bytes,
        demo.totals[0],
        demo.totals[1],
    ];
    let target = core::ptr::addr_of_mut!(TEXTFONT_TRACE).cast::<u32>();
    // Publish the phase last so the model reads a committed snapshot.
    for (i, value) in values.into_iter().enumerate().skip(1) {
        unsafe { target.add(i).write_volatile(value) };
    }
    unsafe { target.write_volatile(phase) };
}

impl Demo {
    fn surface(&self) -> w::Rect {
        w::Rect {
            width: self.caps.width,
            height: self.caps.height,
            x: 0,
            y: 0,
        }
    }

    fn start_pass(&mut self, now: u64, viewport: w::Rect, stage: Stage) {
        self.started = now;
        self.totals = [0; 2];
        self.base = self.font.counters();
        self.layout = Layout::new(self.face, viewport);
        self.stage = stage;
    }

    fn paint(
        &mut self,
        display: &Display<'_>,
        cell: Cell,
        clip: w::Rect,
        glyph: Option<&[u8; 32]>,
    ) -> Result<(), i32> {
        let lease = self.lease.ok_or(INVALID)?;
        let ink = if self.caps.format == w::Format::Index4 {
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
        let len = render::raster(
            &mut self.packet,
            self.caps,
            lease.generation,
            cell,
            clip,
            self.face,
            glyph,
            Some(ASCII),
            ink,
        )?;
        if len != 0 {
            self.ticket = Some(display.transfer(lease, &self.packet[..len])?);
            self.totals[0] += 1;
            self.totals[1] += (len - w::HEADER) as u32;
        }
        Ok(())
    }

    fn step(
        &mut self,
        display: &Display<'_>,
        client: &vfs::Client<'_>,
        now: u64,
    ) -> Result<i32, i32> {
        if let Some(ticket) = self.ticket {
            if matches!(self.stage, Stage::Failed) {
                let _ = display.cancel(ticket);
            }
            let Some(outcome) = display.poll(ticket)? else {
                return Ok(CONTINUE);
            };
            self.ticket = None;
            if outcome != w::Outcome::Complete && !matches!(self.stage, Stage::Failed) {
                return Err(IO);
            }
        }
        match self.stage {
            Stage::Caps => {
                self.caps = display.query()?;
                if !matches!(self.caps.format, w::Format::Rgb565 | w::Format::Index4)
                    || !self.caps.partial
                    || self.caps.width < 320
                    || self.caps.height < 192
                {
                    return Err(INVALID);
                }
                self.stage = Stage::Acquire;
            }
            Stage::Acquire => {
                self.lease = Some(display.acquire()?);
                self.stage = Stage::Stat;
            }
            Stage::Stat => {
                self.size = client.stat(FACE_PATH)?.size;
                self.stage = Stage::Open;
            }
            Stage::Open => {
                self.file = Some(client.open(FACE_PATH)?);
                self.font.reset(self.size, now);
                self.stage = Stage::Header;
            }
            Stage::Header => {
                let mut source = VfsSource::new(client, self.file.ok_or(INVALID)?);
                match self.font.open(&mut source, now) {
                    Ok(None) => return Ok(CONTINUE),
                    Ok(Some(face)) => self.face = face,
                    Err(_) => return Err(IO),
                }
                self.stage = Stage::Clear;
            }
            Stage::Clear => {
                if self.clear_y == self.caps.height {
                    self.start_pass(now, VIEW, Stage::Cold);
                } else {
                    let surface = self.surface();
                    let tile = w::Rect {
                        y: self.clear_y,
                        height: 1,
                        ..surface
                    };
                    self.paint(
                        display,
                        Cell {
                            rect: tile,
                            scalar: Some(' '),
                            voicing: None,
                        },
                        surface,
                        None,
                    )?;
                    self.clear_y += 1;
                }
            }
            Stage::Cold | Stage::Warm => {
                let warm = matches!(self.stage, Stage::Warm);
                let viewport = if warm { DIRTY } else { VIEW };
                if self.cell.is_none() {
                    self.cell = self.layout.next(if warm { HOT } else { TEXT });
                }
                if let Some(cell) = self.cell {
                    let bitmap = if let Some(scalar) = cell.scalar.filter(|&c| c != ' ') {
                        let mut source = VfsSource::new(client, self.file.ok_or(INVALID)?);
                        match self.font.glyph(&mut source, scalar, now) {
                            Ok(Glyph::Pending) => return Ok(CONTINUE),
                            Ok(Glyph::Bitmap(bitmap)) => Some(bitmap),
                            Ok(Glyph::Missing) => None,
                            Err(_) => return Err(IO),
                        }
                    } else {
                        None
                    };
                    self.paint(display, cell, viewport, bitmap.as_ref())?;
                    self.cell = None;
                } else {
                    self.ticket = Some(display.present(
                        self.lease.ok_or(INVALID)?,
                        if warm { DIRTY } else { self.surface() },
                    )?);
                    self.stage = if warm {
                        Stage::WarmPresent
                    } else {
                        Stage::ColdPresent
                    };
                }
            }
            Stage::ColdPresent => {
                trace(self, 1, now);
                self.start_pass(now, DIRTY, Stage::Warm);
            }
            Stage::WarmPresent => {
                trace(self, 2, now);
                self.stage = Stage::Close;
            }
            Stage::Close | Stage::Failed => {
                if let Some(file) = self.file {
                    client.close(file)?;
                    self.file = None;
                }
                self.stage = Stage::Stop;
            }
            Stage::Stop => {
                if let Some(lease) = self.lease {
                    display.stop(lease)?;
                    self.lease = None;
                }
                self.stage = Stage::Done;
            }
            Stage::Done => {
                return if self.error == 0 {
                    Ok(0)
                } else {
                    Err(self.error)
                };
            }
        }
        Ok(CONTINUE)
    }
}

/// # Safety
/// The loader supplies the ABI table and serializes calls to this RAM XAP.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let state = unsafe { &mut *core::ptr::addr_of_mut!(DEMO) };
    let display = unsafe { Display::new(api, owner) };
    let client = unsafe { vfs::Client::new(api, owner) };
    match op {
        INIT => 0,
        STEP => match clock(api, owner).and_then(|now| state.step(&display, &client, now)) {
            Ok(0) => {
                unsafe {
                    core::ptr::addr_of_mut!(TEXTFONT_TRACE)
                        .cast::<u32>()
                        .write_volatile(3)
                };
                let done = b"FONT-DONE\r\n";
                unsafe {
                    (api.dispatch)(
                        owner,
                        LOG,
                        done.as_ptr(),
                        done.len() as u32,
                        core::ptr::null_mut(),
                        0,
                    )
                }
            }
            Ok(continue_) => continue_,
            Err(BUSY) => CONTINUE,
            Err(error) if state.error == 0 => {
                state.error = error;
                state.stage = Stage::Failed;
                CONTINUE
            }
            Err(error) => error,
        },
        STOP | DEINIT => {
            if let Some(file) = state.file.take() {
                let _ = client.close(file);
            }
            0
        }
        _ => INVALID,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
