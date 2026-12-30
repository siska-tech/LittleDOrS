//! PicoCalc LCD stream (Phase 8 M4.5): SPI TX DMA from Core double staging.
//!
//! The LCD XSV keeps the panel protocol; the Core only moves bytes. A request
//! is converted (RGB565 -> RGB666 or big-endian RGB565) into whichever of the
//! two Core staging buffers is not on the wire, the previous DMA is awaited,
//! and the new one is started. Without STREAM_FENCE the call returns with the
//! tail in flight, so conversion and the caller's next work overlap the wire.
//!
//! Fence contract: every other logical I/O operation of the same owner, and
//! every retire/release path, first waits for the tail (DMA idle, TX FIFO
//! empty, controller idle, RX FIFO drained, overrun cleared). The D/C and CS
//! pins therefore never change under an in-flight transfer.
//!
//! Ownership: one channel (CHANNEL) is reserved through the lease manager by
//! a Core owner on first use, so an IO.SYS binding cannot take it. The
//! channel raises no interrupt. Teardown disables, aborts and proves the
//! channel idle; if it cannot, the stream stays quarantined with its lease
//! and staging, and the binding reports BUSY.
use core::cell::RefCell;
use core::sync::atomic::{Ordering, compiler_fence};

use critical_section::{CriticalSection, Mutex};
use embassy_rp::pac::{
    self, DMA, SIO,
    dma::vals::{DataSize, TreqSel},
};
use embassy_time::Instant;
use littledors_runtime::pixel;
use littledors_runtime::resources::{Id, Leases};
use littledors_sdk::{BUSY, INVALID, IO, io, resource};

use super::spi_io::Bus;

pub const CHANNEL: usize = 9;
pub const OWNER: u32 = littledors_runtime::boot::service_id("lcd-stream.core");
const STAGING: usize = pixel::rgb666_len(io::STREAM_BYTES / 2);

#[repr(C, align(4))]
struct Staging([u8; STAGING]);

// Read only by CHANNEL; written only while that buffer is not on the wire
// (the other index is in flight, or the channel is idle).
static mut STAGES: [Staging; 2] = [Staging([0; STAGING]), Staging([0; STAGING])];

#[derive(Clone, Copy)]
struct Stream {
    owner: u32,
    token: u32,
    bus: Bus,
    dc: u8,
    lease: u32,
    /// Staging index whose transfer may still be in flight.
    tail: Option<usize>,
    tail_bytes: u32,
    next: usize,
    last_format: u8,
    quarantined: bool,
}

static STREAM: Mutex<RefCell<Option<Stream>>> = Mutex::new(RefCell::new(None));

#[derive(Clone, Copy, Default)]
pub struct Profile {
    pub calls: u32,
    pub conv_us: u32,
    pub wait_us: u32,
    pub fence_us: u32,
    pub actual_hz: u32,
    pub clk_peri: u32,
}

static PROF: Mutex<RefCell<Profile>> = Mutex::new(RefCell::new(Profile {
    calls: 0,
    conv_us: 0,
    wait_us: 0,
    fence_us: 0,
    actual_hz: 0,
    clk_peri: 0,
}));

pub fn prof_reset() {
    critical_section::with(|cs| {
        let mut p = PROF.borrow_ref_mut(cs);
        p.calls = 0;
        p.conv_us = 0;
        p.wait_us = 0;
        p.fence_us = 0;
        p.clk_peri = embassy_rp::clocks::clk_peri_freq();
        if let Some(s) = *STREAM.borrow_ref(cs) {
            p.actual_hz = s.bus.actual_hz();
        }
    });
}

pub fn prof_snapshot() -> Profile {
    critical_section::with(|cs| *PROF.borrow_ref(cs))
}

fn channel() -> pac::dma::Channel {
    DMA.ch(CHANNEL)
}

fn dma_busy() -> bool {
    channel().ctrl_trig().read().busy()
}

fn now() -> u64 {
    Instant::now().as_micros()
}

/// Twice the nominal wire time of `bytes` plus 2 ms.
fn deadline(bus: Bus, bytes: u32) -> u64 {
    let hz = u64::from(bus.actual_hz().max(100_000));
    now() + 2_000 + u64::from(bytes) * 16_000_000 / hz
}

fn set_count(count: u32) {
    #[cfg(not(littledors_rp2350))]
    channel().trans_count().write_value(count);
    #[cfg(littledors_rp2350)]
    channel().trans_count().write(|w| w.set_count(count));
}

fn wait_dma(until: u64) -> bool {
    while dma_busy() {
        if now() >= until {
            return false;
        }
    }
    true
}

/// Wait until every queued byte has left the controller, then empty RX.
fn drain(bus: Bus, until: u64) -> bool {
    let controller = bus.controller();
    loop {
        let status = controller.sr().read();
        if status.rne() {
            let _ = controller.dr().read();
        } else if status.tfe() && !status.bsy() {
            break;
        } else if now() >= until {
            return false;
        }
    }
    while controller.sr().read().rne() {
        let _ = controller.dr().read();
    }
    controller.icr().write(|w| w.set_roric(true));
    true
}

/// Disable, abort and prove the channel idle (it never raises an interrupt).
fn abort() -> bool {
    let mut ctrl = pac::dma::regs::CtrlTrig(0);
    ctrl.set_chain_to(CHANNEL as u8);
    channel().al1_ctrl().write_value(ctrl.0);
    DMA.chan_abort()
        .write_value(pac::dma::regs::ChanAbort(1 << CHANNEL));
    let until = now() + 2_000;
    loop {
        if DMA.chan_abort().read().0 & (1 << CHANNEL) == 0 && !dma_busy() {
            return true;
        }
        if now() >= until {
            return false;
        }
    }
}

fn start(bus: Bus, index: usize, len: usize) {
    let controller = bus.controller();
    controller.dmacr().write(|w| w.set_txdmae(true));
    let source = unsafe { (&raw const STAGES[index].0).cast::<u8>() };
    let ch = channel();
    ch.ctrl_trig().write(|w| {
        w.set_read_error(true);
        w.set_write_error(true);
    });
    ch.read_addr().write_value(source.addr() as u32);
    ch.write_addr()
        .write_value(controller.dr().as_ptr().addr() as u32);
    set_count(len as u32);
    compiler_fence(Ordering::Release);
    cortex_m::asm::dmb();
    ch.ctrl_trig().write(|w| {
        w.set_chain_to(CHANNEL as u8);
        w.set_treq_sel(if bus.unit() == 0 {
            TreqSel::SPI0_TX
        } else {
            TreqSel::SPI1_TX
        });
        w.set_data_size(DataSize::SIZE_BYTE);
        w.set_incr_read(true);
        w.set_incr_write(false);
        w.set_irq_quiet(true);
        w.set_en(true);
    });
}

fn update(f: impl FnOnce(&mut Stream)) {
    critical_section::with(|cs| {
        if let Some(stream) = STREAM.borrow_ref_mut(cs).as_mut() {
            f(stream);
        }
    });
}

/// Wait for the tail of `stream` and clear it.
fn settle(stream: Stream) -> bool {
    if stream.tail.is_none() {
        return true;
    }
    let until = deadline(stream.bus, stream.tail_bytes);
    if !wait_dma(until) || !drain(stream.bus, until) {
        return false;
    }
    update(|s| s.tail = None);
    true
}

/// A stalled wire: stop the channel, reset the controller and return the
/// binding, as the polled SPI_WRITE path does on its deadline.
fn fail(owner: u32, token: u32) -> i32 {
    let quiet = abort();
    critical_section::with(|cs| {
        let mut leases = super::LEASES.borrow_ref_mut(cs);
        if let Some(bus) = Bus::from_claims(&leases, owner, token) {
            bus.shutdown();
            let _ = leases.release_binding(owner, token);
        }
        finish(cs, &mut leases, quiet);
    });
    IO
}

/// Drop the stream if quiet; otherwise keep it, its lease and its staging.
fn finish(cs: CriticalSection<'_>, leases: &mut Leases<{ super::LEASE_SLOTS }>, quiet: bool) {
    let mut slot = STREAM.borrow_ref_mut(cs);
    let Some(stream) = *slot else {
        return;
    };
    if quiet {
        if !stream.bus.in_reset() {
            stream
                .bus
                .controller()
                .dmacr()
                .write(|w| w.set_txdmae(false));
        }
        let _ = leases.release_binding(OWNER, stream.lease);
        *slot = None;
    } else if let Some(active) = slot.as_mut() {
        active.quarantined = true;
    }
}

/// Fence the active stream of `owner` before another operation touches its
/// bus or pins. Zero when nothing is in flight.
pub fn fence(owner: u32) -> i32 {
    let Some(stream) = critical_section::with(|cs| {
        STREAM
            .borrow_ref(cs)
            .filter(|s| s.owner == owner && s.tail.is_some() && !s.quarantined)
    }) else {
        return 0;
    };
    let t0 = now();
    let ok = settle(stream);
    let dt = now().saturating_sub(t0) as u32;
    critical_section::with(|cs| {
        let mut p = PROF.borrow_ref_mut(cs);
        p.fence_us = p.fence_us.wrapping_add(dt);
    });
    if ok {
        0
    } else {
        fail(stream.owner, stream.token)
    }
}

/// Request body after VERSION: SPI token, D/C token, flags, payload.
pub fn dispatch(owner: u32, body: &[u8]) -> i32 {
    let [s0, s1, s2, s3, d0, d1, d2, d3, flags, payload @ ..] = body else {
        return INVALID;
    };
    let (spi, dc_token) = (
        u32::from_le_bytes([*s0, *s1, *s2, *s3]),
        u32::from_le_bytes([*d0, *d1, *d2, *d3]),
    );
    let format = flags & io::STREAM_FORMAT;
    let command = flags & io::STREAM_COMMAND != 0;
    if flags & !(io::STREAM_FORMAT | io::STREAM_COMMAND | io::STREAM_FENCE) != 0
        || format > io::STREAM_RGB565
        || (command && format != io::STREAM_RAW)
        || (format != io::STREAM_RAW && payload.len() % 2 != 0)
        || !(1..=io::STREAM_BYTES).contains(&payload.len())
    {
        return INVALID;
    }
    let opened = critical_section::with(|cs| {
        let mut leases = super::LEASES.borrow_ref_mut(cs);
        let Some(bus) = Bus::from_claims(&leases, owner, spi) else {
            return Err(INVALID);
        };
        let Some(dc) = leases.binding_gpio(owner, dc_token) else {
            return Err(INVALID);
        };
        if super::async_bus::pending(cs, (owner, spi)) {
            return Err(BUSY);
        }
        if bus.in_reset() {
            return Err(IO);
        }
        let mut slot = STREAM.borrow_ref_mut(cs);
        match slot.as_mut() {
            Some(s) if s.owner == owner && s.token == spi && !s.quarantined => {
                s.dc = dc;
                return Ok(*s);
            }
            Some(_) => return Err(BUSY),
            None => {}
        }
        if super::dma_io::quarantined(cs, CHANNEL as u8) {
            return Err(BUSY);
        }
        let mut token = [0; 4];
        if leases.acquire_binding(OWNER, &[Id(resource::DMA, CHANNEL as u8)], &mut token) != 0 {
            return Err(BUSY);
        }
        let stream = Stream {
            owner,
            token: spi,
            bus,
            dc,
            lease: u32::from_le_bytes(token),
            tail: None,
            tail_bytes: 0,
            next: 0,
            last_format: io::STREAM_RAW,
            quarantined: false,
        };
        *slot = Some(stream);
        Ok(stream)
    });
    let mut stream = match opened {
        Ok(stream) => stream,
        Err(error) => return error,
    };
    let mut data = payload;
    if command {
        // D/C changes only with the wire idle.
        if !settle(stream) {
            return fail(owner, spi);
        }
        stream.tail = None;
        SIO.gpio_out(0).value_clr().write_value(1 << stream.dc);
        let sent = stream.bus.write(&data[..1]);
        SIO.gpio_out(0).value_set().write_value(1 << stream.dc);
        if sent != 0 {
            return fail(owner, spi);
        }
        data = &data[1..];
    } else {
        SIO.gpio_out(0).value_set().write_value(1 << stream.dc);
    }
    if !data.is_empty() {
        let index = stream.next;
        // `index` is not the in-flight buffer: the tail, if any, is the other.
        let stage = unsafe { &mut (*(&raw mut STAGES[index])).0 };
        let t0 = now();
        let len = match format {
            io::STREAM_RGB666 => pixel::rgb565_to_rgb666(data, stage),
            io::STREAM_RGB565 => pixel::rgb565_to_be(data, stage),
            _ => {
                stage[..data.len()].copy_from_slice(data);
                data.len()
            }
        };
        let t1 = now();
        let until = deadline(stream.bus, stream.tail_bytes);
        if !wait_dma(until) {
            return fail(owner, spi);
        }
        let t2 = now();
        start(stream.bus, index, len);
        stream.tail = Some(index);
        stream.tail_bytes = len as u32;
        stream.next = index ^ 1;
        let hz = stream.bus.actual_hz();
        critical_section::with(|cs| {
            if let Some(s) = STREAM.borrow_ref_mut(cs).as_mut() {
                s.tail = stream.tail;
                s.tail_bytes = stream.tail_bytes;
                s.next = stream.next;
                if !command && format != io::STREAM_RAW {
                    s.last_format = format;
                }
            }
            let mut p = PROF.borrow_ref_mut(cs);
            p.calls = p.calls.wrapping_add(1);
            p.conv_us = p.conv_us.wrapping_add(t1.saturating_sub(t0) as u32);
            p.wait_us = p.wait_us.wrapping_add(t2.saturating_sub(t1) as u32);
            p.actual_hz = hz;
            p.clk_peri = embassy_rp::clocks::clk_peri_freq();
        });
    }
    if flags & io::STREAM_FENCE != 0 && !settle(stream) {
        return fail(owner, spi);
    }
    0
}

pub fn direct_ready() -> bool {
    critical_section::with(|cs| {
        STREAM.borrow_ref(cs).is_some_and(|s| {
            !s.quarantined
                && !s.bus.in_reset()
                && matches!(s.last_format, io::STREAM_RGB666 | io::STREAM_RGB565)
        })
    })
}

/// Fast-path pixel stream for contiguous scanlines while CS and D/C are already
/// set for GRAM write by the LCD service.
pub fn dispatch_direct(payload: &[u8]) -> i32 {
    if payload.is_empty() || payload.len() > io::STREAM_BYTES || payload.len() % 2 != 0 {
        return INVALID;
    }
    let Some(mut stream) = critical_section::with(|cs| {
        STREAM.borrow_ref(cs).filter(|s| {
            !s.quarantined
                && !s.bus.in_reset()
                && matches!(s.last_format, io::STREAM_RGB666 | io::STREAM_RGB565)
        })
    }) else {
        return IO;
    };
    let index = stream.next;
    let stage = unsafe { &mut (*(&raw mut STAGES[index])).0 };
    let t0 = now();
    let len = match stream.last_format {
        io::STREAM_RGB666 => pixel::rgb565_to_rgb666(payload, stage),
        io::STREAM_RGB565 => pixel::rgb565_to_be(payload, stage),
        _ => return INVALID,
    };
    let t1 = now();
    let until = deadline(stream.bus, stream.tail_bytes);
    if !wait_dma(until) {
        return fail(stream.owner, stream.token);
    }
    let t2 = now();
    start(stream.bus, index, len);
    stream.tail = Some(index);
    stream.tail_bytes = len as u32;
    stream.next = index ^ 1;
    critical_section::with(|cs| {
        if let Some(s) = STREAM.borrow_ref_mut(cs).as_mut() {
            s.tail = stream.tail;
            s.tail_bytes = stream.tail_bytes;
            s.next = stream.next;
        }
        let mut p = PROF.borrow_ref_mut(cs);
        p.calls = p.calls.wrapping_add(1);
        p.conv_us = p.conv_us.wrapping_add(t1.saturating_sub(t0) as u32);
        p.wait_us = p.wait_us.wrapping_add(t2.saturating_sub(t1) as u32);
    });
    0
}

/// Release or retire: abort anything still in flight, then return the
/// channel. False keeps the stream quarantined.
pub fn retire(
    cs: CriticalSection<'_>,
    leases: &mut Leases<{ super::LEASE_SLOTS }>,
    owner: Option<u32>,
    token: Option<u32>,
) -> bool {
    let Some(stream) = *STREAM.borrow_ref(cs) else {
        return true;
    };
    if owner.is_some_and(|o| o != stream.owner) || token.is_some_and(|t| t != stream.token) {
        return true;
    }
    let quiet = !dma_busy() || abort();
    finish(cs, leases, quiet);
    quiet
}

/// Recovery path before a watchdog reset.
pub fn emergency_stop() -> bool {
    abort()
}
