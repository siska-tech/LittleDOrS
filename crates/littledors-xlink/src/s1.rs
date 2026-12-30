/// The LittleDOS S1 status detector runs independently of either XLINK decoder.
pub struct StatusWindow {
    bytes: [u8; 58],
    next: usize,
    count: usize,
}

impl StatusWindow {
    pub const fn new() -> Self {
        Self {
            bytes: [0; 58],
            next: 0,
            count: 0,
        }
    }

    pub fn feed(&mut self, byte: u8) -> Option<u8> {
        self.bytes[self.next] = byte;
        self.next = (self.next + 1) % self.bytes.len();
        self.count = (self.count + 1).min(self.bytes.len());
        if self.count != self.bytes.len() || byte != b'\n' {
            return None;
        }
        let get = |index| self.bytes[(self.next + index) % self.bytes.len()];
        if [get(0), get(1), get(2), get(3)] != *b"K65 " || [get(53), get(56)] != *b"*\r" {
            return None;
        }
        let hex = |offset| {
            let digit = |byte: u8| match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            };
            Some(digit(get(offset))? * 16 + digit(get(offset + 1))?)
        };
        let checksum = (0..53).fold(0u8, |sum, index| sum.wrapping_add(get(index)));
        if hex(54)? != checksum {
            return None;
        }
        hex(6)
    }
}

impl Default for StatusWindow {
    fn default() -> Self {
        Self::new()
    }
}
