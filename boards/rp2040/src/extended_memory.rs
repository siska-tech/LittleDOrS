use littledors_sdk::extended_memory as wire;

pub fn applies(operation: u32) -> bool {
    (wire::DISCOVER..=wire::RAW_ID).contains(&operation)
}

// One EXTENDED backend per build (`littledors_extended`, set by build.rs):
// the Phase 7 M6 RP2040 SPI bus (`psram-spi`, IO.SYS `PSRAM SPI ...`) or the
// M4.6 PicoCalc onboard QPI PSRAM on PIO1 (`psram-pio`, RP2040 and RP2350).
#[cfg(all(feature = "heap-profile", littledors_extended))]
pub use enabled::inventory;
#[cfg(littledors_extended)]
pub use enabled::{
    METADATA_BYTES, disable, dispatch, initialize, inventory_span, retire, summarize,
    watchdog_epoch,
};

#[cfg(all(littledors_extended, not(feature = "psram-pio")))]
#[path = "extended_memory_spi.rs"]
mod enabled;

#[cfg(all(littledors_extended, feature = "psram-pio"))]
#[path = "extended_memory_pio.rs"]
mod enabled;
