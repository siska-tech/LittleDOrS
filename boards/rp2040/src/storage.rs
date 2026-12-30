use core::{cell::RefCell, mem::MaybeUninit};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_storage::{FLASH_OFFSET, IMAGE_SIZE, Vfs, VfsError};

struct Volume {
    initialized: bool,
    vfs: MaybeUninit<Vfs<'static>>,
}

impl Volume {
    #[inline(never)]
    fn get(&mut self) -> &mut Vfs<'static> {
        if !self.initialized {
            self.vfs.write(Vfs::new());
            self.initialized = true;
        }
        // Access is serialized by the Core 0 RefCell and initialization is
        // published only after the complete VFS value has been written.
        unsafe { self.vfs.assume_init_mut() }
    }
}

static VOLUME: ThreadModeMutex<RefCell<Volume>> = ThreadModeMutex::new(RefCell::new(Volume {
    initialized: false,
    vfs: MaybeUninit::zeroed(),
}));

#[cfg(feature = "legacy-ro-mount")]
const XIP_BASE: usize = 0x1000_0000;
const PARTITION: usize = FLASH_OFFSET as usize;
const _: () = assert!(PARTITION + IMAGE_SIZE <= 2 * 1024 * 1024);

pub fn with<T>(f: impl FnOnce(&mut Vfs<'static>) -> Result<T, VfsError>) -> Result<T, VfsError> {
    // Both SoCs map SIO CPUID at this address. Restrict the thread-mode cell
    // to core 0 before obtaining a reference to its non-Send contents.
    if unsafe { (0xd000_0000 as *const u32).read_volatile() } != 0 {
        return Err(VfsError::Busy);
    }
    let mut vfs = VOLUME
        .borrow()
        .try_borrow_mut()
        .map_err(|_| VfsError::Busy)?;
    f(vfs.get())
}

/// The old read-only image root (feature `legacy-ro-mount`, ADR 0009 D8).
/// Never built together with the LITTLEFS.XSV root.
#[cfg(feature = "legacy-ro-mount")]
pub fn mount_legacy_storage() -> Result<(), VfsError> {
    // All target profiles reserve this mapped partition for reads. The
    // firmware keeps the FLASH token and never erases or programs the range.
    let image =
        unsafe { core::slice::from_raw_parts((XIP_BASE + PARTITION) as *const u8, IMAGE_SIZE) };
    with(|vfs| vfs.mount_image(image))
}
