#![no_std]
#![no_main]

use littledors_sdk::{
    Api, CONTINUE, INIT, INVALID, IO, STEP, UNSUPPORTED, display as w, input, io,
};

const FRAMES: u8 = 8;
const EMPTY: w::Rect = w::Rect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};
const COLORS: [u16; 8] = [0xffff, 0xffe0, 0x07ff, 0x07e0, 0xf81f, 0xf800, 0x001f, 0];
const PALETTE: [u16; 16] = [
    0xfff, 0xff0, 0x0ff, 0x0f0, 0xf0f, 0xf00, 0x00f, 0x000, 0x113, 0x224, 0x335, 0x446, 0x557,
    0x668, 0x779, 0x88a,
];
const TEXT: [[u8; 5]; 3] = [[7, 4, 5, 5, 7], [7, 4, 6, 4, 4], [5, 5, 2, 5, 5]];

#[derive(Clone, Copy)]
struct Demo {
    rect: w::Rect,
    generation: u32,
    ticket: u32,
    phase: u8,
    frame: u8,
    surface: w::Rect,
    animation: w::Rect,
    scan: bool,
    format: u8,
    timed: bool,
    last_present: u64,
    next_frame: u64,
    stop_at: u64,
    fps: u32,
}

static mut DEMO: Demo = Demo {
    rect: EMPTY,
    generation: 0,
    ticket: 0,
    phase: 0,
    frame: 0,
    surface: EMPTY,
    animation: EMPTY,
    scan: false,
    format: 0,
    timed: false,
    last_present: 0,
    next_frame: 0,
    stop_at: 0,
    fps: 0,
};

struct Display<'a> {
    api: &'a Api,
    owner: u32,
}

impl Display<'_> {
    fn clock(&self) -> Option<u64> {
        let mut bytes = [0; 8];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                io::MONOTONIC,
                io::VERSION.as_ptr(),
                2,
                bytes.as_mut_ptr(),
                8,
            )
        };
        (status == 0).then(|| u64::from_le_bytes(bytes))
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

    fn call(&self, packet: &[u8]) -> Result<[u8; w::RESPONSE], i32> {
        let mut answer = [0; w::RESPONSE];
        let status = unsafe {
            (self.api.dispatch)(
                self.owner,
                w::DISPATCH,
                packet.as_ptr(),
                packet.len() as u32,
                answer.as_mut_ptr(),
                w::RESPONSE as u32,
            )
        };
        if status != 0 {
            return Err(status);
        }
        if answer[..3] != packet[..3] {
            return Err(IO);
        }
        Ok(answer)
    }

    fn start(&self, demo: &mut Demo) -> Result<(), i32> {
        let caps = self.call(&w::header(w::QUERY, 0, 0, 0, EMPTY, 0))?;
        let field = |index| u16::from_le_bytes([caps[index], caps[index + 1]]);
        let width = field(8);
        let height = field(10);
        let format = w::Format::try_from(caps[3])?;
        let index = format == w::Format::Index4;
        let max_bytes = field(16).min(w::MAX_TRANSFER as u16);
        let scale = if index { 2 } else { 1 };
        let tile_height = 8 * scale;
        let tile_width = width
            .min(40 * scale)
            .min((max_bytes / tile_height) * 8 / format.bits() as u16);
        if (!index && format != w::Format::Rgb565)
            || field(18) & 1 == 0
            || tile_width < 24 * scale
            || height < tile_height
        {
            return Err(UNSUPPORTED);
        }
        demo.rect = w::Rect {
            x: (width - tile_width) / 2,
            y: (height - tile_height) / 2,
            width: tile_width,
            height: tile_height,
        };
        demo.animation = demo.rect;
        demo.surface = w::Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        demo.format = caps[3];
        let now = self.clock();
        demo.timed = now.is_some();
        demo.last_present = 0;
        demo.next_frame = 0;
        demo.stop_at = now.map_or(0, |now| now + 1_050_000);
        demo.scan = width > 48
            && (u32::from(width) * format.bits()).div_ceil(8) <= u32::from(max_bytes)
            && demo.timed;
        if demo.scan {
            demo.rect = w::Rect {
                height: 1,
                ..demo.surface
            };
        }
        let answer = self.call(&w::header(w::ACQUIRE, 0, 0, 0, EMPTY, 0))?;
        demo.generation = word(&answer, 8);
        if index {
            let mut query = w::header(w::PALETTE_QUERY, 0, 0, 0, EMPTY, 0);
            query[..2].copy_from_slice(&w::PALETTE_VERSION);
            if self.call(&query)?[3..5] != [16, 12] {
                return Err(UNSUPPORTED);
            }
            let mut packet = [0; w::HEADER + w::PALETTE_BYTES];
            packet[..w::HEADER].copy_from_slice(&w::header(
                w::PALETTE_SET,
                0,
                demo.generation,
                0,
                EMPTY,
                0,
            ));
            packet[..2].copy_from_slice(&w::PALETTE_VERSION);
            for (out, color) in packet[w::HEADER..].chunks_exact_mut(2).zip(PALETTE) {
                out.copy_from_slice(&color.to_le_bytes());
            }
            demo.ticket = word(&self.call(&packet)?, 4);
            demo.phase = 4;
        }
        Ok(())
    }

    fn step(&self, demo: &mut Demo) -> Result<i32, i32> {
        if self.key_pending() {
            return Ok(0);
        }
        if demo.phase == 0 && !demo.scan && demo.stop_at != 0 {
            let now = self.clock().ok_or(IO)?;
            if now >= demo.stop_at {
                return Ok(0);
            }
            if now < demo.next_frame {
                return Ok(CONTINUE);
            }
        }
        let generation = demo.generation;
        match demo.phase {
            0 => {
                let mut packet = [0; w::WORKER_BYTES];
                let index = demo.format == w::Format::Index4 as u8;
                let width = usize::from(demo.rect.width);
                let stride = if index { width.div_ceil(2) } else { width * 2 };
                packet[..w::HEADER].copy_from_slice(&w::header(
                    w::TRANSFER,
                    demo.format,
                    generation,
                    0,
                    demo.rect,
                    stride as u32,
                ));
                let end = w::HEADER + stride * usize::from(demo.rect.height);
                let scale = if index && !demo.scan { 2 } else { 1 };
                for (y, row) in packet[w::HEADER..end].chunks_exact_mut(stride).enumerate() {
                    for x in 0..width {
                        let color = if demo.scan {
                            COLORS[x * COLORS.len() / width]
                        } else if demo.timed && x / scale >= 24 && y / scale < 5 {
                            fps_pixel(x / scale - 24, y / scale, demo.fps)
                        } else {
                            color(
                                x / scale,
                                y / scale,
                                width.div_ceil(scale),
                                usize::from(demo.frame % FRAMES),
                            )
                        };
                        if index {
                            let value = COLORS
                                .iter()
                                .position(|entry| *entry == color)
                                .map_or(8 + ((color >> 12) & 7) as u8, |i| i as u8);
                            row[x / 2] |= value << if x % 2 == 0 { 4 } else { 0 };
                        } else {
                            row[x * 2..x * 2 + 2].copy_from_slice(&color.to_le_bytes());
                        }
                    }
                }
                demo.ticket = word(&self.call(&packet[..end])?, 4);
                demo.phase = 1;
            }
            1 | 3 | 4 => {
                let kind = match demo.phase {
                    1 => w::Kind::Transfer,
                    3 => w::Kind::Present,
                    _ => w::Kind::Palette,
                };
                let answer = self.call(&w::header(
                    w::POLL,
                    kind as u8,
                    generation,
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
                if kind == w::Kind::Palette {
                    demo.phase = 0;
                } else if kind == w::Kind::Transfer {
                    if demo.scan && demo.rect.y + 1 < demo.surface.height {
                        demo.rect.y += 1;
                        demo.phase = 0;
                    } else {
                        demo.phase = 2;
                    }
                } else {
                    if let Some(now) = self.clock() {
                        if demo.last_present != 0 {
                            let elapsed = now.saturating_sub(demo.last_present);
                            demo.fps =
                                1_000_000u64.checked_div(elapsed).unwrap_or(0).min(999) as u32;
                        }
                        if demo.scan && demo.format == w::Format::Index4 as u8 {
                            demo.stop_at = now + 5_000_000;
                        }
                        demo.last_present = now;
                        demo.next_frame = now + 30_000;
                    }
                    if demo.scan {
                        demo.scan = false;
                        demo.rect = demo.animation;
                    }
                    demo.frame += 1;
                    demo.phase = 0;
                    if demo.stop_at == 0 && demo.frame == FRAMES {
                        return Ok(0);
                    }
                }
            }
            2 => {
                demo.ticket = word(
                    &self.call(&w::header(
                        w::PRESENT,
                        0,
                        generation,
                        0,
                        if demo.scan { demo.surface } else { demo.rect },
                        0,
                    ))?,
                    4,
                );
                demo.phase = 3;
            }
            _ => return Err(INVALID),
        }
        Ok(CONTINUE)
    }
}

fn fps_pixel(x: usize, y: usize, fps: u32) -> u16 {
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
    let glyph = match x / 4 {
        0 => DIGITS[(fps / 100) as usize],
        1 => DIGITS[(fps / 10 % 10) as usize],
        2 => DIGITS[(fps % 10) as usize],
        3 => 0b111_100_110_100_100, // F
        _ => 0,
    };
    if x % 4 < 3 && glyph & (1 << ((4 - y) * 3 + 2 - x % 4)) != 0 {
        0xffff
    } else {
        0
    }
}

fn word(answer: &[u8; w::RESPONSE], offset: usize) -> u32 {
    u32::from_le_bytes(answer[offset..offset + 4].try_into().unwrap())
}

fn color(x: usize, y: usize, width: usize, frame: usize) -> u16 {
    if y >= 6 {
        COLORS[x * COLORS.len() / width]
    } else if x < 12 && y < 5 && x % 4 < 3 && TEXT[x / 4][y] & (4 >> (x % 4)) != 0 {
        0xffff
    } else if x >= 12 && (y == 5 || x == 12 || x + 1 == width || x - 12 == y * 2) {
        0x07e0
    } else if (14 + frame..17 + frame).contains(&x) && (2..5).contains(&y) {
        0xffe0
    } else {
        // Reflected integer ramps keep the plasma within a single RGB565 tile.
        let wave = |n: usize| {
            let n = n % 32;
            n.min(31 - n) as u16
        };
        (wave(x + frame * 2) << 11) | (wave(x + y * 4 + frame) << 6) | wave(y * 6 + frame)
    }
}

/// # Safety
/// The loader provides the ABI table and serializes calls to this image.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, owner: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let display = Display { api, owner };
    let state = core::ptr::addr_of_mut!(DEMO);
    let mut demo = unsafe { state.read() };
    let result = match op {
        INIT => {
            demo.generation = 0;
            demo.phase = 0;
            demo.frame = 0;
            Ok(0)
        }
        STEP => {
            if demo.generation == 0 {
                display.start(&mut demo).map(|()| CONTINUE)
            } else {
                display.step(&mut demo)
            }
        }
        _ => Ok(0),
    };
    unsafe { state.write(demo) };
    result.unwrap_or_else(|status| status)
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
