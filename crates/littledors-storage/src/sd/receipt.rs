//! What the Core remembers about one file whose content was fully verified.
//!
//! The record lives inside the card driver, so it ends with the card: a card
//! that was pulled gets a new driver. It names sectors, not a path, a date or
//! a checksum, and the only code that writes sectors clears it before the
//! first byte leaves. While it stands, the sectors hold what was verified.

use core::cell::Cell;

use super::{Error, Fat, SECTOR_BYTES, SdRead, streaming::File};

/// Where a file lies on one mount: one run of sectors. A file in pieces has
/// no place and is verified each time. Every detach, also the one that lends
/// the card to a PC, makes a new mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    mount: u64,
    size: u32,
    start: u32,
    sectors: u32,
}

impl Place {
    /// Follows the whole cluster chain of an open file.
    pub fn find<D: SdRead + ?Sized>(fat: &Fat<'_, D>, file: &File, mount: u64) -> Result<Self, Error> {
        let step = fat.cluster_sectors;
        let mut cluster = file.first;
        let start = fat.cluster_lba(cluster)?;
        let mut sectors = step;
        while sectors < file.size.div_ceil(SECTOR_BYTES as u32) {
            let next = fat.next_cluster(cluster)?;
            if next != Some(cluster + 1) {
                return Err(Error::Unsupported);
            }
            cluster += 1;
            sectors += step;
        }
        Ok(Self { mount, size: file.size, start, sectors })
    }
}

/// Statement of the verifier, opaque to the Core. The first word is not zero.
pub type Receipt = [u32; 4];

/// The watched place, and the receipt once there is one. All zero: neither.
#[derive(Default)]
pub(super) struct Watch {
    place: Cell<Place>,
    receipt: Cell<Receipt>,
}

impl Watch {
    pub(super) const fn new() -> Self {
        Self { place: Cell::new(Place { mount: 0, size: 0, start: 0, sectors: 0 }), receipt: Cell::new([0; 4]) }
    }

    /// Watches `place` from now on. An unbroken watch over the same place on
    /// the same mount goes on, with its receipt.
    pub(super) fn start(&self, place: Place) {
        if self.place.get() != place {
            self.place.set(place);
            self.receipt.set([0; 4]);
        }
    }

    pub(super) fn changing(&self, lba: u32) {
        let place = self.place.get();
        if lba.wrapping_sub(place.start) < place.sectors {
            self.start(Place::default());
        }
    }

    pub(super) fn receipt(&self) -> Option<Receipt> {
        Some(self.receipt.get()).filter(|receipt| receipt[0] != 0)
    }

    pub(super) fn certify(&self, receipt: Receipt) -> bool {
        let watched = self.place.get().sectors != 0;
        if watched {
            self.receipt.set(receipt);
        }
        watched
    }
}
