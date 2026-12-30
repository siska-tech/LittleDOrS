#![cfg(feature = "sd-fat-write")]
//! How many write commands one mutation costs, by cluster size: a few at any (D-26).
//! The Core gives a whole mutation 1.5 s (`boards/rp2040/src/sd_storage.rs`).
use std::io::Cursor;

use fatfs::{FatType, FormatVolumeOptions, IoBase, Read, Seek, SeekFrom, Write, format_volume};
use littledors_storage::SdMutation as M;
use littledors_storage::sd::fat_write::mutate;
use littledors_storage::sd::{Error, SECTOR_BYTES, SdRead, SdWrite};

/// The image, and the first sector of each write command.
struct Card(Vec<u8>, Vec<u32>);
struct Formatter<'a>(Cursor<&'a mut [u8]>);
impl IoBase for Formatter<'_> {
    type Error = ();
}
impl Read for Formatter<'_> {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, ()> {
        std::io::Read::read(&mut self.0, out).map_err(|_| ())
    }
}
impl Write for Formatter<'_> {
    fn write(&mut self, data: &[u8]) -> Result<usize, ()> {
        std::io::Write::write(&mut self.0, data).map_err(|_| ())
    }
    fn flush(&mut self) -> Result<(), ()> {
        Ok(())
    }
}
impl Seek for Formatter<'_> {
    fn seek(&mut self, position: SeekFrom) -> Result<u64, ()> {
        let position = match position {
            SeekFrom::Start(n) => std::io::SeekFrom::Start(n),
            SeekFrom::End(n) => std::io::SeekFrom::End(n),
            SeekFrom::Current(n) => std::io::SeekFrom::Current(n),
        };
        std::io::Seek::seek(&mut self.0, position).map_err(|_| ())
    }
}
impl SdRead for Card {
    fn sector_count(&self) -> u32 {
        (self.0.len() / SECTOR_BYTES) as u32
    }
    fn read_sector(&self, lba: u32, out: &mut [u8; SECTOR_BYTES]) -> Result<(), Error> {
        let at = lba as usize * SECTOR_BYTES;
        out.copy_from_slice(&self.0[at..at + SECTOR_BYTES]);
        Ok(())
    }
}
impl SdWrite for Card {
    fn write_sector(&mut self, lba: u32, data: &[u8; SECTOR_BYTES]) -> Result<(), Error> {
        let at = lba as usize * SECTOR_BYTES;
        self.0[at..at + SECTOR_BYTES].copy_from_slice(data);
        self.1.push(lba);
        Ok(())
    }
    fn write_zeros(&mut self, lba: u32, count: u32) -> Result<(), Error> {
        let at = lba as usize * SECTOR_BYTES;
        self.0[at..at + count as usize * SECTOR_BYTES].fill(0);
        self.1.push(lba);
        Ok(())
    }
    fn sync(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

#[test]
fn programs_of_each_mutation() {
    for per in [1usize, 8, 64] {
        let sectors = 4_400 * per + 200;
        let mut bytes = vec![0; sectors * SECTOR_BYTES];
        format_volume(
            &mut Formatter(Cursor::new(&mut bytes[..])),
            FormatVolumeOptions::new().fat_type(FatType::Fat16).bytes_per_cluster((per * SECTOR_BYTES) as u32),
        )
        .unwrap();
        bytes[(sectors - 4_300 * per) * SECTOR_BYTES..].fill(0x5a); // old data in free clusters
        let mut card = Card(bytes, Vec::new());
        let mut go = |name: &str, path: &str, m: M<'_>| {
            card.1.clear();
            assert!(mutate(&mut card, path, m).is_ok(), "{name}");
            let n = card.1.len();
            assert!(n <= 12, "{name}: {n} write commands with {per} sectors per cluster");
            println!("{per:2} sectors/cluster {name:8} {n:3} programs, 1500 ms allows {:6.1} ms each; first {:?}", 1500.0 / n as f32, &card.1[..n.min(8)]);
        };
        go("mkdir", "/data", M::Mkdir);
        go("mkdir2", "/data/TMP", M::Mkdir);
        go("create", "/data/TMP/N.TXT", M::Open(2 | 4 | 8));
        go("write512", "/data/TMP/N.TXT", M::WriteAt { offset: 0, bytes: &[7; 512] });
        go("rename", "/data/TMP/N.TXT", M::RenameNoReplace("/data/N.TXT"));
        go("remove", "/data/N.TXT", M::Remove);
    }
}
