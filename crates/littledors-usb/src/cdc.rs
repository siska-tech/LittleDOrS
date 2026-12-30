//! CDC ACM control request handling and bulk stream framing.

use crate::Setup;

pub const BULK_PACKET_SIZE: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineCoding {
    pub rate: u32,
    pub stop_bits: u8,
    pub parity: u8,
    pub data_bits: u8,
}

impl Default for LineCoding {
    fn default() -> Self {
        Self {
            rate: 115_200,
            stop_bits: 0,
            parity: 0,
            data_bits: 8,
        }
    }
}

impl LineCoding {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let [a, b, c, d, stop_bits, parity, data_bits] = *bytes else {
            return None;
        };
        let rate = u32::from_le_bytes([a, b, c, d]);
        if rate == 0 || stop_bits > 2 || parity > 4 || !matches!(data_bits, 5..=8 | 16) {
            return None;
        }
        Some(Self {
            rate,
            stop_bits,
            parity,
            data_bits,
        })
    }

    pub fn encode(self) -> [u8; 7] {
        let [a, b, c, d] = self.rate.to_le_bytes();
        [a, b, c, d, self.stop_bits, self.parity, self.data_bits]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Ack,
    LineCoding([u8; 7]),
    Stall,
    Unhandled,
}

#[derive(Default)]
pub struct Cdc {
    pub line_coding: LineCoding,
    pub dtr: bool,
    pub rts: bool,
}

impl Cdc {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn control(&mut self, interface: u8, setup: Setup, data: &[u8]) -> Control {
        if setup.index != u16::from(interface) || !matches!(setup.request_type, 0x21 | 0xa1) {
            return Control::Unhandled;
        }
        match (setup.request_type, setup.request, setup.value, setup.length) {
            (0x21, 0x20, 0, 7) => {
                let Some(coding) = LineCoding::decode(data) else {
                    return Control::Stall;
                };
                self.line_coding = coding;
                Control::Ack
            }
            (0xa1, 0x21, 0, 7) if data.is_empty() => Control::LineCoding(self.line_coding.encode()),
            (0x21, 0x22, value @ 0..=3, 0) if data.is_empty() => {
                self.dtr = value & 1 != 0;
                self.rts = value & 2 != 0;
                Control::Ack
            }
            _ => Control::Stall,
        }
    }
}

/// Adds a terminating short packet to an application message ending on a packet boundary.
pub fn packets(message: &[u8]) -> impl Iterator<Item = &[u8]> {
    let terminator = message
        .len()
        .is_multiple_of(BULK_PACKET_SIZE)
        .then_some(&[][..]);
    message.chunks(BULK_PACKET_SIZE).chain(terminator)
}

/// SERIAL_STATE notification. The transport sends these ten bytes over the
/// interrupt endpoint in chunks that respect its eight-byte packet size.
pub fn serial_state(interface: u8, state: u8) -> [u8; 10] {
    [0xa1, 0x20, 0, 0, interface, 0, 2, 0, state & 0x7f, 0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_validation_and_reconnect() {
        let mut cdc = Cdc::default();
        let data = [0x80, 0x25, 0, 0, 0, 0, 8];
        let set = Setup::from([0x21, 0x20, 0, 0, 2, 0, 7, 0]);
        let get = Setup::from([0xa1, 0x21, 0, 0, 2, 0, 7, 0]);
        assert_eq!(cdc.control(0, set, &data), Control::Unhandled);
        assert_eq!(cdc.control(2, set, &data), Control::Ack);
        assert_eq!(cdc.control(2, set, &data[..6]), Control::Stall);
        assert_eq!(cdc.control(2, get, &[]), Control::LineCoding(data));
        assert_eq!(
            cdc.control(2, [0x21, 0x22, 3, 0, 2, 0, 0, 0].into(), &[]),
            Control::Ack
        );
        assert!(cdc.dtr && cdc.rts);
        cdc.reset();
        assert!(!cdc.dtr && !cdc.rts);
        assert_eq!(cdc.line_coding.rate, 115_200);
    }

    #[test]
    fn bulk_boundaries() {
        assert!(packets(&[0; 64]).map(<[u8]>::len).eq([64, 0]));
        assert!(packets(&[0; 65]).map(<[u8]>::len).eq([64, 1]));
        assert!(packets(&[]).map(<[u8]>::len).eq([0]));
    }
}
