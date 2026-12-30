//! Hardware-independent USB service policy and class protocol for LittleDOʳS.
#![no_std]
#![forbid(unsafe_code)]

pub mod bridge;
pub mod cdc;
pub mod hid;
pub mod input;
pub mod msc;

/// USB SETUP packet, with multi-byte fields decoded from little-endian wire order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl From<[u8; 8]> for Setup {
    fn from(bytes: [u8; 8]) -> Self {
        Self {
            request_type: bytes[0],
            request: bytes[1],
            value: u16::from_le_bytes([bytes[2], bytes[3]]),
            index: u16::from_le_bytes([bytes[4], bytes[5]]),
            length: u16::from_le_bytes([bytes[6], bytes[7]]),
        }
    }
}
