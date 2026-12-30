//! Single-LUN SCSI subset over USB Bulk-Only Transport.

use crate::Setup;

pub const SECTOR_BYTES: u32 = 512;
pub const PACKET_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadError;

pub trait Disk {
    /// Number of complete 512-byte logical sectors.
    fn sectors(&self) -> u32;
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> Result<(), ReadError>;

    fn begin_command(&self) {}
    fn finish_command(&self) {}
    fn writable(&self) -> bool {
        false
    }
    fn write_sector(&self, _: u32, _: &[u8; SECTOR_BYTES as usize]) -> Result<(), ReadError> {
        Err(ReadError)
    }
    fn managed(&self) -> bool {
        false
    }
    fn synchronize(&self) -> Result<(), ReadError> {
        Err(ReadError)
    }
    fn eject(&self) -> Result<(), ReadError> {
        Err(ReadError)
    }
}

pub use Disk as ReadOnlyDisk;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Ack,
    MaxLun(u8),
    Stall,
    Unhandled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Out {
    Accepted,
    Busy,
    StallOut,
    StallBoth,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum In {
    Packet(usize),
    Stall,
    Idle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Endpoint {
    In,
    Out,
}

#[derive(Clone, Copy)]
struct Command<'a> {
    tag: [u8; 4],
    host_length: u32,
    host_in: bool,
    cdb: &'a [u8],
}

impl<'a> Command<'a> {
    fn decode(bytes: &'a [u8]) -> Option<Self> {
        let [
            b'U',
            b'S',
            b'B',
            b'C',
            t0,
            t1,
            t2,
            t3,
            l0,
            l1,
            l2,
            l3,
            flags,
            0,
            cdb_length,
            ref cdb @ ..,
        ] = *bytes
        else {
            return None;
        };
        if cdb.len() != 16 || !matches!(flags, 0 | 0x80) || !(1..=16).contains(&cdb_length) {
            return None;
        }
        Some(Self {
            tag: [t0, t1, t2, t3],
            host_length: u32::from_le_bytes([l0, l1, l2, l3]),
            host_in: flags == 0x80,
            cdb: &bytes[15..15 + usize::from(cdb_length)],
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Sense {
    key: u8,
    code: u8,
}

impl Sense {
    const UNSUPPORTED: Self = Self { key: 5, code: 0x20 };
    const BAD_FIELD: Self = Self { key: 5, code: 0x24 };
    const RANGE: Self = Self { key: 5, code: 0x21 };
    const PROTECTED: Self = Self { key: 7, code: 0x27 };
    const READ_FAILURE: Self = Self { key: 3, code: 0x11 };
    const NOT_READY: Self = Self { key: 2, code: 0x3a };
    const WRITE_FAILURE: Self = Self { key: 3, code: 0x0c };
}

enum Data {
    Inline([u8; 36]),
    Disk(u64),
    Write(u32),
}

struct Reply {
    data: Data,
    length: u32,
}

impl Reply {
    fn inline(bytes: &[u8], allocation: usize) -> Self {
        let mut data = [0; 36];
        data[..bytes.len()].copy_from_slice(bytes);
        Self {
            data: Data::Inline(data),
            length: bytes.len().min(allocation) as u32,
        }
    }

    fn empty() -> Self {
        Self::inline(&[], 0)
    }
}

struct Transfer {
    reply: Reply,
    tag: [u8; 4],
    host_length: u32,
    sent: u32,
    status: u8,
    halt_in: bool,
    halt_out: bool,
}

enum State {
    Ready,
    Transfer(Transfer),
    Recovery,
    ClearIn,
    ClearOut,
}

pub struct Bot {
    state: State,
    sense: Sense,
    sector: [u8; SECTOR_BYTES as usize],
}

impl Default for Bot {
    fn default() -> Self {
        Self {
            state: State::Ready,
            sense: Sense::default(),
            sector: [0; SECTOR_BYTES as usize],
        }
    }
}

impl Bot {
    pub fn ready_for_cbw(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    pub fn waiting_for_write(&self) -> bool {
        matches!(&self.state, State::Transfer(t) if matches!(t.reply.data, Data::Write(_))
            && t.sent < t.reply.length && !t.halt_out)
    }

    pub fn next_is_status(&self) -> bool {
        matches!(&self.state, State::Transfer(t) if t.sent == t.reply.length
            && !t.halt_in && !t.halt_out)
    }

    pub fn in_halt_requested(&self) -> bool {
        matches!(&self.state, State::Transfer(transfer) if transfer.halt_in)
    }

    pub fn bus_reset(&mut self) {
        *self = Self::default();
    }

    pub fn control(&mut self, interface: u8, setup: Setup) -> Control {
        if setup.index != u16::from(interface) || !matches!(setup.request_type, 0x21 | 0xa1) {
            return Control::Unhandled;
        }
        match (setup.request_type, setup.request, setup.value, setup.length) {
            (0xa1, 0xfe, 0, 1) => Control::MaxLun(0),
            (0x21, 0xff, 0, 0) => {
                self.state = State::ClearIn;
                Control::Ack
            }
            _ => Control::Stall,
        }
    }

    /// Returns false when the host has not performed the required reset sequence.
    pub fn clear_halt(&mut self, endpoint: Endpoint) -> bool {
        match (&mut self.state, endpoint) {
            (State::ClearIn, Endpoint::In) => self.state = State::ClearOut,
            (State::ClearOut, Endpoint::Out) => self.state = State::Ready,
            (State::Transfer(transfer), Endpoint::In) => transfer.halt_in = false,
            (State::Transfer(transfer), Endpoint::Out) => transfer.halt_out = false,
            (State::Recovery | State::ClearIn, _) => return false,
            _ => {}
        }
        true
    }

    /// Accept one complete CBW from the Bulk Out endpoint. Stall responses are
    /// applied by the controller. Unexpected data while busy must be NAKed.
    pub fn receive(&mut self, bytes: &[u8], disk: &impl ReadOnlyDisk) -> Out {
        if self.waiting_for_write() {
            return self.receive_data(bytes, disk);
        }
        match &self.state {
            State::Ready => {}
            State::Transfer(t) if t.halt_out => return Out::StallOut,
            State::Transfer(_) => return Out::Busy,
            State::Recovery | State::ClearIn | State::ClearOut => return Out::StallBoth,
        }
        let Some(command) = Command::decode(bytes) else {
            self.state = State::Recovery;
            return Out::StallBoth;
        };
        disk.begin_command();

        let (mut reply, mut status) = match self.scsi(command, disk) {
            Ok(reply) => (reply, 0),
            Err(sense) => {
                self.sense = sense;
                (Reply::empty(), 1)
            }
        };
        let short_host = command.host_length < reply.length;
        let host_out = command.host_length != 0 && !command.host_in;
        let writing = matches!(reply.data, Data::Write(_));
        if short_host || (host_out && reply.length != 0 && !writing) {
            status = 2;
            reply = Reply::empty();
        }
        let halt_in = command.host_in && command.host_length != 0 && reply.length == 0;
        self.state = State::Transfer(Transfer {
            reply,
            tag: command.tag,
            host_length: command.host_length,
            sent: 0,
            status,
            halt_in,
            halt_out: host_out && !writing,
        });
        if host_out && !writing {
            Out::StallOut
        } else {
            Out::Accepted
        }
    }

    fn receive_data(&mut self, bytes: &[u8], disk: &impl Disk) -> Out {
        let State::Transfer(transfer) = &mut self.state else {
            return Out::Busy;
        };
        let Data::Write(lba) = transfer.reply.data else {
            return Out::Busy;
        };
        let offset = (transfer.sent % SECTOR_BYTES) as usize;
        if bytes.len() != PACKET_BYTES
            || offset + bytes.len() > SECTOR_BYTES as usize
            || bytes.len() as u32 > transfer.reply.length - transfer.sent
        {
            transfer.status = 2;
            transfer.reply.length = transfer.sent;
            transfer.halt_out = true;
            return Out::StallOut;
        }
        self.sector[offset..offset + bytes.len()].copy_from_slice(bytes);
        transfer.sent += bytes.len() as u32;
        if transfer.sent.is_multiple_of(SECTOR_BYTES) {
            let sector = lba + transfer.sent / SECTOR_BYTES - 1;
            if disk.write_sector(sector, &self.sector).is_err() {
                self.sense = Sense::WRITE_FAILURE;
                transfer.status = 1;
                transfer.reply.length = transfer.sent;
                transfer.halt_out = transfer.sent < transfer.host_length;
                return if transfer.halt_out {
                    Out::StallOut
                } else {
                    Out::Accepted
                };
            }
        }
        Out::Accepted
    }

    /// Obtain a packet only when the controller can queue it. A short read
    /// ends with a Bulk In halt, followed by the CSW after the host clears it.
    pub fn next_in(&mut self, packet: &mut [u8; PACKET_BYTES], disk: &impl ReadOnlyDisk) -> In {
        let transfer = match &mut self.state {
            State::Ready => return In::Idle,
            State::Transfer(t) => t,
            State::Recovery | State::ClearIn | State::ClearOut => return In::Stall,
        };
        if transfer.halt_in {
            return In::Stall;
        }
        let remaining = transfer.reply.length - transfer.sent;
        if remaining != 0 {
            let count = remaining.min(PACKET_BYTES as u32) as usize;
            let offset = transfer.sent as usize;
            match &transfer.reply.data {
                Data::Inline(bytes) => {
                    packet[..count].copy_from_slice(&bytes[offset..offset + count])
                }
                Data::Disk(start) => {
                    if disk
                        .read_at(*start + u64::from(transfer.sent), &mut packet[..count])
                        .is_err()
                    {
                        self.sense = Sense::READ_FAILURE;
                        transfer.status = 1;
                        transfer.reply.length = transfer.sent;
                        transfer.halt_in = true;
                        return In::Stall;
                    }
                }
                Data::Write(_) => return In::Idle,
            }
            transfer.sent += count as u32;
            transfer.halt_in =
                transfer.sent == transfer.reply.length && transfer.sent < transfer.host_length;
            return In::Packet(count);
        }
        if transfer.halt_out {
            return In::Idle;
        }
        packet[..4].copy_from_slice(b"USBS");
        packet[4..8].copy_from_slice(&transfer.tag);
        packet[8..12].copy_from_slice(&(transfer.host_length - transfer.sent).to_le_bytes());
        packet[12] = transfer.status;
        self.state = if transfer.status == 2 {
            State::Recovery
        } else {
            State::Ready
        };
        In::Packet(13)
    }

    fn scsi(&mut self, command: Command<'_>, disk: &impl Disk) -> Result<Reply, Sense> {
        let sectors = disk.sectors();
        match command.cdb {
            [0x00, 0, 0, 0, 0, _] if sectors > 0 => Ok(Reply::empty()),
            [0x00, 0, 0, 0, 0, _] => Err(Sense::NOT_READY),
            [0x03, 0, 0, 0, allocation, _] => {
                let mut response = [0; 18];
                response[0] = 0x70;
                response[2] = self.sense.key;
                response[7] = 10;
                response[12] = self.sense.code;
                self.sense = Sense::default();
                Ok(Reply::inline(&response, usize::from(*allocation)))
            }
            [0x12, 0, 0, 0, allocation, _] => {
                let mut response = [0; 36];
                response[..5].copy_from_slice(&[0, 0x80, 4, 2, 31]);
                response[8..16].copy_from_slice(b"LITTLEDO");
                response[16..32].copy_from_slice(b"Read-only disk  ");
                response[32..].copy_from_slice(b"0001");
                Ok(Reply::inline(&response, usize::from(*allocation)))
            }
            [0x1a, 0 | 8, 0 | 0x3f, 0, allocation, _] => {
                let protection = if disk.writable() { 0 } else { 0x80 };
                Ok(Reply::inline(
                    &[3, 0, protection, 0],
                    usize::from(*allocation),
                ))
            }
            [0x25, 0, 0, 0, 0, 0, 0, 0, 0, _] => {
                let last = sectors.checked_sub(1).ok_or(Sense::NOT_READY)?;
                let mut response = [0; 8];
                response[..4].copy_from_slice(&last.to_be_bytes());
                response[4..].copy_from_slice(&SECTOR_BYTES.to_be_bytes());
                Ok(Reply::inline(&response, response.len()))
            }
            [0x28, 0 | 8, a, b, c, d, 0, hi, lo, _] => {
                let lba = u32::from_be_bytes([*a, *b, *c, *d]);
                let blocks = u32::from(u16::from_be_bytes([*hi, *lo]));
                if blocks == 0 {
                    return Ok(Reply::empty());
                }
                if sectors == 0 {
                    return Err(Sense::NOT_READY);
                }
                if !lba.checked_add(blocks).is_some_and(|end| end <= sectors) {
                    return Err(Sense::RANGE);
                }
                Ok(Reply {
                    data: Data::Disk(u64::from(lba) * u64::from(SECTOR_BYTES)),
                    length: blocks * SECTOR_BYTES,
                })
            }
            [0x35, 0, 0, 0, 0, 0, 0, 0, 0, _] if disk.managed() => {
                if command.host_length != 0 {
                    return Err(Sense::BAD_FIELD);
                }
                disk.synchronize().map_err(|_| Sense::NOT_READY)?;
                Ok(Reply::empty())
            }
            [0x1b, 0, 0, 0, 2, _] if disk.managed() => {
                if command.host_length != 0 {
                    return Err(Sense::BAD_FIELD);
                }
                disk.eject().map_err(|_| Sense::NOT_READY)?;
                Ok(Reply::empty())
            }
            [0x1b, 0, 0, 0, 0..=3, _] | [0x1e, 0, 0, 0, 0..=1, _] => Ok(Reply::empty()),
            [0x2a, 0, a, b, c, d, 0, hi, lo, _] if disk.writable() => {
                let lba = u32::from_be_bytes([*a, *b, *c, *d]);
                let blocks = u32::from(u16::from_be_bytes([*hi, *lo]));
                let length = blocks * SECTOR_BYTES;
                if blocks == 0 && command.host_length == 0 {
                    return Ok(Reply::empty());
                }
                if command.host_in || command.host_length != length {
                    return Err(Sense::BAD_FIELD);
                }
                if !lba.checked_add(blocks).is_some_and(|end| end <= sectors) {
                    return Err(Sense::RANGE);
                }
                Ok(Reply {
                    data: Data::Write(lba),
                    length,
                })
            }
            [0x0a | 0x2a | 0xaa | 0x8a, ..] => Err(Sense::PROTECTED),
            [0x00 | 0x03 | 0x12 | 0x1a | 0x1b | 0x1e | 0x25 | 0x28, ..] => Err(Sense::BAD_FIELD),
            _ => Err(Sense::UNSUPPORTED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Disk {
        fail_at: Option<u64>,
    }

    impl ReadOnlyDisk for Disk {
        fn sectors(&self) -> u32 {
            2
        }
        fn read_at(&self, offset: u64, output: &mut [u8]) -> Result<(), ReadError> {
            assert!(offset + output.len() as u64 <= 1024);
            if self.fail_at.is_some_and(|fail_at| offset >= fail_at) {
                return Err(ReadError);
            }
            output.fill((offset / 64) as u8);
            Ok(())
        }
    }

    fn command(cdb: &[u8], length: u32, inbound: bool) -> [u8; 31] {
        let mut cbw = [0; 31];
        cbw[..4].copy_from_slice(b"USBC");
        cbw[4..8].copy_from_slice(b"tag!");
        cbw[8..12].copy_from_slice(&length.to_le_bytes());
        cbw[12] = if inbound { 0x80 } else { 0 };
        cbw[14] = cdb.len() as u8;
        cbw[15..15 + cdb.len()].copy_from_slice(cdb);
        cbw
    }

    fn status(bot: &mut Bot, disk: &Disk, residue: u32, status: u8) {
        let mut data = [0; PACKET_BYTES];
        assert_eq!(bot.next_in(&mut data, disk), In::Packet(13));
        assert_eq!(&data[..8], b"USBStag!");
        assert_eq!(&data[8..12], &residue.to_le_bytes());
        assert_eq!(data[12], status);
    }

    fn recover(bot: &mut Bot, disk: &Disk) {
        let reset = [0x21, 0xff, 0, 0, 2, 0, 0, 0].into();
        assert_eq!(bot.control(1, reset), Control::Unhandled);
        assert_eq!(bot.control(2, reset), Control::Ack);
        assert!(!bot.ready_for_cbw());
        assert!(!bot.clear_halt(Endpoint::Out));
        assert_eq!(bot.receive(&[], disk), Out::StallBoth);
        assert!(bot.clear_halt(Endpoint::In));
        assert!(!bot.ready_for_cbw());
        assert!(bot.clear_halt(Endpoint::Out));
        assert!(bot.ready_for_cbw());
        assert_eq!(bot.next_in(&mut [0; PACKET_BYTES], disk), In::Idle);
    }

    #[test]
    fn reads_last_sector_and_preserves_wire_order() {
        let disk = Disk { fail_at: None };
        let mut bot = Bot::default();
        let mut data = [0; PACKET_BYTES];
        let read_capacity = command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, true);
        assert_eq!(bot.receive(&read_capacity, &disk), Out::Accepted);
        assert_eq!(bot.next_in(&mut data, &disk), In::Packet(8));
        assert_eq!(&data[..8], &[0, 0, 0, 1, 0, 0, 2, 0]);
        status(&mut bot, &disk, 0, 0);
        let read = command(&[0x28, 0, 0, 0, 0, 1, 0, 0, 1, 0], 512, true);
        assert_eq!(bot.receive(&read, &disk), Out::Accepted);
        for sample in 8..16 {
            assert_eq!(bot.next_in(&mut data, &disk), In::Packet(64));
            assert_eq!(data, [sample; 64]);
        }
        status(&mut bot, &disk, 0, 0);
    }

    #[test]
    fn write_protection_bounds_and_failed_disk_reads() {
        let disk = Disk { fail_at: Some(64) };
        let mut bot = Bot::default();
        let mut data = [0; PACKET_BYTES];
        let write = command(&[0x2a, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, false);
        assert_eq!(bot.receive(&write, &disk), Out::StallOut);
        bot.clear_halt(Endpoint::Out);
        status(&mut bot, &disk, 512, 1);
        let sense = command(&[0x03, 0, 0, 0, 18, 0], 18, true);
        assert_eq!(bot.receive(&sense, &disk), Out::Accepted);
        assert_eq!(bot.next_in(&mut data, &disk), In::Packet(18));
        assert_eq!((data[2], data[12]), (7, 0x27));
        status(&mut bot, &disk, 0, 0);
        let out_of_range = command(&[0x28, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 2, 0], 1024, true);
        assert_eq!(bot.receive(&out_of_range, &disk), Out::Accepted);
        assert_eq!(bot.next_in(&mut data, &disk), In::Stall);
        bot.clear_halt(Endpoint::In);
        status(&mut bot, &disk, 1024, 1);
        let read = command(&[0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0], 512, true);
        assert_eq!(bot.receive(&read, &disk), Out::Accepted);
        assert_eq!(bot.next_in(&mut data, &disk), In::Packet(64));
        assert_eq!(bot.next_in(&mut data, &disk), In::Stall);
        bot.clear_halt(Endpoint::In);
        status(&mut bot, &disk, 448, 1);
    }

    #[test]
    fn validates_cbws_and_enforces_reset_after_a_phase_error() {
        let disk = Disk { fail_at: None };
        let mut bot = Bot::default();
        let mut data = [0; PACKET_BYTES];
        let tur = command(&[0x00; 6], 0, false);
        for (field, value) in [(0, 0), (12, 1), (13, 1), (14, 0), (14, 17)] {
            let mut bad = tur;
            bad[field] = value;
            assert_eq!(bot.receive(&bad, &disk), Out::StallBoth);
            assert_eq!(bot.receive(&tur, &disk), Out::StallBoth);
            recover(&mut bot, &disk);
        }
        let inquiry = [0x12, 0, 0, 0, 36, 0];
        assert_eq!(
            bot.receive(&command(&inquiry, 64, true), &disk),
            Out::Accepted
        );
        assert_eq!(bot.next_in(&mut data, &disk), In::Packet(36));
        assert!(bot.in_halt_requested());
        assert_eq!(bot.next_in(&mut data, &disk), In::Stall);
        assert!(bot.clear_halt(Endpoint::In));
        assert!(!bot.in_halt_requested());
        status(&mut bot, &disk, 28, 0);
        assert_eq!(
            bot.receive(&command(&inquiry, 5, true), &disk),
            Out::Accepted
        );
        assert_eq!(bot.next_in(&mut data, &disk), In::Stall);
        bot.clear_halt(Endpoint::In);
        status(&mut bot, &disk, 5, 2);
        assert_eq!(bot.receive(&tur, &disk), Out::StallBoth);
        recover(&mut bot, &disk);
        assert_eq!(bot.receive(&tur, &disk), Out::Accepted);
        status(&mut bot, &disk, 0, 0);
    }
}
