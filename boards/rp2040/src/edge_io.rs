use core::cell::RefCell;

use critical_section::{CriticalSection, Mutex};
use embassy_rp::pac::IO_BANK0;
use littledors_runtime::{io_timer::Tickets, resources::Leases};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, io, resource};

#[derive(Clone, Copy)]
struct Registration {
    lease: (u32, u32),
    pin: u8,
    ticket: u32,
}

static ARMED: Mutex<RefCell<[Option<Registration>; 8]>> = Mutex::new(RefCell::new([None; 8]));
static TICKETS: Mutex<RefCell<Tickets>> = Mutex::new(RefCell::new(Tickets::new()));

fn clear(pin: u8) {
    let pin = usize::from(pin);
    IO_BANK0.intr(pin / 8).write(|reg| {
        reg.set_edge_low(pin % 8, true);
        reg.set_edge_high(pin % 8, true);
    });
}

pub fn dispatch(
    cs: CriticalSection<'_>,
    lease: (u32, u32),
    pin: u8,
    operation: u32,
    data: &[u8],
    output: &mut [u8],
) -> i32 {
    let mut registrations = ARMED.borrow_ref_mut(cs);
    if let (io::IRQ_REGISTER, [], [a, b, c, d]) = (operation, data, &mut *output) {
        if registrations.iter().flatten().any(|entry| entry.pin == pin) {
            return BUSY;
        }
        let Some(slot) = registrations.iter_mut().find(|slot| slot.is_none()) else {
            return NO_RESOURCE;
        };
        let Some(ticket) = TICKETS.borrow_ref_mut(cs).allocate() else {
            return NO_RESOURCE;
        };
        clear(pin);
        *slot = Some(Registration { lease, pin, ticket });
        [*a, *b, *c, *d] = ticket.to_le_bytes();
        return 0;
    }

    let Ok(ticket) = <[u8; 4]>::try_from(data) else {
        return INVALID;
    };
    let Some(slot) = registrations.iter_mut().find(|slot| {
        slot.is_some_and(|entry| {
            (entry.lease, entry.pin, entry.ticket) == (lease, pin, u32::from_le_bytes(ticket))
        })
    }) else {
        return INVALID;
    };
    match (operation, output) {
        (io::IRQ_POLL, [edges]) => {
            let pin = usize::from(pin);
            let status = IO_BANK0.intr(pin / 8).read();
            let result =
                u8::from(status.edge_low(pin % 8)) | (u8::from(status.edge_high(pin % 8)) << 1);
            if result == 0 {
                return BUSY;
            }
            *edges = result;
        }
        (io::IRQ_UNREGISTER, []) => {}
        _ => return INVALID,
    }
    clear(pin);
    *slot = None;
    0
}

pub fn release<const N: usize>(
    cs: CriticalSection<'_>,
    leases: &Leases<N>,
    owner: u32,
    token: u32,
) {
    if let Some(pin) = super::analog_io::pin(leases, owner, token, resource::IRQ) {
        for slot in ARMED.borrow_ref_mut(cs).iter_mut() {
            if slot.is_some_and(|entry| entry.lease == (owner, token)) {
                *slot = None;
            }
        }
        clear(pin);
        super::reset_gpio(usize::from(pin));
    }
}
