//! Optional async integration for `littlecore-littlefs-core` (LFS-5).
//!
//! - [`flash`]: the generic flash-window (arbiter) contract and an
//!   `AsyncNor` adapter with erase slicing. It has no executor dependency.
//! - [`server`]: a single-owner filesystem server future with a bounded,
//!   fixed-size request/reply channel (`embassy-sync`). It is
//!   executor-agnostic: spawn it on any executor.
//!
//! - [`exchange`]: a single-slot transport (request and reply share one
//!   buffer) with a non-blocking client for synchronous IPC dispatch.
//! - [`jedec`]: a generic command-level serial NOR driver (`RawNor`).
//! - [`xsv`]: a prototype of the LittleDOʳS VFS router / XSV front end
//!   (VFS 1.1 proposal, option B; symbolic, no ABI numbers).
//!
//! Synchronous users depend on the core crate only; nothing here is
//! required for them. Product-specific IPC (LittleDOʳS XSV), the concrete
//! Flash Arbiter policy and CPU-core assignment live in the integration
//! layer, outside this crate.
//!
//! Distributed under BSD-3-Clause. The service uses fixed-capacity storage
//! and requires no allocator.
#![no_std]

pub mod exchange;
pub mod flash;
pub mod jedec;
pub mod server;
pub mod xsv;

/// Re-exported so integrations name the same `RawMutex` types the
/// [`server::Channels`] are generic over.
pub use embassy_sync;

// SPDX-License-Identifier: BSD-3-Clause
