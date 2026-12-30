use core::{
    cell::RefCell,
    sync::atomic::{Ordering, compiler_fence},
};

use critical_section::{CriticalSection, Mutex};
use embassy_rp::pac::{
    DMA,
    dma::vals::{DataSize, TreqSel},
};
use littledors_runtime::io_timer::Tickets;
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, io};

#[derive(Clone, Copy)]
struct Work {
    owner: u32,
    token: u32,
    channel: u8,
    ticket: u32,
    bytes: usize,
    aborting: bool,
    retired: bool,
}

static WORK: Mutex<RefCell<Option<Work>>> = Mutex::new(RefCell::new(None));
static TICKETS: Mutex<RefCell<Tickets>> = Mutex::new(RefCell::new(Tickets::new()));
// DMA addresses are stable, private to Core, and never point inside a module.
// The critical section serializes CPU accesses. No references to these arrays
// exist while DMA can access them.
static mut SOURCE: [u8; io::DMA_BYTES] = [0; io::DMA_BYTES];
static mut DESTINATION: [u8; io::DMA_BYTES] = [0; io::DMA_BYTES];

fn idle(work: Work) -> bool {
    let channel = DMA.ch(usize::from(work.channel));
    !channel.ctrl_trig().read().busy()
}

fn abort(work: &mut Work) {
    // A finite, unpaced Core-only copy can drain. Avoid the RP2040 abort
    // race where an in-flight write can outlive the channel-abort status.
    work.aborting = true;
}

pub fn quarantined(cs: CriticalSection<'_>, channel: u8) -> bool {
    WORK.borrow_ref(cs)
        .is_some_and(|work| work.channel == channel && work.retired && !idle(work))
}

pub fn dispatch(
    cs: CriticalSection<'_>,
    owner: u32,
    token: u32,
    channel: u8,
    operation: u32,
    data: &[u8],
    out: &mut [u8],
) -> i32 {
    let mut current = WORK.borrow_ref_mut(cs);
    if current.is_some_and(|work| work.retired && idle(work)) {
        *current = None;
    }

    if operation == io::DMA_SUBMIT {
        if !(1..=io::DMA_BYTES).contains(&data.len()) || out.len() != 4 {
            return INVALID;
        }
        if current.is_some() {
            return BUSY;
        }
        let hardware = DMA.ch(usize::from(channel));
        if hardware.ctrl_trig().read().busy() {
            return BUSY;
        }
        let Some(ticket) = TICKETS.borrow_ref_mut(cs).allocate() else {
            return NO_RESOURCE;
        };
        let source = (&raw mut SOURCE).cast::<u8>();
        let destination = (&raw mut DESTINATION).cast::<u8>();
        // The previous owner was either consumed, or proven idle after abort.
        for (offset, &byte) in data.iter().enumerate() {
            unsafe { source.add(offset).write_volatile(byte) };
        }
        *current = Some(Work {
            owner,
            token,
            channel,
            ticket,
            bytes: data.len(),
            aborting: false,
            retired: false,
        });
        hardware.ctrl_trig().write(|reg| {
            reg.set_read_error(true);
            reg.set_write_error(true);
        });
        hardware.read_addr().write_value(source.addr() as u32);
        hardware.write_addr().write_value(destination.addr() as u32);
        hardware.al2_trans_count().write_value(data.len() as u32);
        compiler_fence(Ordering::Release);
        cortex_m::asm::dmb();
        hardware.ctrl_trig().write(|reg| {
            reg.set_chain_to(channel);
            reg.set_treq_sel(TreqSel::PERMANENT);
            reg.set_data_size(DataSize::SIZE_BYTE);
            reg.set_incr_read(true);
            reg.set_incr_write(true);
            reg.set_irq_quiet(true);
            reg.set_en(true);
        });
        out.copy_from_slice(&ticket.to_le_bytes());
        return 0;
    }

    let Ok(ticket) = <[u8; 4]>::try_from(data) else {
        return INVALID;
    };
    let Some(work) = current.as_mut() else {
        return INVALID;
    };
    if work.retired
        || (work.owner, work.token, work.ticket) != (owner, token, u32::from_le_bytes(ticket))
    {
        return INVALID;
    }
    match operation {
        io::DMA_CANCEL if out.is_empty() => {
            abort(work);
            if !idle(*work) {
                return BUSY;
            }
        }
        io::DMA_POLL if out.len() == work.bytes && !work.aborting => {
            if !idle(*work) {
                return BUSY;
            }
            let hardware = DMA.ch(usize::from(channel));
            if hardware.ctrl_trig().read().ahb_error() || hardware.al2_trans_count().read() != 0 {
                *current = None;
                return IO;
            }
            cortex_m::asm::dmb();
            compiler_fence(Ordering::Acquire);
            let source = (&raw const DESTINATION).cast::<u8>();
            for (offset, byte) in out.iter_mut().enumerate() {
                *byte = unsafe { source.add(offset).read_volatile() };
            }
        }
        _ => return INVALID,
    }
    *current = None;
    0
}

pub fn retire(cs: CriticalSection<'_>, owner: Option<u32>, token: Option<u32>) -> bool {
    let mut current = WORK.borrow_ref_mut(cs);
    let Some(work) = current.as_mut().filter(|work| {
        owner.is_none_or(|value| value == work.owner)
            && token.is_none_or(|value| value == work.token)
    }) else {
        return true;
    };
    work.retired = true;
    abort(work);
    if idle(*work) {
        *current = None;
        true
    } else {
        // Keep the channel and both staging buffers quarantined. All logical
        // submissions remain blocked until a later poll observes quiescence.
        false
    }
}
