use core::cell::{Cell, RefCell};

#[cfg(feature = "sd-block-write")]
use super::SdWrite;
use super::{Error, SECTOR_BYTES, SdRead};

#[cfg(feature = "sd-streaming")]
mod streaming;
#[cfg(feature = "sd-streaming")]
pub use streaming::{STEP_BYTES, Ticket};

/// Board transport owns SPI, CS, card detect, and a monotonic microsecond clock.
/// An exchange must itself be bounded by the transport's I/O timeout.
/// Bytes of a written sector between two looks at the card: one FIFO of the
/// controller, 5 us at 12 MHz. A replaced card sees no more than this, and
/// never the checksum.
const TURN: usize = 8;

pub trait Transport {
    /// Runs a synchronous SPI slice: a read, one sector written or a status. A transport may pin its already
    /// leased register binding until the slice returns.
    fn read_turn<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        f(self)
    }

    fn present(&self) -> bool;
    /// A latched media-change counter, changed even when a remove/insert pair
    /// takes place between calls to the transport.
    fn media_generation(&self) -> u32;
    fn now_us(&self) -> u64;
    fn select(&mut self, selected: bool) -> Result<(), Error>;
    fn exchange(&mut self, byte: u8) -> Result<u8, Error>;
    /// Clocks in at most one sector with 0xff on MOSI. The caller checks the
    /// media generation afterwards.
    fn receive(&mut self, out: &mut [u8]) -> Result<(), Error> {
        for byte in out {
            *byte = transfer(self, 0xff)?;
        }
        Ok(())
    }
    /// Clocks out at most [`TURN`] bytes. The caller checks the media
    /// generation afterwards.
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        for &byte in data {
            transfer(self, byte)?;
        }
        Ok(())
    }
    fn set_frequency(&mut self, hz: u32) -> Result<(), Error>;
}

pub struct SpiSd<T> {
    transport: RefCell<T>,
    block_addressed: bool,
    sectors: u32,
    generation: u32,
    removed: Cell<bool>,
    #[cfg(feature = "sd-streaming")]
    read_job: RefCell<Option<streaming::Job>>,
    #[cfg(feature = "sd-streaming")]
    read_sequence: Cell<u32>,
    /// The verified file on this card, if there is one.
    #[cfg(feature = "sd-streaming")]
    watch: super::receipt::Watch,
    #[cfg(feature = "sd-block-write")]
    write_fault: bool,
}

impl<T: Transport> SpiSd<T> {
    /// Initializes SD v1/v2 over SPI. Ownership stays with the caller on
    /// failure, allowing a retry after insertion or a controlled power cycle.
    pub fn initialize(mut transport: T) -> Result<Self, (T, Error)> {
        let generation = transport.media_generation();
        let (block_addressed, sectors) = match initialize(&mut transport) {
            Ok(info) => info,
            Err(error) => return Err((transport, error)),
        };
        if !transport.present() || transport.media_generation() != generation {
            return Err((transport, Error::NoCard));
        }
        Ok(Self {
            transport: RefCell::new(transport),
            block_addressed,
            sectors,
            generation,
            removed: Cell::new(false),
            #[cfg(feature = "sd-streaming")]
            read_job: RefCell::new(None),
            #[cfg(feature = "sd-streaming")]
            read_sequence: Cell::new(0),
            #[cfg(feature = "sd-streaming")]
            watch: super::receipt::Watch::new(),
            #[cfg(feature = "sd-block-write")]
            write_fault: false,
        })
    }

    /// Watches the sectors of a file for writes. See [`super::receipt`].
    #[cfg(feature = "sd-streaming")]
    pub fn watch(&self, place: super::receipt::Place) {
        self.watch.start(place);
    }

    /// What was said about the watched file, if nothing has touched it since.
    #[cfg(feature = "sd-streaming")]
    pub fn receipt(&self) -> Option<super::receipt::Receipt> {
        self.watch.receipt().filter(|_| self.media_valid())
    }

    /// The watched file was fully verified, all of it since `watch`. False if
    /// the watch was broken meanwhile: then nothing is recorded.
    #[cfg(feature = "sd-streaming")]
    pub fn certify(&self, receipt: super::receipt::Receipt) -> bool {
        self.media_valid() && self.watch.certify(receipt)
    }

    pub fn into_transport(self) -> T {
        #[cfg(feature = "sd-streaming")]
        {
            let mut card = self;
            if let Some(job) = card.read_job.get_mut() {
                let _ = job.release(card.transport.get_mut(), card.generation);
            }
            card.transport.into_inner()
        }
        #[cfg(not(feature = "sd-streaming"))]
        self.transport.into_inner()
    }

    /// Check card status at a command boundary. I/O is synchronous and the
    /// driver has no local write cache.
    pub fn synchronize(&self) -> Result<(), Error> {
        #[cfg(feature = "sd-streaming")]
        if self.read_job.borrow().is_some() {
            return Err(Error::Io);
        }
        if !self.media_valid() {
            return Err(Error::NoCard);
        }
        #[cfg(feature = "sd-block-write")]
        if self.write_fault {
            return Err(Error::Io);
        }
        let mut bus = self.transport.try_borrow_mut().map_err(|_| Error::Io)?;
        let result = bus.read_turn(|bus| transaction(bus, |bus| check_status(bus)));
        drop(bus);
        if !self.media_valid() {
            Err(Error::NoCard)
        } else {
            result
        }
    }

    fn address(&self, lba: u32) -> Result<u32, Error> {
        if lba >= self.sectors {
            return Err(Error::Io);
        }
        if self.block_addressed {
            Ok(lba)
        } else {
            lba.checked_mul(SECTOR_BYTES as u32)
                .ok_or(Error::Unsupported)
        }
    }
}

impl<T: Transport> SdRead for SpiSd<T> {
    fn media_valid(&self) -> bool {
        let Ok(transport) = self.transport.try_borrow() else {
            return !self.removed.get();
        };
        if !transport.present() || transport.media_generation() != self.generation {
            self.removed.set(true);
        }
        !self.removed.get()
    }

    fn sector_count(&self) -> u32 {
        self.sectors
    }

    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        self.read_sectors(lba, out)
    }

    /// CMD18 for a run, CMD17 for one sector and for whatever a run did not
    /// deliver. A damaged answer of the same card is asked for once more: a
    /// read has no side effect on it. A silent card already used its 100 ms.
    fn read_sectors(&self, lba: u32, out: &mut [u8]) -> Result<(), Error> {
        #[cfg(feature = "sd-streaming")]
        if self.read_job.borrow().is_some() {
            return Err(Error::Io);
        }
        let mut rest = out.as_chunks_mut().0;
        // A card may report an address error when it reads ahead past its
        // last sector, so that one is always read alone.
        let mut run = u64::from(lba) + (rest.len() as u64) < u64::from(self.sectors);
        let mut lba = lba;
        let mut again = false;
        while !rest.is_empty() {
            let address = self.address(lba)?;
            if !self.media_valid() {
                return Err(Error::NoCard);
            }
            let count = if run { rest.len() } else { 1 };
            let mut transport = self.transport.try_borrow_mut().map_err(|_| Error::Io)?;
            let (done, result) = transport
                .read_turn(|bus| read_run(bus, address, self.generation, &mut rest[..count]));
            drop(transport);
            if result == Err(Error::NoCard) || !self.media_valid() {
                self.removed.set(true);
                return Err(Error::NoCard);
            }
            if result.is_err() && (!retryable(result) || again && done == 0) {
                return result;
            }
            // The tries of a sector start over when a run gives way to it.
            again = result.is_err() && count == 1;
            run = false;
            rest = &mut rest[done..];
            lba += done as u32;
        }
        Ok(())
    }
}

/// One transaction. Returns how many leading sectors arrived with a good CRC,
/// and what ended it.
fn read_run(
    bus: &mut impl Transport,
    address: u32,
    generation: u32,
    sectors: &mut [[u8; SECTOR_BYTES]],
) -> (usize, Result<(), Error>) {
    let mut done = 0;
    let multiple = sectors.len() > 1;
    let result = transaction(bus, |bus| {
        if command(bus, if multiple { 18 } else { 17 }, address)? != 0 {
            return Err(Error::Io);
        }
        let mut result = Ok(());
        for sector in sectors {
            result = read_data(bus, sector);
            if bus.media_generation() != generation {
                return Err(Error::NoCard);
            }
            if result.is_err() {
                break;
            }
            done += 1;
        }
        if multiple {
            // The card sends until it is told to stop, after an error too.
            // If the end is unclear, a single read shows whether it is well.
            let stopped = stop(bus);
            if result.is_ok() && stopped.is_err() {
                done -= 1;
                return stopped.map_err(|error| {
                    if error == Error::Timeout {
                        Error::Io
                    } else {
                        error
                    }
                });
            }
        }
        result
    });
    (done, result)
}

/// CMD12. One byte of the interrupted data follows the command, then the
/// response, then zeros while the card is busy.
fn stop(bus: &mut impl Transport) -> Result<(), Error> {
    send_command(bus, 12, 0)?;
    transfer(bus, 0xff)?;
    if answer(bus)? != 0 {
        return Err(Error::Io);
    }
    poll(bus, 100_000, |byte| byte == 0xff).map(|_| ())
}

/// Clocks the card until `accept` takes a byte, for a bounded time even if
/// the transport's clock stops.
fn poll(bus: &mut impl Transport, limit_us: u32, accept: impl Fn(u8) -> bool) -> Result<u8, Error> {
    let deadline = bus.now_us().saturating_add(u64::from(limit_us));
    for _ in 0..limit_us + limit_us / 2 {
        if bus.now_us() >= deadline {
            break;
        }
        let byte = transfer(bus, 0xff)?;
        if accept(byte) {
            return Ok(byte);
        }
    }
    Err(Error::Timeout)
}

#[cfg(feature = "sd-block-write")]
impl<T: Transport> SdWrite for SpiSd<T> {
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
        self.program(lba, 1, data)
    }

    /// One CMD25. Cards take far longer for as many single sectors: D-26.
    fn write_zeros(&mut self, lba: u32, count: u32) -> Result<(), Error> {
        self.program(lba, count, &[0; SECTOR_BYTES])
    }

    fn changing(&mut self, _lba: u32) {
        #[cfg(feature = "sd-streaming")]
        self.watch.changing(_lba);
    }

    fn sync(&mut self) -> Result<(), Error> {
        self.synchronize()
    }
}

#[cfg(feature = "sd-block-write")]
impl<T: Transport> SpiSd<T> {
    /// Writes the same sector `count` times: CMD24 for one, CMD25 for a run.
    fn program(&mut self, lba: u32, count: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
        #[cfg(feature = "sd-streaming")]
        if self.read_job.get_mut().is_some() {
            return Err(Error::Io);
        }
        let last = count
            .checked_sub(1)
            .and_then(|more| lba.checked_add(more))
            .ok_or(Error::Io)?;
        for lba in lba..=last {
            self.changing(lba);
        }
        self.address(last)?;
        let address = self.address(lba)?;
        if !self.media_valid() {
            return Err(Error::NoCard);
        }
        if self.write_fault {
            return Err(Error::Io);
        }

        let generation = self.generation;
        let bus = self.transport.get_mut();
        let result = bus.read_turn(|bus| {
            transaction(bus, |bus| {
                same_media(bus, generation)?;
                if command(bus, if count == 1 { 24 } else { 25 }, address)? != 0 {
                    return Err(Error::Io);
                }
                if count == 1 {
                    return write_data(bus, generation, 0xfe, data);
                }
                for _ in 0..count {
                    let sent = write_data(bus, generation, 0xfc, data);
                    if matches!(sent, Err(Error::Corrupt | Error::Io)) {
                        // A refused block: the card waits for CMD12.
                        let _ = stop(bus);
                    }
                    sent?;
                }
                // The stop token, one byte without a meaning, then busy.
                transfer(bus, 0xfd)?;
                transfer(bus, 0xff)?;
                programmed(bus, generation)
            })?;
            same_media(bus, generation)?;
            transaction(bus, |bus| check_status(bus))
        });

        if same_media(bus, generation).is_err() {
            self.removed.set(true);
            return Err(Error::NoCard);
        }
        self.write_fault = result.is_err();
        // Where a failed write went is not known.
        #[cfg(feature = "sd-streaming")]
        if result.is_err() {
            self.watch.start(Default::default());
        }
        result
    }
}

#[cfg(feature = "sd-block-write")]
fn same_media(bus: &impl Transport, generation: u32) -> Result<(), Error> {
    if bus.present() && bus.media_generation() == generation {
        Ok(())
    } else {
        Err(Error::NoCard)
    }
}

#[cfg(feature = "sd-block-write")]
fn write_data(
    bus: &mut impl Transport,
    generation: u32,
    token: u8,
    data: &[u8; SECTOR_BYTES],
) -> Result<(), Error> {
    let mut crc = 0;
    transfer(bus, 0xff)?;
    transfer(bus, token)?;
    for turn in data.chunks(TURN) {
        same_media(bus, generation)?;
        bus.send(turn)?;
        crc = turn.iter().fold(crc, |crc, &byte| crc16_byte(crc, byte));
    }
    let mut send = |byte| {
        same_media(bus, generation)?;
        transfer(bus, byte)
    };
    for byte in crc.to_be_bytes() {
        send(byte)?;
    }
    match send(0xff)? & 0x1f {
        0x05 => {}
        0x0b => return Err(Error::Corrupt),
        _ => return Err(Error::Io),
    }
    programmed(bus, generation)
}

/// Waits until the card has taken what was sent.
#[cfg(feature = "sd-block-write")]
fn programmed(bus: &mut impl Transport, generation: u32) -> Result<(), Error> {
    let deadline = bus.now_us().saturating_add(250_000);
    // Bound the wait even if the transport clock stops.
    for _ in 0..400_000 {
        if bus.now_us() >= deadline {
            break;
        }
        same_media(bus, generation)?;
        if transfer(bus, 0xff)? == 0xff {
            return Ok(());
        }
    }
    Err(Error::Timeout)
}

fn check_status(bus: &mut impl Transport) -> Result<(), Error> {
    let first = command(bus, 13, 0)?;
    let second = transfer(bus, 0xff)?;
    if first == 0 && second == 0 {
        Ok(())
    } else {
        Err(Error::Io)
    }
}

fn initialize(bus: &mut impl Transport) -> Result<(bool, u32), Error> {
    if !bus.present() {
        return Err(Error::NoCard);
    }
    bus.set_frequency(400_000)?;
    bus.select(false)?;
    for _ in 0..10 {
        transfer(bus, 0xff)?;
    }
    if response(bus, 0, 0)? != 1 {
        return Err(Error::Io);
    }
    let v2 = transaction(bus, |bus| match command(bus, 8, 0x1aa)? {
        1 => {
            if read_word(bus)? & 0xfff != 0x1aa {
                return Err(Error::Unsupported);
            }
            Ok(true)
        }
        5 => Ok(false),
        _ => Err(Error::Io),
    })?;
    let deadline = bus.now_us().saturating_add(1_000_000);
    let mut ready = false;
    for _ in 0..4096 {
        if bus.now_us() >= deadline {
            break;
        }
        if response(bus, 55, 0)? != 1 {
            return Err(Error::Unsupported);
        }
        match response(bus, 41, if v2 { 1 << 30 } else { 0 })? {
            0 => {
                ready = true;
                break;
            }
            1 => {}
            _ => return Err(Error::Io),
        }
    }
    if !ready {
        return Err(Error::Timeout);
    }
    let ocr = transaction(bus, |bus| {
        if command(bus, 58, 0)? != 0 {
            return Err(Error::Io);
        }
        read_word(bus)
    })?;
    if ocr & (1 << 31) == 0 || ocr & 0x0030_0000 == 0 {
        return Err(Error::Unsupported);
    }
    let block_addressed = v2 && ocr & (1 << 30) != 0;
    if !block_addressed && response(bus, 16, SECTOR_BYTES as u32)? != 0 {
        return Err(Error::Unsupported);
    }
    let mut csd = [0; 16];
    transaction(bus, |bus| {
        if command(bus, 9, 0)? != 0 {
            return Err(Error::Io);
        }
        read_data(bus, &mut csd)
    })?;
    let sectors = capacity(&csd, block_addressed)?;
    bus.set_frequency(12_000_000)?;
    Ok((block_addressed, sectors))
}

fn capacity(csd: &[u8; 16], block_addressed: bool) -> Result<u32, Error> {
    match (csd[0] >> 6, block_addressed) {
        (1, true) => {
            let size = u32::from_be_bytes([0, csd[7] & 0x3f, csd[8], csd[9]]);
            (size + 1).checked_mul(1024).ok_or(Error::Unsupported)
        }
        (0, false) => {
            let read_shift = csd[5] & 0x0f;
            if !(9..=11).contains(&read_shift) {
                return Err(Error::Unsupported);
            }
            let size =
                (u32::from(csd[6] & 3) << 10) | (u32::from(csd[7]) << 2) | u32::from(csd[8] >> 6);
            let multiplier = ((csd[9] & 3) << 1) | (csd[10] >> 7);
            Ok((size + 1) << (read_shift - 9 + multiplier + 2))
        }
        _ => Err(Error::Unsupported),
    }
}

/// The card answered, but with an error or a bad CRC.
fn retryable(result: Result<(), Error>) -> bool {
    matches!(result, Err(Error::Corrupt | Error::Io))
}

fn response(bus: &mut impl Transport, number: u8, argument: u32) -> Result<u8, Error> {
    transaction(bus, |bus| command(bus, number, argument))
}

fn transaction<T: Transport, R>(
    bus: &mut T,
    operation: impl FnOnce(&mut T) -> Result<R, Error>,
) -> Result<R, Error> {
    let result = bus.select(true).and_then(|()| operation(bus));
    // CS must be deasserted on a timeout, removal or bus error, before the
    // next user of the SPI bus. Provide eight trailing clocks with CS high.
    let release = bus.select(false).and_then(|()| bus.exchange(0xff));
    let value = result?;
    release?;
    Ok(value)
}

fn transfer(bus: &mut (impl Transport + ?Sized), byte: u8) -> Result<u8, Error> {
    if !bus.present() {
        return Err(Error::NoCard);
    }
    bus.exchange(byte)
}

fn command(bus: &mut impl Transport, number: u8, argument: u32) -> Result<u8, Error> {
    send_command(bus, number, argument)?;
    answer(bus)
}

fn send_command(bus: &mut impl Transport, number: u8, argument: u32) -> Result<(), Error> {
    transfer(bus, 0xff)?;
    let [a, b, c, d] = argument.to_be_bytes();
    let frame = [0x40 | number, a, b, c, d];
    for byte in frame {
        transfer(bus, byte)?;
    }
    transfer(bus, crc7(frame))?;
    Ok(())
}

fn answer(bus: &mut impl Transport) -> Result<u8, Error> {
    for _ in 0..8 {
        let result = transfer(bus, 0xff)?;
        if result & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err(Error::Timeout)
}

fn crc7(bytes: [u8; 5]) -> u8 {
    let mut crc = 0;
    for mut byte in bytes {
        for _ in 0..8 {
            crc <<= 1;
            if (byte ^ crc) & 0x80 != 0 {
                crc ^= 0x09;
            }
            byte <<= 1;
        }
    }
    (crc << 1) | 1
}

fn read_word(bus: &mut impl Transport) -> Result<u32, Error> {
    let mut bytes = [0; 4];
    for byte in &mut bytes {
        *byte = transfer(bus, 0xff)?;
    }
    Ok(u32::from_be_bytes(bytes))
}

fn read_data(bus: &mut impl Transport, out: &mut [u8]) -> Result<(), Error> {
    if poll(bus, 100_000, |byte| byte != 0xff)? != 0xfe {
        return Err(Error::Io);
    }
    bus.receive(out)?;
    let received = u16::from_be_bytes([transfer(bus, 0xff)?, transfer(bus, 0xff)?]);
    if crc16(0, out) == received {
        Ok(())
    } else {
        Err(Error::Corrupt)
    }
}

fn crc16(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |crc, &byte| crc16_byte(crc, byte))
}

/// CCITT polynomial 0x1021, eight bits at once and without a table: the byte
/// leaving the register is folded with its own high nibble, then enters at the
/// positions of x^12, x^5 and 1.
fn crc16_byte(crc: u16, byte: u8) -> u16 {
    let mut out = (crc >> 8) ^ u16::from(byte);
    out ^= out >> 4;
    (crc << 8) ^ (out << 12) ^ (out << 5) ^ out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc16_equals_the_definition_for_every_state_and_byte() {
        for crc in 0..=u16::MAX {
            for byte in 0..=u8::MAX {
                let mut want = crc ^ u16::from(byte) << 8;
                for _ in 0..8 {
                    want = (want << 1) ^ if want & 0x8000 != 0 { 0x1021 } else { 0 };
                }
                assert_eq!(crc16_byte(crc, byte), want);
            }
        }
        assert_eq!(crc16(0, b"123456789"), 0x31c3);
        // The SD specification's example: a sector of 0xff.
        assert_eq!(crc16(0, &[0xff; 512]), 0x7fa1);
    }
}
