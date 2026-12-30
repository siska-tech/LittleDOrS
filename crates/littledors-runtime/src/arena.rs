//! First-fit placement in one physically contiguous SRAM region.

use crate::{Error, Metadata};

const ALIGNMENT: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation {
    base: u32,
    end: u32,
    generation: u32,
}

impl Allocation {
    pub fn base(self) -> u32 {
        self.base
    }

    pub(crate) fn generation(self) -> u32 {
        self.generation
    }

    pub fn bytes(self) -> usize {
        (self.end - self.base) as usize
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Free {
    pub total: u32,
    pub largest: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Accounting {
    pub allocated: u32,
    pub quarantined: u32,
    pub allocations: usize,
    pub free: Free,
}

pub struct Arena<const N: usize> {
    base: u32,
    end: u32,
    entries: [Option<Allocation>; N],
    quarantined: [bool; N],
    count: usize,
    generation: u32,
}

impl<const N: usize> Arena<N> {
    pub const fn new(base: u32, end: u32) -> Self {
        assert!(base != 0);
        Self::with_bounds(base, end)
    }

    pub(crate) const fn offsets(end: u32) -> Self {
        Self::with_bounds(0, end)
    }

    const fn with_bounds(base: u32, end: u32) -> Self {
        assert!(base < end);
        assert!(base.is_multiple_of(ALIGNMENT) && end.is_multiple_of(ALIGNMENT));
        Self {
            base,
            end,
            entries: [None; N],
            quarantined: [false; N],
            count: 0,
            generation: 0,
        }
    }

    fn gaps(&self) -> impl Iterator<Item = (u32, u32)> {
        let mut previous_end = self.base;
        self.entries[..self.count]
            .iter()
            .flatten()
            .map(move |entry| {
                let gap = (previous_end, entry.base);
                previous_end = entry.end;
                gap
            })
            .chain(core::iter::once_with(move || {
                let tail = self.count.checked_sub(1).and_then(|i| self.entries[i]);
                (tail.map_or(self.base, |entry| entry.end), self.end)
            }))
    }

    pub fn free(&self) -> Free {
        let mut free = Free {
            total: 0,
            largest: 0,
        };
        for (base, end) in self.gaps() {
            let bytes = end - base;
            free.total += bytes;
            free.largest = free.largest.max(bytes);
        }
        free
    }

    pub fn accounting(&self) -> Accounting {
        let free = self.free();
        let quarantined = self.entries[..self.count]
            .iter()
            .zip(self.quarantined)
            .filter_map(|(entry, isolated)| if isolated { *entry } else { None })
            .map(|entry| entry.end - entry.base)
            .sum();
        Accounting {
            allocated: self.end - self.base - free.total,
            quarantined,
            allocations: self.count,
            free,
        }
    }

    /// Largest contiguous reservation allowed by the current free list and slot count.
    pub fn largest_reservable(&self, free: Free) -> u32 {
        if self.count == N || self.generation == u32::MAX {
            return 0;
        }
        free.largest
    }

    /// Return an arena-relative free or isolated span in address order.
    pub fn inventory_span(&self, isolated: bool, index: usize) -> Option<(u32, u32)> {
        let (start, end) = if isolated {
            let entry = self.entries[..self.count]
                .iter()
                .zip(self.quarantined)
                .filter_map(|(entry, held)| if held { *entry } else { None })
                .nth(index)?;
            (entry.base, entry.end)
        } else {
            self.gaps().filter(|(start, end)| start < end).nth(index)?
        };
        Some((start - self.base, end - start))
    }

    /// Reserve the complete LDM1 footprint, including zeroed heap space and PSP.
    pub fn reserve(&mut self, module: &Metadata) -> Result<Allocation, Error> {
        self.reserve_layout(module.relocatable, module.ram)
    }

    pub fn reserve_layout(&mut self, relocatable: bool, ram: usize) -> Result<Allocation, Error> {
        if !relocatable || ram == 0 || !ram.is_multiple_of(8) {
            return Err(Error::Address);
        }
        let bytes = u32::try_from(ram).map_err(|_| Error::NoMemory)?;
        self.reserve_aligned(bytes, ALIGNMENT)
    }

    pub(crate) fn reserve_aligned(
        &mut self,
        bytes: u32,
        alignment: u32,
    ) -> Result<Allocation, Error> {
        debug_assert!(bytes != 0 && bytes.is_multiple_of(ALIGNMENT));
        debug_assert!(alignment.is_power_of_two() && alignment >= ALIGNMENT);
        if self.count == N {
            return Err(Error::NoMemory);
        }
        let (index, base) = self
            .gaps()
            .enumerate()
            .find_map(|(index, (base, end))| {
                let padding = base.wrapping_neg() & (alignment - 1);
                let aligned = base.checked_add(padding)?;
                (aligned.checked_add(bytes)? <= end).then_some((index, aligned))
            })
            .ok_or(Error::NoMemory)?;
        let generation = self.generation.checked_add(1).ok_or(Error::NoMemory)?;
        let entry = Allocation {
            base,
            end: base + bytes,
            generation,
        };
        self.entries.copy_within(index..self.count, index + 1);
        self.quarantined.copy_within(index..self.count, index + 1);
        self.entries[index] = Some(entry);
        self.quarantined[index] = false;
        self.count += 1;
        self.generation = generation;
        Ok(entry)
    }

    pub fn quarantine(&mut self, allocation: Allocation) -> Result<(), Error> {
        let index = self.index(allocation)?;
        self.quarantined[index] = true;
        Ok(())
    }

    fn index(&self, allocation: Allocation) -> Result<usize, Error> {
        self.entries[..self.count]
            .iter()
            .position(|entry| *entry == Some(allocation))
            .ok_or(Error::Address)
    }

    /// Return an allocation only after the supervisor has confirmed quiescence.
    /// Scrubbing happens while the allocation is still reserved.
    pub fn reclaim(
        &mut self,
        allocation: Allocation,
        quiet: bool,
        scrub: impl FnOnce(Allocation),
    ) -> Result<(), Error> {
        let index = self.index(allocation)?;
        if !quiet || self.quarantined[index] {
            return Err(Error::Occupied);
        }
        scrub(allocation);
        self.entries.copy_within(index + 1..self.count, index);
        self.quarantined.copy_within(index + 1..self.count, index);
        self.count -= 1;
        self.entries[self.count] = None;
        Ok(())
    }
}
