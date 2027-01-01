//! Safe, `no_std` Rust SDK API for LittleDOʳS XMEM (Extended Memory / PSRAM).
//!
//! Handle-only interface: never exposes raw pointers into PSRAM, preserving
//! XAP isolation and backward compatibility with ABI v1.0 and v1.1 Cores.

use crate::{Api, INVALID, IO, UNSUPPORTED, extended_memory as wire};

#[inline(always)]
fn le_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Opaque, generation-checked handle to an OS-managed PSRAM region.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PsramHandle(u32);

impl PsramHandle {
    #[inline(always)]
    pub const fn token(self) -> u32 {
        self.0
    }
}

/// Capability discovery descriptor (ABI v1.1 `CAPS` with automatic v1.0 fallback).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PsramCaps {
    pub present: bool,
    pub api_major: u8,
    pub api_minor: u8,
    pub flags: u32,
    pub capacity_bytes: u32,
    pub max_transfer_bytes: u32,
    pub min_alignment: u32,
    pub page_size: u32,
    pub profile: u32,
    pub sck_hz: u32,
    pub chunk_bytes: u32,
}

impl PsramCaps {
    pub const UNAVAILABLE: Self = Self {
        present: false,
        api_major: 0,
        api_minor: 0,
        flags: 0,
        capacity_bytes: 0,
        max_transfer_bytes: 0,
        min_alignment: 8,
        page_size: 1024,
        profile: wire::PROFILE_SAFE,
        sck_hz: 0,
        chunk_bytes: 0,
    };

    pub const fn supports_dma(&self) -> bool {
        self.flags & (wire::CAN_DMA_READ | wire::CAN_DMA_WRITE) != 0
    }

    pub const fn supports_copy(&self) -> bool {
        self.flags & wire::CAN_COPY != 0
    }
}

/// Accounting snapshot from `INFO`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PsramInfo {
    pub kind: u32,
    pub capabilities: u32,
    pub capacity: u32,
    pub allocated: u32,
    pub free: u32,
    pub largest_free: u32,
    pub quarantined: u32,
    pub allocations: u32,
}

/// Driver counters from ABI v1.1 `STATS`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PsramStats {
    pub reads: u32,
    pub writes: u32,
    pub fills: u32,
    pub read_kib: u32,
    pub write_kib: u32,
    pub timeouts: u32,
    pub aborts: u32,
    pub errors: u32,
}

/// Stateless handle-based client bound to an XAP's `Api` table and `owner` ID.
#[derive(Clone, Copy)]
pub struct PsramClient<'a> {
    api: &'a Api,
    owner: u32,
}

impl<'a> PsramClient<'a> {
    #[inline(always)]
    pub const fn new(api: &'a Api, owner: u32) -> Self {
        Self { api, owner }
    }

    #[inline(always)]
    fn call(&self, op: u32, input: &[u8], output: &mut [u8]) -> i32 {
        // SAFETY: `self.api` is provided by the Core loader for this XAP lifetime;
        // slice pointers and lengths are valid for the synchronous dispatch duration.
        unsafe {
            (self.api.dispatch)(
                self.owner,
                op,
                input.as_ptr(),
                input.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        }
    }

    /// Returns `true` if PSRAM is detected and online for read/write transfers.
    pub fn available(&self) -> bool {
        self.capabilities().is_ok_and(|c| c.present)
    }

    /// Query capabilities via v1.1 `CAPS`, transparently falling back to v1.0 `INFO`.
    pub fn capabilities(&self) -> Result<PsramCaps, i32> {
        let mut ver = [0u8; 2];
        let st = self.call(wire::DISCOVER, &[], &mut ver);
        if st == UNSUPPORTED {
            return Ok(PsramCaps::UNAVAILABLE);
        }
        if st != 2 || ver[0] != wire::VERSION[0] {
            return Err(if st < 0 { st } else { INVALID });
        }

        let mut raw = [0u8; wire::CAPS_BYTES];
        if self.call(wire::CAPS, &[], &mut raw) == wire::CAPS_BYTES as i32 {
            let v = le_u32(&raw, 0);
            let flags = le_u32(&raw, 4);
            let prof_chunk = le_u32(&raw, 24);
            return Ok(PsramCaps {
                present: flags & (wire::CAN_READ | wire::CAN_WRITE) != 0,
                api_major: (v >> 16) as u8,
                api_minor: (v & 0xffff) as u8,
                flags,
                capacity_bytes: le_u32(&raw, 8),
                max_transfer_bytes: le_u32(&raw, 12),
                min_alignment: le_u32(&raw, 16),
                page_size: le_u32(&raw, 20),
                profile: prof_chunk >> 16,
                chunk_bytes: prof_chunk & 0xffff,
                sck_hz: le_u32(&raw, 28),
            });
        }

        // Fallback to ABI v1.0 `INFO`
        let info = self.info()?;
        Ok(PsramCaps {
            present: info.capabilities & (wire::CAN_READ | wire::CAN_WRITE) != 0,
            api_major: ver[0],
            api_minor: ver[1],
            flags: info.capabilities,
            capacity_bytes: info.capacity,
            max_transfer_bytes: 4096,
            min_alignment: 8,
            page_size: 1024,
            profile: wire::PROFILE_SAFE,
            sck_hz: 0,
            chunk_bytes: 0,
        })
    }

    pub fn info(&self) -> Result<PsramInfo, i32> {
        let mut raw = [0u8; wire::INFO_BYTES];
        let st = self.call(wire::INFO, &[], &mut raw);
        if st != wire::INFO_BYTES as i32 {
            return Err(if st < 0 { st } else { INVALID });
        }
        Ok(PsramInfo {
            kind: le_u32(&raw, 0),
            capabilities: le_u32(&raw, 4),
            capacity: le_u32(&raw, 8),
            allocated: le_u32(&raw, 12),
            free: le_u32(&raw, 16),
            largest_free: le_u32(&raw, 20),
            quarantined: le_u32(&raw, 24),
            allocations: le_u32(&raw, 28),
        })
    }

    pub fn stats(&self) -> Result<PsramStats, i32> {
        let mut raw = [0u8; wire::STATS_BYTES];
        let st = self.call(wire::STATS, &[], &mut raw);
        if st != wire::STATS_BYTES as i32 {
            return Err(if st < 0 { st } else { INVALID });
        }
        Ok(PsramStats {
            reads: le_u32(&raw, 0),
            writes: le_u32(&raw, 4),
            fills: le_u32(&raw, 8),
            read_kib: le_u32(&raw, 12),
            write_kib: le_u32(&raw, 16),
            timeouts: le_u32(&raw, 20),
            aborts: le_u32(&raw, 24),
            errors: le_u32(&raw, 28),
        })
    }

    pub fn alloc(&self, bytes: u32, alignment: u32) -> Result<PsramHandle, i32> {
        let mut req = [0u8; 8];
        req[..4].copy_from_slice(&bytes.to_le_bytes());
        req[4..8].copy_from_slice(&alignment.max(8).to_le_bytes());
        let mut out = [0u8; 4];
        let st = self.call(wire::ALLOCATE, &req, &mut out);
        if st == 4 {
            Ok(PsramHandle(u32::from_le_bytes(out)))
        } else {
            Err(if st < 0 { st } else { INVALID })
        }
    }

    pub fn alloc_buffer(&self, bytes: u32, alignment: u32) -> Result<PsramBuffer<'a>, i32> {
        let handle = self.alloc(bytes, alignment)?;
        Ok(PsramBuffer {
            client: *self,
            handle,
            len: bytes,
        })
    }

    pub fn free(&self, handle: PsramHandle) -> Result<(), i32> {
        match self.call(wire::RELEASE, &handle.0.to_le_bytes(), &mut []) {
            0 => Ok(()),
            st => Err(st),
        }
    }

    pub fn validate(&self, handle: PsramHandle) -> Result<(), i32> {
        match self.call(wire::VALIDATE, &handle.0.to_le_bytes(), &mut []) {
            0 => Ok(()),
            st => Err(st),
        }
    }

    fn check_complete(status: i32, header: &[u8], want: usize, expected: i32) -> Result<(), i32> {
        if status < 0 {
            return Err(status);
        }
        if status != expected || le_u32(header, 0) as usize != want || le_u32(header, 4) != 0 {
            return Err(IO);
        }
        Ok(())
    }

    /// Zero-copy framed read: `framed[..8]` receives the transfer header, `framed[8..]` receives payload.
    pub fn read_framed(&self, handle: PsramHandle, offset: u32, framed: &mut [u8]) -> Result<(), i32> {
        if framed.len() < wire::TRANSFER_HEADER {
            return Err(INVALID);
        }
        let mut req = [0u8; 8];
        req[..4].copy_from_slice(&handle.0.to_le_bytes());
        req[4..8].copy_from_slice(&offset.to_le_bytes());
        let st = self.call(wire::READ, &req, framed);
        Self::check_complete(st, &framed[..8], framed.len() - 8, framed.len() as i32)
    }

    /// Zero-copy framed write: `framed[..8]` is overwritten with `(token, offset)`, `framed[8..]` is payload.
    pub fn write_framed(&self, handle: PsramHandle, offset: u32, framed: &mut [u8]) -> Result<(), i32> {
        if framed.len() < wire::TRANSFER_HEADER {
            return Err(INVALID);
        }
        framed[..4].copy_from_slice(&handle.0.to_le_bytes());
        framed[4..8].copy_from_slice(&offset.to_le_bytes());
        let mut hdr = [0u8; 8];
        let st = self.call(wire::WRITE, framed, &mut hdr);
        Self::check_complete(st, &hdr, framed.len() - 8, 8)
    }

    /// General slice read with automatic chunking (no caller framing required).
    pub fn read(&self, handle: PsramHandle, offset: u32, dst: &mut [u8]) -> Result<(), i32> {
        let mut staging = [0u8; 8 + 512];
        let mut done = 0usize;
        while done < dst.len() {
            let chunk = (dst.len() - done).min(512);
            self.read_framed(handle, offset + done as u32, &mut staging[..8 + chunk])?;
            dst[done..done + chunk].copy_from_slice(&staging[8..8 + chunk]);
            done += chunk;
        }
        Ok(())
    }

    /// General slice write with automatic chunking (no caller framing required).
    pub fn write(&self, handle: PsramHandle, offset: u32, src: &[u8]) -> Result<(), i32> {
        let mut staging = [0u8; 8 + 512];
        let mut done = 0usize;
        while done < src.len() {
            let chunk = (src.len() - done).min(512);
            staging[8..8 + chunk].copy_from_slice(&src[done..done + chunk]);
            self.write_framed(handle, offset + done as u32, &mut staging[..8 + chunk])?;
            done += chunk;
        }
        Ok(())
    }

    pub fn fill(&self, handle: PsramHandle, offset: u32, len: u32, value: u8) -> Result<(), i32> {
        let mut req = [0u8; 13];
        req[..4].copy_from_slice(&handle.0.to_le_bytes());
        req[4..8].copy_from_slice(&offset.to_le_bytes());
        req[8..12].copy_from_slice(&len.to_le_bytes());
        req[12] = value;
        let mut hdr = [0u8; 8];
        let st = self.call(wire::FILL, &req, &mut hdr);
        Self::check_complete(st, &hdr, len as usize, 8)
    }

    /// Overlap-safe PSRAM-to-PSRAM copy (ABI v1.1 `COPY` with v1.0 fallback).
    pub fn copy(
        &self,
        src: PsramHandle,
        src_offset: u32,
        dst: PsramHandle,
        dst_offset: u32,
        len: u32,
    ) -> Result<(), i32> {
        let mut req = [0u8; 20];
        req[0..4].copy_from_slice(&src.0.to_le_bytes());
        req[4..8].copy_from_slice(&src_offset.to_le_bytes());
        req[8..12].copy_from_slice(&dst.0.to_le_bytes());
        req[12..16].copy_from_slice(&dst_offset.to_le_bytes());
        req[16..20].copy_from_slice(&len.to_le_bytes());
        let mut hdr = [0u8; 8];
        let st = self.call(wire::COPY, &req, &mut hdr);
        if st != UNSUPPORTED {
            return Self::check_complete(st, &hdr, len as usize, 8);
        }
        // Fallback for v1.0 Cores without COPY
        let mut buf = [0u8; 256];
        let mut done = 0u32;
        while done < len {
            let chunk = (len - done).min(buf.len() as u32);
            self.read(src, src_offset + done, &mut buf[..chunk as usize])?;
            self.write(dst, dst_offset + done, &buf[..chunk as usize])?;
            done += chunk;
        }
        Ok(())
    }
}

/// RAII-managed PSRAM allocation. Automatically frees on `Drop`; OS `retire_owner`
/// also reclaims the region on abnormal XAP termination.
pub struct PsramBuffer<'a> {
    client: PsramClient<'a>,
    handle: PsramHandle,
    len: u32,
}

impl<'a> PsramBuffer<'a> {
    #[inline(always)]
    pub const fn handle(&self) -> PsramHandle {
        self.handle
    }

    #[inline(always)]
    pub const fn len(&self) -> u32 {
        self.len
    }

    #[inline(always)]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn region(&self, offset: u32, len: u32) -> Result<PsramRegion<'a>, i32> {
        if offset.checked_add(len).is_none_or(|end| end > self.len) {
            return Err(INVALID);
        }
        Ok(PsramRegion {
            client: self.client,
            handle: self.handle,
            base: offset,
            len,
        })
    }

    pub fn as_region(&self) -> PsramRegion<'a> {
        PsramRegion {
            client: self.client,
            handle: self.handle,
            base: 0,
            len: self.len,
        }
    }

    pub fn read(&self, offset: u32, dst: &mut [u8]) -> Result<(), i32> {
        self.as_region().read(offset, dst)
    }

    pub fn write(&self, offset: u32, src: &[u8]) -> Result<(), i32> {
        self.as_region().write(offset, src)
    }

    pub fn fill(&self, offset: u32, len: u32, value: u8) -> Result<(), i32> {
        self.as_region().fill(offset, len, value)
    }
}

impl Drop for PsramBuffer<'_> {
    fn drop(&mut self) {
        let _ = self.client.free(self.handle);
    }
}

/// Bounds-checked view into a `PsramBuffer`.
#[derive(Clone, Copy)]
pub struct PsramRegion<'a> {
    client: PsramClient<'a>,
    handle: PsramHandle,
    base: u32,
    len: u32,
}

impl<'a> PsramRegion<'a> {
    #[inline(always)]
    pub const fn len(&self) -> u32 {
        self.len
    }

    #[inline(always)]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn check(&self, offset: u32, len: usize) -> Result<u32, i32> {
        let len = u32::try_from(len).map_err(|_| INVALID)?;
        if offset.checked_add(len).is_none_or(|end| end > self.len) {
            return Err(INVALID);
        }
        Ok(self.base + offset)
    }

    pub fn read(&self, offset: u32, dst: &mut [u8]) -> Result<(), i32> {
        let abs = self.check(offset, dst.len())?;
        self.client.read(self.handle, abs, dst)
    }

    pub fn write(&self, offset: u32, src: &[u8]) -> Result<(), i32> {
        let abs = self.check(offset, src.len())?;
        self.client.write(self.handle, abs, src)
    }

    pub fn fill(&self, offset: u32, len: u32, value: u8) -> Result<(), i32> {
        let abs = self.check(offset, len as usize)?;
        self.client.fill(self.handle, abs, len, value)
    }

    pub fn reader(&self) -> PsramReader<'a> {
        PsramReader { region: *self, pos: 0 }
    }

    pub fn writer(&self) -> PsramWriter<'a> {
        PsramWriter { region: *self, pos: 0 }
    }
}

/// Sequential cursor reader over a `PsramRegion`.
pub struct PsramReader<'a> {
    region: PsramRegion<'a>,
    pos: u32,
}

impl PsramReader<'_> {
    pub fn position(&self) -> u32 {
        self.pos
    }

    pub fn seek(&mut self, pos: u32) -> Result<(), i32> {
        if pos > self.region.len {
            return Err(INVALID);
        }
        self.pos = pos;
        Ok(())
    }

    pub fn read(&mut self, dst: &mut [u8]) -> Result<usize, i32> {
        let avail = (self.region.len - self.pos) as usize;
        let n = dst.len().min(avail);
        if n > 0 {
            self.region.read(self.pos, &mut dst[..n])?;
            self.pos += n as u32;
        }
        Ok(n)
    }
}

/// Sequential cursor writer over a `PsramRegion`.
pub struct PsramWriter<'a> {
    region: PsramRegion<'a>,
    pos: u32,
}

impl PsramWriter<'_> {
    pub fn position(&self) -> u32 {
        self.pos
    }

    pub fn seek(&mut self, pos: u32) -> Result<(), i32> {
        if pos > self.region.len {
            return Err(INVALID);
        }
        self.pos = pos;
        Ok(())
    }

    pub fn write(&mut self, src: &[u8]) -> Result<usize, i32> {
        let avail = (self.region.len - self.pos) as usize;
        let n = src.len().min(avail);
        if n > 0 {
            self.region.write(self.pos, &src[..n])?;
            self.pos += n as u32;
        }
        Ok(n)
    }
}

/// App-side opt-in read-only line cache (0 B Core SRAM overhead).
/// Supports line sizes 128 B / 256 B / 512 B / 1 KiB / 2 KiB / 4 KiB.
pub struct PsramCache<'a, const SLOTS: usize, const LINE: usize> {
    region: PsramRegion<'a>,
    tags: [u32; SLOTS],
    data: [[u8; LINE]; SLOTS],
    hits: u32,
    misses: u32,
}

impl<'a, const SLOTS: usize, const LINE: usize> PsramCache<'a, SLOTS, LINE> {
    pub const fn new(region: PsramRegion<'a>) -> Self {
        Self {
            region,
            tags: [u32::MAX; SLOTS],
            data: [[0u8; LINE]; SLOTS],
            hits: 0,
            misses: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.tags = [u32::MAX; SLOTS];
    }

    pub const fn hits(&self) -> u32 {
        self.hits
    }

    pub const fn misses(&self) -> u32 {
        self.misses
    }

    /// Read `dst` at `offset`, populating fixed-size cache lines on misses.
    pub fn read(&mut self, offset: u32, dst: &mut [u8]) -> Result<(), i32> {
        if LINE == 0 || SLOTS == 0 {
            return Err(INVALID);
        }
        self.region.check(offset, dst.len())?;
        if let Err(error) = self.region.client.validate(self.region.handle) {
            self.invalidate();
            dst.fill(0);
            return Err(error);
        }
        let line_u32 = LINE as u32;
        let mut done = 0usize;
        while done < dst.len() {
            let cur = offset + done as u32;
            let block = cur / line_u32;
            let in_line = (cur % line_u32) as usize;
            let take = (dst.len() - done).min(LINE - in_line);
            let slot = (block as usize) % SLOTS;

            if self.tags[slot] == block {
                self.hits = self.hits.saturating_add(1);
            } else {
                self.misses = self.misses.saturating_add(1);
                let block_off = block * line_u32;
                let valid = (self.region.len.saturating_sub(block_off) as usize).min(LINE);
                if let Err(error) = self.region.read(block_off, &mut self.data[slot][..valid]) {
                    self.invalidate();
                    dst.fill(0);
                    return Err(error);
                }
                self.tags[slot] = block;
            }
            dst[done..done + take].copy_from_slice(&self.data[slot][in_line..in_line + take]);
            done += take;
        }
        Ok(())
    }
}
