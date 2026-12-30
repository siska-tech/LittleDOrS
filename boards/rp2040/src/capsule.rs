use littledors_runtime::{
    COMPRESSED_MAGIC, COMPRESSED_PREFIX, Error, HEADER, Kind, LoadPlan, Loaded,
};
use littledors_storage::{FileId, Vfs, VfsError};

pub struct Capsule<'a> {
    vfs: &'a mut Vfs<'static>,
    file: Option<FileId>,
    header: [u8; HEADER],
    encoded: Option<usize>,
    #[cfg(feature = "stage1-upload")]
    packaged: bool,
    generation: u64,
    raw: Option<LoadPlan>,
    #[cfg(littledors_xip)]
    xip: Option<(usize, littledors_runtime::xip::Plan<'static>)>,
    pub plan: Placement,
}

pub struct Placement {
    pub base: u32,
    pub ram: usize,
    pub relocatable: bool,
}

#[cfg(all(littledors_xip, littledors_rp2350))]
pub const FLASH_BYTES: u32 = littledors_storage::flash_layout::PICO2_FLASH_BYTES;
// Explicit 4 MiB RP2040 board/model experiment.
#[cfg(all(littledors_xip, not(littledors_rp2350)))]
pub const FLASH_BYTES: u32 = littledors_runtime::xip::Window::RP2040_4MIB.flash_bytes;

#[cfg(littledors_xip)]
static XIP_LEASES: critical_section::Mutex<core::cell::RefCell<littledors_runtime::xip::Leases>> =
    critical_section::Mutex::new(core::cell::RefCell::new(
        littledors_runtime::xip::Leases::new(),
    ));

#[cfg(all(littledors_xip, feature = "heap-profile"))]
pub fn mapped_bytes() -> u32 {
    critical_section::with(|cs| XIP_LEASES.borrow_ref(cs).mapped_bytes())
}

#[cfg(littledors_xip)]
pub fn flash_inventory() -> (u32, u32, u32) {
    critical_section::with(|cs| XIP_LEASES.borrow_ref(cs).inventory())
}

#[cfg(littledors_xip)]
pub fn release_xip(image: Loaded, _kind: Kind) -> Result<(), Error> {
    retire_xip(image, true)
}

#[cfg(littledors_xip)]
pub fn retire_xip(image: Loaded, quiet: bool) -> Result<(), Error> {
    use littledors_runtime::xip::{FIRST_EXTENT, SLOT_BYTES};
    let Some(generation) = image.xip_generation() else {
        return Ok(());
    };
    let address = image.xip_extent().ok_or(Error::Address)?;
    let index = address.checked_sub(FIRST_EXTENT).ok_or(Error::Address)? / SLOT_BYTES;
    critical_section::with(|cs| {
        let mut leases = XIP_LEASES.borrow_ref_mut(cs);
        if quiet {
            leases.release(index as usize, generation)
        } else {
            leases.hold(index as usize, generation)
        }
    })
}

#[derive(Debug)]
pub enum Failure {
    Open(VfsError),
    Module(Error),
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Module(error)
    }
}

pub fn open<T>(
    path: &str,
    kind: Kind,
    action: impl FnOnce(&mut Capsule<'_>) -> Result<T, Error>,
) -> Result<T, Failure> {
    let mut action = Some(action);
    let mut answer = None;
    open_once(path, kind, #[cfg(feature = "stage1-upload")] None, &mut |capsule| {
        answer = Some(action.take().ok_or(Error::Format)?(capsule)?);
        Ok(())
    })?;
    answer.ok_or(Failure::Module(Error::Format))
}

#[inline(never)]
fn open_once(
    path: &str,
    kind: Kind,
    #[cfg(feature = "stage1-upload")] service: Option<&crate::sd_packages::Selection>,
    action: &mut dyn FnMut(&mut Capsule<'_>) -> Result<(), Error>,
) -> Result<(), Failure> {
    #[cfg(feature = "stage1-upload")]
    let package = if service.is_some() { None } else { crate::sd_packages::run_path(path, kind)? };
    crate::storage::with(|vfs| {
        #[cfg(feature = "stage1-upload")]
        let path = service.map(|service| service.staging()).unwrap_or_else(|| {
            package.as_ref().map_or(path, |package| package.staging())
        });
        let file = vfs.open_with_retry(path)?;
        let mut owned = Some(file);
        let mut header = [0; HEADER];
        let result = (|| {
            let generation = vfs.file_mount_generation(file).map_err(|_| Error::Read)?;
            let len = vfs.file_size(file).map_err(|_| Error::Read)?;
            #[cfg(feature = "stage1-upload")]
            let len = if let Some(service) = service {
                crate::sd_packages::open_service(vfs, file, service, len, generation)?
            } else if let Some(package) = &package {
                crate::sd_packages::open_sealed(vfs, file, package, len)?
            } else {
                len
            };
            if len < HEADER {
                return Err(Error::Format);
            }
            vfs.read_exact(file, &mut header).map_err(|_| Error::Read)?;
            #[cfg(littledors_xip)]
            if littledors_runtime::xip::is_descriptor(&header) {
                use littledors_runtime::xip;
                if len != HEADER {
                    return Err(Error::Format);
                }
                let (index, range) = xip::descriptor_extent(&header, kind, FLASH_BYTES)?;
                // The trusted Pico 2 profile maps CS0, and the slot is above LittleFS
                // and disjoint from every other fixed capsule. No Flash writers exist.
                let mapped = unsafe {
                    core::slice::from_raw_parts(
                        range.start as *const u8,
                        (range.end - range.start) as usize,
                    )
                };
                if mapped[..HEADER] != header {
                    return Err(Error::Integrity);
                }
                let xip = xip::Plan::inspect(mapped, range.start, FLASH_BYTES, kind)?;
                let plan = Placement {
                    base: xip.ram_base(),
                    ram: xip.ram_bytes(),
                    relocatable: xip.dynamic(),
                };
                vfs.close(file).map_err(|_| Error::Read)?;
                owned = None;
                return action(&mut Capsule {
                    vfs,
                    file: None,
                    header,
                    encoded: None,
                    #[cfg(feature = "stage1-upload")]
                    packaged: false,
                    generation,
                    raw: None,
                    xip: Some((index, xip)),
                    plan,
                });
            }

            let (plan, encoded) = if header.starts_with(COMPRESSED_MAGIC) {
                let prefix: [u8; COMPRESSED_PREFIX] = header[..COMPRESSED_PREFIX]
                    .try_into()
                    .map_err(|_| Error::Format)?;
                header.copy_within(COMPRESSED_PREFIX.., 0);
                let end = &mut header[HEADER - COMPRESSED_PREFIX..];
                vfs.read_exact(file, end).map_err(|_| Error::Read)?;
                let (plan, encoded) = LoadPlan::inspect_compressed(&prefix, &header, len)?;
                (plan, Some(encoded))
            } else {
                (LoadPlan::inspect(&header, len)?, None)
            };
            if plan.kind != kind {
                return Err(Error::Format);
            }
            let mut capsule = Capsule {
                vfs,
                file: owned.take(),
                header,
                encoded,
                #[cfg(feature = "stage1-upload")]
                packaged: package.is_some() || service.is_some(),
                generation,
                plan: Placement {
                    base: plan.base,
                    ram: plan.ram,
                    relocatable: plan.relocatable,
                },
                raw: Some(plan),
                #[cfg(littledors_xip)]
                xip: None,
            };
            let result = action(&mut capsule);
            if let Some(file) = capsule.file.take() {
                let closed = capsule.vfs.close(file).map_err(|_| Error::Read);
                return result.and_then(|value| closed.map(|()| value));
            }
            result
        })();
        if let Some(file) = owned {
            // Preflight failed before transferring or closing the handle.
            let _ = vfs.close(file);
        }
        Ok(result)
    })
    .map_err(Failure::Open)?
    .map_err(Failure::Module)
}

#[cfg(feature = "stage1-upload")]
pub(crate) fn load_sd_service(selection: &crate::sd_packages::Selection)
    -> Result<(Loaded, littledors_runtime::arena::Allocation), Failure>
{
    let mut loaded = None;
    open_once("", Kind::Service, Some(selection), &mut |capsule| {
        if capsule.plan.ram > SERVICE_RAM_BUDGET {
            return Err(Error::NoMemory);
        }
        loaded = Some(capsule.arena()?);
        Ok(())
    })?;
    loaded.ok_or(Failure::Module(Error::Format))
}

#[cfg(feature = "stage1-upload")]
const SERVICE_RAM_BUDGET: usize = littledors_runtime::SERVICE_BYTES;

impl Capsule<'_> {
    #[cfg(all(feature = "stage4b-ime", littledors_rp2350))]
    pub fn stage4b_service(&self) -> bool {
        self.header.starts_with(littledors_runtime::xip::MAGIC)
            && self.xip.as_ref().is_some_and(|(index, plan)| *index == 5 && plan.dynamic())
    }

    #[cfg(any(feature = "picocalc", feature = "kagura-display"))]
    pub fn is_ram_capsule(&self) -> bool {
        self.raw.is_some()
    }

    #[cfg(littledors_rp2350)]
    pub fn is_relocatable_ram(&self) -> bool {
        self.plan.relocatable && self.raw.is_some()
    }

    pub fn requires_arena(&self) -> bool {
        self.plan.relocatable && self.raw.is_none()
    }

    pub fn identity(&self) -> ([u8; HEADER], u64, usize) {
        (self.header, self.generation, self.encoded.unwrap_or(0))
    }

    pub fn verify_in(&mut self, scratch: &mut [u8]) -> Result<(), Error> {
        let base = self.plan.base;
        #[cfg(littledors_xip)]
        if let Some((_, plan)) = &self.xip {
            let loaded = plan.load(scratch, base)?;
            scratch[..loaded.bytes].fill(0);
            return Ok(());
        }
        let loaded = self.place(scratch, base)?;
        scratch[..loaded.bytes].fill(0);
        Ok(())
    }

    pub fn place(&mut self, memory: &mut [u8], base: u32) -> Result<Loaded, Error> {
        let plan = self.raw.as_ref().ok_or(Error::Format)?;
        let file = self.file.ok_or(Error::Read)?;
        #[cfg(feature = "stage1-upload")]
        let packaged = self.packaged;
        #[cfg(not(feature = "stage1-upload"))]
        let packaged = false;
        let mut read = |out: &mut [u8]| {
            if out.is_empty() {
                let mut extra = [0];
                if !packaged && self
                    .vfs
                    .read_with_retry(file, &mut extra)
                    .map_err(|_| Error::Read)?
                    != 0
                {
                    return Err(Error::Bounds);
                }
                self.vfs.close(file).map_err(|_| Error::Read)?;
                self.file = None;
            } else {
                self.vfs.read_exact(file, out).map_err(|_| Error::Read)?;
            }
            Ok(())
        };
        if let Some(encoded) = self.encoded {
            plan.load_compressed(encoded, memory, base, &mut read)
        } else {
            plan.load_stream(&self.header, memory, base, &mut read)
        }
    }

    pub fn fixed(&mut self, base: u32, capacity: usize) -> Result<Loaded, Error> {
        if crate::load_arena::profile().expanded() {
            use littledors_runtime::{SERVICE_BASE, SERVICE_BYTES, SHELL_BYTES};
            let shell = base == crate::load_arena::shell_base()
                && capacity == SHELL_BYTES
                && (self.plan.relocatable || self.plan.base == base);
            let service = capacity == SERVICE_BYTES
                && base.checked_sub(SERVICE_BASE).is_some_and(|offset| {
                    let offset = offset as usize;
                    offset.is_multiple_of(SERVICE_BYTES)
                        && offset / SERVICE_BYTES < crate::load_arena::fixed_service_limit()
                });
            if !shell && !service {
                return Err(Error::Address);
            }
        }
        // The caller selects an exclusively reserved linker slot.
        #[cfg(littledors_xip)]
        if self.xip.is_some() {
            if self.plan.relocatable {
                return Err(Error::Address);
            }
            let ram = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, capacity) };
            let image = self.map_xip(ram, base)?;
            #[cfg(feature = "heap-profile")]
            crate::memory_inventory::loaded(image);
            return Ok(image);
        }
        let image = self.place(
            unsafe { core::slice::from_raw_parts_mut(base as *mut u8, capacity) },
            base,
        )?;
        #[cfg(feature = "heap-profile")]
        crate::memory_inventory::loaded(image);
        Ok(image)
    }

    pub fn arena(&mut self) -> Result<(Loaded, littledors_runtime::arena::Allocation), Error> {
        crate::load_arena::load(self.plan.relocatable, self.plan.ram, |memory, base| {
            #[cfg(littledors_xip)]
            if self.xip.is_some() {
                return self.map_xip(memory, base);
            }
            self.place(memory, base)
        })
    }

    #[cfg(littledors_xip)]
    fn map_xip(&self, ram: &mut [u8], base: u32) -> Result<Loaded, Error> {
        let (index, plan) = self.xip.as_ref().ok_or(Error::Format)?;
        let generation = critical_section::with(|cs| {
            XIP_LEASES
                .borrow_ref_mut(cs)
                .acquire_mapped(*index, plan.mapped_bytes())
        })?;
        match plan.load(ram, base) {
            Ok(mut image) => {
                image.set_xip_generation(generation);
                Ok(image)
            }
            Err(error) => {
                critical_section::with(|cs| {
                    XIP_LEASES.borrow_ref_mut(cs).release(*index, generation)
                })?;
                Err(error)
            }
        }
    }
}

/// Resolve an immutable, dynamic root extent before VFS ownership changes.
#[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
pub fn boot_extent(header: &[u8; HEADER], len: usize) -> Result<LoadedRoot, Error> {
    use littledors_runtime::xip;
    if len != HEADER {
        return Err(Error::Format);
    }
    let (index, range) = xip::descriptor_extent(header, Kind::Service, FLASH_BYTES)?;
    // Slot 3 is the one existing service extent assigned to the root.
    if index != 5 {
        return Err(Error::Address);
    }
    let mapped = unsafe {
        core::slice::from_raw_parts(range.start as *const u8, (range.end - range.start) as usize)
    };
    if mapped[..HEADER] != *header {
        return Err(Error::Integrity);
    }
    let plan = xip::Plan::inspect(mapped, range.start, FLASH_BYTES, Kind::Service)?;
    if !plan.dynamic() || plan.ram_bytes() > 16 * 1024 {
        return Err(Error::Address);
    }
    crate::load_arena::load(true, plan.ram_bytes(), |ram, base| {
        // CS0 is immutable in this profile. Load into private SRAM first so
        // a rejected copy never takes a lease. Only a leased image can escape.
        let mut image = plan.load(ram, base)?;
        let generation = critical_section::with(|cs| {
            XIP_LEASES
                .borrow_ref_mut(cs)
                .acquire_mapped(index, plan.mapped_bytes())
        })?;
        image.set_xip_generation(generation);
        Ok(image)
    })
}

#[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
type LoadedRoot = (Loaded, littledors_runtime::arena::Allocation);
