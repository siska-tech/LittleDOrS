//! PSRAMDEMO.XAP (Phase 8 M4.6): EXTENDED memory from an ordinary XAP.
//!
//! 1. DISCOVER and INFO. Without EXTENDED memory the app ends UNSUPPORTED;
//!    with less than 1 MiB allocatable it ends NO_RESOURCE.
//! 2. Probe: allocate the largest region the manager reports (halving after a
//!    failure), FILL its last 4 KiB, check both ends, refuse a read past the
//!    end, release it. Argument bit 0 limits the probe to 1 MiB.
//! 3. Store a 1024 x 512 RGB565 picture (1 MiB) row by row with WRITE, then
//!    read every row back and compare.
//! 4. Show it through the Display API: every display row is a partial READ
//!    from PSRAM straight into the TRANSFER packet, panning a 320 x 320
//!    viewport. A key ends the panning early.
//! 5. Release, confirm INFO returns to the starting reservation, exit 0.
//!
//! Each STEP does a bounded amount of work so the Core keeps its watchdog
//! cadence. The picture is generated, so nothing external is required.
#![no_std]
#![no_main]

use littledors_sdk::{
    Api, CONTINUE, INIT, INVALID, IO, LOG, NO_RESOURCE, STEP, UNSUPPORTED, display as w,
    extended_memory as x, input,
};

/// A short console line: the Core prints it when the app exits.
struct Note {
    bytes: [u8; 72],
    used: usize,
}

impl Note {
    fn new(text: &str) -> Self {
        let mut note = Self {
            bytes: [0; 72],
            used: 0,
        };
        note.text(text);
        note
    }

    fn text(&mut self, text: &str) -> &mut Self {
        for &byte in text.as_bytes() {
            if self.used < self.bytes.len() {
                self.bytes[self.used] = byte;
                self.used += 1;
            }
        }
        self
    }

    fn number(&mut self, value: i32) -> &mut Self {
        if value < 0 {
            self.text("-");
        }
        let mut digits = [0; 10];
        let (mut rest, mut count) = (value.unsigned_abs(), 0);
        loop {
            digits[count] = b'0' + (rest % 10) as u8;
            count += 1;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        for &digit in digits[..count].iter().rev() {
            if self.used < self.bytes.len() {
                self.bytes[self.used] = digit;
                self.used += 1;
            }
        }
        self
    }
}

const IMAGE_W: usize = 1024;
const IMAGE_H: usize = 512;
const ROW: usize = IMAGE_W * 2;
const IMAGE_BYTES: u32 = (ROW * IMAGE_H) as u32;
const MIB: u32 = 1024 * 1024;
const ROWS_PER_STEP: usize = 16;
const FRAMES: u8 = 6;
const EMPTY: w::Rect = w::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Discover,
    Probe,
    Store,
    Verify,
    Show,
    Transfer,
    Present,
    Done,
}

#[derive(Clone, Copy)]
struct Demo {
    phase: Phase,
    quick: bool,
    reserved_at_start: u32,
    probe_bytes: u32,
    probed_kib: u32,
    token: u32,
    row: usize,
    generation: u32,
    ticket: u32,
    view: w::Rect,
    frame: u8,
}

static mut DEMO: Demo = Demo {
    phase: Phase::Discover,
    quick: false,
    reserved_at_start: 0,
    probe_bytes: 0,
    probed_kib: 0,
    token: 0,
    row: 0,
    generation: 0,
    ticket: 0,
    view: EMPTY,
    frame: 0,
};
// Transfer buffers live in the XAP image, not on its stack.
static mut LINE: [u8; 8 + ROW] = [0; 8 + ROW];
static mut CHECK: [u8; 8 + ROW] = [0; 8 + ROW];
static mut PACKET: [u8; w::WORKER_BYTES] = [0; w::WORKER_BYTES];

struct App<'a> {
    api: &'a Api,
    owner: u32,
}

fn le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

/// The stored picture: 32 x 32 tiles, each with its own hue ramp and a
/// one-pixel border, so a wrong partial read is visible on screen.
fn pixel(x: usize, y: usize) -> u16 {
    let (tx, ty) = (x / 32, y / 32);
    if x % 32 == 0 || y % 32 == 0 {
        return 0x0841 * ((tx + ty) % 4 + 1) as u16;
    }
    let r = ((tx * 5 + (y % 32)) % 32) as u16;
    let g = ((ty * 9 + (x % 32) * 2) % 64) as u16;
    let b = (((tx ^ ty) * 3 + (x + y) / 16) % 32) as u16;
    (r << 11) | (g << 5) | b
}

fn render_row(y: usize, out: &mut [u8]) {
    for (x, bytes) in out.chunks_exact_mut(2).enumerate() {
        bytes.copy_from_slice(&pixel(x, y).to_le_bytes());
    }
}

/// 3 x 5 digits, doubled, for the probe result overlay (KiB).
fn overlay(x: usize, y: usize, value: u32) -> Option<u16> {
    const DIGITS: [u16; 10] = [
        0b111_101_101_101_111,
        0b010_110_010_010_111,
        0b111_001_111_100_111,
        0b111_001_111_001_111,
        0b101_101_111_001_001,
        0b111_100_111_001_111,
        0b111_100_111_101_111,
        0b111_001_010_010_010,
        0b111_101_111_101_111,
        0b111_101_111_001_111,
    ];
    let (x, y) = (x / 2, y / 2);
    if y >= 7 || x >= 8 * 4 + 2 {
        return None;
    }
    if y == 0 || y == 6 || x < 1 {
        return Some(0);
    }
    let (column, inner) = ((x - 1) / 4, (x - 1) % 4);
    let digit = (value / 10u32.pow(7 - column.min(7) as u32)) % 10;
    let lit = inner < 3 && DIGITS[digit as usize] & (1 << ((5 - y) * 3 + 2 - inner)) != 0;
    Some(if lit { 0xffe0 } else { 0 })
}

impl App<'_> {
    fn call(&self, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
        unsafe {
            (self.api.dispatch)(
                self.owner,
                op,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        }
    }

    /// Best effort: the Core keeps 256 B of app output per run.
    fn note(&self, note: &mut Note) {
        note.text("\r\n");
        let _ = self.call(LOG, &note.bytes[..note.used], &mut []);
    }

    fn info(&self) -> Result<[u8; x::INFO_BYTES], i32> {
        let mut info = [0; x::INFO_BYTES];
        match self.call(x::INFO, &[], &mut info) {
            status if status == x::INFO_BYTES as i32 => Ok(info),
            status if status < 0 => Err(status),
            _ => Err(INVALID),
        }
    }

    fn allocate(&self, bytes: u32, align: u32) -> Result<u32, i32> {
        let mut request = [0; 8];
        request[..4].copy_from_slice(&bytes.to_le_bytes());
        request[4..].copy_from_slice(&align.to_le_bytes());
        let mut token = [0; 4];
        match self.call(x::ALLOCATE, &request, &mut token) {
            4 => Ok(u32::from_le_bytes(token)),
            status if status < 0 => Err(status),
            _ => Err(INVALID),
        }
    }

    fn release(&self, token: u32) -> Result<(), i32> {
        match self.call(x::RELEASE, &token.to_le_bytes(), &mut []) {
            0 => Ok(()),
            status => Err(status),
        }
    }

    /// Complete transfer or an error; partial completion is an IO error.
    fn complete(status: i32, header: &[u8], want: usize, expected: i32) -> Result<(), i32> {
        if status < 0 {
            return Err(status);
        }
        if status != expected || le(header, 0) as usize != want || le(header, 4) != 0 {
            return Err(IO);
        }
        Ok(())
    }

    fn write(&self, token: u32, offset: u32, request: &mut [u8]) -> Result<(), i32> {
        request[..4].copy_from_slice(&token.to_le_bytes());
        request[4..8].copy_from_slice(&offset.to_le_bytes());
        let mut result = [0; 8];
        let status = self.call(x::WRITE, request, &mut result);
        Self::complete(status, &result, request.len() - 8, 8)
    }

    /// READ into `output[8..]`; `output[..8]` receives the result header.
    fn read(&self, token: u32, offset: u32, output: &mut [u8]) -> Result<(), i32> {
        let mut request = [0; 8];
        request[..4].copy_from_slice(&token.to_le_bytes());
        request[4..].copy_from_slice(&offset.to_le_bytes());
        let status = self.call(x::READ, &request, output);
        let want = output.len() - 8;
        Self::complete(status, &output[..8], want, output.len() as i32)
    }

    fn fill(&self, token: u32, offset: u32, bytes: u32, value: u8) -> Result<(), i32> {
        let mut request = [0; 13];
        request[..4].copy_from_slice(&token.to_le_bytes());
        request[4..8].copy_from_slice(&offset.to_le_bytes());
        request[8..12].copy_from_slice(&bytes.to_le_bytes());
        request[12] = value;
        let mut result = [0; 8];
        let status = self.call(x::FILL, &request, &mut result);
        Self::complete(status, &result, bytes as usize, 8)
    }

    fn display(&self, packet: &[u8]) -> Result<[u8; w::RESPONSE], i32> {
        let mut answer = [0; w::RESPONSE];
        let status = self.call(w::DISPATCH, packet, &mut answer);
        if status != 0 {
            return Err(status);
        }
        if answer[..3] != packet[..3] {
            return Err(IO);
        }
        Ok(answer)
    }

    fn key_pending(&self) -> bool {
        unsafe {
            (self.api.dispatch)(
                self.owner,
                input::POLL_BYTE,
                core::ptr::null(),
                0,
                core::ptr::null_mut(),
                0,
            ) > 0
        }
    }

    /// One probe attempt per STEP: near-full allocation, FILL, both ends,
    /// a refused out-of-range read, release.
    fn probe(&self, demo: &mut Demo) -> Result<bool, i32> {
        let bytes = demo.probe_bytes;
        let token = match self.allocate(bytes, 8) {
            Ok(token) => token,
            // Zeroing a large region can exceed the per-STEP transfer budget
            // (IO) or meet fragmentation (NO_RESOURCE): halve and retry.
            Err(IO | NO_RESOURCE) if bytes / 2 >= MIB => {
                demo.probe_bytes = (bytes / 2) & !7;
                return Ok(false);
            }
            Err(status) => return Err(status),
        };
        let result = (|| {
            let tail = bytes.min(4096);
            self.fill(token, bytes - tail, tail, 0xa5)?;
            let mut ends = [0; 16];
            ends[8..].copy_from_slice(b"LDRS-M46");
            self.write(token, 0, &mut ends)?;
            let mut reply = [0; 16];
            self.read(token, 0, &mut reply)?;
            if reply[8..] != *b"LDRS-M46" {
                return Err(IO);
            }
            self.read(token, bytes - 8, &mut reply)?;
            if reply[8..] != [0xa5; 8] {
                return Err(IO);
            }
            self.read(token, bytes / 2, &mut reply)?;
            if reply[8..] != [0; 8] {
                return Err(IO);
            }
            // One byte past the end must be refused without a transfer.
            let mut request = [0; 8];
            request[..4].copy_from_slice(&token.to_le_bytes());
            request[4..].copy_from_slice(&(bytes - 7).to_le_bytes());
            if self.call(x::READ, &request, &mut reply) >= 0 {
                return Err(INVALID);
            }
            Ok(())
        })();
        self.release(token)?;
        result?;
        demo.probed_kib = bytes / 1024;
        self.note(
            Note::new("PSRAMDEMO probe ")
                .number(bytes as i32)
                .text(" B ok"),
        );
        Ok(true)
    }

    fn start_display(&self, demo: &mut Demo) -> Result<(), i32> {
        let caps = self.display(&w::header(w::QUERY, 0, 0, 0, EMPTY, 0))?;
        let field = |index| u16::from_le_bytes([caps[index], caps[index + 1]]);
        let (width, height) = (field(8), field(10));
        let max_bytes = usize::from(field(16)).min(w::MAX_TRANSFER);
        if w::Format::try_from(caps[3])? != w::Format::Rgb565 || field(18) & 1 == 0 {
            return Err(UNSUPPORTED);
        }
        let view_w = usize::from(width).min(max_bytes / 2).min(IMAGE_W);
        demo.view = w::Rect {
            x: 0,
            y: 0,
            width: view_w as u16,
            height: height.min(IMAGE_H as u16),
        };
        let answer = self.display(&w::header(w::ACQUIRE, 0, 0, 0, EMPTY, 0))?;
        demo.generation = le(&answer, 8);
        Ok(())
    }

    /// Viewport origin in the stored picture for one frame.
    fn origin(demo: &Demo) -> (usize, usize) {
        let span_x = IMAGE_W - usize::from(demo.view.width);
        let span_y = IMAGE_H - usize::from(demo.view.height);
        let step = usize::from(demo.frame);
        let frames = usize::from(FRAMES - 1);
        (span_x * step / frames, span_y * step / frames)
    }

    fn step(&self, demo: &mut Demo) -> Result<i32, i32> {
        match demo.phase {
            Phase::Discover => {
                let mut version = [0; 2];
                let status = self.call(x::DISCOVER, &[], &mut version);
                if status < 0 {
                    return Err(UNSUPPORTED);
                }
                if status != 2 || version != x::VERSION {
                    return Err(INVALID);
                }
                let info = self.info()?;
                if le(&info, 0) != x::EXTENDED || le(&info, 4) & (x::CAN_READ | x::CAN_WRITE) == 0 {
                    return Err(UNSUPPORTED);
                }
                let largest = le(&info, 20);
                if largest < IMAGE_BYTES {
                    return Err(NO_RESOURCE);
                }
                demo.reserved_at_start = le(&info, 12);
                demo.probe_bytes = if demo.quick { MIB } else { largest & !7 };
                demo.phase = Phase::Probe;
            }
            Phase::Probe => {
                if self.probe(demo)? {
                    // The picture is allocated (and zeroed) in the next STEP:
                    // the probe may have used most of this STEP's budget.
                    demo.token = 0;
                    demo.row = 0;
                    demo.phase = Phase::Store;
                }
            }
            Phase::Store if demo.token == 0 => {
                demo.token = self.allocate(IMAGE_BYTES, 4096)?;
            }
            Phase::Store => {
                let line = unsafe { &mut *core::ptr::addr_of_mut!(LINE) };
                for _ in 0..ROWS_PER_STEP {
                    render_row(demo.row, &mut line[8..]);
                    self.write(demo.token, (demo.row * ROW) as u32, line)?;
                    demo.row += 1;
                }
                if demo.row == IMAGE_H {
                    demo.row = 0;
                    demo.phase = Phase::Verify;
                }
            }
            Phase::Verify => {
                let (line, check) = unsafe {
                    (
                        &mut *core::ptr::addr_of_mut!(LINE),
                        &mut *core::ptr::addr_of_mut!(CHECK),
                    )
                };
                for _ in 0..ROWS_PER_STEP {
                    self.read(demo.token, (demo.row * ROW) as u32, check)?;
                    render_row(demo.row, &mut line[8..]);
                    if check[8..] != line[8..] {
                        return Err(IO);
                    }
                    demo.row += 1;
                }
                if demo.row == IMAGE_H {
                    self.note(
                        Note::new("PSRAMDEMO ")
                            .number(IMAGE_BYTES as i32)
                            .text(" B stored, verified"),
                    );
                    self.start_display(demo)?;
                    demo.row = 0;
                    demo.frame = 0;
                    demo.phase = Phase::Show;
                }
            }
            Phase::Show => {
                if self.key_pending() {
                    demo.phase = Phase::Done;
                    return Ok(CONTINUE);
                }
                // Partial read: one display row from the middle of a stored
                // row, landing directly behind the TRANSFER header.
                let packet = unsafe { &mut *core::ptr::addr_of_mut!(PACKET) };
                let width = usize::from(demo.view.width);
                let (x0, y0) = Self::origin(demo);
                let y = demo.row;
                let offset = ((y0 + y) * IMAGE_W + x0) * 2;
                self.read(
                    demo.token,
                    offset as u32,
                    &mut packet[w::HEADER - 8..w::HEADER + width * 2],
                )?;
                for (x, bytes) in packet[w::HEADER..w::HEADER + width * 2]
                    .chunks_exact_mut(2)
                    .enumerate()
                {
                    if let Some(color) = overlay(x, y, demo.probed_kib) {
                        bytes.copy_from_slice(&color.to_le_bytes());
                    }
                }
                let rect = w::Rect {
                    x: 0,
                    y: y as u16,
                    width: width as u16,
                    height: 1,
                };
                packet[..w::HEADER].copy_from_slice(&w::header(
                    w::TRANSFER,
                    w::Format::Rgb565 as u8,
                    demo.generation,
                    0,
                    rect,
                    (width * 2) as u32,
                ));
                demo.ticket = le(&self.display(&packet[..w::HEADER + width * 2])?, 4);
                demo.phase = Phase::Transfer;
            }
            Phase::Transfer | Phase::Present => {
                let kind = if demo.phase == Phase::Transfer {
                    w::Kind::Transfer
                } else {
                    w::Kind::Present
                };
                let answer = self.display(&w::header(
                    w::POLL,
                    kind as u8,
                    demo.generation,
                    demo.ticket,
                    EMPTY,
                    0,
                ))?;
                if answer[3] == 0 {
                    return Ok(CONTINUE);
                }
                if answer[3] != w::Outcome::Complete as u8 {
                    return Err(IO);
                }
                if kind == w::Kind::Transfer {
                    demo.row += 1;
                    if demo.row < usize::from(demo.view.height) {
                        demo.phase = Phase::Show;
                    } else {
                        let rect = w::Rect {
                            x: 0,
                            y: 0,
                            ..demo.view
                        };
                        let answer =
                            self.display(&w::header(w::PRESENT, 0, demo.generation, 0, rect, 0))?;
                        demo.ticket = le(&answer, 4);
                        demo.phase = Phase::Present;
                    }
                } else {
                    demo.frame += 1;
                    demo.row = 0;
                    demo.phase = if demo.frame == FRAMES {
                        Phase::Done
                    } else {
                        Phase::Show
                    };
                }
            }
            Phase::Done => {
                self.release(demo.token)?;
                demo.token = 0;
                // Freed memory is reusable at once: the reservation is back.
                if le(&self.info()?, 12) != demo.reserved_at_start {
                    return Err(IO);
                }
                self.note(
                    Note::new("PSRAMDEMO ")
                        .number(i32::from(demo.frame))
                        .text(" frames shown, released, OK"),
                );
                return Ok(0);
            }
        }
        Ok(CONTINUE)
    }
}

/// # Safety
/// The loader provides the ABI table and serializes calls to this image.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, arg: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let app = App { api, owner };
    let state = core::ptr::addr_of_mut!(DEMO);
    let mut demo = unsafe { state.read() };
    let result = match op {
        INIT => {
            demo.phase = Phase::Discover;
            demo.token = 0;
            demo.generation = 0;
            Ok(0)
        }
        STEP => {
            // The run argument arrives with STEP (as for MEGADEMO).
            if demo.phase == Phase::Discover {
                demo.quick = arg & 1 != 0;
            }
            let result = app.step(&mut demo);
            if let Err(status) = result {
                let mut note = match (demo.phase, status) {
                    (Phase::Discover, UNSUPPORTED) => {
                        Note::new("PSRAMDEMO UNSUPPORTED: no EXTENDED memory")
                    }
                    (Phase::Discover, NO_RESOURCE) => {
                        Note::new("PSRAMDEMO NO_RESOURCE: under 1 MiB allocatable")
                    }
                    (phase, status) => {
                        let mut note = Note::new("PSRAMDEMO failed, status ");
                        note.number(status).text(", phase ").number(phase as i32);
                        note
                    }
                };
                app.note(&mut note);
            }
            result
        }
        _ => Ok(0),
    };
    unsafe { state.write(demo) };
    // A failed run leaves its region to the Core, which retires every
    // EXTENDED reservation of this XAP when it exits.
    result.unwrap_or_else(|status| status)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
