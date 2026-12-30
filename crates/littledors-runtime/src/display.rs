//! Single-display cooperative supervisor. Backend work runs outside this type.
use crate::io_timer::Tickets;
use crate::lifecycle::{Lifecycle, Session, State};
use littledors_sdk::display::{Caps, Fence, Format, Handle, Kind, MAX_TRANSFER, Outcome, Rect};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, NOT_FOUND};

struct Request {
    fence: Fence,
    rect: Rect,
    stride: u32,
    length: usize,
    issued: bool,
    cancel: bool,
    result: Option<Outcome>,
}

pub struct Work<'a> {
    pub fence: Fence,
    pub rect: Rect,
    pub stride: u32,
    pub bytes: &'a [u8],
}

/// Supervisors must remain alive across disconnect/reconnect. Backend code must
/// not retain a pointer to Work bytes beyond the borrow.
pub struct Display {
    id: u32,
    caps: Caps,
    life: Lifecycle,
    tickets: Tickets,
    online: bool,
    request: Option<Request>,
    staging: [u8; MAX_TRANSFER],
}

impl Display {
    pub const fn new(id: u32, caps: Caps) -> Self {
        Self {
            id,
            caps,
            life: Lifecycle::new(),
            tickets: Tickets::new(),
            online: true,
            request: None,
            staging: [0; MAX_TRANSFER],
        }
    }

    pub fn capabilities(&self) -> Caps {
        self.caps
    }

    pub fn state(&self) -> State {
        self.life.state()
    }

    pub fn acquire(&mut self, owner: u32) -> Result<Handle, i32> {
        if owner == 0 || self.id == 0 {
            return Err(INVALID);
        }
        if !self.online {
            return Err(IO);
        }
        let session = self.life.begin(owner)?;
        self.life.ready(session);
        Ok(Handle {
            display: self.id,
            owner,
            generation: session.generation,
        })
    }

    fn running(&self, handle: Handle) -> Result<(), i32> {
        if handle.display == self.id && self.life.state() == State::Running(session(handle)) {
            Ok(())
        } else {
            Err(NOT_FOUND)
        }
    }

    pub fn transfer(
        &mut self,
        handle: Handle,
        format: Format,
        rect: Rect,
        stride: u32,
        source: &[u8],
        offset: usize,
    ) -> Result<Fence, i32> {
        self.running(handle)?;
        let length = self.caps.layout(format, rect, stride)?;
        let end = offset.checked_add(length).ok_or(INVALID)?;
        let bytes = source.get(offset..end).ok_or(INVALID)?;
        let fence = self.enqueue(handle, Kind::Transfer, rect, stride, length)?;
        self.staging[..length].copy_from_slice(bytes);
        Ok(fence)
    }

    pub fn present(&mut self, handle: Handle, rect: Rect) -> Result<Fence, i32> {
        self.running(handle)?;
        self.caps.check_present(rect)?;
        self.enqueue(handle, Kind::Present, rect, 0, 0)
    }

    fn enqueue(
        &mut self,
        handle: Handle,
        kind: Kind,
        rect: Rect,
        stride: u32,
        length: usize,
    ) -> Result<Fence, i32> {
        if self.request.is_some() {
            return Err(BUSY);
        }
        let ticket = self.tickets.allocate().ok_or(NO_RESOURCE)?;
        let fence = Fence {
            handle,
            ticket,
            kind,
        };
        self.request = Some(Request {
            fence,
            rect,
            stride,
            length,
            issued: false,
            cancel: false,
            result: None,
        });
        Ok(fence)
    }

    pub fn take_work(&mut self) -> Option<Work<'_>> {
        if !matches!(self.life.state(), State::Running(_)) {
            return None;
        }
        let request = self.request.as_mut()?;
        if request.issued || request.result.is_some() {
            return None;
        }
        request.issued = true;
        Some(Work {
            fence: request.fence,
            rect: request.rect,
            stride: request.stride,
            bytes: &self.staging[..request.length],
        })
    }

    fn request(&mut self, caller: u32, fence: Fence) -> Result<&mut Request, i32> {
        if caller != fence.handle.owner {
            return Err(NOT_FOUND);
        }
        self.running(fence.handle)?;
        self.request
            .as_mut()
            .filter(|request| request.fence == fence)
            .ok_or(NOT_FOUND)
    }

    /// Poll consumes a terminal result. A pending poll leaves the slot reserved.
    pub fn poll(&mut self, caller: u32, fence: Fence) -> Result<Option<Outcome>, i32> {
        let outcome = self.request(caller, fence)?.result;
        if outcome.is_some() {
            self.request = None;
        }
        Ok(outcome)
    }

    pub fn cancel(&mut self, caller: u32, fence: Fence) -> Result<(), i32> {
        let request = self.request(caller, fence)?;
        if request.result.is_some() {
            return Err(BUSY);
        }
        request.cancel = true;
        if !request.issued {
            request.result = Some(Outcome::Cancelled);
        }
        Ok(())
    }

    /// Trusted worker entry. True while the issued command should be cancelled.
    pub fn cancellation_requested(&mut self, fence: Fence) -> bool {
        self.request(fence.handle.owner, fence)
            .is_ok_and(|request| request.issued && request.cancel && request.result.is_none())
    }

    /// Trusted worker entry. Every outcome, including failure and cancellation,
    /// requires the worker to have stopped using the job and its buffers.
    pub fn complete(&mut self, fence: Fence, outcome: Outcome) -> Result<(), i32> {
        let request = self.request(fence.handle.owner, fence)?;
        if !request.issued
            || request.result.is_some()
            || (outcome == Outcome::Cancelled && !request.cancel)
        {
            return Err(INVALID);
        }
        request.result = Some(outcome);
        Ok(())
    }

    pub fn stop(&mut self, handle: Handle) -> Result<(), i32> {
        self.running(handle)?;
        self.life.stop(session(handle));
        Ok(())
    }

    pub fn retire(&mut self, owner: u32) -> Option<Handle> {
        let State::Running(active) = self.life.state() else {
            return None;
        };
        if active.owner != owner {
            return None;
        }
        self.life.stop(active);
        Some(Handle {
            display: self.id,
            owner,
            generation: active.generation,
        })
    }

    pub fn connection(&mut self, online: bool) -> Option<Handle> {
        self.online = online;
        if !online && let State::Running(active) = self.life.state() {
            return self.retire(active.owner);
        }
        None
    }

    /// Trusted supervisor entry. The callback must release backend reservations
    /// only after proving quiescence. False keeps the staging and blocks acquire.
    pub fn stopped(
        &mut self,
        handle: Handle,
        release_if_quiet: impl FnOnce() -> bool,
    ) -> Result<(), i32> {
        if handle.display != self.id || self.life.state() != State::Stopping(session(handle)) {
            return Err(NOT_FOUND);
        }
        let quiet = release_if_quiet();
        self.life.stopped(session(handle), quiet);
        if !quiet {
            return Err(BUSY);
        }
        self.request = None;
        self.staging.fill(0);
        Ok(())
    }
}

fn session(handle: Handle) -> Session {
    Session {
        owner: handle.owner,
        generation: handle.generation,
    }
}

impl Display {
    /// The transport supplies the authenticated caller and prevalidated slices.
    /// Input and output must be disjoint at the transport boundary.
    pub fn dispatch(&mut self, caller: u32, input: &[u8], output: &mut [u8]) -> Result<(), i32> {
        use littledors_sdk::UNSUPPORTED;
        use littledors_sdk::display as wire;

        let header = input.get(..wire::HEADER).ok_or(INVALID)?;
        let op = header[2];
        let palette = matches!(op, wire::PALETTE_QUERY | wire::PALETTE_SET);
        let version = if palette {
            wire::PALETTE_VERSION
        } else {
            wire::VERSION
        };
        if header[..2] != version || (palette && self.caps.format != Format::Index4) {
            return Err(UNSUPPORTED);
        }
        if caller == 0 || output.len() != wire::RESPONSE {
            return Err(INVALID);
        }
        let [op, tag] = [header[2], header[3]];
        let word = |i| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
        let half = |i| u16::from_le_bytes(header[i..i + 2].try_into().unwrap());
        let handle = Handle {
            display: self.id,
            owner: caller,
            generation: word(4),
        };
        let ticket = word(8);
        let rect = Rect {
            x: half(12),
            y: half(14),
            width: half(16),
            height: half(18),
        };
        let stride = word(20);
        let body = &input[wire::HEADER..];
        let empty_rect = header[12..24] == [0; 12];
        if !matches!(op, wire::TRANSFER | wire::PALETTE_SET) && !body.is_empty() {
            return Err(INVALID);
        }

        let mut response = [0; wire::RESPONSE];
        response[..4].copy_from_slice(&[version[0], version[1], op, 0]);
        match op {
            wire::QUERY | wire::ACQUIRE if header[3..] == [0; wire::HEADER - 3] => {
                response[4..8].copy_from_slice(&self.id.to_le_bytes());
                if op == wire::ACQUIRE {
                    response[8..12]
                        .copy_from_slice(&self.acquire(caller)?.generation.to_le_bytes());
                } else {
                    response[3] = self.caps.format as u8;
                    let (cw, ch) = self.caps.cell_pixels.unwrap_or_default();
                    let fields = [
                        self.caps.width,
                        self.caps.height,
                        cw,
                        ch,
                        self.caps.max_bytes,
                        u16::from(self.caps.partial),
                    ];
                    for (bytes, value) in
                        response[8..].as_chunks_mut::<2>().0.iter_mut().zip(fields)
                    {
                        bytes.copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
            wire::PALETTE_QUERY if header[3..] == [0; wire::HEADER - 3] => {
                response[3] = 16;
                response[4] = 12;
            }
            wire::PALETTE_SET if tag == 0 && ticket == 0 && empty_rect => {
                self.running(handle)?;
                if body.len() != wire::PALETTE_BYTES
                    || body.chunks_exact(2).any(|entry| entry[1] > 0x0f)
                {
                    return Err(INVALID);
                }
                let fence = self.enqueue(handle, Kind::Palette, rect, 0, body.len())?;
                self.staging[..body.len()].copy_from_slice(body);
                response[3] = fence.kind as u8;
                response[4..8].copy_from_slice(&fence.ticket.to_le_bytes());
            }
            wire::TRANSFER | wire::PRESENT if ticket == 0 => {
                let fence = if op == wire::TRANSFER {
                    self.running(handle)?;
                    let format = Format::try_from(tag)?;
                    if self.caps.layout(format, rect, stride)? != body.len() {
                        return Err(INVALID);
                    }
                    self.transfer(handle, format, rect, stride, body, 0)?
                } else {
                    if tag != 0 || stride != 0 {
                        return Err(INVALID);
                    }
                    self.present(handle, rect)?
                };
                response[3] = fence.kind as u8;
                response[4..8].copy_from_slice(&fence.ticket.to_le_bytes());
            }
            wire::POLL | wire::CANCEL if empty_rect => {
                let kind = match tag {
                    1 => Kind::Transfer,
                    2 => Kind::Present,
                    3 if self.caps.format == Format::Index4 => Kind::Palette,
                    _ => return Err(INVALID),
                };
                let fence = Fence {
                    handle,
                    ticket,
                    kind,
                };
                if op == wire::POLL {
                    response[3] = self.poll(caller, fence)?.map_or(0, |outcome| outcome as u8);
                } else {
                    self.cancel(caller, fence)?;
                }
            }
            wire::STOP if tag == 0 && ticket == 0 && empty_rect => self.stop(handle)?,
            wire::QUERY..=wire::PALETTE_SET => return Err(INVALID),
            _ => return Err(UNSUPPORTED),
        }
        output.copy_from_slice(&response);
        Ok(())
    }
}
