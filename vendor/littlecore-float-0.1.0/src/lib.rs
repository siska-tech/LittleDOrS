//! Allocation-free decimal conversion for IEEE 754 binary32 and binary64.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "format")]
mod format;
#[cfg(feature = "format")]
pub use format::*;

mod decimal;
mod lemire;
mod parse;
pub use parse::*;
