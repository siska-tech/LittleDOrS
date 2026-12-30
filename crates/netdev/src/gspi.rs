//! Guarded gSPI bus for the unmodified `cyw43` 0.7.0 driver.
//!
//! The driver has unbounded poll loops (FEEDBEAD, HT clock) and panics on
//! unexpected device data (TEST_RW, FEEDBEAD and watermark asserts,
//! `core_is_up`, `IOCTL error`, SDPCM/CDC slicing, MTU copy). Panics abort a
//! service and an unbounded loop holds a STEP forever, so the guard sits
//! between the driver and the Core gSPI provider and:
//!
//! * gives every transaction a deadline and parks the driver (never returns)
//!   on timeout, fault or STOP; the root future is then dropped at STOP;
//! * bounds transactions per STEP and yields, so no STEP runs unbounded;
//! * arms a poll watchdog during INIT that faults before the driver's own
//!   `try_until` timeouts would make `cyw43::new` unwrap an error;
//! * checks the values the driver asserts on and parks instead of returning
//!   them;
//! * validates F2 frames and rewrites a frame the driver would mis-slice into
//!   an ignored channel.
//!
//! `GspiPort` is the proposed Core provider (composite PIO/DMA/GPIO/IRQ lease,
//! version 0.1, proposal only).

use core::cell::{Cell, RefCell};
use core::future::poll_fn;
use core::task::{Context, Poll, Waker};

use crate::contract::{Error, Result};

pub trait GspiPort {
    /// Begin one CS-low transaction. `write[0]` is the command word.
    fn start(&mut self, write: &[u32], read_words: usize) -> Result<()>;
    /// Poll the transaction; on completion copy `read` and return the gSPI status word.
    fn poll(&mut self, cx: &mut Context<'_>, read: &mut [u32]) -> Poll<Result<u32>>;
    /// Abort the transaction in flight. `true` once PIO and DMA are confirmed idle.
    fn abort(&mut self) -> bool;
    /// Host-wake line: `Ready` while the device has an event pending.
    fn event(&mut self, cx: &mut Context<'_>) -> Poll<()>;
    fn now_us(&mut self) -> u64;
    /// WL_REG_ON.
    fn power(&mut self, on: bool) -> Result<()>;
}

pub const FUNC_BUS: u32 = 0;
pub const FUNC_BACKPLANE: u32 = 1;
pub const FUNC_WLAN: u32 = 2;
const REG_BUS_CTRL: u32 = 0x00;
const REG_BUS_TEST_RO: u32 = 0x14;
const REG_BUS_TEST_RW: u32 = 0x18;
const REG_BUS_STATUS: u32 = 0x08;
const REG_WATERMARK: u32 = 0x1_0008;
const REG_WINDOW_LOW: u32 = 0x1_000A;
const REG_WINDOW_MID: u32 = 0x1_000B;
const REG_WINDOW_HIGH: u32 = 0x1_000C;
const REG_CLOCK_CSR: u32 = 0x1_000E;
const FEEDBEAD: u32 = 0xFEED_BEAD;
/// CYW43439 WLAN ARM core wrapper.
const WLAN_WRAPPER: u32 = 0x1810_3000;
const AI_IOCTRL: u32 = 0x408;
const AI_RESETCTRL: u32 = 0x800;
pub const MTU: usize = 1514;
const SDPCM: usize = 12;
const CDC: usize = 16;
const BDC: usize = 4;
pub const IGNORED_CHANNEL: u8 = 0x0F;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A transaction did not complete before its deadline.
    Transaction,
    /// The Core provider refused or failed a transaction.
    Port,
    /// The same register was polled past the INIT watchdog.
    Stuck { addr: u32 },
    /// A value the driver asserts on was wrong.
    Assert { addr: u32, value: u32 },
    /// WL_REG_ON could not be driven.
    Power,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sanitized {
    Header,
    CdcLength,
    IoctlStatus,
    IoctlLength,
    DataOversize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub transactions: u32,
    pub words: u32,
    pub budget_yields: u32,
    pub sanitized: u32,
    pub stale_ioctl: u32,
    pub ioctl_errors: u32,
    pub parked: u32,
    pub max_poll_run_us: u64,
    pub f2_rx_frames: u32,
    pub f2_tx_frames: u32,
    pub firmware_words: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub transaction_us: u64,
    pub per_step: u32,
    /// INIT watchdog per polled register.
    pub poll_clock_us: u64,
    pub poll_status_us: u64,
    pub poll_test_us: u64,
}

impl Limits {
    /// The driver's own limits are ALP 100 ms and F2 1000 ms; the guard
    /// must fire first. HT normally takes about 29 ms on CYW43439.
    pub const DEFAULT: Self = Self {
        transaction_us: 20_000,
        per_step: 256,
        poll_clock_us: 90_000,
        poll_status_us: 900_000,
        poll_test_us: 500_000,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cmd {
    write: bool,
    func: u32,
    addr: u32,
    len: u32,
}

fn decode(word: u32) -> Cmd {
    Cmd {
        write: word >> 31 != 0,
        func: (word >> 28) & 3,
        addr: (word >> 11) & 0x1_FFFF,
        len: word & 0x7FF,
    }
}

pub struct Guard<P> {
    port: RefCell<P>,
    limits: Limits,
    stopping: Cell<bool>,
    fault: Cell<Option<Fault>>,
    init: Cell<bool>,
    word32: Cell<bool>,
    budget: Cell<u32>,
    waiter: RefCell<Option<Waker>>,
    in_flight: Cell<bool>,
    window: Cell<u32>,
    poll_word: Cell<u32>,
    poll_since: Cell<u64>,
    wlan_ioctrl: Cell<Option<u8>>,
    wlan_resetctrl: Cell<Option<u8>>,
    watermark: Cell<Option<u8>>,
    test_rw: Cell<Option<u32>>,
    ioctl: Cell<Option<(u16, u32)>>,
    last_sanitized: Cell<Option<Sanitized>>,
    stats: Cell<Stats>,
}

impl<P: GspiPort> Guard<P> {
    pub fn new(port: P, limits: Limits) -> Self {
        Self {
            port: RefCell::new(port),
            limits,
            stopping: Cell::new(false),
            fault: Cell::new(None),
            init: Cell::new(true),
            word32: Cell::new(false),
            budget: Cell::new(limits.per_step),
            waiter: RefCell::new(None),
            in_flight: Cell::new(false),
            window: Cell::new(0),
            poll_word: Cell::new(0),
            poll_since: Cell::new(0),
            wlan_ioctrl: Cell::new(None),
            wlan_resetctrl: Cell::new(None),
            watermark: Cell::new(None),
            test_rw: Cell::new(None),
            ioctl: Cell::new(None),
            last_sanitized: Cell::new(None),
            stats: Cell::new(Stats::default()),
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats.get()
    }

    fn stat(&self, f: impl FnOnce(&mut Stats)) {
        let mut s = self.stats.get();
        f(&mut s);
        self.stats.set(s);
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault.get()
    }

    pub fn last_sanitized(&self) -> Option<Sanitized> {
        self.last_sanitized.get()
    }

    pub fn in_init(&self) -> bool {
        self.init.get()
    }

    pub fn busy(&self) -> bool {
        self.in_flight.get()
    }

    /// INIT finished (`cyw43::new` returned): the poll watchdog disarms.
    pub fn init_done(&self) {
        self.init.set(false);
    }

    pub fn port(&self) -> core::cell::RefMut<'_, P> {
        self.port.borrow_mut()
    }

    /// Called at the start of every STEP: refill the transaction budget.
    pub fn new_step(&self) {
        self.budget.set(self.limits.per_step);
        if let Some(w) = self.waiter.borrow_mut().take() {
            w.wake();
        }
    }

    /// STOP: no transaction starts after this; the one in flight is aborted.
    /// Returns whether PIO/DMA are confirmed idle.
    pub fn stop(&self) -> bool {
        self.stopping.set(true);
        self.waiter.borrow_mut().take();
        if self.in_flight.get() {
            let quiet = self.port.borrow_mut().abort();
            if quiet {
                self.in_flight.set(false);
            }
            quiet
        } else {
            true
        }
    }

    fn set_fault(&self, fault: Fault) {
        if self.fault.get().is_none() {
            self.fault.set(Some(fault));
        }
    }

    fn halted(&self) -> bool {
        self.stopping.get() || self.fault.get().is_some()
    }

    /// Never completes. The driver stays at this await point until the root
    /// future is dropped.
    async fn park(&self) -> u32 {
        self.stat(|s| s.parked += 1);
        poll_fn(|_| Poll::<u32>::Pending).await
    }

    async fn admit(&self) -> bool {
        poll_fn(|cx| {
            if self.halted() {
                return Poll::Ready(false);
            }
            let budget = self.budget.get();
            if budget == 0 {
                self.stat(|s| s.budget_yields += 1);
                *self.waiter.borrow_mut() = Some(cx.waker().clone());
                return Poll::Pending;
            }
            self.budget.set(budget - 1);
            Poll::Ready(true)
        })
        .await
    }

    pub async fn transact(&self, write: &[u32], read: &mut [u32]) -> u32 {
        if !self.admit().await {
            return self.park().await;
        }
        let raw = write[0];
        let cmd = if self.word32.get() { decode(raw) } else { decode(raw.rotate_left(16)) };
        if !self.before(cmd, write) {
            return self.park().await;
        }
        let started = self.port.borrow_mut().now_us();
        if self.port.borrow_mut().start(write, read.len()).is_err() {
            self.set_fault(Fault::Port);
            return self.park().await;
        }
        self.in_flight.set(true);
        self.stat(|s| {
            s.transactions += 1;
            s.words += (write.len() + read.len()) as u32;
        });
        let limit = self.limits.transaction_us;
        let result = poll_fn(|cx| {
            if self.stopping.get() {
                return Poll::Ready(Err(Error::Stopping));
            }
            let mut port = self.port.borrow_mut();
            match port.poll(cx, read) {
                Poll::Ready(r) => Poll::Ready(r),
                Poll::Pending if port.now_us().saturating_sub(started) > limit => {
                    let quiet = port.abort();
                    Poll::Ready(Err(if quiet { Error::Timeout } else { Error::Quarantined }))
                }
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        match result {
            Ok(status) => {
                self.in_flight.set(false);
                if self.after(cmd, read) {
                    status
                } else {
                    self.park().await
                }
            }
            Err(Error::Stopping) => self.park().await,
            Err(e) => {
                // A non-quiet abort leaves `in_flight` set: STOP reports it.
                if e != Error::Quarantined {
                    self.in_flight.set(false);
                }
                self.set_fault(Fault::Transaction);
                self.park().await
            }
        }
    }

    /// Track state carried by writes. Returns false to park.
    fn before(&self, cmd: Cmd, write: &[u32]) -> bool {
        if !cmd.write {
            return true;
        }
        let value = |w: u32| if self.word32.get() { w } else { w.rotate_left(16) };
        let val = write.get(1).copied().map(value).unwrap_or(0);
        match (cmd.func, cmd.addr) {
            (FUNC_BUS, REG_BUS_CTRL) => {
                if val & 1 != 0 {
                    self.word32.set(true);
                }
            }
            (FUNC_BUS, REG_BUS_TEST_RW) => self.test_rw.set(Some(val)),
            (FUNC_BACKPLANE, REG_WINDOW_LOW) => self.window.set((self.window.get() & !0xFF00) | ((val & 0xFF) << 8)),
            (FUNC_BACKPLANE, REG_WINDOW_MID) => self.window.set((self.window.get() & !0xFF_0000) | ((val & 0xFF) << 16)),
            (FUNC_BACKPLANE, REG_WINDOW_HIGH) => self.window.set((self.window.get() & !0xFF00_0000) | ((val & 0xFF) << 24)),
            (FUNC_BACKPLANE, REG_WATERMARK) => self.watermark.set(Some(val as u8)),
            (FUNC_BACKPLANE, a) if a < 0x1_0000 => {
                let full = self.window.get() | (a & 0x7FFF);
                if full < 0x0008_0000 {
                    self.stat(|s| s.firmware_words += write.len() as u32 - 1);
                }
                if full == WLAN_WRAPPER + AI_IOCTRL {
                    self.wlan_ioctrl.set(Some(val as u8));
                } else if full == WLAN_WRAPPER + AI_RESETCTRL {
                    self.wlan_resetctrl.set(Some(val as u8));
                }
            }
            (FUNC_WLAN, _) => {
                self.stat(|s| s.f2_tx_frames += 1);
                self.note_outgoing(&write[1..]);
            }
            _ => {}
        }
        // A write breaks any poll run.
        self.poll_word.set(0);
        true
    }

    /// Record the outstanding ioctl (id, request length) from an F2 control frame.
    fn note_outgoing(&self, words: &[u32]) {
        let mut head = [0u8; SDPCM + CDC];
        for (i, w) in words.iter().take((SDPCM + CDC) / 4).enumerate() {
            head[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        if head[5] & 0x0F == 0 && usize::from(head[7]) == SDPCM {
            let len = u32::from_le_bytes([head[16], head[17], head[18], head[19]]);
            let id = u16::from_le_bytes([head[22], head[23]]);
            self.ioctl.set(Some((id, len)));
        }
    }

    /// Validate what the driver will consume. Returns false to park.
    fn after(&self, cmd: Cmd, read: &mut [u32]) -> bool {
        if cmd.write {
            return true;
        }
        let swapped = !self.word32.get();
        let word = |i: usize| -> u32 {
            let w = read.get(i).copied().unwrap_or(0);
            if swapped { w.rotate_left(16) } else { w }
        };
        let mask = |v: u32| match cmd.len {
            1 => v & 0xFF,
            2 => v & 0xFFFF,
            _ => v,
        };
        if self.init.get() && !self.watchdog(cmd) {
            return false;
        }
        match (cmd.func, cmd.addr) {
            (FUNC_BUS, REG_BUS_TEST_RO) if !swapped => {
                let v = word(0);
                if v != FEEDBEAD {
                    self.set_fault(Fault::Assert { addr: cmd.addr, value: v });
                    return false;
                }
            }
            (FUNC_BUS, REG_BUS_TEST_RW) => {
                let v = word(0);
                if self.test_rw.get().is_some_and(|want| want != v) {
                    self.set_fault(Fault::Assert { addr: cmd.addr, value: v });
                    return false;
                }
            }
            (FUNC_BACKPLANE, REG_WATERMARK) => {
                let v = mask(word(1));
                if self.watermark.get().is_some_and(|want| u32::from(want) != v) {
                    self.set_fault(Fault::Assert { addr: cmd.addr, value: v });
                    return false;
                }
            }
            (FUNC_BACKPLANE, a) if a < 0x1_0000 && cmd.len <= 4 => {
                let full = self.window.get() | (a & 0x7FFF);
                let v = mask(word(1));
                // `core_is_up` asserts IOCTRL == CLOCK_EN and RESETCTRL clear
                // after the driver wrote exactly those values.
                if full == WLAN_WRAPPER + AI_IOCTRL && self.wlan_ioctrl.get() == Some(1) && v & 3 != 1 {
                    self.set_fault(Fault::Assert { addr: full, value: v });
                    return false;
                }
                if full == WLAN_WRAPPER + AI_RESETCTRL && self.wlan_resetctrl.get() == Some(0) && v & 1 != 0 {
                    self.set_fault(Fault::Assert { addr: full, value: v });
                    return false;
                }
            }
            (FUNC_WLAN, _) => {
                self.stat(|s| s.f2_rx_frames += 1);
                let bytes = cmd.len as usize;
                self.check_frame(read, bytes);
            }
            _ => {}
        }
        true
    }

    fn watchdog(&self, cmd: Cmd) -> bool {
        let key = (cmd.func << 28) | (cmd.addr << 8) | cmd.len;
        let now = self.port.borrow_mut().now_us();
        if self.poll_word.get() != key {
            self.poll_word.set(key);
            self.poll_since.set(now);
            return true;
        }
        let run = now.saturating_sub(self.poll_since.get());
        self.stat(|s| s.max_poll_run_us = s.max_poll_run_us.max(run));
        let limit = match (cmd.func, cmd.addr) {
            (FUNC_BUS, REG_BUS_STATUS) => self.limits.poll_status_us,
            (FUNC_BUS, REG_BUS_TEST_RO) => self.limits.poll_test_us,
            (FUNC_BACKPLANE, REG_CLOCK_CSR) => self.limits.poll_clock_us,
            _ => self.limits.poll_clock_us,
        };
        if run > limit {
            self.set_fault(Fault::Stuck { addr: cmd.addr });
            return false;
        }
        true
    }

    /// Rewrite an F2 frame the driver would mis-handle into an ignored one.
    fn check_frame(&self, read: &mut [u32], bytes: usize) {
        let verdict = {
            let mut frame = [0u8; 64];
            let head = bytes.min(64);
            for (i, w) in read.iter().take(head.div_ceil(4)).enumerate() {
                let b = w.to_le_bytes();
                let n = (head - i * 4).min(4);
                frame[i * 4..i * 4 + n].copy_from_slice(&b[..n]);
            }
            classify(&frame[..head], bytes, self.ioctl.get())
        };
        match verdict {
            Verdict::Pass => {}
            Verdict::Unparsed => {}
            Verdict::StaleIoctl => self.stat(|s| s.stale_ioctl += 1),
            Verdict::Reject(kind) => {
                if kind == Sanitized::IoctlStatus {
                    self.stat(|s| s.ioctl_errors += 1);
                }
                self.last_sanitized.set(Some(kind));
                self.stat(|s| s.sanitized += 1);
                // Keep len/len_inv/sequence so `SdpcmHeader::parse` accepts
                // the header, then route it to a channel the driver ignores.
                if let Some(w) = read.get_mut(1) {
                    let mut b = w.to_le_bytes();
                    b[1] = IGNORED_CHANNEL; // channel_and_flags
                    b[3] = SDPCM as u8; // header_length
                    *w = u32::from_le_bytes(b);
                }
            }
        }
    }

    pub async fn wait_event(&self) {
        poll_fn(|cx| {
            if self.halted() {
                return Poll::Pending;
            }
            self.port.borrow_mut().event(cx)
        })
        .await
    }

    /// WL_REG_ON through the guard; a failure parks the driver.
    pub fn power(&self, on: bool) {
        if self.port.borrow_mut().power(on).is_err() {
            self.set_fault(Fault::Power);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Pass,
    /// The driver's own length checks reject it safely.
    Unparsed,
    StaleIoctl,
    Reject(Sanitized),
}

fn classify(head: &[u8], bytes: usize, ioctl: Option<(u16, u32)>) -> Verdict {
    if head.len() < SDPCM {
        return Verdict::Unparsed;
    }
    let len = u16::from_le_bytes([head[0], head[1]]);
    let inv = u16::from_le_bytes([head[2], head[3]]);
    if len != !inv || usize::from(len) != bytes {
        return Verdict::Unparsed;
    }
    let channel = head[5] & 0x0F;
    let hl = usize::from(head[7]);
    // `parse` subtracts SDPCM from header_length and slices with it; the
    // CDC/BDC structs are read with 2-byte alignment.
    if hl < SDPCM || hl > bytes || hl % 2 != 0 {
        return Verdict::Reject(Sanitized::Header);
    }
    let payload = bytes - hl;
    match channel {
        0 => {
            if payload < CDC {
                return Verdict::Unparsed;
            }
            if hl + CDC > head.len() {
                return Verdict::Reject(Sanitized::Header);
            }
            let cdc = &head[hl..hl + CDC];
            let cdc_len = u32::from_le_bytes([cdc[4], cdc[5], cdc[6], cdc[7]]) as usize;
            let id = u16::from_le_bytes([cdc[10], cdc[11]]);
            let status = u32::from_le_bytes([cdc[12], cdc[13], cdc[14], cdc[15]]);
            if cdc_len > payload - CDC {
                return Verdict::Reject(Sanitized::CdcLength);
            }
            match ioctl {
                Some((want, req_len)) if want == id => {
                    if status != 0 {
                        Verdict::Reject(Sanitized::IoctlStatus)
                    } else if cdc_len as u32 > req_len {
                        Verdict::Reject(Sanitized::IoctlLength)
                    } else {
                        Verdict::Pass
                    }
                }
                _ => Verdict::StaleIoctl,
            }
        }
        2 => {
            if payload < BDC || hl + BDC > head.len() {
                return Verdict::Unparsed;
            }
            let offset = 4 * usize::from(head[hl + 3]);
            let data = payload.saturating_sub(BDC + offset);
            if data > MTU {
                Verdict::Reject(Sanitized::DataOversize)
            } else {
                Verdict::Pass
            }
        }
        _ => Verdict::Pass,
    }
}

/// `cyw43::SpiBusCyw43` over the guard.
pub struct GuardedBus<'a, P> {
    guard: &'a Guard<P>,
}

impl<'a, P: GspiPort> GuardedBus<'a, P> {
    pub fn new(guard: &'a Guard<P>) -> Self {
        Self { guard }
    }
}

impl<P: GspiPort> cyw43::SpiBusCyw43 for GuardedBus<'_, P> {
    async fn cmd_write(&mut self, write: &[u32]) -> u32 {
        self.guard.transact(write, &mut []).await
    }

    async fn cmd_read(&mut self, write: u32, read: &mut [u32]) -> u32 {
        self.guard.transact(&[write], read).await
    }

    async fn wait_for_event(&mut self) {
        self.guard.wait_event().await
    }
}

/// WL_REG_ON as the `PWR` pin of `cyw43::new`. Errors are reported through
/// the guard (the driver unwraps pin results).
pub struct GuardedPower<'a, P> {
    guard: &'a Guard<P>,
}

impl<'a, P: GspiPort> GuardedPower<'a, P> {
    pub fn new(guard: &'a Guard<P>) -> Self {
        Self { guard }
    }
}

impl<P> embedded_hal::digital::ErrorType for GuardedPower<'_, P> {
    type Error = core::convert::Infallible;
}

impl<P: GspiPort> embedded_hal::digital::OutputPin for GuardedPower<'_, P> {
    fn set_low(&mut self) -> core::result::Result<(), Self::Error> {
        self.guard.power(false);
        Ok(())
    }

    fn set_high(&mut self) -> core::result::Result<(), Self::Error> {
        self.guard.power(true);
        Ok(())
    }
}

/// RawFrame backend over the cyw43 `NetDriver` (embassy-net-driver 0.2).
pub struct NetBackend<'d, D> {
    pub device: &'d mut D,
}

impl<D: embassy_net_driver::Driver> crate::rawframe::FrameBackend for NetBackend<'_, D> {
    fn link(&mut self, cx: &mut Context<'_>) -> crate::contract::Link {
        match self.device.link_state(cx) {
            embassy_net_driver::LinkState::Up => crate::contract::Link::Up,
            embassy_net_driver::LinkState::Down => crate::contract::Link::Down,
        }
    }

    fn mtu(&self) -> usize {
        self.device.capabilities().max_transmission_unit
    }

    fn transmit(&mut self, cx: &mut Context<'_>, frame: &[u8]) -> Result<bool> {
        use embassy_net_driver::TxToken;
        match self.device.transmit(cx) {
            Some(token) => {
                token.consume(frame.len(), |buf| buf.copy_from_slice(frame));
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn receive(&mut self, cx: &mut Context<'_>, out: &mut [u8]) -> Option<usize> {
        use embassy_net_driver::RxToken;
        let (rx, _tx) = self.device.receive(cx)?;
        rx.consume(|buf| {
            let n = buf.len().min(out.len());
            out[..n].copy_from_slice(&buf[..n]);
            // An oversize frame is reported by length; RawFrame counts it.
            if buf.len() > out.len() { out.len() + 1 } else { n }
        })
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(channel: u8, hl: u8, body: &[u8]) -> ([u8; 64], usize) {
        let mut f = [0u8; 64];
        let len = 12 + body.len();
        f[0..2].copy_from_slice(&(len as u16).to_le_bytes());
        f[2..4].copy_from_slice(&(!(len as u16)).to_le_bytes());
        f[5] = channel;
        f[7] = hl;
        f[12..12 + body.len()].copy_from_slice(body);
        (f, len)
    }

    fn cdc(len: u32, id: u16, status: u32) -> [u8; 16] {
        let mut c = [0u8; 16];
        c[4..8].copy_from_slice(&len.to_le_bytes());
        c[10..12].copy_from_slice(&id.to_le_bytes());
        c[12..16].copy_from_slice(&status.to_le_bytes());
        c
    }

    #[test]
    fn classify_rejects_what_the_driver_would_panic_on() {
        let mut body = [0u8; 24];
        body[..16].copy_from_slice(&cdc(8, 5, 0));
        let (f, n) = frame(0, 12, &body);
        assert_eq!(classify(&f[..n], n, Some((5, 8))), Verdict::Pass);
        assert_eq!(classify(&f[..n], n, Some((6, 8))), Verdict::StaleIoctl);
        assert_eq!(classify(&f[..n], n, Some((5, 4))), Verdict::Reject(Sanitized::IoctlLength));
        body[..16].copy_from_slice(&cdc(9, 5, 0));
        let (f, n) = frame(0, 12, &body);
        assert_eq!(classify(&f[..n], n, Some((5, 64))), Verdict::Reject(Sanitized::CdcLength));
        body[..16].copy_from_slice(&cdc(8, 5, 0xFFFF_FFFF));
        let (f, n) = frame(0, 12, &body);
        assert_eq!(classify(&f[..n], n, Some((5, 8))), Verdict::Reject(Sanitized::IoctlStatus));
        let (f, n) = frame(0, 8, &body);
        assert_eq!(classify(&f[..n], n, Some((5, 8))), Verdict::Reject(Sanitized::Header));
        let (f, n) = frame(0, 13, &body);
        assert_eq!(classify(&f[..n], n, Some((5, 8))), Verdict::Reject(Sanitized::Header));
        let (mut f, n) = frame(0, 12, &body);
        f[2] ^= 1;
        assert_eq!(classify(&f[..n], n, None), Verdict::Unparsed);
    }
}
