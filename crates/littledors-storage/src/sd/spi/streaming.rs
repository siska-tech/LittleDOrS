//! One cooperative CMD17 request per card, with no caller buffer retained.

use core::task::Poll;

use super::{Error, SECTOR_BYTES, SpiSd, Transport, command, crc16, retryable};

/// Each worker turn clocks at most this many data or response bytes.
/// Closing the transaction may clock one additional byte with CS high.
pub const STEP_BYTES: usize = 32;
/// Upper bound for the experimental streaming budget.
pub const MAX_STEP_BYTES: usize = SECTOR_BYTES;

const READ_TIMEOUT_US: u64 = 100_000;
const READ_TOKEN_LIMIT: u32 = 150_000;

/// Identity of a request on a single initialized card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u32);

enum Phase {
    Submit(u32),
    Token { remaining: u32 },
    Data(usize),
    CrcHigh,
    CrcLow(u8),
    Done(Result<(), Error>),
}

pub(super) struct Job {
    ticket: Ticket,
    /// Start again here once after a damaged answer.
    retry: Option<u32>,
    phase: Phase,
    deadline: u64,
    selected: bool,
    crc: u16,
    bytes: [u8; SECTOR_BYTES],
}

impl Job {
    fn advance(
        &mut self,
        bus: &mut impl Transport,
        generation: u32,
        exchanges: usize,
    ) -> Poll<Result<(), Error>> {
        if let Phase::Submit(address) = self.phase {
            check(bus, generation, self.deadline)?;
            self.selected = true;
            bus.select(true)?;
            if command(bus, 17, address)? != 0 {
                return Poll::Ready(Err(Error::Io));
            }
            self.phase = Phase::Token {
                remaining: READ_TOKEN_LIMIT,
            };
            return Poll::Pending;
        }
        let mut left = exchanges;
        while left != 0 {
            check(bus, generation, self.deadline)?;
            if let Phase::Data(at) = self.phase {
                let end = SECTOR_BYTES.min(at + left);
                let part = &mut self.bytes[at..end];
                bus.receive(part)?;
                self.crc = crc16(self.crc, part);
                left -= end - at;
                self.phase = if end == SECTOR_BYTES {
                    Phase::CrcHigh
                } else {
                    Phase::Data(end)
                };
                continue;
            }
            left -= 1;
            let byte = bus.exchange(0xff)?;
            self.phase = match self.phase {
                Phase::Token { remaining: 0 } => return Poll::Ready(Err(Error::Timeout)),
                Phase::Token { remaining } => match byte {
                    0xff => Phase::Token {
                        remaining: remaining - 1,
                    },
                    0xfe => Phase::Data(0),
                    _ => return Poll::Ready(Err(Error::Io)),
                },
                Phase::CrcHigh => Phase::CrcLow(byte),
                Phase::CrcLow(high) => {
                    let expected = u16::from_be_bytes([high, byte]);
                    check(bus, generation, self.deadline)?;
                    return Poll::Ready(if expected == self.crc {
                        Ok(())
                    } else {
                        Err(Error::Corrupt)
                    });
                }
                _ => unreachable!("only an outstanding request advances"),
            };
        }
        Poll::Pending
    }

    pub(super) fn release(
        &mut self,
        bus: &mut impl Transport,
        generation: u32,
    ) -> Result<(), Error> {
        if self.selected {
            bus.select(false)?;
            self.selected = false;
            if bus.present() && bus.media_generation() == generation {
                bus.exchange(0xff)?;
            }
        }
        Ok(())
    }
}

fn check(bus: &impl Transport, generation: u32, deadline: u64) -> Result<(), Error> {
    if !bus.present() || bus.media_generation() != generation {
        return Err(Error::NoCard);
    }
    if bus.now_us() >= deadline {
        return Err(Error::Timeout);
    }
    Ok(())
}

impl<T: Transport> SpiSd<T> {
    /// Queues one sector without doing SPI I/O. The caller owns the Storage
    /// arbiter lease until this ticket is consumed or cancelled.
    pub fn submit_sector_read(&self, lba: u32, deadline: u64) -> Result<Ticket, Error> {
        let address = self.address(lba)?;
        let mut request = self.read_job.borrow_mut();
        if request.is_some() {
            return Err(Error::Io);
        }
        let bus = self.transport.try_borrow().map_err(|_| Error::Io)?;
        if self.removed.get() {
            return Err(Error::NoCard);
        }
        let deadline = deadline.min(bus.now_us().saturating_add(READ_TIMEOUT_US));
        check(&*bus, self.generation, deadline)?;
        let next = self.read_sequence.get().checked_add(1).ok_or(Error::Io)?;
        self.read_sequence.set(next);
        let ticket = Ticket(next);
        *request = Some(Job {
            ticket,
            retry: Some(address),
            phase: Phase::Submit(address),
            deadline,
            selected: false,
            crc: 0,
            bytes: [0; SECTOR_BYTES],
        });
        Ok(ticket)
    }

    /// Advances SPI by a fixed command or data budget. Pending is returned
    /// between work quanta, including while waiting for the SD data token.
    pub fn step_sector_read(&self, ticket: Ticket) -> Poll<Result<(), Error>> {
        self.step_sector_read_with_budget(ticket, STEP_BYTES)
    }

    /// Advances a request with a budget between the command bound and one data sector.
    pub fn step_sector_read_with_budget(
        &self,
        ticket: Ticket,
        exchanges: usize,
    ) -> Poll<Result<(), Error>> {
        let exchanges = exchanges.clamp(STEP_BYTES, MAX_STEP_BYTES);
        let mut request = self.read_job.borrow_mut();
        let job = request
            .as_mut()
            .filter(|job| job.ticket == ticket)
            .ok_or(Error::Io)?;
        if let Phase::Done(result) = job.phase {
            return Poll::Ready(result);
        }
        let mut bus = self.transport.try_borrow_mut().map_err(|_| Error::Io)?;
        let result = bus.read_turn(|bus| job.advance(bus, self.generation, exchanges));
        if let Poll::Ready(result) = result {
            let release = job.release(&mut *bus, self.generation);
            let current = check(&*bus, self.generation, job.deadline);
            if release.is_err() || current == Err(Error::NoCard) || result == Err(Error::NoCard) {
                self.removed.set(true);
            }
            let result = result.and(release).and(current);
            // Same card and same deadline: the second try adds no waiting time.
            if retryable(result) && !self.removed.get() {
                if let Some(address) = job.retry.take() {
                    job.phase = Phase::Submit(address);
                    job.crc = 0;
                    return Poll::Pending;
                }
            }
            job.phase = Phase::Done(result);
            Poll::Ready(result)
        } else {
            Poll::Pending
        }
    }

    /// Consumes one completion. Rechecks media and the deadline before copying
    /// any payload. A stale ticket cannot consume a later request.
    pub fn take_sector_read(
        &self,
        ticket: Ticket,
        output: &mut [u8; SECTOR_BYTES],
    ) -> Poll<Result<(), Error>> {
        let mut request = self.read_job.borrow_mut();
        let job = request
            .as_ref()
            .filter(|job| job.ticket == ticket)
            .ok_or(Error::Io)?;
        let Phase::Done(result) = job.phase else {
            return Poll::Pending;
        };
        let bus = self.transport.try_borrow().map_err(|_| Error::Io)?;
        let status = result.and_then(|()| check(&*bus, self.generation, job.deadline));
        if status == Err(Error::NoCard) {
            self.removed.set(true);
        }
        if status.is_ok() {
            output.copy_from_slice(&job.bytes);
        }
        *request = None;
        Poll::Ready(status)
    }

    /// Invalidates an outstanding ticket and releases SPI before reuse. If
    /// deselection fails, the card becomes invalid for subsequent operations.
    pub fn cancel_sector_read(&self, ticket: Ticket) -> Result<(), Error> {
        let mut request = self.read_job.borrow_mut();
        let job = request
            .as_mut()
            .filter(|job| job.ticket == ticket)
            .ok_or(Error::Io)?;
        let mut bus = self.transport.try_borrow_mut().map_err(|_| Error::Io)?;
        let result = job.release(&mut *bus, self.generation);
        if result.is_err() {
            self.removed.set(true);
        }
        *request = None;
        result
    }
}
