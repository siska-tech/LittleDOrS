use core::cell::Cell;
use core::fmt::Write as _;
use core::str;
use core::sync::atomic::{AtomicBool, Ordering};
use critical_section::Mutex;

use littledors_runtime::{Error, HEADER, Kind, LoadPlan};
use littledors_sdk::{package, usbfile::wire};
use littledors_storage::{FileId, Mutation, OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_WRITE, Vfs};
use sha2_const_stable::Sha256;

use crate::{target_shell::Output, usbfile::upload::mutate};

const MAX_PACKAGE: usize = 128 * 1024;
const OWNER: u32 = 0x0050_4b47;
static ADMIN_ACTIVE: AtomicBool = AtomicBool::new(false);
static SYSTEM_PERMIT: Mutex<Cell<Option<[u8; 12]>>> = Mutex::new(Cell::new(None));
const RECORD_BYTES: usize = 108;
const SYSTEM_SELECTION: [&str; 2] = ["/sd/stage/SYSTEM0.ACT", "/sd/stage/SYSTEM1.ACT"];

pub struct Paths {
    bytes: [u8; 73],
    len: usize,
}

impl Paths {
    fn new(name: &str) -> Result<Self, Error> {
        let stem = name.strip_suffix(".ldp").ok_or(Error::Format)?;
        if stem.is_empty()
            || stem.len() > 59
            || !stem.as_bytes()[0].is_ascii_alphanumeric()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(Error::Format);
        }
        let mut bytes = [0; 73];
        bytes[..10].copy_from_slice(b"/sd/stage/");
        bytes[10..10 + name.len()].copy_from_slice(name.as_bytes());
        Ok(Self {
            bytes,
            len: 10 + name.len(),
        })
    }

    pub fn staging(&self) -> &str {
        str::from_utf8(&self.bytes[..self.len]).unwrap()
    }

    fn seal(&self) -> ([u8; 73], usize) {
        let mut bytes = self.bytes;
        bytes[self.len - 3..self.len].copy_from_slice(b"act");
        (bytes, self.len)
    }
}

pub fn run_path(path: &str, kind: Kind) -> Result<Option<Paths>, Error> {
    let mut parts = path.trim_start_matches('/').splitn(3, '/');
    if !parts
        .next()
        .is_some_and(|part| part.eq_ignore_ascii_case("sd"))
    {
        return Ok(None);
    }
    if kind == Kind::Service {
        // SD is removable and controlled by its owner. System XSVs keep
        // the existing trusted boot-media path.
        return Err(Error::Format);
    }
    match (parts.next(), parts.next()) {
        (Some(dir), Some(name)) if dir.eq_ignore_ascii_case("apps") => Paths::new(name).map(Some),
        (Some(dir), _)
            if ["stage", "data"]
                .iter()
                .any(|name| dir.eq_ignore_ascii_case(name)) =>
        {
            Err(Error::Format)
        }
        // Retain explicit RUN of legacy RAM capsules on a user-provisioned SD.
        _ => Ok(None),
    }
}

struct Verified {
    offset: usize,
    len: usize,
    digest: [u8; 32],
}

fn inspect(vfs: &mut Vfs<'_>, file: FileId, size: usize, kind: Kind) -> Result<Verified, Error> {
    if !(8 + HEADER + 32..=MAX_PACKAGE).contains(&size) {
        return Err(Error::Bounds);
    }
    let mut prefix = [0; 8];
    vfs.read_exact(file, &mut prefix).map_err(|_| Error::Read)?;
    let manifest_len = u32::from_le_bytes(prefix[4..].try_into().unwrap()) as usize;
    if &prefix[..4] != b"LDP1" || manifest_len > 224 || size < 8 + manifest_len + HEADER + 32 {
        return Err(Error::Format);
    }
    let offset = 8 + manifest_len;
    let len = size - offset - 32;
    let mut manifest = [0; 224];
    let manifest = &mut manifest[..manifest_len];
    let mut header = [0; HEADER];
    vfs.read_exact(file, manifest).map_err(|_| Error::Read)?;
    vfs.read_exact(file, &mut header).map_err(|_| Error::Read)?;
    let plan = LoadPlan::inspect(&header, len)?;
    if plan.kind != kind || !plan.relocatable {
        return Err(Error::Format);
    }
    package::validate(manifest, header[9], header[11]).map_err(|_| Error::Format)?;
    let mut hash = Sha256::new()
        .update(&prefix)
        .update(manifest)
        .update(&header);
    let expected_crc = u32::from_le_bytes(header[60..64].try_into().unwrap());
    header[60..64].fill(0);
    let mut crc = wire::crc32_update(!0, &header);
    let mut left = len - HEADER;
    let mut bytes = [0; 512];
    while left != 0 {
        let size = left.min(bytes.len());
        vfs.read_exact(file, &mut bytes[..size])
            .map_err(|_| Error::Read)?;
        hash = hash.update(&bytes[..size]);
        crc = wire::crc32_update(crc, &bytes[..size]);
        left -= size;
    }
    let mut digest = [0; 32];
    vfs.read_exact(file, &mut digest).map_err(|_| Error::Read)?;
    if hash.finalize() != digest || !crc != expected_crc {
        return Err(Error::Integrity);
    }
    Ok(Verified {
        offset,
        len,
        digest,
    })
}

pub fn open_sealed(
    vfs: &mut Vfs<'_>,
    file: FileId,
    path: &Paths,
    size: usize,
) -> Result<usize, Error> {
    let (seal, len) = path.seal();
    let seal = str::from_utf8(&seal[..len]).unwrap();
    crate::sd_storage::bounded_io(|| {
        let mut expected = [0; 32];
        if vfs.stat(seal).map_err(|_| Error::Integrity)?.size != expected.len() as u32
            || vfs
                .read_at(seal, 0, &mut expected)
                .map_err(|_| Error::Read)?
                != expected.len()
        {
            return Err(Error::Integrity);
        }
        let verified = inspect(vfs, file, size, Kind::App)?;
        if verified.digest != expected {
            return Err(Error::Integrity);
        }
        vfs.seek(file, verified.offset).map_err(|_| Error::Read)?;
        Ok(verified.len)
    })
}

struct Admin;

impl Drop for Admin {
    fn drop(&mut self) {
        let _ = crate::storage::with(|vfs| {
            vfs.release_owner(OWNER);
            Ok(())
        });
        ADMIN_ACTIVE.store(false, Ordering::Release);
    }
}

async fn activate(name: &str) -> Result<(), u16> {
    let path = Paths::new(name).map_err(|_| wire::INVALID)?;
    if ADMIN_ACTIVE.swap(true, Ordering::Acquire) {
        return Err(wire::BUSY);
    }
    let _admin = Admin;
    let (generation, digest) = crate::storage::with(|vfs| {
        let file = vfs.open_owned(OWNER, path.staging())?;
        let size = vfs.file_size(file)?;
        let generation = vfs.file_mount_generation(file)?;
        let inspected = crate::sd_storage::bounded_io(|| inspect(vfs, file, size, Kind::App));
        vfs.close(file)?;
        Ok(inspected.map(|package| (generation, package.digest)))
    })
    .map_err(|_| wire::IO)?
    .map_err(|_| wire::VERIFY_FAILED)?;
    let (seal, len) = path.seal();
    let seal = str::from_utf8(&seal[..len]).unwrap();
    let allowed = || !crate::maintenance::pending();
    let (_, token) = mutate(
        OWNER,
        generation,
        Mutation::OpenEx {
            flags: OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE,
            path: seal,
        },
        &allowed,
    )
    .await?;
    let (count, _) = mutate(
        OWNER,
        generation,
        Mutation::Write {
            token,
            data: &digest,
        },
        &allowed,
    )
    .await?;
    if count != digest.len() {
        return Err(wire::IO);
    }
    mutate(OWNER, generation, Mutation::Sync { token }, &allowed).await?;
    Ok(())
}

pub async fn command(line: &str, out: &mut Output<'_>) -> bool {
    let mut fields = line.split_ascii_whitespace();
    if !fields
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("PKG"))
    {
        return false;
    }
    let verb = fields.next().unwrap_or_default();
    let name = fields.next().unwrap_or_default();
    if !verb.eq_ignore_ascii_case("ACTIVATE") || name.is_empty() || fields.next().is_some() {
        let _ = writeln!(out, "PKG ACTIVATE version.ldp\r");
        return true;
    }
    match activate(name).await {
        Ok(()) => {
            let _ = writeln!(out, "RUN /sd/apps/{name}\r");
        }
        Err(wire::EXISTS) => {
            let _ = writeln!(out, "Activation record exists. Use a new version name\r");
        }
        Err(code) => {
            let _ = writeln!(out, "Package activation rejected ({code})\r");
        }
    }
    true
}

pub(crate) struct Selection {
    path: Paths,
    digest: [u8; 32],
    sequence: u32,
    generation: u64,
}

impl Selection {
    pub(crate) fn staging(&self) -> &str {
        self.path.staging()
    }
}

pub(crate) fn open_service(
    vfs: &mut Vfs<'_>,
    file: FileId,
    selection: &Selection,
    size: usize,
    generation: u64,
) -> Result<usize, Error> {
    if generation != selection.generation {
        return Err(Error::Read);
    }
    crate::sd_storage::bounded_io(|| {
        let verified = inspect(vfs, file, size, Kind::Service)?;
        if verified.digest != selection.digest {
            return Err(Error::Integrity);
        }
        vfs.seek(file, verified.offset).map_err(|_| Error::Read)?;
        Ok(verified.len)
    })
}

fn decode(record: &[u8; RECORD_BYTES], generation: u64) -> Option<Selection> {
    let len = record[8] as usize;
    if &record[..4] != b"LXS1"
        || len > 63
        || wire::crc32_update(!0, &record[..104]) ^ !0
            != u32::from_le_bytes(record[104..].try_into().unwrap())
    {
        return None;
    }
    let sequence = u32::from_le_bytes(record[4..8].try_into().unwrap());
    if sequence == 0 {
        return None;
    }
    let name = str::from_utf8(&record[9..9 + len]).ok()?;
    let path = Paths::new(name).ok()?;
    Some(Selection {
        path,
        sequence,
        generation,
        digest: record[72..104].try_into().unwrap(),
    })
}

fn system_records(vfs: &mut Vfs<'_>) -> [Option<Selection>; 2] {
    vfs.refresh_media();
    let generation = vfs.mount_generation("/sd");
    if generation == 0 {
        return [None, None];
    }
    SYSTEM_SELECTION.map(|path| {
        let mut record = [0; RECORD_BYTES];
        let count = crate::sd_storage::bounded_io(|| vfs.read_at(path, 0, &mut record)).ok()?;
        (count == record.len())
            .then(|| decode(&record, generation))
            .flatten()
    })
}

pub(crate) fn system_boot_order() -> [Option<Selection>; 2] {
    let Some(permit) = critical_section::with(|cs| SYSTEM_PERMIT.borrow(cs).take()) else {
        return [None, None];
    };
    crate::storage::with(|vfs| {
        let mut records = system_records(vfs);
        if records[0].as_ref().map(|r| r.sequence) < records[1].as_ref().map(|r| r.sequence) {
            records.swap(0, 1);
        }
        Ok(records.map(|record| record.filter(|record| record.digest[..12] == permit)))
    })
    .unwrap_or([None, None])
}

/// Three dedicated scratch words bind a clean reboot to the exact locally
/// approved package, independently of the removable card's records.
pub(crate) fn arm_restart() {
    let selected = critical_section::with(|cs| SYSTEM_PERMIT.borrow(cs).take());
    let digest = selected.unwrap_or([0; 12]);
    let watchdog = embassy_rp::pac::WATCHDOG;
    for (word, bytes) in [
        watchdog.scratch1(),
        watchdog.scratch2(),
        watchdog.scratch3(),
    ]
    .into_iter()
    .zip(digest.chunks_exact(4))
    {
        word.write_value(u32::from_le_bytes(bytes.try_into().unwrap()));
    }
}

pub(crate) fn consume_restart(clean: bool) {
    let watchdog = embassy_rp::pac::WATCHDOG;
    let mut digest = [0; 12];
    for (word, bytes) in [
        watchdog.scratch1(),
        watchdog.scratch2(),
        watchdog.scratch3(),
    ]
    .into_iter()
    .zip(digest.chunks_exact_mut(4))
    {
        bytes.copy_from_slice(&word.read().to_le_bytes());
        word.write_value(0);
    }
    if clean && digest != [0; 12] {
        critical_section::with(|cs| SYSTEM_PERMIT.borrow(cs).set(Some(digest)));
    }
}

async fn select_system(name: &str) -> Result<(), u16> {
    let paths = Paths::new(name).map_err(|_| wire::INVALID)?;
    if ADMIN_ACTIVE.swap(true, Ordering::Acquire) {
        return Err(wire::BUSY);
    }
    let _admin = Admin;
    critical_section::with(|cs| SYSTEM_PERMIT.borrow(cs).set(None));
    let (generation, digest, candidates) = crate::storage::with(|vfs| {
        let file = vfs.open_owned(OWNER, paths.staging())?;
        let size = vfs.file_size(file)?;
        let generation = vfs.file_mount_generation(file)?;
        let inspected = crate::sd_storage::bounded_io(|| inspect(vfs, file, size, Kind::Service));
        vfs.close(file)?;
        Ok(inspected.map(|package| (generation, package.digest, system_records(vfs))))
    })
    .map_err(|_| wire::IO)?
    .map_err(|_| wire::VERIFY_FAILED)?;
    let sequences = candidates.map(|record| record.map_or(0, |record| record.sequence));
    let inactive = usize::from(sequences[1] < sequences[0]);
    let next = sequences[0]
        .max(sequences[1])
        .checked_add(1)
        .ok_or(wire::IO)?;
    let mut record = [0; RECORD_BYTES];
    record[..4].copy_from_slice(b"LXS1");
    record[4..8].copy_from_slice(&next.to_le_bytes());
    record[8] = name.len() as u8;
    record[9..9 + name.len()].copy_from_slice(name.as_bytes());
    record[72..104].copy_from_slice(&digest);
    let checksum = !wire::crc32_update(!0, &record[..104]);
    record[104..].copy_from_slice(&checksum.to_le_bytes());
    let allowed = || !crate::maintenance::pending();
    let (_, token) = mutate(
        OWNER,
        generation,
        Mutation::OpenEx {
            flags: OPEN_WRITE | OPEN_CREATE | littledors_storage::OPEN_TRUNCATE,
            path: SYSTEM_SELECTION[inactive],
        },
        &allowed,
    )
    .await?;
    let (count, _) = mutate(
        OWNER,
        generation,
        Mutation::Write {
            token,
            data: &record,
        },
        &allowed,
    )
    .await?;
    if count != RECORD_BYTES {
        return Err(wire::IO);
    }
    mutate(OWNER, generation, Mutation::Sync { token }, &allowed).await?;
    let permit = digest[..12].try_into().unwrap();
    if permit == [0; 12] {
        return Err(wire::VERIFY_FAILED);
    }
    critical_section::with(|cs| SYSTEM_PERMIT.borrow(cs).set(Some(permit)));
    Ok(())
}

/// The PicoCalc keyboard frontend is the only caller of this command.
pub(crate) async fn physical_command(line: &str, out: &mut Output<'_>) -> bool {
    let mut fields = line.split_ascii_whitespace();
    if !fields
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("SYSXSV"))
    {
        return false;
    }
    let select = fields
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("SELECT"));
    let name = fields.next().unwrap_or_default();
    let confirm = fields
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("CONFIRM"));
    if !select || name.is_empty() || !confirm || fields.next().is_some() {
        let _ = writeln!(out, "SYSXSV SELECT version.ldp CONFIRM\r");
        return true;
    }
    match select_system(name).await {
        Ok(()) => {
            let _ = writeln!(out, "External XSV selected for next normal boot\r");
        }
        Err(code) => {
            let _ = writeln!(out, "External XSV selection rejected ({code})\r");
        }
    }
    true
}
