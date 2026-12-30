use super::*;

const IO_BYTES: usize = crate::littlefs::IO_BYTES;

/// An owned SD request is processed outside the native app's process stack.
pub enum SdMutation<'a> {
    Open(u32),
    WriteAt { offset: usize, bytes: &'a [u8] },
    Truncate(usize),
    Sync,
    Mkdir,
    Remove,
    RenameNoReplace(&'a str),
}

enum Operation {
    Open(u32),
    Write {
        token: u64,
        data: [u8; IO_BYTES],
        len: usize,
    },
    Truncate {
        token: u64,
        size: u32,
    },
    Sync(u64),
    Mkdir,
    Remove,
    Rename(Path),
}

pub(super) struct Request {
    generation: u64,
    path: Path,
    operation: Operation,
}

pub(super) enum Completed {
    Open(FileId),
    Count(usize),
}

impl Vfs<'_> {
    pub fn sd_writable(&self) -> bool {
        self.auxiliary[MountPoint::Sd as usize]
            .is_some_and(|mount| mount.volume.media_valid() && mount.volume.sd_writable())
    }

    pub(super) fn sd_has_writer(&self) -> bool {
        self.files
            .iter()
            .flatten()
            .any(|file| file.writable && MountPoint::Sd.subpath(file.path.as_str()).is_some())
    }

    pub fn sd_ticket(&self, owner: u32, ticket: u32) -> bool {
        self.pending.is_some_and(|p| {
            p.owner == owner && p.completion == ticket && matches!(p.kind, PendingKind::Sd)
        })
    }

    #[inline(never)]
    pub(super) fn submit_sd(
        &mut self,
        owner: u32,
        mutation: Mutation<'_>,
    ) -> Result<Option<u32>, VfsError> {
        self.refresh_media();
        let path = match mutation {
            Mutation::OpenEx { path, .. }
            | Mutation::Mkdir { path }
            | Mutation::Remove { path } => self.normalized(path)?,
            Mutation::Rename { old, .. } | Mutation::RenameNoReplace { old, .. } => {
                self.normalized(old)?
            }
            Mutation::Write { token, .. }
            | Mutation::Truncate { token, .. }
            | Mutation::Sync { token } => {
                let file = self.owned_file(owner, token)?;
                let path = self.files[file.slot]
                    .as_ref()
                    .ok_or(VfsError::InvalidHandle)?
                    .path
                    .as_str();
                if MountPoint::Sd.subpath(path).is_none() {
                    return Ok(None);
                }
                Path::resolve("/", path)?
            }
        };
        if MountPoint::Sd.subpath(path.as_str()).is_none() {
            return Ok(None);
        }
        if !self.sd_writable() {
            return Err(VfsError::ReadOnly);
        }
        if path.as_str() == "/sd" {
            return Err(Error::InvalidPath.into());
        }
        let operation = match mutation {
            Mutation::OpenEx { flags, .. } => {
                let mask = OPEN_READ | OPEN_WRITE | OPEN_CREATE | OPEN_EXCLUSIVE | OPEN_TRUNCATE;
                if flags & !mask != 0
                    || flags & OPEN_WRITE == 0
                    || flags & OPEN_EXCLUSIVE != 0 && flags & OPEN_CREATE == 0
                {
                    return Err(Error::InvalidPath.into());
                }
                Operation::Open(flags)
            }
            Mutation::Write { token, data } => {
                let mut bytes = [0; IO_BYTES];
                bytes
                    .get_mut(..data.len())
                    .filter(|buf| !buf.is_empty())
                    .ok_or(Error::InvalidPath)?
                    .copy_from_slice(data);
                Operation::Write {
                    token,
                    data: bytes,
                    len: data.len(),
                }
            }
            Mutation::Sync { token } => Operation::Sync(token),
            Mutation::Truncate { token, size } => Operation::Truncate { token, size },
            Mutation::Mkdir { .. } => Operation::Mkdir,
            Mutation::Remove { .. } => Operation::Remove,
            Mutation::Rename { new, .. } | Mutation::RenameNoReplace { new, .. } => {
                let next = self.normalized(new)?;
                if MountPoint::Sd.subpath(next.as_str()).is_none() || next.as_str() == "/sd" {
                    return Err(VfsError::ReadOnly);
                }
                Operation::Rename(next)
            }
        };
        let completion =
            u32::try_from(self.next_sequence()?).map_err(|_| VfsError::TooManyOpenFiles)?;
        self.sd_pending = Some(Request {
            generation: self.mount_generation(path.as_str()),
            path,
            operation,
        });
        self.pending = Some(Pending {
            owner,
            completion,
            kind: PendingKind::Sd,
        });
        Ok(Some(completion))
    }

    /// Process one request from the board event loop with the Core stack.
    pub fn service_sd(&mut self) {
        if let (Some(request), Some(pending)) = (self.sd_pending.take(), self.pending) {
            let generation = request.generation;
            let result = self.execute_sd(pending.owner, request);
            self.sd_result = Some((generation, result));
        }
    }

    fn execute_sd(&mut self, owner: u32, request: Request) -> Result<Completed, VfsError> {
        self.refresh_media();
        // A FAT mutation may relink a chain: no token keeps its position.
        for file in self.files.iter_mut().flatten() {
            file.cursor.reset();
        }
        let mount = self.auxiliary[MountPoint::Sd as usize]
            .filter(|mount| mount.generation == request.generation)
            .ok_or(VfsError::Stale)?;
        if !mount.volume.sd_writable() {
            return Err(VfsError::ReadOnly);
        }
        let subpath = MountPoint::Sd
            .subpath(request.path.as_str())
            .ok_or(Error::InvalidPath)?;
        let token = match &request.operation {
            Operation::Write { token, .. }
            | Operation::Truncate { token, .. }
            | Operation::Sync(token) => Some(*token),
            _ => None,
        };
        if let Some(token) = token {
            let id = self.owned_file(owner, token)?;
            let file = self.files[id.slot]
                .as_mut()
                .ok_or(VfsError::InvalidHandle)?;
            if !file.writable {
                return Err(VfsError::ReadOnly);
            }
            let op = match &request.operation {
                Operation::Write { data, len, .. } => SdMutation::WriteAt {
                    offset: file.offset,
                    bytes: &data[..*len],
                },
                Operation::Truncate { size, .. } => SdMutation::Truncate(*size as usize),
                _ => SdMutation::Sync,
            };
            let count = mount.volume.sd_mutate(subpath, op)?;
            match request.operation {
                Operation::Write { .. } => {
                    file.offset += count;
                    file.size = file.size.max(file.offset);
                }
                Operation::Truncate { size, .. } => file.size = size as usize,
                _ => {}
            }
            return Ok(Completed::Count(count));
        }
        // FAT long and short names can alias. Avoid mutating any directory
        // entry while an SD file is open, regardless of its spelling. A file
        // open for reading in the root of the card cannot be what a change
        // inside /sd/data touches, however either is spelled: the SD IME
        // keeps its dictionary open while a document is saved.
        let inside = |path: &str| {
            super::is_user_data(path) && path.trim_end_matches('/').split('/').count() > 3
        };
        let apart = match &request.operation {
            Operation::Mkdir => super::is_user_data(request.path.as_str()),
            Operation::Rename(next) => inside(request.path.as_str()) && inside(next.as_str()),
            _ => inside(request.path.as_str()),
        };
        if self.files.iter().flatten().any(|file| {
            MountPoint::Sd.subpath(file.path.as_str()).is_some_and(|open| {
                !apart || file.writable || open.trim_matches('/').contains('/')
            })
        }) {
            return Err(VfsError::Busy);
        }
        let op = match &request.operation {
            Operation::Open(flags) => {
                let slot = self
                    .files
                    .iter()
                    .position(Option::is_none)
                    .ok_or(VfsError::TooManyOpenFiles)?;
                let sequence = self.next_sequence()?;
                let size = mount.volume.sd_mutate(subpath, SdMutation::Open(*flags))?;
                self.files[slot] = Some(OpenFile {
                    path: request.path,
                    owner,
                    sequence,
                    size,
                    offset: 0,
                    handle: None,
                    writable: true,
                    opening: true,
                    cursor: super::ReadCursor::default(),
                });
                return Ok(Completed::Open(FileId { slot, sequence }));
            }
            Operation::Mkdir => SdMutation::Mkdir,
            Operation::Remove => SdMutation::Remove,
            Operation::Rename(next) => {
                SdMutation::RenameNoReplace(MountPoint::Sd.subpath(next.as_str()).unwrap())
            }
            _ => unreachable!("file operations use a token"),
        };
        mount.volume.sd_mutate(subpath, op).map(Completed::Count)
    }

    pub(super) fn poll_sd(
        &mut self,
        owner: u32,
        output: &mut [u8],
    ) -> Result<Option<usize>, VfsError> {
        let Some((generation, result)) = self.sd_result.as_ref() else {
            return Ok(None);
        };
        if matches!(result, Ok(Completed::Open(_))) && output.len() < 8 {
            return Err(VfsError::TooManyOpenFiles);
        }
        let generation = *generation;
        self.refresh_media();
        let (_, result) = self.sd_result.take().ok_or(VfsError::Stale)?;
        self.pending = None;
        if self.mount_generation("/sd") != generation {
            return Err(VfsError::Stale);
        }
        match result? {
            Completed::Count(count) => Ok(Some(count)),
            Completed::Open(id) => {
                let file = self.files[id.slot]
                    .as_mut()
                    .filter(|file| {
                        file.owner == owner && file.sequence == id.sequence && file.opening
                    })
                    .ok_or(VfsError::Stale)?;
                file.opening = false;
                output[..8].copy_from_slice(&id.sequence.to_le_bytes());
                Ok(Some(8))
            }
        }
    }
}
