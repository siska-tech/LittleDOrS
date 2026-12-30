use core::cell::RefCell;

use critical_section::Mutex;
use littledors_runtime::{
    Error, Loaded,
    arena::{Accounting, Allocation, Arena},
    boot::MemoryProfile,
};

// The last entry is the dictionary cache of the SD IME.
type BoardArena = Arena<{ 5 + cfg!(feature = "stage4d-storage") as usize + littledors_runtime::SERVICE_SLOTS - littledors_runtime::FIXED_SERVICE_SLOTS }>;
static ARENA: Mutex<RefCell<Option<BoardArena>>> = Mutex::new(RefCell::new(None));
static PROFILE: Mutex<RefCell<Option<MemoryProfile>>> = Mutex::new(RefCell::new(None));

unsafe extern "C" {
    static __ld_arena_start: u8;
    static __ld_arena_end: u8;
}

#[cfg(littledors_rp2350)]
unsafe extern "C" {
    static __ld_large_start: u8;
    static __ld_general_start: u8;
    static __ld_expanded_shell_start: u8;
}

pub fn configure(profile: MemoryProfile) -> Result<(), Error> {
    if (cfg!(littledors_rp2350) && profile == MemoryProfile::Minimal)
        || (!cfg!(littledors_rp2350) && profile.expanded())
    {
        return Err(Error::Address);
    }
    critical_section::with(|cs| {
        let mut configured = PROFILE.borrow_ref_mut(cs);
        if configured.is_some_and(|current| current != profile) {
            return Err(Error::Occupied);
        }
        if configured.is_none() && profile.expanded() && ARENA.borrow_ref(cs).is_some() {
            return Err(Error::Occupied);
        }
        *configured = Some(profile);
        Ok(())
    })
}

pub fn profile() -> MemoryProfile {
    critical_section::with(|cs| PROFILE.borrow_ref(cs).unwrap_or_default())
}

pub fn shell_base() -> u32 {
    #[cfg(littledors_rp2350)]
    if profile().expanded() {
        return (&raw const __ld_expanded_shell_start).addr() as u32;
    }
    littledors_runtime::SHELL_BASE
}

pub fn fixed_service_limit() -> usize {
    #[cfg(all(feature = "independent-littlefs", not(littledors_rp2350)))]
    return 2;
    #[cfg(not(all(feature = "independent-littlefs", not(littledors_rp2350))))]
    match profile() {
        MemoryProfile::General => 2,
        MemoryProfile::LargeApp => 0,
        _ => littledors_runtime::FIXED_SERVICE_SLOTS,
    }
}

fn minimal() -> bool {
    critical_section::with(|cs| *PROFILE.borrow_ref(cs) == Some(MemoryProfile::Minimal))
}

pub fn prefer(relocatable: bool, ram: usize, fixed_bytes: usize) -> bool {
    relocatable
        && if cfg!(littledors_rp2350) {
            profile().expanded() || ram > fixed_bytes
        } else {
            minimal() && ram <= accounting().free.largest as usize
        }
}

fn bounds(profile: MemoryProfile) -> (u32, u32) {
    #[cfg(littledors_rp2350)]
    if profile.expanded() {
        let start = match profile {
            MemoryProfile::General => &raw const __ld_general_start,
            _ => &raw const __ld_large_start,
        };
        return (
            start.addr() as u32,
            (&raw const __ld_expanded_shell_start).addr() as u32,
        );
    }
    let _ = profile;
    (
        (&raw const __ld_arena_start).addr() as u32,
        (&raw const __ld_arena_end).addr() as u32,
    )
}

fn with<R>(action: impl FnOnce(&mut BoardArena) -> R) -> R {
    critical_section::with(|cs| {
        let mut arena = ARENA.borrow_ref_mut(cs);
        action(arena.get_or_insert_with(|| {
            let (start, end) = bounds(PROFILE.borrow_ref(cs).unwrap_or_default());
            BoardArena::new(start, end)
        }))
    })
}

pub fn accounting() -> Accounting {
    with(|arena| arena.accounting())
}

/// Working memory for the Core itself. Refused unless `spare` bytes stay free
/// in one piece, so that a module can still be loaded beside it.
#[cfg(feature = "stage4d-storage")]
pub fn borrow(bytes: usize, spare: usize) -> Option<Allocation> {
    with(|arena| {
        let allocation = arena.reserve_layout(true, bytes).ok()?;
        if arena.free().largest as usize >= spare {
            return Some(allocation);
        }
        let _ = arena.reclaim(allocation, true, |_| {});
        None
    })
}

#[cfg(feature = "usbfile-qualification")]
pub fn qualification_reserve(bytes: usize) -> Result<Allocation, Error> {
    with(|arena| arena.reserve_layout(true, bytes))
}

pub fn inventory(profile: MemoryProfile) -> (Accounting, u32) {
    critical_section::with(|cs| {
        let arena = ARENA.borrow_ref(cs);
        if let Some(arena) = arena.as_ref() {
            let accounting = arena.accounting();
            return (accounting, arena.largest_reservable(accounting.free));
        }
        let (start, end) = bounds(profile);
        let free = littledors_runtime::arena::Free {
            total: end - start,
            largest: end - start,
        };
        (
            Accounting {
                allocated: 0,
                quarantined: 0,
                allocations: 0,
                free,
            },
            free.largest,
        )
    })
}

pub fn inventory_span(isolated: bool, index: usize) -> Option<(u32, u32)> {
    let profile = profile();
    if !cfg!(any(littledors_rp2350, feature = "independent-littlefs")) && profile != MemoryProfile::Minimal {
        return None;
    }
    critical_section::with(|cs| {
        if let Some(arena) = ARENA.borrow_ref(cs).as_ref() {
            return arena.inventory_span(isolated, index);
        }
        let (start, end) = bounds(profile);
        (!isolated && index == 0).then_some((0, end - start))
    })
}

pub fn contains(base: u32) -> bool {
    let (start, end) = bounds(profile());
    (start..end).contains(&base)
}

pub fn load(
    relocatable: bool,
    ram: usize,
    place: impl FnOnce(&mut [u8], u32) -> Result<Loaded, Error>,
) -> Result<(Loaded, Allocation), Error> {
    if !cfg!(any(littledors_rp2350, feature = "independent-littlefs")) && !minimal() {
        return Err(Error::NoMemory);
    }
    let allocation = with(|arena| arena.reserve_layout(relocatable, ram))?;
    // The linker excludes this region from Core RAM. Only the reserved extent
    // is borrowed, since other extents may contain running modules.
    let memory = unsafe {
        core::slice::from_raw_parts_mut(allocation.base() as *mut u8, allocation.bytes())
    };
    match place(memory, allocation.base()) {
        Ok(image) => {
            #[cfg(feature = "heap-profile")]
            crate::memory_inventory::capture();
            Ok((image, allocation))
        }
        Err(error) => {
            reclaim(allocation, true)?;
            Err(error)
        }
    }
}

pub fn reclaim(allocation: Allocation, quiet: bool) -> Result<(), Error> {
    let retired = with(|arena| {
        if !quiet {
            arena.quarantine(allocation)?;
            return Err(Error::Occupied);
        }
        arena.reclaim(allocation, quiet, |extent| {
            // The extent is still reserved and all access has stopped.
            unsafe { (extent.base() as *mut u8).write_bytes(0, extent.bytes()) };
        })
    });
    #[cfg(feature = "heap-profile")]
    crate::memory_inventory::capture();
    retired
}
