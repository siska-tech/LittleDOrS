//! Wireless firmware asset bundle "LDW1" (M1 proposal, not a product format).
//!
//! A bundle is a sequence of 64-byte asset headers each followed by a 4-byte
//! aligned payload, stored in one read-only extent. Integrity is checked by
//! streaming the payload in chunks, so no copy of the 231,077 B Wi-Fi image is
//! made in SRAM. A failed check disables only the network provider.

use crate::contract::{Error, Result};

pub const MAGIC: &[u8; 4] = b"LDW1";
pub const HEADER: usize = 64;
pub const FORMAT: u8 = 1;
pub const CHIP_43439: u32 = 43439;
/// cyw43 0.7.0: firmware and NVRAM as 4-byte aligned contiguous slices.
pub const DRIVER_CYW43_0_7: u32 = 0x0000_0700;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    WifiFirmware = 1,
    Clm = 2,
    Nvram = 3,
    BtFirmware = 4,
}

impl Kind {
    fn from(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::WifiFirmware,
            2 => Self::Clm,
            3 => Self::Nvram,
            4 => Self::BtFirmware,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Missing(Kind),
    Header,
    Truncated,
    Digest(Kind),
    Chip,
    Driver,
    Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    pub kind: Kind,
    pub chip: u32,
    pub driver: u32,
    pub version: u32,
    /// Payload offset and length inside the bundle.
    pub offset: usize,
    pub len: usize,
    pub digest: [u8; 32],
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Encode a header for `payload` placed at `offset` (host tooling and tests).
pub fn header(kind: Kind, chip: u32, driver: u32, version: u32, offset: u32, payload: &[u8], digest: [u8; 32]) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[..4].copy_from_slice(MAGIC);
    h[4] = FORMAT;
    h[5] = kind as u8;
    h[8..12].copy_from_slice(&chip.to_le_bytes());
    h[12..16].copy_from_slice(&driver.to_le_bytes());
    h[16..20].copy_from_slice(&offset.to_le_bytes());
    h[20..24].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    h[24..56].copy_from_slice(&digest);
    h[56..60].copy_from_slice(&version.to_le_bytes());
    let crc = crc32(&h[..60]);
    h[60..64].copy_from_slice(&crc.to_le_bytes());
    h
}

pub fn parse_header(bytes: &[u8], at: usize, bundle_len: usize) -> core::result::Result<Asset, Fault> {
    let end = at.checked_add(HEADER).ok_or(Fault::Truncated)?;
    let h = bytes.get(at..end).ok_or(Fault::Truncated)?;
    let magic = h.get(..4).ok_or(Fault::Header)?;
    let format = *h.get(4).ok_or(Fault::Header)?;
    let kind_byte = *h.get(5).ok_or(Fault::Header)?;
    let reserved = h.get(6..8).ok_or(Fault::Header)?;
    let body = h.get(..60).ok_or(Fault::Header)?;
    let crc = word(h, 60).ok_or(Fault::Header)?;
    if magic != MAGIC || format != FORMAT || reserved != [0, 0] || crc32(body) != crc {
        return Err(Fault::Header);
    }
    let kind = Kind::from(kind_byte).ok_or(Fault::Header)?;
    let offset = word(h, 16).ok_or(Fault::Header)? as usize;
    let len = word(h, 20).ok_or(Fault::Header)? as usize;
    if offset < end || offset % 4 != 0 || len == 0 {
        return Err(Fault::Header);
    }
    if offset.checked_add(len).is_none_or(|pend| pend > bundle_len) {
        return Err(Fault::Truncated);
    }
    let digest_slice = h.get(24..56).ok_or(Fault::Header)?;
    let digest: [u8; 32] = digest_slice.try_into().map_err(|_| Fault::Header)?;
    Ok(Asset {
        kind,
        chip: word(h, 8).ok_or(Fault::Header)?,
        driver: word(h, 12).ok_or(Fault::Header)?,
        version: word(h, 56).ok_or(Fault::Header)?,
        offset,
        len,
        digest,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub wifi: Option<Asset>,
    pub clm: Option<Asset>,
    pub nvram: Option<Asset>,
    pub bt: Option<Asset>,
}

/// Walk the bundle headers (no payload reads) and check chip, driver and
/// version binding. `want_bt` adds the Bluetooth image to the required set.
pub fn select(bundle: &[u8], chip: u32, driver: u32, version: u32, want_bt: bool) -> core::result::Result<Selection, Fault> {
    let mut at = 0usize;
    let mut out = Selection::default();
    while at.checked_add(HEADER).is_some_and(|e| e <= bundle.len())
        && bundle.get(at..at.saturating_add(4)) == Some(MAGIC.as_slice())
    {
        let asset = parse_header(bundle, at, bundle.len())?;
        if asset.chip != chip {
            return Err(Fault::Chip);
        }
        if asset.driver != driver {
            return Err(Fault::Driver);
        }
        if asset.version != version {
            return Err(Fault::Version);
        }
        let slot = match asset.kind {
            Kind::WifiFirmware => &mut out.wifi,
            Kind::Clm => &mut out.clm,
            Kind::Nvram => &mut out.nvram,
            Kind::BtFirmware => &mut out.bt,
        };
        if slot.is_some() {
            return Err(Fault::Header);
        }
        *slot = Some(asset);
        at = asset
            .offset
            .checked_add(asset.len)
            .and_then(|n| n.checked_next_multiple_of(4))
            .ok_or(Fault::Truncated)?;
    }
    for (asset, kind) in [
        (out.wifi, Kind::WifiFirmware),
        (out.clm, Kind::Clm),
        (out.nvram, Kind::Nvram),
    ] {
        if asset.is_none() {
            return Err(Fault::Missing(kind));
        }
    }
    if want_bt && out.bt.is_none() {
        return Err(Fault::Missing(Kind::BtFirmware));
    }
    Ok(out)
}

/// Panic-free chunked payload walker for digest-agnostic streaming verification
/// (works with both `sha2 0.10.9` in M1 and LittleCore-Network's `sha2 0.11.3`).
pub fn stream_payload<F>(bundle: &[u8], asset: &Asset, chunk: usize, mut feed: F) -> core::result::Result<usize, Fault>
where
    F: FnMut(&[u8]),
{
    let end = asset.offset.checked_add(asset.len).ok_or(Fault::Truncated)?;
    let payload = bundle.get(asset.offset..end).ok_or(Fault::Truncated)?;
    let step = if chunk == 0 { 1 } else { chunk };
    let mut pos = 0usize;
    let mut reads = 0usize;
    while pos < payload.len() {
        let next = pos.saturating_add(step).min(payload.len());
        let Some(piece) = payload.get(pos..next) else {
            return Err(Fault::Truncated);
        };
        feed(piece);
        pos = next;
        reads = reads.saturating_add(1);
    }
    Ok(reads)
}

/// Streaming SHA-256 over a payload delivered in arbitrary chunks.
#[cfg(feature = "digest")]
pub struct Verifier {
    hasher: sha2::Sha256,
    expected: [u8; 32],
    remaining: usize,
    kind: Kind,
}

#[cfg(feature = "digest")]
impl Verifier {
    pub fn new(asset: &Asset) -> Self {
        use sha2::Digest;
        Self {
            hasher: sha2::Sha256::new(),
            expected: asset.digest,
            remaining: asset.len,
            kind: asset.kind,
        }
    }

    pub fn update(&mut self, chunk: &[u8]) -> core::result::Result<(), Fault> {
        use sha2::Digest;
        if chunk.len() > self.remaining {
            return Err(Fault::Truncated);
        }
        self.remaining -= chunk.len();
        self.hasher.update(chunk);
        Ok(())
    }

    pub fn finish(self) -> core::result::Result<(), Fault> {
        use sha2::Digest;
        if self.remaining != 0 {
            return Err(Fault::Truncated);
        }
        let digest: [u8; 32] = self.hasher.finalize().into();
        if digest != self.expected {
            return Err(Fault::Digest(self.kind));
        }
        Ok(())
    }

    /// Verify a mapped payload in `chunk` byte pieces (models XIP reads).
    pub fn verify_mapped(bundle: &[u8], asset: &Asset, chunk: usize) -> core::result::Result<usize, Fault> {
        let mut verifier = Self::new(asset);
        let payload = &bundle[asset.offset..asset.offset + asset.len];
        let mut reads = 0;
        for piece in payload.chunks(chunk.max(1)) {
            verifier.update(piece)?;
            reads += 1;
        }
        verifier.finish()?;
        Ok(reads)
    }
}

impl From<Fault> for Error {
    fn from(_: Fault) -> Self {
        Error::Firmware
    }
}

pub fn check(result: core::result::Result<(), Fault>) -> Result<()> {
    result.map_err(Error::from)
}
