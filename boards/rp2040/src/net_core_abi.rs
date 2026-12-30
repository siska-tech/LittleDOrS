//! Phase 11 M1.5 experimental Core ABI board integration (Proposals P1 & P3)
//! plus Flash Arbiter Core-0 quiescence bridge.
//!
//! Strictly opt-in (`feature = "experimental-net-abi"`). Disabled for all 22
//! frozen product profiles and 6 Phase 9.5 experiment Cores.
//!
//! Hardware register execution for PIO0 gSPI + DMA remains `HW-PENDING` until
//! real Pico W / Pico 2 W qualification; this module enforces all Core-side
//! ownership, staging (`Loaded::allows_buffer`), composite resource lease,
//! Flash Arbiter quiescence, and Proposal P3 UART error contract invariants.

use core::cell::RefCell;

use critical_section::Mutex;
use embassy_rp::pac::UART1;
use embassy_time::Instant;
use littledors_runtime::{
    Loaded,
    net_core::{
        CYW43_GSPI_RESOURCES, GspiHardware, GspiSupervisor, UartRxRing, cyw43_gspi_catalog,
        gspi_op, uart_err, uart_p3_op,
    },
    resources::{CompositeDriver, Id, Leases},
};
use littledors_sdk::{INVALID, IO, UNSUPPORTED};

const GSPI_CATALOG: [littledors_runtime::resources::Capability; 8] = cyw43_gspi_catalog(&[]);

/// Model/stub gSPI hardware boundary inside Core until physical Pico W / Pico 2 W
/// PIO+DMA hardware qualification (`HW-PENDING`). Enforces strap & quiesce rules.
struct CoreGspiHw {
    active: bool,
    power_on: bool,
}

impl CoreGspiHw {
    const fn new() -> Self {
        Self {
            active: false,
            power_on: false,
        }
    }
}

impl GspiHardware for CoreGspiHw {
    fn start(&mut self, _tx_words: &[u32], _rx_words: usize) -> Result<(), i32> {
        if !self.power_on {
            return Err(IO);
        }
        self.active = true;
        Ok(())
    }

    fn poll(&mut self, rx_out: &mut [u32]) -> Result<Option<u32>, i32> {
        if !self.active {
            return Err(INVALID);
        }
        rx_out.fill(0);
        self.active = false;
        Ok(Some(0))
    }

    fn abort_and_quiesce(&mut self) -> bool {
        self.active = false;
        true
    }

    fn set_power(&mut self, on: bool) -> Result<(), i32> {
        if !on && self.active {
            return Err(littledors_sdk::BUSY);
        }
        self.power_on = on;
        Ok(())
    }
}

struct CoreCompositeDriver;
impl CompositeDriver for CoreCompositeDriver {
    fn prepare(&mut self, _token: u32, _id: Id) -> Result<(), i32> {
        Ok(())
    }
    fn quiesce(&mut self, _token: u32, _id: Id) -> bool {
        true
    }
    fn release(&mut self, _token: u32, _id: Id) {}
}

struct NetCoreState {
    gspi: GspiSupervisor,
    gspi_hw: CoreGspiHw,
    gspi_leases: Leases<8>,
    uart_ring: UartRxRing<256>,
}

static NET_CORE: Mutex<RefCell<NetCoreState>> = Mutex::new(RefCell::new(NetCoreState {
    gspi: GspiSupervisor::new(None),
    gspi_hw: CoreGspiHw::new(),
    gspi_leases: Leases::new(),
    uart_ring: UartRxRing::new(),
}));

pub fn applies(op: u32) -> bool {
    gspi_op::applies(op) || uart_p3_op::applies(op)
}

/// Drain PL011 UART1 RX FIFO into the Core P3 ring, recording exact hardware
/// error bits (`OE`/`FE`/`PE`/`BE`) separately from clean idle.
fn drain_uart1_into_ring(ring: &mut UartRxRing<256>) {
    for _ in 0..32 {
        if UART1.uartfr().read().rxfe() {
            break;
        }
        let dr = UART1.uartdr().read();
        let mut flags = uart_err::NONE;
        if dr.oe() {
            flags |= uart_err::HW_OVERRUN;
        }
        if dr.fe() {
            flags |= uart_err::FRAMING;
        }
        if dr.pe() {
            flags |= uart_err::PARITY;
        }
        if dr.be() {
            flags |= uart_err::BREAK;
        }
        if flags != 0 {
            UART1.uartrsr().write_value(Default::default());
        }
        ring.push_from_irq(dr.data(), flags);
    }
}

/// Dispatch experimental Proposals P1 (`0x000E_0000..=0x000E_0006`) and
/// P3 (`0x000E_0010..=0x000E_0011`) with full `Loaded::allows_buffer` checks.
#[allow(clippy::too_many_arguments)]
pub unsafe fn dispatch(
    image: Loaded,
    owner: u32,
    in_init: bool,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if !applies(operation) {
        return UNSUPPORTED;
    }
    let (in_len, out_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), in_len, false)
        || !image.allows_buffer(output.addr(), out_len, true)
        || (in_len != 0
            && out_len != 0
            && input.addr() < output.addr() + out_len
            && output.addr() < input.addr() + in_len)
    {
        return INVALID;
    }
    let input = if in_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, in_len) }
    };
    let output = if out_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, out_len) }
    };
    let now_us = Instant::now().as_micros();
    critical_section::with(|cs| {
        let mut state = NET_CORE.borrow_ref_mut(cs);
        let state = &mut *state;
        if gspi_op::applies(operation) {
            let mut drv = CoreCompositeDriver;
            state.gspi.dispatch(
                owner,
                in_init,
                now_us,
                operation,
                input,
                output,
                &mut state.gspi_leases,
                &GSPI_CATALOG,
                &mut drv,
                &mut state.gspi_hw,
            )
        } else {
            drain_uart1_into_ring(&mut state.uart_ring);
            state.uart_ring.dispatch(operation, output)
        }
    })
}

/// Teardown experimental gSPI composite lease + UART P3 ring on service STOP/DEINIT.
/// Returns `true` if confirmed quiescent, `false` if quarantined.
pub fn stop_owner(owner: u32) -> bool {
    critical_section::with(|cs| {
        let mut state = NET_CORE.borrow_ref_mut(cs);
        let state = &mut *state;
        let mut drv = CoreCompositeDriver;
        let rc = state
            .gspi
            .stop_owner(owner, &mut state.gspi_leases, &mut drv, &mut state.gspi_hw);
        state.uart_ring.clear();
        let _ = CYW43_GSPI_RESOURCES;
        rc == 0
    })
}

/// Flash Arbiter pre-window Core-0 quiescence hook (`QuiesceHook` target integration).
/// Aborts in-flight gSPI DMA/PIO and sets `BusyFlash` gate before Flash `Program`/`Erase`.
#[allow(dead_code)]
pub fn quiesce_for_flash() -> bool {
    critical_section::with(|cs| {
        let mut state = NET_CORE.borrow_ref_mut(cs);
        let state = &mut *state;
        state.gspi.quiesce_for_flash(&mut state.gspi_hw)
    })
}

/// Flash Arbiter post-window resume hook: clears `BusyFlash` gate after Flash window closes.
#[allow(dead_code)]
pub fn resume_after_flash() {
    critical_section::with(|cs| {
        NET_CORE.borrow_ref_mut(cs).gspi.resume_after_flash();
    })
}
