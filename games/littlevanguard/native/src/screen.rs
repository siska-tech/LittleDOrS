use crate::{Host, word};
use littledors_sdk::{BUSY, IO, UNSUPPORTED, display as wire};
use littlevanguard::{Game, HEIGHT, PANEL_HEIGHT as SIDE, PANEL_TOP as TOP, WIDTH, render};

const EMPTY: wire::Rect = rect(0, 0, 0);
const FRAME: wire::Rect = rect(TOP, WIDTH, HEIGHT);
const PANEL: wire::Rect = rect(0, SIDE, SIDE);
const COLOR: u8 = wire::Format::Rgb565 as u8;
const STRIDE: u32 = (WIDTH * 2) as u32;

const fn rect(y: usize, width: usize, height: usize) -> wire::Rect {
    wire::Rect {
        x: 0,
        y: y as u16,
        width: width as u16,
        height: height as u16,
    }
}

// Request header followed by a little-endian RGB565 row. The foreground
// dispatch copies payload before returning a ticket. No app DMA pointers.
#[repr(C)]
struct RowPacket {
    header: [u8; wire::HEADER],
    pixels: [u16; WIDTH],
}
const _: () = assert!(core::mem::size_of::<RowPacket>() == wire::HEADER + WIDTH * 2);
const _: () = assert!(cfg!(target_endian = "little") && WIDTH * 2 <= wire::MAX_TRANSFER);

impl RowPacket {
    const EMPTY: Self = Self {
        header: [0; wire::HEADER],
        pixels: [0; WIDTH],
    };

    fn bytes(&self) -> &[u8] {
        // repr(C), plain integer fields and the asserted absence of padding.
        unsafe {
            core::slice::from_raw_parts(
                core::ptr::from_ref(self).cast(),
                core::mem::size_of::<Self>(),
            )
        }
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    Rows { next: usize, end: usize },
    Present,
    Fence,
}

pub struct Display {
    lease: u32,
    ticket: u32,
    phase: Phase,
    full_panel: bool,
    previous_revision: Option<u32>,
    revision: u32,
    prepared: bool,
    packet: RowPacket,
}

impl Display {
    pub const fn new() -> Self {
        Self {
            lease: 0,
            ticket: 0,
            phase: Phase::Idle,
            full_panel: true,
            previous_revision: None,
            revision: 0,
            prepared: false,
            packet: RowPacket::EMPTY,
        }
    }

    pub fn acquire(&mut self, host: &Host<'_>) -> Result<(), i32> {
        if self.lease != 0 {
            return Ok(());
        }
        let caps = call(host, &wire::header(wire::QUERY, 0, 0, 0, EMPTY, 0))?;
        if caps[3] != COLOR
            || caps[8..12] != [64, 1, 64, 1]
            || u16::from_le_bytes([caps[16], caps[17]]) < STRIDE as u16
            || caps[18] & 1 == 0
        {
            return Err(UNSUPPORTED);
        }
        self.lease = require_token(word(
            &call(host, &wire::header(wire::ACQUIRE, 0, 0, 0, EMPTY, 0))?,
            8,
        ))?;
        Ok(())
    }

    pub fn idle(&self) -> bool {
        matches!(self.phase, Phase::Idle)
    }

    pub fn begin(&mut self, game: &Game) {
        self.revision = game.panel_revision();
        self.full_panel = self.previous_revision != Some(self.revision);
        let (next, end) = if self.full_panel {
            (0, SIDE)
        } else {
            (TOP, TOP + HEIGHT)
        };
        self.phase = Phase::Rows { next, end };
    }

    fn landed(&mut self, host: &Host<'_>, kind: wire::Kind) -> Result<bool, i32> {
        if self.ticket == 0 {
            return Ok(true);
        }
        let request = wire::header(wire::POLL, kind as u8, self.lease, self.ticket, EMPTY, 0);
        match call(host, &request) {
            Ok(answer) if answer[3] == wire::Outcome::Complete as u8 => {
                self.ticket = 0;
                Ok(true)
            }
            Ok(answer) if answer[3] == 0 => Ok(false),
            Err(BUSY) => Ok(false),
            Ok(_) => Err(IO),
            Err(error) => Err(error),
        }
    }

    pub fn pump(&mut self, host: &Host<'_>, game: &Game) -> Result<bool, i32> {
        // Bound a cooperative turn even when all fences complete immediately.
        for _ in 0..12 {
            match self.phase {
                Phase::Idle => return Ok(false),
                Phase::Rows { next, end } => {
                    if next == end {
                        if !self.landed(host, wire::Kind::Transfer)? {
                            return Ok(false);
                        }
                        self.phase = Phase::Present;
                        continue;
                    }
                    // Compose the next row while the worker transmits the previous.
                    if !self.prepared {
                        if (TOP..TOP + HEIGHT).contains(&next) {
                            render::row(game, next - TOP, &mut self.packet.pixels);
                        } else {
                            render::panel_row(game, next, &mut self.packet.pixels);
                        }
                        self.packet.header = wire::header(
                            wire::TRANSFER,
                            COLOR,
                            self.lease,
                            0,
                            rect(next, WIDTH, 1),
                            STRIDE,
                        );
                        self.prepared = true;
                    }
                    if !self.landed(host, wire::Kind::Transfer)? {
                        return Ok(false);
                    }
                    match call(host, self.packet.bytes()) {
                        Ok(answer) => self.ticket = require_token(word(&answer, 4))?,
                        Err(BUSY) => return Ok(false),
                        Err(error) => return Err(error),
                    }
                    self.prepared = false;
                    self.phase = Phase::Rows {
                        next: next + 1,
                        end,
                    };
                }
                Phase::Present => {
                    let area = if self.full_panel { PANEL } else { FRAME };
                    let request = wire::header(wire::PRESENT, 0, self.lease, 0, area, 0);
                    match call(host, &request) {
                        Ok(answer) => self.ticket = require_token(word(&answer, 4))?,
                        Err(BUSY) => return Ok(false),
                        Err(error) => return Err(error),
                    }
                    self.phase = Phase::Fence;
                }
                Phase::Fence => {
                    if !self.landed(host, wire::Kind::Present)? {
                        return Ok(false);
                    }
                    self.previous_revision = Some(self.revision);
                    self.phase = Phase::Idle;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn release(&mut self, host: &Host<'_>) {
        if self.lease != 0 {
            let request = wire::header(wire::STOP, 0, self.lease, 0, EMPTY, 0);
            let _ = call(host, &request);
            self.lease = 0;
        }
    }
}

fn call(host: &Host<'_>, request: &[u8]) -> Result<[u8; wire::RESPONSE], i32> {
    let response: [u8; wire::RESPONSE] = host.exchange(wire::DISPATCH, request)?;
    if response[..3] == request[..3] {
        Ok(response)
    } else {
        Err(IO)
    }
}

fn require_token(token: u32) -> Result<u32, i32> {
    if token == 0 { Err(IO) } else { Ok(token) }
}
