use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use littledors_storage::{Error, IMAGE_SIZE, MAX_OPEN_FILES, Vfs, VirtualFlash, WritableVolume};

#[derive(Clone, Copy)]
struct Allocations {
    live: usize,
    peak: usize,
    limit: usize,
}

thread_local! {
    static COUNTER: Cell<Option<Allocations>> = const { Cell::new(None) };
}

struct MeasuringAllocator;

#[global_allocator]
static ALLOCATOR: MeasuringAllocator = MeasuringAllocator;

// Every successful allocation is owned by System and returned with the same
// layout. Per-thread counters use const TLS and allocate no heap memory.
unsafe impl GlobalAlloc for MeasuringAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let fits = COUNTER
            .try_with(|slot| slot.get().is_none_or(|s| layout.size() <= s.limit - s.live))
            .unwrap_or(true);
        if !fits {
            return std::ptr::null_mut();
        }
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let _ = COUNTER.try_with(|slot| {
                if let Some(mut s) = slot.get() {
                    s.live += layout.size();
                    s.peak = s.peak.max(s.live);
                    slot.set(Some(s));
                }
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = COUNTER.try_with(|slot| {
            if let Some(mut s) = slot.get() {
                s.live = s.live.saturating_sub(layout.size());
                slot.set(Some(s));
            }
        });
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn profile<T>(limit: usize, run: impl FnOnce() -> T) -> (T, usize) {
    COUNTER.set(Some(Allocations {
        live: 0,
        peak: 0,
        limit,
    }));
    let result = run();
    let peak = COUNTER.take().unwrap().peak;
    (result, peak)
}

#[test]
fn measures_host_writer_and_fallible_virtual_flash_allocation() {
    let payload = vec![0x74; 128 * 1024];
    let initial = WritableVolume::format().unwrap().finish().unwrap();
    let (written, write_peak) = profile(usize::MAX, || {
        let mut volume = WritableVolume::mount(&initial).unwrap();
        volume.write("/large", &payload).unwrap();
        volume.finish().unwrap()
    });
    let (edited, edit_peak) = profile(usize::MAX, || {
        let mut volume = WritableVolume::mount(&written).unwrap();
        volume.append("/large", b"tail").unwrap();
        volume.truncate("/large", payload.len() - 3).unwrap();
        volume.finish().unwrap()
    });
    assert_eq!(
        WritableVolume::mount(&edited)
            .unwrap()
            .stat("/large")
            .unwrap()
            .size as usize,
        payload.len() - 3
    );
    assert!(write_peak >= IMAGE_SIZE && edit_peak >= IMAGE_SIZE + payload.len());
    let (errored, oom_peak) = profile(IMAGE_SIZE - 1, || {
        matches!(VirtualFlash::erased(), Err(Error::NoSpace))
    });
    assert!(errored);
    assert_eq!(oom_peak, 0);
    eprintln!(
        "writer peak {write_peak} B, append/truncate peak {edit_peak} B; each includes {IMAGE_SIZE} B virtual flash"
    );
}

#[test]
fn isolates_read_only_budget_and_oom() {
    const LIMIT: &str = "LITTLEDORS_TEST_HEAP_LIMIT";
    if let Ok(limit) = std::env::var(LIMIT) {
        let limit = limit.parse().unwrap();
        let filename = "l".repeat(255);
        let path = format!("/{filename}");
        let mut volume = WritableVolume::format().unwrap();
        let payload = [0xaa; 4097];
        volume.write(&path, &payload).unwrap();
        let image = volume.finish().unwrap();
        let (_, peak) = profile(limit, || {
            let mut vfs = Vfs::new();
            vfs.mount_image(&image).unwrap();
            for _ in 0..32 {
                let mut entries = 0;
                vfs.read_dir("/", |_| entries += 1).unwrap();
                assert_eq!(entries, 1);
                let handles: [_; MAX_OPEN_FILES] =
                    std::array::from_fn(|_| vfs.open(&path).unwrap());
                for handle in handles {
                    let mut bytes = [0; 2];
                    vfs.seek(handle, 4095).unwrap();
                    assert_eq!(vfs.read(handle, &mut bytes).unwrap(), 2);
                    assert_eq!(bytes, [0xaa; 2]);
                    vfs.close(handle).unwrap();
                }
            }
        });
        eprintln!("limit={limit} peak={peak}");
        return;
    }
    let test = std::env::current_exe().unwrap();
    for kib in [48, 32, 24, 16, 12, 8, 0] {
        let output = std::process::Command::new(&test)
            .args([
                "--exact",
                "isolates_read_only_budget_and_oom",
                "--nocapture",
            ])
            .env(LIMIT, (kib * 1024).to_string())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("{kib} KiB: {}", stderr.trim());
        if kib == 48 {
            assert!(output.status.success(), "{stderr}");
        } else if kib == 0 || !output.status.success() {
            assert!(!output.status.success() && stderr.contains("memory allocation"));
        }
    }
}

#[test]
fn isolates_virtual_update_budgets() {
    const LIMIT: &str = "LITTLEDORS_TEST_UPDATE_HEAP_LIMIT";
    if let Ok(limit) = std::env::var(LIMIT) {
        let limit = limit.parse().unwrap();
        let initial = WritableVolume::format().unwrap().finish().unwrap();
        let flash = VirtualFlash::from_image(&initial).unwrap();
        let payload = [0x74; 4097];
        let (edited, peak) = profile(limit, || {
            let mut volume = WritableVolume::mount_flash(flash).unwrap();
            volume.write("/large", &payload).unwrap();
            volume.append("/large", b"tail").unwrap();
            volume.truncate("/large", payload.len() - 3).unwrap();
            volume.finish().unwrap()
        });
        assert_eq!(
            WritableVolume::mount(&edited)
                .unwrap()
                .stat("/large")
                .unwrap()
                .size as usize,
            payload.len() - 3
        );
        eprintln!("update limit={limit} peak={peak}");
        return;
    }
    let test = std::env::current_exe().unwrap();
    for kib in [48, 32, 24, 16, 12, 8] {
        let output = std::process::Command::new(&test)
            .args(["--exact", "isolates_virtual_update_budgets", "--nocapture"])
            .env(LIMIT, (kib * 1024).to_string())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!("{kib} KiB: {}", stderr.trim());
        if kib == 48 {
            assert!(output.status.success(), "{stderr}");
        } else if !output.status.success() {
            assert!(stderr.contains("memory allocation"), "{stderr}");
        }
    }
}
