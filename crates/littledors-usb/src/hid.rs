//! Boot HID Host report handling. The host controller supplies enumerated interfaces.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Address {
    pub device: u8,
    pub interface: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protocol {
    Keyboard,
    Mouse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BootInterface {
    pub number: u8,
    pub protocol: Protocol,
    pub input_endpoint: u8,
    pub packet_size: u8,
    pub interval_ms: u8,
}

impl BootInterface {
    /// Host-to-interface SET_PROTOCOL request selecting boot protocol (0).
    pub fn select_boot_protocol(self) -> [u8; 8] {
        [0x21, 0x0b, 0, 0, self.number, 0, 0, 0]
    }

    pub fn report_descriptor_length(self, configuration: &[u8]) -> Option<u16> {
        let mut descriptors = configuration;
        let mut interface = false;
        while let Some(&length) = descriptors.first() {
            let length = usize::from(length);
            if !(2..=descriptors.len()).contains(&length) {
                return None;
            }
            let (descriptor, remaining) = descriptors.split_at(length);
            descriptors = remaining;
            match descriptor {
                [9, 4, number, alternate, ..] => {
                    interface = *number == self.number && *alternate == 0;
                }
                [_, 4, ..] => interface = false,
                [_, 0x21, _, _, _, count, classes @ ..] if interface => {
                    if classes.len() != usize::from(*count) * 3 {
                        return None;
                    }
                    return classes.as_chunks::<3>().0.iter().find_map(|class| {
                        (class[0] == 0x22).then(|| u16::from_le_bytes([class[1], class[2]]))
                    });
                }
                _ => {}
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BootInterfaces {
    pub keyboard: Option<BootInterface>,
    pub mouse: Option<BootInterface>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MalformedConfiguration;

impl BootInterfaces {
    /// Select boot interfaces from a configuration. The transport enforces
    /// speed-specific packet limits, issues SET_PROTOCOL(0) and polls endpoints.
    pub fn select(configuration: &[u8]) -> Result<Self, MalformedConfiguration> {
        let [9, 2, lo, hi, _, _, _, _, _, descriptors @ ..] = configuration else {
            return Err(MalformedConfiguration);
        };
        if usize::from(u16::from_le_bytes([*lo, *hi])) != configuration.len() {
            return Err(MalformedConfiguration);
        }
        let mut descriptors = descriptors;
        let mut selected = Self::default();
        let mut candidate = None;
        while !descriptors.is_empty() {
            let length = usize::from(descriptors[0]);
            if length < 2 || length > descriptors.len() {
                return Err(MalformedConfiguration);
            }
            let (descriptor, remaining) = descriptors.split_at(length);
            descriptors = remaining;
            match descriptor {
                [9, 4, number, 0, _, 3, 1, id @ (1 | 2), _] => {
                    let protocol = if *id == 1 {
                        Protocol::Keyboard
                    } else {
                        Protocol::Mouse
                    };
                    candidate = Some((*number, protocol));
                }
                [_, 4, ..] => candidate = None,
                [7, 5, address, 3, size, 0, interval] => {
                    let Some((number, protocol)) = candidate else {
                        continue;
                    };
                    let minimum = match protocol {
                        Protocol::Keyboard => 8,
                        Protocol::Mouse => 3,
                    };
                    if !(0x81..=0x8f).contains(address)
                        || !(minimum..=64).contains(size)
                        || *interval == 0
                    {
                        continue;
                    }
                    let slot = match protocol {
                        Protocol::Keyboard => &mut selected.keyboard,
                        Protocol::Mouse => &mut selected.mouse,
                    };
                    slot.get_or_insert(BootInterface {
                        number,
                        protocol,
                        input_endpoint: *address,
                        packet_size: *size,
                        interval_ms: *interval,
                    });
                    candidate = None;
                }
                _ => {}
            }
        }
        Ok(selected)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Keyboard {
    pub modifiers: u8,
    pub keys: [u8; 6],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Mouse {
    pub buttons: u8,
    pub x: i8,
    pub y: i8,
    pub wheel: i8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Keyboard(Keyboard),
    Mouse(Mouse),
    MouseReset,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerEvent {
    Relative(Mouse),
    Resynchronize { buttons: u8 },
}

impl PointerEvent {
    /// Legacy KAGURA relative-pointer record. X and Y are sign-extended i16 LE.
    pub fn legacy_bytes(self) -> [u8; 7] {
        match self {
            Self::Relative(mouse) => {
                let [xl, xh] = i16::from(mouse.x).to_le_bytes();
                let [yl, yh] = i16::from(mouse.y).to_le_bytes();
                [0, mouse.buttons, xl, xh, yl, yh, mouse.wheel as u8]
            }
            Self::Resynchronize { buttons } => [1, buttons, 0, 0, 0, 0, 0],
        }
    }
}

/// Fixed 16-slot ring with 15 usable samples and legacy overflow semantics.
/// Use from one owner or serialize producers and consumers in the board layer.
#[derive(Default)]
pub struct MouseQueue {
    samples: [Mouse; 16],
    head: usize,
    tail: usize,
    buttons: u8,
    resynchronize: bool,
}

/// Latest keyboard state (with generation) plus the legacy mouse event ring.
#[derive(Default)]
pub struct Input {
    keyboard: Keyboard,
    generation: u32,
    mouse: MouseQueue,
}

impl Input {
    pub fn publish(&mut self, event: Event) {
        if let Event::Keyboard(state) = event {
            self.keyboard = state;
            self.generation = self.generation.wrapping_add(1) & 0x7fff_ffff;
        } else {
            self.mouse.push(event);
        }
    }

    pub fn read(&mut self, selector: u32) -> Option<i32> {
        let keys = self.keyboard.keys;
        let pack = |a, b, c| i32::from_le_bytes([a, b, c, 0]);
        match selector {
            0 => Some(self.generation as i32),
            1 => Some(pack(self.keyboard.modifiers, keys[0], keys[1])),
            2 => Some(pack(keys[2], keys[3], keys[4])),
            3 => Some(i32::from(keys[5])),
            4 => Some(match self.mouse.pop() {
                None => 0,
                Some(PointerEvent::Relative(mouse)) => {
                    (1 << 27)
                        | (i32::from(mouse.buttons) << 24)
                        | pack(mouse.x as u8, mouse.y as u8, mouse.wheel as u8)
                }
                Some(PointerEvent::Resynchronize { buttons }) => {
                    (2 << 27) | (i32::from(buttons) << 24)
                }
            }),
            _ => None,
        }
    }
}

impl MouseQueue {
    pub fn push(&mut self, event: Event) {
        match event {
            Event::Keyboard(_) => {}
            Event::MouseReset => {
                self.head = self.tail;
                self.buttons = 0;
                self.resynchronize = true;
            }
            Event::Mouse(mouse) => {
                let next = (self.tail + 1) % self.samples.len();
                self.buttons = mouse.buttons;
                if self.resynchronize || next == self.head {
                    self.head = self.tail;
                    self.resynchronize = true;
                } else {
                    self.samples[self.tail] = mouse;
                    self.tail = next;
                }
            }
        }
    }

    pub fn pop(&mut self) -> Option<PointerEvent> {
        if self.resynchronize {
            self.resynchronize = false;
            return Some(PointerEvent::Resynchronize {
                buttons: self.buttons,
            });
        }
        if self.head == self.tail {
            return None;
        }
        let result = self.samples[self.head];
        self.head = (self.head + 1) % self.samples.len();
        Some(PointerEvent::Relative(result))
    }
}

#[derive(Default)]
pub struct Host {
    keyboard: Option<Address>,
    mouse: Option<Address>,
    buttons: u8,
}

impl Host {
    /// Call after the transport has selected boot protocol and started polling.
    pub fn attach(&mut self, address: Address, protocol: Protocol) -> Option<Event> {
        if !(1..=127).contains(&address.device)
            || self.keyboard == Some(address)
            || self.mouse == Some(address)
        {
            return None;
        }
        match protocol {
            Protocol::Keyboard if self.keyboard.is_none() => {
                self.keyboard = Some(address);
                Some(Event::Keyboard(Keyboard::default()))
            }
            Protocol::Mouse if self.mouse.is_none() => {
                self.mouse = Some(address);
                self.buttons = 0;
                Some(Event::MouseReset)
            }
            _ => None,
        }
    }

    /// Supply disconnect and terminal polling failures through the same path.
    pub fn detach(&mut self, address: Address) -> Option<Event> {
        if self.keyboard == Some(address) {
            self.keyboard = None;
            return Some(Event::Keyboard(Keyboard::default()));
        }
        if self.mouse == Some(address) {
            self.mouse = None;
            self.buttons = 0;
            return Some(Event::MouseReset);
        }
        None
    }

    pub fn report(&mut self, address: Address, bytes: &[u8]) -> Option<Event> {
        if self.keyboard == Some(address) {
            let modifiers = *bytes.first()?;
            let keys: [u8; 6] = bytes.get(2..8)?.try_into().ok()?;
            return (!keys.contains(&1)).then_some(Event::Keyboard(Keyboard { modifiers, keys }));
        }
        if self.mouse == Some(address) {
            let [buttons, x, y, tail @ ..] = bytes else {
                return None;
            };
            let sample = Mouse {
                buttons: buttons & 7,
                x: *x as i8,
                y: *y as i8,
                wheel: tail.first().copied().unwrap_or(0) as i8,
            };
            let changed = self.buttons != sample.buttons;
            self.buttons = sample.buttons;
            if changed || sample.x != 0 || sample.y != 0 || sample.wheel != 0 {
                return Some(Event::Mouse(sample));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_hid_class_descriptor_scope_and_length() {
        let keyboard = BootInterface {
            number: 2,
            protocol: Protocol::Keyboard,
            input_endpoint: 0x81,
            packet_size: 8,
            interval_ms: 10,
        };
        let config = [
            9, 2, 27, 0, 1, 1, 0, 0x80, 50, 9, 4, 2, 0, 1, 3, 1, 1, 0, 9, 0x21, 0x11, 1, 0, 1,
            0x22, 63, 0,
        ];
        assert_eq!(keyboard.report_descriptor_length(&config), Some(63));
        assert_eq!(keyboard.report_descriptor_length(&config[..26]), None);
        let mut alternate = config;
        alternate[12] = 1;
        assert_eq!(keyboard.report_descriptor_length(&alternate), None);
        let mut bad_count = config;
        bad_count[23] = 2;
        assert_eq!(keyboard.report_descriptor_length(&bad_count), None);
    }

    #[test]
    fn ipc_delivers_keyboard_snapshot_and_mouse_events() {
        let mut input = Input::default();
        input.publish(Event::Keyboard(Keyboard {
            modifiers: 0x80,
            keys: [4, 5, 6, 7, 8, 9],
        }));
        input.publish(Event::Mouse(Mouse {
            buttons: 5,
            x: -2,
            y: 8,
            wheel: -3,
        }));
        assert_eq!(input.read(0), Some(1));
        assert_eq!(input.read(1), Some(0x05_04_80));
        assert_eq!(input.read(2), Some(0x08_07_06));
        assert_eq!(input.read(3), Some(9));
        assert_eq!(input.read(4), Some(0x0d_fd_08_fe));
        assert_eq!(input.read(4), Some(0));
        input.publish(Event::MouseReset);
        input.publish(Event::Keyboard(Keyboard::default()));
        assert_eq!(input.read(0), Some(2));
        assert_eq!(input.read(1), Some(0));
        assert_eq!(input.read(4), Some(0x1000_0000));
        assert_eq!(input.read(5), None);
    }

    #[test]
    fn selects_boot_interfaces_and_rejects_truncated_descriptors() {
        let config = [
            9, 2, 57, 0, 3, 1, 0, 0x80, 50, 9, 4, 1, 0, 1, 3, 0, 0, 0, // Non-boot HID.
            7, 5, 0x81, 3, 8, 0, 10, 9, 4, 2, 0, 1, 3, 1, 2, 0, 7, 5, 0x82, 3, 4, 0, 4, 9, 4, 3, 0,
            1, 3, 1, 1, 0, 7, 5, 0x83, 3, 8, 0, 8,
        ];
        let selected = BootInterfaces::select(&config).unwrap();
        assert_eq!(selected.mouse.unwrap().input_endpoint, 0x82);
        assert_eq!(selected.keyboard.unwrap().number, 3);
        assert_eq!(selected.keyboard.unwrap().interval_ms, 8);
        assert_eq!(
            selected.keyboard.unwrap().select_boot_protocol(),
            [0x21, 0x0b, 0, 0, 3, 0, 0, 0]
        );
        assert_eq!(
            BootInterfaces::select(&config[..56]),
            Err(MalformedConfiguration)
        );
        let mut invalid = config;
        invalid[50] = 8;
        assert_eq!(
            BootInterfaces::select(&invalid),
            Err(MalformedConfiguration)
        );
    }

    #[test]
    fn boot_reports_and_disconnect_match_legacy_shapes() {
        let keyboard = Address {
            device: 1,
            interface: 0,
        };
        let mouse = Address {
            device: 2,
            interface: 0,
        };
        let mut host = Host::default();
        let released = Some(Event::Keyboard(Keyboard::default()));
        assert_eq!(host.attach(keyboard, Protocol::Keyboard), released);
        assert_eq!(host.attach(mouse, Protocol::Mouse), Some(Event::MouseReset));
        assert_eq!(host.attach(keyboard, Protocol::Mouse), None);
        assert_eq!(host.report(keyboard, &[2, 0, 1, 0, 0, 0, 0, 0]), None);
        assert_eq!(host.report(keyboard, &[2, 0, 4]), None);
        assert_eq!(
            host.report(keyboard, &[2, 0, 4, 5, 0, 0, 0, 0]),
            Some(Event::Keyboard(Keyboard {
                modifiers: 2,
                keys: [4, 5, 0, 0, 0, 0]
            }))
        );
        assert_eq!(host.report(mouse, &[0, 0, 0]), None);
        assert_eq!(
            host.report(mouse, &[0xff, 0xff, 2, 0xfe]),
            Some(Event::Mouse(Mouse {
                buttons: 7,
                x: -1,
                y: 2,
                wheel: -2
            }))
        );
        assert_eq!(host.detach(keyboard), released);
        assert_eq!(host.report(keyboard, &[2, 0, 4, 0, 0, 0, 0, 0]), None);
        assert_eq!(host.attach(keyboard, Protocol::Keyboard), released);
        assert_eq!(host.detach(mouse), Some(Event::MouseReset));
    }

    #[test]
    fn reports_overflow_as_a_button_snapshot() {
        let mut queue = MouseQueue::default();
        for _ in 0..16 {
            queue.push(Event::Mouse(Mouse {
                buttons: 1,
                x: -2,
                y: 10,
                wheel: -5,
            }));
        }
        queue.push(Event::Mouse(Mouse {
            buttons: 2,
            ..Mouse::default()
        }));
        assert_eq!(queue.pop().unwrap().legacy_bytes(), [1, 2, 0, 0, 0, 0, 0]);
        assert_eq!(queue.pop(), None);
        queue.push(Event::Mouse(Mouse {
            buttons: 1,
            x: -2,
            y: 10,
            wheel: -5,
        }));
        assert_eq!(
            queue.pop().unwrap().legacy_bytes(),
            [0, 1, 254, 255, 10, 0, 251]
        );
        queue.push(Event::MouseReset);
        assert_eq!(queue.pop().unwrap().legacy_bytes(), [1, 0, 0, 0, 0, 0, 0]);
    }
}
