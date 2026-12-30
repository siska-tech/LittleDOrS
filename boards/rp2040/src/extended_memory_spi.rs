use embassy_rp::pac::TIMER;
use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::{Duration, block_for};
use littledors_runtime::{
    Loaded,
    extended_memory::{Backend, ExtendedMemory, Fault},
};
use littledors_sdk::{INVALID, NO_RESOURCE, UNSUPPORTED, extended_memory as wire};

use crate::hardware_resources::{self, Bus};
use core::cell::{Cell, RefCell};

const CAPACITY: u32 = 8 * 1024 * 1024;
const PAGE: u32 = 1024;
const BURST: usize = 4;
const SLOTS: usize = 16;
const QUIET: Fault = Fault {
    completed: 0,
    quiet: true,
};
const UNCERTAIN: Fault = Fault {
    completed: 0,
    quiet: false,
};

struct SpiPsram {
    bus: Bus,
    token: u32,
    claimed: bool,
}

type Manager = ExtendedMemory<SpiPsram, SLOTS>;
pub const METADATA_BYTES: u32 = core::mem::size_of::<Option<Manager>>() as u32;
static MEMORY: ThreadModeMutex<RefCell<Option<Manager>>> = ThreadModeMutex::new(RefCell::new(None));
static WATCHDOG_EPOCH: ThreadModeMutex<Cell<u32>> = ThreadModeMutex::new(Cell::new(0));
static DETECTED: ThreadModeMutex<Cell<bool>> = ThreadModeMutex::new(Cell::new(false));
const EPOCH_BUDGET_US: u32 = 1_750_000;
const MAX_TRANSFER: usize = 4096;

pub fn watchdog_epoch() {
    WATCHDOG_EPOCH.borrow().set(TIMER.timerawl().read());
}

pub fn initialize() {
    let mut state = MEMORY.borrow().borrow_mut();
    if state.is_some() {
        return;
    }
    let Some((bus, token)) = hardware_resources::claim_psram() else {
        return;
    };
    let backend = SpiPsram {
        bus,
        token,
        claimed: true,
    };
    let mut manager = ExtendedMemory::new(backend, CAPACITY).expect("PSRAM capacity");
    DETECTED.borrow().set(manager.start().is_ok());
    *state = Some(manager);
}

#[cfg(feature = "heap-profile")]
pub fn inventory() -> [u32; 10] {
    use core::mem::size_of;
    let state = MEMORY.borrow().borrow();
    let backend = size_of::<SpiPsram>() as u32;
    let metadata = size_of::<Option<Manager>>() as u32 - backend;
    let Some(manager) = state.as_ref().filter(|_| DETECTED.borrow().get()) else {
        return [0, 0, 0, 0, 0, metadata, backend, 0, 0, 0];
    };
    let info = manager.info();
    let usage = info.accounting;
    [
        info.capacity,
        usage.allocated,
        usage.free.total,
        usage.free.largest,
        usage.quarantined,
        metadata,
        backend,
        littledors_runtime::extended_memory::STAGING_BYTES as u32,
        usage.allocated - usage.quarantined,
        manager.used_bytes(),
    ]
}

pub fn disable() {
    if let Some(manager) = MEMORY.borrow().borrow_mut().as_mut() {
        manager.stop();
    }
}

pub fn summarize(summary: &mut littledors_sdk::memory_inventory::Summary) {
    use littledors_sdk::memory_inventory as inventory;
    summary.state = inventory::NOT_DETECTED;
    let state = MEMORY.borrow().borrow();
    let Some(manager) = state.as_ref().filter(|_| DETECTED.borrow().get()) else {
        return;
    };
    let info = manager.info();
    let accounting = info.accounting;
    summary.state = if info.capabilities != 0 {
        inventory::ONLINE
    } else if accounting.quarantined != 0 {
        inventory::ISOLATED
    } else {
        inventory::STOPPED
    };
    summary.capabilities = inventory::TRANSFER | inventory::VOLATILE;
    summary.physical = info.capacity;
    summary.reserved = accounting.allocated;
    summary.live = accounting.allocated - accounting.quarantined;
    summary.free = accounting.free.total;
    summary.largest = accounting.free.largest;
    summary.isolated = accounting.quarantined;
    summary.largest_allocatable = manager.largest_reservable(accounting);
    summary.requested = manager.used_bytes();
}

pub fn inventory_span(isolated: bool, index: usize) -> Option<(u32, u32)> {
    MEMORY
        .borrow()
        .borrow()
        .as_ref()
        .filter(|_| DETECTED.borrow().get())?
        .inventory_span(isolated, index)
}

pub fn retire(image: Loaded, quiet: bool) {
    if let Some(manager) = MEMORY.borrow().borrow_mut().as_mut() {
        manager.retire_owner(image.base, quiet);
    }
}

pub unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let mut state = MEMORY.borrow().borrow_mut();
    let Some(manager) = state.as_mut().filter(|_| DETECTED.borrow().get()) else {
        return UNSUPPORTED;
    };
    if manager.info().capabilities == 0 && operation != wire::INFO {
        return UNSUPPORTED;
    }
    let (input_len, output_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (input_len != 0
            && output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    let input = if input_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, input_len) }
    };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    let span = match (operation, input) {
        (wire::FILL, [_, _, _, _, _, _, _, _, a, b, c, d, _]) => {
            u32::from_le_bytes([*a, *b, *c, *d]) as usize
        }
        (wire::READ, _) => output.len().saturating_sub(wire::TRANSFER_HEADER),
        (wire::WRITE, _) => input.len().saturating_sub(8),
        _ => 0,
    };
    if span > MAX_TRANSFER {
        return NO_RESOURCE;
    }
    manager.dispatch(image.base, operation, input, output)
}

impl SpiPsram {
    fn command(&self, tx: &[u8], rx: &mut [u8]) -> Result<(), Fault> {
        if self.bus.psram_transaction(tx, rx) {
            Ok(())
        } else {
            Err(UNCERTAIN)
        }
    }

    fn transfer(
        &self,
        offset: u32,
        len: usize,
        mut command: impl FnMut([u8; 3], usize, usize) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        if !self.claimed || len > CAPACITY as usize || offset > CAPACITY - len as u32 {
            return Err(QUIET);
        }
        let mut completed = 0;
        let epoch = WATCHDOG_EPOCH.borrow().get();
        while completed < len {
            if completed % 64 < BURST
                && TIMER.timerawl().read().wrapping_sub(epoch) >= EPOCH_BUDGET_US
            {
                return Err(Fault { completed, ..QUIET });
            }
            let address = offset + completed as u32;
            let remaining_in_page = (PAGE - address % PAGE) as usize;
            let count = (len - completed).min(remaining_in_page).min(BURST);
            let [_, high, mid, low] = address.to_be_bytes();
            command([high, mid, low], completed, count)
                .map_err(|fault| Fault { completed, ..fault })?;
            completed += count;
        }
        Ok(())
    }
}

impl Backend for SpiPsram {
    fn start(&mut self) -> Result<u32, Fault> {
        if !self.claimed || self.bus.frequency(12_000_000) != 0 {
            return Err(QUIET);
        }
        // Allow the serial device to enter standby before issuing its reset.
        block_for(Duration::from_micros(200));
        self.command(&[0x66], &mut [])?;
        self.command(&[0x99], &mut [])?;
        block_for(Duration::from_micros(2));
        let mut id = [0; 3];
        self.command(&[0x9f, 0, 0, 0], &mut id)?;
        if id[0] != 0x0d || id[1] != 0x5d || (id[2] >> 5 != 2 && id[2] != 0x26) {
            return Err(QUIET);
        }
        Ok(CAPACITY)
    }

    fn stop(&mut self) -> bool {
        if self.claimed {
            self.claimed = !hardware_resources::release_psram(self.bus, self.token);
        }
        !self.claimed
    }

    fn read(&mut self, offset: u32, output: &mut [u8]) -> Result<(), Fault> {
        self.transfer(offset, output.len(), |[a, b, c], start, count| {
            let mut received = [0; BURST];
            self.command(&[0x03, a, b, c], &mut received[..count])?;
            output[start..start + count].copy_from_slice(&received[..count]);
            Ok(())
        })
    }

    fn write(&mut self, offset: u32, input: &[u8]) -> Result<(), Fault> {
        self.transfer(offset, input.len(), |[a, b, c], start, count| {
            let mut frame = [0; 4 + BURST];
            frame[..4].copy_from_slice(&[0x02, a, b, c]);
            frame[4..4 + count].copy_from_slice(&input[start..start + count]);
            self.command(&frame[..4 + count], &mut [])
        })
    }
}
