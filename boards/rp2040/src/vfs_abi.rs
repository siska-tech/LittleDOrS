use core::cell::RefCell;
use embassy_sync::blocking_mutex::ThreadModeMutex;
use littledors_runtime::{Loaded, SERVICE_SLOTS};
use littledors_sdk::{BUSY, CONTINUE, INVALID, IO, NO_RESOURCE, NOT_FOUND, vfs as wire};
use littledors_storage::{DirEntry, Error, FileType, MAX_PATH_BYTES, Vfs, VfsError};

#[derive(Clone, Copy)]
struct Directory {
    bytes: [u8; MAX_PATH_BYTES],
    length: usize,
    generation: u64,
}

impl Directory {
    const ROOT: Self = Self {
        bytes: [0; MAX_PATH_BYTES],
        length: 0,
        generation: 0,
    };

    fn path(&self) -> &str {
        if self.length == 0 {
            "/"
        } else {
            core::str::from_utf8(&self.bytes[..self.length]).expect("canonical VFS path")
        }
    }

    fn refresh(&mut self, vfs: &Vfs<'_>) {
        if self.generation != vfs.mount_generation(self.path()) {
            *self = Self::ROOT;
        }
    }
}

static CWD: ThreadModeMutex<RefCell<[Directory; SERVICE_SLOTS + 2]>> =
    ThreadModeMutex::new(RefCell::new([Directory::ROOT; SERVICE_SLOTS + 2]));
#[cfg(feature = "stage1-sd")]
static MUTATION_PATHS: ThreadModeMutex<RefCell<[[u8; MAX_PATH_BYTES]; 2]>> =
    ThreadModeMutex::new(RefCell::new([[0; MAX_PATH_BYTES]; 2]));

#[derive(Clone, Copy)]
pub enum Slot {
    Service(usize),
    App,
    Shell,
}

impl Slot {
    fn index(self) -> usize {
        match self {
            Self::Service(slot) => slot,
            Self::App => SERVICE_SLOTS,
            Self::Shell => SERVICE_SLOTS + 1,
        }
    }
}

pub fn resolve<'o>(
    slot: Slot,
    path: &str,
    buffer: &'o mut [u8; MAX_PATH_BYTES],
) -> Result<&'o str, VfsError> {
    crate::storage::with(|vfs| {
        vfs.refresh_media();
        let mut owners = CWD.borrow().borrow_mut();
        let cwd = &mut owners[slot.index()];
        cwd.refresh(vfs);
        Ok(Vfs::resolve_from(cwd.path(), path, buffer)?)
    })
}

pub fn applies(operation: u32) -> bool {
    (wire::DISCOVER..=wire::immutable::UNMAP).contains(&operation)
}

pub fn retire(slot: Slot, image: Loaded) {
    let _ = try_retire(slot, image);
}

pub fn try_retire(slot: Slot, image: Loaded) -> Result<(), VfsError> {
    crate::storage::with(|vfs| {
        vfs.release_owner(image.base);
        CWD.borrow().borrow_mut()[slot.index()] = Directory::ROOT;
        Ok(())
    })
}

fn status(error: VfsError) -> i32 {
    match error {
        VfsError::InvalidHandle => INVALID,
        VfsError::TooManyOpenFiles => NO_RESOURCE,
        VfsError::Busy => BUSY,
        VfsError::Filesystem(Error::NotFound) => NOT_FOUND,
        _ => IO,
    }
}

pub unsafe fn dispatch(
    slot: Slot,
    image: Loaded,
    operation: u32,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
) -> i32 {
    let (input_len, output_len) = (input_len as usize, output_len as usize);
    if !image.allows_buffer(input.addr(), input_len, false)
        || !image.allows_buffer(output.addr(), output_len, true)
        || (input_len != 0
            && output_len != 0
            && input.addr() < output.addr() + output_len
            && output.addr() < input.addr() + input_len)
    {
        return INVALID;
    }
    let input = if input_len == 0 {
        &[]
    } else {
        unsafe { core::slice::from_raw_parts(input, input_len) }
    };
    let output = if output_len == 0 {
        &mut []
    } else {
        unsafe { core::slice::from_raw_parts_mut(output, output_len) }
    };
    if operation >= wire::immutable::FEATURES {
        #[cfg(feature = "immutable-assets")]
        if matches!(slot, Slot::App) {
            let result = match operation {
                wire::immutable::FEATURES if input.is_empty() => {
                    write(output, &wire::immutable::FEATURES_REPLY)
                }
                wire::immutable::MAP => {
                    let mut path = [0; MAX_PATH_BYTES];
                    core::str::from_utf8(input).map_err(|_| INVALID).and_then(|name| {
                        resolve(slot, name, &mut path).map_err(status)
                    }).and_then(|name| crate::immutable_assets::map(name, output))
                }
                wire::immutable::UNMAP => crate::immutable_assets::unmap(input, output),
                _ => Err(INVALID),
            };
            return result.unwrap_or_else(|result| result);
        }
        return littledors_sdk::UNSUPPORTED;
    }
    crate::storage::with(|vfs| {
        vfs.refresh_media();
        let mut owners = CWD.borrow().borrow_mut();
        let cwd = &mut owners[slot.index()];
        cwd.refresh(vfs);
        Ok(operation_result(vfs, image.base, cwd, operation, input, output).unwrap_or_else(|e| e))
    })
    .unwrap_or_else(status)
}

fn write(output: &mut [u8], bytes: &[u8]) -> Result<i32, i32> {
    output
        .get_mut(..bytes.len())
        .ok_or(NO_RESOURCE)?
        .copy_from_slice(bytes);
    Ok(bytes.len() as i32)
}

fn metadata(entry: &DirEntry, writable: bool) -> [u8; wire::STAT_BYTES] {
    let mut bytes = [0; wire::STAT_BYTES];
    bytes[0] = if entry.ty == FileType::Dir {
        wire::DIRECTORY
    } else {
        wire::FILE
    };
    bytes[1] = if writable { 0 } else { wire::READ_ONLY };
    bytes[2..].copy_from_slice(&entry.size.to_le_bytes());
    bytes
}

fn operation_result(
    vfs: &mut Vfs<'_>,
    owner: u32,
    cwd: &mut Directory,
    operation: u32,
    input: &[u8],
    output: &mut [u8],
) -> Result<i32, i32> {
    match operation {
        wire::DISCOVER if input.is_empty() => return write(output, &wire::VERSION),
        operation if operation >= wire::v11::FEATURES => {
            return operation_v11(vfs, owner, cwd, operation, input, output);
        }
        wire::GETCWD if input.is_empty() => return write(output, cwd.path().as_bytes()),
        wire::CLOSE | wire::READ | wire::SEEK => {
            let size = if operation == wire::SEEK { 12 } else { 8 };
            if input.len() != size || (operation != wire::READ && !output.is_empty()) {
                return Err(INVALID);
            }
            let token = u64::from_le_bytes(input[..8].try_into().unwrap());
            let id = vfs.owned_file(owner, token).map_err(status)?;
            return match operation {
                wire::CLOSE => vfs.close(id).map(|()| 0).map_err(status),
                wire::READ => vfs.read(id, output).map(|n| n as i32).map_err(status),
                _ => {
                    let offset = u32::from_le_bytes(input[8..].try_into().unwrap());
                    vfs.seek(id, offset as usize).map(|()| 0).map_err(status)
                }
            };
        }
        _ => {}
    }

    let (index, path) = if operation == wire::READDIR {
        let (index, path) = input.split_first_chunk::<4>().ok_or(INVALID)?;
        (u32::from_le_bytes(*index), path)
    } else {
        (0, input)
    };
    let mut canonical = [0; MAX_PATH_BYTES];
    let path = core::str::from_utf8(path).map_err(|_| INVALID)?;
    let path = Vfs::resolve_from(cwd.path(), path, &mut canonical).map_err(|_| INVALID)?;
    match operation {
        wire::OPEN if output.len() >= 8 => {
            let id = vfs.open_owned(owner, path).map_err(status)?;
            write(output, &Vfs::token(id).to_le_bytes())
        }
        wire::OPEN => Err(NO_RESOURCE),
        wire::STAT => {
            let entry = vfs.stat(path).map_err(status)?;
            write(output, &metadata(&entry, vfs.path_writable(path)))
        }
        wire::READDIR => {
            let mut ordinal = 0;
            let mut result = Ok(0);
            let writable = vfs.path_writable(path);
            vfs.read_dir(path, |entry| {
                if ordinal == index {
                    let length = wire::STAT_BYTES + entry.name.len();
                    result = output.get_mut(..length).ok_or(NO_RESOURCE).map(|target| {
                        target[..wire::STAT_BYTES].copy_from_slice(&metadata(&entry, writable));
                        target[wire::STAT_BYTES..].copy_from_slice(entry.name.as_bytes());
                        length as i32
                    });
                }
                ordinal += 1;
            })
            .map_err(status)?;
            result
        }
        wire::CHDIR if output.is_empty() => {
            if vfs.stat(path).map_err(status)?.ty != FileType::Dir {
                return Err(INVALID);
            }
            cwd.length = path.len();
            cwd.generation = vfs.mount_generation(path);
            cwd.bytes[..cwd.length].copy_from_slice(path.as_bytes());
            Ok(0)
        }
        _ => Err(INVALID),
    }
}

fn status_v11(error: VfsError) -> i32 {
    use littledors_storage::VfsError as V;
    use wire::v11 as w;
    match error {
        V::ReadOnly => w::READ_ONLY,
        V::RecoveryPending => w::RECOVERY_PENDING,
        V::Stale => w::STALE,
        V::Filesystem(Error::AlreadyExists) => w::EXISTS,
        V::Filesystem(Error::NotEmpty) => w::NOT_EMPTY,
        V::Filesystem(Error::NoSpace) => w::NO_SPACE,
        V::Filesystem(Error::FileTooLarge) => w::TOO_LARGE,
        V::Filesystem(Error::Corrupt) => w::CORRUPT,
        V::Filesystem(Error::InvalidPath | Error::NameTooLong | Error::IsDir | Error::NotDir) => {
            INVALID
        }
        other => status(other),
    }
}

fn text(buffer: &[u8; MAX_PATH_BYTES], len: usize) -> &str {
    core::str::from_utf8(&buffer[..len]).expect("canonical VFS path")
}

fn token(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

/// VFS 1.1 (ADR 0009). FEATURES answers synchronously. An accepted
/// mutation answers `CONTINUE` with an 8-byte completion (ticket and
/// service generation); its result arrives exactly once through POLL.
#[cfg_attr(feature = "stage1-sd", inline(never))]
fn operation_v11(
    vfs: &mut Vfs<'_>,
    owner: u32,
    cwd: &Directory,
    operation: u32,
    input: &[u8],
    output: &mut [u8],
) -> Result<i32, i32> {
    use littledors_storage::{Mode, Mutation};
    use wire::v11 as w;
    let state = vfs.service_state();
    if operation == w::FEATURES {
        if !input.is_empty() {
            return Err(INVALID);
        }
        let mut flags = 0;
        if let Some((_, mode)) = state {
            flags = w::WRITABLE_VOLUME | w::ASYNC_COMPLETION | w::EMPTY_CREATE | w::SHARED_OPEN;
            if mode == Mode::Write {
                flags |= w::WRITE_GRANTED;
            }
        }
        #[cfg(feature = "independent-littlefs")]
        if vfs.uses_independent_root() {
            flags = w::ASYNC_COMPLETION;
        }
        #[cfg(feature = "stage1-sd")]
        if vfs.sd_writable() {
            flags |= w::WRITABLE_VOLUME | w::ASYNC_COMPLETION | w::EMPTY_CREATE | w::WRITE_GRANTED;
        }
        let mut bytes = [0; w::FEATURES_BYTES];
        bytes[..2].copy_from_slice(&w::VERSION);
        bytes[2..6].copy_from_slice(&flags.to_le_bytes());
        bytes[6..8].copy_from_slice(&(MAX_PATH_BYTES as u16).to_le_bytes());
        bytes[8..10].copy_from_slice(&255u16.to_le_bytes());
        bytes[10..12].copy_from_slice(&(w::MAX_IO as u16).to_le_bytes());
        return write(output, &bytes);
    }
    if operation == w::POLL {
        if input.len() != w::COMPLETION_BYTES {
            return Err(INVALID);
        }
        let ticket = u32::from_le_bytes(input[..4].try_into().unwrap());
        let generation = u32::from_le_bytes(input[4..].try_into().unwrap());
        #[cfg(feature = "stage1-sd")]
        let sd = vfs.sd_ticket(owner, ticket);
        #[cfg(not(feature = "stage1-sd"))]
        let sd = false;
        if (sd && generation != 0) || (!sd && state.is_none_or(|(current, _)| current != generation)) {
            return Err(w::STALE);
        }
        return match vfs.poll(owner, ticket, output).map_err(status_v11)? {
            None => Ok(CONTINUE),
            Some(value) => Ok(value as i32),
        };
    }
    if output.len() < w::COMPLETION_BYTES {
        return Err(NO_RESOURCE);
    }
    #[cfg(feature = "stage1-sd")]
    let mut paths = MUTATION_PATHS.borrow().try_borrow_mut().map_err(|_| BUSY)?;
    #[cfg(feature = "stage1-sd")]
    let [canonical, second] = &mut *paths;
    #[cfg(not(feature = "stage1-sd"))]
    let (canonical, second) = (&mut [0; MAX_PATH_BYTES], &mut [0; MAX_PATH_BYTES]);
    let resolved = |bytes: &[u8], buffer: &mut [u8; MAX_PATH_BYTES]| -> Result<usize, i32> {
        let text = core::str::from_utf8(bytes).map_err(|_| INVALID)?;
        let path = Vfs::resolve_from(cwd.path(), text, buffer).map_err(|_| INVALID)?;
        #[cfg(feature = "stage1-upload")]
        if path.starts_with("/sd/") && !littledors_storage::is_user_data(path) {
            // The upload and package workers use their own narrowly scoped
            // mutation calls. Existing SDK callers own only user data on SD.
            return Err(w::READ_ONLY);
        }
        Ok(path.len())
    };
    let completion = match operation {
        w::OPEN_EX => {
            let (flags, rest) = input.split_first_chunk::<4>().ok_or(INVALID)?;
            let flags = u32::from_le_bytes(*flags);
            let len = resolved(rest, canonical)?;
            vfs.submit(
                owner,
                Mutation::OpenEx {
                    flags,
                    path: text(canonical, len),
                },
            )
        }
        w::WRITE if input.len() > 8 => vfs.submit(
            owner,
            Mutation::Write {
                token: token(input),
                data: &input[8..],
            },
        ),
        w::TRUNCATE if input.len() == 12 => vfs.submit(
            owner,
            Mutation::Truncate {
                token: token(input),
                size: u32::from_le_bytes(input[8..].try_into().unwrap()),
            },
        ),
        w::SYNC if input.len() == 8 => vfs.submit(
            owner,
            Mutation::Sync {
                token: token(input),
            },
        ),
        w::MKDIR | w::REMOVE => {
            let len = resolved(input, canonical)?;
            let path = text(canonical, len);
            vfs.submit(
                owner,
                if operation == w::MKDIR {
                    Mutation::Mkdir { path }
                } else {
                    Mutation::Remove { path }
                },
            )
        }
        w::RENAME => {
            let (old_len, rest) = input.split_first_chunk::<2>().ok_or(INVALID)?;
            let old_len = u16::from_le_bytes(*old_len) as usize;
            if old_len > rest.len() {
                return Err(INVALID);
            }
            let (old, new) = rest.split_at(old_len);
            let old_len = resolved(old, canonical)?;
            let new_len = resolved(new, second)?;
            vfs.submit(
                owner,
                Mutation::Rename {
                    old: text(canonical, old_len),
                    new: text(second, new_len),
                },
            )
        }
        _ => return Err(INVALID),
    }
    .map_err(status_v11)?;
    let generation = state.map_or(0, |(generation, _)| generation);
    #[cfg(feature = "stage1-sd")]
    let generation = if vfs.sd_ticket(owner, completion) {
        crate::SD_REQUEST.signal(());
        0
    } else {
        generation
    };
    output[..4].copy_from_slice(&completion.to_le_bytes());
    output[4..8].copy_from_slice(&generation.to_le_bytes());
    Ok(CONTINUE)
}
