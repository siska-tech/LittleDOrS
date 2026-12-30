//! HRI WP-05: a **prototype** of the LittleDOʳS side of a read-write
//! LittleFS volume: the Core's VFS router and the LITTLEFS.XSV front end,
//! following option B of `docs/VFS-1.1-ABI-PROPOSAL.md`. It exists to test
//! the proposal against the real server, not as the product code.
//!
//! - **Nothing here is an ABI decision.** Operations and appended error
//!   codes are symbolic ([`VfsOp`], [`Errno`]); only the VFS 1.0 codes,
//!   which already exist, have numbers. Numbers are owner decision D4.
//! - **Dispatch never blocks** (owner decision 2, ADR 0008): every
//!   operation that needs the volume places one request in the
//!   [`Exchange`] and answers [`Outcome::Continue`] with a completion id;
//!   the caller asks [`VfsOp::Poll`] on later steps. Input is copied into
//!   the request at the first call, so the caller's buffers are borrowed
//!   only during each call. READ output lands in the buffer given to
//!   `Poll`.
//! - **Tokens** are 64-bit, monotonic and never reused (VFS 1.0 rule),
//!   owned by the arena that opened them, at most [`MAX_TOKENS`] in total.
//!   Arena death closes its tokens ([`Front::arena_exit`]). A volume
//!   remount (the server poisoned and remounted) invalidates every token.
//! - One request is in flight per volume; a second caller gets `BUSY`.

use crate::exchange::Exchange;
use crate::server::{Buf, Handle, Op, Request, ServerError, Value};
use embassy_sync::blocking_mutex::raw::RawMutex;
use littlecore_littlefs_core::streaming::rw::RwError;
use littlecore_littlefs_core::streaming::{Error, FileKindOrDirectory, MAX_OPEN_FILES};

/// Token table size: the VFS 1.0 table has 4 entries in total.
pub const MAX_TOKENS: usize = MAX_OPEN_FILES;

/// Which ABI generation an operation belongs to (decides error mapping).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abi {
    V10,
    V11,
}

/// VFS results. The first seven are the VFS 1.0 codes; the rest are the
/// proposal's appended codes, unnumbered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Errno {
    Invalid,
    Unsupported,
    Busy,
    NoResource,
    Dependency,
    Io,
    NotFound,
    // VFS 1.1 (appended; numbers are owner decision D4)
    Exists,
    NotEmpty,
    NoSpace,
    TooLarge,
    ReadOnly,
    RecoveryPending,
    Corrupt,
    Stale,
}

impl Errno {
    /// The VFS 1.0 code, for the codes that exist today.
    pub const fn vfs10_code(self) -> Option<i32> {
        Some(match self {
            Self::Invalid => -1,
            Self::Unsupported => -2,
            Self::Busy => -3,
            Self::NoResource => -4,
            Self::Dependency => -5,
            Self::Io => -6,
            Self::NotFound => -7,
            _ => return None,
        })
    }

    /// What a VFS 1.0 operation reports instead of an appended code.
    const fn downgrade(self) -> Self {
        match self {
            Self::Stale => Self::Invalid,
            Self::Exists
            | Self::NotEmpty
            | Self::NoSpace
            | Self::TooLarge
            | Self::ReadOnly
            | Self::RecoveryPending
            | Self::Corrupt => Self::Io,
            other => other,
        }
    }
}

/// Proposal §5: server error → VFS result.
pub fn map_error(error: ServerError, abi: Abi) -> Errno {
    let v11 = match error {
        ServerError::Fs(RwError::Read(read)) => match read {
            Error::NotFound => Errno::NotFound,
            Error::NotDirectory
            | Error::IsDirectory
            | Error::InvalidPath
            | Error::NameTooLong
            | Error::OutOfRange => Errno::Invalid,
            Error::InvalidHandle => Errno::Stale,
            Error::TooManyFiles | Error::TooManyOpenDirectories => Errno::NoResource,
            Error::RecoveryRequired(_) => Errno::RecoveryPending,
            Error::Corrupt
            | Error::NotLittleFs
            | Error::UnsupportedVersion(_)
            | Error::Unformatted
            | Error::GeometryMismatch
            | Error::UnsupportedUnlinkedMetadata => Errno::Corrupt,
            Error::Io | Error::InvalidGeometry | Error::InvalidCacheSize => Errno::Io,
        },
        ServerError::Fs(RwError::EntryExists) => Errno::Exists,
        ServerError::Fs(RwError::DirectoryNotEmpty) => Errno::NotEmpty,
        ServerError::Fs(RwError::NoSpace) => Errno::NoSpace,
        ServerError::Fs(RwError::FileTooLarge) => Errno::TooLarge,
        ServerError::Fs(RwError::Busy) => Errno::Busy,
        ServerError::Fs(RwError::InvalidHandle) => Errno::Stale,
        // Refused shapes (G1, empty create, is supported since LFS-6 WP-01).
        ServerError::Fs(RwError::UnsupportedOperation) => Errno::Unsupported,
        ServerError::Fs(
            RwError::UnsupportedProfile | RwError::UnsupportedTag(_) | RwError::AppendUnavailable,
        ) => Errno::Corrupt,
        ServerError::Fs(RwError::Indeterminate | RwError::Poisoned) => Errno::Io,
        ServerError::ReadOnly => Errno::ReadOnly,
        ServerError::StaleHandle => Errno::Stale,
        ServerError::TooManyOpen => Errno::NoResource,
        ServerError::TooLarge => Errno::Invalid,
        ServerError::Unavailable => Errno::Corrupt,
    };
    match abi {
        Abi::V11 => v11,
        Abi::V10 => v11.downgrade(),
    }
}

pub type Arena = u32;

/// The Core's own arena id for lifecycle requests.
pub const CORE: Arena = 0;

/// VFS operations (symbolic). The first group exists in VFS 1.0; the
/// second is the proposal's appended set.
#[derive(Clone, Copy, Debug)]
pub enum VfsOp<'a> {
    // VFS 1.0
    Discover,
    Open {
        path: &'a [u8],
    },
    Read {
        token: u64,
        len: u32,
    },
    Seek {
        token: u64,
        position: u32,
    },
    Close {
        token: u64,
    },
    /// Ordinal-based listing (stateless).
    ReadDir {
        path: &'a [u8],
        index: u32,
    },
    // VFS 1.1 (option B, appended)
    Features,
    /// Create-exclusive with initial contents (empty allowed: D6, LFS-6).
    Create {
        path: &'a [u8],
        data: &'a [u8],
    },
    Write {
        token: u64,
        data: &'a [u8],
    },
    Truncate {
        token: u64,
        size: u32,
    },
    Sync {
        token: u64,
    },
    Mkdir {
        path: &'a [u8],
    },
    Remove {
        path: &'a [u8],
    },
    Rename {
        old: &'a [u8],
        new: &'a [u8],
    },
    /// Completion of a `Continue`. READ output goes to `output`.
    Poll {
        completion: u32,
    },
}

impl VfsOp<'_> {
    fn abi(&self) -> Abi {
        match self {
            Self::Discover
            | Self::Open { .. }
            | Self::Read { .. }
            | Self::Seek { .. }
            | Self::Close { .. }
            | Self::ReadDir { .. } => Abi::V10,
            _ => Abi::V11,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Unit,
    /// DISCOVER keeps answering `[1, 0]` (D2); FEATURES answers `[1, 1]`.
    Version([u8; 2]),
    Token(u64),
    /// Bytes read/written, or a position or size.
    Count(u32),
    /// READDIR: kind and size of the entry; its name is in `output`.
    Entry(Option<(FileKindOrDirectory, u32)>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(Answer),
    /// `CONTINUE` (0x100) plus a completion id for `Poll`.
    Continue(u32),
    Failed(Errno),
}

#[derive(Clone, Copy)]
struct TokenEntry {
    token: u64,
    arena: Arena,
    handle: Handle,
    /// Its arena exited: close it when the exchange is idle.
    closing: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    /// The reply carries a server handle: allocate a token.
    Opens,
    Read,
    ReadDir,
    Plain,
    /// Closing token slot `usize` (user close: the token is freed whatever
    /// the reply says).
    Close(usize),
    /// Arena-exit cleanup: nobody polls it.
    Internal(usize),
}

#[derive(Clone, Copy)]
struct Pending {
    completion: u32,
    arena: Arena,
    abi: Abi,
    ticket: u32,
    kind: Kind,
}

/// The Core-side router plus XSV front end for one LittleFS volume.
pub struct Front<'x, M: RawMutex, const P: usize, const N: usize> {
    exchange: &'x Exchange<M, P, N>,
    tokens: [Option<TokenEntry>; MAX_TOKENS],
    next_token: u64,
    next_ticket: u32,
    next_completion: u32,
    pending: Option<Pending>,
    /// Remount events seen (Core bumps its volume generation on each).
    pub remounts: u32,
}

impl<'x, M: RawMutex, const P: usize, const N: usize> Front<'x, M, P, N> {
    pub const fn new(exchange: &'x Exchange<M, P, N>) -> Self {
        Self {
            exchange,
            tokens: [None; MAX_TOKENS],
            next_token: 0,
            next_ticket: 0,
            next_completion: 0,
            pending: None,
            remounts: 0,
        }
    }

    /// A Core lifecycle request (`GrantWrite`, `RevokeWrite`, `Status`,
    /// `Stop`): not a VFS operation. The Core polls it as arena [`CORE`].
    pub fn core_request(&mut self, op: Op) -> Outcome {
        debug_assert!(matches!(
            op,
            Op::GrantWrite | Op::RevokeWrite | Op::Status | Op::Stop
        ));
        self.service();
        if self.pending.is_some() {
            return Outcome::Failed(Errno::Busy);
        }
        self.start(CORE, Abi::V11, Kind::Plain, Request::new(op))
    }

    /// Open tokens (all arenas).
    pub fn open_tokens(&self) -> usize {
        self.tokens.iter().flatten().count()
    }

    /// Arena death: its tokens are closed (in-flight work of that arena
    /// still completes; its result is dropped).
    pub fn arena_exit(&mut self, arena: Arena) {
        for entry in self.tokens.iter_mut().flatten() {
            if entry.arena == arena {
                entry.closing = true;
            }
        }
        if let Some(pending) = &mut self.pending {
            if pending.arena == arena && !matches!(pending.kind, Kind::Internal(_)) {
                pending.arena = Arena::MAX; // orphaned: completed, not reported
            }
        }
        self.service();
    }

    /// Housekeeping step (the Core calls it on every dispatch and from its
    /// timer): reaps an orphaned or internal completion and issues pending
    /// arena-exit closes.
    pub fn service(&mut self) {
        if let Some(pending) = self.pending {
            if pending.arena == Arena::MAX || matches!(pending.kind, Kind::Internal(_)) {
                if let Some(reply) = self.exchange.try_finish() {
                    self.pending = None;
                    self.complete(pending, reply.result, &reply.data, &mut []);
                } else {
                    return;
                }
            } else {
                return;
            }
        }
        let closing = self
            .tokens
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.closing));
        if let Some(index) = closing {
            let handle = self.tokens[index]
                .map(|entry| entry.handle)
                .unwrap_or_else(|| unreachable!());
            let request = Request::new(Op::Close { handle });
            let _ = self.start(Arena::MAX, Abi::V11, Kind::Internal(index), request);
        }
    }

    fn start(&mut self, arena: Arena, abi: Abi, kind: Kind, request: Request<P, N>) -> Outcome {
        self.next_ticket = self.next_ticket.wrapping_add(1);
        if self.exchange.try_start(self.next_ticket, request).is_err() {
            return Outcome::Failed(Errno::Busy);
        }
        self.next_completion = self.next_completion.wrapping_add(1);
        self.pending = Some(Pending {
            completion: self.next_completion,
            arena,
            abi,
            ticket: self.next_ticket,
            kind,
        });
        Outcome::Continue(self.next_completion)
    }

    fn token(&self, arena: Arena, token: u64) -> Option<(usize, Handle)> {
        self.tokens
            .iter()
            .enumerate()
            .find_map(|(index, entry)| match entry {
                Some(entry) if entry.token == token && entry.arena == arena && !entry.closing => {
                    Some((index, entry.handle))
                }
                _ => None,
            })
    }

    /// One VFS call from `arena`. `output` is the caller's output buffer for
    /// this call (READ data, READDIR name), borrowed only for the call.
    pub fn dispatch(&mut self, arena: Arena, op: VfsOp<'_>, output: &mut [u8]) -> Outcome {
        let abi = op.abi();
        if let VfsOp::Poll { completion } = op {
            return self.poll(arena, completion, output);
        }
        match op {
            VfsOp::Discover => return Outcome::Done(Answer::Version([1, 0])),
            VfsOp::Features => return Outcome::Done(Answer::Version([1, 1])),
            _ => {}
        }
        self.service();
        if self.pending.is_some() {
            return Outcome::Failed(Errno::Busy);
        }
        let fail = |errno: Errno| {
            Outcome::Failed(if abi == Abi::V10 {
                errno.downgrade()
            } else {
                errno
            })
        };
        let with_token = |front: &Self, token: u64| front.token(arena, token).ok_or(());
        let mut request: Request<P, N>;
        let mut kind = Kind::Plain;
        match op {
            VfsOp::Open { path } => {
                if self.tokens.iter().all(Option::is_some) {
                    return fail(Errno::NoResource);
                }
                request = Request::new(Op::Open);
                if !request.path.set(path) {
                    return fail(Errno::Invalid);
                }
                kind = Kind::Opens;
            }
            VfsOp::Create { path, data } => {
                if self.tokens.iter().all(Option::is_some) {
                    return fail(Errno::NoResource);
                }
                request = Request::new(Op::Create);
                if !request.path.set(path) || !request.data.set(data) {
                    return fail(Errno::Invalid);
                }
                kind = Kind::Opens;
            }
            VfsOp::Read { token, len } => {
                let Ok((_, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Read { handle, len });
                kind = Kind::Read;
            }
            VfsOp::Seek { token, position } => {
                let Ok((_, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Seek { handle, position });
            }
            VfsOp::Close { token } => {
                let Ok((index, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Close { handle });
                kind = Kind::Close(index);
            }
            VfsOp::ReadDir { path, index } => {
                request = Request::new(Op::ListDir { skip: index });
                if !request.path.set(path) {
                    return fail(Errno::Invalid);
                }
                kind = Kind::ReadDir;
            }
            VfsOp::Write { token, data } => {
                let Ok((_, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Write { handle });
                if !request.data.set(data) {
                    return fail(Errno::TooLarge);
                }
            }
            VfsOp::Truncate { token, size } => {
                let Ok((_, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Truncate { handle, size });
            }
            VfsOp::Sync { token } => {
                let Ok((_, handle)) = with_token(self, token) else {
                    return fail(Errno::Stale);
                };
                request = Request::new(Op::Sync { handle });
            }
            VfsOp::Mkdir { path } | VfsOp::Remove { path } => {
                request = Request::new(if matches!(op, VfsOp::Mkdir { .. }) {
                    Op::Mkdir
                } else {
                    Op::Remove
                });
                if !request.path.set(path) {
                    return fail(Errno::Invalid);
                }
            }
            VfsOp::Rename { old, new } => {
                request = Request::new(Op::Rename);
                if !request.path.set(old) || !request.data.set(new) {
                    return fail(Errno::Invalid);
                }
            }
            VfsOp::Discover | VfsOp::Features | VfsOp::Poll { .. } => unreachable!(),
        }
        self.start(arena, abi, kind, request)
    }

    fn poll(&mut self, arena: Arena, completion: u32, output: &mut [u8]) -> Outcome {
        let Some(pending) = self.pending else {
            return Outcome::Failed(Errno::Invalid);
        };
        if pending.completion != completion || pending.arena != arena {
            return Outcome::Failed(Errno::Invalid);
        }
        let Some(reply) = self.exchange.try_finish() else {
            return Outcome::Continue(completion);
        };
        debug_assert_eq!(reply.ticket, pending.ticket);
        self.pending = None;
        let outcome = self.complete(pending, reply.result, &reply.data, output);
        self.service();
        outcome
    }

    fn complete(
        &mut self,
        pending: Pending,
        result: Result<Value, ServerError>,
        data: &Buf<N>,
        output: &mut [u8],
    ) -> Outcome {
        if let Err(ServerError::Fs(RwError::Indeterminate | RwError::Poisoned)) = result {
            // The server poisoned and remounts read-only: every server
            // handle is gone, so every token of this volume is invalid.
            self.tokens = [None; MAX_TOKENS];
            self.remounts += 1;
        }
        match pending.kind {
            Kind::Close(index) | Kind::Internal(index) => {
                // The token is gone whatever the server answered (a stale
                // handle was already closed by a remount).
                self.tokens[index] = None;
            }
            _ => {}
        }
        if let Err(ServerError::StaleHandle) = result {
            // Remount invalidated it: drop every token whose handle is
            // stale (all of them, after a remount).
            self.tokens = [None; MAX_TOKENS];
        }
        let value = match result {
            Ok(value) => value,
            Err(error) => return Outcome::Failed(map_error(error, pending.abi)),
        };
        match (pending.kind, value) {
            (Kind::Opens, Value::Handle(handle)) => {
                if pending.arena == Arena::MAX {
                    // Its arena died meanwhile: close the orphan.
                    if let Some(slot) = self.tokens.iter().position(Option::is_none) {
                        self.tokens[slot] = Some(TokenEntry {
                            token: u64::MAX,
                            arena: Arena::MAX,
                            handle,
                            closing: true,
                        });
                    }
                    return Outcome::Done(Answer::Unit);
                }
                let Some(slot) = self.tokens.iter().position(Option::is_none) else {
                    return Outcome::Failed(Errno::NoResource);
                };
                self.next_token += 1;
                self.tokens[slot] = Some(TokenEntry {
                    token: self.next_token,
                    arena: pending.arena,
                    handle,
                    closing: false,
                });
                Outcome::Done(Answer::Token(self.next_token))
            }
            (Kind::Read, Value::Count(count)) => {
                let bytes = data.as_slice();
                let len = bytes.len().min(output.len());
                output[..len].copy_from_slice(&bytes[..len]);
                Outcome::Done(Answer::Count(count.min(len as u32)))
            }
            (Kind::ReadDir, Value::Entry(entry)) => {
                let bytes = data.as_slice();
                let len = bytes.len().min(output.len());
                output[..len].copy_from_slice(&bytes[..len]);
                Outcome::Done(Answer::Entry(entry))
            }
            (_, Value::Count(count)) => Outcome::Done(Answer::Count(count)),
            _ => Outcome::Done(Answer::Unit),
        }
    }
}

// SPDX-License-Identifier: BSD-3-Clause
