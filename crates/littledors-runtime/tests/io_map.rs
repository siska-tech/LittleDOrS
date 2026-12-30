use littledors_runtime::io_map::{Board, Device, Error, Map};
use littledors_runtime::resources::{Id, Leases};
use littledors_sdk::{BUSY, INVALID, resource::*};

#[test]
fn validates_board_mux_and_all_claims() {
    let map = Map::parse(
        Board::Pico,
        &[Id(GPIO, 0)],
        b"IO 1\nSD SPI 0 18 19 16 17\nSignal GPIO 2\n",
    )
    .unwrap();
    assert_eq!(
        map.get(b"sd"),
        Some(Device::Spi {
            unit: 0,
            sck: 18,
            tx: 19,
            rx: 16,
            cs: 17
        })
    );
    assert_eq!(map.get(b"SIGNAL"), Some(Device::Gpio(2)));
    for (bytes, error) in [
        (b"IO 1\nX GPIO 0".as_slice(), Error::Conflict),
        (b"IO 1\nX GPIO 25", Error::InvalidHardware),
        (b"IO 1\nX GPIO 30", Error::InvalidHardware),
        (b"IO 1\nX SPI 1 18 19 16 17", Error::InvalidHardware),
        (b"IO 1\nX SPI 0 18 19 16 19", Error::Conflict),
        (b"IO 1\nX SPI 0 18 19 16 17\nY GPIO 16", Error::Conflict),
        (b"IO 1\nX GPIO 3\nx GPIO 4", Error::Conflict),
        (b"IO 2\nX GPIO 3", Error::Syntax),
        (b"IO 1\nINPUT INVALID", Error::Syntax),
    ] {
        assert_eq!(
            Map::parse(Board::Pico, &[Id(GPIO, 0)], bytes).err(),
            Some(error)
        );
    }
    assert!(Map::parse(Board::Xiao, &[], b"IO 1\nPIN GPIO 29").is_ok());
    assert!(Map::parse(Board::Xiao, &[], b"IO 1\nPIN GPIO 18").is_err());
}

#[test]
fn bundle_conflicts_are_atomic_and_release_checks_owner_and_generation() {
    let mut leases = Leases::<5>::new();
    let mut token = [0; 4];
    let binding = Device::Spi {
        unit: 0,
        sck: 18,
        tx: 19,
        rx: 16,
        cs: 17,
    };
    let mut claims = [Id(0, 0); 5];
    let ids = binding.claims(&mut claims);
    assert_eq!(leases.acquire_binding(1, &[Id(GPIO, 17)], &mut token), 0);
    let old_gpio = u32::from_le_bytes(token);
    // Use a second fresh ledger large enough to check conflict independently of capacity.
    let mut roomy = Leases::<6>::new();
    assert_eq!(roomy.acquire_binding(1, &[Id(GPIO, 17)], &mut token), 0);
    assert_eq!(roomy.acquire_binding(2, ids, &mut token), BUSY);
    assert!(!roomy.holds(2, Id(SPI, 0)));
    assert_eq!(leases.release_binding(2, old_gpio), INVALID);
    leases.retire(1);
    assert_eq!(leases.acquire_binding(2, ids, &mut token), 0);
    let current = u32::from_le_bytes(token);
    assert_eq!(leases.binding_gpio(2, current), None);
    assert_eq!(leases.release_binding(2, old_gpio), INVALID);
    assert_eq!(leases.release_binding(2, current), 0);
    assert!(ids.iter().all(|&id| !leases.holds(2, id)));
}

#[test]
fn timer_cancellation_and_retirement_reject_stale_tickets() {
    use littledors_runtime::io_timer::Timers;
    use littledors_sdk::io::*;

    assert!(Map::parse(Board::Pico, &[], b"IO 1\nT TIMER 7").is_ok());
    assert_eq!(
        Map::parse(Board::Pico, &[], b"IO 1\nT TIMER 8").err(),
        Some(Error::InvalidHardware)
    );
    assert_eq!(
        Map::parse(Board::Pico, &[], b"IO 1\nT TIMER 0\nU TIMER 0").err(),
        Some(Error::Conflict)
    );

    let mut timers = Timers::new();
    let mut bytes = [0; 4];
    assert_eq!(
        timers.dispatch(0, (1, 1), TIMER_SUBMIT, 10, 100, &mut bytes),
        0
    );
    let first = u32::from_le_bytes(bytes);
    assert_eq!(
        timers.dispatch(0, (1, 1), TIMER_POLL, first, 109, &mut []),
        BUSY
    );
    assert_eq!(
        timers.dispatch(0, (2, 1), TIMER_CANCEL, first, 109, &mut []),
        INVALID
    );
    assert_eq!(
        timers.dispatch(0, (1, 1), TIMER_CANCEL, first, 109, &mut []),
        0
    );
    assert_eq!(
        timers.dispatch(0, (1, 1), TIMER_SUBMIT, 10, 100, &mut bytes),
        0
    );
    let second = u32::from_le_bytes(bytes);
    assert_eq!(
        timers.dispatch(0, (1, 1), TIMER_POLL, first, 110, &mut []),
        INVALID
    );
    timers.retire(1);
    assert_eq!(
        timers.dispatch(0, (1, 2), TIMER_SUBMIT, 0, 110, &mut bytes),
        0
    );
    assert_eq!(
        timers.dispatch(0, (1, 2), TIMER_POLL, second, 110, &mut []),
        INVALID
    );
    let third = u32::from_le_bytes(bytes);
    assert_eq!(
        timers.dispatch(0, (1, 2), TIMER_POLL, third, 110, &mut []),
        0
    );
    assert_eq!(
        timers.dispatch(0, (1, 2), TIMER_POLL, third, 110, &mut []),
        INVALID
    );
}

#[test]
fn analog_and_service_claims_reject_conflicting_or_unsupported_wiring() {
    let reserved = [Id(GPIO, 0), Id(GPIO, 1), Id(GPIO, 6), Id(GPIO, 7)];
    let map = Map::parse(
        Board::Xiao,
        &reserved,
        b"IO 1\nXLINK UART 0 0 1\nUSBHID PIO_USB 0 6 7\nBUS I2C 1 2 3\nLED PWM 4\nAIN ADC 26",
    )
    .unwrap();
    assert_eq!(map.get(b"xlink"), Some(Device::XlinkUart));
    assert_eq!(
        map.get(b"usbhid"),
        Some(Device::HidPioUsb { swapped: false })
    );
    let swapped = Map::parse(Board::Xiao, &reserved, b"IO 1\nUSBHID PIO_USB 0 7 6").unwrap();
    assert_eq!(
        swapped.get(b"usbhid"),
        Some(Device::HidPioUsb { swapped: true })
    );
    for (bytes, expected) in [
        (b"IO 1\nX ADC 25".as_slice(), Error::InvalidHardware),
        (b"IO 1\nX ADC 26\nY ADC 27", Error::Conflict),
        (b"IO 1\nX PWM 2\nY PWM 3", Error::Conflict),
        (b"IO 1\nX I2C 0 3 2", Error::InvalidHardware),
        (b"IO 1\nX I2C 1 2 3\nY GPIO 2", Error::Conflict),
        (b"IO 1\nXLINK UART 1 0 1", Error::InvalidHardware),
        (b"IO 1\nUSBHID PIO_USB 1 6 7", Error::InvalidHardware),
        (b"IO 1\nUSBHID PIO_USB 0 2 3", Error::InvalidHardware),
        (b"IO 1\nUSBHID PIO_USB 0 6 7\nX GPIO 7", Error::Conflict),
    ] {
        assert_eq!(
            Map::parse(Board::Xiao, &reserved, bytes).err(),
            Some(expected)
        );
    }
}

/// The product medium installs this file. On Mainboard V2.0 the card detect
/// is GPIO 22; GPIO 20 is the chip select of the PSRAM and must stay free.
#[test]
fn picocalc_product_map_uses_the_v2_card_detect() {
    let text = include_bytes!("../../../boards/picocalc/PRODUCT.IO.SYS");
    let map = Map::parse(Board::Pico, &[], text).unwrap();
    assert_eq!(map.get(b"SD_DETECT"), Some(Device::Gpio(22)));
    assert_eq!(
        map.get(b"SD"),
        Some(Device::Spi {
            unit: 0,
            sck: 18,
            tx: 19,
            rx: 16,
            cs: 17
        })
    );
    // GPIO 20 is still unclaimed: a line that takes it is accepted.
    let mut more = text.to_vec();
    more.extend_from_slice(b"PSRAM_CS GPIO 20\n");
    assert!(Map::parse(Board::Pico, &[], &more).is_ok());
}
