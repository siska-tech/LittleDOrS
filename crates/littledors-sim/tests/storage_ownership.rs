use std::cell::{Cell, RefCell};

use littledors_storage::{
    GEOMETRY, MountPoint, RamVolume, Vfs, legacy_options,
    ownership::{Error, Lease, Owner, Ownership, State},
    sd::{self, Fat, SdRead},
};
use littledors_usb::msc::{Bot, Disk, In, Out, ReadError};
use littlefs_rust::ImageBuilder;

struct VirtualFat {
    owner: RefCell<Ownership>,
    medium: RefCell<Vec<u8>>,
    command: Cell<Option<Lease>>,
    fail_sync: Cell<bool>,
}

impl VirtualFat {
    fn new() -> Self {
        let mut medium = vec![0; 5000 * 512];
        medium[0] = 0xeb;
        medium[11..13].copy_from_slice(&512u16.to_le_bytes());
        medium[13] = 1;
        medium[14] = 1;
        medium[16] = 1;
        medium[17] = 16;
        medium[19..21].copy_from_slice(&5000u16.to_le_bytes());
        medium[21] = 0xf8;
        medium[22] = 20;
        medium[510..512].copy_from_slice(&[0x55, 0xaa]);
        medium[512..518].copy_from_slice(&[0xf8, 0xff, 0xff, 0xff, 0xff, 0xff]);
        let root = &mut medium[21 * 512..22 * 512];
        root[..11].copy_from_slice(b"DATA    TXT");
        root[26] = 2;
        root[28] = 3;
        medium[22 * 512..22 * 512 + 3].copy_from_slice(b"old");
        let mut owner = Ownership::new();
        owner.mounted().unwrap();
        Self {
            owner: RefCell::new(owner),
            medium: RefCell::new(medium),
            command: Cell::new(None),
            fail_sync: Cell::new(false),
        }
    }
}

impl SdRead for VirtualFat {
    fn sector_count(&self) -> u32 {
        5000
    }

    fn read_sector(&self, lba: u32, out: &mut [u8; 512]) -> Result<(), sd::Error> {
        let start = lba as usize * 512;
        let medium = self.medium.borrow();
        out.copy_from_slice(medium.get(start..start + 512).ok_or(sd::Error::Io)?);
        Ok(())
    }
}

impl Disk for VirtualFat {
    fn sectors(&self) -> u32 {
        self.command
            .get()
            .filter(|&lease| self.owner.borrow().active(lease))
            .map_or(0, |_| self.sector_count())
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> Result<(), ReadError> {
        if self.sectors() == 0 {
            return Err(ReadError);
        }
        let start = offset as usize;
        out.copy_from_slice(
            self.medium
                .borrow()
                .get(start..start + out.len())
                .ok_or(ReadError)?,
        );
        Ok(())
    }

    fn begin_command(&self) {
        self.command
            .set(self.owner.borrow_mut().acquire(Owner::Msc).ok());
    }

    fn finish_command(&self) {
        if let Some(lease) = self.command.take() {
            let _ = self.owner.borrow_mut().release(lease);
        }
    }

    fn writable(&self) -> bool {
        self.sectors() != 0
    }

    fn write_sector(&self, lba: u32, data: &[u8; 512]) -> Result<(), ReadError> {
        let lease = self.command.get().ok_or(ReadError)?;
        self.owner
            .borrow_mut()
            .host_write(lease)
            .map_err(|_| ReadError)?;
        let start = lba as usize * 512;
        self.medium
            .borrow_mut()
            .get_mut(start..start + 512)
            .ok_or(ReadError)?
            .copy_from_slice(data);
        Ok(())
    }

    fn managed(&self) -> bool {
        true
    }

    fn synchronize(&self) -> Result<(), ReadError> {
        if self.fail_sync.get() {
            self.owner.borrow_mut().quarantine();
            return Err(ReadError);
        }
        self.owner
            .borrow_mut()
            .host_synchronized(self.command.get().ok_or(ReadError)?)
            .map_err(|_| ReadError)
    }

    fn eject(&self) -> Result<(), ReadError> {
        self.owner
            .borrow_mut()
            .host_eject(self.command.get().ok_or(ReadError)?)
            .map_err(|_| ReadError)
    }
}

fn cbw(cmd: &[u8], bytes: u32) -> [u8; 31] {
    let mut out = [0; 31];
    out[..4].copy_from_slice(b"USBC");
    out[8..12].copy_from_slice(&bytes.to_le_bytes());
    out[14] = cmd.len() as u8;
    out[15..15 + cmd.len()].copy_from_slice(cmd);
    out
}

const SYNC: [u8; 10] = [0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const EJECT: [u8; 6] = [0x1b, 0, 0, 0, 2, 0];
const WRITE: [u8; 10] = [0x2a, 0, 0, 0, 0, 22, 0, 0, 1, 0];

fn status(bot: &mut Bot, disk: &VirtualFat, expected: u8) {
    let mut packet = [0; 64];
    assert!(bot.next_is_status());
    assert_eq!(bot.next_in(&mut packet, disk), In::Packet(13));
    assert_eq!(packet[12], expected);
    disk.finish_command();
}

#[test]
fn virtual_fat_only_writes_while_msc_owns_and_remounts_after_confirmed_eject() {
    let disk = VirtualFat::new();
    let fat = Fat::mount(&disk).unwrap();
    let root = ImageBuilder::new_with_options(GEOMETRY, legacy_options())
        .unwrap()
        .build()
        .unwrap();
    let ram = RamVolume::new(&[("ok.txt", b"RAM")]).unwrap();
    let mut vfs = Vfs::new();
    vfs.mount_image(&root).unwrap();
    vfs.mount_volume(MountPoint::Sd, &fat).unwrap();
    vfs.mount_volume(MountPoint::Ram, &ram).unwrap();
    let file = vfs.open("/sd/data.txt").unwrap();
    let ram_file = vfs.open("/ram/ok.txt").unwrap();
    let old = disk.owner.borrow_mut().acquire(Owner::Vfs).unwrap();
    disk.owner.borrow_mut().request_export().unwrap();
    assert_eq!(disk.owner.borrow_mut().request_export(), Err(Error::Busy));
    assert_eq!(disk.owner.borrow_mut().exported(), Err(Error::Busy));
    assert_eq!(
        disk.owner.borrow_mut().acquire(Owner::Vfs),
        Err(Error::NotReady)
    );
    disk.owner.borrow_mut().release(old).unwrap();
    vfs.detach_volume(MountPoint::Sd).unwrap();
    disk.owner.borrow_mut().exported().unwrap();
    assert!(vfs.read(file, &mut [0; 3]).is_err());
    assert!(vfs.open("/sd/data.txt").is_err());
    let mut ram_data = [0; 3];
    vfs.read(ram_file, &mut ram_data).unwrap();
    assert_eq!(&ram_data, b"RAM");
    assert!(vfs.stat("/").is_ok());

    let mut bot = Bot::default();
    assert_eq!(bot.receive(&cbw(&SYNC, 0), &disk), Out::Accepted);
    status(&mut bot, &disk, 0);
    assert_eq!(bot.receive(&cbw(&WRITE, 512), &disk), Out::Accepted);
    let msc = disk.command.get().unwrap();
    for i in 0..8 {
        assert_eq!(
            disk.owner.borrow_mut().acquire(Owner::Vfs),
            Err(Error::NotReady)
        );
        assert_eq!(bot.receive(&[b'n' + i; 64], &disk), Out::Accepted);
    }
    status(&mut bot, &disk, 0);
    assert_eq!(bot.receive(&cbw(&EJECT, 0), &disk), Out::Accepted);
    status(&mut bot, &disk, 1);
    assert_eq!(bot.receive(&cbw(&SYNC, 0), &disk), Out::Accepted);
    status(&mut bot, &disk, 0);
    assert_eq!(bot.receive(&cbw(&EJECT, 0), &disk), Out::Accepted);
    assert_eq!(disk.owner.borrow_mut().mounted(), Err(Error::Busy));
    status(&mut bot, &disk, 0);
    disk.owner.borrow_mut().mounted().unwrap();
    assert_eq!(disk.owner.borrow_mut().release(old), Err(Error::Stale));
    assert_eq!(disk.owner.borrow_mut().release(msc), Err(Error::Stale));
    let remounted = Fat::mount(&disk).unwrap();
    vfs.mount_volume(MountPoint::Sd, &remounted).unwrap();
    let new_file = vfs.open("/sd/data.txt").unwrap();
    assert_ne!(new_file, file);
    let mut data = [0; 3];
    vfs.read(new_file, &mut data).unwrap();
    assert_eq!(&data, b"nnn");
}

#[test]
fn failure_and_transport_abort_leave_no_second_owner() {
    for fault in [
        "disconnect",
        "removal",
        "sync",
        "unmount",
        "remount",
        "dma timeout",
    ] {
        let disk = VirtualFat::new();
        disk.owner.borrow_mut().request_export().unwrap();
        if fault == "unmount" {
            disk.owner.borrow_mut().quarantine();
        } else {
            disk.owner.borrow_mut().exported().unwrap();
            let mut bot = Bot::default();
            match fault {
                "disconnect" => disk.owner.borrow_mut().disconnect(),
                "removal" => disk.owner.borrow_mut().removed(),
                "sync" => {
                    disk.fail_sync.set(true);
                    assert_eq!(bot.receive(&cbw(&SYNC, 0), &disk), Out::Accepted);
                    status(&mut bot, &disk, 1);
                }
                _ => {
                    assert_eq!(bot.receive(&cbw(&SYNC, 0), &disk), Out::Accepted);
                    status(&mut bot, &disk, 0);
                    assert_eq!(bot.receive(&cbw(&EJECT, 0), &disk), Out::Accepted);
                    assert_eq!(disk.owner.borrow_mut().mounted(), Err(Error::Busy));
                    if fault == "remount" {
                        status(&mut bot, &disk, 0);
                    }
                    disk.owner.borrow_mut().quarantine();
                }
            }
        }
        assert_eq!(disk.owner.borrow().state(), State::Quarantined, "{fault}");
        for side in [Owner::Vfs, Owner::Msc] {
            assert_eq!(
                disk.owner.borrow_mut().acquire(side),
                Err(Error::NotReady),
                "{fault}"
            );
        }
        assert_eq!(disk.owner.borrow_mut().mounted(), Err(Error::Busy));
    }
}

#[test]
fn incomplete_scsi_sector_cannot_be_committed_or_reused_as_a_cbw() {
    let disk = VirtualFat::new();
    let mut bot = Bot::default();
    disk.owner.borrow_mut().request_export().unwrap();
    disk.owner.borrow_mut().exported().unwrap();
    assert_eq!(bot.receive(&cbw(&WRITE, 512), &disk), Out::Accepted);
    assert_eq!(bot.receive(&[0x55; 64], &disk), Out::Accepted);
    assert_eq!(bot.receive(&cbw(&SYNC, 0), &disk), Out::StallOut);
    let mut sector = [0; 512];
    disk.read_sector(22, &mut sector).unwrap();
    assert_eq!(&sector[..3], b"old");
}
