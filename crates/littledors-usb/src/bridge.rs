//! USB controller policy. The board owns the controller and applies frozen plans.

/// Bridge registration ABI. Payload is [major, minor, class, reserved].
pub const REGISTER_CLASS: u32 = 0x0005_0000;
/// USBHID.XSV IPC backend. Input is one little-endian u32 selector.
pub const READ_HID: u32 = 0x0005_0001;
pub const BRIDGE_MAJOR: u8 = 1;
pub const BRIDGE_MINOR: u8 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Class {
    HidHost = 1,
    CdcDevice = 2,
    MscDevice = 3,
}

impl Class {
    pub const fn registration(self) -> [u8; 4] {
        [BRIDGE_MAJOR, BRIDGE_MINOR, self as u8, 0]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Recovery,
    Normal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidRegistration,
    IncompatibleAbi,
    RecoveryOwned,
    Duplicate,
    Unavailable,
    Budget,
    TransitionInProgress,
    GenerationExhausted,
    StaleGeneration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Budget {
    /// Highest nonzero native endpoint number available.
    pub endpoint_limit: u8,
    /// Controller packet memory available to nonzero endpoints, in bytes.
    pub packet_bytes: u16,
    /// Board can provide a separate HID Host transport.
    pub hid_host: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CdcEndpoints {
    pub control_interface: u8,
    pub data_interface: u8,
    pub notification_in: u8,
    pub data_out: u8,
    pub data_in: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MscEndpoints {
    pub interface: u8,
    pub data_out: u8,
    pub data_in: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Plan {
    mode: Mode,
    hid_host: bool,
    cdc: Option<CdcEndpoints>,
    msc: Option<MscEndpoints>,
}

impl Plan {
    pub fn mode(self) -> Mode {
        self.mode
    }

    pub fn hid_host(self) -> bool {
        self.hid_host
    }

    pub fn cdc(self) -> Option<CdcEndpoints> {
        self.cdc
    }

    pub fn msc(self) -> Option<MscEndpoints> {
        self.msc
    }

    pub fn packet_bytes(self) -> u16 {
        let directions = u16::from(self.cdc.is_some()) * 3 + u16::from(self.msc.is_some()) * 2;
        directions * 64
    }

    /// Full-speed configuration descriptor. The controller owns standard USB
    /// requests and device identity. An HID-only plan leaves the Device port off.
    pub fn configuration(self, output: &mut [u8]) -> Result<usize, Error> {
        let interfaces = u8::from(self.cdc.is_some()) * 2 + u8::from(self.msc.is_some());
        if interfaces == 0 {
            return Ok(0);
        }
        let length =
            9 + 66 * usize::from(self.cdc.is_some()) + 23 * usize::from(self.msc.is_some());
        let output = output.get_mut(..length).ok_or(Error::Budget)?;
        let [length_low, length_high] = (length as u16).to_le_bytes();
        output[..9].copy_from_slice(&[9, 2, length_low, length_high, interfaces, 1, 0, 0x80, 50]);
        let mut cursor = 9;
        if let Some(cdc) = self.cdc {
            let control = cdc.control_interface;
            let data = cdc.data_interface;
            let descriptors = [
                8,
                11,
                control,
                2,
                2,
                2,
                0,
                0, // interface association
                9,
                4,
                control,
                0,
                1,
                2,
                2,
                0,
                0, // control interface
                5,
                0x24,
                0,
                0x10,
                0x01, // CDC header
                5,
                0x24,
                1,
                0,
                data, // call management
                4,
                0x24,
                2,
                0x02, // ACM line requests and serial state
                5,
                0x24,
                6,
                control,
                data, // union
                7,
                5,
                cdc.notification_in,
                3,
                8,
                0,
                16, // notification endpoint
                9,
                4,
                data,
                0,
                2,
                0x0a,
                0,
                0,
                0, // data interface
                7,
                5,
                cdc.data_out,
                2,
                64,
                0,
                0,
                7,
                5,
                cdc.data_in,
                2,
                64,
                0,
                0,
            ];
            output[cursor..cursor + descriptors.len()].copy_from_slice(&descriptors);
            cursor += descriptors.len();
        }
        if let Some(msc) = self.msc {
            let descriptors = [
                9,
                4,
                msc.interface,
                0,
                2,
                8,
                6,
                0x50,
                0,
                7,
                5,
                msc.data_out,
                2,
                64,
                0,
                0,
                7,
                5,
                msc.data_in,
                2,
                64,
                0,
                0,
            ];
            output[cursor..].copy_from_slice(&descriptors);
        }
        Ok(length)
    }
}

#[derive(Clone)]
pub struct Registry {
    mode: Mode,
    budget: Budget,
    classes: u8,
}

impl Registry {
    pub fn new(mode: Mode, budget: Budget) -> Self {
        Self {
            mode,
            budget,
            classes: 0,
        }
    }

    /// Called during staged boot from the API dispatch table.
    pub fn register(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if self.mode == Mode::Recovery {
            return Err(Error::RecoveryOwned);
        }
        let [major, minor, class, 0] = *bytes else {
            return Err(Error::InvalidRegistration);
        };
        // Handle ABI 1.0 explicitly. Extend this match when new fields are introduced.
        if (major, minor) != (BRIDGE_MAJOR, BRIDGE_MINOR) {
            return Err(Error::IncompatibleAbi);
        }
        let bit = match class {
            1 if !self.budget.hid_host => return Err(Error::Unavailable),
            1..=3 => 1 << class,
            _ => return Err(Error::InvalidRegistration),
        };
        if self.classes & bit != 0 {
            return Err(Error::Duplicate);
        }
        self.plan_for(self.classes | bit)?;
        self.classes |= bit;
        Ok(())
    }

    pub fn freeze(self) -> Result<Plan, Error> {
        self.plan_for(self.classes)
    }

    fn plan_for(&self, classes: u8) -> Result<Plan, Error> {
        let has = |class: Class| classes & (1 << class as u8) != 0;
        let cdc = (self.mode == Mode::Recovery || has(Class::CdcDevice)).then_some(CdcEndpoints {
            control_interface: 0,
            data_interface: 1,
            notification_in: 0x81,
            data_out: 0x02,
            data_in: 0x82,
        });
        let msc = has(Class::MscDevice).then(|| {
            let ep = if cdc.is_some() { 3 } else { 1 };
            MscEndpoints {
                interface: if cdc.is_some() { 2 } else { 0 },
                data_out: ep,
                data_in: ep | 0x80,
            }
        });
        let highest = msc.map_or(u8::from(cdc.is_some()) * 2, |eps| eps.data_out);
        let plan = Plan {
            mode: self.mode,
            hid_host: has(Class::HidHost),
            cdc,
            msc,
        };
        if highest > self.budget.endpoint_limit.min(15)
            || plan.packet_bytes() > self.budget.packet_bytes
        {
            return Err(Error::Budget);
        }
        Ok(plan)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reenumerate {
    pub generation: u32,
    pub plan: Plan,
}

#[derive(Default)]
pub struct Controller {
    active: Option<Plan>,
    staged: Option<Reenumerate>,
    generation: u32,
}

impl Controller {
    pub fn active(&self) -> Option<Plan> {
        self.active
    }

    pub fn stage(&mut self, plan: Plan) -> Result<Option<Reenumerate>, Error> {
        if self.staged.is_some() {
            return Err(Error::TransitionInProgress);
        }
        if self.active == Some(plan) {
            return Ok(None);
        }
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or(Error::GenerationExhausted)?;
        let request = Reenumerate {
            generation: self.generation,
            plan,
        };
        self.staged = Some(request);
        Ok(Some(request))
    }

    /// Call after disconnect, endpoint teardown and application of the new plan.
    /// A failed transport application leaves the Device port disabled.
    pub fn complete(&mut self, generation: u32, success: bool) -> Result<(), Error> {
        let request = self
            .staged
            .filter(|stage| stage.generation == generation)
            .ok_or(Error::StaleGeneration)?;
        self.active = success.then_some(request.plan);
        self.staged = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Budget = Budget {
        endpoint_limit: 15,
        packet_bytes: 320,
        hid_host: true,
    };

    #[test]
    fn stable_full_speed_composite_layout_and_reset() {
        let mut registry = Registry::new(Mode::Normal, FULL);
        for class in [Class::MscDevice, Class::HidHost, Class::CdcDevice] {
            registry.register(&class.registration()).unwrap();
        }
        let plan = registry.freeze().unwrap();
        assert!(plan.hid_host());
        assert_eq!(plan.packet_bytes(), 320);
        let mut descriptors = [0; 98];
        assert_eq!(plan.configuration(&mut descriptors), Ok(98));
        assert_eq!(descriptors[..9], [9, 2, 98, 0, 3, 1, 0, 0x80, 50]);
        let mut cursor = 0;
        let mut endpoint_bits = 0u32;
        let mut count = 0;
        while cursor < descriptors.len() {
            let length = usize::from(descriptors[cursor]);
            assert!(length > 1 && cursor + length <= descriptors.len());
            if descriptors[cursor + 1] == 5 {
                let address = descriptors[cursor + 2];
                let bit = 1 << (address & 0x0f | address >> 3 & 0x10);
                assert_eq!(endpoint_bits & bit, 0);
                endpoint_bits |= bit;
                count += 1;
            }
            cursor += length;
        }
        assert_eq!(count, 5);
        assert_eq!(plan.configuration(&mut [0; 97]), Err(Error::Budget));
        let mut device = Controller::default();
        let request = device.stage(plan).unwrap().unwrap();
        assert_eq!(device.stage(plan), Err(Error::TransitionInProgress));
        assert_eq!(
            device.complete(request.generation + 1, true),
            Err(Error::StaleGeneration)
        );
        device.complete(request.generation, true).unwrap();
        assert_eq!(device.stage(plan), Ok(None));
        let recovery = Registry::new(Mode::Recovery, FULL).freeze().unwrap();
        let request = device.stage(recovery).unwrap().unwrap();
        device.complete(request.generation, false).unwrap();
        assert_eq!(device.active(), None);
    }

    #[test]
    fn invalid_registration_keeps_existing_configuration() {
        let mut registry = Registry::new(
            Mode::Normal,
            Budget {
                packet_bytes: 192,
                hid_host: false,
                ..FULL
            },
        );
        assert_eq!(
            registry.register(&[1, 1, 2, 0]),
            Err(Error::IncompatibleAbi)
        );
        assert_eq!(
            registry.register(&Class::HidHost.registration()),
            Err(Error::Unavailable)
        );
        registry.register(&Class::CdcDevice.registration()).unwrap();
        assert_eq!(
            registry.register(&Class::CdcDevice.registration()),
            Err(Error::Duplicate)
        );
        assert_eq!(
            registry.register(&Class::MscDevice.registration()),
            Err(Error::Budget)
        );
        assert!(registry.freeze().unwrap().msc().is_none());
        let mut recovery = Registry::new(Mode::Recovery, FULL);
        assert_eq!(
            recovery.register(&Class::CdcDevice.registration()),
            Err(Error::RecoveryOwned)
        );
        assert!(recovery.freeze().unwrap().cdc().is_some());
    }
}
