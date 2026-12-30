//! Experimental independent root. Its private callback copies read-only NOR bytes.

use core::{cell::RefCell, mem::size_of};
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_storage::lfs_core::streaming::{
    DirectoryState, Error as ReadError, Geometry, ReadDevice, StreamingFs,
};
use littledors_runtime::{
    Error as LoadError, HEADER, Kind, LoadPlan, Loaded, arena::Allocation, invoke,
};
use littledors_sdk::{
    ABI_MAJOR, ABI_MINOR, Api, BUSY, DEINIT, INIT, INVALID, IO, IPC, NO_RESOURCE, NOT_FOUND, START,
    STOP, vfs,
};
use littledors_storage::{
    DirEntry, Error, FileType, RootService, VfsError,
    littlefs::{Finished, Handle, Mode, Op},
};

#[allow(dead_code)]
#[path = "../../../sdk/littlefs-service/src/protocol.rs"]
mod wire;

const PATH: &[u8] = b"/sys/littlefs.xsv";
const GEOMETRY: Geometry = Geometry {
    block_size: littledors_storage::BLOCK_SIZE as u32,
    block_count: littledors_storage::BLOCK_COUNT as u32,
};
const _: () =
    assert!(wire::BLOCK_BYTES == GEOMETRY.block_size && wire::BLOCKS == GEOMETRY.block_count);
const MAX_IMAGE: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Boot,
    Closed,
    Starting,
    Worker,
    Stopping,
    Quarantined,
}

#[derive(Clone, Copy)]
struct Resident {
    image: Loaded,
    arena: Option<Allocation>,
    mailbox: usize,
}

struct State {
    owner: Owner,
    generation: u32,
    resident: Option<Resident>,
    call: Option<u32>,
}

static STATE: ThreadModeMutex<RefCell<State>> = ThreadModeMutex::new(RefCell::new(State {
    owner: Owner::Boot,
    generation: 0,
    resident: None,
    call: None,
}));

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.borrow().borrow_mut())
}

fn copy_block(block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
    if block >= GEOMETRY.block_count
        || offset > GEOMETRY.block_size
        || output.len() > (GEOMETRY.block_size - offset) as usize
    {
        return Err(());
    }
    // This profile holds the FLASH token throughout boot and contains no
    // writer. CS0 and the LittleFS partition retain their existing mapping.
    let base = 0x1000_0000 + littledors_storage::FLASH_OFFSET;
    let address = base + block * GEOMETRY.block_size + offset;
    let source = unsafe { core::slice::from_raw_parts(address as *const u8, output.len()) };
    output.copy_from_slice(source);
    Ok(())
}

struct BootMedium;

impl ReadDevice for BootMedium {
    type Error = ();

    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), ()> {
        if state(|s| s.owner != Owner::Boot) {
            return Err(());
        }
        copy_block(block, offset, output)
    }
}

fn boot_error(error: ReadError) -> VfsError {
    match error {
        ReadError::NotFound => Error::NotFound.into(),
        ReadError::RecoveryRequired(_) => VfsError::RecoveryPending,
        ReadError::Io => Error::Io.into(),
        _ => Error::Corrupt.into(),
    }
}

// The complete lifetime of the bootstrap reader, its only token and cache.
#[inline(never)]
fn boot_load() -> Result<Resident, VfsError> {
    let mut fs = StreamingFs::<_, 128>::mount(BootMedium, GEOMETRY).map_err(boot_error)?;
    let mut dir = DirectoryState::new();
    let token = fs.open_file(PATH, &mut dir).map_err(boot_error)?;
    let result = (|| {
        let length = fs.file_size(token).map_err(|_| LoadError::Read)? as usize;
        let mut header = [0; HEADER];
        if fs.read_file(token, &mut header) != Ok(HEADER) {
            return Err(LoadError::Read);
        }
        #[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
        if littledors_runtime::xip::is_descriptor(&header) {
            let (image, arena) = crate::capsule::boot_extent(&header, length)?;
            return Ok(Resident {
                image,
                arena: Some(arena),
                mailbox: 0,
            });
        }
        let plan = LoadPlan::inspect(&header, length)?;
        if plan.kind != Kind::Service || !plan.relocatable || plan.ram > MAX_IMAGE {
            return Err(LoadError::Format);
        }
        #[allow(unused_mut)]
        let mut place = |destination: &mut [u8], base| {
            plan.load_stream(&header, destination, base, |bytes| {
                if fs.read_file(token, bytes) == Ok(bytes.len()) {
                    Ok(())
                } else {
                    Err(LoadError::Read)
                }
            })
        };
        #[cfg(littledors_rp2350)]
        let (image, arena) = crate::load_arena::load(true, plan.ram, place)
            .map(|(image, arena)| (image, Some(arena)))?;
        #[cfg(not(littledors_rp2350))]
        let (image, arena) = {
            let base = littledors_runtime::SERVICE_BASE + MAX_IMAGE as u32;
            let region = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, MAX_IMAGE) };
            (place(region, base)?, None)
        };
        Ok(Resident {
            image,
            arena,
            mailbox: 0,
        })
    })();
    let closed = fs.close_file(token);
    fs.unmount();
    match (result, closed) {
        (Ok(resident), Ok(())) => Ok(resident),
        (Ok(resident), Err(error)) => {
            if !reclaim(resident, true) {
                state(|s| s.owner = Owner::Quarantined);
            }
            Err(boot_error(error))
        }
        (Err(error), _) => Err(match error {
            LoadError::Read => Error::Io.into(),
            LoadError::NoMemory => VfsError::TooManyOpenFiles,
            _ => Error::Corrupt.into(),
        }),
    }
}

unsafe extern "C" fn read_dispatch(
    context: u32,
    op: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    if context != wire::ID
        || op != wire::MEDIA_READ
        || input_len != 12
        || output_len == 0
        || output_len as usize > wire::IO_BYTES
    {
        return INVALID;
    }
    let grant = state(|s| {
        let active = matches!(
            (s.owner, s.call),
            (Owner::Starting, Some(START)) | (Owner::Worker, Some(IPC))
        );
        s.resident
            .filter(|_| active)
            .map(|resident| (s.generation, resident.image))
    });
    let Some((generation, image)) = grant else {
        return INVALID;
    };
    if !image.allows_buffer(input.addr(), 12, false)
        || !image.allows_buffer(output.addr(), output_len as usize, true)
        || (input.addr() < output.addr() + output_len as usize && output.addr() < input.addr() + 12)
    {
        return INVALID;
    }
    let request = unsafe { input.cast::<[u32; 3]>().read_unaligned() };
    if request[0] != generation {
        return INVALID;
    }
    let output = unsafe { core::slice::from_raw_parts_mut(output, output_len as usize) };
    copy_block(request[1], request[2], output).map_or(IO, |()| output_len as i32)
}

crate::kernel_dispatch::kernel_dispatch!(read_on_msp, read_dispatch);

static API: Api = Api {
    table_bytes: size_of::<Api>() as u16,
    major: ABI_MAJOR,
    minor: ABI_MINOR,
    dispatch: read_on_msp,
};

#[inline(never)]
fn call(resident: Resident, op: u32, arg: u32) -> i32 {
    if !state(|s| {
        if s.call.is_some() {
            return false;
        }
        s.call = Some(op);
        true
    }) {
        return BUSY;
    }
    // Any native caller is parked on its own PSP by kernel_dispatch. The
    // trampoline preserves that PSP and r9 across the isolated leaf entry.
    let status = unsafe { invoke(resident.image, &API, wire::ID, op, arg) };
    state(|s| s.call = None);
    status
}

fn reclaim(resident: Resident, quiet: bool) -> bool {
    #[cfg(all(littledors_rp2350, feature = "independent-lfs-release-fault"))]
    if quiet && resident.image.xip_extent().is_some() {
        // Qualification only: make a quiet release fail through the real
        // lease table, keeping the occupied extent recorded as held.
        let _ = crate::capsule::retire_xip(resident.image, false);
    }
    #[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
    let quiet = crate::capsule::retire_xip(resident.image, quiet).is_ok() && quiet;
    if let Some(arena) = resident.arena {
        return crate::load_arena::reclaim(arena, quiet).is_ok() && quiet;
    } else if quiet {
        unsafe { (resident.image.base as *mut u8).write_bytes(0, resident.image.bytes) };
    }
    quiet
}

fn rollback(resident: Resident) {
    state(|s| s.owner = Owner::Stopping);
    let quiet = call(resident, STOP, 0) == 0 && call(resident, DEINIT, 0) == 0;
    let quiet = reclaim(resident, quiet);
    state(|s| {
        s.resident = None;
        s.owner = if quiet {
            Owner::Boot
        } else {
            Owner::Quarantined
        };
    });
    if quiet {
        let _ = StreamingFs::<_, 128>::mount(BootMedium, GEOMETRY);
    }
}

pub fn start() -> Result<(), VfsError> {
    let generation = state(|s| {
        if s.owner != Owner::Boot {
            return Err(VfsError::AlreadyMounted);
        }
        s.generation.checked_add(1).ok_or(VfsError::Stale)
    })?;
    let mut resident = boot_load()?;
    // VFS never held the bootstrap reader. The file, cache and reader no
    // longer exist when the sole medium lease changes owner.
    state(|s| {
        s.owner = Owner::Closed;
        s.generation = generation;
    });
    state(|s| {
        s.resident = Some(resident);
        s.owner = Owner::Starting;
    });
    let starting = (|| {
        if call(resident, INIT, wire::PROBE_MAILBOX) != 0 {
            return Err(Error::Io.into());
        }
        let mailbox = call(resident, IPC, wire::PROBE_MAILBOX);
        if mailbox <= 0 {
            return Err(Error::Io.into());
        }
        let mailbox = mailbox as usize;
        if mailbox % core::mem::align_of::<wire::Mailbox>() != 0
            || !resident
                .image
                .allows_buffer(mailbox, size_of::<wire::Mailbox>(), true)
            || mailbox + size_of::<wire::Mailbox>() > resident.image.stack_bottom as usize
        {
            return Err(Error::Corrupt.into());
        }
        resident.mailbox = mailbox;
        state(|s| s.resident = Some(resident));
        let status = call(resident, START, generation);
        if status != 0 {
            return Err(worker_error(status));
        }
        state(|s| s.owner = Owner::Worker);
        crate::storage::with(|vfs| vfs.mount_independent(&ROOT))
    })();
    if starting.is_err() {
        rollback(resident)
    }
    starting
}

pub fn retire() {
    if !state(|s| s.owner == Owner::Worker) {
        return;
    }
    if crate::storage::with(|vfs| vfs.close_independent()).is_err() {
        if let Some(resident) = state(|s| {
            s.owner = Owner::Quarantined;
            s.resident.take()
        }) {
            reclaim(resident, false);
        }
        return;
    }
    if let Some(resident) = state(|s| s.resident) {
        rollback(resident)
    }
}

#[cfg(feature = "independent-lfs-qualification")]
pub fn qualify(mut feed_watchdog: impl FnMut()) -> Result<(), VfsError> {
    use littledors_storage::{Mutation, OPEN_READ, Vfs};
    const PATH: &str = "/names/ascii.txt";
    let mut previous = None;
    for _ in 0..25 {
        feed_watchdog();
        #[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
        let before = (crate::load_arena::accounting(), crate::capsule::flash_inventory());
        start()?;
        if start() != Err(VfsError::AlreadyMounted) {
            return Err(Error::Corrupt.into());
        }
        let resident = state(|s| s.resident).ok_or(VfsError::NotMounted)?;
        #[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
        if resident.image.xip_extent().is_some()
            && crate::capsule::flash_inventory().1 != before.1.1 + 1
        {
            retire();
            return Err(Error::Corrupt.into());
        }
        let generation = ROOT.generation();
        let check = crate::storage::with(|vfs| {
            if let Some((old_generation, token, completion)) = previous
                && (generation <= old_generation
                    || vfs.owned_file(123, token) != Err(VfsError::InvalidHandle)
                    || vfs.poll(123, completion, &mut [0; 8]) != Err(VfsError::Stale))
            {
                return Err(Error::Corrupt.into());
            }
            let file = vfs.open_owned(123, PATH)?;
            let mut bytes = [0; 16];
            let count = vfs.read(file, &mut bytes)?;
            if &bytes[..count] != b"NAME-ASCII-OK" {
                return Err(Error::Corrupt.into());
            }
            let completion = vfs.submit(
                123,
                Mutation::OpenEx {
                    flags: OPEN_READ,
                    path: PATH,
                },
            )?;
            previous = Some((generation, Vfs::token(file), completion));
            Ok(())
        });
        retire();
        check?;
        if state(|s| s.owner != Owner::Boot) {
            return Err(Error::Io.into());
        }
        #[cfg(all(littledors_rp2350, feature = "independent-lfs-xip"))]
        if (crate::load_arena::accounting(), crate::capsule::flash_inventory()) != before {
            return Err(Error::Corrupt.into());
        }
        let image = unsafe {
            core::slice::from_raw_parts(resident.image.base as *const u8, resident.image.bytes)
        };
        if image.iter().any(|&byte| byte != 0) {
            return Err(Error::Corrupt.into());
        }
    }
    feed_watchdog();
    Ok(())
}

pub fn diagnostic() -> &'static [u8] {
    match state(|s| s.owner) {
        Owner::Worker => b"lfs-handoff=worker-ro\r\n",
        Owner::Boot => b"lfs-handoff=boot-recovery\r\n",
        Owner::Quarantined => b"lfs-handoff=quarantined\r\n",
        _ => b"lfs-handoff=closed\r\n",
    }
}

fn worker_error(status: i32) -> VfsError {
    match status {
        BUSY => VfsError::Busy,
        NOT_FOUND => Error::NotFound.into(),
        NO_RESOURCE => VfsError::TooManyOpenFiles,
        INVALID => Error::InvalidPath.into(),
        IO => Error::Io.into(),
        wire::BAD_UTF8 => Error::Utf8.into(),
        wire::BAD_NAME => Error::NameTooLong.into(),
        wire::NOT_DIR => Error::NotDir.into(),
        wire::IS_DIR => Error::IsDir.into(),
        wire::OUT_OF_BOUNDS => Error::OutOfBounds.into(),
        wire::RECOVERY_PENDING => VfsError::RecoveryPending,
        _ => Error::Corrupt.into(),
    }
}

struct Root;
static ROOT: Root = Root;

impl Root {
    fn request<T>(
        op: u32,
        path: &str,
        offset: u32,
        count: usize,
        answer: impl FnOnce(&wire::Mailbox, usize) -> Result<T, VfsError>,
    ) -> Result<T, VfsError> {
        if path.len() > wire::PATH_BYTES || count > wire::IO_BYTES {
            return Err(Error::OutOfBounds.into());
        }
        let (resident, generation) = state(|s| {
            if s.owner != Owner::Worker {
                return Err(VfsError::NotMounted);
            }
            if s.call.is_some() {
                return Err(VfsError::Busy);
            }
            s.resident
                .map(|resident| (resident, s.generation))
                .ok_or(VfsError::NotMounted)
        })?;
        let mailbox = resident.mailbox as *mut wire::Mailbox;
        {
            let packet = unsafe { &mut *mailbox };
            packet.generation = generation;
            packet.operation = op;
            packet.path_len = path.len() as u32;
            packet.path[..path.len()].copy_from_slice(path.as_bytes());
            packet.offset = offset;
            packet.count = count as u32;
        }
        let result = call(resident, IPC, wire::RUN);
        if result < 0 {
            return Err(worker_error(result));
        }
        if result as usize > wire::IO_BYTES {
            return Err(Error::Corrupt.into());
        }
        answer(unsafe { &*mailbox }, result as usize)
    }

    fn entry(packet: &wire::Mailbox, name: &str) -> Result<DirEntry, VfsError> {
        let ty = match packet.kind {
            kind if kind == u32::from(vfs::DIRECTORY) => FileType::Dir,
            kind if kind == u32::from(vfs::FILE) => FileType::File,
            _ => return Err(Error::Corrupt.into()),
        };
        Ok(DirEntry {
            name: name.into(),
            ty,
            size: packet.size,
        })
    }
}

impl RootService for Root {
    fn stat(&self, path: &str) -> Result<DirEntry, VfsError> {
        Self::request(wire::STAT, path, 0, 0, |packet, _| {
            Self::entry(packet, path.rsplit('/').next().unwrap_or(""))
        })
    }

    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError> {
        Self::request(wire::OPEN_DIR, path, 0, 0, |_, _| Ok(()))?;
        let result = loop {
            let next = Self::request(wire::NEXT_DIR, "", 0, 0, |packet, count| {
                if count == 0 {
                    return Ok(None);
                }
                let name = core::str::from_utf8(&packet.bytes[..count]).map_err(|_| Error::Utf8)?;
                Self::entry(packet, name).map(Some)
            });
            match next {
                Ok(Some(entry)) => visit(entry),
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        let close = Self::request(wire::CLOSE_DIR, "", 0, 0, |_, _| Ok(()));
        result.and(close)
    }

    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError> {
        let mut total = 0;
        for chunk in output.chunks_mut(wire::IO_BYTES) {
            let position = offset
                .checked_add(total)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or(Error::OutOfBounds)?;
            let read = Self::request(wire::READ, path, position, chunk.len(), |packet, count| {
                chunk
                    .get_mut(..count)
                    .ok_or(Error::Corrupt)?
                    .copy_from_slice(&packet.bytes[..count]);
                Ok(count)
            })?;
            total += read;
            if read < chunk.len() {
                break;
            }
        }
        Ok(total)
    }

    fn read_handle(&self, _: Handle, _: u32, _: &mut [u8]) -> Result<usize, VfsError> {
        Err(VfsError::Stale)
    }
    fn close(&self, _: Handle) {}
    fn submit(&self, _: u32, _: Op, _: &[u8], _: &[u8]) -> Result<u32, VfsError> {
        Err(VfsError::ReadOnly)
    }
    fn poll(&self, _: u32, _: u32) -> Result<Option<Finished>, VfsError> {
        Err(VfsError::Stale)
    }
    fn arena_exit(&self, _: u32) {}
    fn generation(&self) -> u32 {
        state(|s| s.generation)
    }
    fn mode(&self) -> Mode {
        if state(|s| s.owner == Owner::Worker) {
            Mode::ReadOnly
        } else {
            Mode::Unavailable
        }
    }
}
