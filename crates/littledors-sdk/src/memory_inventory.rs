//! Read-only memory inventory protocol 1.0. All capacities are bytes.

pub const SUMMARY: u32 = 0x000f_0000;
pub const REGION: u32 = SUMMARY + 1;
pub const SPAN: u32 = SUMMARY + 2;
pub const MODULE: u32 = SUMMARY + 3;
pub const DISCOVER: u32 = SUMMARY + 4;
pub const PROTOCOL_1_0: i32 = 0x0100;
pub const VERSION: [u8; 2] = [1, 0];
pub const FAST: u8 = 0;
pub const EXTENDED: u8 = 1;
pub const XIP: u8 = 2;
pub const STANDARD: u8 = 0;
pub const MINIMAL: u8 = 1;
pub const GENERAL: u8 = 2;
pub const LARGE_APP: u8 = 3;

pub const UNSUPPORTED: u8 = 0;
pub const NOT_DETECTED: u8 = 1;
pub const ONLINE: u8 = 2;
pub const STOPPED: u8 = 3;
pub const ISOLATED: u8 = 4;

pub const CPU_MAPPED: u8 = 1;
pub const EXECUTABLE: u8 = 2;
pub const VOLATILE: u8 = 4;
pub const TRANSFER: u8 = 8;
pub const SHARED: u8 = 16;
pub const DMA_ACCESSIBLE: u8 = 32;
pub const UNKNOWN: u32 = u32::MAX;
pub const SUMMARY_BYTES: usize = 40;
pub const REGION_BYTES: usize = 16;
pub const CORE: u8 = 0;
pub const FIXED_XSV: u8 = 1;
pub const FIXED_XAP: u8 = 2;
pub const SHELL: u8 = 3;
pub const ARENA: u8 = 4;
pub const CORE1: u8 = 5;
pub const SHARED_IPC_PCM: u8 = 6;
pub const DMA_STAGING: u8 = 7;
pub const SCRATCH: u8 = 8;
pub const SPARE: u8 = 9;
pub const STATIC_SRAM: u8 = 10;
pub const LITTLEFS_HEAP: u8 = 11;
pub const MSP_SAMPLE: u8 = 12;
pub const PSRAM_METADATA: u8 = 13;
pub const PSRAM_STAGING: u8 = 14;
pub const FLASH_DEVICE: u8 = 15;
pub const FLASH_OS: u8 = 16;
pub const FLASH_LITTLEFS: u8 = 17;
pub const FLASH_EXTENTS: u8 = 18;
pub const FLASH_OTHER: u8 = 19;
pub const RAM: u8 = 0;
pub const LZDM: u8 = 1;
pub const FLASH_XIP: u8 = 2;
pub const HYBRID: u8 = 3;
pub const SHELL_MODULE: u8 = 0;
pub const XAP_MODULE: u8 = 1;
pub const XSV_MODULE: u8 = 2;
pub const MODULE_BYTES: usize = 20;

pub fn applies(operation: u32) -> bool {
    matches!(operation, SUMMARY | REGION | SPAN | MODULE | DISCOVER)
}

/// MODULE returns a reservation from the current Core 0 supervision view.
/// Index 0 is the current caller, 1 the Shell, and 2..=5 the four XSV slots.
/// Byte order is {1, 0, 20, 0, index, kind, format, region}, then three LE
/// u32 fields: service ID (or zero), reserved SRAM, and reserved PSP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Module {
    pub index: u8,
    pub kind: u8,
    pub format: u8,
    pub region: u8,
    pub service_id: u32,
    pub bytes: u32,
    pub stack: u32,
}

impl Module {
    pub fn encode(self) -> [u8; MODULE_BYTES] {
        let mut bytes = [0; MODULE_BYTES];
        bytes[..8].copy_from_slice(&[
            1,
            0,
            MODULE_BYTES as u8,
            0,
            self.index,
            self.kind,
            self.format,
            self.region,
        ]);
        bytes[8..12].copy_from_slice(&self.service_id.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.bytes.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.stack.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; MODULE_BYTES]) -> Option<Self> {
        if bytes[..4] != [1, 0, MODULE_BYTES as u8, 0] {
            return None;
        }
        Some(Self {
            index: bytes[4],
            kind: bytes[5],
            format: bytes[6],
            region: bytes[7],
            service_id: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            bytes: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
            stack: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        })
    }
}

/// SPAN takes [1, 0, 6, class, isolated (0 or 1), index] and returns
/// an offset and a byte count as two little-endian u32 values.
pub const SPAN_BYTES: usize = 8;

/// Argument passed to MEM.XAP from the shell.
pub fn command_argument(option: &str) -> Option<u32> {
    if option.is_empty() {
        Some(0)
    } else if option.eq_ignore_ascii_case("/C") {
        Some(1)
    } else if option.eq_ignore_ascii_case("/D") {
        Some(2)
    } else if option.eq_ignore_ascii_case("/F") {
        Some(3)
    } else if option == "/?" {
        Some(4)
    } else if let Some((flag, index)) = option.split_once(char::is_whitespace) {
        let index = index.trim().parse::<u8>().ok()?;
        if flag.eq_ignore_ascii_case("/F") {
            Some(0x100 + u32::from(index))
        } else if flag.eq_ignore_ascii_case("/C") && index < 6 {
            Some(0x200 + u32::from(index))
        } else {
            None
        }
    } else {
        None
    }
}

/// Values for REGION, parent uses 0xff for a top-level FAST region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub id: u8,
    pub parent: u8,
    pub capabilities: u8,
    pub bytes: u32,
    pub observed: u32,
}

impl Region {
    pub fn encode(self) -> [u8; REGION_BYTES] {
        let mut bytes = [0; REGION_BYTES];
        bytes[..7].copy_from_slice(&[
            1,
            0,
            REGION_BYTES as u8,
            0,
            self.id,
            self.parent,
            self.capabilities,
        ]);
        bytes[8..12].copy_from_slice(&self.bytes.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.observed.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; REGION_BYTES]) -> Option<Self> {
        if bytes[..4] != [1, 0, REGION_BYTES as u8, 0] || bytes[7] != 0 {
            return None;
        }
        Some(Self {
            id: bytes[4],
            parent: bytes[5],
            capabilities: bytes[6],
            bytes: u32::from_le_bytes(bytes[8..12].try_into().unwrap()),
            observed: u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        })
    }
}

/// This Rust type is decoded from the wire and is independent of its layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub kind: u8,
    pub profile: u8,
    pub state: u8,
    pub capabilities: u8,
    pub physical: u32,
    pub reserved: u32,
    pub live: u32,
    pub free: u32,
    pub largest: u32,
    pub isolated: u32,
    pub largest_allocatable: u32,
    pub requested: u32,
}

impl Summary {
    pub fn encode(self) -> [u8; SUMMARY_BYTES] {
        let mut bytes = [0; SUMMARY_BYTES];
        bytes[..8].copy_from_slice(&[
            VERSION[0],
            VERSION[1],
            SUMMARY_BYTES as u8,
            0,
            self.kind,
            self.profile,
            self.state,
            self.capabilities,
        ]);
        let fields = [
            self.physical,
            self.reserved,
            self.live,
            self.free,
            self.largest,
            self.isolated,
            self.largest_allocatable,
            self.requested,
        ];
        for (dest, value) in bytes[8..].as_chunks_mut::<4>().0.iter_mut().zip(fields) {
            dest.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    pub fn decode(bytes: &[u8; SUMMARY_BYTES]) -> Option<Self> {
        if bytes[..4] != [VERSION[0], VERSION[1], SUMMARY_BYTES as u8, 0] {
            return None;
        }
        let read =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        Some(Self {
            kind: bytes[4],
            profile: bytes[5],
            state: bytes[6],
            capabilities: bytes[7],
            physical: read(8),
            reserved: read(12),
            live: read(16),
            free: read(20),
            largest: read(24),
            isolated: read(28),
            largest_allocatable: read(32),
            requested: read(36),
        })
    }
}
