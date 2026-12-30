use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

#[cfg(feature = "sd-streaming")]
#[test]
fn bounded_sector_steps_release_spi_and_reject_stale_completions() {
    use littledors_storage::sd::spi::STEP_BYTES;
    use std::task::Poll;
    let mut spi = VirtualSpi::card(true);
    let lines = spi.lines.clone();
    let data = [0x42; SECTOR_BYTES];
    let mut bad_crc = data_response(&data);
    *bad_crc.last_mut().unwrap() ^= 0x80;
    spi.commands.extend([
        (17, 3, data_response(&data)),
        (17, 3, vec![0]),
        // One damaged answer is read again; a second one is reported.
        (17, 3, bad_crc.clone()),
        (17, 3, data_response(&data)),
        (17, 3, bad_crc.clone()),
        (17, 3, bad_crc),
        (17, 3, vec![4]),
        (17, 3, vec![4]),
        (17, 3, data_response(&data)),
        (17, 3, data_response(&data)),
    ]);
    let card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
    let mut out = [0; SECTOR_BYTES];
    let run = |deadline, output: &mut [u8; SECTOR_BYTES]| {
        let before = lines.exchanges.get();
        let ticket = card.submit_sector_read(3, deadline).unwrap();
        assert_eq!(lines.exchanges.get(), before);
        assert_eq!(card.take_sector_read(ticket, output), Poll::Pending);
        assert_eq!(card.read_sector(3, output), Err(Error::Io));
        for _ in 0..200 {
            let before = lines.exchanges.get();
            let result = card.step_sector_read(ticket);
            assert!(lines.exchanges.get() - before <= STEP_BYTES + 1);
            if result.is_ready() {
                assert!(!lines.selected.get());
                return card.take_sector_read(ticket, output);
            }
        }
        panic!("sector did not terminate");
    };
    assert_eq!(run(u64::MAX, &mut out), Poll::Ready(Ok(())));
    assert_eq!(out, data);
    let timeout = lines.exchanges.get() as u64 * 20 + 800;
    assert_eq!(run(timeout, &mut out), Poll::Ready(Err(Error::Timeout)));
    out.fill(0);
    assert_eq!(run(u64::MAX, &mut out), Poll::Ready(Ok(())));
    assert_eq!(out, data);
    assert_eq!(run(u64::MAX, &mut out), Poll::Ready(Err(Error::Corrupt)));
    assert_eq!(run(u64::MAX, &mut out), Poll::Ready(Err(Error::Io)));

    let cancelled = card.submit_sector_read(3, u64::MAX).unwrap();
    assert_eq!(card.step_sector_read(cancelled), Poll::Pending);
    assert!(lines.selected.get());
    card.cancel_sector_read(cancelled).unwrap();
    assert!(!lines.selected.get());

    let current = card.submit_sector_read(3, u64::MAX).unwrap();
    assert_eq!(
        card.take_sector_read(cancelled, &mut out),
        Poll::Ready(Err(Error::Io))
    );
    while card.step_sector_read(current).is_pending() {}
    lines.inserted.set(false);
    lines.generation.set(1);
    lines.inserted.set(true);
    out.fill(0);
    assert_eq!(
        card.take_sector_read(current, &mut out),
        Poll::Ready(Err(Error::NoCard))
    );
    assert_eq!(out, [0; SECTOR_BYTES]);
    assert!(card.submit_sector_read(3, u64::MAX).is_err());
}

#[cfg(feature = "sd-streaming")]
#[test]
fn removal_during_each_spi_quantum_deselects_without_clocking_the_new_card() {
    use std::task::Poll;
    for budget in [32, 64, 128, 256, 512] {
        let mut spi = VirtualSpi::card(true);
        let lines = spi.lines.clone();
        spi.commands
            .push_back((17, 3, data_response(&[0x33; SECTOR_BYTES])));
        let card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        let ticket = card.submit_sector_read(3, u64::MAX).unwrap();
        assert_eq!(
            card.step_sector_read_with_budget(ticket, budget),
            Poll::Pending
        );
        let before = lines.exchanges.get();
        assert_eq!(
            card.step_sector_read_with_budget(ticket, budget),
            Poll::Pending
        );
        assert_eq!(lines.exchanges.get() - before, budget);
        lines.inserted.set(false);
        lines.generation.set(1);
        lines.inserted.set(true);
        let before = lines.exchanges.get();
        assert_eq!(
            card.step_sector_read_with_budget(ticket, budget),
            Poll::Ready(Err(Error::NoCard))
        );
        assert_eq!(lines.exchanges.get(), before);
        assert!(!lines.selected.get());
        let mut out = [0; SECTOR_BYTES];
        assert_eq!(
            card.take_sector_read(ticket, &mut out),
            Poll::Ready(Err(Error::NoCard))
        );
        assert_eq!(out, [0; SECTOR_BYTES]);
    }
}

#[cfg(feature = "sd-streaming")]
#[test]
fn vfs_worker_walks_fat_and_drains_on_cancel_removal_and_replacement() {
    use littledors_storage::{
        GEOMETRY, MountPoint, Vfs, legacy_options,
        ownership::{Owner, Ownership},
        sd::{Fat, spi::STEP_BYTES},
        sd_read::{Binding, Error as ReadError, ReadOptions, Worker},
    };
    use littlefs_rust::ImageBuilder;
    use std::task::Poll;

    let make_card = || VirtualSpi::mount_image(fat16::volume());
    let mut root = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    root.add_inline_file("/root", b"root").unwrap();
    let root = root.build().unwrap();
    let (card, lines) = make_card();
    let (replacement, _) = make_card();
    let fat = Fat::mount(&card).unwrap();
    let replacement_fat = Fat::mount(&replacement).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&root).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    let mut ownership = Ownership::new();
    ownership.mounted().unwrap();
    let owner = 4;
    let handle = vfs.open_owned(owner, "/sd/docs/readme.txt").unwrap();
    assert!(Binding::new(&mut vfs, &ownership, owner + 1, Vfs::token(handle)).is_err());
    let binding = Binding::new(&mut vfs, &ownership, owner, Vfs::token(handle)).unwrap();
    let media = binding.media();
    let mut worker = Worker::with_options(
        binding,
        ReadOptions {
            cache_data: true,
            index_clusters: true,
            fat_links: 32,
            spi_exchanges: 64,
        },
    );
    let unrelated = vfs.open("/root").unwrap();
    let mut out = [0; 6];
    let read = |worker: &mut Worker,
                vfs: &mut Vfs<'_>,
                ownership: &mut Ownership,
                offset,
                out: &mut [u8]| {
        let ticket = worker
            .submit(vfs, ownership, offset, out.len(), 0, u64::MAX)
            .unwrap();
        let mut turns = 0;
        loop {
            let before = lines.exchanges.get();
            worker.step(vfs, ownership, &card, 0);
            assert!(lines.exchanges.get() - before <= 2 * STEP_BYTES + 1);
            turns += 1;
            assert!(turns < 100);
            let mut byte = [0];
            vfs.seek(unrelated, 0).unwrap();
            vfs.read(unrelated, &mut byte).unwrap();
            assert_eq!(byte, [b'r']);
            if let Poll::Ready(result) = worker.take(vfs, ownership, ticket, 0, out) {
                assert!(ownership.drained());
                return (result.unwrap(), turns);
            }
        }
    };
    assert_eq!(
        read(&mut worker, &mut vfs, &mut ownership, 509, &mut out).0,
        3
    );
    assert_eq!(
        read(&mut worker, &mut vfs, &mut ownership, 512, &mut out[3..]).0,
        3
    );
    assert_eq!(&out, b"aaaxyz");
    let exchanges = lines.exchanges.get();
    assert_eq!(
        read(&mut worker, &mut vfs, &mut ownership, 513, &mut out[..2]),
        (2, 1)
    );
    assert_eq!(&out[..2], b"yz");
    assert_eq!(lines.exchanges.get(), exchanges);

    // Expire a completed cache hit before consumption. No stale bytes escape.
    let ticket = worker.submit(&mut vfs, &ownership, 513, 2, 0, 3).unwrap();
    worker.step(&mut vfs, &mut ownership, &card, 0);
    out.fill(0);
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, 3, &mut out),
        Poll::Ready(Err(ReadError::Timeout))
    );
    assert_eq!(out, [0; 6]);

    let now = lines.exchanges.get() as u64 * 20;
    let deadline = now + 500;
    let ticket = worker
        .submit(&mut vfs, &ownership, 0, 2, now, deadline)
        .unwrap();
    worker.step(&mut vfs, &mut ownership, &card, now);
    worker.step(&mut vfs, &mut ownership, &card, now + 1);
    assert!(lines.selected.get());
    assert!(ownership.acquire(Owner::Vfs).is_err());
    worker.step(&mut vfs, &mut ownership, &card, deadline);
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, deadline, &mut out),
        Poll::Ready(Err(ReadError::Timeout))
    );
    assert!(ownership.drained());
    assert!(!lines.selected.get());

    let ticket = worker
        .submit(&mut vfs, &ownership, 0, 2, 0, u64::MAX)
        .unwrap();
    lines.corrupt_read.set(2);
    for _ in 0..64 {
        worker.step(&mut vfs, &mut ownership, &card, 0);
    }
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, 0, &mut out),
        Poll::Ready(Err(ReadError::Storage(Error::Corrupt)))
    );
    assert_eq!(out, [0; 6]);
    assert!(ownership.drained());

    // One bad CRC is read again without the client seeing it.
    let ticket = worker
        .submit(&mut vfs, &ownership, 0, 2, 0, u64::MAX)
        .unwrap();
    lines.corrupt_read.set(1);
    for _ in 0..64 {
        worker.step(&mut vfs, &mut ownership, &card, 0);
    }
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, 0, &mut out),
        Poll::Ready(Ok(2))
    );
    assert_eq!(lines.corrupt_read.get(), 0);
    assert!(ownership.drained());

    let ticket = worker
        .submit(&mut vfs, &ownership, 0, 2, 0, u64::MAX)
        .unwrap();
    worker.step(&mut vfs, &mut ownership, &card, 0);
    worker.step(&mut vfs, &mut ownership, &card, 0);
    worker.cancel(&mut ownership, &card, ticket).unwrap();
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, 0, &mut out),
        Poll::Ready(Err(ReadError::Stale))
    );
    assert!(ownership.drained());
    assert!(!lines.selected.get());

    let ticket = worker
        .submit(&mut vfs, &ownership, 0, 2, 0, u64::MAX)
        .unwrap();
    for _ in 0..64 {
        worker.step(&mut vfs, &mut ownership, &card, 0);
    }
    lines.inserted.set(false);
    lines.generation.set(1);
    lines.inserted.set(true);
    out.fill(0);
    assert_eq!(
        worker.take(&mut vfs, &ownership, ticket, 0, &mut out),
        Poll::Ready(Err(ReadError::Stale))
    );
    assert_eq!(out, [0; 6]);
    assert!(worker.binding().check(&mut vfs, &ownership).is_err());
    ownership.removed();
    ownership.mounted().unwrap();
    vfs.mount_volume(MountPoint::Sd, &replacement_fat).unwrap();
    let handle = vfs.open_owned(owner, "/sd/docs/readme.txt").unwrap();
    let binding = Binding::new(&mut vfs, &ownership, owner, Vfs::token(handle)).unwrap();
    assert_ne!(binding.media().1, media.1);
    assert!(ownership.drained());
    vfs.release_owner(owner);
    assert!(vfs.owned_file(owner, Vfs::token(handle)).is_err());
}

#[cfg(feature = "sd-block-write")]
use littledors_storage::sd::SdWrite;
use littledors_storage::sd::spi::{SpiSd, Transport};
use littledors_storage::sd::{Error, SECTOR_BYTES, SdRead};

#[path = "support/fat16.rs"]
pub(crate) mod fat16;

#[derive(Default)]
pub(crate) struct Lines {
    selected: Cell<bool>,
    pub(crate) inserted: Cell<bool>,
    pub(crate) generation: Cell<u32>,
    #[cfg(feature = "sd-streaming")]
    pub(crate) exchanges: Cell<usize>,
    #[cfg(feature = "sd-streaming")]
    corrupt_read: Cell<u32>,
}

pub(crate) struct VirtualSpi {
    commands: VecDeque<(u8, u32, Vec<u8>)>,
    bytes: VecDeque<u8>,
    frame: Vec<u8>,
    lines: Rc<Lines>,
    frequency: Vec<u32>,
    now: u64,
    idle_clocks: usize,
    image: Option<Vec<u8>>,
    #[cfg(feature = "sd-block-write")]
    write: Option<WriteFixture>,
}

#[cfg(feature = "sd-block-write")]
struct WriteFixture {
    packet: Vec<u8>,
    response: u8,
    busy: usize,
    exchange_at: Option<usize>,
}

impl VirtualSpi {
    #[cfg(feature = "sd-streaming")]
    pub(crate) fn mount_image(image: Vec<u8>) -> (SpiSd<Self>, Rc<Lines>) {
        let mut spi = Self::card(true);
        spi.image = Some(image);
        let lines = spi.lines.clone();
        (
            SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap(),
            lines,
        )
    }

    fn card(v2: bool) -> Self {
        let mut commands = VecDeque::from([
            (0, 0, vec![1]),
            (8, 0x1aa, if v2 { vec![1, 0, 0, 1, 0xaa] } else { vec![5] }),
            (55, 0, vec![1]),
            (41, if v2 { 1 << 30 } else { 0 }, vec![1]),
            (55, 0, vec![1]),
            (41, if v2 { 1 << 30 } else { 0 }, vec![0]),
            (58, 0, vec![0, if v2 { 0xc0 } else { 0x80 }, 0x30, 0, 0]),
        ]);
        let mut csd = [0; 16];
        if v2 {
            csd[0] = 0x40;
            csd[9] = 63;
        } else {
            commands.push_back((16, 512, vec![0]));
            csd[5] = 9;
            csd[8] = 0xc0;
        }
        commands.push_back((9, 0, data_response(&csd)));
        let lines = Rc::new(Lines::default());
        lines.inserted.set(true);
        Self {
            commands,
            bytes: VecDeque::new(),
            frame: Vec::new(),
            lines,
            frequency: Vec::new(),
            now: 0,
            idle_clocks: 0,
            image: None,
            #[cfg(feature = "sd-block-write")]
            write: None,
        }
    }
}

impl Transport for VirtualSpi {
    fn present(&self) -> bool {
        self.lines.inserted.get()
    }

    fn media_generation(&self) -> u32 {
        self.lines.generation.get()
    }

    fn now_us(&self) -> u64 {
        self.now
    }

    fn select(&mut self, selected: bool) -> Result<(), Error> {
        assert!(!selected || !self.lines.selected.get());
        self.lines.selected.set(selected);
        if !selected {
            self.frame.clear();
            self.bytes.clear();
        }
        Ok(())
    }

    fn exchange(&mut self, byte: u8) -> Result<u8, Error> {
        #[cfg(feature = "sd-streaming")]
        self.lines.exchanges.set(self.lines.exchanges.get() + 1);
        self.now += 20;
        if !self.lines.selected.get() {
            assert_eq!(byte, 0xff);
            self.idle_clocks += 8;
            return Ok(0xff);
        }
        if self.frame.len() == 6 {
            #[cfg(feature = "sd-block-write")]
            if self.frame[0] == 0x40 | 25 && self.bytes.is_empty() {
                // Records a run: 0xff, token, data, checksum, answer, busy.
                let write = self.write.as_mut().unwrap();
                write.packet.push(byte);
                let at = write.packet.len();
                if write.exchange_at == Some(at) {
                    self.lines.generation.set(self.lines.generation.get() + 1);
                }
                if at % RUN_BLOCK == SECTOR_BYTES + 5 {
                    return Ok(write.response);
                }
                return Ok(if at.is_multiple_of(RUN_BLOCK) { 0xff } else { 0 });
            }
            #[cfg(feature = "sd-block-write")]
            if self.frame[0] == 0x40 | 24 && self.bytes.is_empty() {
                if let Some(write) = self.write.as_mut() {
                    if write.packet.len() < SECTOR_BYTES + 4 {
                        write.packet.push(byte);
                        if write.exchange_at == Some(write.packet.len()) {
                            self.lines.generation.set(self.lines.generation.get() + 1);
                        }
                        return Ok(0xff);
                    }
                    if write.packet.len() == SECTOR_BYTES + 4 {
                        write.packet.push(byte);
                        return Ok(write.response);
                    }
                    if write.busy > 0 {
                        write.busy -= 1;
                        return Ok(0);
                    }
                }
            }
            assert_eq!(byte, 0xff);
            return Ok(self.bytes.pop_front().unwrap_or(0xff));
        }
        if self.frame.is_empty() && byte == 0xff {
            return Ok(0xff);
        }
        self.frame.push(byte);
        if self.frame.len() == 6 {
            let command = self.frame[0] ^ 0x40;
            let received = u32::from_be_bytes(self.frame[1..5].try_into().unwrap());
            if self.commands.is_empty() {
                assert_eq!(command, 17);
                let image = self.image.as_ref().expect("unexpected read");
                let start = received as usize * SECTOR_BYTES;
                self.bytes = data_response(&image[start..start + SECTOR_BYTES]).into();
                #[cfg(feature = "sd-streaming")]
                let corrupt = self.lines.corrupt_read.get();
                #[cfg(feature = "sd-streaming")]
                if corrupt != 0 {
                    self.lines.corrupt_read.set(corrupt - 1);
                    *self.bytes.back_mut().unwrap() ^= 1;
                }
                return Ok(0xff);
            }
            let (expected, argument, reply) = self.commands.pop_front().unwrap();
            assert_eq!(command, expected);
            assert_eq!(received, argument);
            match expected {
                0 => {
                    assert!(self.idle_clocks >= 74);
                    assert_eq!(self.frame[5], 0x95);
                }
                8 => assert_eq!(self.frame[5], 0x87),
                _ => assert_eq!(self.frame[5] & 1, 1),
            }
            self.bytes = reply.into();
        }
        Ok(0xff)
    }

    fn set_frequency(&mut self, hz: u32) -> Result<(), Error> {
        self.frequency.push(hz);
        Ok(())
    }
}

#[test]
fn vfs_reads_through_spi_and_retires_only_the_replaced_media() {
    use littledors_storage::sd::Fat;
    use littledors_storage::{GEOMETRY, MountPoint, RamVolume, Vfs, VfsError, legacy_options};
    use littlefs_rust::ImageBuilder;

    let make_card = || {
        let mut spi = VirtualSpi::card(true);
        spi.image = Some(fat16::volume());
        spi
    };
    let spi = make_card();
    let lines = spi.lines.clone();
    let card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
    let fat = Fat::mount(&card).unwrap();
    let replacement = SpiSd::initialize(make_card())
        .map_err(|(_, error)| error)
        .unwrap();
    let replacement_fat = Fat::mount(&replacement).unwrap();
    let mut root = ImageBuilder::new_with_options(GEOMETRY, legacy_options()).unwrap();
    root.add_inline_file("/root", b"root").unwrap();
    let root = root.build().unwrap();
    let ram = RamVolume::new(&[("ram", b"ram")]).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&root).unwrap();
    vfs.mount_volume(MountPoint::Ram, &ram).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    let root = vfs.open("/root").unwrap();
    let ram = vfs.open("/ram/ram").unwrap();
    vfs.chdir("/sd/docs").unwrap();
    let sd = vfs.open("readme.txt").unwrap();
    vfs.seek(sd, 509).unwrap();
    let mut bytes = [0; 6];
    assert_eq!(vfs.read(sd, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"aaaxyz");
    assert_eq!(vfs.read(root, &mut bytes[..1]), Ok(1));
    assert_eq!(vfs.read(ram, &mut bytes[..1]), Ok(1));

    lines.generation.set(1);
    assert_eq!(vfs.read(sd, &mut bytes), Err(VfsError::InvalidHandle));
    assert_eq!(vfs.cwd(), "/");
    vfs.mount_volume(MountPoint::Sd, &replacement_fat).unwrap();
    let fresh = vfs.open("/sd/docs/readme.txt").unwrap();
    assert_eq!(vfs.read(sd, &mut bytes), Err(VfsError::InvalidHandle));
    assert_eq!(vfs.read(fresh, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"aaaaaa");
    assert_eq!(vfs.read(root, &mut bytes), Ok(3));
    assert_eq!(&bytes[..3], b"oot");
    assert_eq!(vfs.read(ram, &mut bytes), Ok(2));
    assert_eq!(&bytes[..2], b"am");
}

fn data_response(data: &[u8]) -> Vec<u8> {
    let mut response = vec![0, 0xff, 0xfe];
    response.extend(data);
    let mut crc = 0u16;
    for byte in data {
        for bit in (0..8).rev() {
            let feedback = (crc >> 15) ^ u16::from((byte >> bit) & 1);
            crc <<= 1;
            if feedback == 1 {
                crc ^= 0x1021;
            }
        }
    }
    response.extend(crc.to_be_bytes());
    response
}

#[test]
fn initializes_block_and_byte_addressed_cards_and_reads_a_sector() {
    for high_capacity in [true, false] {
        let mut spi = VirtualSpi::card(high_capacity);
        let mut data = [0; SECTOR_BYTES];
        data[..4].copy_from_slice(b"FAT!");
        let address = if high_capacity {
            3
        } else {
            3 * SECTOR_BYTES as u32
        };
        spi.commands.push_back((17, address, data_response(&data)));
        let card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        assert_eq!(card.sector_count(), if high_capacity { 65536 } else { 16 });
        let mut read = [0; SECTOR_BYTES];
        assert_eq!(card.read_sector(3, &mut read), Ok(()));
        assert_eq!(read, data);
        assert_eq!(
            card.read_sector(card.sector_count(), &mut read),
            Err(Error::Io)
        );
        let spi = card.into_transport();
        assert!(spi.commands.is_empty());
        assert!(!spi.lines.selected.get());
        assert_eq!(spi.frequency, [400_000, 12_000_000]);
    }
}

#[test]
fn releases_the_bus_after_timeout_and_crc_error_and_detects_replacement() {
    let mut spi = VirtualSpi::card(true);
    let lines = spi.lines.clone();
    let data = [0xc3; SECTOR_BYTES];
    let mut bad_crc = data_response(&data);
    *bad_crc.last_mut().unwrap() ^= 1;
    spi.commands.extend([
        (17, 1, vec![0]),
        (17, 1, bad_crc.clone()),
        (17, 1, bad_crc.clone()),
        (17, 1, bad_crc),
        (17, 1, data_response(&data)),
        (17, 1, vec![0, 0x08]),
        (17, 1, data_response(&data)),
    ]);
    let card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
    let mut read = [0; SECTOR_BYTES];
    assert_eq!(card.read_sector(1, &mut read), Err(Error::Timeout));
    assert!(!lines.selected.get());
    assert_eq!(card.read_sector(1, &mut read), Err(Error::Corrupt));
    assert!(!lines.selected.get());
    // A single bad CRC or error token is read again without the caller seeing it.
    for _ in 0..2 {
        read.fill(0);
        assert_eq!(card.read_sector(1, &mut read), Ok(()));
        assert_eq!(read, data);
        assert!(!lines.selected.get());
    }
    lines.generation.set(1); // An entire removal and insertion between reads.
    assert_eq!(card.read_sector(1, &mut read), Err(Error::NoCard));
    assert!(!lines.selected.get());
}

#[test]
fn returns_transport_ownership_on_missing_card_or_initial_command_timeout() {
    let spi = VirtualSpi::card(true);
    spi.lines.inserted.set(false);
    let Err((mut spi, error)) = SpiSd::initialize(spi) else {
        panic!("missing card was accepted")
    };
    assert_eq!(error, Error::NoCard);
    spi.lines.inserted.set(true);
    spi.commands[0].2.clear();
    let Err((spi, error)) = SpiSd::initialize(spi) else {
        panic!("command timeout was accepted")
    };
    assert_eq!(error, Error::Timeout);
    assert!(!spi.lines.selected.get());
}

#[cfg(feature = "sd-block-write")]
fn write_fixture(
    high_capacity: bool,
    response: u8,
    busy: usize,
    exchange_at: Option<usize>,
) -> VirtualSpi {
    let mut spi = VirtualSpi::card(high_capacity);
    let address = if high_capacity {
        3
    } else {
        3 * SECTOR_BYTES as u32
    };
    spi.commands.push_back((24, address, vec![0]));
    spi.write = Some(WriteFixture {
        packet: Vec::new(),
        response,
        busy,
        exchange_at,
    });
    spi
}

#[test]
#[cfg(feature = "sd-block-write")]
fn writes_crc_protected_sector_and_checks_status_after_busy() {
    let data = [0x91; SECTOR_BYTES];
    for high_capacity in [true, false] {
        let mut spi = write_fixture(high_capacity, 0xe5, 3, None);
        spi.commands
            .extend([(13, 0, vec![0, 0]), (13, 0, vec![0, 0])]);
        let mut card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        assert_eq!(
            card.write_sector(card.sector_count(), &data),
            Err(Error::Io)
        );
        assert_eq!(card.write_sector(3, &data), Ok(()));
        assert_eq!(card.synchronize(), Ok(()));
        let spi = card.into_transport();
        let packet = spi.write.unwrap().packet;
        let expected = data_response(&data);
        assert_eq!(&packet[..SECTOR_BYTES + 4], &expected[1..]);
        assert!(spi.commands.is_empty());
        assert!(!spi.lines.selected.get());
    }
}

#[test]
#[cfg(feature = "sd-block-write")]
fn refuses_further_writes_and_sync_after_rejection_timeout_or_bad_status() {
    for (token, busy, expected) in [
        (0x0b, 0, Error::Corrupt),
        (0x0d, 0, Error::Io),
        (0x05, usize::MAX, Error::Timeout),
        (0x05, 0, Error::Io),
    ] {
        let mut spi = write_fixture(true, token, busy, None);
        if token == 0x05 && busy == 0 {
            spi.commands.push_back((13, 0, vec![0, 0x20]));
        }
        let lines = spi.lines.clone();
        let mut card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        let data = [0x20; SECTOR_BYTES];
        assert_eq!(card.write_sector(3, &data), Err(expected));
        assert_eq!(card.write_sector(3, &data), Err(Error::Io));
        assert_eq!(card.synchronize(), Err(Error::Io));
        assert!(!lines.selected.get());
        assert!(card.into_transport().commands.is_empty());
    }
}

#[test]
#[cfg(feature = "sd-block-write")]
fn stops_transmitting_when_the_media_changes_during_a_write() {
    let spi = write_fixture(true, 0x05, 0, Some(80));
    let mut card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
    let data = [0x72; SECTOR_BYTES];
    assert_eq!(card.write_sector(3, &data), Err(Error::NoCard));
    assert_eq!(card.write_sector(3, &data), Err(Error::NoCard));
    assert_eq!(card.synchronize(), Err(Error::NoCard));
    let spi = card.into_transport();
    // At most the turn of 8 bytes under way, and no checksum.
    assert!((80..88).contains(&spi.write.unwrap().packet.len()));
    assert!(!spi.lines.selected.get());
}

/// 0xff, token, data, two of checksum, answer, one busy, one ready.
#[cfg(feature = "sd-block-write")]
const RUN_BLOCK: usize = SECTOR_BYTES + 7;

#[test]
#[cfg(feature = "sd-block-write")]
fn zeroes_a_run_of_sectors_in_one_command() {
    for high_capacity in [true, false] {
        let mut spi = write_fixture(high_capacity, 0xe5, 0, None);
        spi.commands.back_mut().unwrap().0 = 25;
        spi.commands.push_back((13, 0, vec![0, 0]));
        let mut card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        let end = card.sector_count();
        assert_eq!(card.write_zeros(end - 1, 2), Err(Error::Io));
        assert_eq!(card.write_zeros(3, 0), Err(Error::Io));
        assert_eq!(card.write_zeros(3, 3), Ok(()));
        let spi = card.into_transport();
        let packet = spi.write.unwrap().packet;
        for block in packet[..3 * RUN_BLOCK].chunks(RUN_BLOCK) {
            assert_eq!(block[..2], [0xff, 0xfc]);
            assert!(block[2..SECTOR_BYTES + 4].iter().all(|&byte| byte == 0));
            assert!(block[SECTOR_BYTES + 4..].iter().all(|&byte| byte == 0xff));
        }
        assert_eq!(packet[3 * RUN_BLOCK..][..2], [0xfd, 0xff]);
        assert!(packet[3 * RUN_BLOCK + 2..].iter().all(|&byte| byte == 0xff));
        assert!(spi.commands.is_empty());
        assert!(!spi.lines.selected.get());
    }
}

#[test]
#[cfg(feature = "sd-block-write")]
fn a_failed_run_ends_and_refuses_further_writes() {
    for (answer, removed, expected) in [
        (0x0b, None, Error::Corrupt),
        (0x0d, None, Error::Io),
        (0x05, Some(RUN_BLOCK + 80), Error::NoCard),
    ] {
        let mut spi = write_fixture(true, answer, 0, removed);
        spi.commands.back_mut().unwrap().0 = 25;
        let mut card = SpiSd::initialize(spi).map_err(|(_, error)| error).unwrap();
        assert_eq!(card.write_zeros(3, 64), Err(expected));
        assert!(card.write_sector(3, &[1; SECTOR_BYTES]).is_err());
        assert!(card.synchronize().is_err());
        let spi = card.into_transport();
        let packet = spi.write.unwrap().packet;
        let sent = packet.len();
        match removed {
            // Nothing for the next card but the turn under way.
            Some(at) => assert!((at..at + 8).contains(&sent)),
            // One block and CMD12, no second block (the fixture stays busy
            // to the end of a block).
            None => {
                assert_eq!(packet[SECTOR_BYTES + 5..][..6], [0xff, 0x4c, 0, 0, 0, 0]);
                assert!(!packet[SECTOR_BYTES + 5..].contains(&0xfc) && sent <= 2 * RUN_BLOCK);
            }
        }
        assert!(!spi.lines.selected.get());
    }
}
