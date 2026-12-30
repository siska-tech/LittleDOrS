use core::cell::RefCell;

use critical_section::{CriticalSection, Mutex};
use embassy_time::Instant;
use littledors_runtime::{io_timer::Tickets, resources::Leases};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, io};

use super::{Bus, i2c_io, uart_io};

type Lease = (u32, u32);

#[derive(Clone, Copy)]
struct Request {
    lease: Lease,
    ticket: u32,
    deadline: u64,
    receive: usize,
    uart_tx: Option<u8>,
}

static PENDING: Mutex<RefCell<[Option<Request>; 4]>> = Mutex::new(RefCell::new([None; 4]));
static TICKETS: Mutex<RefCell<Tickets>> = Mutex::new(RefCell::new(Tickets::new()));

pub fn pending(cs: CriticalSection<'_>, lease: Lease) -> bool {
    PENDING
        .borrow_ref(cs)
        .iter()
        .flatten()
        .any(|entry| entry.lease == lease)
}

pub fn discard(cs: CriticalSection<'_>, owner: Option<u32>, token: Option<u32>) {
    for slot in PENDING.borrow_ref_mut(cs).iter_mut() {
        if slot.is_some_and(|entry| {
            owner.is_none_or(|value| value == entry.lease.0)
                && token.is_none_or(|value| value == entry.lease.1)
        }) {
            *slot = None;
        }
    }
}

pub fn dispatch<const N: usize>(
    cs: CriticalSection<'_>,
    leases: &Leases<N>,
    lease: Lease,
    operation: u32,
    data: &[u8],
    out: &mut [u8],
) -> i32 {
    let spi = Bus::from_claims(leases, lease.0, lease.1);
    let i2c = i2c_io::Bus::from_claims(leases, lease.0, lease.1);
    let uart = uart_io::Port::from_claims(leases, lease.0, lease.1);
    let mut requests = PENDING.borrow_ref_mut(cs);
    let active = requests
        .iter()
        .position(|slot| slot.is_some_and(|entry| entry.lease == lease));
    match (operation, data, out) {
        (
            operation @ (io::SPI_SUBMIT | io::I2C_SUBMIT | io::I2C_SLOW_SUBMIT | io::UART_SUBMIT),
            data,
            [a, b, c, d],
        ) => {
            if active.is_some() {
                return BUSY;
            }
            let Some(slot) = requests.iter_mut().find(|slot| slot.is_none()) else {
                return NO_RESOURCE;
            };
            let Some(ticket) = TICKETS.borrow_ref_mut(cs).allocate() else {
                return NO_RESOURCE;
            };
            let mut uart_tx = None;
            let (status, receive, timeout) = match (operation, data, spi, i2c, uart.as_ref()) {
                (io::SPI_SUBMIT, [send], Some(bus), _, _) => (bus.begin(*send), 1, 100),
                (
                    io::I2C_SUBMIT | io::I2C_SLOW_SUBMIT,
                    [address, count, send @ ..],
                    _,
                    Some(bus),
                    _,
                ) => {
                    let receive = usize::from(*count);
                    let slow = operation == io::I2C_SLOW_SUBMIT;
                    if slow && !cfg!(feature = "picocalc") {
                        return INVALID;
                    }
                    (
                        bus.begin(*address, send, receive, slow),
                        receive,
                        if slow { 16_000 } else { 2_000 },
                    )
                }
                (io::UART_SUBMIT, [], _, _, Some(_)) => (0, 1, 100_000),
                (io::UART_SUBMIT, [byte], _, _, Some(_)) => {
                    uart_tx = Some(*byte);
                    (0, 0, 100_000)
                }
                _ => return INVALID,
            };
            if status != 0 {
                return status;
            }
            *slot = Some(Request {
                lease,
                ticket,
                receive,
                uart_tx,
                deadline: Instant::now().as_micros() + timeout,
            });
            [*a, *b, *c, *d] = ticket.to_le_bytes();
            0
        }
        (io::BUS_POLL | io::BUS_CANCEL, [a, b, c, d], output) => {
            let Some(slot) = active.map(|index| &mut requests[index]) else {
                return INVALID;
            };
            let Some(request) =
                slot.filter(|entry| entry.ticket == u32::from_le_bytes([*a, *b, *c, *d]))
            else {
                return INVALID;
            };
            let status = match (operation, spi, i2c, uart, output) {
                (io::BUS_CANCEL, Some(bus), _, _, []) => bus.restore(),
                (io::BUS_CANCEL, _, Some(bus), _, []) => bus.shutdown(),
                (io::BUS_POLL, Some(bus), _, _, [byte]) => {
                    let status = bus.poll(request.deadline, byte);
                    if status != 0 && status != BUSY {
                        let _ = bus.restore();
                    }
                    status
                }
                (io::BUS_POLL, _, Some(bus), _, read) if read.len() == request.receive => {
                    bus.poll(request.deadline, read)
                }
                (io::BUS_CANCEL, _, _, Some(_), []) => 0,
                (io::BUS_POLL, _, _, Some(port), read) if read.len() == request.receive => {
                    port.poll(request.uart_tx, request.deadline, read)
                }
                _ => return INVALID,
            };
            if status != BUSY {
                *slot = None;
            }
            status
        }
        _ => INVALID,
    }
}
