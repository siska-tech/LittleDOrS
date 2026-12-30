//! Opt-in target qualification. The fixed test frames keep protocol code in the XSV.
use core::cell::UnsafeCell;
use embassy_time::Instant;

use super::{Deferred, Worker, ipc};
use crate::{capsule, load_arena, vfs_abi};

const ROUNDS: u32 = 26;
const HELLO: &[u8] = &[
    76, 68, 85, 70, 1, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 1, 58, 228, 31, 235,
];
const OPEN: &[u8] = &[
    76, 68, 85, 70, 1, 7, 0, 0, 120, 86, 52, 18, 2, 0, 0, 0, 16, 0, 0, 0, 47, 100, 111, 99, 115,
    47, 114, 101, 97, 100, 109, 101, 46, 116, 120, 116, 223, 238, 111, 138,
];

struct Evidence(UnsafeCell<[u32; 21]>);
// Core0 writes once during boot and the diagnostic model reads the final record.
unsafe impl Sync for Evidence {}
#[unsafe(no_mangle)]
static USBF9_EVIDENCE: Evidence = Evidence(UnsafeCell::new([0; 21]));

fn request(worker: Worker, frame: &[u8], packet: &mut [u8; 64], expected: usize) {
    packet[..frame.len()].copy_from_slice(frame);
    assert_eq!(worker.call(ipc::PACKET, packet, frame.len()).0, 1);
    assert_eq!(worker.call(ipc::NEXT_PACKET, packet, 0), (1, expected));
    assert_eq!(&packet[6..8], &[0, 0]);
}

#[inline(never)]
pub(crate) fn run(spec: Deferred) {
    let before = load_arena::accounting();
    let before_xip = capsule::flash_inventory();
    let pinned = load_arena::qualification_reserve(16384).unwrap();
    let sentinel = pinned.base() as *mut u32;
    unsafe { sentinel.write_volatile(0x6c64_7566) };
    let pinned_accounting = load_arena::accounting();
    let pressure =
        load_arena::qualification_reserve(pinned_accounting.free.largest as usize).unwrap();
    assert!(matches!(spec.start(), Err(littledors_sdk::BUSY)));
    load_arena::reclaim(pressure, true).unwrap();
    let mut peak = pinned_accounting;
    let mut mapped = before_xip;
    let mut start_us = [0, 0];
    let mut stop_us = [0, 0];
    let mut address = 0;
    for _ in 0..ROUNDS {
        let begin = Instant::now();
        let active = spec.start().unwrap();
        let elapsed = (Instant::now() - begin).as_micros().min(u32::MAX as u64) as u32;
        start_us[0] += elapsed;
        start_us[1] = start_us[1].max(elapsed);
        peak = load_arena::accounting();
        mapped = capsule::flash_inventory();
        address = active.worker.1.base;
        assert!(address >= pinned.base() + pinned.bytes() as u32);

        let mut packet = [0; 64];
        packet[..5].copy_from_slice(&[120, 86, 52, 18, 2]);
        assert_eq!(active.worker.call(ipc::START_SESSION, &mut packet, 5).0, 0);
        request(active.worker, HELLO, &mut packet, 25);
        request(active.worker, OPEN, &mut packet, 36);
        // Leave the VFS file open when ending the session.
        let begin = Instant::now();
        assert_eq!(active.worker.call(ipc::END_SESSION, &mut packet, 0).0, 0);
        vfs_abi::try_retire(vfs_abi::Slot::Service(spec.slot), active.worker.1).unwrap();
        active.stop();
        let elapsed = (Instant::now() - begin).as_micros().min(u32::MAX as u64) as u32;
        stop_us[0] += elapsed;
        stop_us[1] = stop_us[1].max(elapsed);
        assert_eq!(load_arena::accounting(), pinned_accounting);
        assert_eq!(capsule::flash_inventory(), before_xip);
        assert_eq!(unsafe { sentinel.read_volatile() }, 0x6c64_7566);
    }
    load_arena::reclaim(pinned, true).unwrap();
    assert_eq!(load_arena::accounting(), before);
    // Inject a failed STOP at the actual supervisor boundary after the clean
    // cycles. A failure holds the allocation and rejects further admissions.
    let active = spec.start().unwrap();
    active.stop_with(|slot, image, id, phase, arg| {
        assert_eq!(phase, littledors_sdk::STOP);
        assert_eq!(super::call_slot(slot, image, id, phase, arg), 0);
        littledors_sdk::BUSY
    });
    let quarantined = load_arena::accounting().quarantined;
    let held = capsule::flash_inventory().2 - before_xip.2;
    assert_eq!(
        quarantined - before.quarantined,
        peak.allocated - pinned_accounting.allocated
    );
    assert_eq!(held, mapped.1 - before_xip.1);
    assert!(matches!(spec.start(), Err(littledors_sdk::BUSY)));
    let report = [
        0x5542_4639,
        ROUNDS,
        before.free.total,
        before.free.largest,
        pinned_accounting.free.total,
        pinned_accounting.free.largest,
        peak.free.total,
        peak.free.largest,
        peak.allocations as u32,
        peak.allocated - pinned_accounting.allocated,
        mapped.0 - before_xip.0,
        mapped.1 - before_xip.1,
        start_us[0],
        start_us[1],
        stop_us[0],
        stop_us[1],
        address,
        before.free.total,
        before.free.largest,
        quarantined,
        held,
    ];
    for (index, value) in report.into_iter().enumerate().rev() {
        unsafe {
            USBF9_EVIDENCE
                .0
                .get()
                .cast::<u32>()
                .add(index)
                .write_volatile(value)
        };
    }
}
