//! Fixed-capacity single-foreground router. All transfer storage is owned by the router.

use crate::{
    io_timer::Tickets,
    lifecycle::{Lifecycle, Session, State},
};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, NOT_FOUND, UNSUPPORTED, terminal as wire};

const PORTS: usize = 2;
const CAPABILITIES: u32 = wire::CAP_READ
    | wire::CAP_WRITE
    | wire::CAP_ASYNC
    | wire::CAP_CONNECTION
    | wire::CAP_FLOW
    | wire::CAP_UTF8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub id: u32,
    pub generation: u32,
    pub ticket: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Read,
    Write,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Queued,
    Active,
    Complete,
    Cancelled,
}

struct Request {
    transfer: Transfer,
    direction: Direction,
    stage: Stage,
    limit: usize,
    transferred: usize,
    bytes: [u8; wire::CAPACITY],
}

struct Port {
    lifecycle: Lifecycle,
    online: bool,
    disconnected: bool,
    request: Option<Request>,
}

impl Port {
    const fn new() -> Self {
        Self {
            lifecycle: Lifecycle::new(),
            online: true,
            disconnected: false,
            request: None,
        }
    }

    fn status(&self) -> u32 {
        match self.lifecycle.state() {
            State::Quarantined(_) => wire::QUARANTINED,
            State::Stopping(_) => wire::STOPPING,
            _ if !self.online => wire::OFFLINE,
            State::Running(_) => wire::OWNED,
            _ => wire::READY,
        }
    }
}

/// Route 0 denotes the existing supervisor recovery console, outside this wire.
#[derive(Default)]
pub struct Router {
    ports: [Port; PORTS],
    current: Option<u32>,
    tickets: Tickets,
}

impl Default for Port {
    fn default() -> Self {
        Self::new()
    }
}

impl Router {
    pub const fn new() -> Self {
        Self {
            ports: [const { Port::new() }; PORTS],
            current: None,
            tickets: Tickets::new(),
        }
    }

    fn index(id: u32) -> Result<usize, i32> {
        match id {
            1..=2 => Ok(id as usize - 1),
            _ => Err(NOT_FOUND),
        }
    }

    fn port(&mut self, id: u32) -> Result<&mut Port, i32> {
        Ok(&mut self.ports[Self::index(id)?])
    }

    pub fn dispatch(
        &mut self,
        owner: u32,
        input: &[u8],
    ) -> Result<[u8; wire::RESPONSE_BYTES], i32> {
        let header = input.get(..wire::HEADER).ok_or(INVALID)?;
        if header[..2] != wire::VERSION {
            return Err(UNSUPPORTED);
        }
        if header[3] != 0 || owner == 0 || input.len() > wire::RESPONSE_BYTES {
            return Err(INVALID);
        }
        let op = header[2];
        let [id, generation, argument] = core::array::from_fn(|i| {
            let offset = 4 + i * 4;
            u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap())
        });
        let payload = &input[wire::HEADER..];
        if (op == wire::WRITE && payload.len() != argument as usize)
            || (op != wire::WRITE && !payload.is_empty())
        {
            return Err(INVALID);
        }
        let mut response = [0; wire::RESPONSE_BYTES];
        let words = match op {
            wire::ROUTE if id == 0 && generation == 0 && argument == 0 => {
                [0, self.current.unwrap_or(0), 0, PORTS as u32]
            }
            wire::ENUMERATE if id == 0 && generation == 0 => {
                let selected = argument.checked_add(1).ok_or(NOT_FOUND)?;
                self.describe(selected)?
            }
            wire::DESCRIBE if generation == 0 && argument == 0 => self.describe(id)?,
            wire::SIZE if generation == 0 && argument == 0 => {
                Self::index(id)?;
                return Err(UNSUPPORTED);
            }
            wire::SELECT if generation == 0 && argument == 0 => [self.select(owner, id)?, 0, 0, 0],
            wire::READ | wire::WRITE if (1..=wire::CAPACITY as u32).contains(&argument) => {
                let session = Session { owner, generation };
                let index = self.active(id, session)?;
                if self.ports[index].request.is_some() {
                    return Err(BUSY);
                }
                let ticket = self.tickets.allocate().ok_or(NO_RESOURCE)?;
                let mut bytes = [0; wire::CAPACITY];
                bytes[..payload.len()].copy_from_slice(payload);
                self.ports[index].request = Some(Request {
                    transfer: Transfer {
                        id,
                        generation,
                        ticket,
                    },
                    direction: if op == wire::WRITE {
                        Direction::Write
                    } else {
                        Direction::Read
                    },
                    stage: Stage::Queued,
                    limit: argument as usize,
                    transferred: 0,
                    bytes,
                });
                [ticket, 0, 0, 0]
            }
            wire::POLL | wire::CANCEL => {
                let index = self.active(id, Session { owner, generation })?;
                let slot = &mut self.ports[index].request;
                let req = slot
                    .as_mut()
                    .filter(|req| req.transfer.ticket == argument)
                    .ok_or(INVALID)?;
                if op == wire::CANCEL {
                    match req.stage {
                        Stage::Queued => req.stage = Stage::Cancelled,
                        Stage::Cancelled => {}
                        Stage::Active | Stage::Complete => return Err(BUSY),
                    }
                    [0; 4]
                } else {
                    let result = match req.stage {
                        Stage::Queued | Stage::Active => return Err(BUSY),
                        Stage::Complete => wire::COMPLETE,
                        Stage::Cancelled => wire::CANCELLED,
                    };
                    if req.direction == Direction::Read {
                        response[wire::HEADER..wire::HEADER + req.transferred]
                            .copy_from_slice(&req.bytes[..req.transferred]);
                    }
                    let words = [result, req.transferred as u32, 0, 0];
                    *slot = None;
                    words
                }
            }
            wire::RELEASE if argument == 0 => {
                let session = Session { owner, generation };
                let index = self.active(id, session)?;
                self.ports[index].lifecycle.stop(session);
                self.current = None;
                [0; 4]
            }
            0..=wire::SIZE => return Err(INVALID),
            _ => return Err(UNSUPPORTED),
        };
        for (word, bytes) in words.into_iter().zip(response.as_chunks_mut::<4>().0) {
            *bytes = word.to_le_bytes();
        }
        Ok(response)
    }

    fn describe(&self, id: u32) -> Result<[u32; 4], i32> {
        Ok([id, CAPABILITIES, self.ports[Self::index(id)?].status(), 1])
    }

    fn active(&self, id: u32, session: Session) -> Result<usize, i32> {
        let index = Self::index(id)?;
        let port = &self.ports[index];
        if matches!(port.lifecycle.state(), State::Stopping(active) | State::Quarantined(active) if session == active)
        {
            return Err(if !port.disconnected && port.status() == wire::STOPPING {
                BUSY
            } else {
                IO
            });
        }
        if self.current != Some(id) || port.lifecycle.state() != State::Running(session) {
            return Err(INVALID);
        }
        Ok(index)
    }

    fn select(&mut self, owner: u32, id: u32) -> Result<u32, i32> {
        let next = Self::index(id)?;
        if matches!(self.ports[next].status(), wire::OFFLINE | wire::QUARANTINED) {
            return Err(IO);
        }
        let previous = match self.current {
            Some(current) => {
                let index = Self::index(current)?;
                let State::Running(session) = self.ports[index].lifecycle.state() else {
                    return Err(IO);
                };
                if session.owner != owner || current == id {
                    return Err(BUSY);
                }
                Some((index, session))
            }
            None => None,
        };
        // Reserve the next generation before disturbing the current route.
        let session = self.ports[next].lifecycle.begin(owner)?;
        self.ports[next].disconnected = false;
        self.ports[next].lifecycle.ready(session);
        if let Some((index, session)) = previous {
            self.ports[index].lifecycle.stop(session);
        }
        self.current = Some(id);
        Ok(session.generation)
    }

    pub fn retire(&mut self, owner: u32) {
        if let Some(id) = self.current {
            let port = &mut self.ports[id as usize - 1];
            if let State::Running(session) = port.lifecycle.state()
                && session.owner == owner
            {
                port.lifecycle.stop(session);
                self.current = None;
            }
        }
    }

    pub fn set_online(&mut self, id: u32, online: bool) -> Result<(), i32> {
        let port = self.port(id)?;
        port.online = online;
        if !online
            && matches!(
                port.lifecycle.state(),
                State::Running(_) | State::Stopping(_)
            )
        {
            port.disconnected = true;
        }
        if !online && let State::Running(session) = port.lifecycle.state() {
            port.lifecycle.stop(session);
            self.current = None;
        }
        Ok(())
    }

    pub fn stopping(&mut self, id: u32) -> Option<Session> {
        match self.port(id).ok()?.lifecycle.state() {
            State::Stopping(session) => Some(session),
            _ => None,
        }
    }

    pub fn acknowledge_stop(&mut self, id: u32, session: Session, quiet: bool) -> bool {
        let Ok(port) = self.port(id) else {
            return false;
        };
        if !port.lifecycle.stopped(session, quiet) {
            return false;
        }
        if quiet {
            port.request = None;
        }
        true
    }

    /// Start a transfer, giving the transport a copy and an explicit completion key.
    pub fn start(&mut self, id: u32) -> Option<(Transfer, Direction, usize, [u8; wire::CAPACITY])> {
        self.start_matching(id, None)
    }

    pub fn start_write(&mut self, id: u32) -> Option<(Transfer, usize, [u8; wire::CAPACITY])> {
        self.start_matching(id, Some(Direction::Write))
            .map(|(transfer, _, len, bytes)| (transfer, len, bytes))
    }

    fn start_matching(
        &mut self,
        id: u32,
        direction: Option<Direction>,
    ) -> Option<(Transfer, Direction, usize, [u8; wire::CAPACITY])> {
        let port = self.port(id).ok()?;
        if !matches!(port.lifecycle.state(), State::Running(_)) {
            return None;
        }
        let req = port.request.as_mut().filter(|req| {
            req.stage == Stage::Queued
                && direction.is_none_or(|direction| req.direction == direction)
        })?;
        req.stage = Stage::Active;
        Some((req.transfer, req.direction, req.limit, req.bytes))
    }

    /// Counts refer to this attempt, which may finish with a short transfer.
    pub fn complete(&mut self, transfer: Transfer, count: usize, received: &[u8]) -> bool {
        let Ok(port) = self.port(transfer.id) else {
            return false;
        };
        if !matches!(port.lifecycle.state(), State::Running(session) if session.generation == transfer.generation)
        {
            return false;
        }
        let Some(req) = port
            .request
            .as_mut()
            .filter(|req| req.transfer == transfer && req.stage == Stage::Active)
        else {
            return false;
        };
        if count == 0
            || count > req.limit
            || match req.direction {
                Direction::Read => received.len() != count,
                Direction::Write => !received.is_empty(),
            }
        {
            return false;
        }
        req.bytes[..received.len()].copy_from_slice(received);
        req.transferred = count;
        req.stage = Stage::Complete;
        true
    }
}

#[path = "terminal_virtual.rs"]
pub mod virtual_backend;
