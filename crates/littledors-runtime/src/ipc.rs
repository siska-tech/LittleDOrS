//! Bounded single-producer/single-consumer transport for RT sessions.

use core::{
    cell::UnsafeCell,
    sync::atomic::{AtomicU32, Ordering},
};

use littledors_sdk::{BUSY, INVALID};

use crate::lifecycle::Session;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Descriptor {
    pub region: u32,
    pub offset: u32,
    pub length: u32,
    pub owner: u32,
    pub generation: u32,
    pub sequence: u32,
    pub issued_us: u32,
    pub ready_us: u32,
}

impl Descriptor {
    pub fn validate(self, session: Session, regions: &[(u32, u32)]) -> Result<(), i32> {
        let end = self.offset.checked_add(self.length).ok_or(INVALID)?;
        if self.owner != session.owner
            || self.generation != session.generation
            || self.length == 0
            || !regions
                .iter()
                .any(|&(id, bytes)| id == self.region && end <= bytes)
        {
            return Err(INVALID);
        }
        Ok(())
    }

    pub const EMPTY: Self = Self {
        region: 0,
        offset: 0,
        length: 0,
        owner: 0,
        generation: 0,
        sequence: 0,
        issued_us: 0,
        ready_us: 0,
    };
}

pub struct Ring<const N: usize> {
    read: AtomicU32,
    write: AtomicU32,
    peak: AtomicU32,
    entries: UnsafeCell<[Descriptor; N]>,
}

// Entries have one writer and one reader. The unsafe operations require that
// invariant; the release/acquire index pairs delimit concurrent access.
unsafe impl<const N: usize> Sync for Ring<N> {}

impl<const N: usize> Ring<N> {
    pub const fn new() -> Self {
        assert!(N.is_power_of_two() && N <= (1 << 30));
        Self {
            read: AtomicU32::new(0),
            write: AtomicU32::new(0),
            peak: AtomicU32::new(0),
            entries: UnsafeCell::new([Descriptor::EMPTY; N]),
        }
    }

    /// Sample occupancy. A consumer may observe pending entries disappear
    /// concurrently only when a distinct execution strand calls this method.
    pub fn available(&self) -> u32 {
        let read = self.read.load(Ordering::Acquire);
        self.write
            .load(Ordering::Acquire)
            .wrapping_sub(read)
            .min(N as u32)
    }

    /// The observed peak can include a slot the consumer retired concurrently.
    pub fn peak(&self) -> u32 {
        self.peak.load(Ordering::Relaxed)
    }

    /// # Safety
    /// Exactly one execution strand pushes into a given ring.
    pub unsafe fn push(&self, value: Descriptor) -> Result<(), i32> {
        unsafe { self.push_batch([value]) }
    }

    /// Publish all entries with one release store.
    ///
    /// # Safety
    /// Exactly one execution strand pushes into a given ring.
    pub unsafe fn push_batch<const COUNT: usize>(
        &self,
        values: [Descriptor; COUNT],
    ) -> Result<(), i32> {
        if COUNT == 0 || COUNT > N {
            return Err(INVALID);
        }
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        let pending = write.wrapping_sub(read);
        if pending > (N - COUNT) as u32 {
            return Err(BUSY);
        }
        for (offset, value) in values.into_iter().enumerate() {
            let index = write.wrapping_add(offset as u32) as usize & (N - 1);
            // The acquired read cursor excludes entries still used by the consumer.
            unsafe {
                self.entries
                    .get()
                    .cast::<Descriptor>()
                    .add(index)
                    .write(value)
            };
        }
        let peak = pending + COUNT as u32;
        if peak > self.peak.load(Ordering::Relaxed) {
            self.peak.store(peak, Ordering::Relaxed);
        }
        self.write
            .store(write.wrapping_add(COUNT as u32), Ordering::Release);
        Ok(())
    }

    /// # Safety
    /// Exactly one execution strand pops from a given ring.
    pub unsafe fn pop(&self) -> Option<Descriptor> {
        unsafe { self.pop_batch::<1>() }.map(|[value]| value)
    }

    /// Keep the read cursor in place until a complete group is available.
    ///
    /// # Safety
    /// Exactly one execution strand pops from a given ring.
    pub unsafe fn pop_batch<const COUNT: usize>(&self) -> Option<[Descriptor; COUNT]> {
        let read = self.read.load(Ordering::Relaxed);
        if COUNT == 0
            || COUNT > N
            || self.write.load(Ordering::Acquire).wrapping_sub(read) < COUNT as u32
        {
            return None;
        }
        let values = core::array::from_fn(|offset| {
            let index = read.wrapping_add(offset as u32) as usize & (N - 1);
            unsafe { self.entries.get().cast::<Descriptor>().add(index).read() }
        });
        self.read
            .store(read.wrapping_add(COUNT as u32), Ordering::Release);
        Some(values)
    }
}

impl<const N: usize> Default for Ring<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_wrap_preserves_entries_and_refuses_overwrite() {
        let ring = Ring::<2>::new();
        ring.read.store(u32::MAX, Ordering::Relaxed);
        ring.write.store(u32::MAX, Ordering::Relaxed);
        let first = Descriptor {
            sequence: 7,
            ..Descriptor::EMPTY
        };
        let second = Descriptor {
            sequence: 8,
            ..Descriptor::EMPTY
        };
        unsafe {
            assert_eq!(ring.pop(), None);
            assert_eq!(ring.push(first), Ok(()));
            assert_eq!(ring.push(second), Ok(()));
            assert_eq!(ring.push(first), Err(BUSY));
            assert_eq!(ring.pop(), Some(first));
            assert_eq!(ring.pop(), Some(second));
            assert_eq!(ring.pop(), None);
        }
        assert_eq!(ring.peak(), 2);
    }

    #[test]
    fn batch_never_publishes_or_consumes_a_partial_pair() {
        let ring = Ring::<4>::new();
        ring.read.store(u32::MAX - 1, Ordering::Relaxed);
        ring.write.store(u32::MAX - 1, Ordering::Relaxed);
        let descriptors = [0, 1, 2, 3, 4].map(|sequence| Descriptor {
            sequence,
            ..Descriptor::EMPTY
        });
        unsafe {
            assert_eq!(ring.push(descriptors[0]), Ok(()));
            assert_eq!(ring.pop_batch::<2>(), None);
            assert_eq!(ring.available(), 1);
            assert_eq!(ring.push_batch([descriptors[1], descriptors[2]]), Ok(()));
            assert_eq!(ring.push_batch([descriptors[3], descriptors[4]]), Err(BUSY));
            assert_eq!(ring.available(), 3);
            assert_eq!(
                ring.pop_batch::<2>(),
                Some([descriptors[0], descriptors[1]])
            );
            assert_eq!(ring.push_batch([descriptors[3], descriptors[4]]), Ok(()));
            assert_eq!(
                ring.pop_batch::<3>(),
                Some([descriptors[2], descriptors[3], descriptors[4]])
            );
            assert_eq!(ring.available(), 0);
        }
    }

    #[test]
    fn descriptors_reject_old_owner_generation_and_unregistered_or_overflowing_ranges() {
        let session = Session {
            owner: 42,
            generation: 3,
        };
        let valid = Descriptor {
            owner: session.owner,
            generation: session.generation,
            region: 1,
            offset: 768,
            length: 256,
            ..Descriptor::EMPTY
        };
        assert_eq!(valid.validate(session, &[(1, 1024)]), Ok(()));
        for invalid in [
            Descriptor { owner: 41, ..valid },
            Descriptor {
                generation: 2,
                ..valid
            },
            Descriptor { region: 2, ..valid },
            Descriptor {
                offset: 769,
                ..valid
            },
            Descriptor {
                offset: u32::MAX - 15,
                ..valid
            },
            Descriptor { length: 0, ..valid },
        ] {
            assert_eq!(invalid.validate(session, &[(1, 1024)]), Err(INVALID));
        }
        let next = Session {
            owner: 43,
            generation: 4,
        };
        assert_eq!(valid.validate(next, &[(1, 1024)]), Err(INVALID));
    }
}
