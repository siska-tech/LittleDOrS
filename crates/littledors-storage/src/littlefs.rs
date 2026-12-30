//! LFS-6: the LITTLEFS.XSV front end of the system VFS root volume.
//!
//! The volume is owned by one `littlecore-littlefs-embassy` server future
//! (owner decision D8: the whole LittleFS volume, reads included, belongs to
//! this service; there is no second mount of the medium). This module is the
//! Core-side front end that the system [`Vfs`](crate::Vfs) routes the root
//! namespace to. It holds no path, token or owner authority of its own: the
//! VFS keeps tokens, owners, positions and generations (ADR 0008/0009).
//!
//! Two request paths share one single-slot [`Exchange`]:
//!
//! - **Inline** (VFS 1.0 operations and every read): the request is placed
//!   and the server future is polled exactly once by the board's [`Driver`].
//!   A read-only request completes inside that poll (the server only awaits
//!   on medium writes), so a 1.0 caller gets a synchronous answer and never
//!   sees `CONTINUE`. Inline requests are only placed while the exchange is
//!   idle; otherwise the answer is `Busy`, which VFS 1.0 already defines.
//!   This is one bounded poll, not a `block_on` (owner decision D3).
//! - **Submitted** (VFS 1.1 mutations and lifecycle requests): the request
//!   is placed, the board's filesystem task runs it across its awaits, and
//!   the caller asks [`Service::poll`] later (`CONTINUE` + POLL).
//!
//! At most one submitted request is in flight per volume. Its completion is
//! owned by the submitting arena; a dead arena's completion is reaped here
//! and a handle it produced is closed (orphan rule).

use crate::vfs::VfsError;
use crate::{DirEntry, Error, FileType};
use alloc::string::String;
use core::cell::RefCell;
use embassy_sync::blocking_mutex::raw::RawMutex;
use crate::lfs_core::streaming::rw::RwError;
use crate::lfs_core::streaming::{Error as ReadError, FileKindOrDirectory};
use crate::lfs_embassy::exchange::{Exchange, Finished as ExchangeReply};
pub use crate::lfs_embassy::server::{Handle, Mode, Op, Status};
use crate::lfs_embassy::server::{Request, ServerError, Value};

/// D5: VFS parity, 512-byte paths (255-byte names).
pub const PATH_BYTES: usize = crate::MAX_PATH_BYTES;
/// Request payload (READ/WRITE chunk; RENAME destination path, D5 parity).
pub const IO_BYTES: usize = 512;

pub type Channel<M> = Exchange<M, PATH_BYTES, IO_BYTES>;
pub type Req = Request<PATH_BYTES, IO_BYTES>;

/// Polls the volume's server future once (the board's filesystem task
/// future). Called only while the exchange holds an inline request and the
/// task itself is not being polled.
pub trait Driver {
    fn drive(&self);
}

/// Owner of a submitted request.
pub type Arena = u32;
/// The Core's own lifecycle requests (write grant, status, stop).
pub const CORE: Arena = u32::MAX;

/// Server-level OPEN_EX flags.
pub const CREATE: u8 = crate::lfs_embassy::server::OPEN_CREATE;
pub const EXCLUSIVE: u8 = crate::lfs_embassy::server::OPEN_EXCLUSIVE;
pub const TRUNCATE: u8 = crate::lfs_embassy::server::OPEN_TRUNCATE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Submitted {
    completion: u32,
    arena: Arena,
    ticket: u32,
    /// The arena died: complete, reap, and close a produced handle.
    orphaned: bool,
}

struct State {
    ticket: u32,
    completion: u32,
    submitted: Option<Submitted>,
    /// An inline request the server did not finish in one poll: its reply
    /// is reaped when it arrives (never reported).
    stray: bool,
    /// Handles whose last user left while the exchange was busy.
    closing: [Option<Handle>; 4],
    /// Remount events seen (poisoned server). The VFS compares it.
    generation: u32,
    mode: Mode,
}

/// The result of a finished submitted request.
#[derive(Debug, PartialEq, Eq)]
pub struct Finished {
    pub result: Result<Value, VfsError>,
    pub data: [u8; IO_BYTES],
    pub len: usize,
}

pub struct Service<'x, M: RawMutex, D: Driver> {
    exchange: &'x Channel<M>,
    driver: D,
    state: RefCell<State>,
}

/// Server error → VFS error (VFS-1.1 ADR §errors). 1.0 callers see the
/// downgrade in [`crate::vfs::status_v10`].
pub fn map_error(error: ServerError) -> VfsError {
    match error {
        ServerError::Fs(RwError::Read(read)) => match read {
            ReadError::NotFound => Error::NotFound.into(),
            ReadError::NotDirectory => Error::NotDir.into(),
            ReadError::IsDirectory => Error::IsDir.into(),
            ReadError::InvalidPath => Error::InvalidPath.into(),
            ReadError::NameTooLong => Error::NameTooLong.into(),
            ReadError::OutOfRange => Error::OutOfBounds.into(),
            ReadError::InvalidHandle => VfsError::Stale,
            ReadError::TooManyFiles | ReadError::TooManyOpenDirectories => {
                VfsError::TooManyOpenFiles
            }
            ReadError::RecoveryRequired(_) => VfsError::RecoveryPending,
            ReadError::Io | ReadError::InvalidGeometry | ReadError::InvalidCacheSize => {
                Error::Io.into()
            }
            _ => Error::Corrupt.into(),
        },
        ServerError::Fs(RwError::EntryExists) => Error::AlreadyExists.into(),
        ServerError::Fs(RwError::DirectoryNotEmpty) => Error::NotEmpty.into(),
        ServerError::Fs(RwError::NoSpace) => Error::NoSpace.into(),
        ServerError::Fs(RwError::FileTooLarge) => Error::FileTooLarge.into(),
        ServerError::Fs(RwError::Busy) => VfsError::Busy,
        ServerError::Fs(RwError::InvalidHandle) | ServerError::StaleHandle => VfsError::Stale,
        ServerError::Fs(RwError::UnsupportedOperation) => Error::Unsupported.into(),
        // A single-page commit bound (name + inline data too long for one
        // append page) is a request the volume cannot express.
        ServerError::Fs(RwError::AppendUnavailable) => Error::NameTooLong.into(),
        ServerError::Fs(RwError::UnsupportedProfile | RwError::UnsupportedTag(_)) => {
            Error::Corrupt.into()
        }
        ServerError::Fs(RwError::Indeterminate | RwError::Poisoned) => Error::Io.into(),
        ServerError::ReadOnly => VfsError::ReadOnly,
        ServerError::TooManyOpen => VfsError::TooManyOpenFiles,
        ServerError::TooLarge => Error::InvalidPath.into(),
        ServerError::Unavailable => Error::Corrupt.into(),
    }
}

fn entry(kind: FileKindOrDirectory, size: u32, name: &[u8]) -> Result<DirEntry, VfsError> {
    let name = core::str::from_utf8(name).map_err(|_| Error::Utf8)?;
    let ty = match kind {
        FileKindOrDirectory::Directory => FileType::Dir,
        FileKindOrDirectory::File(_) => FileType::File,
        FileKindOrDirectory::Superblock => return Err(Error::Corrupt.into()),
    };
    Ok(DirEntry {
        name: String::from(name),
        ty,
        size,
    })
}

fn check_request(path: &[u8], data: &[u8]) -> Result<(), VfsError> {
    if path.len() > PATH_BYTES {
        return Err(Error::NameTooLong.into());
    }
    if data.len() > IO_BYTES {
        return Err(Error::FileTooLarge.into());
    }
    Ok(())
}

impl<'x, M: RawMutex, D: Driver> Service<'x, M, D> {
    pub const fn new(exchange: &'x Channel<M>, driver: D) -> Self {
        Self {
            exchange,
            driver,
            state: RefCell::new(State {
                ticket: 0,
                completion: 0,
                submitted: None,
                stray: false,
                closing: [None; 4],
                generation: 0,
                mode: Mode::ReadOnly,
            }),
        }
    }

    fn state(&self) -> Result<core::cell::RefMut<'_, State>, VfsError> {
        self.state.try_borrow_mut().map_err(|_| VfsError::Busy)
    }

    /// Remount events seen. Every server handle of an older generation is
    /// stale.
    pub fn generation(&self) -> u32 {
        self.state.borrow().generation
    }

    /// The server's mode as last reported (Status, grant or revoke).
    pub fn mode(&self) -> Mode {
        self.state.borrow().mode
    }

    fn note(state: &mut State, result: &Result<Value, ServerError>) {
        if let Err(ServerError::Fs(RwError::Indeterminate | RwError::Poisoned)) = result {
            // The server unmounted and remounts read-only (a new grant is
            // needed); all its handles are gone.
            state.generation = state.generation.wrapping_add(1);
            state.mode = Mode::ReadOnly;
            state.closing = [None; 4];
        }
        if let Ok(Value::Status(status)) = result {
            state.mode = status.mode;
        }
    }

    /// Reaps a finished orphan or stray reply and issues one pending close.
    /// Runs before every request and from the board's housekeeping.
    pub fn service(&self) {
        let Ok(mut state) = self.state() else {
            return;
        };
        self.reap(&mut state);
    }

    fn reap(&self, state: &mut State) {
        if state.stray || state.submitted.is_some_and(|s| s.orphaned) {
            let Some(reply) = self.exchange.try_finish_into(None) else {
                return;
            };
            Self::note(state, &reply.result);
            if state.stray {
                state.stray = false;
            } else {
                state.submitted = None;
                if let Ok(Value::Handle(handle) | Value::Opened(handle, _)) = reply.result {
                    Self::queue_close(state, handle);
                }
            }
        }
        if state.submitted.is_some() || self.exchange.busy() {
            return;
        }
        if let Some(index) = state.closing.iter().position(Option::is_some) {
            let handle = state.closing[index].take().expect("present");
            // A clean close is one barrier with nothing pending: it finishes
            // in this poll. If it does not, the reply is reaped later.
            let _ = self.inline_locked(state, Op::Close { handle }, &[], None);
        }
    }

    fn queue_close(state: &mut State, handle: Handle) {
        if let Some(slot) = state.closing.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(handle);
        }
        // A full queue cannot happen: there are only four server handles.
    }

    fn inline_locked(
        &self,
        state: &mut State,
        op: Op,
        path: &[u8],
        output: Option<&mut [u8]>,
    ) -> Result<ExchangeReply, VfsError> {
        if state.submitted.is_some() || state.stray || self.exchange.busy() {
            return Err(VfsError::Busy);
        }
        state.ticket = state.ticket.wrapping_add(1);
        self.start(state.ticket, op, path, &[])?;
        self.driver.drive();
        match self.exchange.try_finish_into(output) {
            Some(reply) => {
                Self::note(state, &reply.result);
                Ok(reply)
            }
            None => {
                // Not finished in one poll (a write was needed): the task
                // completes it. Never block here.
                state.stray = true;
                Err(VfsError::Busy)
            }
        }
    }

    fn start(&self, ticket: u32, op: Op, path: &[u8], data: &[u8]) -> Result<(), VfsError> {
        match self.exchange.try_start_parts(ticket, op, path, data) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::InvalidPath.into()),
            Err(_) => Err(VfsError::Busy),
        }
    }

    /// One inline request: answered within this call, or `Busy`.
    fn inline(
        &self,
        op: Op,
        path: &[u8],
        output: Option<&mut [u8]>,
    ) -> Result<ExchangeReply, VfsError> {
        check_request(path, &[])?;
        let mut state = self.state()?;
        self.reap(&mut state);
        let capacity = output.as_ref().map(|bytes| bytes.len());
        let reply = self.inline_locked(&mut state, op, path, output)?;
        match reply.result {
            Ok(_) if capacity.is_some_and(|capacity| reply.len > capacity) => {
                Err(Error::OutOfBounds.into())
            }
            Ok(_) => Ok(reply),
            Err(error) => Err(map_error(error)),
        }
    }

    /// The mount status; answered inline.
    pub fn status(&self) -> Result<Status, VfsError> {
        match self.inline(Op::Status, &[], None)?.result {
            Ok(Value::Status(status)) => Ok(status),
            _ => Err(Error::Io.into()),
        }
    }

    pub fn stat(&self, path: &str) -> Result<DirEntry, VfsError> {
        let reply = self.inline(Op::Stat, path.as_bytes(), None)?;
        match reply.result {
            Ok(Value::Entry(Some((kind, size)))) => {
                let name = path.rsplit('/').next().unwrap_or("");
                entry(kind, size, name.as_bytes())
            }
            _ => Err(Error::NotFound.into()),
        }
    }

    /// Stateless listing: one inline request per entry (ordinal `skip`).
    pub fn read_dir(&self, path: &str, visit: &mut dyn FnMut(DirEntry)) -> Result<(), VfsError> {
        let mut name = [0; 255];
        for skip in 0.. {
            let reply = self.inline(Op::ListDir { skip }, path.as_bytes(), Some(&mut name))?;
            match reply.result {
                Ok(Value::Entry(Some((kind, size)))) => {
                    visit(entry(kind, size, &name[..reply.len])?)
                }
                _ => return Ok(()),
            }
        }
        Ok(())
    }

    /// Path read at an explicit offset, in `IO_BYTES` requests. A file that
    /// another token holds open shares its handle (D7).
    pub fn read_at(&self, path: &str, offset: usize, output: &mut [u8]) -> Result<usize, VfsError> {
        let mut done = 0;
        while done < output.len() {
            let len = (output.len() - done).min(IO_BYTES) as u32;
            let position = offset
                .checked_add(done)
                .and_then(|at| u32::try_from(at).ok())
                .ok_or(Error::OutOfBounds)?;
            let reply = self.inline(
                Op::ReadPath { position, len },
                path.as_bytes(),
                Some(&mut output[done..done + len as usize]),
            )?;
            done += reply.len;
            if reply.len < len as usize {
                break;
            }
        }
        Ok(done)
    }

    /// Positional read through a token's server handle.
    pub fn read_handle(
        &self,
        handle: Handle,
        position: u32,
        output: &mut [u8],
    ) -> Result<usize, VfsError> {
        let mut done = 0;
        while done < output.len() {
            let len = (output.len() - done).min(IO_BYTES) as u32;
            let at = position
                .checked_add(done as u32)
                .ok_or(Error::OutOfBounds)?;
            let reply = self.inline(
                Op::ReadAt {
                    handle,
                    position: at,
                    len,
                },
                &[],
                Some(&mut output[done..done + len as usize]),
            )?;
            done += reply.len;
            if reply.len < len as usize {
                break;
            }
        }
        Ok(done)
    }

    /// Releases a token's handle. Inline when the exchange is idle,
    /// otherwise queued; never fails for the caller.
    pub fn close(&self, handle: Handle) {
        let Ok(mut state) = self.state() else {
            return;
        };
        self.reap(&mut state);
        if state.submitted.is_some() || state.stray || self.exchange.busy() {
            Self::queue_close(&mut state, handle);
        } else {
            let _ = self.inline_locked(&mut state, Op::Close { handle }, &[], None);
        }
    }

    /// Places a submitted request for `arena`; returns its completion id.
    pub fn submit(&self, arena: Arena, op: Op, path: &[u8], data: &[u8]) -> Result<u32, VfsError> {
        check_request(path, data)?;
        let mut state = self.state()?;
        self.reap(&mut state);
        self.submit_locked(&mut state, arena, op, path, data)
    }

    /// Check the destination and enqueue the rename under the same owner
    /// lock. The exchange excludes all other mutations until completion.
    pub fn submit_rename_no_replace(&self, arena: Arena, old: &[u8], new: &[u8]) -> Result<u32, VfsError> {
        check_request(old, new)?;
        let mut state = self.state()?;
        self.reap(&mut state);
        let reply = self.inline_locked(&mut state, Op::Stat, new, None)?;
        match reply.result {
            Ok(Value::Entry(None)) => {}
            Ok(Value::Entry(Some(_))) => return Err(Error::AlreadyExists.into()),
            Ok(_) => return Err(Error::Io.into()),
            Err(error) => {
                let error = map_error(error);
                if error != VfsError::Filesystem(Error::NotFound) {
                    return Err(error);
                }
            }
        }
        self.submit_locked(&mut state, arena, Op::Rename, old, new)
    }

    fn submit_locked(&self, state: &mut State, arena: Arena, op: Op, path: &[u8], data: &[u8]) -> Result<u32, VfsError> {
        if state.submitted.is_some() || state.stray || self.exchange.busy() {
            return Err(VfsError::Busy);
        }
        state.ticket = state.ticket.wrapping_add(1);
        self.start(state.ticket, op, path, data)?;
        state.completion = state.completion.wrapping_add(1).max(1);
        state.submitted = Some(Submitted {
            completion: state.completion,
            arena,
            ticket: state.ticket,
            orphaned: false,
        });
        Ok(state.completion)
    }

    /// `Ok(None)` while running. A completion is answered exactly once; an
    /// unknown, consumed or foreign completion is `Stale`.
    pub fn poll(&self, arena: Arena, completion: u32) -> Result<Option<Finished>, VfsError> {
        let mut state = self.state()?;
        let Some(submitted) = state.submitted else {
            return Err(VfsError::Stale);
        };
        if submitted.completion != completion || submitted.arena != arena || submitted.orphaned {
            return Err(VfsError::Stale);
        }
        let mut data = [0; IO_BYTES];
        let Some(reply) = self.exchange.try_finish_into(Some(&mut data)) else {
            return Ok(None);
        };
        debug_assert_eq!(reply.ticket, submitted.ticket);
        state.submitted = None;
        Self::note(&mut state, &reply.result);
        self.reap(&mut state);
        Ok(Some(Finished {
            result: reply.result.map_err(map_error),
            data,
            len: reply.len,
        }))
    }

    /// Arena death: its submitted request still completes; the result is
    /// dropped and a produced handle closed.
    pub fn arena_exit(&self, arena: Arena) {
        let Ok(mut state) = self.state() else {
            return;
        };
        if let Some(submitted) = &mut state.submitted
            && submitted.arena == arena
        {
            submitted.orphaned = true;
        }
        self.reap(&mut state);
    }

    /// True while a submitted request or stray reply is outstanding.
    pub fn busy(&self) -> bool {
        let state = self.state.borrow();
        state.submitted.is_some() || state.stray || self.exchange.busy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appended_errors_map_from_the_server() {
        assert_eq!(map_error(ServerError::ReadOnly), VfsError::ReadOnly);
        assert_eq!(map_error(ServerError::StaleHandle), VfsError::Stale);
        assert_eq!(
            map_error(ServerError::Fs(RwError::EntryExists)),
            VfsError::Filesystem(Error::AlreadyExists)
        );
        assert_eq!(
            map_error(ServerError::Fs(RwError::Read(ReadError::RecoveryRequired(
                crate::lfs_core::streaming::RecoveryKind::Orphans {
                    count: 1,
                    superblock_update: false,
                }
            )))),
            VfsError::RecoveryPending
        );
    }
}
