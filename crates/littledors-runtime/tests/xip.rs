use littledors_runtime::{APP_BASE, Error, Kind, STACK_GUARD, checksum, xip};

const FLASH_BYTES: u32 = 4 * 1024 * 1024;
const ADDRESS: u32 = xip::FIRST_EXTENT;
const STORED: usize = 76;

fn word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn seal(bytes: &mut [u8]) {
    let crc = checksum(&bytes[..STORED]);
    word(bytes, 60, crc);
}

fn fixture() -> Vec<u8> {
    let mut bytes = vec![0xff; xip::SECTOR_BYTES as usize];
    bytes[..STORED].fill(0);
    bytes[..12].copy_from_slice(b"LDX1\x01\x00\x40\x00\x01\x01\x01\x00");
    for (offset, value) in [
        (16, ADDRESS),
        (20, ADDRESS + 65),
        (24, 4),
        (28, 4),
        (32, 4),
        (36, 4),
        (40, 64),
        (44, 80),
        (48, APP_BASE),
        (56, STORED as u32),
    ] {
        word(&mut bytes, offset, value);
    }
    bytes[64..66].copy_from_slice(&[0x70, 0x47]); // bx lr
    bytes[68..72].copy_from_slice(b"RO\0\0");
    word(&mut bytes, 72, ADDRESS + 68); // fixed Flash reference in SRAM data
    seal(&mut bytes);
    bytes
}

#[test]
fn copies_only_initial_data_and_bounds_flash_to_read_access() {
    let bytes = fixture();
    let plan = xip::Plan::inspect(&bytes, ADDRESS, FLASH_BYTES, Kind::App).unwrap();
    let mut ram = [0xcc; 96];
    let image = plan.load(&mut ram, APP_BASE).unwrap();
    assert_eq!(image.entry, ADDRESS + 65);
    assert_eq!(image.bytes, 80);
    assert_eq!(&ram[..4], &(ADDRESS + 68).to_le_bytes());
    assert_eq!(&ram[4..16], &[0; 12]);
    assert_eq!(&ram[16..48], &[STACK_GUARD; 32]);
    assert_eq!(&ram[48..80], &[0; 32]);
    assert_eq!(&ram[80..], &[0xcc; 16]);
    assert!(image.allows_buffer(ADDRESS as usize + 68, 4, false));
    assert!(!image.allows_buffer(ADDRESS as usize + 68, 4, true));
    assert!(!image.allows_buffer(ADDRESS as usize + 68, 5, false));
    assert!(image.allows_buffer(APP_BASE as usize, 4, true));
    assert_eq!(plan.load(&mut ram[..64], APP_BASE), Err(Error::NoMemory));
    assert_eq!(plan.load(&mut ram, APP_BASE + 8), Err(Error::Address));
}

#[test]
fn version_two_reclaims_sram_and_flash_only_for_current_quiet_owner() {
    use littledors_runtime::arena::Arena;

    let mut bytes = fixture();
    bytes[4] = 2;
    seal(&mut bytes);
    let plan = xip::Plan::inspect(&bytes, ADDRESS, FLASH_BYTES, Kind::App).unwrap();
    assert!(plan.dynamic());
    let base = APP_BASE + 0x10000;
    let mut arena = Arena::<1>::new(base, base + 80);
    let mut leases = xip::Leases::new();
    let stale = leases.acquire_mapped(0, plan.mapped_bytes()).unwrap();
    leases.release(0, stale).unwrap();
    let token = leases.acquire_mapped(0, plan.mapped_bytes()).unwrap();
    let allocation = arena
        .reserve_layout(plan.dynamic(), plan.ram_bytes())
        .unwrap();
    let mut ram = [0xcc; 88];
    let image = plan.load(&mut ram, allocation.base()).unwrap();
    assert_eq!(image.base, base);
    assert_eq!(&ram[80..], &[0xcc; 8]);
    assert_eq!(leases.release(0, stale), Err(Error::Occupied));
    arena.quarantine(allocation).unwrap();
    assert_eq!(
        arena.reclaim(allocation, true, |_| panic!()),
        Err(Error::Occupied)
    );
    assert_eq!(arena.accounting().quarantined, 80);
    assert_eq!(leases.mapped_bytes(), xip::SECTOR_BYTES);
    assert_eq!(leases.acquire(0), Err(Error::Occupied));
    assert_ne!(stale, token);
}

#[test]
fn rejects_wrong_layout_capacity_board_thumb_and_payload() {
    let inspect =
        |bytes: &[u8], addr, chip| xip::Plan::inspect(bytes, addr, chip, Kind::App).map(|_| ());
    let good = fixture();
    assert_eq!(
        inspect(&good, ADDRESS, 2 * 1024 * 1024),
        Err(Error::Address)
    );
    assert_eq!(
        inspect(&good, ADDRESS - 4096, FLASH_BYTES),
        Err(Error::Address)
    );
    assert_eq!(
        xip::extent(ADDRESS + 1, 4096, FLASH_BYTES),
        Err(Error::Address)
    );
    assert_eq!(
        xip::extent(0xffff_f000, 8192, FLASH_BYTES),
        Err(Error::Bounds)
    );
    for (offset, value, error) in [
        (16, ADDRESS + xip::SLOT_BYTES, Error::Address),
        (20, ADDRESS + 64, Error::Entry),
        (20, ADDRESS + 69, Error::Entry),
        (44, 0x10000, Error::NoMemory),
        (52, 1, Error::Format), // this version has no relocation table
        (56, u32::MAX, Error::Bounds),
    ] {
        let mut bad = good.clone();
        word(&mut bad, offset, value);
        seal(&mut bad);
        assert_eq!(inspect(&bad, ADDRESS, FLASH_BYTES), Err(error));
    }
    let mut damaged = good;
    damaged[64] ^= 1;
    assert_eq!(
        inspect(&damaged, ADDRESS, FLASH_BYTES),
        Err(Error::Integrity)
    );
}

#[test]
fn live_extent_cannot_be_reused_and_stale_generation_cannot_retire_it() {
    let mut leases = xip::Leases::new();
    let old = leases.acquire(0).unwrap();
    assert_eq!(leases.acquire(0), Err(Error::Occupied));
    let other = leases.acquire(2).unwrap();
    leases.release(0, old).unwrap();
    let current = leases.acquire(0).unwrap();
    assert_ne!(old, current);
    assert_eq!(leases.release(0, old), Err(Error::Occupied));
    assert_eq!(leases.acquire(0), Err(Error::Occupied));
    leases.release(2, other).unwrap();
    leases.release(0, current).unwrap();
}

fn hybrid_fixture(encoding: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = fixture();
    let stored = 72 + payload.len();
    bytes[..4].copy_from_slice(b"LDH1");
    bytes[12] = encoding;
    word(&mut bytes, 52, 8);
    word(&mut bytes, 56, stored as u32);
    bytes[72..stored].copy_from_slice(payload);
    let crc = checksum(&bytes[..stored]);
    word(&mut bytes, 60, crc);
    bytes
}

#[test]
fn inventory_distinguishes_held_windows_from_live_bytes() {
    let mut leases = xip::Leases::new();
    let app = leases.acquire_mapped(0, 4096).unwrap();
    let service = leases.acquire_mapped(2, 8192).unwrap();
    assert_eq!(leases.hold(0, app + 1), Err(Error::Occupied));
    assert_eq!(leases.inventory(), (12288, 2, 0));
    leases.hold(0, app).unwrap();
    assert_eq!(leases.inventory(), (8192, 2, 1));
    assert_eq!(leases.mapped_bytes(), 12288);
    assert_eq!(leases.release(0, app), Err(Error::Occupied));
    assert_eq!(leases.acquire(0), Err(Error::Occupied));
    leases.release(2, service).unwrap();
    assert_eq!(leases.inventory(), (0, 1, 1));
}

#[test]
fn hybrid_copies_or_decodes_hot_and_data_without_making_hot_writable() {
    let payload = [0x70, 0x47, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4];
    let mut block = vec![0xc0];
    block.extend_from_slice(&payload);
    for (encoding, stored) in [(0, &payload[..]), (1, &block[..])] {
        let bytes = hybrid_fixture(encoding, stored);
        let plan = xip::Plan::inspect(&bytes, ADDRESS, FLASH_BYTES, Kind::App).unwrap();
        let mut ram = [0xcc; 96];
        let image = plan.load(&mut ram, APP_BASE).unwrap();
        assert_eq!(&ram[..12], &payload);
        assert_eq!(&ram[12..16], &[0; 4]);
        assert_eq!(&ram[80..], &[0xcc; 16]);
        assert!(image.allows_buffer(APP_BASE as usize, 8, false));
        assert!(!image.allows_buffer(APP_BASE as usize + 4, 8, true));
        assert!(image.allows_buffer(APP_BASE as usize + 8, 4, true));
    }
}

#[test]
fn hybrid_rejects_malformed_payload_and_scrubs_only_its_reservation() {
    let bytes = hybrid_fixture(1, &[0x70, 1, 2, 3, 4, 5, 6, 7]);
    let plan = xip::Plan::inspect(&bytes, ADDRESS, FLASH_BYTES, Kind::App).unwrap();
    let mut ram = [0xcc; 96];
    assert_eq!(plan.load(&mut ram, APP_BASE), Err(Error::Format));
    assert_eq!(&ram[..80], &[0; 80]);
    assert_eq!(&ram[80..], &[0xcc; 16]);
    for (offset, value, error) in [
        (20, APP_BASE + 1, Error::Entry),
        (28, u32::MAX, Error::Bounds),
        (44, 64, Error::NoMemory),
        (52, 7, Error::Bounds),
        (52, 16, Error::Bounds),
    ] {
        let mut bytes = hybrid_fixture(0, &[0; 12]);
        word(&mut bytes, offset, value);
        let crc = checksum(&bytes[..84]);
        word(&mut bytes, 60, crc);
        assert_eq!(
            xip::Plan::inspect(&bytes, ADDRESS, FLASH_BYTES, Kind::App).unwrap_err(),
            error
        );
    }
}
