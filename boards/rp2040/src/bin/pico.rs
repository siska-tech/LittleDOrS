#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
#[cfg(not(feature = "kagura-display"))]
use embassy_rp::uart::{Config, UartTx};
use panic_halt as _;

#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());
    let led = Output::new(p.PIN_25, Level::Low);
    #[cfg(not(feature = "kagura-display"))]
    let uart = Some(UartTx::new_blocking(p.UART0, p.PIN_0, Config::default()));
    #[cfg(feature = "kagura-display")]
    let uart = {
        littledors_rp2040::hd_host::register(p.UART0, p.PIN_0, p.PIN_1, None);
        spawner.spawn(littledors_rp2040::hd_host::run().unwrap());
        None
    };
    littledors_rp2040::boot(
        spawner,
        p.USB,
        p.WATCHDOG,
        p.FLASH,
        Some(led),
        uart,
        if cfg!(feature = "kagura-display") {
            "KAGURA-HD RP2040"
        } else if cfg!(feature = "picocalc") {
            "PicoCalc RP2040"
        } else {
            "Pico"
        },
    )
    .await;
}
