use alloc::vec::Vec;
use core::ops::Range;

use crate::{BlockDevice, Config, Error, FLASH_OFFSET, GEOMETRY, IMAGE_SIZE};

fn block_range(
    config: Config,
    block: u32,
    offset: usize,
    len: usize,
) -> Result<Range<usize>, Error> {
    let block = block as usize;
    if block >= config.block_count
        || offset
            .checked_add(len)
            .is_none_or(|end| end > config.block_size)
    {
        return Err(Error::OutOfBounds);
    }
    let start = block
        .checked_mul(config.block_size)
        .and_then(|start| start.checked_add(offset))
        .ok_or(Error::OutOfBounds)?;
    Ok(start..start.checked_add(len).ok_or(Error::OutOfBounds)?)
}

/// Read-only flash partition adapter. The reader takes a byte offset from the
/// start of physical flash, not an XIP address.
pub struct FlashBlockDevice<F> {
    reader: F,
}

impl<F> FlashBlockDevice<F> {
    pub fn legacy(flash_capacity: usize, reader: F) -> Result<Self, Error> {
        if flash_capacity < FLASH_OFFSET as usize + IMAGE_SIZE {
            return Err(Error::InvalidConfig);
        }
        Ok(Self { reader })
    }
}

impl<F: Fn(u32, &mut [u8]) -> Result<(), Error>> BlockDevice for FlashBlockDevice<F> {
    fn config(&self) -> Config {
        GEOMETRY
    }

    fn read(&self, block: u32, offset: usize, out: &mut [u8]) -> Result<(), Error> {
        let range = block_range(GEOMETRY, block, offset, out.len())?;
        (self.reader)(FLASH_OFFSET + range.start as u32, out)
    }

    fn prog(&mut self, _block: u32, _offset: usize, _data: &[u8]) -> Result<(), Error> {
        Err(Error::Unsupported)
    }

    fn erase(&mut self, _block: u32) -> Result<(), Error> {
        Err(Error::Unsupported)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlashFault {
    /// Fail before the next program, erase, or sync, then remain off.
    PowerCut,
    /// Program a prefix, report I/O failure, then remain off.
    TornProgram { bytes: usize },
    /// Erase a prefix, report I/O failure, then remain off.
    TornErase { bytes: usize },
    /// Fail one erase before changing any bytes. Power stays on.
    EraseFailure,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FlashStats {
    pub programs: usize,
    pub erases: usize,
    pub syncs: usize,
}

impl FlashStats {
    pub fn write_boundaries(self) -> usize {
        self.programs + self.erases + self.syncs
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Program,
    Erase,
    Sync,
}

impl Operation {
    fn accepts(self, fault: FlashFault) -> bool {
        match fault {
            FlashFault::PowerCut => true,
            FlashFault::TornProgram { .. } => matches!(self, Self::Program),
            FlashFault::TornErase { .. } | FlashFault::EraseFailure => matches!(self, Self::Erase),
        }
    }
}

/// In-memory NOR with deterministic, one-shot fault injection.
pub struct VirtualFlash {
    image: Vec<u8>,
    fault: Option<(FlashFault, usize)>,
    powered: bool,
    stats: FlashStats,
}

impl VirtualFlash {
    pub fn erased() -> Result<Self, Error> {
        let mut bytes = Self::allocate_image()?;
        bytes.resize(IMAGE_SIZE, 0xff);
        Ok(Self::new(bytes))
    }

    pub fn from_image(image: &[u8]) -> Result<Self, Error> {
        if image.len() != IMAGE_SIZE {
            return Err(Error::InvalidConfig);
        }
        let mut bytes = Self::allocate_image()?;
        bytes.extend_from_slice(image);
        Ok(Self::new(bytes))
    }

    fn allocate_image() -> Result<Vec<u8>, Error> {
        let mut image = Vec::new();
        image
            .try_reserve_exact(IMAGE_SIZE)
            .map_err(|_| Error::NoSpace)?;
        Ok(image)
    }

    fn new(image: Vec<u8>) -> Self {
        Self {
            image,
            fault: None,
            powered: true,
            stats: FlashStats::default(),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.image
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.image
    }

    pub fn stats(&self) -> FlashStats {
        self.stats
    }

    pub fn arm(&mut self, fault: FlashFault) {
        self.arm_after(fault, 0);
    }

    /// Inject after this many matching physical operations. Other operations
    /// leave the countdown unchanged.
    pub fn arm_after(&mut self, fault: FlashFault, matches_to_skip: usize) {
        self.fault = Some((fault, matches_to_skip));
    }

    pub fn power_cycle(&mut self) {
        self.fault = None;
        self.powered = true;
    }

    pub fn corrupt(&mut self, address: usize, masks: &[u8]) -> Result<(), Error> {
        let end = address.checked_add(masks.len()).ok_or(Error::OutOfBounds)?;
        let bytes = self.image.get_mut(address..end).ok_or(Error::OutOfBounds)?;
        for (byte, mask) in bytes.iter_mut().zip(masks) {
            *byte ^= mask;
        }
        Ok(())
    }

    fn ensure_powered(&self) -> Result<(), Error> {
        if self.powered { Ok(()) } else { Err(Error::Io) }
    }

    fn before_write(&mut self, operation: Operation) -> Result<Option<FlashFault>, Error> {
        self.ensure_powered()?;
        match operation {
            Operation::Program => self.stats.programs += 1,
            Operation::Erase => self.stats.erases += 1,
            Operation::Sync => self.stats.syncs += 1,
        }
        let Some((fault, remaining)) = self.fault.as_mut() else {
            return Ok(None);
        };
        if !operation.accepts(*fault) {
            return Ok(None);
        }
        if *remaining != 0 {
            *remaining -= 1;
            return Ok(None);
        }
        let fault = self.fault.take().map(|(fault, _)| fault);
        if fault == Some(FlashFault::PowerCut) {
            self.powered = false;
            return Err(Error::Io);
        }
        Ok(fault)
    }
}

impl BlockDevice for VirtualFlash {
    fn config(&self) -> Config {
        GEOMETRY
    }

    fn read(&self, block: u32, offset: usize, out: &mut [u8]) -> Result<(), Error> {
        self.ensure_powered()?;
        let range = block_range(GEOMETRY, block, offset, out.len())?;
        out.copy_from_slice(&self.image[range]);
        Ok(())
    }

    fn prog(&mut self, block: u32, offset: usize, data: &[u8]) -> Result<(), Error> {
        let range = block_range(GEOMETRY, block, offset, data.len())?;
        let fault = self.before_write(Operation::Program)?;
        let target = &mut self.image[range];
        let prefix = match fault {
            Some(FlashFault::TornProgram { bytes }) => bytes.min(data.len()),
            _ => data.len(),
        };
        // A programmed zero stays zero when a page is programmed again.
        for (old, new) in target.iter_mut().zip(&data[..prefix]) {
            *old &= new;
        }
        if fault.is_some() {
            self.powered = false;
            return Err(Error::Io);
        }
        Ok(())
    }

    fn erase(&mut self, block: u32) -> Result<(), Error> {
        let range = block_range(GEOMETRY, block, 0, GEOMETRY.block_size)?;
        match self.before_write(Operation::Erase)? {
            Some(FlashFault::EraseFailure) => return Err(Error::Io),
            Some(FlashFault::TornErase { bytes }) => {
                self.image[range.start..range.start + bytes.min(GEOMETRY.block_size)].fill(0xff);
                self.powered = false;
                return Err(Error::Io);
            }
            _ => {}
        }
        self.image[range].fill(0xff);
        Ok(())
    }

    fn sync(&mut self) -> Result<(), Error> {
        self.before_write(Operation::Sync)?;
        Ok(())
    }
}
