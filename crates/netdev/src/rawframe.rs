//! RawFrame provider: Ethernet frames with an MTU, link state, fixed TX/RX
//! queues and ticketed asynchronous TX completion. The backend is the
//! hardware driver (cyw43 `NetDriver` or a virtual device) and is only touched
//! from the owner's STEP.

use core::task::Context;

use crate::contract::{Deadline, Error, Lifecycle, Link, Phase, Result, Session, Ticket};
use crate::pool::{Pool, State};
use crate::power::{Hints, StopState};

pub trait FrameBackend {
    fn link(&mut self, cx: &mut Context<'_>) -> Link;
    fn mtu(&self) -> usize;
    /// Offer one frame. `Ok(false)` is backpressure; the frame stays queued.
    /// `Ok(true)` means the backend copied it and owns delivery from now on.
    fn transmit(&mut self, cx: &mut Context<'_>, frame: &[u8]) -> Result<bool>;
    /// Copy one received frame into `out`, if any.
    fn receive(&mut self, cx: &mut Context<'_>, out: &mut [u8]) -> Option<usize>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub tx_accepted: u32,
    pub tx_done: u32,
    pub tx_backpressure: u32,
    pub tx_timeout: u32,
    pub rx_delivered: u32,
    pub rx_deferred: u32,
    pub rx_oversize: u32,
    pub link_changes: u32,
}

pub struct RawFrame<const TX: usize, const RX: usize, const MTU: usize> {
    life: Lifecycle,
    tx: Pool<TX, MTU>,
    rx: Pool<RX, MTU>,
    link: Link,
    frame_timeout_us: u64,
    pub stats: Stats,
}

impl<const TX: usize, const RX: usize, const MTU: usize> RawFrame<TX, RX, MTU> {
    pub const fn new(frame_timeout_us: u64) -> Self {
        Self {
            life: Lifecycle::new(),
            tx: Pool::new(),
            rx: Pool::new(),
            link: Link::Down,
            frame_timeout_us,
            stats: Stats {
                tx_accepted: 0,
                tx_done: 0,
                tx_backpressure: 0,
                tx_timeout: 0,
                rx_delivered: 0,
                rx_deferred: 0,
                rx_oversize: 0,
                link_changes: 0,
            },
        }
    }

    pub fn lifecycle(&self) -> &Lifecycle {
        &self.life
    }

    pub fn begin(&mut self, session: Session) -> Result<()> {
        self.life.begin(session)
    }

    /// INIT finished (firmware loaded, bus up).
    pub fn ready(&mut self, session: Session) -> Result<()> {
        self.life.ready(session)
    }

    pub fn mtu(&self) -> usize {
        MTU
    }

    pub fn link(&self) -> Link {
        self.link
    }

    pub fn submit(&mut self, session: Session, now: u64, frame: &[u8]) -> Result<Ticket> {
        self.life.admit(session)?;
        if frame.len() > MTU {
            return Err(Error::Overflow);
        }
        if self.link == Link::Down {
            return Err(Error::LinkDown);
        }
        let deadline = Deadline::after(now, self.frame_timeout_us).0;
        let ticket = self.tx.push(self.life.epoch(), deadline, frame)?;
        self.stats.tx_accepted += 1;
        Ok(ticket)
    }

    /// `Ok(None)` while pending; the result is returned once.
    pub fn poll_tx(&mut self, session: Session, ticket: Ticket) -> Result<Option<Result<()>>> {
        self.life.admit(session)?;
        self.tx.collect(ticket)
    }

    pub fn cancel_tx(&mut self, session: Session, ticket: Ticket) -> Result<()> {
        self.life.admit(session)?;
        self.tx.cancel(ticket)
    }

    pub fn receive(&mut self, session: Session, out: &mut [u8]) -> Result<usize> {
        self.life.admit(session)?;
        let ticket = self.rx.oldest_ready().ok_or(Error::WouldBlock)?;
        let len = self.rx.take(ticket, out)?;
        self.stats.rx_delivered += 1;
        Ok(len)
    }

    /// One bounded STEP: link, expiry, TX hand-off and RX intake.
    pub fn step(&mut self, cx: &mut Context<'_>, now: u64, backend: &mut impl FrameBackend) {
        if self.life.phase() != Phase::Running {
            return;
        }
        let link = backend.link(cx);
        if link != self.link {
            self.link = link;
            self.stats.link_changes += 1;
            if link == Link::Down {
                // Link loss invalidates every queued frame and ticket.
                self.life.advance_epoch();
                self.tx.retire_epoch();
                self.rx.retire_epoch();
            }
        }
        self.stats.tx_timeout += self.tx.expire(now) as u32;
        // TX: at most TX frames per STEP, stop at the first backpressure.
        for _ in 0..TX {
            let Some(ticket) = self.tx.oldest_ready() else {
                break;
            };
            let Ok(frame) = self.tx.bytes(ticket) else {
                break;
            };
            match backend.transmit(cx, frame) {
                Ok(true) => {
                    let _ = self.tx.set(ticket, State::Done);
                    self.stats.tx_done += 1;
                }
                Ok(false) => {
                    self.stats.tx_backpressure += 1;
                    break;
                }
                Err(error) => {
                    let _ = self.tx.set(ticket, State::Failed(error));
                }
            }
        }
        // RX: fill free slots; with none free the backend keeps its frames.
        let epoch = self.life.epoch();
        for _ in 0..RX {
            let mut oversize = false;
            match self.rx.fill(epoch, u64::MAX, |buf| {
                let len = backend.receive(cx, buf)?;
                if len > MTU {
                    oversize = true;
                }
                Some(len)
            }) {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(Error::WouldBlock) => {
                    self.stats.rx_deferred += 1;
                    break;
                }
                Err(_) => {
                    if oversize {
                        self.stats.rx_oversize += 1;
                    }
                }
            }
        }
    }

    pub fn hints(&self) -> Hints {
        let mut hints = Hints {
            link: self.link,
            tx_busy: self.tx.count(State::Ready) + self.tx.count(State::InFlight) != 0,
            rx_busy: self.rx.count(State::Ready) != 0,
            wake_request: self.rx.count(State::Ready) != 0,
            stop: match self.life.phase() {
                Phase::Stopping => StopState::Stopping,
                Phase::Quarantined => StopState::Unconfirmed,
                Phase::Quiescent | Phase::Unloaded => StopState::Quiet,
                _ => StopState::Running,
            },
            ..Hints::default()
        };
        if let Some(deadline) = self.tx.earliest_deadline() {
            hints.earliest(deadline);
        }
        hints
    }

    /// STOP: refuse new requests, invalidate tickets, let the caller stop the
    /// producer and hardware (`quiesce`), then scrub or quarantine.
    pub fn stop(&mut self, session: Session, quiesce: impl FnOnce() -> bool) -> Result<bool> {
        self.life.stop(session)?;
        self.tx.retire_epoch();
        self.rx.retire_epoch();
        let quiet = quiesce();
        if quiet {
            self.tx.scrub_all();
            self.rx.scrub_all();
            self.link = Link::Down;
        }
        self.life.stopped(session, quiet)?;
        Ok(quiet)
    }

    pub fn is_clean(&self) -> bool {
        self.tx.is_clean() && self.rx.is_clean()
    }
}
