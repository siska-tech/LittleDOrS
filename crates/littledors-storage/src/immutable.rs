//! A bounded immutable asset extent and leases independent of VFS file handles.

pub const MAGIC: &[u8; 4] = b"LDA1";
pub const PATH_PREFIX: &str = "/assets/";
pub const EXTENT_OFFSET: u32 = 0x24_0000;
pub const EXTENT_BYTES: usize = 256 * 1024;
pub const ALIGNMENT: usize = 8;
pub const MAX_ASSETS: usize = 8;
pub const HEADER: usize = 16;
pub const NAME_BYTES: usize = 32;
pub const RECORD: usize = NAME_BYTES + 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Invalid,
    NoResource,
    Stale,
    Quarantined,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < NAME_BYTES
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Asset<'a> {
    pub offset: u32,
    pub data: &'a [u8],
    pub checksum: u32,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..][..4].try_into().unwrap())
}

/// Resolve a canonical VFS path in a board-owned extent. Validate the entire
/// descriptor table before publishing a range, including preceding records.
pub fn lookup<'a>(extent: &'a [u8], path: &str) -> Result<Asset<'a>, Error> {
    let name = path
        .strip_prefix(PATH_PREFIX)
        .filter(|name| valid_name(name))
        .ok_or(Error::Unsupported)?;
    let header = extent.first_chunk::<HEADER>().ok_or(Error::Unsupported)?;
    if &header[..4] != MAGIC || header[4] != 1 {
        return Err(Error::Unsupported);
    }
    let count = usize::from(header[5]);
    let used = word(header, 8) as usize;
    let dir_end = HEADER + count * RECORD;
    if count == 0
        || count > MAX_ASSETS
        || used > EXTENT_BYTES
        || used < dir_end
        || header[6..8] != [0; 2]
        || header[12..] != [0; 4]
    {
        return Err(Error::Invalid);
    }
    let used = extent.get(..used).ok_or(Error::Invalid)?;
    let mut previous_end = dir_end;
    let mut previous_name = "";
    let mut found = None;
    for record in used[HEADER..dir_end].chunks_exact(RECORD) {
        let name_end = record[..NAME_BYTES]
            .iter()
            .position(|&b| b == 0)
            .ok_or(Error::Invalid)?;
        let record_name = core::str::from_utf8(&record[..name_end]).map_err(|_| Error::Invalid)?;
        if !valid_name(record_name)
            || record_name <= previous_name
            || record[name_end..NAME_BYTES].iter().any(|&b| b != 0)
        {
            return Err(Error::Invalid);
        }
        previous_name = record_name;
        let offset = word(record, NAME_BYTES);
        let start = offset as usize;
        let len = word(record, NAME_BYTES + 4) as usize;
        let end = start.checked_add(len).ok_or(Error::Invalid)?;
        if start < previous_end || !start.is_multiple_of(ALIGNMENT) || len == 0 || end > used.len()
        {
            return Err(Error::Invalid);
        }
        previous_end = end;
        if record_name == name {
            found = Some(Asset {
                offset,
                data: &used[start..end],
                checksum: word(record, NAME_BYTES + 8),
            });
        }
    }
    found.ok_or(Error::Unsupported)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub owner_generation: u32,
    pub medium_generation: u32,
    pub token: u32,
}

/// All slots belong to one exclusively supervised foreground owner, and a
/// failed teardown quarantines the whole board-owned extent until boot.
pub struct Leases<const N: usize> {
    live: [u32; N],
    next: u32,
    owner: u32,
    medium: u32,
    quarantined: bool,
}

impl<const N: usize> Leases<N> {
    pub const fn new(medium_generation: u32) -> Self {
        Self {
            live: [0; N],
            next: 0,
            owner: 1,
            medium: medium_generation,
            quarantined: false,
        }
    }

    pub fn acquire(&mut self) -> Result<Lease, Error> {
        if self.quarantined {
            return Err(Error::Quarantined);
        }
        let slot = self
            .live
            .iter_mut()
            .find(|token| **token == 0)
            .ok_or(Error::NoResource)?;
        self.next = self.next.checked_add(1).ok_or(Error::NoResource)?;
        *slot = self.next;
        Ok(Lease {
            owner_generation: self.owner,
            medium_generation: self.medium,
            token: self.next,
        })
    }

    pub fn release(&mut self, lease: Lease) -> Result<(), Error> {
        if self.quarantined
            || lease.owner_generation != self.owner
            || lease.medium_generation != self.medium
            || lease.token == 0
        {
            return Err(Error::Stale);
        }
        let slot = self
            .live
            .iter_mut()
            .find(|token| **token == lease.token)
            .ok_or(Error::Stale)?;
        *slot = 0;
        Ok(())
    }

    pub fn active(&self) -> bool {
        self.quarantined || self.live.iter().any(|&token| token != 0)
    }

    pub fn retire_owner(&mut self, quiet: bool) {
        if self.quarantined {
            return;
        }
        if !quiet && self.active() {
            self.quarantined = true;
        } else if let Some(next) = self.owner.checked_add(1) {
            self.live.fill(0);
            self.owner = next;
        } else {
            self.quarantined = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_validates_layout_and_owner_teardown_quarantines_live_extent() {
        let mut extent = [0u8; 80];
        extent[..4].copy_from_slice(MAGIC);
        extent[4..6].copy_from_slice(&[1, 1]);
        extent[8..12].copy_from_slice(&67u32.to_le_bytes());
        extent[HEADER..HEADER + 3].copy_from_slice(b"pic");
        let fields = HEADER + NAME_BYTES;
        extent[fields..fields + 4].copy_from_slice(&64u32.to_le_bytes());
        extent[fields + 4..fields + 8].copy_from_slice(&3u32.to_le_bytes());
        extent[64..67].copy_from_slice(b"abc");
        assert_eq!(lookup(&extent, "/assets/pic").unwrap().data, b"abc");
        assert_eq!(lookup(&extent, "/sd/pic"), Err(Error::Unsupported));
        extent[fields] -= 1;
        assert_eq!(lookup(&extent, "/assets/pic"), Err(Error::Invalid));

        let mut leases = Leases::<1>::new(9);
        let first = leases.acquire().unwrap();
        assert_eq!(leases.acquire(), Err(Error::NoResource));
        leases.release(first).unwrap();
        let second = leases.acquire().unwrap();
        assert_eq!(leases.release(first), Err(Error::Stale));
        leases.retire_owner(true);
        assert!(!leases.active());
        assert_eq!(leases.release(second), Err(Error::Stale));
        let third = leases.acquire().unwrap();
        assert!(third.owner_generation > second.owner_generation);
        leases.retire_owner(false);
        assert!(leases.active());
        assert_eq!(leases.release(third), Err(Error::Stale));
        assert_eq!(leases.acquire(), Err(Error::Quarantined));
    }
}
