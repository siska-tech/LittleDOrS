use crate::littlefs::{Finished, Handle, Mode, Op};
#[cfg(feature = "image-root")]
use crate::{BlockDevice, Filesystem, GEOMETRY, legacy_options, mount_legacy_image};
use crate::{DirEntry, Error, FileType};
use alloc::string::String;

#[path = "tiny_path.rs"]
mod tiny_path;

#[cfg(feature = "sd-fat-write")]
mod sd_mutation;
#[cfg(feature = "sd-fat-write")]
pub use sd_mutation::SdMutation;
#[cfg(feature = "sd-streaming")]
pub mod sd_read;

pub const MAX_PATH_BYTES: usize = 512;
pub const MAX_OPEN_FILES: usize = 4;

#[derive(Debug, Eq, PartialEq)]
pub enum VfsError {
    Filesystem(Error),
    NotMounted,
    AlreadyMounted,
    Busy,
    InvalidHandle,
    TooManyOpenFiles,
    /// VFS 1.1 (LFS-6): a mutation on a volume without write permission.
    ReadOnly,
    /// VFS 1.1: the volume needs a write grant to recover first.
    RecoveryPending,
    /// VFS 1.1: a completion or handle from an older generation, already
    /// consumed, or owned by another arena.
    Stale,
}

/// Retry transient contention in synchronous loaders without waiting on a task.
fn retry_busy<T>(mut operation: impl FnMut() -> Result<T, VfsError>) -> Result<T, VfsError> {
    for _ in 0..7 {
        match operation() {
            Err(VfsError::Busy) => {}
            result => return result,
        }
    }
    operation()
}

#[cfg(test)]
#[test]
fn loader_retries_only_busy_and_stops_at_eight_attempts() {
    let mut attempts = 0;
    let result = retry_busy(|| {
        attempts += 1;
        Err::<(), _>(VfsError::Busy)
    });
    assert_eq!(result, Err(VfsError::Busy));
    assert_eq!(attempts, 8);

    let mut attempts = 0;
    let result = retry_busy(|| {
        attempts += 1;
        if attempts == 1 {
            Err(VfsError::Busy)
        } else {
            Err::<(), _>(VfsError::Stale)
        }
    });
    assert_eq!(result, Err(VfsError::Stale));
    assert_eq!(attempts, 2);
}

/// LFS-6: a root volume served by a single-owner filesystem service
/// (`littlefs::Service`). Read requests answer synchronously or `Busy`;
/// mutations are submitted and polled (VFS 1.1, ADR 0009).
pub trait RootService {
    fn stat(&self, path: &str) -> Result<DirEntry, VfsError>;
    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError>;
    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError>;
    fn read_handle(
        &self,
        handle: Handle,
        position: u32,
        output: &mut [u8],
    ) -> Result<usize, VfsError>;
    fn close(&self, handle: Handle);
    fn submit(&self, arena: u32, op: Op, path: &[u8], data: &[u8]) -> Result<u32, VfsError>;
    fn submit_rename_no_replace(&self, _arena: u32, _old: &[u8], _new: &[u8]) -> Result<u32, VfsError> {
        Err(Error::Unsupported.into())
    }
    fn poll(&self, arena: u32, completion: u32) -> Result<Option<Finished>, VfsError>;
    fn arena_exit(&self, arena: u32);
    /// Remount events: a handle from an older generation is stale.
    fn generation(&self) -> u32;
    fn mode(&self) -> Mode;
}

impl<M: embassy_sync::blocking_mutex::raw::RawMutex, D: crate::littlefs::Driver> RootService
    for crate::littlefs::Service<'_, M, D>
{
    fn stat(&self, path: &str) -> Result<DirEntry, VfsError> {
        Self::stat(self, path)
    }
    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError> {
        Self::read_dir(self, path, visit)
    }
    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError> {
        Self::read_at(self, path, offset, output)
    }
    fn read_handle(
        &self,
        handle: Handle,
        position: u32,
        output: &mut [u8],
    ) -> Result<usize, VfsError> {
        Self::read_handle(self, handle, position, output)
    }
    fn close(&self, handle: Handle) {
        Self::close(self, handle)
    }
    fn submit(&self, arena: u32, op: Op, path: &[u8], data: &[u8]) -> Result<u32, VfsError> {
        Self::submit(self, arena, op, path, data)
    }
    fn submit_rename_no_replace(&self, arena: u32, old: &[u8], new: &[u8]) -> Result<u32, VfsError> {
        Self::submit_rename_no_replace(self, arena, old, new)
    }
    fn poll(&self, arena: u32, completion: u32) -> Result<Option<Finished>, VfsError> {
        Self::poll(self, arena, completion)
    }
    fn arena_exit(&self, arena: u32) {
        Self::arena_exit(self, arena)
    }
    fn generation(&self) -> u32 {
        Self::generation(self)
    }
    fn mode(&self) -> Mode {
        Self::mode(self)
    }
}

/// The volume a canonical path routes to.
#[derive(Clone, Copy)]
enum Volume<'v> {
    Ro(&'v dyn ReadOnlyVolume),
    Service(&'v dyn RootService),
}

impl Volume<'_> {
    fn stat(self, path: &str) -> Result<DirEntry, VfsError> {
        match self {
            Self::Ro(volume) => {
                #[cfg(feature = "sd-streaming")]
                volume.read_ready()?;
                Ok(volume.stat(path)?)
            }
            Self::Service(service) => service.stat(path),
        }
    }
    fn read_dir(self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError> {
        match self {
            Self::Ro(volume) => {
                #[cfg(feature = "sd-streaming")]
                volume.read_ready()?;
                Ok(volume.read_dir(path, visit)?)
            }
            Self::Service(service) => service.read_dir(path, visit),
        }
    }
    fn read_at(self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError> {
        match self {
            Self::Ro(volume) => {
                #[cfg(feature = "sd-streaming")]
                volume.read_ready()?;
                Ok(volume.read_at(path, offset, output)?)
            }
            Self::Service(service) => service.read_at(path, offset, output),
        }
    }
    fn read_at_cursor(
        self,
        path: &str,
        offset: usize,
        output: &mut [u8],
        cursor: &mut ReadCursor,
    ) -> Result<usize, VfsError> {
        match self {
            Self::Ro(volume) => {
                #[cfg(feature = "sd-streaming")]
                volume.read_ready()?;
                Ok(volume.read_at_cursor(path, offset, output, cursor)?)
            }
            Self::Service(service) => service.read_at(path, offset, output),
        }
    }
    fn media_valid(self) -> bool {
        match self {
            Self::Ro(volume) => volume.media_valid(),
            Self::Service(_) => true,
        }
    }
}

/// The LittleFS root: a legacy read-only image (host tools, simulator) or
/// the LITTLEFS.XSV service (firmware). Never both (owner decision D8).
// The image variant exists only on host and `legacy-ro-mount` builds, where
// one root per VFS makes its size irrelevant.
#[allow(clippy::large_enum_variant)]
enum Root<'a> {
    #[cfg(feature = "image-root")]
    Image(Filesystem<'a>),
    Service(&'a dyn RootService),
    #[cfg(feature = "independent-littlefs")]
    Independent(&'a dyn RootService),
}

/// VFS 1.1 operations (LFS-6). Paths are canonical absolute paths.
#[derive(Clone, Copy, Debug)]
pub enum Mutation<'p> {
    OpenEx { flags: u32, path: &'p str },
    Write { token: u64, data: &'p [u8] },
    Truncate { token: u64, size: u32 },
    Sync { token: u64 },
    Mkdir { path: &'p str },
    Remove { path: &'p str },
    Rename { old: &'p str, new: &'p str },
    /// Publish a new name. Requires support from the same mounted writer.
    RenameNoReplace { old: &'p str, new: &'p str },
}

/// OPEN_EX flags (SDK `vfs::v11`).
pub const OPEN_READ: u32 = 1;
pub const OPEN_WRITE: u32 = 2;
pub const OPEN_CREATE: u32 = 4;
pub const OPEN_EXCLUSIVE: u32 = 8;
pub const OPEN_TRUNCATE: u32 = 16;

#[derive(Clone, Copy)]
enum PendingKind {
    #[cfg(feature = "sd-fat-write")]
    Sd,
    #[cfg(feature = "independent-littlefs")]
    ReadOnlyOpen(FileId),
    /// The token slot is reserved (`opening`) until completion.
    Open {
        slot: usize,
        writable: bool,
    },
    Write {
        slot: usize,
        position: u32,
    },
    Truncate {
        slot: usize,
        size: u32,
    },
    Plain,
}

#[derive(Clone, Copy)]
struct Pending {
    owner: u32,
    completion: u32,
    kind: PendingKind,
}

impl From<Error> for VfsError {
    fn from(error: Error) -> Self {
        Self::Filesystem(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileId {
    slot: usize,
    sequence: u64,
}

pub(crate) struct Path {
    bytes: [u8; MAX_PATH_BYTES],
    len: usize,
}

impl Path {
    const fn root() -> Self {
        let mut bytes = [0; MAX_PATH_BYTES];
        bytes[0] = b'/';
        Self { bytes, len: 1 }
    }

    pub(crate) fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).expect("UTF-8 path invariant")
    }

    pub(crate) fn resolve(cwd: &str, input: &str) -> Result<Self, Error> {
        let mut path = Path::root();
        if !input.starts_with(['/', '\\']) {
            path.append(cwd)?;
        }
        path.append(input)?;
        Ok(path)
    }

    fn append(&mut self, input: &str) -> Result<(), Error> {
        if input.bytes().any(|byte| byte == 0) {
            return Err(Error::InvalidPath);
        }
        let mut remaining = input.as_bytes();
        while let Some(part) = tiny_path::take(&mut remaining, *b"/\\") {
            match part {
                b"." => {}
                b".." => {
                    self.len = self.bytes[..self.len]
                        .iter()
                        .rposition(|byte| *byte == b'/')
                        .unwrap_or(0)
                        .max(1);
                }
                name => {
                    let start = self.len + usize::from(self.len > 1);
                    let end = start + name.len().min(MAX_PATH_BYTES + 1);
                    if name.len() > 255 || end > MAX_PATH_BYTES {
                        return Err(Error::NameTooLong);
                    }
                    if self.len > 1 {
                        self.bytes[self.len] = b'/';
                    }
                    self.bytes[start..end].copy_from_slice(name);
                    self.len = end;
                }
            }
        }
        Ok(())
    }
}

struct OpenFile {
    path: Path,
    owner: u32,
    sequence: u64,
    size: usize,
    offset: usize,
    /// VFS 1.1 tokens: the service handle and the generation it belongs to.
    /// Several tokens may share one handle (D7); each keeps its own offset.
    handle: Option<(Handle, u32)>,
    writable: bool,
    /// Reserved by a submitted OPEN_EX; not a usable token yet.
    opening: bool,
    /// Chain position of a read-only volume file (REQ-08). It lives and dies
    /// with this token: a detached mount drops the token, so a reinserted
    /// card never sees an old cluster.
    cursor: ReadCursor,
}

/// Per-token read state a volume may keep between positional reads of one
/// open file (the FAT cluster for a logical cluster index). An unprimed
/// cursor (the default) makes the volume resolve and check the file again.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ReadCursor {
    pub(crate) first: u32,
    pub(crate) size: u32,
    pub(crate) index: u32,
    pub(crate) cluster: u32,
}

impl ReadCursor {
    /// Forget the position; the next read resolves the file again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

pub trait ReadOnlyVolume {
    /// Whether this mount still refers to the original media.
    fn media_valid(&self) -> bool {
        true
    }

    /// Reports transient contention separately from media validity and I/O.
    #[cfg(feature = "sd-streaming")]
    fn read_ready(&self) -> Result<(), VfsError> {
        Ok(())
    }

    fn stat(&self, path: &str) -> Result<DirEntry, Error>;
    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error>;
    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, Error>;
    /// [`read_at`](Self::read_at) for an open token that keeps `cursor`
    /// between calls. Volumes without chain state ignore it.
    fn read_at_cursor(
        &self,
        path: &str,
        offset: usize,
        output: &mut [u8],
        _cursor: &mut ReadCursor,
    ) -> Result<usize, Error> {
        self.read_at(path, offset, output)
    }
    #[cfg(feature = "sd-streaming")]
    fn open_sd_stream(&self, _path: &str) -> Result<crate::sd::streaming::File, Error> {
        Err(Error::Unsupported)
    }
    #[cfg(feature = "sd-fat-write")]
    fn sd_writable(&self) -> bool {
        false
    }
    #[cfg(feature = "sd-fat-write")]
    fn sd_mutate(&self, _: &str, _: SdMutation<'_>) -> Result<usize, VfsError> {
        Err(VfsError::ReadOnly)
    }
}

#[cfg(feature = "image-root")]
impl ReadOnlyVolume for Filesystem<'_> {
    fn stat(&self, path: &str) -> Result<DirEntry, Error> {
        Filesystem::stat(self, path)
    }

    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error> {
        self.read_dir_with(path, |entry| {
            visit(entry);
            Ok(())
        })
    }

    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, Error> {
        self.read_file_at(path, offset, output)
    }
}

/// A read-only RAMFS backed by a flat table of validated file names and bytes.
pub struct RamVolume<'a> {
    files: &'a [(&'a str, &'a [u8])],
}

fn directory(name: &str) -> DirEntry {
    DirEntry {
        name: String::from(name),
        ty: FileType::Dir,
        size: 0,
    }
}

impl<'a> RamVolume<'a> {
    pub fn new(files: &'a [(&'a str, &'a [u8])]) -> Result<Self, Error> {
        for (index, &(name, bytes)) in files.iter().enumerate() {
            if name.is_empty()
                || matches!(name, "." | "..")
                || name.contains(['/', '\\', '\0'])
                || name.len() > 255
                || u32::try_from(bytes.len()).is_err()
                || files[..index].iter().any(|&(prior, _)| prior == name)
            {
                return Err(Error::InvalidPath);
            }
        }
        Ok(Self { files })
    }

    fn file(&self, path: &str) -> Result<(&str, &[u8]), Error> {
        if path == "/" {
            return Err(Error::IsDir);
        }
        let (name, child) = path
            .trim_start_matches('/')
            .split_once('/')
            .unwrap_or((path.trim_start_matches('/'), ""));
        let file = self
            .files
            .iter()
            .copied()
            .find(|&(key, _)| key == name)
            .ok_or(Error::NotFound)?;
        if !child.is_empty() {
            return Err(Error::NotDir);
        }
        Ok(file)
    }
}

impl ReadOnlyVolume for RamVolume<'_> {
    fn stat(&self, path: &str) -> Result<DirEntry, Error> {
        if path == "/" {
            return Ok(directory(""));
        }
        let (name, bytes) = self.file(path)?;
        Ok(DirEntry {
            name: String::from(name),
            ty: FileType::File,
            size: bytes.len() as u32,
        })
    }

    fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), Error> {
        if path != "/" {
            self.file(path)?;
            return Err(Error::NotDir);
        }
        for &(name, bytes) in self.files {
            visit(DirEntry {
                name: String::from(name),
                ty: FileType::File,
                size: bytes.len() as u32,
            });
        }
        Ok(())
    }

    fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, Error> {
        let (_, bytes) = self.file(path)?;
        let rest = bytes.get(offset..).unwrap_or_default();
        let count = rest.len().min(output.len());
        output[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }
}

#[derive(Clone, Copy)]
pub enum MountPoint {
    Sd,
    Ram,
}

impl MountPoint {
    const ALL: [Self; 2] = [Self::Sd, Self::Ram];

    fn path(self) -> &'static str {
        match self {
            Self::Sd => "/sd",
            Self::Ram => "/ram",
        }
    }

    fn subpath(self, path: &str) -> Option<&str> {
        match path.strip_prefix(self.path())? {
            "" => Some("/"),
            rest if rest.starts_with('/') => Some(rest),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Mount<'a> {
    volume: &'a dyn ReadOnlyVolume,
    owner: u32,
    generation: u64,
}

/// System VFS with one LittleFS root and bounded auxiliary mount points.
/// A service root and opt-in SD volume accept VFS 1.1 mutations.
pub struct Vfs<'a> {
    fs: Option<Root<'a>>,
    auxiliary: [Option<Mount<'a>>; 2],
    cwd: Path,
    files: [Option<OpenFile>; MAX_OPEN_FILES],
    sequence: u64,
    pending: Option<Pending>,
    #[cfg(feature = "sd-fat-write")]
    sd_pending: Option<sd_mutation::Request>,
    #[cfg(feature = "sd-fat-write")]
    sd_result: Option<(u64, Result<sd_mutation::Completed, VfsError>)>,
}

/// `path`, canonical, is the folder on the card that applications write to, or
/// is inside it. FAT ignores the case of names: `/sd/DATA` is the same folder,
/// and a listing shows it the way the card spells it.
pub fn is_user_data(path: &str) -> bool {
    path.strip_prefix("/sd/").is_some_and(|rest| {
        rest.split('/').next().is_some_and(|first| first.eq_ignore_ascii_case("data"))
    })
}

#[cfg(test)]
mod user_data_tests {
    #[test]
    fn the_folder_is_the_same_in_every_case() {
        for path in ["/sd/data", "/sd/DATA", "/sd/Data/a.txt", "/sd/DATA/TMP/A.TXT", "/sd/data/"] {
            assert!(super::is_user_data(path), "{path}");
        }
        for path in ["/sd", "/sd/", "/data/a", "/sd/databases/a", "/sd/apps/data/a", "/SD/data/a", "/sd/stage", "/sd/dat"] {
            assert!(!super::is_user_data(path), "{path}");
        }
    }
}

impl Default for Vfs<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl<'a> Vfs<'a> {
    pub const fn new() -> Self {
        Self {
            fs: None,
            auxiliary: [None; 2],
            cwd: Path::root(),
            files: [const { None }; MAX_OPEN_FILES],
            sequence: 0,
            pending: None,
            #[cfg(feature = "sd-fat-write")]
            sd_pending: None,
            #[cfg(feature = "sd-fat-write")]
            sd_result: None,
        }
    }

    #[cfg(feature = "image-root")]
    pub fn mount_image(&mut self, image: &'a [u8]) -> Result<(), VfsError> {
        self.ensure_unmounted()?;
        self.fs = Some(Root::Image(mount_legacy_image(image)?));
        Ok(())
    }

    #[cfg(feature = "image-root")]
    pub fn mount_device(&mut self, device: &'a impl BlockDevice) -> Result<(), VfsError> {
        self.ensure_unmounted()?;
        self.remount_device(device)
    }

    /// Refresh a changed root image, preserving auxiliary mounts and their
    /// handles. Validate the replacement before changing VFS state.
    #[cfg(feature = "image-root")]
    pub fn remount_device(&mut self, device: &'a impl BlockDevice) -> Result<(), VfsError> {
        if self
            .files
            .iter()
            .flatten()
            .any(|file| !self.is_auxiliary_path(file.path.as_str()))
        {
            return Err(VfsError::Busy);
        }
        if device.config() != GEOMETRY {
            return Err(Error::InvalidConfig.into());
        }
        let fs = Filesystem::mount_device_with_options(device, legacy_options())?;
        if fs.info().block_count as usize != GEOMETRY.block_count {
            return Err(Error::InvalidConfig.into());
        }
        for at in MountPoint::ALL {
            if self.auxiliary[at as usize].is_some() {
                ensure_mount_point_absent(Volume::Ro(&fs), at)?;
            }
        }
        self.fs = Some(Root::Image(fs));
        if !self.is_auxiliary_path(self.cwd())
            && !self.stat(".").is_ok_and(|entry| entry.ty == FileType::Dir)
        {
            self.cwd = Path::root();
        }
        Ok(())
    }

    fn ensure_unmounted(&self) -> Result<(), VfsError> {
        if self.fs.is_some() {
            return Err(VfsError::AlreadyMounted);
        }
        Ok(())
    }

    pub fn unmount(&mut self) -> Result<(), VfsError> {
        self.filesystem()?;
        if self.files.iter().any(Option::is_some) || self.auxiliary.iter().any(Option::is_some) {
            return Err(VfsError::Busy);
        }
        self.fs = None;
        self.cwd = Path::root();
        Ok(())
    }

    pub fn mount_volume(
        &mut self,
        at: MountPoint,
        volume: &'a dyn ReadOnlyVolume,
    ) -> Result<(), VfsError> {
        self.mount_owned_volume(0, at, volume)
    }

    /// A driver's mounts are detached when its owner is retired.
    pub fn mount_owned_volume(
        &mut self,
        owner: u32,
        at: MountPoint,
        volume: &'a dyn ReadOnlyVolume,
    ) -> Result<(), VfsError> {
        self.refresh_media();
        if self.auxiliary[at as usize].is_some() {
            return Err(VfsError::AlreadyMounted);
        }
        ensure_mount_point_absent(self.filesystem()?, at)?;
        if !volume.media_valid() {
            return Err(Error::Io.into());
        }
        if volume.stat("/")?.ty != FileType::Dir {
            return Err(Error::NotDir.into());
        }
        let generation = self.next_sequence()?;
        self.auxiliary[at as usize] = Some(Mount {
            volume,
            owner,
            generation,
        });
        Ok(())
    }

    pub fn unmount_volume(&mut self, at: MountPoint) -> Result<(), VfsError> {
        if self.auxiliary[at as usize].is_none() {
            return Err(VfsError::NotMounted);
        }
        if at.subpath(self.cwd()).is_some()
            || self
                .files
                .iter()
                .flatten()
                .any(|file| at.subpath(file.path.as_str()).is_some())
        {
            return Err(VfsError::Busy);
        }
        self.auxiliary[at as usize] = None;
        Ok(())
    }

    /// Detach a removed device without reading it. Handles on other volumes
    /// retain their positions, and future mounts receive fresh file IDs.
    pub fn detach_volume(&mut self, at: MountPoint) -> Result<(), VfsError> {
        self.auxiliary[at as usize]
            .take()
            .ok_or(VfsError::NotMounted)?;
        if at.subpath(self.cwd()).is_some() {
            self.cwd = Path::root();
        }
        for slot in &mut self.files {
            if slot
                .as_ref()
                .is_some_and(|file| at.subpath(file.path.as_str()).is_some())
            {
                *slot = None;
            }
        }
        Ok(())
    }

    /// Retire all mounts whose backing media disappeared or changed.
    pub fn refresh_media(&mut self) {
        for at in MountPoint::ALL {
            if self.auxiliary[at as usize].is_some_and(|mount| !mount.volume.media_valid()) {
                let _ = self.detach_volume(at);
            }
        }
    }

    fn route<'p>(&self, path: &'p str) -> Result<(Volume<'_>, &'p str), VfsError> {
        route(self.filesystem().ok(), &self.auxiliary, path)
    }

    /// Check a canonical absolute path returned by resolve_path.
    pub fn is_auxiliary_path(&self, path: &str) -> bool {
        self.mount_generation(path) != 0
    }

    /// Identity of the auxiliary mount containing a canonical path. Zero
    /// denotes the LittleFS namespace.
    pub fn mount_generation(&self, path: &str) -> u64 {
        MountPoint::ALL
            .into_iter()
            .find_map(|at| {
                at.subpath(path)?;
                self.auxiliary[at as usize].map(|mount| mount.generation)
            })
            .unwrap_or(0)
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_str()
    }

    /// Canonicalize a shell path relative to the current directory.
    pub fn resolve_path<'o>(
        &self,
        input: &str,
        output: &'o mut [u8; MAX_PATH_BYTES],
    ) -> Result<&'o str, Error> {
        Self::resolve_from(self.cwd(), input, output)
    }

    fn normalized(&self, input: &str) -> Result<Path, Error> {
        Path::resolve(self.cwd(), input)
    }

    fn filesystem(&self) -> Result<Volume<'_>, VfsError> {
        match self.fs.as_ref().ok_or(VfsError::NotMounted)? {
            #[cfg(feature = "image-root")]
            Root::Image(fs) => Ok(Volume::Ro(fs)),
            Root::Service(service) => Ok(Volume::Service(*service)),
            #[cfg(feature = "independent-littlefs")]
            Root::Independent(service) => Ok(Volume::Service(*service)),
        }
    }

    fn service(&self) -> Option<&'a dyn RootService> {
        match self.fs {
            Some(Root::Service(service)) => Some(service),
            #[cfg(feature = "independent-littlefs")]
            Some(Root::Independent(service)) => Some(service),
            _ => None,
        }
    }

    /// Mounts the LITTLEFS.XSV service as the root (LFS-6). The service
    /// owns the medium: no image root may be mounted beside it (D8).
    pub fn mount_service(&mut self, service: &'a dyn RootService) -> Result<(), VfsError> {
        self.ensure_unmounted()?;
        self.fs = Some(Root::Service(service));
        Ok(())
    }

    /// The independent server is RO and uses VFS path-positioned reads even
    /// for OPEN_EX. No opaque RW-server handle leaves this build.
    #[cfg(feature = "independent-littlefs")]
    pub fn mount_independent(&mut self, service: &'a dyn RootService) -> Result<(), VfsError> {
        self.ensure_unmounted()?;
        if service.mode() != Mode::ReadOnly || service.generation() == 0 {
            return Err(VfsError::NotMounted);
        }
        self.fs = Some(Root::Independent(service));
        Ok(())
    }

    /// Unpublish before stopping the worker. A later publish keeps the token
    /// sequence, so even identical paths cannot resurrect old tokens.
    #[cfg(feature = "independent-littlefs")]
    pub fn close_independent(&mut self) -> Result<(), VfsError> {
        if !matches!(self.fs, Some(Root::Independent(_))) {
            return Err(VfsError::NotMounted);
        }
        self.fs = None;
        self.pending = None;
        self.files.fill_with(|| None);
        self.auxiliary.fill_with(|| None);
        self.cwd = Path::root();
        Ok(())
    }

    /// The service root's generation and mode, or `None` for an image root
    /// or no root (VFS 1.1 FEATURES and completion generations).
    pub fn service_state(&self) -> Option<(u32, Mode)> {
        self.service()
            .map(|service| (service.generation(), service.mode()))
    }

    #[cfg(feature = "independent-littlefs")]
    pub fn uses_independent_root(&self) -> bool {
        matches!(self.fs, Some(Root::Independent(_)))
    }

    /// True when `path` (canonical) lies on the service root and writes are
    /// granted: the STAT `READ_ONLY` bit is clear exactly then.
    pub fn path_writable(&self, path: &str) -> bool {
        #[cfg(feature = "sd-fat-write")]
        if MountPoint::Sd.subpath(path).is_some() {
            return self.sd_writable();
        }
        self.writable_root(path)
            .is_ok_and(|service| service.mode() == Mode::Write)
    }

    /// Count reachable blocks, including LittleFS metadata (image root only).
    pub fn used_blocks(&self) -> Result<usize, VfsError> {
        #[cfg(feature = "image-root")]
        if let Some(Root::Image(fs)) = &self.fs {
            return Ok(fs.used_blocks()?.iter().filter(|&&used| used).count());
        }
        Err(Error::Unsupported.into())
    }

    pub fn chdir(&mut self, input: &str) -> Result<(), VfsError> {
        self.filesystem()?;
        let path = self.normalized(input)?;
        self.refresh_media();
        let (volume, subpath) = self.route(path.as_str())?;
        if volume.stat(subpath)?.ty != FileType::Dir {
            return Err(Error::NotDir.into());
        }
        self.cwd = path;
        Ok(())
    }

    pub fn stat(&self, input: &str) -> Result<DirEntry, VfsError> {
        self.filesystem()?;
        let path = self.normalized(input)?;
        let path = path.as_str();
        let (volume, subpath) = self.route(path)?;
        let mut entry = volume.stat(subpath)?;
        if path != "/" && subpath == "/" {
            entry.name = String::from(&path[1..]);
        }
        Ok(entry)
    }

    pub fn read_dir(&self, input: &str, mut visitor: impl FnMut(DirEntry)) -> Result<(), VfsError> {
        self.filesystem()?;
        let path = self.normalized(input)?;
        let path = path.as_str();
        let (volume, subpath) = self.route(path)?;
        volume.read_dir(subpath, &mut visitor)?;
        if path == "/" {
            for at in MountPoint::ALL {
                if self.auxiliary[at as usize].is_some_and(|mount| mount.volume.media_valid()) {
                    visitor(directory(&at.path()[1..]));
                }
            }
        }
        Ok(())
    }

    /// Read a path at an explicit offset without consuming a handle slot.
    pub fn read_at(
        &mut self,
        input: &str,
        offset: usize,
        output: &mut [u8],
    ) -> Result<usize, VfsError> {
        self.refresh_media();
        let path = self.normalized(input)?;
        let (volume, path) = self.route(path.as_str())?;
        let count = volume.read_at(path, offset, output);
        if !volume.media_valid() {
            self.refresh_media();
            return Err(Error::Io.into());
        }
        count
    }

    pub fn open(&mut self, input: &str) -> Result<FileId, VfsError> {
        self.open_owned(0, input)
    }

    pub fn open_with_retry(&mut self, input: &str) -> Result<FileId, VfsError> {
        retry_busy(|| self.open(input))
    }

    pub fn open_owned(&mut self, owner: u32, input: &str) -> Result<FileId, VfsError> {
        self.filesystem()?;
        let path = self.normalized(input)?;
        self.refresh_media();
        #[cfg(feature = "sd-fat-write")]
        if MountPoint::Sd.subpath(path.as_str()).is_some() && self.sd_has_writer() {
            return Err(VfsError::Busy);
        }
        let (volume, subpath) = self.route(path.as_str())?;
        let entry = volume.stat(subpath)?;
        if entry.ty != FileType::File {
            return Err(Error::IsDir.into());
        }
        let slot = self
            .files
            .iter()
            .position(Option::is_none)
            .ok_or(VfsError::TooManyOpenFiles)?;
        let sequence = self.next_sequence()?;
        self.files[slot] = Some(OpenFile {
            path,
            owner,
            sequence,
            size: entry.size as usize,
            offset: 0,
            handle: None,
            writable: false,
            opening: false,
            cursor: ReadCursor::default(),
        });
        Ok(FileId { slot, sequence })
    }

    fn next_sequence(&mut self) -> Result<u64, VfsError> {
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or(VfsError::TooManyOpenFiles)?;
        self.sequence = sequence;
        Ok(sequence)
    }

    pub fn token(id: FileId) -> u64 {
        id.sequence
    }

    pub fn owned_file(&mut self, owner: u32, token: u64) -> Result<FileId, VfsError> {
        self.refresh_media();
        let slot = self
            .files
            .iter()
            .position(|entry| {
                entry.as_ref().is_some_and(|file| {
                    file.owner == owner && file.sequence == token && !file.opening
                })
            })
            .ok_or(VfsError::InvalidHandle)?;
        Ok(FileId {
            slot,
            sequence: token,
        })
    }

    pub fn release_owner(&mut self, owner: u32) {
        let service = self.service();
        if self.pending.is_some_and(|pending| pending.owner == owner) {
            // Its request still completes in the service; the result is
            // dropped there and a produced handle closed (orphan rule).
            self.pending = None;
            #[cfg(feature = "sd-fat-write")]
            {
                self.sd_pending = None;
                self.sd_result = None;
            }
        }
        if let Some(service) = service {
            service.arena_exit(owner);
        }
        for slot in 0..MAX_OPEN_FILES {
            if self.files[slot]
                .as_ref()
                .is_some_and(|file| file.owner == owner)
            {
                self.drop_slot(slot);
            }
        }
        for at in MountPoint::ALL {
            if self.auxiliary[at as usize].is_some_and(|mount| mount.owner == owner) {
                let _ = self.detach_volume(at);
            }
        }
    }

    pub fn resolve_from<'o>(
        cwd: &str,
        input: &str,
        output: &'o mut [u8; MAX_PATH_BYTES],
    ) -> Result<&'o str, Error> {
        let path = Path::resolve(cwd, input)?;
        output[..path.len].copy_from_slice(&path.bytes[..path.len]);
        Ok(core::str::from_utf8(&output[..path.len]).expect("UTF-8 path invariant"))
    }

    fn file(&mut self, id: FileId) -> Result<&mut OpenFile, VfsError> {
        self.refresh_media();
        self.files[id.slot]
            .as_mut()
            .filter(|file| file.sequence == id.sequence)
            .ok_or(VfsError::InvalidHandle)
    }

    /// Frees a token slot; a 1.1 token's service handle is closed after its
    /// last token (D7: tokens sharing a handle each close independently).
    fn drop_slot(&mut self, slot: usize) {
        let Some(file) = self.files[slot].take() else {
            return;
        };
        let (Some((handle, generation)), Some(service)) = (file.handle, self.service()) else {
            return;
        };
        let shared = self
            .files
            .iter()
            .flatten()
            .any(|other| other.handle.is_some_and(|(h, _)| h == handle));
        // A handle of an older generation died with its mount.
        if !shared && generation == service.generation() {
            service.close(handle);
        }
    }

    pub fn close(&mut self, id: FileId) -> Result<(), VfsError> {
        self.file(id)?;
        self.drop_slot(id.slot);
        Ok(())
    }

    pub fn file_mount_generation(&mut self, id: FileId) -> Result<u64, VfsError> {
        self.file(id)?;
        let path = &self.files[id.slot]
            .as_ref()
            .ok_or(VfsError::InvalidHandle)?
            .path;
        Ok(self.mount_generation(path.as_str()))
    }

    pub fn file_size(&mut self, id: FileId) -> Result<usize, VfsError> {
        Ok(self.file(id)?.size)
    }

    pub fn seek(&mut self, id: FileId, offset: usize) -> Result<(), VfsError> {
        let file = self.file(id)?;
        // A writable token may seek past the end (the next WRITE zero-fills,
        // as in C); a read token keeps the 1.0 bound.
        if offset > file.size && !file.writable {
            return Err(Error::OutOfBounds.into());
        }
        u32::try_from(offset).map_err(|_| Error::OutOfBounds)?;
        file.offset = offset;
        Ok(())
    }

    pub fn read(&mut self, id: FileId, output: &mut [u8]) -> Result<usize, VfsError> {
        self.refresh_media();
        self.filesystem()?;
        let (handle, offset) = self.files[id.slot]
            .as_ref()
            .filter(|file| file.sequence == id.sequence && !file.opening)
            .map(|file| (file.handle, file.offset))
            .ok_or(VfsError::InvalidHandle)?;
        let n = if let (Some((handle, generation)), Some(service)) = (handle, self.service()) {
            if generation != service.generation() {
                return Err(VfsError::Stale);
            }
            let position = u32::try_from(offset).map_err(|_| Error::OutOfBounds)?;
            service.read_handle(handle, position, output)?
        } else {
            let file = self.files[id.slot]
                .as_ref()
                .ok_or(VfsError::InvalidHandle)?;
            let mut cursor = file.cursor;
            let (volume, path) = route(
                Some(self.filesystem()?),
                &self.auxiliary,
                file.path.as_str(),
            )?;
            let result = volume.read_at_cursor(path, offset, output, &mut cursor);
            if !volume.media_valid() {
                self.refresh_media();
                return Err(Error::Io.into());
            }
            if let Some(file) = self.files[id.slot].as_mut() {
                file.cursor = cursor;
            }
            result?
        };
        if let Some(file) = self.files[id.slot].as_mut() {
            file.offset += n;
        }
        Ok(n)
    }

    /// Read through transient contention without rewinding a completed read.
    pub fn read_with_retry(&mut self, id: FileId, output: &mut [u8]) -> Result<usize, VfsError> {
        retry_busy(|| self.read(id, output))
    }

    /// Fill a loader buffer even when the medium returns short reads.
    pub fn read_exact(&mut self, id: FileId, mut output: &mut [u8]) -> Result<(), VfsError> {
        while !output.is_empty() {
            let count = self.read_with_retry(id, output)?;
            if count == 0 || count > output.len() {
                return Err(Error::Io.into());
            }
            output = &mut output[count..];
        }
        Ok(())
    }

    /// The service root of a canonical path, or `ReadOnly` for an image
    /// root or an auxiliary (FAT/RAM) volume.
    fn writable_root(&self, path: &str) -> Result<&'a dyn RootService, VfsError> {
        self.filesystem()?;
        if self.is_auxiliary_path(path)
            || MountPoint::ALL.iter().any(|at| at.subpath(path).is_some())
        {
            return Err(VfsError::ReadOnly);
        }
        self.service().ok_or(VfsError::ReadOnly)
    }

    /// [`writable_root`](Self::writable_root) with write permission granted.
    fn granted_root(&self, path: &str) -> Result<&'a dyn RootService, VfsError> {
        let service = self.writable_root(path)?;
        if service.mode() != Mode::Write {
            return Err(VfsError::ReadOnly);
        }
        Ok(service)
    }

    fn handle_of(&self, owner: u32, token: u64) -> Result<(usize, Handle, u32), VfsError> {
        let id = self
            .files
            .iter()
            .position(|entry| {
                entry.as_ref().is_some_and(|file| {
                    file.owner == owner && file.sequence == token && !file.opening
                })
            })
            .ok_or(VfsError::InvalidHandle)?;
        let file = self.files[id].as_ref().ok_or(VfsError::InvalidHandle)?;
        let (handle, generation) = file.handle.ok_or(VfsError::ReadOnly)?;
        if !file.writable {
            return Err(VfsError::ReadOnly);
        }
        let service = self.service().ok_or(VfsError::Stale)?;
        if generation != service.generation() {
            return Err(VfsError::Stale);
        }
        if service.mode() != Mode::Write {
            return Err(VfsError::ReadOnly);
        }
        let position = u32::try_from(file.offset).map_err(|_| Error::OutOfBounds)?;
        Ok((id, handle, position))
    }

    /// VFS 1.1: places a mutation for `owner` (canonical paths). One request
    /// is in flight per volume; a second is `Busy`. Returns the completion.
    pub fn submit(&mut self, owner: u32, mutation: Mutation<'_>) -> Result<u32, VfsError> {
        if self.pending.is_some() {
            return Err(VfsError::Busy);
        }
        #[cfg(feature = "sd-fat-write")]
        if let Some(completion) = self.submit_sd(owner, mutation)? {
            return Ok(completion);
        }
        #[cfg(feature = "independent-littlefs")]
        if let Mutation::OpenEx { flags, path } = mutation
            && matches!(self.fs, Some(Root::Independent(_)))
        {
            let path = self.normalized(path)?;
            self.writable_root(path.as_str())?;
            if flags & (OPEN_WRITE | OPEN_CREATE | OPEN_TRUNCATE) != 0 {
                return Err(VfsError::ReadOnly);
            }
            let completion = self.sequence.checked_add(1)
                .and_then(|next| u32::try_from(next).ok())
                .ok_or(VfsError::TooManyOpenFiles)?;
            let slot = self.files.iter().position(Option::is_none).ok_or(VfsError::TooManyOpenFiles)?;
            let sequence = self.next_sequence()?;
            let file = FileId { slot, sequence };
            self.files[slot] = Some(OpenFile {
                path, owner, sequence, size: 0, offset: 0, handle: None, writable: false, opening: true,
                cursor: ReadCursor::default(),
            });
            self.pending = Some(Pending { owner, completion, kind: PendingKind::ReadOnlyOpen(file) });
            return Ok(completion);
        }
        let (completion, kind) = match mutation {
            Mutation::OpenEx { flags, path } => {
                let canonical = self.normalized(path)?;
                // OPEN_EX targets the writable root; read-only access to an
                // auxiliary or image volume stays with the 1.0 OPEN.
                let service = self.writable_root(canonical.as_str())?;
                let writable = flags & OPEN_WRITE != 0;
                let mutating = flags & (OPEN_CREATE | OPEN_TRUNCATE) != 0;
                if (writable || mutating) && service.mode() != Mode::Write {
                    return Err(VfsError::ReadOnly);
                }
                if flags & OPEN_TRUNCATE != 0 && !writable {
                    return Err(Error::InvalidPath.into());
                }
                let slot = self
                    .files
                    .iter()
                    .position(Option::is_none)
                    .ok_or(VfsError::TooManyOpenFiles)?;
                let mut server = 0;
                if flags & OPEN_CREATE != 0 {
                    server |= crate::littlefs::CREATE;
                }
                if flags & OPEN_EXCLUSIVE != 0 {
                    server |= crate::littlefs::EXCLUSIVE;
                }
                if flags & OPEN_TRUNCATE != 0 {
                    server |= crate::littlefs::TRUNCATE;
                }
                let completion = service.submit(
                    owner,
                    Op::OpenEx { flags: server },
                    canonical.as_str().as_bytes(),
                    &[],
                )?;
                self.files[slot] = Some(OpenFile {
                    path: canonical,
                    owner,
                    sequence: 0,
                    size: 0,
                    offset: 0,
                    handle: None,
                    writable,
                    opening: true,
                    cursor: ReadCursor::default(),
                });
                (completion, PendingKind::Open { slot, writable })
            }
            Mutation::Write { token, data } => {
                let (slot, handle, position) = self.handle_of(owner, token)?;
                if data.is_empty() || data.len() > crate::littlefs::IO_BYTES {
                    return Err(Error::InvalidPath.into());
                }
                let service = self.service().ok_or(VfsError::ReadOnly)?;
                let completion =
                    service.submit(owner, Op::WriteAt { handle, position }, &[], data)?;
                (completion, PendingKind::Write { slot, position })
            }
            Mutation::Truncate { token, size } => {
                let (slot, handle, _) = self.handle_of(owner, token)?;
                let service = self.service().ok_or(VfsError::ReadOnly)?;
                let completion = service.submit(owner, Op::Truncate { handle, size }, &[], &[])?;
                (completion, PendingKind::Truncate { slot, size })
            }
            Mutation::Sync { token } => {
                let (_, handle, _) = self.handle_of(owner, token)?;
                let service = self.service().ok_or(VfsError::ReadOnly)?;
                let completion = service.submit(owner, Op::Sync { handle }, &[], &[])?;
                (completion, PendingKind::Plain)
            }
            Mutation::Mkdir { path } | Mutation::Remove { path } => {
                let canonical = self.normalized(path)?;
                if canonical.as_str() == "/" {
                    return Err(Error::InvalidPath.into());
                }
                let service = self.granted_root(canonical.as_str())?;
                let op = if matches!(mutation, Mutation::Mkdir { .. }) {
                    Op::Mkdir
                } else {
                    // A path some token still has open stays (C refuses the
                    // removal of an open file the same way: Busy).
                    if self
                        .files
                        .iter()
                        .flatten()
                        .any(|file| file.path.as_str() == canonical.as_str())
                    {
                        return Err(VfsError::Busy);
                    }
                    Op::Remove
                };
                let completion = service.submit(owner, op, canonical.as_str().as_bytes(), &[])?;
                (completion, PendingKind::Plain)
            }
            Mutation::Rename { old, new } | Mutation::RenameNoReplace { old, new } => {
                let old = self.normalized(old)?;
                let new = self.normalized(new)?;
                let service = self.granted_root(old.as_str())?;
                self.granted_root(new.as_str())?;
                if old.as_str() == "/" || new.as_str() == "/" {
                    return Err(Error::InvalidPath.into());
                }
                // Tokens are bound to paths: a renamed open file would leave
                // them naming the old path.
                if self.files.iter().flatten().any(|file| {
                    let path = file.path.as_str();
                    path == old.as_str() || path == new.as_str()
                }) {
                    return Err(VfsError::Busy);
                }
                let (old, new) = (old.as_str().as_bytes(), new.as_str().as_bytes());
                let completion = if matches!(mutation, Mutation::RenameNoReplace { .. }) {
                    service.submit_rename_no_replace(owner, old, new)?
                } else {
                    service.submit(owner, Op::Rename, old, new)?
                };
                (completion, PendingKind::Plain)
            }
        };
        self.pending = Some(Pending {
            owner,
            completion,
            kind,
        });
        Ok(completion)
    }

    /// VFS 1.1 POLL: `Ok(None)` while running; otherwise the result value
    /// (a count, or 8 for an OPEN_EX token written to `output`). A
    /// completion is answered once; a foreign, unknown or consumed one is
    /// `Stale`.
    pub fn poll(
        &mut self,
        owner: u32,
        completion: u32,
        output: &mut [u8],
    ) -> Result<Option<usize>, VfsError> {
        let pending = self
            .pending
            .filter(|p| p.owner == owner && p.completion == completion)
            .ok_or(VfsError::Stale)?;
        #[cfg(feature = "sd-fat-write")]
        if matches!(pending.kind, PendingKind::Sd) {
            return self.poll_sd(owner, output);
        }
        #[cfg(feature = "independent-littlefs")]
        if let PendingKind::ReadOnlyOpen(id) = pending.kind {
            let output = output.get_mut(..8).ok_or(VfsError::TooManyOpenFiles)?;
            let file = self.files[id.slot].as_ref()
                .filter(|file| file.opening && file.sequence == id.sequence && file.owner == owner)
                .ok_or(VfsError::Stale)?;
            let metadata = self.stat(file.path.as_str());
            self.pending = None;
            let size = match metadata {
                Ok(entry) if entry.ty == FileType::File => entry.size,
                outcome => {
                    self.files[id.slot] = None;
                    return Err(outcome.err().unwrap_or_else(|| Error::IsDir.into()));
                }
            };
            let file = self.files[id.slot].as_mut().ok_or(VfsError::Stale)?;
            file.size = size as usize;
            file.opening = false;
            output.copy_from_slice(&id.sequence.to_le_bytes());
            return Ok(Some(8));
        }
        if let PendingKind::Open { .. } = pending.kind
            && output.len() < 8
        {
            return Err(VfsError::TooManyOpenFiles);
        }
        let service = self.service().ok_or(VfsError::Stale)?;
        let Some(finished) = service.poll(owner, completion)? else {
            return Ok(None);
        };
        self.pending = None;
        let generation = service.generation();
        let value = match finished.result {
            Ok(value) => value,
            Err(error) => {
                if let PendingKind::Open { slot, .. } = pending.kind {
                    self.files[slot] = None;
                }
                return Err(error);
            }
        };
        use crate::lfs_embassy::server::Value;
        match (pending.kind, value) {
            (PendingKind::Open { slot, writable }, Value::Opened(handle, size)) => {
                let sequence = match self.next_sequence() {
                    Ok(sequence) => sequence,
                    Err(error) => {
                        self.files[slot] = None;
                        service.close(handle);
                        return Err(error);
                    }
                };
                let file = self.files[slot].as_mut().ok_or(VfsError::Stale)?;
                file.sequence = sequence;
                file.size = size as usize;
                file.handle = Some((handle, generation));
                file.writable = writable;
                file.opening = false;
                output[..8].copy_from_slice(&sequence.to_le_bytes());
                Ok(Some(8))
            }
            (PendingKind::Write { slot, position }, Value::Count(count)) => {
                if let Some(file) = self.files[slot].as_mut() {
                    let end = position as usize + count as usize;
                    file.offset = end;
                    file.size = file.size.max(end);
                }
                // Other tokens sharing the handle see the new size.
                self.share_size(slot);
                Ok(Some(count as usize))
            }
            (PendingKind::Truncate { slot, size }, _) => {
                if let Some(file) = self.files[slot].as_mut() {
                    file.size = size as usize;
                }
                self.share_size(slot);
                Ok(Some(0))
            }
            _ => Ok(Some(0)),
        }
    }

    /// Every token of the same service file sees its new size. Tokens hold
    /// separate server handles onto one shared core file (D7), so they are
    /// matched by canonical path.
    fn share_size(&mut self, slot: usize) {
        let Some(size) = self.files[slot]
            .as_ref()
            .filter(|file| file.handle.is_some())
            .map(|file| file.size)
        else {
            return;
        };
        for other in 0..self.files.len() {
            let same = match (&self.files[slot], &self.files[other]) {
                (Some(this), Some(that)) => {
                    that.handle.is_some() && this.path.as_str() == that.path.as_str()
                }
                _ => false,
            };
            if same && let Some(that) = self.files[other].as_mut() {
                that.size = size;
            }
        }
    }

    /// True while a VFS 1.1 request is outstanding.
    pub fn mutation_pending(&self) -> bool {
        self.pending.is_some()
    }
}

fn ensure_mount_point_absent(root: Volume<'_>, at: MountPoint) -> Result<(), VfsError> {
    match root.stat(at.path()) {
        Ok(_) => Err(VfsError::AlreadyMounted),
        Err(VfsError::Filesystem(Error::NotFound)) => Ok(()),
        Err(error) => Err(error),
    }
}

fn route<'v, 'p>(
    root: Option<Volume<'v>>,
    auxiliary: &[Option<Mount<'v>>; 2],
    path: &'p str,
) -> Result<(Volume<'v>, &'p str), VfsError> {
    for at in MountPoint::ALL {
        if let (Some(mount), Some(subpath)) = (auxiliary[at as usize], at.subpath(path)) {
            if !mount.volume.media_valid() {
                return Err(Error::Io.into());
            }
            return Ok((Volume::Ro(mount.volume), subpath));
        }
    }
    Ok((root.ok_or(VfsError::NotMounted)?, path))
}
