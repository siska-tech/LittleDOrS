use super::*;
use littledors_sdk::{IO, NO_RESOURCE, display as wire};

#[path = "rgb666.rs"]
mod rgb666;

const SIZE: u16 = 320;
const CHAR_W: usize = 6;
const CHAR_H: usize = 8;
const COLS: usize = SIZE as usize / CHAR_W;
const ROWS: usize = SIZE as usize / CHAR_H;
const X_OFF: u16 = (SIZE - (COLS * CHAR_W) as u16) / 2;
// k6x8 Gothic (Copyright (C) 2000-2023 Num Kadoma, Little Limit; free software).
// 96 printable ASCII glyphs (0x20..=0x7f), 6x8 LSB-first.
const FONT: &[u8; 96 * 8] = include_bytes!("font6x8.bin");

/// M4.5 transfer profile, selected only by the IO.SYS binding name. The two
/// M4.1 names keep the polled 12 MHz path; every other profile is an
/// explicit, hardware-unqualified candidate (see PHASE8-M4.5-ACCEL.md).
struct Profile {
    name: &'static [u8],
    st7365p: bool,
    hz: u32,
    /// Core SPI TX DMA stream instead of polled 96-byte SPI_WRITE.
    stream: bool,
    /// ST7365P DBI 16-bit (COLMOD 0x55), big-endian RGB565 on the wire.
    rgb565: bool,
}

const fn profile(name: &'static [u8], st7365p: bool, hz: u32, stream: bool, rgb565: bool) -> Profile {
    Profile { name, st7365p, hz, stream, rgb565 }
}

const PROFILES: [Profile; 11] = [
    profile(b"ILI9488_SPI", false, 12_000_000, false, false),
    profile(b"ST7365P_SPI", true, 12_000_000, false, false),
    profile(b"ILI9488_DMA12", false, 12_000_000, true, false),
    profile(b"ILI9488_DMA25", false, 25_000_000, true, false),
    profile(b"ILI9488_DMA37", false, 37_500_000, true, false),
    profile(b"ST7365P_DMA12", true, 12_000_000, true, false),
    profile(b"ST7365P_DMA25", true, 25_000_000, true, false),
    profile(b"ST7365P_DMA37", true, 37_500_000, true, false),
    profile(b"ST7365P_565_25", true, 25_000_000, true, true),
    profile(b"ST7365P_565_37", true, 37_500_000, true, true),
    profile(b"ST7365P_565_75", true, 75_000_000, true, true),
];

struct Panel {
    spi: u32,
    dc: u32,
    reset: u32,
    cells: [u8; COLS * ROWS],
    x: usize,
    y: usize,
    escape: u8,
    restore: bool,
    scroll: usize,
    pending_scroll: usize,
    dirty: [u64; ROWS],
    profile: usize,
    /// Stream profiles leave CS asserted between transfers so the tail of
    /// one transfer overlaps the application's next band.
    selected: core::cell::Cell<bool>,
}

static mut PANEL: Panel = Panel {
    spi: 0,
    dc: 0,
    reset: 0,
    cells: [0; COLS * ROWS],
    x: 0,
    y: 0,
    escape: 0,
    restore: false,
    scroll: 0,
    pending_scroll: 0,
    dirty: [0; ROWS],
    profile: 0,
    selected: core::cell::Cell::new(false),
};

// ILI9488 configuration adapted from KotoOS lcd.rs, a4bf729d, MIT.
// Copyright (c) 2026 Siska-Tech Lab. See KOTOOS-LICENSE-MIT in SDK.
const INIT_SEQUENCE: &[(u8, &[u8])] = &[
    (
        0xe0,
        &[
            0, 3, 9, 8, 0x16, 0x0a, 0x3f, 0x78, 0x4c, 9, 0x0a, 8, 0x16, 0x1a, 0x0f,
        ],
    ),
    (
        0xe1,
        &[
            0, 0x16, 0x19, 3, 0x0f, 5, 0x32, 0x45, 0x46, 4, 0x0e, 0x0d, 0x35, 0x37, 0x0f,
        ],
    ),
    (0xc0, &[0x17, 0x15]),
    (0xc1, &[0x41]),
    (0xc5, &[0, 0x12, 0x80]),
    (0x36, &[0x48]),
    (0x3a, &[0x66]),
    (0xb0, &[0]),
    (0xb1, &[0xa0]),
    (0x21, &[]),
    (0xb4, &[2]),
    (0xb6, &[2, 2, 0x3b]),
    (0xb7, &[0xc6]),
    (0xe9, &[0]),
    (0xf7, &[0xa9, 0x51, 0x2c, 0x82]),
];

// Adapted from zeptoforth st7365p_8_common.fs, 0c9a53b3, MIT.
// Copyright (c) 2023-2025 Travis Bemann. See ZEPTOFORTH-LICENSE-MIT.
// DBI pixel format 6 selects RGB666 instead of the reference's RGB565.
const ST7365P_INIT: &[(u8, &[u8])] = &[
    (0xf0, &[0xc3]),
    (0xf0, &[0x96]),
    (0x36, &[0x48]),
    (0x3a, &[0x66]),
    (0xb1, &[0xa0]),
    (0xb4, &[0]),
    (0xb7, &[0xc6]),
    (0xb9, &[2, 0xe0]),
    (0xc0, &[0x80, 6]),
    (0xc1, &[0x15]),
    (0xc2, &[0xa7]),
    (0xc5, &[4]),
    (0xe8, &[0x40, 0x8a, 0, 0, 0x29, 0x19, 0xaa, 0x33]),
    (
        0xe0,
        &[
            0xf0, 6, 0x0f, 5, 4, 0x20, 0x37, 0x33, 0x4c, 0x37, 0x13, 0x14, 0x2b, 0x31,
        ],
    ),
    (
        0xe1,
        &[
            0xf0, 0x11, 0x1b, 0x11, 0x0f, 0x0a, 0x37, 0x43, 0x4c, 0x37, 0x13, 0x13, 0x2c, 0x32,
        ],
    ),
    (0xf0, &[0xc3]),
    (0xf0, &[0x96]),
    (0x21, &[]),
    (0x35, &[0]),
];

/// Request prefix ahead of a stream payload: version, SPI and D/C tokens, flags.
const STREAM_PREFIX: usize = 11;

impl Panel {
    fn profile(&self) -> &'static Profile {
        &PROFILES[self.profile]
    }

    /// SPI_SELECT also fences an in-flight stream tail in the Core.
    fn select(&self, host: &Host<'_>, active: bool) -> Result<(), i32> {
        host.io(io::SPI_SELECT, self.spi, &[u8::from(active)], &mut [])?;
        self.selected.set(active);
        Ok(())
    }

    /// Send `buffer[at..at + len]` through the Core stream. The prefix is
    /// written in place just before the payload; the Core copies the payload
    /// into its own staging before returning, so the caller may reuse it.
    fn stream(&self, host: &Host<'_>, buffer: &mut [u8], at: usize, len: usize, flags: u8) -> Result<(), i32> {
        let prefix = &mut buffer[at - STREAM_PREFIX..at];
        prefix[..2].copy_from_slice(&io::VERSION);
        prefix[2..6].copy_from_slice(&self.spi.to_le_bytes());
        prefix[6..10].copy_from_slice(&self.dc.to_le_bytes());
        prefix[10] = flags;
        check(host.call(io::SPI_STREAM, &buffer[at - STREAM_PREFIX..at + len], &mut []))
    }

    fn stream_command(&self, host: &Host<'_>, command: u8, args: &[u8]) -> Result<(), i32> {
        let mut request = [0; STREAM_PREFIX + 5];
        request[STREAM_PREFIX] = command;
        request[STREAM_PREFIX + 1..STREAM_PREFIX + 1 + args.len()].copy_from_slice(args);
        self.stream(host, &mut request, STREAM_PREFIX, 1 + args.len(), io::STREAM_COMMAND)
    }

    fn gpio(&self, host: &Host<'_>, token: u32, high: bool) -> Result<(), i32> {
        host.io(io::GPIO_WRITE, token, &[u8::from(high)], &mut [])
    }

    fn send(&self, host: &Host<'_>, bytes: &[u8]) -> Result<(), i32> {
        for part in bytes.chunks(96) {
            host.io(io::SPI_WRITE, self.spi, part, &mut [])?;
        }
        Ok(())
    }

    fn command(&self, host: &Host<'_>, command: u8, args: &[u8]) -> Result<(), i32> {
        self.gpio(host, self.dc, false)?;
        self.send(host, &[command])?;
        self.gpio(host, self.dc, true)?;
        self.send(host, args)
    }

    fn transaction(
        &self,
        host: &Host<'_>,
        work: impl FnOnce() -> Result<(), i32>,
    ) -> Result<(), i32> {
        self.select(host, true)?;
        let result = work();
        result.and(self.select(host, false))
    }

    fn cmd(&self, host: &Host<'_>, command: u8, args: &[u8]) -> Result<(), i32> {
        self.select(host, true)?;
        let result = self.command(host, command, args);
        result.and(self.select(host, false))
    }

    fn init(&mut self, host: &Host<'_>) -> Result<(), i32> {
        // Only the manually named binding wins. No SPI read or panel probe.
        // The first IO.SYS name found selects panel, clock and transport.
        let mut chosen = None;
        for (index, candidate) in PROFILES.iter().enumerate() {
            match host.acquire(candidate.name) {
                Ok(token) => {
                    self.spi = token;
                    chosen = Some(index);
                    break;
                }
                Err(NO_RESOURCE) => {}
                Err(error) => return Err(error),
            }
        }
        self.profile = chosen.ok_or(NO_RESOURCE)?;
        let profile = self.profile();
        let st7365p = profile.st7365p;
        self.dc = host.acquire(b"LCD_DC")?;
        self.reset = host.acquire(b"LCD_RESET")?;
        self.gpio(host, self.reset, true)?;
        delay(host, 5_000)?;
        self.gpio(host, self.reset, false)?;
        delay(host, 10_000)?;
        self.gpio(host, self.reset, true)?;
        delay(host, 200_000)?;
        // Probe controller IDs (0x04 RDDID and 0xD3 RDID4) at low speed before raising SCK.
        let _ = host.io(io::SPI_FREQUENCY, self.spi, &1_000_000u32.to_le_bytes(), &mut []);
        for cmd in [0x04u8, 0xd3u8] {
            let _ = self.transaction(host, || {
                self.gpio(host, self.dc, false)?;
                let mut rx = [0u8; 1];
                host.io(io::SPI_EXCHANGE, self.spi, &[cmd], &mut rx)?;
                self.gpio(host, self.dc, true)?;
                for _ in 0..4 {
                    host.io(io::SPI_EXCHANGE, self.spi, &[0], &mut rx)?;
                }
                Ok(())
            });
        }
        host.io(
            io::SPI_FREQUENCY,
            self.spi,
            &profile.hz.to_le_bytes(),
            &mut [],
        )?;
        if st7365p {
            self.cmd(host, 0x01, &[])?;
            delay(host, 150_000)?;
            self.cmd(host, 0x11, &[])?;
            delay(host, 500_000)?;
        }
        let commands = if st7365p { ST7365P_INIT } else { INIT_SEQUENCE };
        for &(command, args) in commands {
            // COLMOD 0x55: DBI 16-bit, as in the zeptoforth reference.
            let args = if profile.rgb565 && command == 0x3a { &[0x55][..] } else { args };
            self.cmd(host, command, args)?;
        }
        self.cmd(host, 0x11, &[])?;
        delay(host, 120_000)?;
        self.cmd(host, 0x29, &[])?;
        delay(host, 120_000)?;
        // Define vertical scroll area: TFA=0, VSA=320, BFA=160 (total 480 GRAM rows).
        self.cmd(host, 0x33, &[0x00, 0x00, 0x01, 0x40, 0x00, 0xa0])?;
        self.cmd(host, 0x37, &[0x00, 0x00])?;
        self.scroll = 0;
        self.pending_scroll = 0;
        self.restore = true;
        Ok(())
    }

    fn set_scroll(&mut self, host: &Host<'_>, row: usize) -> Result<(), i32> {
        self.scroll = row % ROWS;
        let line = ((self.scroll * CHAR_H) as u16).to_be_bytes();
        self.cmd(host, 0x37, &line)
    }

    fn window(&self, host: &Host<'_>, [x, y, width, height]: [u16; 4]) -> Result<(), i32> {
        let extent = |start: u16, size: u16| {
            let [a, b] = start.to_be_bytes();
            let [c, d] = (start + size - 1).to_be_bytes();
            [a, b, c, d]
        };
        if self.profile().stream {
            // Each command waits for the previous pixel tail before D/C drops.
            self.stream_command(host, 0x2a, &extent(x, width))?;
            self.stream_command(host, 0x2b, &extent(y, height))?;
            return self.stream_command(host, 0x2c, &[]);
        }
        self.command(host, 0x2a, &extent(x, width))?;
        self.command(host, 0x2b, &extent(y, height))?;
        self.command(host, 0x2c, &[])
    }

    fn transfer(&self, host: &Host<'_>, packet: &mut [u8]) -> Result<(), i32> {
        let half = |i| u16::from_le_bytes([packet[i], packet[i + 1]]);
        let rect = [half(12), half(14), half(16), half(18)];
        let [x, y, width, height] = rect;
        let stride = u32::from_le_bytes(packet[20..24].try_into().unwrap()) as usize;
        let row = usize::from(width) * 2;
        if width == 0
            || height == 0
            || x.checked_add(width).is_none_or(|v| v > SIZE)
            || y.checked_add(height).is_none_or(|v| v > SIZE)
            || stride < row
            || (usize::from(height) - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(row + wire::HEADER))
                != Some(packet.len())
        {
            return Err(INVALID);
        }
        let profile = self.profile();
        if profile.stream {
            // CS stays asserted and the last chunk may still be on the wire
            // when this returns; Present, STOP and the terminal fence it.
            if !self.selected.get() {
                self.select(host, true)?;
            }
            let flags = if profile.rgb565 { io::STREAM_RGB565 } else { io::STREAM_RGB666 };
            if height == 1 {
                // The window runs to the bottom of the panel: the Core sends the
                // rows that follow with the same span itself, and only the Core
                // knows how many it has sent. So a row that comes here never
                // continues an earlier one.
                self.window(host, [x, y, width, SIZE - y])?;
                return self.stream(host, packet, wire::HEADER, row, flags);
            }
            self.window(host, rect)?;
            if stride == row {
                // Contiguous rows: the whole band (at most 640 B) in one call.
                let len = row * usize::from(height);
                return self.stream(host, packet, wire::HEADER, len, flags);
            }
            for line in 0..usize::from(height) {
                self.stream(host, packet, wire::HEADER + line * stride, row, flags)?;
            }
            return Ok(());
        }
        self.transaction(host, || {
            self.window(host, rect)?;
            let mut converted = [0; 96];
            for line in 0..usize::from(height) {
                let offset = wire::HEADER + line * stride;
                for chunk in packet[offset..offset + row].chunks(64) {
                    for (input, output) in chunk.chunks_exact(2).zip(converted.chunks_exact_mut(3))
                    {
                        output.copy_from_slice(&rgb666::encode([input[0], input[1]]));
                    }
                    self.send(host, &converted[..chunk.len() / 2 * 3])?;
                }
            }
            Ok(())
        })
    }

    fn glyph_bits(cell: u8, row: usize) -> u8 {
        if (b' '..=b'~').contains(&cell) {
            FONT[usize::from(cell - b' ') * 8 + row]
        } else {
            0
        }
    }

    fn draw(&self, host: &Host<'_>, x: usize, y: usize, count: usize, full_width: bool) -> Result<(), i32> {
        let py = ((self.scroll + y) % ROWS * CHAR_H) as u16;
        let profile = self.profile();
        if profile.stream {
            let flags = if profile.rgb565 { io::STREAM_RGB565 } else { io::STREAM_RGB666 };
            let (win_x, win_w, left_pad) = if full_width {
                (0u16, SIZE, usize::from(X_OFF))
            } else {
                (X_OFF + (x * CHAR_W) as u16, (count * CHAR_W) as u16, 0usize)
            };
            let row_bytes = usize::from(win_w) * 2;
            let packet = unsafe { &mut *core::ptr::addr_of_mut!(WORKER_PACKET) };
            self.transaction(host, || {
                self.window(host, [win_x, py, win_w, CHAR_H as u16])?;
                for r in 0..CHAR_H {
                    let pixels = &mut packet[wire::HEADER..wire::HEADER + row_bytes];
                    if full_width {
                        pixels.fill(0);
                    }
                    let mut pos = left_pad * 2;
                    for &cell in &self.cells[y * COLS + x..y * COLS + x + count] {
                        let bits = Self::glyph_bits(cell, r);
                        for col in 0..CHAR_W {
                            let v = if bits & (1 << col) == 0 { 0x00 } else { 0xff };
                            pixels[pos] = v;
                            pixels[pos + 1] = v;
                            pos += 2;
                        }
                    }
                    self.stream(host, packet, wire::HEADER, row_bytes, flags)?;
                }
                Ok(())
            })?;
            return Ok(());
        }
        // Polled fallback path (M4.1 profiles).
        let (depth, on) = if profile.rgb565 { (2, 0xff) } else { (3, 0xfc) };
        let win_x = X_OFF + (x * CHAR_W) as u16;
        let win_w = (count * CHAR_W) as u16;
        self.transaction(host, || {
            self.window(host, [win_x, py, win_w, CHAR_H as u16])?;
            let mut rgb = [0; 96];
            for r in 0..CHAR_H {
                for cells in self.cells[y * COLS + x..y * COLS + x + count].chunks(4) {
                    for (&cell, glyph) in cells.iter().zip(rgb.chunks_exact_mut(CHAR_W * depth)) {
                        let bits = Self::glyph_bits(cell, r);
                        for (column, pixel) in glyph.chunks_exact_mut(depth).enumerate() {
                            pixel.fill(if bits & (1 << column) == 0 { 0 } else { on });
                        }
                    }
                    self.send(host, &rgb[..cells.len() * CHAR_W * depth])?;
                }
            }
            Ok(())
        })
    }

    fn redraw(&self, host: &Host<'_>) -> Result<(), i32> {
        for y in 0..ROWS {
            self.draw(host, 0, y, COLS, true)?;
        }
        Ok(())
    }

    fn newline(&mut self) {
        self.x = 0;
        if self.y + 1 == ROWS {
            self.cells.copy_within(COLS.., 0);
            self.cells[COLS * (ROWS - 1)..].fill(0);
            if self.profile().stream && !self.restore {
                self.dirty.copy_within(1.., 0);
                self.dirty[ROWS - 1] = (1u64 << COLS) - 1;
                self.pending_scroll += 1;
                if self.pending_scroll >= ROWS {
                    self.restore = true;
                }
            } else {
                self.restore = true;
            }
        } else {
            self.y += 1;
        }
    }

    fn terminal(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.cells.fill(0);
            (self.x, self.y, self.escape) = (0, 0, 0);
            self.restore = true;
        }
        for &byte in bytes {
            self.escape = match (self.escape, byte) {
                (_, 27) => 1,
                (1, b'[') => 2,
                (2, b'2') => 3,
                (2, b'H') => {
                    (self.x, self.y) = (0, 0);
                    0
                }
                (3, b'J') => {
                    self.cells.fill(0);
                    self.restore = true;
                    0
                }
                (0, b'\r') => {
                    self.x = 0;
                    0
                }
                (0, b'\n') => {
                    self.newline();
                    0
                }
                (0, 8) => {
                    self.x = self.x.saturating_sub(1);
                    self.cells[self.y * COLS + self.x] = 0;
                    self.dirty[self.y] |= 1 << self.x;
                    0
                }
                // The font is ASCII. U+02B3, the raised r of the product's
                // name, is the one other letter the Core prints.
                (0, 0xca) => 4,
                (0, b' '..=b'~') | (4, 0xb3) => {
                    let byte = if byte == 0xb3 { b'r' } else { byte };
                    if self.x == COLS {
                        self.newline();
                    }
                    self.cells[self.y * COLS + self.x] = byte;
                    self.dirty[self.y] |= 1 << self.x;
                    self.x += 1;
                    0
                }
                _ => 0,
            };
        }
    }

    fn flush(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.restore {
            self.pending_scroll = 0;
            if self.scroll != 0 {
                self.set_scroll(host, 0)?;
            }
            self.redraw(host)?;
            self.restore = false;
        } else {
            if self.pending_scroll != 0 {
                let next = (self.scroll + self.pending_scroll) % ROWS;
                self.pending_scroll = 0;
                self.set_scroll(host, next)?;
            }
            for y in 0..ROWS {
                let dirty = self.dirty[y];
                if dirty != 0 {
                    let x = dirty.trailing_zeros() as usize;
                    let end = (64 - dirty.leading_zeros() as usize).min(COLS);
                    self.draw(host, x, y, end - x, x == 0 && end == COLS)?;
                }
            }
        }
        self.dirty.fill(0);
        Ok(())
    }
}

fn delay(host: &Host<'_>, us: u64) -> Result<(), i32> {
    let deadline = host.now()?.saturating_add(us);
    while host.now()? < deadline {
        core::hint::spin_loop();
    }
    Ok(())
}

static mut WORKER_PACKET: [u8; wire::WORKER_BYTES] = [0; wire::WORKER_BYTES];

pub fn entry(host: &Host<'_>, op: u32, arg: u32) -> Result<i32, i32> {
    let panel = unsafe { &mut *core::ptr::addr_of_mut!(PANEL) };
    match (op, arg) {
        (INIT, _) => panel.init(host)?,
        (STOP | DEINIT, _) => {
            let _ = panel.select(host, false);
            let spi = host.release(&mut panel.spi);
            let dc = host.release(&mut panel.dc);
            spi.and(dc).and(host.release(&mut panel.reset))?;
        }
        (IPC, wire::WORKER_PROBE) => return Ok(wire::WORKER_PICOCALC_RGB),
        (IPC, wire::WORKER_TURN) => {
            let packet = unsafe { &mut *core::ptr::addr_of_mut!(WORKER_PACKET) };
            let count = host.call(wire::WORKER, &[], packet);
            return match count {
                0 => Ok(0),
                1 if packet[0] == 1 => Ok(2),
                n if (wire::HEADER..=packet.len()).contains(&(n as usize)) => {
                    match packet[2] {
                        wire::TRANSFER => {
                            if panel.scroll != 0 {
                                panel.set_scroll(host, 0)?;
                            }
                            panel.transfer(host, &mut packet[..n as usize])?;
                        }
                        // Stream profiles: Present completes once every pixel
                        // has left the controller (DMA completion fence).
                        wire::PRESENT if n as usize == wire::HEADER => {
                            if panel.selected.get() {
                                panel.select(host, false)?;
                            }
                        }
                        _ => return Ok(3),
                    }
                    Ok(1)
                }
                _ => Err(IO),
            };
        }
        (IPC, wire::WORKER_STOP) => {
            let mut generation = [0; 4];
            if host.call(wire::WORKER, &[], &mut generation) != 4 {
                return Err(IO);
            }
            panel.select(host, false)?;
            panel.restore = true;
            check(host.call(wire::WORKER_ACK, &generation, &mut []))?;
        }
        (IPC, wire::WORKER_TERMINAL) => {
            let mut bytes = [0; 64];
            let count = host.call(wire::WORKER, &[], &mut bytes);
            if !(0..=64).contains(&count) {
                return Err(IO);
            }
            panel.terminal(&bytes[..count as usize]);
        }
        (IPC, wire::WORKER_TERMINAL_FLUSH) => panel.flush(host)?,
        _ => {}
    }
    Ok(0)
}
