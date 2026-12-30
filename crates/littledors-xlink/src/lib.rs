#![no_std]
#![forbid(unsafe_code)]

pub mod hd;
pub mod hd_session;
pub mod link;
pub mod native;
pub mod s1;
pub mod v7;

pub const REQUEST_MAX: usize = 240;
pub const REPLY_MAX: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToXiao,
    ToCpu,
}

impl Direction {
    const fn limit(self) -> usize {
        match self {
            Self::ToXiao => REQUEST_MAX,
            Self::ToCpu => REPLY_MAX,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Length,
    Frame,
    Checksum,
    Capacity,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub kind: u8,
    length: usize,
    bytes: [u8; REQUEST_MAX],
}

impl Record {
    const fn empty() -> Self {
        Self {
            kind: 0,
            length: 0,
            bytes: [0; REQUEST_MAX],
        }
    }

    pub fn payload(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}
pub mod adapter;
pub mod wire;

#[cfg(feature = "vfs")]
pub mod vfs;
