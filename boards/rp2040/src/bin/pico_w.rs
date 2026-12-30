#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_rp::uart::{Config, UartTx};
use panic_halt as _;

/// Phase 11 Experimental Pico W Hardware Qualification Core (`littledors-pico-w`).
///
/// Crucially does NOT configure GP25 as an LED output because GP25 is CYW43439
/// gSPI CS on Raspberry Pi Pico W (GP23=WL_ON, GP24=DIO/IRQ, GP25=CS, GP29=CLK).
#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());
    let uart = Some(UartTx::new_blocking(p.UART0, p.PIN_0, Config::default()));
    littledors_rp2040::boot(
        spawner,
        p.USB,
        p.WATCHDOG,
        p.FLASH,
        None,
        uart,
        "Pico W",
    )
    .await;
}
