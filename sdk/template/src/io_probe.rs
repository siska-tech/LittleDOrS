use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use littledors_sdk::{Api, BUSY, INIT, INVALID, IO, LOG, STEP, io};

static TOKEN: AtomicU32 = AtomicU32::new(0);
static TIMER_TOKEN: AtomicU32 = AtomicU32::new(0);
static SPI_TOKEN: AtomicU32 = AtomicU32::new(0);
static UART_TOKEN: AtomicU32 = AtomicU32::new(0);
static PWM_TOKEN: AtomicU32 = AtomicU32::new(0);
static ADC_TOKEN: AtomicU32 = AtomicU32::new(0);
static I2C_TOKEN: AtomicU32 = AtomicU32::new(0);
static DMA_TOKEN: AtomicU32 = AtomicU32::new(0);
static EDGE_TICKET: AtomicU32 = AtomicU32::new(0);
static IRQ_TOKEN: AtomicU32 = AtomicU32::new(0);

pub fn entry(api: &Api, context: u32, operation: u32, argument: u32) -> i32 {
    let dispatch = |op, input: &[u8], output: &mut [u8]| unsafe {
        (api.dispatch)(
            context,
            op,
            input.as_ptr(),
            input.len() as u32,
            output.as_mut_ptr(),
            output.len() as u32,
        )
    };
    match operation {
        INIT => {
            let mut token = [0; 4];
            if dispatch(io::ACQUIRE, b"\x01\x00SIGNAL", &mut token) != 0
                || dispatch(io::ACQUIRE, b"\x01\x00signal", &mut [0; 4]) != BUSY
            {
                return INVALID;
            }
            TOKEN.store(u32::from_le_bytes(token), Relaxed);
            if dispatch(io::ACQUIRE, b"\x01\x00BUS", &mut token) != 0
                || dispatch(io::ACQUIRE, b"\x01\x00BUS", &mut [0; 4]) != BUSY
            {
                return INVALID;
            }
            SPI_TOKEN.store(u32::from_le_bytes(token), Relaxed);
            if dispatch(io::ACQUIRE, b"\x01\x00DEADLINE", &mut token) != 0 {
                return INVALID;
            }
            TIMER_TOKEN.store(u32::from_le_bytes(token), Relaxed);
            for (name, slot) in [
                (b"\x01\x00ANALOG".as_slice(), &ADC_TOKEN),
                (b"\x01\x00TWOWIRE", &I2C_TOKEN),
                (b"\x01\x00COPY", &DMA_TOKEN),
                (b"\x01\x00EDGE", &IRQ_TOKEN),
            ] {
                let status = dispatch(io::ACQUIRE, name, &mut token);
                if status != 0 {
                    return status;
                }
                slot.store(u32::from_le_bytes(token), Relaxed);
            }
            if dispatch(io::ACQUIRE, b"\x01\x00OUT", &mut token) == 0 {
                PWM_TOKEN.store(u32::from_le_bytes(token), Relaxed);
            } else if dispatch(io::ACQUIRE, b"\x01\x00SERIAL", &mut token) == 0 {
                UART_TOKEN.store(u32::from_le_bytes(token), Relaxed);
            } else {
                return INVALID;
            }
        }
        STEP if argument == 2 => return spi_reset_retry(&dispatch),
        STEP => {
            let status = peripherals(&dispatch);
            if status != 0 {
                let message = [
                    b'I',
                    b'O',
                    b' ',
                    b'0' + ((-status) / 10) as u8,
                    b'0' + ((-status) % 10) as u8,
                ];
                let _ = dispatch(LOG, &message, &mut []);
                return status;
            }
            let mut gpio_spi = [1, 0, 0, 0, 0, 0, 1];
            gpio_spi[2..6].copy_from_slice(&TOKEN.load(Relaxed).to_le_bytes());
            let mut input = [0];
            if dispatch(io::GPIO_READ, &gpio_spi[..6], &mut input) != 0
                || u32::from(input[0]) != argument
                || dispatch(io::GPIO_WRITE, &gpio_spi, &mut []) != 0
            {
                return INVALID;
            }
            gpio_spi[2..6].copy_from_slice(&SPI_TOKEN.load(Relaxed).to_le_bytes());
            if dispatch(io::SPI_SELECT, &gpio_spi, &mut []) != 0 {
                return INVALID;
            }
            gpio_spi[6] = 0xa5;
            if dispatch(io::SPI_EXCHANGE, &gpio_spi, &mut input) != 0 || input[0] != 0x5a {
                return INVALID;
            }
            let mut timer = [0; 10];
            timer[..2].copy_from_slice(&io::VERSION);
            timer[2..6].copy_from_slice(&TIMER_TOKEN.load(Relaxed).to_le_bytes());
            timer[6..].copy_from_slice(&1_000_000u32.to_le_bytes());
            let mut ticket = [0; 4];
            if dispatch(io::TIMER_SUBMIT, &timer, &mut ticket) != 0 {
                return INVALID;
            }
            timer[6..].copy_from_slice(&ticket);
            if dispatch(io::TIMER_POLL, &timer, &mut []) != BUSY
                || dispatch(io::TIMER_CANCEL, &timer, &mut []) != 0
                || dispatch(io::TIMER_POLL, &timer, &mut []) != INVALID
            {
                return INVALID;
            }
            timer[6..].fill(0);
            if dispatch(io::TIMER_SUBMIT, &timer, &mut ticket) != 0 {
                return INVALID;
            }
            timer[6..].copy_from_slice(&ticket);
            if dispatch(io::TIMER_POLL, &timer, &mut []) != 0
                || dispatch(io::TIMER_POLL, &timer, &mut []) != INVALID
            {
                return INVALID;
            }
            let mut irq = request::<10>(&IRQ_TOKEN);
            irq[6..].copy_from_slice(&EDGE_TICKET.load(Relaxed).to_le_bytes());
            if dispatch(io::IRQ_POLL, &irq, &mut input) != 0
                || input[0] != 2
                || dispatch(io::IRQ_POLL, &irq, &mut input) != INVALID
            {
                return INVALID;
            }
            if spi_async(&dispatch) != 0 {
                return INVALID;
            }
            // Leave GPIO and SPI acquired and CS asserted. The Core must shut
            // them down at exit before the next invocation.
            return dispatch(LOG, b"Logical peripherals and tickets verified", &mut []);
        }
        _ => {}
    }
    0
}

fn wait(
    dispatch: &impl Fn(u32, &[u8], &mut [u8]) -> i32,
    op: u32,
    request: &[u8],
    out: &mut [u8],
) -> i32 {
    for _ in 0..128 {
        let status = dispatch(op, request, out);
        if status != BUSY {
            return status;
        }
    }
    BUSY
}

fn request<const N: usize>(owner: &AtomicU32) -> [u8; N] {
    let mut bytes = [0; N];
    bytes[..2].copy_from_slice(&io::VERSION);
    bytes[2..6].copy_from_slice(&owner.load(Relaxed).to_le_bytes());
    bytes
}

fn peripherals(dispatch: &impl Fn(u32, &[u8], &mut [u8]) -> i32) -> i32 {
    if UART_TOKEN.load(Relaxed) == 0 {
        let mut pwm = request::<10>(&PWM_TOKEN);
        pwm[6..].copy_from_slice(&[100, 0, 25, 0]);
        if dispatch(io::PWM_SET, &pwm, &mut []) != 0 {
            return -21;
        }
    } else if uart(dispatch) != 0 {
        return -32;
    }
    let mut sample = [0; 2];
    if dispatch(io::ADC_READ, &request::<6>(&ADC_TOKEN), &mut sample) != 0
        || u16::from_le_bytes(sample) != 0x321
    {
        return -22;
    }

    let mut i2c = request::<10>(&I2C_TOKEN);
    i2c[6..9].copy_from_slice(&[0x48, 1, 0x23]);
    let mut ticket = [0; 4];
    if dispatch(io::I2C_SUBMIT, &i2c[..9], &mut ticket) != 0 {
        return -23;
    }
    i2c[6..].copy_from_slice(&ticket);
    let mut value = [0];
    if wait(dispatch, io::BUS_POLL, &i2c, &mut value) != 0 || value != [0x7a] {
        return -24;
    }

    let mut dma = request::<10>(&DMA_TOKEN);
    dma[6..].copy_from_slice(b"abcd");
    let mut copied = [0; 4];
    if dispatch(io::DMA_SUBMIT, &dma, &mut ticket) != 0
        || dispatch(io::DMA_SUBMIT, &dma, &mut copied) != BUSY
    {
        return -25;
    }
    dma[6..].copy_from_slice(&ticket);
    if wait(dispatch, io::DMA_POLL, &dma, &mut copied) != 0
        || &copied != b"abcd"
        || dispatch(io::DMA_POLL, &dma, &mut copied) != INVALID
    {
        return -26;
    }

    dma[6..].copy_from_slice(b"efgh");
    if dispatch(io::DMA_SUBMIT, &dma, &mut ticket) != 0 {
        return -29;
    }
    dma[6..].copy_from_slice(&ticket);
    if dispatch(io::DMA_CANCEL, &dma, &mut []) != BUSY
        || dispatch(io::DMA_POLL, &dma, &mut copied) != INVALID
        || dispatch(io::DMA_SUBMIT, &dma, &mut copied) != BUSY
        || wait(dispatch, io::DMA_CANCEL, &dma, &mut []) != 0
    {
        return -30;
    }
    let cancelled = dma;
    dma[6..].copy_from_slice(b"ijkl");
    if dispatch(io::DMA_SUBMIT, &dma, &mut ticket) != 0
        || dispatch(io::DMA_POLL, &cancelled, &mut copied) != INVALID
    {
        return -32;
    }
    dma[6..].copy_from_slice(&ticket);
    if wait(dispatch, io::DMA_POLL, &dma, &mut copied) != 0 || &copied != b"ijkl" {
        return -33;
    }

    let mut irq = request::<10>(&IRQ_TOKEN);
    if dispatch(io::IRQ_REGISTER, &irq[..6], &mut ticket) != 0 {
        return -27;
    }
    irq[6..].copy_from_slice(&ticket);
    if dispatch(io::IRQ_POLL, &irq, &mut value) != BUSY
        || dispatch(io::IRQ_UNREGISTER, &irq, &mut []) != 0
        || dispatch(io::IRQ_POLL, &irq, &mut value) != INVALID
    {
        return -28;
    }
    let old = irq;
    if dispatch(io::IRQ_REGISTER, &irq[..6], &mut ticket) != 0
        || dispatch(io::IRQ_POLL, &old, &mut value) != INVALID
    {
        return -31;
    }
    irq[6..].copy_from_slice(&ticket);
    if dispatch(io::IRQ_POLL, &irq, &mut value) != BUSY {
        return -34;
    }
    EDGE_TICKET.store(u32::from_le_bytes(ticket), Relaxed);
    0
}

fn spi_async(dispatch: &impl Fn(u32, &[u8], &mut [u8]) -> i32) -> i32 {
    let mut spi = request::<10>(&SPI_TOKEN);
    spi[6] = 0xa5;
    let mut ticket = [0; 4];
    if dispatch(io::SPI_SUBMIT, &spi[..7], &mut ticket) != 0 {
        return INVALID;
    }
    spi[6..].copy_from_slice(&ticket);
    let mut byte = [0];
    let mut duplicate = request::<7>(&SPI_TOKEN);
    duplicate[6] = 0x3c;
    if dispatch(io::BUS_POLL, &spi, &mut []) != INVALID
        || dispatch(io::BUS_CANCEL, &spi, &mut byte) != INVALID
        || dispatch(io::SPI_SUBMIT, &duplicate, &mut ticket) != BUSY
        || wait(dispatch, io::BUS_POLL, &spi, &mut byte) != 0
        || byte != [0x5a]
        || dispatch(io::BUS_CANCEL, &spi, &mut []) != INVALID
    {
        return INVALID;
    }
    spi[6] = 0xa5;
    if dispatch(io::SPI_SUBMIT, &spi[..7], &mut ticket) != 0 {
        return INVALID;
    }
    // The next invocation must be able to acquire the controller again.
    0
}

fn spi_reset_retry(dispatch: &impl Fn(u32, &[u8], &mut [u8]) -> i32) -> i32 {
    let mut spi = request::<10>(&SPI_TOKEN);
    spi[6] = 1;
    if dispatch(io::SPI_SELECT, &spi[..7], &mut []) != 0 {
        return INVALID;
    }
    spi[6] = 0xa6;
    let mut ticket = [0; 4];
    if dispatch(io::SPI_SUBMIT, &spi[..7], &mut ticket) != 0 {
        return INVALID;
    }
    spi[6..].copy_from_slice(&ticket);
    let mut byte = [0];
    if dispatch(io::BUS_CANCEL, &spi, &mut []) != IO
        || dispatch(io::BUS_POLL, &spi, &mut byte) != INVALID
    {
        return INVALID;
    }
    spi[6] = 0xa5;
    if dispatch(io::SPI_SUBMIT, &spi[..7], &mut ticket) != IO {
        return INVALID;
    }
    spi[6] = 1;
    if dispatch(io::SPI_SELECT, &spi[..7], &mut []) != 0 {
        return INVALID;
    }
    spi[6] = 0xa5;
    if dispatch(io::SPI_EXCHANGE, &spi[..7], &mut byte) != 0 || byte != [0x5a] {
        return INVALID;
    }
    dispatch(LOG, b"SPI reset retry verified", &mut [])
}

fn uart(dispatch: &impl Fn(u32, &[u8], &mut [u8]) -> i32) -> i32 {
    let mut uart = request::<10>(&UART_TOKEN);
    let mut ticket = [0; 4];
    uart[6] = 0xff;
    if dispatch(io::UART_SUBMIT, &uart[..7], &mut ticket) != 0 {
        return INVALID;
    }
    uart[6..].copy_from_slice(&ticket);
    if dispatch(io::BUS_CANCEL, &uart, &mut []) != 0
        || dispatch(io::BUS_POLL, &uart, &mut []) != INVALID
    {
        return INVALID;
    }
    uart[6] = 0xac;
    if dispatch(io::UART_SUBMIT, &uart[..7], &mut ticket) != 0 {
        return INVALID;
    }
    uart[6..].copy_from_slice(&ticket);
    if wait(dispatch, io::BUS_POLL, &uart, &mut []) != 0
        || dispatch(io::UART_SUBMIT, &uart[..6], &mut ticket) != 0
    {
        return INVALID;
    }
    uart[6..].copy_from_slice(&ticket);
    let mut byte = [0];
    if wait(dispatch, io::BUS_POLL, &uart, &mut byte) != 0 || byte != [0xca] {
        return INVALID;
    }
    0
}
