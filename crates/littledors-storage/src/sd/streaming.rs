//! Positional FAT file cursors for cooperative SD reads.

use super::{Error, Fat, SECTOR_BYTES, SdRead};

const CHECKPOINTS: usize = 16;

/// An open, structurally checked FAT file on one immutable mount.
pub struct File {
    pub(super) size: u32,
    pub(super) first: u32,
    fat: u32,
    data: u32,
    clusters: u32,
    cluster_sectors: u32,
    fat32: bool,
    checked: bool,
    // Forward reads and nearby random reads can use the most recent cluster.
    anchor: (u32, u32),
    checkpoints: [u32; CHECKPOINTS],
    checkpoint_stride: u32,
}

impl<D: SdRead + ?Sized> Fat<'_, D> {
    /// Resolves a file through the existing directory lookup. The complete
    /// chain validation is deferred to bounded worker turns on first READ.
    pub fn open_stream(&self, path: &str) -> Result<File, Error> {
        let entry = self.stat(path)?;
        if entry.directory {
            return Err(Error::IsDirectory);
        }
        if entry.size != 0 {
            self.cluster_lba(entry.cluster)?;
        }
        Ok(File {
            size: entry.size,
            first: entry.cluster,
            fat: self.fat,
            data: self.data,
            clusters: self.clusters,
            cluster_sectors: self.cluster_sectors,
            fat32: self.fat32,
            anchor: (0, entry.cluster),
            checked: false,
            checkpoints: [0; CHECKPOINTS],
            checkpoint_stride: 0,
        })
    }
}

/// One sector needed to make progress on a positional file read.
#[derive(Clone, Copy)]
pub struct Piece {
    /// Absolute SD sector number.
    pub lba: u32,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Validate(usize),
    Fat(usize),
    Data { start: usize, len: usize },
}

/// Copies at most one sector's data, returning partial progress to the caller.
pub struct Read {
    validating: Option<(u32, u32)>,
    index: u32,
    cluster: u32,
    target: u32,
    position: u32,
    len: usize,
}

impl File {
    /// File length pinned at open.
    pub const fn size(&self) -> u32 {
        self.size
    }

    /// Records evenly spaced positions during the existing full chain check.
    pub(crate) const fn index_clusters(&mut self) {
        let clusters = self
            .size
            .div_ceil(self.cluster_sectors * SECTOR_BYTES as u32);
        self.checkpoint_stride = if clusters == 0 { 1 } else { clusters.div_ceil(CHECKPOINTS as u32) };
        self.checkpoints[0] = self.first;
    }

    /// Starts a positional read. The requested output can cross sectors, but
    /// this operation returns after the first positive data progress.
    pub fn begin(&self, offset: u32, len: usize) -> Result<Read, Error> {
        if offset >= self.size || len == 0 {
            return Err(Error::Io);
        }
        let cluster_bytes = self.cluster_sectors * SECTOR_BYTES as u32;
        let target = offset / cluster_bytes;
        let mut anchor = if self.anchor.0 <= target {
            self.anchor
        } else {
            (0, self.first)
        };
        if self.checked && self.checkpoint_stride != 0 {
            let slot = target / self.checkpoint_stride;
            let index = slot * self.checkpoint_stride;
            if index > anchor.0 {
                anchor = (index, self.checkpoints[slot as usize]);
            }
        }
        let (index, cluster) = anchor;
        Ok(Read {
            validating: (!self.checked).then_some((self.first, 1)),
            index,
            cluster,
            target,
            position: offset % cluster_bytes,
            len: len.min((self.size - offset) as usize),
        })
    }

    fn cluster_lba(&self, cluster: u32) -> Result<u32, Error> {
        super::cluster_lba(
            self.fat32,
            self.data,
            self.clusters,
            self.cluster_sectors,
            cluster,
        )
    }
}

impl Read {
    /// Plans one FAT lookup or data sector. The caller runs it on the worker.
    pub fn next_sector(&self, file: &File) -> Result<Piece, Error> {
        if let Some((cluster, _)) = self.validating {
            let (lba, at) = super::fat_location(file.fat32, file.fat, cluster);
            return Ok(Piece {
                lba,
                kind: Kind::Validate(at),
            });
        }
        let base = file.cluster_lba(self.cluster)?;
        if self.index < self.target {
            let (sector, at) = super::fat_location(file.fat32, file.fat, self.cluster);
            return Ok(Piece {
                lba: sector,
                kind: Kind::Fat(at),
            });
        }
        let start = self.position as usize % SECTOR_BYTES;
        let len = self.len.min(SECTOR_BYTES - start);
        Ok(Piece {
            lba: base + self.position / SECTOR_BYTES as u32,
            kind: Kind::Data { start, len },
        })
    }

    /// Accepts a completed sector validated against the pinned mount by the
    /// worker. None means another FAT sector is needed before data is available.
    pub fn accept(
        &mut self,
        file: &mut File,
        sector: Piece,
        bytes: &[u8; SECTOR_BYTES],
    ) -> Result<Option<core::ops::Range<usize>>, Error> {
        match sector.kind {
            Kind::Validate(at) => {
                let (next, end) = super::fat_link(file.fat32, bytes, at);
                let (_, count) = self.validating.ok_or(Error::Corrupt)?;
                if next >= end {
                    let cluster_bytes = file.cluster_sectors * SECTOR_BYTES as u32;
                    if count < file.size.div_ceil(cluster_bytes) {
                        return Err(Error::Corrupt);
                    }
                    self.validating = None;
                    file.checked = true;
                } else {
                    file.cluster_lba(next)?;
                    if count >= file.clusters {
                        return Err(Error::Corrupt);
                    }
                    if file.checkpoint_stride != 0 && count % file.checkpoint_stride == 0 {
                        let slot = count / file.checkpoint_stride;
                        if let Some(cluster) = file.checkpoints.get_mut(slot as usize) {
                            *cluster = next;
                        }
                    }
                    self.validating = Some((next, count + 1));
                }
                Ok(None)
            }
            Kind::Fat(at) => {
                let (value, end) = super::fat_link(file.fat32, bytes, at);
                if value >= end {
                    return Err(Error::Corrupt);
                }
                file.cluster_lba(value)?;
                self.cluster = value;
                self.index += 1;
                file.anchor = (self.index, value);
                Ok(None)
            }
            Kind::Data { start, len } => Ok(Some(start..start + len)),
        }
    }
}

impl Piece {
    /// FAT links are safe to cache separately from data on the same mount.
    pub fn is_fat(self) -> bool {
        matches!(self.kind, Kind::Validate(_) | Kind::Fat(_))
    }
}
