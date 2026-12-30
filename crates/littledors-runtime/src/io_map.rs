use crate::resources::Id;
use littledors_sdk::resource::*;

const LIMIT: usize = 8;
pub const TIMER_COUNT: usize = 8;
pub const FILE_BYTES: usize = 512;
pub const NAME_BYTES: usize = 15;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Board {
    Pico,
    Xiao,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Device {
    Gpio(u8),
    Timer(u8),
    Pwm(u8),
    Adc(u8),
    XlinkUart,
    Uart1 {
        tx: u8,
        rx: u8,
    },
    HidPioUsb {
        swapped: bool,
    },
    Dma(u8),
    Edge(u8),
    I2c {
        unit: u8,
        sda: u8,
        scl: u8,
    },
    Spi {
        unit: u8,
        sck: u8,
        tx: u8,
        rx: u8,
        cs: u8,
    },
}

impl Device {
    pub fn claims(self, ids: &mut [Id; 5]) -> &[Id] {
        match self {
            Self::Uart1 { tx, rx } => {
                ids[..3].copy_from_slice(&[Id(UART, 1), Id(GPIO, tx), Id(GPIO, rx)]);
                &ids[..3]
            }
            Self::XlinkUart => {
                ids[..3].copy_from_slice(&[Id(UART, 0), Id(GPIO, 0), Id(GPIO, 1)]);
                &ids[..3]
            }
            Self::HidPioUsb { .. } => {
                *ids = [Id(USB, 1), Id(GPIO, 6), Id(GPIO, 7), Id(PIO, 0), Id(IRQ, 0)];
                ids
            }
            Self::Edge(pin) => {
                ids[..2].copy_from_slice(&[Id(IRQ, pin + 1), Id(GPIO, pin)]);
                &ids[..2]
            }
            Self::Dma(channel) => {
                ids[0] = Id(DMA, channel);
                &ids[..1]
            }
            Self::Timer(index) => {
                ids[0] = Id(TIMER, index);
                &ids[..1]
            }
            Self::Pwm(pin) => {
                ids[..2].copy_from_slice(&[Id(PWM, (pin / 2) % 8), Id(GPIO, pin)]);
                &ids[..2]
            }
            Self::I2c { unit, sda, scl } => {
                ids[..3].copy_from_slice(&[Id(I2C, unit), Id(GPIO, sda), Id(GPIO, scl)]);
                &ids[..3]
            }
            Self::Adc(pin) => {
                ids[..2].copy_from_slice(&[Id(ADC, 0), Id(GPIO, pin)]);
                &ids[..2]
            }
            Self::Gpio(pin) => {
                ids[0] = Id(GPIO, pin);
                &ids[..1]
            }
            Self::Spi {
                unit,
                sck,
                tx,
                rx,
                cs,
            } => {
                *ids = [
                    Id(SPI, unit),
                    Id(GPIO, sck),
                    Id(GPIO, tx),
                    Id(GPIO, rx),
                    Id(GPIO, cs),
                ];
                ids
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Binding {
    name: [u8; NAME_BYTES],
    length: u8,
    device: Device,
}

#[derive(Clone, Copy, Default)]
pub struct Map {
    bindings: [Option<Binding>; LIMIT],
    input: InputRoute,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InputRoute {
    #[default]
    Legacy,
    KaguraHd,
    Shell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Syntax,
    InvalidHardware,
    Conflict,
    Capacity,
}

impl Map {
    pub fn parse(board: Board, reserved: &[Id], bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > FILE_BYTES {
            return Err(Error::Capacity);
        }
        let text = core::str::from_utf8(bytes).map_err(|_| Error::Syntax)?;
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        if lines.next() != Some("IO 1") {
            return Err(Error::Syntax);
        }

        let mut map = Self::default();
        for line in lines {
            let mut words = line.split_ascii_whitespace();
            let name = words.next().ok_or(Error::Syntax)?;
            if !valid_name(name.as_bytes()) {
                return Err(Error::Syntax);
            }
            let kind = words.next().ok_or(Error::Syntax)?;
            if name == "INPUT" {
                if map.input != InputRoute::Legacy || words.next().is_some() {
                    return Err(Error::Syntax);
                }
                map.input = match kind {
                    "KAGURA_HD" => InputRoute::KaguraHd,
                    "SHELL" => InputRoute::Shell,
                    _ => return Err(Error::Syntax),
                };
                continue;
            }
            let mut number = || {
                let word = words.next().ok_or(Error::Syntax)?;
                if !word.bytes().all(|digit| digit.is_ascii_digit()) {
                    return Err(Error::Syntax);
                }
                word.parse::<u8>().map_err(|_| Error::Syntax)
            };
            let device = match kind {
                "GPIO" => Device::Gpio(number()?),
                "PWM" => Device::Pwm(number()?),
                "IRQ" => {
                    let pin = number()?;
                    if !board.exposes(pin) {
                        return Err(Error::InvalidHardware);
                    }
                    Device::Edge(pin)
                }
                "DMA" => {
                    let channel = number()?;
                    if channel >= 12 {
                        return Err(Error::InvalidHardware);
                    }
                    Device::Dma(channel)
                }
                "UART" if name.eq_ignore_ascii_case("XLINK") => {
                    if board != Board::Xiao || [number()?, number()?, number()?] != [0, 0, 1] {
                        return Err(Error::InvalidHardware);
                    }
                    Device::XlinkUart
                }
                "UART" => {
                    let (unit, tx, rx) = (number()?, number()?, number()?);
                    if unit != 1 || !matches!(tx, 4 | 8 | 20 | 24) || !matches!(rx, 5 | 9 | 21 | 25)
                    {
                        return Err(Error::InvalidHardware);
                    }
                    Device::Uart1 { tx, rx }
                }
                "PIO_USB" if name.eq_ignore_ascii_case("USBHID") => {
                    let pins = [number()?, number()?, number()?];
                    if board != Board::Xiao || !matches!(pins, [0, 6, 7] | [0, 7, 6]) {
                        return Err(Error::InvalidHardware);
                    }
                    Device::HidPioUsb {
                        swapped: pins[1] == 7,
                    }
                }
                "I2C" => {
                    let (unit, sda, scl) = (number()?, number()?, number()?);
                    if (sda / 2 % 2, sda % 2) != (unit, 0) || (scl / 2 % 2, scl % 2) != (unit, 1) {
                        return Err(Error::InvalidHardware);
                    }
                    Device::I2c { unit, sda, scl }
                }
                "ADC" => {
                    let pin = number()?;
                    if !(26..=29).contains(&pin) {
                        return Err(Error::InvalidHardware);
                    }
                    Device::Adc(pin)
                }
                "TIMER" => {
                    let index = number()?;
                    if usize::from(index) >= TIMER_COUNT {
                        return Err(Error::InvalidHardware);
                    }
                    Device::Timer(index)
                }
                "SPI" => Device::Spi {
                    unit: number()?,
                    sck: number()?,
                    tx: number()?,
                    rx: number()?,
                    cs: number()?,
                },
                _ => return Err(Error::Syntax),
            };
            if words.next().is_some() {
                return Err(Error::Syntax);
            }
            if let Device::Spi {
                unit, sck, tx, rx, ..
            } = device
            {
                let valid = |pin: u8, role| ((pin / 8) % 2, pin % 4) == (unit, role);
                if !valid(sck, 2) || !valid(tx, 3) || !valid(rx, 0) {
                    return Err(Error::InvalidHardware);
                }
            }

            let mut ids = [Id(0, 0); 5];
            let claims = device.claims(&mut ids);
            for (index, id) in claims.iter().enumerate() {
                if id.0 == GPIO && !board.exposes(id.1) {
                    return Err(Error::InvalidHardware);
                }
                let service_binding =
                    matches!(device, Device::XlinkUart | Device::HidPioUsb { .. });
                if claims[..index].contains(id) || (!service_binding && reserved.contains(id)) {
                    return Err(Error::Conflict);
                }
            }

            for binding in map.bindings.iter().flatten() {
                let mut ids = [Id(0, 0); 5];
                if binding.matches(name.as_bytes())
                    || binding
                        .device
                        .claims(&mut ids)
                        .iter()
                        .any(|id| claims.contains(id))
                {
                    return Err(Error::Conflict);
                }
            }
            let slot = map
                .bindings
                .iter_mut()
                .find(|slot| slot.is_none())
                .ok_or(Error::Capacity)?;
            let mut key = [0; NAME_BYTES];
            key[..name.len()].copy_from_slice(name.as_bytes());
            *slot = Some(Binding {
                name: key,
                length: name.len() as u8,
                device,
            });
        }
        Ok(map)
    }

    pub fn get(&self, name: &[u8]) -> Option<Device> {
        self.bindings
            .iter()
            .flatten()
            .find(|binding| binding.matches(name))
            .map(|binding| binding.device)
    }

    pub fn input(&self) -> InputRoute {
        self.input
    }
}

impl Binding {
    fn matches(&self, name: &[u8]) -> bool {
        self.name[..usize::from(self.length)].eq_ignore_ascii_case(name)
    }
}

impl Board {
    fn exposes(self, pin: u8) -> bool {
        match self {
            Self::Pico => matches!(pin, 0..=22 | 26..=28),
            Self::Xiao => matches!(pin, 0..=4 | 6 | 7 | 26..=29),
        }
    }
}

pub fn valid_name(name: &[u8]) -> bool {
    (1..=NAME_BYTES).contains(&name.len())
        && name[0].is_ascii_alphabetic()
        && name
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}
