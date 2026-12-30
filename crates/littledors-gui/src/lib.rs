//! LittleDOʳS Phase 10-A — Capability-Aware HMI & GUI Framework (`littledors-gui`).
//!
//! Pure Rust, `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation,
//! fixed-capacity caller-owned buffers, panic-free on external input or capacity
//! exhaustion. Designed for XIP (`LDX1` v2) execution inside RP2040's guaranteed
//! 32 KiB foreground XAP slot (`<= 24 KiB` GUI RAM) as well as RP2350.

#![no_std]
#![forbid(unsafe_code)]

pub mod backend;
pub mod capability;
pub mod font;
pub mod input;
pub mod layout;
#[cfg(feature = "ldf1")]
pub mod ldf1;
#[cfg(feature = "sdk-display")]
pub mod sdk_sink;
pub mod littwren;
pub mod power;
pub mod render;
pub mod widget;
