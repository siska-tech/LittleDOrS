#![no_std]
#![no_main]

use embassy_executor::Spawner;
use embassy_rp::gpio::{Level, Output};
use panic_halt as _;

#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(spawner: Spawner) {
    let config = embassy_rp::config::Config::default();
    #[cfg(feature = "pio-usb-host")]
    let config = {
        let mut config = config;
        // 12 MHz crystal * 120 / 6 / 2 = 120 MHz, an exact PIO divisor.
        config
            .clocks
            .xosc
            .as_mut()
            .unwrap()
            .sys_pll
            .as_mut()
            .unwrap()
            .fbdiv = 120;
        config
    };
    let p = embassy_rp::init(config);
    #[cfg(feature = "pio-usb-host")]
    littledors_rp2040::usb_host::reserve(p.PIO0, p.PIN_6, p.PIN_7);
    let led = Output::new(p.PIN_17, Level::High);
    #[cfg(not(feature = "kagura-dev"))]
    let uart = Some(embassy_rp::uart::UartTx::new_blocking(
        p.UART0,
        p.PIN_0,
        embassy_rp::uart::Config::default(),
    ));
    #[cfg(feature = "kagura-dev")]
    let uart = {
        littledors_rp2040::xlink_transport::admit(p.UART0, p.PIN_0, p.PIN_1).await;
        None
    };
    littledors_rp2040::boot(
        spawner,
        p.USB,
        p.WATCHDOG,
        p.FLASH,
        Some(led),
        uart,
        "XIAO RP2040",
    )
    .await;
}
