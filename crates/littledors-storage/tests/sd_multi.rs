//! CMD18 runs against a card that keeps sending until CMD12, with damage at
//! any block. Every case also has to leave the card usable.
use std::{cell::RefCell, rc::Rc};

use littledors_storage::sd::spi::{SpiSd, Transport};
use littledors_storage::sd::{Error, SECTOR_BYTES, SdRead};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault {
    Crc,
    Token,
    Silent,
    Removed,
    /// Pulled and put back between two looks at the detect pin.
    Swapped,
    /// The answer to CMD12 is lost.
    Stop,
    /// CMD12 is answered with an error.
    StopError,
    Refused,
}

#[derive(Default)]
struct State {
    selected: bool,
    present: bool,
    generation: u32,
    now: u64,
    frame: Vec<u8>,
    reply: std::collections::VecDeque<u8>,
    sending: Option<u32>,
    commands: Vec<(u8, u32)>,
    fault: Option<(u32, Fault)>,
    sectors: u32,
}

struct Card(Rc<RefCell<State>>);

fn sector(lba: u32) -> [u8; SECTOR_BYTES] {
    core::array::from_fn(|at| (lba as usize * 31 + at * 7 + at / 256) as u8)
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte) << 8, |crc: u16, _| {
            (crc << 1) ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    })
}

impl State {
    fn take(&mut self, at: u32, kinds: &[Fault]) -> Option<Fault> {
        let (lba, fault) = self.fault?;
        (lba == at && kinds.contains(&fault)).then(|| {
            self.fault = None;
            fault
        })
    }

    fn block(&mut self, lba: u32) {
        assert!(lba < self.sectors, "sector {lba} is past the end");
        let fault = self.take(
            lba,
            &[
                Fault::Crc,
                Fault::Token,
                Fault::Silent,
                Fault::Removed,
                Fault::Swapped,
            ],
        );
        let data = sector(lba);
        self.reply.extend([0xff, 0xff]);
        match fault {
            Some(Fault::Silent) => return self.sending = None,
            Some(Fault::Token) => return self.reply.push_back(0x08),
            Some(Fault::Removed) => self.present = false,
            Some(Fault::Swapped) => self.generation += 1,
            _ => {}
        }
        self.reply.push_back(0xfe);
        self.reply.extend(data);
        let crc = crc16(&data) ^ u16::from(fault == Some(Fault::Crc));
        self.reply.extend(crc.to_be_bytes());
    }

    fn run(&mut self, command: u8, argument: u32) {
        self.commands.push((command, argument));
        let csd = {
            let mut csd = [0; 16];
            (csd[0], csd[9]) = (0x40, (self.sectors / 1024 - 1) as u8);
            csd
        };
        if command != 12 {
            assert_eq!(self.sending, None, "CMD{command} while the card sends");
        }
        self.reply.clear();
        match command {
            0 | 55 => self.reply.push_back(1),
            8 => self.reply.extend([1, 0, 0, 1, 0xaa]),
            41 => self.reply.push_back(0),
            58 => self.reply.extend([0, 0xc0, 0x30, 0, 0]),
            9 => {
                self.reply.extend([0, 0xfe]);
                self.reply.extend(csd);
                self.reply.extend(crc16(&csd).to_be_bytes());
            }
            17 => {
                self.reply.push_back(0);
                self.block(argument);
            }
            18 if self.take(argument, &[Fault::Refused]).is_some() => self.reply.push_back(4),
            18 => {
                self.reply.push_back(0);
                self.sending = Some(argument);
                self.block(argument);
            }
            12 => {
                // The stuff byte looks like a good answer on purpose.
                let last = self.sending.take().unwrap_or(0);
                match self.take(last, &[Fault::Stop, Fault::StopError]) {
                    Some(Fault::Stop) => {}
                    Some(_) => self.reply.extend([0, 0xff, 0x40]),
                    None => self.reply.extend([0x7f, 0xff, 0, 0, 0, 0, 0xff]),
                }
            }
            _ => panic!("CMD{command}"),
        }
    }
}

impl Transport for Card {
    fn present(&self) -> bool {
        self.0.borrow().present
    }
    fn media_generation(&self) -> u32 {
        self.0.borrow().generation
    }
    fn now_us(&self) -> u64 {
        self.0.borrow().now
    }
    fn select(&mut self, selected: bool) -> Result<(), Error> {
        let mut s = self.0.borrow_mut();
        s.selected = selected;
        s.frame.clear();
        s.reply.clear();
        Ok(())
    }
    fn exchange(&mut self, byte: u8) -> Result<u8, Error> {
        let mut s = self.0.borrow_mut();
        s.now += 1;
        if !s.selected {
            return Ok(0xff);
        }
        if !s.frame.is_empty() || byte != 0xff {
            s.frame.push(byte);
        }
        let out = s.reply.pop_front().unwrap_or(0xff);
        if s.reply.is_empty()
            && let Some(lba) = s.sending
        {
            s.sending = Some(lba + 1);
            s.block(lba + 1);
        }
        if s.frame.len() == 6 {
            let frame = std::mem::take(&mut s.frame);
            s.run(
                frame[0] & 0x3f,
                u32::from_be_bytes(frame[1..5].try_into().unwrap()),
            );
        }
        Ok(out)
    }
    fn set_frequency(&mut self, _: u32) -> Result<(), Error> {
        Ok(())
    }
}

fn card() -> (SpiSd<Card>, Rc<RefCell<State>>) {
    let state = Rc::new(RefCell::new(State {
        present: true,
        sectors: 1024,
        ..State::default()
    }));
    let card = SpiSd::initialize(Card(state.clone()))
        .map_err(|(_, error)| error)
        .unwrap();
    state.borrow_mut().commands.clear();
    (card, state)
}

fn expect(lba: u32, count: u32) -> Vec<u8> {
    (lba..lba + count).flat_map(sector).collect()
}

#[test]
fn a_run_is_one_command_and_one_stop() {
    for count in [2, 3, 8, 64] {
        let (card, state) = card();
        let mut out = vec![0; count as usize * SECTOR_BYTES];
        assert_eq!(card.read_sectors(5, &mut out), Ok(()));
        assert!(out == expect(5, count));
        assert_eq!(state.borrow().commands, [(18, 5), (12, 0)]);
        assert!(!state.borrow().selected);
    }
}

#[test]
fn one_sector_and_the_last_of_the_card_are_read_alone() {
    let (card, state) = card();
    let mut out = [0; SECTOR_BYTES];
    assert_eq!(card.read_sectors(9, &mut out), Ok(()));
    assert_eq!(out, sector(9));
    let mut out = [0; 3 * SECTOR_BYTES];
    assert_eq!(card.read_sectors(1021, &mut out), Ok(()));
    assert!(out[..] == expect(1021, 3));
    assert_eq!(card.read_sectors(1020, &mut out), Ok(()));
    assert!(out[..] == expect(1020, 3));
    assert_eq!(
        state.borrow().commands,
        [
            (17, 9),
            (17, 1021),
            (17, 1022),
            (17, 1023),
            (18, 1020),
            (12, 0)
        ]
    );
    assert_eq!(card.read_sectors(1023, &mut out), Err(Error::Io));
    assert_eq!(card.read_sectors(u32::MAX, &mut out), Err(Error::Io));
}

#[test]
fn damage_in_a_run_is_read_again_from_that_sector() {
    for fault in [Fault::Crc, Fault::Token] {
        for at in 0..8 {
            let (card, state) = card();
            state.borrow_mut().fault = Some((20 + at, fault));
            let mut out = vec![0; 8 * SECTOR_BYTES];
            assert_eq!(card.read_sectors(20, &mut out), Ok(()), "{fault:?} at {at}");
            assert!(out == expect(20, 8), "{fault:?} at {at}");
            let mut want = vec![(18, 20), (12, 0)];
            want.extend((at..8).map(|at| (17, 20 + at)));
            assert_eq!(state.borrow().commands, want);
        }
    }
}

#[test]
fn a_refused_run_or_an_unclear_stop_falls_back() {
    for (at, fault, first) in [
        (20, Fault::Refused, 20),
        (22, Fault::Stop, 22),
        (22, Fault::StopError, 22),
    ] {
        // After the third block the card is already sending the fourth.
        for sending in [at, at + 1] {
            let (card, state) = card();
            state.borrow_mut().fault = Some((sending, fault));
            let mut out = vec![0; 3 * SECTOR_BYTES];
            assert_eq!(card.read_sectors(20, &mut out), Ok(()), "{fault:?}");
            assert!(out == expect(20, 3));
            if state.borrow().fault.is_none() {
                assert_eq!(
                    state.borrow().commands.last(),
                    Some(&(17, 22)),
                    "{fault:?} {first}"
                );
            }
        }
    }
}

#[test]
fn a_silent_or_replaced_card_ends_the_run_with_an_error() {
    for at in 0..4 {
        let (card, state) = card();
        state.borrow_mut().fault = Some((30 + at, Fault::Silent));
        let mut out = vec![0; 4 * SECTOR_BYTES];
        let start = state.borrow().now;
        assert_eq!(card.read_sectors(30, &mut out), Err(Error::Timeout));
        assert!(state.borrow().now - start < 110_000);
        assert!(!state.borrow().selected);
        // The card was told to stop, so the next run works.
        assert_eq!(card.read_sectors(30, &mut out), Ok(()));
        assert!(out == expect(30, 4));
        for fault in [Fault::Removed, Fault::Swapped] {
            let (card, state) = self::card();
            state.borrow_mut().fault = Some((30 + at, fault));
            assert_eq!(
                card.read_sectors(30, &mut out),
                Err(Error::NoCard),
                "{fault:?} at {at}"
            );
            assert!(!card.media_valid());
            assert!(!state.borrow().selected);
            // Another card is never read through this mount.
            state.borrow_mut().present = true;
            let sent = state.borrow().commands.len();
            assert_eq!(card.read_sectors(30, &mut out), Err(Error::NoCard));
            assert_eq!(state.borrow().commands.len(), sent);
        }
    }
}
