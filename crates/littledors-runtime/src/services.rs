use littledors_sdk::{DEINIT, EVENT, INIT, IPC, START, STOP};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    pub id: u32,
    pub version: u8,
    pub resources: u32,
    pub dependency: Option<(u32, u8)>,
    pub timer_period: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Capacity,
    Duplicate,
    ResourceConflict,
    Dependency,
    Disabled,
    Call(i32),
    Shutdown(i32),
}

#[derive(Clone, Copy)]
struct Running {
    service: Service,
    deadline: Option<u64>,
}

pub struct Registry<const N: usize> {
    running: [Option<Running>; N],
    count: usize,
    failed: bool,
}

impl<const N: usize> Default for Registry<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Registry<N> {
    pub const fn new() -> Self {
        Self {
            running: [None; N],
            count: 0,
            failed: false,
        }
    }

    pub fn services(&self) -> impl Iterator<Item = Service> + '_ {
        self.running[..self.count]
            .iter()
            .flatten()
            .map(|slot| slot.service)
    }

    pub fn discover(&self, id: u32, version: u8) -> Option<Service> {
        if self.failed {
            return None;
        }
        self.services()
            .find(|item| item.id == id && item.version >= version)
    }

    pub fn start(
        &mut self,
        definitions: &[Service],
        now: u64,
        mut dispatch: impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<(), Error> {
        if self.failed || self.count != 0 {
            return Err(Error::Disabled);
        }
        if definitions.len() > N {
            return Err(Error::Capacity);
        }
        let mut resources = 0;
        for (index, service) in definitions.iter().enumerate() {
            if service.id == 0
                || definitions[..index]
                    .iter()
                    .any(|item| item.id == service.id)
            {
                return Err(Error::Duplicate);
            }
            if resources & service.resources != 0 {
                return Err(Error::ResourceConflict);
            }
            resources |= service.resources;
        }
        // Resolve before calling native code, including version mismatches and cycles.
        let mut order: [Option<Service>; N] = [None; N];
        for index in 0..definitions.len() {
            order[index] = definitions.iter().copied().find(|candidate| {
                !order[..index].contains(&Some(*candidate))
                    && candidate.dependency.is_none_or(|(id, version)| {
                        order[..index]
                            .iter()
                            .flatten()
                            .any(|item| item.id == id && item.version >= version)
                    })
            });
            if order[index].is_none() {
                return Err(Error::Dependency);
            }
        }
        for service in order.into_iter().flatten() {
            if let Err(error) = self.launch(service, now, &mut dispatch) {
                if matches!(error, Error::Shutdown(_)) {
                    return Err(error);
                }
                self.rollback(&mut dispatch)?;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Start a separately authorized optional service after its dependencies
    /// have started. A clean INIT/START rejection keeps earlier entries live.
    pub fn append(
        &mut self,
        service: Service,
        now: u64,
        mut dispatch: impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Disabled);
        }
        if self.count == N {
            return Err(Error::Capacity);
        }
        if service.id == 0 || self.services().any(|item| item.id == service.id) {
            return Err(Error::Duplicate);
        }
        if self.services().any(|item| item.resources & service.resources != 0) {
            return Err(Error::ResourceConflict);
        }
        if service.dependency.is_some_and(|(id, version)| self.discover(id, version).is_none()) {
            return Err(Error::Dependency);
        }
        self.launch(service, now, &mut dispatch)
    }

    fn launch(
        &mut self,
        service: Service,
        now: u64,
        dispatch: &mut impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<(), Error> {
        let init = dispatch(service.id, INIT, 0);
        let start = if init == 0 { dispatch(service.id, START, 0) } else { 0 };
        if init != 0 || start != 0 {
            let stop = if init == 0 { dispatch(service.id, STOP, 0) } else { 0 };
            let cleanup = if stop == 0 { dispatch(service.id, DEINIT, 0) } else { stop };
            if cleanup != 0 {
                self.failed = true;
                return Err(Error::Shutdown(cleanup));
            }
            return Err(Error::Call(if init != 0 { init } else { start }));
        }
        self.running[self.count] = Some(Running {
            service,
            deadline: (service.timer_period != 0)
                .then(|| now.saturating_add(u64::from(service.timer_period))),
        });
        self.count += 1;
        Ok(())
    }

    fn rollback(&mut self, dispatch: &mut impl FnMut(u32, u32, u32) -> i32) -> Result<(), Error> {
        while self.count != 0 {
            let service = self.running[self.count - 1].unwrap().service;
            for operation in [STOP, DEINIT] {
                let result = dispatch(service.id, operation, 0);
                if result != 0 {
                    self.failed = true;
                    return Err(Error::Shutdown(result));
                }
            }
            self.count -= 1;
            self.running[self.count] = None;
        }
        Ok(())
    }

    pub fn stop(&mut self, mut dispatch: impl FnMut(u32, u32, u32) -> i32) -> Result<(), Error> {
        self.rollback(&mut dispatch)
    }

    pub fn call(
        &self,
        id: u32,
        version: u8,
        argument: u32,
        mut dispatch: impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<i32, Error> {
        self.discover(id, version).ok_or(Error::Dependency)?;
        let result = dispatch(id, IPC, argument);
        if result < 0 {
            Err(Error::Call(result))
        } else {
            Ok(result)
        }
    }

    pub fn event(
        &mut self,
        id: u32,
        argument: u32,
        mut dispatch: impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<(), Error> {
        self.discover(id, 0).ok_or(Error::Dependency)?;
        let result = dispatch(id, EVENT, argument);
        if result != 0 {
            self.failed = true;
            return Err(Error::Call(result));
        }
        Ok(())
    }

    pub fn tick(
        &mut self,
        now: u64,
        mut dispatch: impl FnMut(u32, u32, u32) -> i32,
    ) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Disabled);
        }
        for slot in self.running[..self.count].iter_mut().flatten() {
            if let Some(deadline) = slot.deadline.filter(|&deadline| deadline <= now) {
                let period = u64::from(slot.service.timer_period);
                // Coalesce missed periods. On clock overflow, retire the timer.
                slot.deadline = now.checked_add(period - (now - deadline) % period);
                let result = dispatch(slot.service.id, EVENT, 0);
                if result != 0 {
                    self.failed = true;
                    return Err(Error::Call(result));
                }
            }
        }
        Ok(())
    }
}
