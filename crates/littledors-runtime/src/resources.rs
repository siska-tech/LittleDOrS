//! Logical reservations. The board retains its HAL drivers and peripheral policy.

use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, resource::*};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Id(pub u8, pub u8);

impl Id {
    fn conflicts(self, other: Self) -> bool {
        fn parent_matches(parent: Id, child: Id) -> bool {
            parent.0 == PIO
                && match child.0 {
                    PIO_SM => parent.1 == child.1 / 4,
                    PIO_INSTRUCTIONS => parent.1 == child.1,
                    _ => false,
                }
        }
        self == other || parent_matches(self, other) || parent_matches(other, self)
    }
}

/// The board supplies an ordered resource list from dependencies to consumers.
/// Preparation can fail after touching the current member. Quiesce must stop
/// producer access and drain pending completion before returning true.
/// Release is called only after all touched members are confirmed quiet.
pub trait CompositeDriver {
    fn prepare(&mut self, token: u32, id: Id) -> Result<(), i32>;
    fn quiesce(&mut self, token: u32, id: Id) -> bool;
    fn release(&mut self, token: u32, id: Id);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Legacy,
    Preparing,
    Active,
    Stopping,
    Quarantined,
}

#[derive(Clone, Copy)]
pub struct Capability {
    pub id: Id,
    /// Bitwise combination of supported ownership modes.
    pub modes: u8,
    /// Board policy allow-list, keyed by the active service ID. Empty allows any XSV.
    pub owners: &'static [u32],
}

#[derive(Clone, Copy)]
struct Lease {
    owner: u32,
    token: u32,
    id: Id,
    mode: u8,
    pinned: bool,
    logical: bool,
    phase: Phase,
}

pub struct Leases<const N: usize> {
    slots: [Option<Lease>; N],
    last_token: u32,
    disabled: bool,
}

impl<const N: usize> Leases<N> {
    pub const fn new() -> Self {
        Self {
            slots: [None; N],
            last_token: 0,
            disabled: false,
        }
    }

    pub fn holds(&self, owner: u32, id: Id) -> bool {
        !self.disabled
            && self
                .slots
                .iter()
                .flatten()
                .any(|lease| lease.owner == owner && lease.id == id && lease.phase == Phase::Legacy)
    }

    /// The caller supplies a validated logical binding. All members share the
    /// first new token, so a caller can only release the whole binding.
    pub fn acquire_binding(&mut self, owner: u32, ids: &[Id], output: &mut [u8]) -> i32 {
        let [a, b, c, d] = output else {
            return INVALID;
        };
        match self.reserve_binding(owner, ids, Phase::Legacy) {
            Ok(token) => {
                [*a, *b, *c, *d] = token.to_le_bytes();
                0
            }
            Err(error) => error,
        }
    }

    fn reserve_binding(&mut self, owner: u32, ids: &[Id], phase: Phase) -> Result<u32, i32> {
        if self.disabled {
            return Err(BUSY);
        }
        if owner == 0 || ids.is_empty() || ids.len() > N {
            return Err(INVALID);
        }
        if self.slots.iter().filter(|slot| slot.is_none()).count() < ids.len() {
            return Err(NO_RESOURCE);
        }
        let token = self.last_token.checked_add(1).ok_or(NO_RESOURCE)?;
        for (index, &id) in ids.iter().enumerate() {
            if ids[..index].iter().any(|&other| id.conflicts(other)) {
                return Err(INVALID);
            }
            if self
                .slots
                .iter()
                .flatten()
                .any(|lease| id.conflicts(lease.id))
            {
                return Err(BUSY);
            }
        }
        for (slot, &id) in self.slots.iter_mut().filter(|slot| slot.is_none()).zip(ids) {
            *slot = Some(Lease {
                owner,
                token,
                id,
                mode: EXCLUSIVE,
                pinned: false,
                logical: true,
                phase,
            });
        }
        self.last_token = token;
        Ok(token)
    }

    /// Acquire board-approved, exclusive member reservations as one generation.
    /// Conflicts are checked before touching a peripheral. Callbacks must not
    /// reenter this lease manager.
    pub fn acquire_composite(
        &mut self,
        catalog: &[Capability],
        owner: u32,
        ids: &[Id],
        driver: &mut impl CompositeDriver,
    ) -> Result<u32, i32> {
        if ids.len() > N {
            return Err(INVALID);
        }
        if ids.iter().any(|&id| {
            !catalog.iter().any(|cap| {
                cap.id == id
                    && cap.modes & EXCLUSIVE != 0
                    && (cap.owners.is_empty() || cap.owners.contains(&owner))
            })
        }) {
            return Err(NO_RESOURCE);
        }
        let token = self.reserve_binding(owner, ids, Phase::Preparing)?;
        for (index, &id) in ids.iter().enumerate() {
            if let Err(error) = driver.prepare(token, id) {
                let touched = ids[..=index].iter().rev().copied();
                return if self.quiesce_composite(token, touched, driver) {
                    Err(error)
                } else {
                    Err(BUSY)
                };
            }
        }
        self.set_phase(token, Phase::Active);
        Ok(token)
    }

    /// Teardown is reverse dependency order. Stop on the first non-quiet
    /// consumer, retaining the complete reservation and revoking its token.
    pub fn stop_composite(
        &mut self,
        owner: u32,
        token: u32,
        driver: &mut impl CompositeDriver,
    ) -> i32 {
        if self.disabled {
            return BUSY;
        }
        if self.composite_claims(owner, token).next().is_none() {
            return INVALID;
        }
        self.set_phase(token, Phase::Stopping);
        let quiet = self
            .slots
            .iter()
            .rev()
            .flatten()
            .filter(|lease| lease.token == token)
            .all(|lease| driver.quiesce(token, lease.id));
        if !quiet {
            self.set_phase(token, Phase::Quarantined);
            return BUSY;
        }
        for lease in self
            .slots
            .iter()
            .rev()
            .flatten()
            .filter(|lease| lease.token == token)
        {
            driver.release(token, lease.id);
        }
        self.clear_composite(token);
        0
    }

    pub fn composite_claims(&self, owner: u32, token: u32) -> impl Iterator<Item = Id> + '_ {
        self.slots
            .iter()
            .flatten()
            .filter(move |lease| {
                !self.disabled
                    && lease.owner == owner
                    && lease.token == token
                    && lease.phase == Phase::Active
            })
            .map(|lease| lease.id)
    }

    fn quiesce_composite(
        &mut self,
        token: u32,
        members: impl Iterator<Item = Id> + Clone,
        driver: &mut impl CompositeDriver,
    ) -> bool {
        if !members.clone().all(|id| driver.quiesce(token, id)) {
            self.set_phase(token, Phase::Quarantined);
            return false;
        }
        for id in members {
            driver.release(token, id);
        }
        self.clear_composite(token);
        true
    }

    fn set_phase(&mut self, token: u32, phase: Phase) {
        for lease in self
            .slots
            .iter_mut()
            .flatten()
            .filter(|lease| lease.token == token)
        {
            lease.phase = phase;
        }
    }

    fn clear_composite(&mut self, token: u32) {
        for slot in &mut self.slots {
            if slot.is_some_and(|lease| lease.token == token) {
                *slot = None;
            }
        }
    }

    pub fn binding_gpio(&self, owner: u32, token: u32) -> Option<u8> {
        let mut claims = self.binding_claims(owner, token);
        let Id(GPIO, pin) = claims.next()? else {
            return None;
        };
        claims.next().is_none().then_some(pin)
    }

    pub fn binding_claims(&self, owner: u32, token: u32) -> impl Iterator<Item = Id> + '_ {
        self.slots
            .iter()
            .flatten()
            .filter(move |lease| {
                !self.disabled
                    && lease.phase == Phase::Legacy
                    && lease.logical
                    && lease.owner == owner
                    && lease.token == token
            })
            .map(|lease| lease.id)
    }

    pub fn bindings(&self, kind: u8) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.slots.iter().flatten().filter_map(move |lease| {
            (lease.phase == Phase::Legacy && lease.logical && lease.id.0 == kind)
                .then_some((lease.owner, lease.token))
        })
    }

    pub fn release_binding(&mut self, owner: u32, token: u32) -> i32 {
        if self.disabled {
            return BUSY;
        }
        let mut result = INVALID;
        for slot in &mut self.slots {
            if slot.is_some_and(|lease| {
                lease.phase == Phase::Legacy
                    && lease.logical
                    && lease.owner == owner
                    && lease.token == token
            }) {
                *slot = None;
                result = 0;
            }
        }
        result
    }

    pub fn owner_gpios(&self, owner: u32) -> impl Iterator<Item = u8> + '_ {
        self.slots.iter().flatten().filter_map(move |lease| {
            (lease.owner == owner)
                .then(|| self.binding_gpio(owner, lease.token))
                .flatten()
        })
    }

    /// Only the synchronous logical devices can be torn down after a module
    /// failure without waiting for driver-specific shutdown.
    pub fn retire_bindings(&mut self, owner: u32) -> bool {
        self.retire_owner(owner, true)
    }

    pub fn active_binding_gpios(&self) -> impl Iterator<Item = u8> + '_ {
        self.slots
            .iter()
            .flatten()
            .filter_map(|lease| self.binding_gpio(lease.owner, lease.token))
    }

    pub fn retire(&mut self, owner: u32) -> bool {
        self.retire_owner(owner, false)
    }

    fn retire_owner(&mut self, owner: u32, logical_only: bool) -> bool {
        let mut quiet = true;
        for slot in &mut self.slots {
            let Some(lease) = slot.as_mut().filter(|lease| lease.owner == owner) else {
                continue;
            };
            if lease.phase != Phase::Legacy {
                // Owner failure without a driver cannot prove bus-master quiescence.
                lease.phase = Phase::Quarantined;
                quiet = false;
            } else if lease.logical || !logical_only {
                *slot = None;
            }
        }
        quiet
    }

    /// Hold a driver reservation until its owner's teardown completes.
    pub fn pin(&mut self, owner: u32, id: Id) {
        for lease in self.slots.iter_mut().flatten() {
            if lease.phase == Phase::Legacy && lease.owner == owner && lease.id == id {
                lease.pinned = true;
            }
        }
    }

    pub fn retire_pinned(&mut self, owner: u32, ids: &[Id]) {
        for slot in &mut self.slots {
            if slot.is_some_and(|lease| {
                lease.phase == Phase::Legacy
                    && lease.owner == owner
                    && lease.pinned
                    && ids.contains(&lease.id)
            }) {
                *slot = None;
            }
        }
    }

    /// Keep the reservations quarantined until reboot and invalidate all tokens.
    pub fn disable(&mut self) {
        self.disabled = true;
    }

    pub fn dispatch(
        &mut self,
        catalog: &[Capability],
        owner: u32,
        operation: u32,
        input: &[u8],
        output: &mut [u8],
    ) -> i32 {
        if self.disabled {
            return BUSY;
        }
        if owner == 0 || input.len() < 2 {
            return INVALID;
        }
        if input[..2] != VERSION {
            return UNSUPPORTED;
        }
        match (operation, &input[2..], output) {
            (DISCOVER, [kind, index], [modes]) => {
                let Some(capability) = catalog.iter().find(|item| {
                    item.id == Id(*kind, *index)
                        && (item.owners.is_empty() || item.owners.contains(&owner))
                }) else {
                    return NO_RESOURCE;
                };
                *modes = capability.modes;
                0
            }
            (ACQUIRE, requests, tokens) => self.acquire(catalog, owner, requests, tokens),
            (RELEASE | VALIDATE, [a, b, c, d], []) => {
                let token = u32::from_le_bytes([*a, *b, *c, *d]);
                let Some(slot) = self.slots.iter_mut().find(|slot| {
                    slot.is_some_and(|lease| {
                        !lease.logical && lease.owner == owner && lease.token == token
                    })
                }) else {
                    return INVALID;
                };
                if operation == RELEASE {
                    if slot.is_some_and(|lease| lease.pinned) {
                        return BUSY;
                    }
                    *slot = None;
                }
                0
            }
            _ => INVALID,
        }
    }

    fn acquire(
        &mut self,
        catalog: &[Capability],
        owner: u32,
        requests: &[u8],
        tokens: &mut [u8],
    ) -> i32 {
        let (requests, trailing_request) = requests.as_chunks::<3>();
        let (tokens, trailing_token) = tokens.as_chunks_mut::<4>();
        let count = requests.len();
        if count == 0
            || count > N
            || !trailing_request.is_empty()
            || !trailing_token.is_empty()
            || tokens.len() != count
        {
            return INVALID;
        }
        if self.slots.iter().filter(|slot| slot.is_none()).count() < count
            || self.last_token.checked_add(count as u32).is_none()
        {
            return NO_RESOURCE;
        }
        for (index, request) in requests.iter().enumerate() {
            let id = Id(request[0], request[1]);
            let mode = request[2];
            if !matches!(mode, EXCLUSIVE | SHARED)
                || requests[..index]
                    .iter()
                    .any(|previous| id.conflicts(Id(previous[0], previous[1])))
            {
                return INVALID;
            }
            if !catalog.iter().any(|item| {
                item.id == id
                    && item.modes & mode != 0
                    && (item.owners.is_empty() || item.owners.contains(&owner))
            }) {
                return NO_RESOURCE;
            }
            if self.slots.iter().flatten().any(|lease| {
                lease.id.conflicts(id)
                    && (lease.id != id
                        || lease.owner == owner
                        || lease.mode != SHARED
                        || mode != SHARED)
            }) {
                return BUSY;
            }
        }
        let free = self.slots.iter_mut().filter(|slot| slot.is_none());
        for ((slot, request), token) in free.zip(requests).zip(tokens) {
            self.last_token += 1;
            token.copy_from_slice(&self.last_token.to_le_bytes());
            *slot = Some(Lease {
                owner,
                token: self.last_token,
                id: Id(request[0], request[1]),
                mode: request[2],
                pinned: false,
                logical: false,
                phase: Phase::Legacy,
            });
        }
        0
    }
}

impl<const N: usize> Default for Leases<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl<const N: usize> Leases<N> {
    /// Read-only observation for the host power contract. Include retained
    /// reservations even if their tokens can no longer be used by an owner.
    pub(crate) fn power_constraints(&self) -> crate::power::Constraints {
        use crate::power::{Constraint, Constraints};
        let mut required = Constraints::default();
        for lease in self.slots.iter().flatten() {
            if self.disabled || !matches!(lease.phase, Phase::Legacy | Phase::Active) {
                required.insert(Constraint::Uncertain);
            }
            let constraint = match lease.id.0 {
                DMA => Constraint::Dma,
                PIO | PIO_SM | PIO_INSTRUCTIONS => Constraint::Pio,
                USB => Constraint::Usb,
                UART => Constraint::Serial,
                _ => continue,
            };
            required.insert(constraint);
        }
        required
    }
}
