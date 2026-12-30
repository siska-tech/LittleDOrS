//! Target-only qualification of the production dispatch and owner retirement.

use embassy_time::Timer;
use littledors_runtime::io_map::{Board, Map};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, io};

use super::{MAP, dispatch_buffers, retire_logical};

type Ticket = [u8; 4];
type Check = Result<(), &'static [u8]>;

#[derive(Clone, Copy)]
struct Binding {
    owner: u32,
    token: Ticket,
}

impl Binding {
    fn acquire(owner: u32, name: &[u8], token: &mut Ticket) -> i32 {
        let mut request = [0; 17];
        request[..2].copy_from_slice(&io::VERSION);
        request[2..2 + name.len()].copy_from_slice(name);
        dispatch_buffers(owner, io::ACQUIRE, &request[..2 + name.len()], token)
    }

    fn new(owner: u32, name: &[u8]) -> Result<Self, &'static [u8]> {
        let mut token = [0; 4];
        check(
            Self::acquire(owner, name, &mut token) == 0,
            b"residual=acquire\r\n",
        )?;
        Ok(Self { owner, token })
    }

    fn call(self, op: u32, data: &[u8], out: &mut [u8]) -> i32 {
        let mut request = [0; 6 + io::DMA_BYTES];
        request[..2].copy_from_slice(&io::VERSION);
        request[2..6].copy_from_slice(&self.token);
        request[6..6 + data.len()].copy_from_slice(data);
        dispatch_buffers(self.owner, op, &request[..6 + data.len()], out)
    }

    fn submit(self, op: u32, data: &[u8]) -> Result<Ticket, &'static [u8]> {
        let mut ticket = [0; 4];
        check(
            self.call(op, data, &mut ticket) == 0,
            b"residual=submit\r\n",
        )?;
        Ok(ticket)
    }
}

fn check(condition: bool, error: &'static [u8]) -> Check {
    if condition { Ok(()) } else { Err(error) }
}

const A: u32 = 0x600001;
const B: u32 = 0x600002;
const C: u32 = 0x600003;

fn queue() -> Check {
    const ERROR: &[u8] = b"residual=queue\r\n";
    for _ in 0..2 {
        let spi0 = Binding::new(A, b"SPIA")?;
        let i2c0 = Binding::new(A, b"IICA")?;
        let spi1 = Binding::new(B, b"SPIB")?;
        let uart = Binding::new(B, b"SERIAL")?;
        let spare = Binding::new(C, b"IICB")?;
        let old_spi = spi0.submit(io::SPI_SUBMIT, &[0xa1])?;
        let live_spi = spi1.submit(io::SPI_SUBMIT, &[0xb1])?;
        let old_i2c = i2c0.submit(io::I2C_SUBMIT, &[0x48, 1])?;
        let live_uart = uart.submit(io::UART_SUBMIT, &[0xb2])?;
        let mut ticket = [0x55; 4];
        check(
            spare.call(io::I2C_SUBMIT, &[0x48, 1], &mut ticket) == NO_RESOURCE
                && ticket == [0x55; 4],
            ERROR,
        )?;
        retire_logical(A);
        let mut byte = [0];
        check(
            spi0.call(io::BUS_POLL, &old_spi, &mut byte) == INVALID
                && i2c0.call(io::BUS_CANCEL, &old_i2c, &mut []) == INVALID,
            ERROR,
        )?;
        let live_i2c = spare.submit(io::I2C_SUBMIT, &[0x48, 1])?;
        let next = Binding::new(C, b"SPIA")?;
        let next_spi = next.submit(io::SPI_SUBMIT, &[0xc1])?;
        check(
            next.call(io::BUS_POLL, &old_spi, &mut byte) == INVALID
                && next.call(io::BUS_CANCEL, &old_spi, &mut []) == INVALID
                && spi1.call(io::BUS_POLL, &live_spi, &mut byte) == 0
                && byte == [0x4e]
                && uart.call(io::BUS_POLL, &live_uart, &mut []) == 0
                && spare.call(io::BUS_POLL, &live_i2c, &mut byte) == 0
                && byte == [0x7a]
                && next.call(io::BUS_POLL, &next_spi, &mut byte) == 0
                && byte == [0x3e],
            ERROR,
        )?;
        retire_logical(B);
        retire_logical(C);
    }
    Ok(())
}

async fn serial_and_i2c() -> Check {
    const ERROR: &[u8] = b"residual=serial\r\n";
    let mut failed = [0x55; 4];
    check(
        Binding::acquire(A, b"SERIAL", &mut failed) == IO && failed == [0x55; 4],
        ERROR,
    )?;
    let uart = Binding::new(A, b"SERIAL")?;
    let sent = uart.submit(io::UART_SUBMIT, &[0x41])?;
    check(uart.call(io::BUS_POLL, &sent, &mut []) == 0, ERROR)?;
    let pending_rx = uart.submit(io::UART_SUBMIT, &[])?;
    let i2c = Binding::new(A, b"IICA")?;
    let active = i2c.submit(io::I2C_SUBMIT, &[0x48, 1])?;
    check(i2c.call(io::BUS_CANCEL, &active, &mut []) == 0, ERROR)?;
    let stuck = i2c.submit(io::I2C_SUBMIT, &[0x49, 1])?;
    check(i2c.call(io::BUS_CANCEL, &stuck, &mut []) == IO, ERROR)?;
    retire_logical(A);
    let next = Binding::new(B, b"SERIAL")?;
    let mut byte = [0];
    let rx = next.submit(io::UART_SUBMIT, &[])?;
    check(
        next.call(io::BUS_POLL, &pending_rx, &mut byte) == INVALID
            && next.call(io::BUS_POLL, &rx, &mut byte) == BUSY
            && next.call(io::BUS_CANCEL, &rx, &mut []) == 0,
        ERROR,
    )?;
    next.submit(io::UART_SUBMIT, &[0xff])?;
    retire_logical(B);
    let next = Binding::new(C, b"SERIAL")?;
    let tx = next.submit(io::UART_SUBMIT, &[0x42])?;
    check(next.call(io::BUS_POLL, &tx, &mut []) == 0, ERROR)?;
    let rx = next.submit(io::UART_SUBMIT, &[])?;
    check(
        next.call(io::BUS_POLL, &rx, &mut byte) == 0 && byte == [0x72],
        ERROR,
    )?;

    let mut unpublished = [0x55; 4];
    let alternate = Binding::new(C, b"IICB")?;
    check(
        alternate.call(io::I2C_SUBMIT, &[0x48, 1], &mut unpublished) == IO
            && unpublished == [0x55; 4],
        ERROR,
    )?;
    retire_logical(C);
    let same = Binding::new(B, b"IICA")?;
    let other = Binding::new(B, b"IICB")?;
    check(
        same.call(io::I2C_SUBMIT, &[0x48, 1], &mut unpublished) == IO && unpublished == [0x55; 4],
        ERROR,
    )?;
    Timer::after_millis(3).await;
    for binding in [same, other] {
        let ticket = binding.submit(io::I2C_SUBMIT, &[0x48, 1])?;
        check(
            binding.call(io::BUS_POLL, &stuck, &mut byte) == INVALID
                && binding.call(io::BUS_POLL, &ticket, &mut byte) == 0
                && byte == [0x7a],
            ERROR,
        )?;
    }
    retire_logical(B);
    Ok(())
}

async fn dma() -> Check {
    const ERROR: &[u8] = b"residual=dma\r\n";
    let before = Binding::new(A, b"COPY")?;
    let old = before.submit(io::DMA_SUBMIT, b"old!")?;
    retire_logical(A);
    let mut data = [0; 4];
    let other = Binding::new(B, b"OTHER")?;
    check(
        Binding::acquire(B, b"COPY", &mut data) == BUSY
            && other.call(io::DMA_SUBMIT, b"nope", &mut data) == BUSY
            && before.call(io::DMA_POLL, &old, &mut data) == INVALID
            && before.call(io::DMA_CANCEL, &old, &mut []) == INVALID,
        ERROR,
    )?;

    Timer::after_millis(5).await;
    let next = Binding::new(B, b"COPY")?;
    let fresh = next.submit(io::DMA_SUBMIT, b"new!")?;
    check(next.call(io::DMA_POLL, &old, &mut data) == INVALID, ERROR)?;
    Timer::after_millis(5).await;
    check(
        next.call(io::DMA_POLL, &fresh, &mut data) == 0
            && data == *b"new!"
            && next.call(io::DMA_POLL, &fresh, &mut data) == INVALID,
        ERROR,
    )?;
    let completed = next.submit(io::DMA_SUBMIT, b"done")?;
    Timer::after_millis(5).await;
    retire_logical(B);
    retire_logical(B);
    let next = Binding::new(C, b"COPY")?;
    check(
        next.call(io::DMA_POLL, &completed, &mut data) == INVALID,
        ERROR,
    )?;
    let fault = next.submit(io::DMA_SUBMIT, b"fail")?;
    Timer::after_millis(1).await;
    check(next.call(io::DMA_POLL, &fault, &mut data) == IO, ERROR)?;
    retire_logical(C);
    let next = Binding::new(B, b"COPY")?;
    let recovered = next.submit(io::DMA_SUBMIT, b"good")?;
    Timer::after_millis(5).await;
    check(
        next.call(io::DMA_POLL, &recovered, &mut data) == 0 && data == *b"good",
        ERROR,
    )?;
    let stalled = next.submit(io::DMA_SUBMIT, b"hold")?;
    retire_logical(B);
    Timer::after_millis(5).await;
    let other = Binding::new(C, b"OTHER")?;
    check(
        Binding::acquire(C, b"COPY", &mut data) == BUSY
            && other.call(io::DMA_SUBMIT, b"nope", &mut data) == BUSY
            && next.call(io::DMA_CANCEL, &stalled, &mut []) == INVALID,
        ERROR,
    )
}

async fn synchronous_boundaries() -> Check {
    const ERROR: &[u8] = b"residual=sync\r\n";
    let map =
        Map::parse(Board::Pico, &[], b"IO 1\nTIME TIMER 0\nVOLT ADC 26\n").map_err(|_| ERROR)?;
    critical_section::with(|cs| *MAP.borrow_ref_mut(cs) = Some(map));
    let timer = Binding::new(A, b"TIME")?;
    let expired = timer.submit(io::TIMER_SUBMIT, &0u32.to_le_bytes())?;
    let adc = Binding::new(A, b"VOLT")?;
    let mut sample = [0x55; 2];
    check(
        adc.call(io::ADC_READ, &[], &mut sample) == IO && sample == [0x55; 2],
        ERROR,
    )?;
    retire_logical(A);
    let timer = Binding::new(B, b"TIME")?;
    let fresh = timer.submit(io::TIMER_SUBMIT, &0u32.to_le_bytes())?;
    let adc = Binding::new(B, b"VOLT")?;
    check(
        timer.call(io::TIMER_POLL, &expired, &mut []) == INVALID
            && timer.call(io::TIMER_POLL, &fresh, &mut []) == 0
            && timer.call(io::TIMER_POLL, &fresh, &mut []) == INVALID
            && adc.call(io::ADC_READ, &[], &mut sample) == 0
            && u16::from_le_bytes(sample) == 0x321,
        ERROR,
    )?;
    retire_logical(B);

    let map = Map::parse(
        Board::Pico,
        &[],
        b"IO 1\nE2 IRQ 2\nE3 IRQ 3\nE4 IRQ 4\nE5 IRQ 5\nE6 IRQ 6\nE7 IRQ 7\nE8 IRQ 8\nE9 IRQ 9\n",
    )
    .map_err(|_| ERROR)?;
    critical_section::with(|cs| *MAP.borrow_ref_mut(cs) = Some(map));
    let pins = [b"E2", b"E3", b"E4", b"E5", b"E6", b"E7", b"E8", b"E9"];
    let first = Binding::new(A, pins[0])?;
    let retired = first.submit(io::IRQ_REGISTER, &[])?;
    for name in &pins[1..] {
        Binding::new(A, *name)?.submit(io::IRQ_REGISTER, &[])?;
    }
    retire_logical(A);
    let next = Binding::new(B, pins[0])?;
    let ticket = next.submit(io::IRQ_REGISTER, &[])?;
    let mut byte = [0];
    check(
        next.call(io::IRQ_POLL, &retired, &mut byte) == INVALID
            && next.call(io::IRQ_POLL, &ticket, &mut byte) == BUSY,
        ERROR,
    )?;
    for name in &pins[1..] {
        Binding::new(B, *name)?.submit(io::IRQ_REGISTER, &[])?;
    }
    Timer::after_micros(200).await;
    check(
        next.call(io::IRQ_POLL, &ticket, &mut byte) == 0
            && byte == [2]
            && next.call(io::IRQ_POLL, &ticket, &mut byte) == INVALID,
        ERROR,
    )?;
    retire_logical(B);
    Ok(())
}

pub(crate) async fn run() -> &'static [u8] {
    let Ok(map) = Map::parse(Board::Pico, &[], b"IO 1\nSPIA SPI 0 18 19 16 17\nSPIB SPI 1 10 11 8 9\nIICA I2C 0 4 5\nIICB I2C 1 6 7\nSERIAL UART 1 20 21\nCOPY DMA 0\nOTHER DMA 1\n") else {
        return b"residual=map\r\n";
    };
    let previous = critical_section::with(|cs| MAP.borrow_ref_mut(cs).replace(map));
    let result = async {
        queue()?;
        serial_and_i2c().await?;
        dma().await?;
        synchronous_boundaries().await
    }
    .await;
    for owner in [A, B, C] {
        retire_logical(owner);
    }
    critical_section::with(|cs| *MAP.borrow_ref_mut(cs) = previous);
    result.err().unwrap_or(b"residual=ok\r\n")
}
