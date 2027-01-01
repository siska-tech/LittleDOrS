#![no_std]

pub const ABI_MAJOR: u8 = 1;
pub const ABI_MINOR: u8 = 0;
pub const INIT: u32 = 0;
pub const START: u32 = 1;
pub const STEP: u32 = 2;
pub const EVENT: u32 = 3;
pub const STOP: u32 = 4;
pub const DEINIT: u32 = 5;
pub const IPC: u32 = 6;

pub const LOG: u32 = 1;
pub const CALL: u32 = 2;
pub const COMMAND: u32 = 3;

pub const INVALID: i32 = -1;
pub const UNSUPPORTED: i32 = -2;
pub const BUSY: i32 = -3;
pub const NO_RESOURCE: i32 = -4;
pub const DEPENDENCY: i32 = -5;
pub const IO: i32 = -6;
pub const NOT_FOUND: i32 = -7;
/// STEP requests another synchronous scheduling turn for a foreground XAP.
pub const CONTINUE: i32 = 0x100;

/// Opt-in control contract for a foreground supervisor with a live caller.
pub mod foreground {
    /// STEP/EVENT has suspended; retain the image, PSP, and owner resources.
    pub const SUSPENDED: i32 = 0x102;
    pub const CANCELLED: i32 = 0x103;

    /// RUNWAIT has serviced the OS and the app may poll its existing tickets
    /// or structured input. Other EVENT values in RUNWAIT are console bytes.
    pub const POLL_EVENT: u32 = 0x100;
}

pub type Dispatch = unsafe extern "C" fn(u32, u32, *const u8, u32, *mut u8, u32) -> i32;
pub type Entry = unsafe extern "C" fn(*const Api, u32, u32, u32) -> i32;

#[repr(C)]
pub struct Api {
    pub table_bytes: u16,
    pub major: u8,
    pub minor: u8,
    pub dispatch: Dispatch,
}

impl Api {
    pub fn compatible(&self, required_minor: u8) -> bool {
        self.major == ABI_MAJOR
            && self.minor >= required_minor
            && usize::from(self.table_bytes) >= core::mem::size_of::<Self>()
    }
}

pub mod audio;
pub mod device;
pub mod display;
pub mod extended_memory;
pub mod graphics;
pub mod launch;
pub mod memory_inventory;
pub mod package;
pub mod psram;
pub mod terminal;
pub mod usbfile;
pub mod vfs;

/// Console and foreground process protocol 1.0. Requests are bounded byte
/// buffers. RUN starts with a little-endian u32 argument followed by a path.
pub mod console {
    pub const DISCOVER: u32 = 0x0008_0000;
    pub const READ_LINE: u32 = DISCOVER + 1;
    pub const WRITE: u32 = DISCOVER + 2;
    pub const VERSION_INFO: u32 = DISCOVER + 3;
    pub const MEMORY_INFO: u32 = DISCOVER + 4;
    pub const SERVICE_INFO: u32 = DISCOVER + 5;
    pub const RUN: u32 = DISCOVER + 6;
    pub const VERSION: [u8; 2] = [1, 0];
    pub const NATIVE_INIT: i32 = 0x101;
}

/// Opt in from XSV INIT to one STEP per Core housekeeping tick.
pub mod service {
    pub const SUBSCRIBE_STEP: u32 = 0x0009_0000;
    pub const VERSION: [u8; 2] = [1, 0];
}
/// Hardware resource dispatch, protocol 1.0. Independent of the entry ABI.
pub mod resource {
    pub const DISCOVER: u32 = 0x0006_0000;
    pub const ACQUIRE: u32 = 0x0006_0001;
    pub const RELEASE: u32 = 0x0006_0002;
    pub const VALIDATE: u32 = 0x0006_0003;
    pub const VERSION: [u8; 2] = [1, 0];

    pub const GPIO: u8 = 1;
    pub const UART: u8 = 2;
    pub const SPI: u8 = 3;
    pub const I2C: u8 = 4;
    pub const PIO: u8 = 5;
    pub const DMA: u8 = 6;
    pub const IRQ: u8 = 7;
    pub const TIMER: u8 = 8;
    pub const USB: u8 = 9;
    pub const WATCHDOG: u8 = 10;
    pub const FLASH: u8 = 11;
    pub const PWM: u8 = 12;
    pub const ADC: u8 = 13;
    /// State machine index encoded as PIO bank * 4 + machine.
    pub const PIO_SM: u8 = 14;
    /// Exclusive instruction memory for the given PIO bank.
    pub const PIO_INSTRUCTIONS: u8 = 15;
    /// Board-defined logical bus that may depend on other resources.
    pub const LOGICAL_BUS: u8 = 16;

    pub const EXCLUSIVE: u8 = 1;
    pub const SHARED: u8 = 2;
}

/// Logical I/O protocol 1.0. Requests begin with VERSION.
pub mod io {
    pub const ACQUIRE: u32 = 0x000a_0000;
    pub const RELEASE: u32 = ACQUIRE + 1;
    pub const GPIO_READ: u32 = ACQUIRE + 2;
    pub const GPIO_WRITE: u32 = ACQUIRE + 3;
    pub const SPI_SELECT: u32 = ACQUIRE + 4;
    pub const SPI_EXCHANGE: u32 = ACQUIRE + 5;
    pub const SPI_FREQUENCY: u32 = ACQUIRE + 6;
    /// Lease token + delay in microseconds (u32 LE). Returns a u32 ticket.
    pub const TIMER_SUBMIT: u32 = ACQUIRE + 7;
    /// Lease token + ticket (u32 LE each). BUSY while pending. Success consumes completion.
    pub const TIMER_POLL: u32 = ACQUIRE + 8;
    /// Lease token + ticket (u32 LE each). Success consumes the request.
    pub const TIMER_CANCEL: u32 = ACQUIRE + 9;
    /// Lease token + period ticks (u16 LE) + high ticks (u16 LE).
    /// Uses clk_sys divided by 1. A period of zero disables the output.
    pub const PWM_SET: u32 = ACQUIRE + 10;
    /// Lease token. Returns one 12-bit conversion as u16 LE.
    pub const ADC_READ: u32 = ACQUIRE + 11;
    /// Lease token + 1..64 bytes. Returns a u32 ticket. DMA accesses Core staging only.
    pub const DMA_SUBMIT: u32 = ACQUIRE + 13;
    /// Lease token + ticket. Exact-length output. BUSY until the copy is complete.
    pub const DMA_POLL: u32 = ACQUIRE + 14;
    /// Lease token + ticket. Suppresses completion and returns BUSY until the copy drains.
    pub const DMA_CANCEL: u32 = ACQUIRE + 15;
    pub const DMA_BYTES: usize = 64;
    /// Lease token. Arms one GPIO edge notification and returns a ticket.
    pub const IRQ_REGISTER: u32 = ACQUIRE + 16;
    /// Lease token + ticket. Returns bit 0 falling, bit 1 rising, or BUSY.
    pub const IRQ_POLL: u32 = ACQUIRE + 17;
    /// Lease token + ticket. Disarms the notification and clears latched edges.
    pub const IRQ_UNREGISTER: u32 = ACQUIRE + 18;
    /// Lease token + one SPI TX byte (CS controlled separately).
    pub const SPI_SUBMIT: u32 = ACQUIRE + 19;
    /// Lease token + 7-bit address + read length + up to eight write bytes.
    pub const I2C_SUBMIT: u32 = ACQUIRE + 20;
    /// Lease token + ticket. Returns the declared response, or BUSY.
    pub const BUS_POLL: u32 = ACQUIRE + 21;
    /// Lease token + ticket. Cancels the outstanding bus transaction.
    pub const BUS_CANCEL: u32 = ACQUIRE + 22;
    /// Lease token for receive, or lease token + byte for transmit. Poll
    /// commits a TX byte to the hardware FIFO; it does not wait for the wire.
    pub const UART_SUBMIT: u32 = ACQUIRE + 23;
    /// Lease token followed by 1..96 SPI bytes. CS is controlled separately.
    pub const SPI_WRITE: u32 = ACQUIRE + 24;
    /// Same request as I2C_SUBMIT, using a 10 kHz Standard-mode clock.
    pub const I2C_SLOW_SUBMIT: u32 = ACQUIRE + 25;
    /// Version-only request. Returns monotonic microseconds as a u64 LE.
    pub const MONOTONIC: u32 = ACQUIRE + 26;
    /// M4.5, additive. SPI lease token + D/C GPIO lease token + flags byte +
    /// 1..=STREAM_BYTES payload bytes; no output. The Core converts the
    /// payload into its own staging (never module memory) and sends it with
    /// TX DMA. Without STREAM_FENCE the call returns while the last chunk is
    /// still on the wire, so the caller can prepare the next one. Every other
    /// operation on the same owner's bus or pins waits for that tail first.
    /// CS stays under SPI_SELECT; D/C is driven high for pixel data.
    pub const SPI_STREAM: u32 = ACQUIRE + 27;
    pub const STREAM_BYTES: usize = 640;
    /// Low two flag bits: payload format on the wire.
    pub const STREAM_FORMAT: u8 = 3;
    pub const STREAM_RAW: u8 = 0;
    /// Little-endian RGB565 in, three MSB-aligned RGB666 bytes out.
    pub const STREAM_RGB666: u8 = 1;
    /// Little-endian RGB565 in, big-endian RGB565 out (DBI 16-bit panels).
    pub const STREAM_RGB565: u8 = 2;
    /// RAW only: the first payload byte is a command sent with D/C low.
    pub const STREAM_COMMAND: u8 = 4;
    /// Return only after every byte has left the SPI controller.
    pub const STREAM_FENCE: u8 = 8;
    pub const VERSION: [u8; 2] = [1, 0];
}

/// Read-only SD block registration and FAT auxiliary-mount control.
pub mod sd {
    pub const REGISTER: u32 = 0x000b_0000;
    pub const POLL: u32 = REGISTER + 1;
    pub const VERSION: [u8; 2] = [1, 0];
}

pub mod ime;
pub mod input;

/// Dedicated real-time worker capability. Managed devices are unavailable in
/// the CPU-only profile. The lifecycle entry and the worker share ABI 1.0.
pub mod realtime {
    /// No buffers. Returns the current core number (0 or 1).
    pub const CORE: u32 = 0x000c_0000;
    /// No buffers. Returns the capability version as major << 8 | minor.
    pub const DISCOVER: u32 = CORE + 1;
    pub const VERSION: i32 = 0x0100;
    /// Core 1 only, no buffers. Returns PCM capability version.
    pub const PCM_DISCOVER: u32 = CORE + 2;
    /// Core 1 only, no buffers. Returns the next nonnegative frame sequence or BUSY.
    pub const PCM_ACQUIRE: u32 = CORE + 3;
    /// Core 1 only, 256 signed PCM bytes in the input buffer. Completes the acquired frame.
    pub const PCM_COMMIT: u32 = CORE + 4;
    pub const PCM_VERSION: i32 = 0x0100;
    pub const PCM_BYTES: usize = 256;

    /// Core 0 service claims the paired sink during INIT; no buffers.
    pub const PCM_SINK_CLAIM: u32 = CORE + 0x10;
    /// Core 0 queues two consecutive requests; no buffers.
    pub const PCM_SINK_QUEUE: u32 = PCM_SINK_CLAIM + 1;
    /// Core 0 reads one pair into 512 output bytes and receives its even sequence.
    /// BUSY returns a zeroed buffer when no complete pair is ready.
    pub const PCM_SINK_READ: u32 = PCM_SINK_CLAIM + 2;
    /// Core 0 releases the sink lease; no buffers.
    pub const PCM_SINK_RELEASE: u32 = PCM_SINK_CLAIM + 3;
    /// Active RT session generation as one little-endian u32, or zero when retired.
    pub const PCM_SINK_GENERATION: u32 = PCM_SINK_CLAIM + 4;
    /// Count of complete response pairs, as one output byte.
    pub const PCM_SINK_LEVEL: u32 = PCM_SINK_CLAIM + 5;
    pub const PCM_PAIR_BYTES: usize = PCM_BYTES * 2;
}

/// Board-managed quad serial 1.0, available only on boards with a binding.
pub mod quad {
    pub const ACQUIRE: u32 = 0x000d_0000;
    pub const EXCHANGE: u32 = ACQUIRE + 1;
    pub const RELEASE: u32 = ACQUIRE + 2;
    pub const CLOCK: u32 = ACQUIRE + 3;
    /// M4.5, additive. Lease + requested SCK in Hz (u32 LE) + flags byte.
    /// Returns the achieved SCK in Hz (u32 LE). Without this call the
    /// controller keeps the 5 MHz, 1 us chip-select compatibility timing.
    pub const CONFIGURE: u32 = ACQUIRE + 4;
    /// Lease + read length (u8, 0 = none) + dummy count (0 or 1) + records,
    /// each a length byte and that many TX bytes. Every record is one
    /// chip-select transaction in order; with a read length, the last record
    /// is the read header and its response is returned. One fault stops the
    /// batch and latches the controller fault as for EXCHANGE.
    pub const BATCH: u32 = ACQUIRE + 5;
    pub const BATCH_BYTES: usize = 320;
    /// CONFIGURE flags: reference chip-select timing (250/40/250 ns) instead
    /// of the 1 us compatibility delays.
    pub const FAST_SELECT: u8 = 1;
    /// CONFIGURE flags: write-only transactions of 16 bytes or more use TX DMA.
    pub const TX_DMA: u8 = 2;
    pub const MIN_HZ: u32 = 1_000_000;
    pub const MAX_HZ: u32 = 12_500_000;
    pub const VERSION: [u8; 2] = [1, 0];
}

#[cfg(test)]
mod m45_abi {
    use super::{io, quad};

    /// M4.5 operations are additive: earlier numbers keep their meaning.
    #[test]
    fn operation_numbers_are_frozen() {
        assert_eq!(io::MONOTONIC, 0x000a_001a);
        assert_eq!(io::SPI_STREAM, 0x000a_001b);
        assert_eq!(quad::CLOCK, 0x000d_0003);
        assert_eq!(quad::CONFIGURE, 0x000d_0004);
        assert_eq!(quad::BATCH, 0x000d_0005);
    }

    #[test]
    fn stream_flags_do_not_overlap() {
        let flags = [io::STREAM_FORMAT, io::STREAM_COMMAND, io::STREAM_FENCE];
        for (i, a) in flags.iter().enumerate() {
            for b in &flags[i + 1..] {
                assert_eq!(a & b, 0);
            }
        }
        assert_eq!(quad::FAST_SELECT & quad::TX_DMA, 0);
        // One 640-byte Display packet fits one stream call after the prefix.
        assert_eq!(io::STREAM_BYTES, 640);
        assert!(quad::MIN_HZ <= 5_000_000 && quad::MAX_HZ >= 10_000_000);
    }
}

#[cfg(feature = "text")]
pub mod text;

#[cfg(feature = "font")]
pub mod font;
