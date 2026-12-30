/// One versioned record. The platform can alternate between two files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Save {
    pub high: u32,
    pub cleared: bool,
    pub difficulty: u8,
    pub generation: u16,
}
impl Default for Save {
    fn default() -> Self {
        Self::EMPTY
    }
}
impl Save {
    pub const EMPTY: Self = Self {
        high: 0,
        cleared: false,
        difficulty: 1,
        generation: 0,
    };

    pub fn encode(self) -> [u8; 16] {
        let mut bytes = *b"LV01........0000";
        bytes[4..8].copy_from_slice(&self.high.to_le_bytes());
        bytes[8..10].copy_from_slice(&self.generation.to_le_bytes());
        bytes[10] = self.cleared as u8;
        bytes[11] = self.difficulty;
        let checksum = checksum(&bytes[..12]);
        bytes[12..].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; 16] = bytes.try_into().ok()?;
        if &bytes[..4] != b"LV01"
            || bytes[10] > 1
            || bytes[11] > 2
            || u32::from_le_bytes(bytes[12..16].try_into().ok()?) != checksum(&bytes[..12])
        {
            return None;
        }
        Some(Self {
            high: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            generation: u16::from_le_bytes(bytes[8..10].try_into().ok()?),
            cleared: bytes[10] == 1,
            difficulty: bytes[11],
        })
    }
}
fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c9dc5u32, |sum, byte| {
        (sum ^ u32::from(*byte)).wrapping_mul(0x01000193)
    })
}
