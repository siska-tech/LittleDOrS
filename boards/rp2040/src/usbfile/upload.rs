use core::cell::RefCell;
use core::str;

use embassy_sync::blocking_mutex::ThreadModeMutex;
use embassy_time::Timer;
use ipc::wire;
use littledors_runtime::Loaded;
use littledors_sdk::usbfile as ipc;
use littledors_storage::{
    Error, FileType, Mutation, OPEN_CREATE, OPEN_EXCLUSIVE, OPEN_WRITE, Vfs, VfsError,
};

const REQUEST_BYTES: usize = wire::MAX_PAYLOAD + 1;
struct Mailbox {
    enabled: bool,
    request: [u8; REQUEST_BYTES],
    len: usize,
    response: [u8; 10],
    response_len: usize,
}

static STATE: ThreadModeMutex<RefCell<Mailbox>> = ThreadModeMutex::new(RefCell::new(Mailbox {
    enabled: false,
    request: [0; REQUEST_BYTES],
    len: 0,
    response: [0; 10],
    response_len: 0,
}));

pub fn begin_session(enabled: bool) {
    let mut state = STATE.borrow().borrow_mut();
    state.enabled = enabled;
    state.len = 0;
    state.response_len = 0;
}

pub unsafe fn dispatch(
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
) -> i32 {
    use littledors_sdk::INVALID;
    if input_len > REQUEST_BYTES
        || output_len > 10
        || !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (input_len != 0
            && output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    let phase = critical_section::with(|cs| super::MAILBOX.borrow_ref(cs).operation);
    let mut state = STATE.borrow().borrow_mut();
    match (operation, phase, input_len, output_len) {
        (ipc::WRITE_MODE, ipc::PACKET, 0, 1) => i32::from(
            state.enabled && crate::storage::with(|vfs| Ok(vfs.sd_writable())).unwrap_or(false),
        ),
        (ipc::WRITE_REQUEST, ipc::PACKET, len, 2) if len != 0 => {
            let status = if !state.enabled {
                wire::READ_ONLY
            } else if state.len != 0 || state.response_len != 0 {
                wire::BUSY
            } else {
                unsafe { input.copy_to_nonoverlapping(state.request.as_mut_ptr(), len) };
                state.len = len;
                0
            };
            unsafe { output.copy_from_nonoverlapping(status.to_le_bytes().as_ptr(), 2) };
            2
        }
        (ipc::WRITE_RESULT, ipc::NEXT_PACKET, 0, 10) => {
            let len = core::mem::take(&mut state.response_len);
            unsafe { output.copy_from_nonoverlapping(state.response.as_ptr(), len) };
            len as i32
        }
        _ => INVALID,
    }
}

struct Destination {
    bytes: [u8; wire::MAX_PATH],
    len: usize,
}

fn destination(bytes: &[u8]) -> Result<Destination, u16> {
    let path = str::from_utf8(bytes).map_err(|_| wire::INVALID)?;
    let (name, package) = if let Some(name) = path.strip_prefix("/sd/data/") {
        (name, false)
    } else if let Some(name) = path.strip_prefix("/sd/stage/") {
        (name, true)
    } else {
        return Err(wire::READ_ONLY);
    };
    if name.is_empty()
        || name.len() > 63
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name.as_bytes()[name.len() - 1].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || (package && !name.ends_with(".ldp"))
        || (!package && name.ends_with(".tmp"))
    {
        return Err(wire::INVALID);
    }
    let mut target = Destination {
        bytes: [0; wire::MAX_PATH],
        len: bytes.len(),
    };
    target.bytes[..target.len].copy_from_slice(bytes);
    Ok(target)
}

impl Destination {
    fn path(&self) -> &str {
        str::from_utf8(&self.bytes[..self.len]).expect("validated destination")
    }
}

struct File {
    target: Destination,
    temp: [u8; 20],
    handle: u64,
    generation: u64,
    size: u32,
    written: u32,
    crc: u32,
}

fn temporary(sequence: u32) -> [u8; 20] {
    let mut path = *b"/sd/stage/T00000.TMP";
    for (offset, digit) in path[11..16].iter_mut().enumerate() {
        *digit = b"0123456789ABCDEF"[((sequence >> (4 * (4 - offset))) & 15) as usize];
    }
    path
}

pub struct Transfer {
    owner: u32,
    sequence: u32,
    file: Option<File>,
    temporary: Option<([u8; 20], u64)>,
}

impl Transfer {
    pub fn new(owner: u32, revision: u32) -> Self {
        Self {
            owner,
            sequence: revision.wrapping_mul(1_299_709) & 0xfffff,
            file: None,
            temporary: None,
        }
    }

    /// The worker retires its handles and queued operation before calling this.
    pub async fn cleanup(&mut self) {
        let Some((temp, generation)) = self.temporary.take() else {
            return;
        };
        let path = str::from_utf8(&temp).unwrap();
        let allowed = || !crate::maintenance::pending();
        let _ = mutate(self.owner, generation, Mutation::Remove { path }, &allowed).await;
        let _ = crate::storage::with(|vfs| {
            vfs.release_owner(self.owner);
            Ok(())
        });
    }

    pub async fn serve(&mut self, allowed: impl Fn() -> bool) {
        let mut request = [0; REQUEST_BYTES];
        let size = {
            let mut state = STATE.borrow().borrow_mut();
            let len = core::mem::take(&mut state.len);
            request[..len].copy_from_slice(&state.request[..len]);
            len
        };
        let mut output = [0; 8];
        let result = if allowed() {
            self.process(&request[..size], &mut output, &allowed).await
        } else {
            Err(wire::READ_ONLY)
        };
        let (status, len) = match result {
            Ok(len) => (0, len),
            Err(status) => (status, 0),
        };
        let mut state = STATE.borrow().borrow_mut();
        state.response[..2].copy_from_slice(&status.to_le_bytes());
        state.response[2..2 + len].copy_from_slice(&output[..len]);
        state.response_len = 2 + len;
    }

    async fn process(
        &mut self,
        request: &[u8],
        response: &mut [u8; 8],
        allowed: &impl Fn() -> bool,
    ) -> Result<usize, u16> {
        let (&op, payload) = request.split_first().ok_or(wire::INVALID)?;
        if op == wire::CANCEL && payload.is_empty() {
            if let Some(file) = self.file.take() {
                self.discard(file, allowed).await?;
            }
            return Ok(0);
        }
        if op == wire::BEGIN_WRITE {
            let (size, path) = payload.split_first_chunk::<4>().ok_or(wire::INVALID)?;
            if self.temporary.is_some() {
                return Err(wire::BUSY);
            }
            let size = u32::from_le_bytes(*size);
            if size > wire::MAX_FILE {
                return Err(wire::TOO_LARGE);
            }
            let target = destination(path)?;
            let generation = crate::storage::with(|vfs| {
                vfs.refresh_media();
                if !vfs.sd_writable() {
                    return Err(VfsError::ReadOnly);
                }
                Ok(vfs.mount_generation("/sd"))
            })
            .map_err(status)?;
            ensure_directory(self.owner, generation, "/sd/stage", allowed).await?;
            if target.path().starts_with("/sd/data/") {
                ensure_directory(self.owner, generation, "/sd/data", allowed).await?;
            }
            crate::storage::with(|vfs| absent(vfs, target.path())).map_err(status)?;
            let mut opened = None;
            for _ in 0..8 {
                self.sequence = self.sequence.wrapping_add(1) & 0xfffff;
                let temp = temporary(self.sequence);
                let path = str::from_utf8(&temp).expect("temporary path");
                match crate::storage::with(|vfs| {
                    current(vfs, generation)?;
                    absent(vfs, path)
                })
                .map_err(status)
                {
                    Ok(()) => {}
                    Err(wire::EXISTS) => continue,
                    Err(error) => return Err(error),
                }
                self.temporary = Some((temp, generation));
                match mutate(
                    self.owner,
                    generation,
                    Mutation::OpenEx {
                        flags: OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE,
                        path,
                    },
                    allowed,
                )
                .await
                {
                    Ok((_, handle)) => {
                        opened = Some((temp, handle));
                        break;
                    }
                    Err(wire::EXISTS) => self.temporary = None,
                    Err(status) => return Err(status),
                }
            }
            let (temp, handle) = opened.ok_or(wire::BUSY)?;
            response.copy_from_slice(&handle.to_le_bytes());
            self.file = Some(File {
                target,
                temp,
                handle,
                generation,
                size,
                written: 0,
                crc: !0,
            });
            return Ok(8);
        }
        let (token, rest) = payload.split_first_chunk::<8>().ok_or(wire::INVALID)?;
        let file = self
            .file
            .as_mut()
            .filter(|file| file.handle == u64::from_le_bytes(*token))
            .ok_or(wire::STALE_HANDLE)?;
        match op {
            wire::WRITE_CHUNK => {
                let (offset, bytes) = rest.split_first_chunk::<4>().ok_or(wire::INVALID)?;
                if u32::from_le_bytes(*offset) != file.written
                    || bytes.is_empty()
                    || bytes.len() > wire::CHUNK
                    || bytes.len() as u32 > file.size - file.written
                {
                    return Err(wire::INVALID);
                }
                let (count, _) = mutate(
                    self.owner,
                    file.generation,
                    Mutation::Write {
                        token: file.handle,
                        data: bytes,
                    },
                    allowed,
                )
                .await?;
                if count != bytes.len() {
                    return Err(wire::IO);
                }
                file.written += count as u32;
                file.crc = wire::crc32_update(file.crc, bytes);
                Ok(0)
            }
            wire::ABORT_WRITE if rest.is_empty() => {
                let file = self.file.take().unwrap();
                self.discard(file, allowed).await?;
                Ok(0)
            }
            wire::COMMIT_WRITE => {
                let crc = u32::from_le_bytes(rest.try_into().map_err(|_| wire::INVALID)?);
                if file.written != file.size || !file.crc != crc {
                    return Err(wire::VERIFY_FAILED);
                }
                crate::storage::with(|vfs| absent(vfs, file.target.path())).map_err(status)?;
                let file = self.file.take().unwrap();
                let path = str::from_utf8(&file.temp).unwrap();
                mutate(
                    self.owner,
                    file.generation,
                    Mutation::Sync { token: file.handle },
                    allowed,
                )
                .await?;
                close(self.owner, file.generation, file.handle)?;
                verify(file.generation, path, file.size, crc, allowed).await?;
                mutate(
                    self.owner,
                    file.generation,
                    Mutation::RenameNoReplace {
                        old: path,
                        new: file.target.path(),
                    },
                    allowed,
                )
                .await?;
                self.temporary = None;
                response[..4].copy_from_slice(&crc.to_le_bytes());
                Ok(4)
            }
            _ => Err(wire::INVALID),
        }
    }

    async fn discard(&mut self, file: File, allowed: &impl Fn() -> bool) -> Result<(), u16> {
        let path = str::from_utf8(&file.temp).unwrap();
        close(self.owner, file.generation, file.handle)?;
        mutate(
            self.owner,
            file.generation,
            Mutation::Remove { path },
            allowed,
        )
        .await?;
        self.temporary = None;
        Ok(())
    }
}

fn current(vfs: &mut Vfs<'_>, generation: u64) -> Result<(), VfsError> {
    vfs.refresh_media();
    if vfs.mount_generation("/sd") != generation {
        return Err(VfsError::Stale);
    }
    Ok(())
}

fn absent(vfs: &Vfs<'_>, path: &str) -> Result<(), VfsError> {
    match vfs.stat(path) {
        Err(VfsError::Filesystem(Error::NotFound)) => Ok(()),
        Ok(_) => Err(Error::AlreadyExists.into()),
        Err(error) => Err(error),
    }
}

async fn ensure_directory(
    owner: u32,
    generation: u64,
    path: &str,
    allowed: &impl Fn() -> bool,
) -> Result<(), u16> {
    let existing = crate::storage::with(|vfs| {
        current(vfs, generation)?;
        vfs.stat(path)
    });
    match existing {
        Ok(entry) if entry.ty == FileType::Dir => Ok(()),
        Err(VfsError::Filesystem(Error::NotFound)) => {
            mutate(owner, generation, Mutation::Mkdir { path }, allowed)
                .await
                .map(|_| ())
        }
        Ok(_) => Err(wire::INVALID),
        Err(error) => Err(status(error)),
    }
}

pub(crate) async fn mutate(
    owner: u32,
    generation: u64,
    mutation: Mutation<'_>,
    allowed: &impl Fn() -> bool,
) -> Result<(usize, u64), u16> {
    if !allowed() {
        return Err(wire::READ_ONLY);
    }
    let ticket = crate::storage::with(|vfs| {
        current(vfs, generation)?;
        vfs.submit(owner, mutation)
    })
    .map_err(status)?;
    let mut out = [0; 8];
    for _ in 0..150 {
        Timer::after_millis(10).await;
        if !allowed() {
            return Err(wire::IO);
        }
        if let Some(count) =
            crate::storage::with(|vfs| vfs.poll(owner, ticket, &mut out)).map_err(status)?
        {
            return Ok((count, u64::from_le_bytes(out)));
        }
    }
    Err(wire::IO)
}

fn close(owner: u32, generation: u64, handle: u64) -> Result<(), u16> {
    crate::storage::with(|vfs| {
        current(vfs, generation)?;
        let file = vfs.owned_file(owner, handle)?;
        vfs.close(file)
    })
    .map_err(status)
}

async fn verify(
    generation: u64,
    path: &str,
    size: u32,
    crc: u32,
    allowed: &impl Fn() -> bool,
) -> Result<(), u16> {
    let mut buffer = [0; wire::CHUNK];
    let actual_size = crate::storage::with(|vfs| {
        current(vfs, generation)?;
        Ok(vfs.stat(path)?.size)
    })
    .map_err(status)?;
    if size != actual_size {
        return Err(wire::VERIFY_FAILED);
    }
    let mut offset = 0usize;
    let mut state = !0;
    while offset < size as usize {
        if !allowed() {
            return Err(wire::IO);
        }
        let limit = (size as usize - offset).min(buffer.len());
        let count = crate::storage::with(|vfs| {
            current(vfs, generation)?;
            crate::sd_storage::bounded_io(|| vfs.read_at(path, offset, &mut buffer[..limit]))
        })
        .map_err(status)?;
        if count == 0 {
            return Err(wire::VERIFY_FAILED);
        }
        state = wire::crc32_update(state, &buffer[..count]);
        offset += count;
        embassy_futures::yield_now().await;
    }
    if !state == crc {
        Ok(())
    } else {
        Err(wire::VERIFY_FAILED)
    }
}

fn status(error: VfsError) -> u16 {
    match error {
        VfsError::Busy | VfsError::TooManyOpenFiles => wire::BUSY,
        VfsError::ReadOnly => wire::READ_ONLY,
        VfsError::Stale | VfsError::InvalidHandle => wire::STALE_HANDLE,
        VfsError::Filesystem(Error::AlreadyExists) => wire::EXISTS,
        VfsError::Filesystem(Error::NotFound) => wire::NOT_FOUND,
        VfsError::Filesystem(Error::NoSpace) => wire::NO_SPACE,
        _ => wire::IO,
    }
}
