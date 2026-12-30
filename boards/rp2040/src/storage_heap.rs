use core::{
    alloc::{GlobalAlloc, Layout},
    cell::{RefCell, UnsafeCell},
    mem::MaybeUninit,
    ptr::null_mut,
};
use critical_section::Mutex;

// The old littlefs2-rust root allocates its caches and lookahead here.
#[cfg(feature = "legacy-ro-mount")]
pub const FS_HEAP_BYTES: usize = 48 * 1024;
// LFS-6: the LITTLEFS.XSV root uses static buffers. Only `DirEntry` names
// (at most 255 B each, LittleFS and FAT listings) are allocated, one or two
// live at a time. Provisional: `heap-profile` measures the high-water mark.
#[cfg(not(feature = "legacy-ro-mount"))]
pub const FS_HEAP_BYTES: usize = 4 * 1024;
const UNIT: usize = 32;
const UNITS: usize = FS_HEAP_BYTES / UNIT;
const MAP_WORDS: usize = UNITS / 32;

// Debugger-visible counters for qualification builds. All fields are in
// bytes except event counts and the number of live allocation requests.
#[cfg(feature = "heap-profile")]
#[repr(C)]
struct HeapProfile {
    signature: u32,
    live_bytes: u32,
    peak_bytes: u32,
    live_requested: u32,
    max_request: u32,
    live_allocations: u32,
    peak_allocations: u32,
    allocations: u32,
    deallocations: u32,
    failures: u32,
    largest_free: u32,
    min_largest_free: u32,
    fragmentation_at_worst: u32,
    max_alignment_prefix: u32,
    peak_rounding_loss: u32,
}

#[cfg(feature = "heap-profile")]
#[used]
#[unsafe(no_mangle)]
static LD_HEAP_PROFILE: Mutex<RefCell<HeapProfile>> = Mutex::new(RefCell::new(HeapProfile {
    signature: 0x4c44_4850,
    live_bytes: 0,
    peak_bytes: 0,
    live_requested: 0,
    max_request: 0,
    live_allocations: 0,
    peak_allocations: 0,
    allocations: 0,
    deallocations: 0,
    failures: 0,
    largest_free: FS_HEAP_BYTES as u32,
    min_largest_free: FS_HEAP_BYTES as u32,
    fragmentation_at_worst: 0,
    max_alignment_prefix: 0,
    peak_rounding_loss: 0,
}));

#[cfg(feature = "heap-profile")]
impl HeapProfile {
    fn measure_free(&mut self, bits: &[u32; MAP_WORDS]) {
        let mut largest = 0;
        let mut run = 0;
        for &word in bits {
            if word == 0 {
                run += 32;
                largest = largest.max(run);
                continue;
            }
            if word == u32::MAX {
                run = 0;
                continue;
            }
            for bit in 0..32 {
                if word & (1 << bit) == 0 {
                    run += 1;
                    largest = largest.max(run);
                } else {
                    run = 0;
                }
            }
        }
        let largest = largest * UNIT as u32;
        self.largest_free = largest;
        self.min_largest_free = self.min_largest_free.min(largest);
        self.fragmentation_at_worst = self
            .fragmentation_at_worst
            .max(FS_HEAP_BYTES as u32 - self.live_bytes - largest);
    }
}

#[repr(align(32))]
struct HeapBytes(UnsafeCell<[MaybeUninit<u8>; FS_HEAP_BYTES]>);

struct StorageHeap {
    bytes: HeapBytes,
    used: Mutex<RefCell<[u32; MAP_WORDS]>>,
}

// The bitmap is protected by a cross-core critical section. Allocated cells
// belong exclusively to the caller until GlobalAlloc::dealloc returns them.
unsafe impl Sync for StorageHeap {}

#[global_allocator]
static HEAP: StorageHeap = StorageHeap {
    bytes: HeapBytes(UnsafeCell::new([MaybeUninit::uninit(); FS_HEAP_BYTES])),
    used: Mutex::new(RefCell::new([0; MAP_WORDS])),
};

pub fn reserved_live_bytes() -> u32 {
    critical_section::with(|cs| {
        HEAP.used
            .borrow_ref(cs)
            .iter()
            .map(|word| word.count_ones())
            .sum::<u32>()
            * UNIT as u32
    })
}

impl StorageHeap {
    fn base(&self) -> *mut u8 {
        self.bytes.0.get().cast()
    }

    fn set_range(bits: &mut [u32; MAP_WORDS], index: usize, count: usize, occupied: bool) {
        for cell in index..index + count {
            let mask = 1 << (cell % 32);
            let word = &mut bits[cell / 32];
            if occupied {
                *word |= mask;
            } else {
                *word &= !mask;
            }
        }
    }
}

// Each success returns a suitably aligned, bitmap-reserved span from a stable
// SRAM static. A live pointer can be released only with its original layout.
unsafe impl GlobalAlloc for StorageHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let count = layout.size().div_ceil(UNIT);
        if count > UNITS {
            #[cfg(feature = "heap-profile")]
            critical_section::with(|cs| {
                let mut profile = LD_HEAP_PROFILE.borrow_ref_mut(cs);
                profile.failures = profile.failures.saturating_add(1);
                profile.max_request = profile.max_request.max(layout.size() as u32);
            });
            return null_mut();
        }
        let base = self.base();
        critical_section::with(|cs| {
            let mut bits = self.used.borrow_ref_mut(cs);
            #[cfg(feature = "heap-profile")]
            let mut profile = LD_HEAP_PROFILE.borrow_ref_mut(cs);
            #[cfg(feature = "heap-profile")]
            let mut free_start = 0;
            let mut run = 0;
            for cell in 0..UNITS {
                let address = base.addr() + cell * UNIT;
                if bits[cell / 32] & (1 << (cell % 32)) != 0 {
                    run = 0;
                    #[cfg(feature = "heap-profile")]
                    {
                        free_start = cell + 1;
                    }
                } else if run != 0 || address.is_multiple_of(layout.align()) {
                    run += 1;
                    if run == count {
                        let index = cell + 1 - count;
                        Self::set_range(&mut bits, index, count, true);
                        #[cfg(feature = "heap-profile")]
                        {
                            profile.max_alignment_prefix = profile
                                .max_alignment_prefix
                                .max(((index - free_start) * UNIT) as u32);
                            profile.max_request = profile.max_request.max(layout.size() as u32);
                            profile.allocations = profile.allocations.saturating_add(1);
                            profile.live_allocations += 1;
                            profile.peak_allocations =
                                profile.peak_allocations.max(profile.live_allocations);
                            profile.live_bytes += (count * UNIT) as u32;
                            profile.live_requested += layout.size() as u32;
                            profile.peak_bytes = profile.peak_bytes.max(profile.live_bytes);
                            profile.peak_rounding_loss = profile
                                .peak_rounding_loss
                                .max(profile.live_bytes - profile.live_requested);
                            profile.measure_free(&bits);
                        }
                        return base.wrapping_add(index * UNIT);
                    }
                }
            }
            #[cfg(feature = "heap-profile")]
            {
                profile.failures = profile.failures.saturating_add(1);
                profile.max_request = profile.max_request.max(layout.size() as u32);
            }
            null_mut()
        })
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        let index = (pointer.addr() - self.base().addr()) / UNIT;
        let count = layout.size().div_ceil(UNIT);
        critical_section::with(|cs| {
            let mut bits = self.used.borrow_ref_mut(cs);
            Self::set_range(&mut bits, index, count, false);
            #[cfg(feature = "heap-profile")]
            {
                let mut profile = LD_HEAP_PROFILE.borrow_ref_mut(cs);
                profile.deallocations = profile.deallocations.saturating_add(1);
                profile.live_allocations -= 1;
                profile.live_bytes -= (count * UNIT) as u32;
                profile.live_requested -= layout.size() as u32;
                profile.measure_free(&bits);
            }
        });
    }
}
