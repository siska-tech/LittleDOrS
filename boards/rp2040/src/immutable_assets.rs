//! The first immutable mapping provider, on the permanently RO Pico 2 extent.

#[cfg(any(
    not(feature = "legacy-ro-mount"),
    feature = "independent-littlefs",
    feature = "core-512k"
))]
compile_error!("immutable-assets requires the Pico 2 legacy read-only Flash layout");

use core::cell::RefCell;
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_runtime::{checksum, xip};
use littledors_sdk::{BUSY, INVALID, IO, NO_RESOURCE, UNSUPPORTED, vfs::immutable as wire};
use littledors_storage::immutable::{self, ALIGNMENT, EXTENT_BYTES, EXTENT_OFFSET, Lease, Leases};

const ADDRESS: u32 = xip::FLASH_BASE + EXTENT_OFFSET;
const _: () = {
    assert!(ADDRESS == xip::FIRST_EXTENT + xip::SLOT_BYTES);
    assert!(EXTENT_BYTES == xip::SLOT_BYTES as usize);
    assert!(EXTENT_OFFSET + EXTENT_BYTES as u32 <= crate::capsule::FLASH_BYTES);
    assert!(
        EXTENT_OFFSET >= littledors_storage::FLASH_OFFSET + littledors_storage::LAYOUT.fs_bytes()
    );
};

// Medium generation 1 identifies the one soldered, read-only extent this boot.
static LEASES: ThreadModeMutex<RefCell<Leases<4>>> =
    ThreadModeMutex::new(RefCell::new(Leases::new(1)));

pub fn active() -> bool {
    LEASES.borrow().borrow().active()
}

pub fn retire(quiet: bool) {
    LEASES.borrow().borrow_mut().retire_owner(quiet);
}

fn status(error: immutable::Error) -> i32 {
    match error {
        immutable::Error::Unsupported => UNSUPPORTED,
        immutable::Error::Invalid | immutable::Error::Stale => INVALID,
        immutable::Error::NoResource => NO_RESOURCE,
        immutable::Error::Quarantined => BUSY,
    }
}

pub fn map(path: &str, output: &mut [u8]) -> Result<i32, i32> {
    let output = output
        .first_chunk_mut::<{ wire::MAPPING_BYTES }>()
        .ok_or(NO_RESOURCE)?;
    // The board owns this mapped CS0 range. No normal writer is registered for it.
    let bytes = unsafe { core::slice::from_raw_parts(ADDRESS as *const u8, EXTENT_BYTES) };
    let asset = immutable::lookup(bytes, path).map_err(status)?;
    if checksum(asset.data) != asset.checksum {
        return Err(IO);
    }
    let lease = LEASES.borrow().borrow_mut().acquire().map_err(status)?;
    output[..4].copy_from_slice(&wire::FEATURES_REPLY);
    for (chunk, word) in output[4..].chunks_exact_mut(4).zip([
        ADDRESS + asset.offset,
        asset.offset,
        asset.data.len() as u32,
        ALIGNMENT as u32,
        lease.owner_generation,
        lease.medium_generation,
        lease.token,
    ]) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    Ok(output.len() as i32)
}

pub fn unmap(input: &[u8], output: &[u8]) -> Result<i32, i32> {
    if input.len() != 12 || !output.is_empty() {
        return Err(INVALID);
    }
    let word = |start: usize| u32::from_le_bytes(input[start..start + 4].try_into().unwrap());
    let lease = Lease {
        owner_generation: word(0),
        medium_generation: word(4),
        token: word(8),
    };
    LEASES
        .borrow()
        .borrow_mut()
        .release(lease)
        .map_err(status)?;
    Ok(0)
}
