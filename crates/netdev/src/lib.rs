//! Phase 11 M1 Network Device Layer.
//!
//! Two providers share lifecycle, ownership, deadlines, error codes and power
//! hints, but keep their own transfer units: RawFrame moves Ethernet frames,
//! SocketOffload carries socket operations to an external modem. Nothing here
//! allocates, spawns, or keeps a waker outside the owning service image.
#![no_std]

pub mod contract;
pub mod espat;
pub mod firmware;
pub mod pool;
pub mod power;
pub mod rawframe;
pub mod step;

#[cfg(feature = "cyw43")]
pub mod gspi;

pub use contract::{Deadline, Error, Lifecycle, Link, Phase, Result, Session, Ticket};

/// Unit tests link the cyw43 crate, which needs an embassy-time driver.
#[cfg(all(test, feature = "cyw43"))]
mod test_time {
    struct Fixed;
    impl embassy_time_driver::Driver for Fixed {
        fn now(&self) -> u64 {
            0
        }
        fn schedule_wake(&self, _: u64, _: &core::task::Waker) {}
    }
    embassy_time_driver::time_driver_impl!(static DRIVER: Fixed = Fixed);
}
