#![no_std]
#![no_main]

use core::ffi::c_void;

use embassy_executor::Spawner;
#[cfg(not(feature = "picocalc"))]
use embassy_rp::gpio::{Level, Output};
#[cfg(not(any(feature = "hd-host-legacy", feature = "kagura-display")))]
use embassy_rp::uart::{Config, UartTx};
use panic_halt as _;

/// The names under which the compiler calls `memmove`; those of
/// `compiler_builtins` are weak.
macro_rules! memmove { ($($name:ident)*) => { $(
    /// # Safety
    /// As C `memmove`.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn $name(dst: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
        // SAFETY: the contract is the same.
        unsafe { littledors_runtime::moves::move_bytes(dst.cast(), src.cast(), n).cast() }
    }
)* } }
memmove!(memmove __aeabi_memmove __aeabi_memmove4 __aeabi_memmove8);

#[embassy_executor::main(
    executor = "embassy_rp::executor::Executor",
    entry = "cortex_m_rt::entry"
)]
async fn main(spawner: Spawner) {
    let p = embassy_rp::init(Default::default());
    #[cfg(not(feature = "picocalc"))]
    let led = Some(Output::new(p.PIN_25, Level::Low));
    #[cfg(feature = "picocalc")]
    let led = None;
    #[cfg(not(any(feature = "hd-host-legacy", feature = "kagura-display")))]
    let uart = Some(UartTx::new_blocking(p.UART0, p.PIN_0, Config::default()));
    #[cfg(any(feature = "hd-host-legacy", feature = "kagura-display"))]
    let uart = {
        littledors_pico2::hd_host::register(p.UART0, p.PIN_0, p.PIN_1, None);
        spawner.spawn(littledors_pico2::hd_host::run().unwrap());
        None
    };
    littledors_pico2::register_realtime_core(p.CORE1);
    littledors_pico2::boot(
        spawner,
        p.USB,
        p.WATCHDOG,
        p.FLASH,
        led,
        uart,
        if cfg!(feature = "kagura-display") {
            "KAGURA-HD RP2350 Arm"
        } else if cfg!(feature = "picocalc") {
            "PicoCalc RP2350 Arm"
        } else {
            "Pico 2"
        },
    )
    .await;
}
