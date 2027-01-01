use core::cell::RefCell;

use critical_section::Mutex;
use embassy_rp::pac::{IO_BANK0, PADS_BANK0, SIO};
use littledors_runtime::io_map::{Board, Device, FILE_BYTES, InputRoute, Map, valid_name};
use littledors_runtime::resources::{Capability, Id, Leases};
use littledors_sdk::resource::*;
use littledors_sdk::{INVALID, NO_RESOURCE, UNSUPPORTED, io};

#[path = "analog_io.rs"]
mod analog_io;
#[path = "async_bus.rs"]
mod async_bus;
#[path = "dma_io.rs"]
mod dma_io;
#[path = "edge_io.rs"]
mod edge_io;
#[path = "i2c_io.rs"]
mod i2c_io;
#[cfg(littledors_quad)]
#[path = "quad_serial.rs"]
mod quad_serial;
#[cfg(littledors_residual_fixture)]
#[path = "residual_fixture.rs"]
pub(crate) mod residual_fixture;

#[cfg(littledors_quad)]
pub fn quad_operation(operation: u32) -> bool {
    (littledors_sdk::quad::ACQUIRE..=littledors_sdk::quad::BATCH).contains(&operation)
}

#[cfg(littledors_quad)]
pub unsafe fn dispatch_quad(
    image: littledors_runtime::Loaded,
    owner: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    unsafe {
        quad_serial::dispatch(
            image,
            owner,
            operation,
            input,
            input_len as usize,
            output,
            output_len as usize,
        )
    }
}

#[path = "spi_io.rs"]
mod spi_io;
#[cfg(feature = "picocalc")]
#[path = "spi_stream.rs"]
mod spi_stream;
#[cfg(feature = "picocalc")]
pub use spi_stream::{
    direct_ready as spi_stream_direct_ready, dispatch_direct as spi_stream_direct,
    prof_reset as spi_stream_prof_reset, prof_snapshot as spi_stream_prof_snapshot,
};

#[cfg(feature = "picocalc")]
static LAST_SPI_RX: Mutex<RefCell<[u8; 8]>> = Mutex::new(RefCell::new([0; 8]));

#[cfg(feature = "picocalc")]
pub fn last_spi_rx() -> [u8; 8] {
    critical_section::with(|cs| *LAST_SPI_RX.borrow_ref(cs))
}
#[path = "uart_io.rs"]
mod uart_io;
pub(crate) use spi_io::Bus;

#[cfg(feature = "kagura-dev")]
const XLINK: u32 = littledors_runtime::boot::service_id("xlink.xsv");

const CATALOG: &[Capability] = &[
    #[cfg(feature = "kagura-dev")]
    Capability {
        id: Id(UART, 0),
        modes: EXCLUSIVE,
        owners: &[XLINK],
    },
    #[cfg(feature = "kagura-dev")]
    Capability {
        id: Id(GPIO, 0),
        modes: EXCLUSIVE,
        owners: &[XLINK],
    },
    #[cfg(feature = "kagura-dev")]
    Capability {
        id: Id(GPIO, 1),
        modes: EXCLUSIVE,
        owners: &[XLINK],
    },
    #[cfg(feature = "pio-usb-host")]
    Capability {
        id: Id(USB, 1),
        modes: EXCLUSIVE,
        owners: &[],
    },
    #[cfg(feature = "pio-usb-host")]
    Capability {
        id: Id(GPIO, 6),
        modes: EXCLUSIVE,
        owners: &[],
    },
    #[cfg(feature = "pio-usb-host")]
    Capability {
        id: Id(GPIO, 7),
        modes: EXCLUSIVE,
        owners: &[],
    },
    #[cfg(feature = "pio-usb-host")]
    Capability {
        id: Id(PIO, 0),
        modes: EXCLUSIVE,
        owners: &[],
    },
    #[cfg(feature = "pio-usb-host")]
    Capability {
        id: Id(IRQ, 0),
        modes: EXCLUSIVE,
        owners: &[],
    },
    Capability {
        id: Id(USB, 0),
        modes: SHARED,
        owners: &[],
    },
    // PicoCalc audio: only the Core audio supervisor may hold these.
    #[cfg(feature = "picocalc")]
    Capability {
        id: Id(GPIO, 26),
        modes: EXCLUSIVE,
        owners: &[crate::audio_abi::OWNER],
    },
    #[cfg(feature = "picocalc")]
    Capability {
        id: Id(GPIO, 27),
        modes: EXCLUSIVE,
        owners: &[crate::audio_abi::OWNER],
    },
    #[cfg(feature = "picocalc")]
    Capability {
        id: Id(PWM, 5),
        modes: EXCLUSIVE,
        owners: &[crate::audio_abi::OWNER],
    },
    #[cfg(feature = "picocalc")]
    Capability {
        id: Id(DMA, 10),
        modes: EXCLUSIVE,
        owners: &[crate::audio_abi::OWNER],
    },
    #[cfg(feature = "picocalc")]
    Capability {
        id: Id(DMA, 11),
        modes: EXCLUSIVE,
        owners: &[crate::audio_abi::OWNER],
    },
];

/// Reserve the PicoCalc audio members as one composite generation.
#[cfg(feature = "picocalc")]
pub fn acquire_audio(
    ids: &[Id],
    driver: &mut impl littledors_runtime::resources::CompositeDriver,
) -> Result<u32, i32> {
    critical_section::with(|cs| {
        LEASES
            .borrow_ref_mut(cs)
            .acquire_composite(CATALOG, crate::audio_abi::OWNER, ids, driver)
    })
}

/// Zero only when every member was proven quiet and returned.
#[cfg(feature = "picocalc")]
pub fn stop_audio(
    token: u32,
    driver: &mut impl littledors_runtime::resources::CompositeDriver,
) -> i32 {
    critical_section::with(|cs| {
        LEASES
            .borrow_ref_mut(cs)
            .stop_composite(crate::audio_abi::OWNER, token, driver)
    })
}

const LEASE_SLOTS: usize = if cfg!(all(littledors_rp2350, feature = "psram-pio")) {
    // Keep room for the five-member Audio lease alongside the PicoCalc
    // bindings and the XMEM watchdog's composite PIO/DMA reservation.
    40
} else if cfg!(feature = "psram-pio") {
    32
} else {
    24
};
static LEASES: Mutex<RefCell<Leases<LEASE_SLOTS>>> = Mutex::new(RefCell::new(Leases::new()));
static TIMERS: Mutex<RefCell<littledors_runtime::io_timer::Timers>> =
    Mutex::new(RefCell::new(littledors_runtime::io_timer::Timers::new()));
static MAP: Mutex<RefCell<Option<Map>>> = Mutex::new(RefCell::new(None));
#[cfg(feature = "pio-usb-host")]
pub fn hid_swapped() -> bool {
    critical_section::with(|cs| {
        matches!(
            service_binding(cs, b"USBHID", Device::HidPioUsb { swapped: false }),
            Device::HidPioUsb { swapped: true }
        )
    })
}

pub fn input_hd() -> bool {
    input_route() == InputRoute::KaguraHd
}

pub fn input_route() -> InputRoute {
    critical_section::with(|cs| {
        MAP.borrow_ref(cs)
            .as_ref()
            .map_or(InputRoute::Legacy, Map::input)
    })
}

pub fn load(board: Board) -> Result<(), &'static [u8]> {
    use littledors_storage::{Error, VfsError};
    const RECOVERY: &[u8] = b"recovery=io-config\r\n";
    match crate::storage::with(|vfs| vfs.stat("/IO.SYS")) {
        Err(VfsError::Filesystem(Error::NotFound)) => return Ok(()),
        Err(_) => return Err(RECOVERY),
        Ok(_) => {}
    }
    let mut bytes = [0; FILE_BYTES];
    let input =
        crate::native_services::read_bounded("/IO.SYS", &mut bytes).map_err(|_| RECOVERY)?;
    let reserved = [
        Id(GPIO, 0), // Boot diagnostic or XLINK TX.
        #[cfg(any(
            feature = "kagura-dev",
            feature = "hd-host-legacy",
            feature = "kagura-display"
        ))]
        Id(GPIO, 1),
        #[cfg(feature = "pio-usb-host")]
        Id(GPIO, 6),
        #[cfg(feature = "pio-usb-host")]
        Id(GPIO, 7),
    ];
    let map = Map::parse(board, &reserved, input).map_err(|_| RECOVERY)?;
    if (map.get(b"XLINK") == Some(Device::XlinkUart) && !cfg!(feature = "kagura-dev"))
        || (matches!(map.get(b"USBHID"), Some(Device::HidPioUsb { .. }))
            && !cfg!(feature = "pio-usb-host"))
    {
        return Err(RECOVERY);
    }
    match map.input() {
        InputRoute::KaguraHd
            if !cfg!(all(feature = "kagura-dev", feature = "pio-usb-host"))
                || board != Board::Xiao =>
        {
            return Err(RECOVERY);
        }
        InputRoute::Shell if !cfg!(feature = "pio-usb-host") || board != Board::Xiao => {
            return Err(RECOVERY);
        }
        _ => {}
    }
    critical_section::with(|cs| *MAP.borrow_ref_mut(cs) = Some(map));
    Ok(())
}

#[cfg(littledors_extended)]
pub const PSRAM_OWNER: u32 = u32::MAX;

#[cfg(all(feature = "psram-spi", not(littledors_rp2350)))]
pub fn claim_psram() -> Option<(Bus, u32)> {
    critical_section::with(|cs| {
        let device = MAP.borrow_ref(cs).as_ref()?.get(b"PSRAM")?;
        if !matches!(device, Device::Spi { .. }) {
            return None;
        }
        let mut leases = LEASES.borrow_ref_mut(cs);
        let mut token = [0; 4];
        if leases.acquire_binding(PSRAM_OWNER, device.claims(&mut [Id(0, 0); 5]), &mut token) != 0 {
            return None;
        }
        let token = u32::from_le_bytes(token);
        let bus = Bus::from_claims(&leases, PSRAM_OWNER, token).expect("SPI binding");
        if bus.restore() == 0 {
            Some((bus, token))
        } else {
            // Reset completion is uncertain. Keep the exclusive binding.
            None
        }
    })
}

#[cfg(all(feature = "psram-spi", not(littledors_rp2350)))]
pub fn release_psram(bus: Bus, token: u32) -> bool {
    critical_section::with(|cs| {
        bus.reset() == 0
            && LEASES
                .borrow_ref_mut(cs)
                .release_binding(PSRAM_OWNER, token)
                == 0
    })
}

pub fn logical(operation: u32) -> bool {
    (io::ACQUIRE..=io::SPI_STREAM).contains(&operation)
}

/// The caller authenticates the module and whether it is in INIT.
pub unsafe fn dispatch_logical(
    image: littledors_runtime::Loaded,
    owner: u32,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (input_len, output_len) = (input_len as usize, output_len as usize);
    let payload_limit = match operation {
        io::SPI_WRITE if cfg!(feature = "picocalc") => 96,
        // D/C token and flags precede the stream payload.
        io::SPI_STREAM if cfg!(feature = "picocalc") => 5 + io::STREAM_BYTES,
        _ => io::DMA_BYTES,
    };
    if !(2..=6 + payload_limit).contains(&input_len)
        || output_len > io::DMA_BYTES
        || !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    let input = unsafe { core::slice::from_raw_parts(input, input_len) };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    dispatch_buffers(owner, operation, input, output)
}

#[cfg(feature = "console-integration")]
pub fn console_uart_configured() -> bool {
    critical_section::with(|cs| {
        matches!(
            MAP.borrow_ref(cs)
                .as_ref()
                .and_then(|map| map.get(b"CONSOLE")),
            Some(Device::Uart1 { .. })
        )
    })
}

#[cfg(feature = "console-integration")]
pub fn acquire_console_uart(owner: u32) -> Result<u32, i32> {
    if !console_uart_configured() {
        return Err(NO_RESOURCE);
    }
    let mut request = *b"\x01\x00CONSOLE";
    request[..2].copy_from_slice(&io::VERSION);
    let mut response = [0; 4];
    match dispatch_buffers(owner, io::ACQUIRE, &request, &mut response) {
        0 => Ok(u32::from_le_bytes(response)),
        error => Err(error),
    }
}

#[cfg(feature = "console-integration")]
pub fn poll_console_uart(
    owner: u32,
    token: u32,
    tx: Option<u8>,
    deadline: u64,
    out: &mut [u8],
) -> i32 {
    critical_section::with(|cs| {
        uart_io::Port::from_claims(&LEASES.borrow_ref(cs), owner, token)
            .map_or(INVALID, |port| port.poll(tx, deadline, out))
    })
}

#[cfg(feature = "console-integration")]
pub fn stop_console_uart(owner: u32, token: u32) -> bool {
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        let Some(port) = uart_io::Port::from_claims(&leases, owner, token) else {
            return false;
        };
        if !port.stop_console() {
            return false;
        }
        leases.release_binding(owner, token) == 0
    })
}

fn dispatch_buffers(owner: u32, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
    if input[..2] != io::VERSION {
        return UNSUPPORTED;
    }
    // The stream waits for DMA outside any critical section; every other
    // operation of the same owner first waits for its in-flight tail.
    #[cfg(feature = "picocalc")]
    if operation == io::SPI_STREAM {
        return if output.is_empty() {
            spi_stream::dispatch(owner, &input[2..])
        } else {
            INVALID
        };
    } else if operation != io::MONOTONIC {
        let fenced = spi_stream::fence(owner);
        if fenced != 0 {
            return fenced;
        }
    }
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        match (operation, &input[2..], output) {
            #[cfg(any(feature = "picocalc", feature = "kagura-display", feature = "experimental-monotonic"))]
            (io::MONOTONIC, [], out) if out.len() == 8 => {
                out.copy_from_slice(&embassy_time::Instant::now().as_micros().to_le_bytes());
                0
            }
            #[cfg(feature = "picocalc")]
            (io::SPI_WRITE, [a, b, c, d, data @ ..], []) if (1..=96).contains(&data.len()) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(bus) = Bus::from_claims(&leases, owner, token) else {
                    return INVALID;
                };
                if async_bus::pending(cs, (owner, token)) {
                    return littledors_sdk::BUSY;
                }
                let status = bus.write(data);
                if status != 0 {
                    bus.shutdown();
                    let _ = leases.release_binding(owner, token);
                }
                status
            }
            (io::ACQUIRE, name, out) if valid_name(name) && out.len() == 4 => {
                #[cfg(all(feature = "psram-spi", not(littledors_rp2350)))]
                if name.eq_ignore_ascii_case(b"PSRAM") {
                    return NO_RESOURCE;
                }
                let Some(device) = MAP.borrow_ref(cs).as_ref().and_then(|map| map.get(name)) else {
                    return NO_RESOURCE;
                };
                if matches!(device, Device::XlinkUart | Device::HidPioUsb { .. }) {
                    return NO_RESOURCE;
                }
                if matches!(device, Device::Dma(channel) if dma_io::quarantined(cs, channel)) {
                    return littledors_sdk::BUSY;
                }
                let mut candidate = [0; 4];
                let result = leases.acquire_binding(
                    owner,
                    device.claims(&mut [Id(0, 0); 5]),
                    &mut candidate,
                );
                if result == 0 {
                    let token = u32::from_le_bytes(candidate);
                    match device {
                        Device::Gpio(pin) | Device::Edge(pin) => prepare_gpio(usize::from(pin)),
                        Device::Timer(_)
                        | Device::Dma(_)
                        | Device::XlinkUart
                        | Device::HidPioUsb { .. }
                        | Device::I2c { .. } => {}
                        Device::Uart1 { tx, rx } => {
                            let status = uart_io::prepare(tx, rx);
                            if status != 0 {
                                leases.release_binding(owner, token);
                                return status;
                            }
                        }
                        Device::Pwm(pin) => analog_io::prepare_pwm(pin),
                        Device::Adc(pin) => analog_io::prepare_adc(pin),
                        Device::Spi { .. } => {
                            let status = Bus::from_claims(&leases, owner, token)
                                .expect("validated SPI bundle")
                                .restore();
                            if status != 0 {
                                leases.release_binding(owner, token);
                                return status;
                            }
                        }
                    }
                    out.copy_from_slice(&candidate);
                }
                result
            }
            (io::RELEASE, [a, b, c, d], []) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                #[cfg(feature = "picocalc")]
                if !spi_stream::retire(cs, &mut leases, Some(owner), Some(token)) {
                    return littledors_sdk::BUSY;
                }
                if let Some(pin) = leases.binding_gpio(owner, token) {
                    reset_gpio(usize::from(pin));
                }
                if let Some(bus) = Bus::from_claims(&leases, owner, token) {
                    if async_bus::pending(cs, (owner, token)) {
                        let _ = bus.reset();
                    } else {
                        bus.shutdown();
                    }
                }
                analog_io::release(&leases, owner, token);
                edge_io::release(cs, &leases, owner, token);
                if let Some(port) = uart_io::Port::from_claims(&leases, owner, token) {
                    port.shutdown();
                }
                if let Some(bus) = i2c_io::Bus::from_claims(&leases, owner, token) {
                    bus.shutdown();
                }
                if !dma_io::retire(cs, Some(owner), Some(token)) {
                    return littledors_sdk::BUSY;
                }
                async_bus::discard(cs, Some(owner), Some(token));
                TIMERS.borrow_ref_mut(cs).release(owner, token);
                leases.release_binding(owner, token)
            }
            (io::GPIO_READ, [a, b, c, d], [value]) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(pin) = leases.binding_gpio(owner, token) else {
                    return INVALID;
                };
                *value = u8::from(SIO.gpio_in(0).read() & (1 << pin) != 0);
                0
            }
            (io::GPIO_WRITE, [a, b, c, d, value @ (0 | 1)], []) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(pin) = leases.binding_gpio(owner, token) else {
                    return INVALID;
                };
                let outputs = SIO.gpio_out(0);
                let register = if *value == 0 {
                    outputs.value_clr()
                } else {
                    outputs.value_set()
                };
                register.write_value(1 << pin);
                SIO.gpio_oe(0).value_set().write_value(1 << pin);
                0
            }
            (io::SPI_SELECT, [a, b, c, d, select @ (0 | 1)], []) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                if async_bus::pending(cs, (owner, token)) {
                    return littledors_sdk::BUSY;
                }
                let Some(bus) = Bus::from_claims(&leases, owner, token) else {
                    return INVALID;
                };
                bus.select_logical(*select == 1)
            }
            (io::SPI_EXCHANGE, [a, b, c, d, send], [receive]) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                if async_bus::pending(cs, (owner, token)) {
                    return littledors_sdk::BUSY;
                }
                let Some(bus) = Bus::from_claims(&leases, owner, token) else {
                    return INVALID;
                };
                let result = bus.exchange(*send, receive);
                #[cfg(feature = "picocalc")]
                if result == 0 {
                    let mut rx = LAST_SPI_RX.borrow_ref_mut(cs);
                    rx.copy_within(1.., 0);
                    rx[7] = *receive;
                }
                if result != 0 {
                    bus.shutdown();
                    leases.release_binding(owner, token);
                }
                result
            }
            (io::SPI_FREQUENCY, [a, b, c, d, h0, h1, h2, h3], out)
                if matches!(out.len(), 0 | 4) =>
            {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                if async_bus::pending(cs, (owner, token)) {
                    return littledors_sdk::BUSY;
                }
                let Some(bus) = Bus::from_claims(&leases, owner, token) else {
                    return INVALID;
                };
                let result = bus.frequency(u32::from_le_bytes([*h0, *h1, *h2, *h3]));
                // M4.5: an optional four-byte output reports the achieved SCK.
                if result == 0 && out.len() == 4 {
                    out.copy_from_slice(&bus.actual_hz().to_le_bytes());
                }
                result
            }
            (io::TIMER_SUBMIT | io::TIMER_POLL | io::TIMER_CANCEL, request, out)
                if request.len() == 8 =>
            {
                let token = u32::from_le_bytes(request[..4].try_into().unwrap());
                let value = u32::from_le_bytes(request[4..].try_into().unwrap());
                let Some(Id(TIMER, index)) = leases.binding_claims(owner, token).next() else {
                    return INVALID;
                };
                TIMERS.borrow_ref_mut(cs).dispatch(
                    usize::from(index),
                    (owner, token),
                    operation,
                    value,
                    embassy_time::Instant::now().as_micros(),
                    out,
                )
            }
            (io::PWM_SET, [a, b, c, d, p0, p1, h0, h1], []) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(pin) = analog_io::pin(&leases, owner, token, PWM) else {
                    return INVALID;
                };
                analog_io::set_pwm(
                    pin,
                    u16::from_le_bytes([*p0, *p1]),
                    u16::from_le_bytes([*h0, *h1]),
                )
            }
            (io::ADC_READ, [a, b, c, d], [low, high]) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(pin) = analog_io::pin(&leases, owner, token, ADC) else {
                    return INVALID;
                };
                match analog_io::read_adc(pin) {
                    Ok(value) => {
                        [*low, *high] = value.to_le_bytes();
                        0
                    }
                    Err(error) => error,
                }
            }
            (io::DMA_SUBMIT | io::DMA_POLL | io::DMA_CANCEL, [a, b, c, d, data @ ..], out) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(Id(DMA, channel)) = leases.binding_claims(owner, token).next() else {
                    return INVALID;
                };
                dma_io::dispatch(cs, owner, token, channel, operation, data, out)
            }
            (
                io::IRQ_REGISTER | io::IRQ_POLL | io::IRQ_UNREGISTER,
                [a, b, c, d, data @ ..],
                out,
            ) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(pin) = analog_io::pin(&leases, owner, token, IRQ) else {
                    return INVALID;
                };
                edge_io::dispatch(cs, (owner, token), pin, operation, data, out)
            }
            (
                io::SPI_SUBMIT
                | io::I2C_SUBMIT
                | io::I2C_SLOW_SUBMIT
                | io::UART_SUBMIT
                | io::BUS_POLL
                | io::BUS_CANCEL,
                [a, b, c, d, data @ ..],
                out,
            ) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                async_bus::dispatch(cs, &leases, (owner, token), operation, data, out)
            }
            _ => INVALID,
        }
    })
}

fn prepare_gpio(pin: usize) {
    SIO.gpio_oe(0).value_clr().write_value(1 << pin);
    PADS_BANK0.gpio(pin).modify(|w| {
        w.set_ie(true);
        w.set_od(false);
        w.set_pde(false);
        w.set_pue(false);
    });
    IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(5));
    #[cfg(littledors_rp2350)]
    PADS_BANK0.gpio(pin).modify(|w| w.set_iso(false));
}

pub(crate) fn reset_gpio(pin: usize) {
    SIO.gpio_oe(0).value_clr().write_value(1 << pin);
    IO_BANK0.gpio(pin).ctrl().write(|w| w.set_funcsel(31));
    PADS_BANK0.gpio(pin).modify(|w| {
        #[cfg(littledors_rp2350)]
        w.set_iso(true);
        w.set_ie(false);
        w.set_pde(false);
        w.set_pue(false);
    });
}

pub fn dispatch(owner: u32, operation: u32, input: &[u8], output: &mut [u8]) -> i32 {
    critical_section::with(|cs| {
        LEASES
            .borrow_ref_mut(cs)
            .dispatch(CATALOG, owner, operation, input, output)
    })
}

pub fn hold_xlink(owner: u32) -> i32 {
    hold_service(owner, b"XLINK", Device::XlinkUart)
}

pub fn holds_xlink(owner: u32) -> bool {
    critical_section::with(|cs| {
        let leases = LEASES.borrow_ref(cs);
        service_binding(cs, b"XLINK", Device::XlinkUart)
            .claims(&mut [Id(0, 0); 5])
            .iter()
            .all(|&id| leases.holds(owner, id))
    })
}

pub fn hold_usb(owner: u32, class: u8) -> i32 {
    match class {
        1 => hold_service(owner, b"USBHID", Device::HidPioUsb { swapped: false }),
        2 | 3 => hold(owner, &[1, 0, USB, 0, SHARED]),
        _ => littledors_sdk::INVALID,
    }
}

#[cfg(feature = "pio-usb-host")]
pub fn retire_hid_claims(owner: u32) {
    critical_section::with(|cs| {
        let binding = service_binding(cs, b"USBHID", Device::HidPioUsb { swapped: false });
        let mut ids = [Id(0, 0); 5];
        LEASES
            .borrow_ref_mut(cs)
            .retire_pinned(owner, binding.claims(&mut ids));
    });
}

fn service_binding(
    cs: critical_section::CriticalSection<'_>,
    name: &[u8],
    legacy: Device,
) -> Device {
    MAP.borrow_ref(cs)
        .as_ref()
        .and_then(|map| map.get(name))
        .filter(|device| core::mem::discriminant(device) == core::mem::discriminant(&legacy))
        .unwrap_or(legacy)
}

fn hold_service(owner: u32, name: &[u8], legacy: Device) -> i32 {
    let binding = critical_section::with(|cs| service_binding(cs, name, legacy));
    let mut ids = [Id(0, 0); 5];
    let claims = binding.claims(&mut ids);
    let mut request = [0; 17];
    request[..2].copy_from_slice(&VERSION);
    for (id, bytes) in claims.iter().zip(request[2..].as_chunks_mut::<3>().0) {
        *bytes = [id.0, id.1, EXCLUSIVE];
    }
    hold(owner, &request[..2 + 3 * claims.len()])
}

fn hold(owner: u32, request: &[u8]) -> i32 {
    let claims = request[2..].as_chunks::<3>().0;
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        let mut pending = [0; 17];
        pending[..2].copy_from_slice(&VERSION);
        let mut end = 2;
        // Every current bridge resource has exactly one supported mode.
        for claim in claims {
            if !leases.holds(owner, Id(claim[0], claim[1])) {
                pending[end..end + 3].copy_from_slice(claim);
                end += 3;
            }
        }
        if end != 2 {
            let mut tokens = [0; 20];
            let result = leases.dispatch(
                CATALOG,
                owner,
                ACQUIRE,
                &pending[..end],
                &mut tokens[..(end - 2) / 3 * 4],
            );
            if result != 0 {
                return result;
            }
        }
        for claim in claims {
            leases.pin(owner, Id(claim[0], claim[1]));
        }
        0
    })
}

pub fn retire(owner: u32) -> bool {
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        // The LCD stream stops before its pins and controller are reset.
        #[cfg(feature = "picocalc")]
        let stream_quiet = spi_stream::retire(cs, &mut leases, Some(owner), None);
        #[cfg(not(feature = "picocalc"))]
        let stream_quiet = true;
        for pin in leases.owner_gpios(owner) {
            reset_gpio(usize::from(pin));
        }
        stop_bindings(cs, &leases, Some(owner));
        let dma_quiet = dma_io::retire(cs, Some(owner), None);
        TIMERS.borrow_ref_mut(cs).retire(owner);
        leases.retire(owner) && dma_quiet && stream_quiet
    })
}

pub fn disable() -> bool {
    #[cfg(littledors_extended)]
    crate::extended_memory::disable();
    #[cfg(feature = "picocalc")]
    let audio_quiet = crate::audio_pwm::emergency_stop();
    #[cfg(not(feature = "picocalc"))]
    let audio_quiet = true;
    #[cfg(feature = "picocalc")]
    let display_quiet = spi_stream::emergency_stop();
    #[cfg(not(feature = "picocalc"))]
    let display_quiet = true;
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        for pin in leases.active_binding_gpios() {
            reset_gpio(usize::from(pin));
        }
        stop_bindings(cs, &leases, None);
        let dma_quiet = dma_io::retire(cs, None, None);
        TIMERS.borrow_ref_mut(cs).clear();
        leases.disable();
        dma_quiet && audio_quiet && display_quiet
    })
}

pub fn retire_logical(owner: u32) -> bool {
    critical_section::with(|cs| {
        let mut leases = LEASES.borrow_ref_mut(cs);
        #[cfg(feature = "picocalc")]
        let stream_quiet = spi_stream::retire(cs, &mut leases, Some(owner), None);
        #[cfg(not(feature = "picocalc"))]
        let stream_quiet = true;
        for pin in leases.owner_gpios(owner) {
            reset_gpio(usize::from(pin));
        }
        stop_bindings(cs, &leases, Some(owner));
        let dma_quiet = dma_io::retire(cs, Some(owner), None);
        TIMERS.borrow_ref_mut(cs).retire(owner);
        leases.retire_bindings(owner) && dma_quiet && stream_quiet
    })
}

fn stop_bindings(
    cs: critical_section::CriticalSection<'_>,
    leases: &Leases<LEASE_SLOTS>,
    retiring: Option<u32>,
) {
    for (owner, token) in leases.bindings(IRQ) {
        if retiring.is_none_or(|candidate| candidate == owner) {
            edge_io::release(cs, leases, owner, token);
        }
    }
    for kind in [PWM, ADC] {
        for (owner, token) in leases.bindings(kind) {
            if retiring.is_none_or(|candidate| candidate == owner) {
                analog_io::release(leases, owner, token);
            }
        }
    }
    for (owner, token) in leases.bindings(UART) {
        if retiring.is_none_or(|candidate| candidate == owner)
            && let Some(port) = uart_io::Port::from_claims(leases, owner, token)
        {
            port.shutdown();
        }
    }
    for (owner, token) in leases.bindings(I2C) {
        if retiring.is_none_or(|candidate| candidate == owner)
            && let Some(bus) = i2c_io::Bus::from_claims(leases, owner, token)
        {
            bus.shutdown();
        }
    }
    for (owner, token) in leases.bindings(SPI) {
        if retiring.is_none_or(|candidate| candidate == owner)
            && let Some(bus) = Bus::from_claims(leases, owner, token)
        {
            if async_bus::pending(cs, (owner, token)) {
                let _ = bus.reset();
            } else {
                bus.shutdown();
            }
        }
    }
    async_bus::discard(cs, retiring, None);
}

pub fn sd_binding(owner: u32, bus: u32, detect: u32) -> Option<(Bus, usize)> {
    critical_section::with(|cs| {
        let leases = LEASES.borrow_ref(cs);
        if async_bus::pending(cs, (owner, bus)) {
            return None;
        }
        Some((
            Bus::from_claims(&leases, owner, bus)?,
            usize::from(leases.binding_gpio(owner, detect)?),
        ))
    })
}

#[cfg(feature = "pio-usb-host")]
pub fn holds(owner: u32, id: Id) -> bool {
    critical_section::with(|cs| LEASES.borrow_ref(cs).holds(owner, id))
}

// Phase 8 M4.6: the PicoCalc PSRAM backend owns its catalog (as the quad
// controller does) and holds one composite generation for the whole boot.
#[cfg(feature = "psram-pio")]
pub(crate) fn prepare_psram_gpio(pin: usize) {
    prepare_gpio(pin);
}

#[cfg(feature = "psram-pio")]
pub fn acquire_psram(
    catalog: &[Capability],
    ids: &[Id],
    driver: &mut impl littledors_runtime::resources::CompositeDriver,
) -> Result<u32, i32> {
    critical_section::with(|cs| {
        LEASES
            .borrow_ref_mut(cs)
            .acquire_composite(catalog, PSRAM_OWNER, ids, driver)
    })
}

/// Zero only when every PSRAM member was proven quiet and returned.
#[cfg(feature = "psram-pio")]
pub fn stop_psram(
    token: u32,
    driver: &mut impl littledors_runtime::resources::CompositeDriver,
) -> i32 {
    critical_section::with(|cs| {
        LEASES
            .borrow_ref_mut(cs)
            .stop_composite(PSRAM_OWNER, token, driver)
    })
}
