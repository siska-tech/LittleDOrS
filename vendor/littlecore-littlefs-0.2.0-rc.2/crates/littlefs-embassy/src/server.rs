//! LFS-5 WP-05: the filesystem server task and its client.
//!
//! One volume is owned by one server future ([`serve`]). Clients talk to it
//! through [`Channels`]: one request slot, one reply slot, and a client lock.
//! All buffers are inline and fixed (`P` path bytes, `N` data bytes), so
//! there is no heap, and the memory is `size_of::<Channels>()` plus the
//! server future.
//!
//! **Cancellation contract.**
//!
//! - *Client side:* dropping a client call never cancels a filesystem
//!   operation. If the request was not yet taken, it was never sent.
//!   Otherwise the server finishes it and the reply is discarded: every
//!   reply carries its request's ticket, and a client skips stale tickets.
//!   A dropped call's effect is "completed or not started"; to find out
//!   which, a client re-reads the state (for example `size`).
//! - *Server side:* the server always drives a started operation to
//!   completion. If the server future itself is dropped mid-operation, the
//!   core's contract applies: the medium is at a power-cut boundary, and
//!   the next mount recovers it.
//!
//! **Recovery lifecycle** (owner decision 4):
//!
//! - It mounts read-only (the sync mount validation is the boot path,
//!   decision 3). Mutations are refused with [`ServerError::ReadOnly`]
//!   until [`Op::GrantWrite`].
//! - On `GrantWrite` it runs `mkconsistent` (legitimate move/orphan state
//!   only), then accepts mutations. `RevokeWrite` returns it to read-only.
//! - A device error poisons the volume. The server unmounts, remounts
//!   read-only (generation + 1; old handles become stale), and needs a new
//!   `GrantWrite`.
//! - A failed mount puts the server in [`Mode::Unavailable`]: it never
//!   formats or repairs. Only `Status` and `Stop` are served.
//!
//! The server holds no policy about *who* may write or *when* erase is
//! allowed. Those belong to the integration layer (the flash arbiter and
//! the IPC front end).

use core::ops::{Deref, DerefMut};
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex;
use littlecore_littlefs_core::streaming::rw::{
    mount_rw_async, AsyncNor, RwError, RwFile, RwFs, Workspace,
};
use littlecore_littlefs_core::streaming::{
    Error as ReadError, FileKindOrDirectory, Geometry, ReadDevice, MAX_OPEN_FILES,
};

/// Fixed inline byte buffer.
#[derive(Clone, Copy)]
pub struct Buf<const N: usize> {
    len: u16,
    bytes: [u8; N],
}

impl<const N: usize> Buf<N> {
    pub const fn new() -> Self {
        Self {
            len: 0,
            bytes: [0; N],
        }
    }
    /// `None` if `data` does not fit.
    pub fn from_slice(data: &[u8]) -> Option<Self> {
        let mut buf = Self::new();
        buf.set(data).then_some(buf)
    }
    pub fn set(&mut self, data: &[u8]) -> bool {
        if data.len() > N || data.len() > u16::MAX as usize {
            return false;
        }
        self.bytes[..data.len()].copy_from_slice(data);
        self.len = data.len() as u16;
        true
    }
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    /// Fills the buffer in place: `f` writes into the whole array and
    /// returns how many bytes are valid (no temporary copy on the stack).
    fn fill<E>(&mut self, f: impl FnOnce(&mut [u8; N]) -> Result<usize, E>) -> Result<usize, E> {
        let len = f(&mut self.bytes)?.min(N);
        self.len = len as u16;
        Ok(len)
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// A client-visible open file: slot plus a tag that is unique within the
/// server's lifetime. A handle survives nothing: not a remount, not a
/// close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    slot: u8,
    tag: u32,
}

#[cfg(test)]
impl Handle {
    pub(crate) fn for_test(slot: u8, tag: u32) -> Self {
        Self { slot, tag }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    ReadOnly,
    Write,
    /// Mount failed; nothing but `Status`/`Stop` is served (never formats).
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub mode: Mode,
    /// Mount generation: incremented by every (re)mount attempt.
    pub generation: u32,
    /// The error that caused the last remount or the failed mount.
    pub last_error: Option<RwError>,
    pub geometry: Geometry,
}

/// Operations. Paths go in the request's `path` buffer. `Write` and
/// `Create` data go in `data`. `Rename` puts the new path in `data`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Open,
    Create,
    Read {
        handle: Handle,
        len: u32,
    },
    Write {
        handle: Handle,
    },
    Seek {
        handle: Handle,
        position: u32,
    },
    Size {
        handle: Handle,
    },
    Truncate {
        handle: Handle,
        size: u32,
    },
    Sync {
        handle: Handle,
    },
    Close {
        handle: Handle,
    },
    Mkdir,
    Remove,
    Rename,
    /// The `skip`-th entry of the directory at `path` (stateless listing:
    /// no directory token survives between requests). The name is in the
    /// reply's data.
    ListDir {
        skip: u32,
    },
    GrantWrite,
    RevokeWrite,
    Status,
    /// Closes every handle, unmounts and makes [`serve`] return.
    Stop,
    /// LFS-6: opens `path` for a multiplexing front end. A file that is
    /// already open shares its core handle (D7): the server reference-counts
    /// handles, and the core file closes with the last one. `flags`:
    /// [`OPEN_CREATE`] creates an empty file if absent (a mutation),
    /// [`OPEN_EXCLUSIVE`] (with create) refuses an existing file,
    /// [`OPEN_TRUNCATE`] empties it (a mutation). Answers
    /// [`Value::Opened`].
    OpenEx {
        flags: u8,
    },
    /// Positional read: `len` bytes at `position`, independent of any other
    /// user of a shared handle.
    ReadAt {
        handle: Handle,
        position: u32,
        len: u32,
    },
    /// Positional write of `data` at `position`.
    WriteAt {
        handle: Handle,
        position: u32,
    },
    /// Read of `path` at `position` through a transient (or shared) core
    /// handle; no table slot is used.
    ReadPath {
        position: u32,
        len: u32,
    },
    /// Kind and size of `path`, as [`Value::Entry`] (`None`: absent).
    Stat,
}

/// [`Op::OpenEx`] flags.
pub const OPEN_CREATE: u8 = 1;
pub const OPEN_EXCLUSIVE: u8 = 2;
pub const OPEN_TRUNCATE: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Done,
    Handle(Handle),
    Count(u32),
    Entry(Option<(FileKindOrDirectory, u32)>),
    Status(Status),
    /// [`Op::OpenEx`]: the handle and the file's size.
    Opened(Handle, u32),
}

impl Value {
    /// The handle this answer gives its caller, which the caller must close.
    pub fn produced_handle(&self) -> Option<Handle> {
        match *self {
            Self::Handle(handle) | Self::Opened(handle, _) => Some(handle),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerError {
    Fs(RwError),
    /// Mutation without write permission.
    ReadOnly,
    /// Handle closed, or from an older mount generation.
    StaleHandle,
    /// All `MAX_OPEN_FILES` slots in use.
    TooManyOpen,
    /// Payload or name does not fit the inline buffers.
    TooLarge,
    /// Mount failed; see [`Status::last_error`].
    Unavailable,
}

pub struct Request<const P: usize, const N: usize> {
    pub(crate) ticket: u32,
    pub op: Op,
    pub path: Buf<P>,
    pub data: Buf<N>,
}

impl<const P: usize, const N: usize> Request<P, N> {
    pub const fn new(op: Op) -> Self {
        Self {
            ticket: 0,
            op,
            path: Buf::new(),
            data: Buf::new(),
        }
    }
}

pub struct Reply<const N: usize> {
    pub(crate) ticket: u32,
    pub result: Result<Value, ServerError>,
    pub data: Buf<N>,
}

impl<const N: usize> Reply<N> {
    /// The ticket of the request this reply answers.
    pub fn ticket(&self) -> u32 {
        self.ticket
    }
}

/// The fixed channel storage shared by the server and its clients.
pub struct Channels<M: RawMutex, const P: usize, const N: usize> {
    requests: Channel<M, Request<P, N>, 1>,
    replies: Channel<M, Reply<N>, 1>,
    client: Mutex<M, ClientState>,
}

/// Client-side state behind the client lock.
struct ClientState {
    ticket: u32,
    /// A handle the server opened for a call whose caller was dropped
    /// before the reply: nobody else can close it, so the next call does.
    orphan: Option<Handle>,
}

impl<M: RawMutex, const P: usize, const N: usize> Channels<M, P, N> {
    pub const fn new() -> Self {
        Self {
            requests: Channel::new(),
            replies: Channel::new(),
            client: Mutex::new(ClientState {
                ticket: 0,
                orphan: None,
            }),
        }
    }

    async fn exchange(
        state: &mut ClientState,
        channels: &Self,
        mut request: Request<P, N>,
    ) -> Reply<N> {
        state.ticket = state.ticket.wrapping_add(1);
        request.ticket = state.ticket;
        channels.requests.send(request).await;
        loop {
            let reply = channels.replies.receive().await;
            if reply.ticket == state.ticket {
                return reply;
            }
            if let Some(handle) = reply.result.ok().and_then(|v| v.produced_handle()) {
                state.orphan = Some(handle);
            }
        }
    }
}

/// The server side of a request/reply transport (HRI WP-05): [`Channels`]
/// or the single-slot [`Exchange`](crate::exchange::Exchange).
#[allow(async_fn_in_trait)]
///
/// LFS-6.1 WP-04: the server works on the request **in place**. `receive`
/// returns a [`Slot`](Transport::Slot) that derefs to the request; the
/// server consumes its input, writes the reply payload into the same
/// `data` buffer and hands the slot back with the result. A transport that
/// owns its message storage ([`Exchange`](crate::exchange::Exchange)) lends
/// it, so the server future holds a guard instead of a copy of the request.
pub trait Transport<const P: usize, const N: usize> {
    /// The server's view of one received request.
    type Slot<'a>: DerefMut<Target = Request<P, N>>
    where
        Self: 'a;
    /// Waits for the next request.
    async fn receive(&self) -> Self::Slot<'_>;
    /// Answers `slot` (its `data` is the reply payload) with `result`.
    async fn reply<'a>(&'a self, slot: Self::Slot<'a>, result: Result<Value, ServerError>);
}

/// A request received by value ([`Channels`]): the transport's
/// [`Slot`](Transport::Slot) when it has no storage to lend.
pub struct Owned<const P: usize, const N: usize>(Request<P, N>);

impl<const P: usize, const N: usize> Deref for Owned<P, N> {
    type Target = Request<P, N>;
    fn deref(&self) -> &Request<P, N> {
        &self.0
    }
}

impl<const P: usize, const N: usize> DerefMut for Owned<P, N> {
    fn deref_mut(&mut self) -> &mut Request<P, N> {
        &mut self.0
    }
}

/// The async client side of a transport: `call` sends one request and
/// waits for its reply (concurrent callers are serialised). The other
/// methods are typed wrappers over `call`. Cancel-safe in the sense of the
/// module contract.
#[allow(async_fn_in_trait)]
pub trait FsClient<const P: usize, const N: usize> {
    async fn call(&self, request: Request<P, N>) -> Reply<N>;

    async fn open(&self, path: &[u8]) -> Result<Handle, ServerError> {
        handle(simple(self, Op::Open, path, &[]).await?)
    }
    /// Create-exclusive with initial contents (at most `N` bytes; append the
    /// rest with [`write`](Self::write)).
    async fn create(&self, path: &[u8], data: &[u8]) -> Result<Handle, ServerError> {
        handle(simple(self, Op::Create, path, data).await?)
    }
    /// Reads up to `output.len()` bytes, in `N`-byte requests.
    async fn read(&self, file: Handle, output: &mut [u8]) -> Result<usize, ServerError> {
        let mut done = 0;
        while done < output.len() {
            let len = (output.len() - done).min(N) as u32;
            let reply = simple(self, Op::Read { handle: file, len }, &[], &[]).await?;
            let got = reply.data.as_slice();
            output[done..done + got.len()].copy_from_slice(got);
            done += got.len();
            if got.len() < len as usize {
                break;
            }
        }
        Ok(done)
    }
    /// Writes all of `input`, in `N`-byte requests (each a separate op).
    async fn write(&self, file: Handle, input: &[u8]) -> Result<usize, ServerError> {
        let mut done = 0;
        for chunk in input.chunks(N) {
            let reply = simple(self, Op::Write { handle: file }, &[], chunk).await?;
            done += count(&reply) as usize;
        }
        Ok(done)
    }
    async fn seek(&self, file: Handle, position: u32) -> Result<u32, ServerError> {
        Ok(count(
            &simple(
                self,
                Op::Seek {
                    handle: file,
                    position,
                },
                &[],
                &[],
            )
            .await?,
        ))
    }
    async fn size(&self, file: Handle) -> Result<u32, ServerError> {
        Ok(count(
            &simple(self, Op::Size { handle: file }, &[], &[]).await?,
        ))
    }
    async fn truncate(&self, file: Handle, size: u32) -> Result<(), ServerError> {
        simple(self, Op::Truncate { handle: file, size }, &[], &[])
            .await
            .map(drop)
    }
    async fn sync(&self, file: Handle) -> Result<(), ServerError> {
        simple(self, Op::Sync { handle: file }, &[], &[])
            .await
            .map(drop)
    }
    async fn close(&self, file: Handle) -> Result<(), ServerError> {
        simple(self, Op::Close { handle: file }, &[], &[])
            .await
            .map(drop)
    }
    async fn mkdir(&self, path: &[u8]) -> Result<(), ServerError> {
        simple(self, Op::Mkdir, path, &[]).await.map(drop)
    }
    async fn remove(&self, path: &[u8]) -> Result<(), ServerError> {
        simple(self, Op::Remove, path, &[]).await.map(drop)
    }
    async fn rename(&self, old: &[u8], new: &[u8]) -> Result<(), ServerError> {
        if new.len() > P {
            return Err(ServerError::TooLarge);
        }
        simple(self, Op::Rename, old, new).await.map(drop)
    }
    /// The `skip`-th entry of `path`: kind, size, and the name copied into
    /// `name` (returns its length).
    async fn list_dir(
        &self,
        path: &[u8],
        skip: u32,
        name: &mut [u8],
    ) -> Result<Option<(FileKindOrDirectory, u32, usize)>, ServerError> {
        let reply = simple(self, Op::ListDir { skip }, path, &[]).await?;
        let Ok(Value::Entry(entry)) = reply.result else {
            return Ok(None);
        };
        Ok(entry.map(|(kind, size)| {
            let src = reply.data.as_slice();
            let len = src.len().min(name.len());
            name[..len].copy_from_slice(&src[..len]);
            (kind, size, src.len())
        }))
    }
    async fn grant_write(&self) -> Result<(), ServerError> {
        simple(self, Op::GrantWrite, &[], &[]).await.map(drop)
    }
    async fn revoke_write(&self) -> Result<(), ServerError> {
        simple(self, Op::RevokeWrite, &[], &[]).await.map(drop)
    }
    async fn status(&self) -> Status {
        match self.call(Request::new(Op::Status)).await.result {
            Ok(Value::Status(status)) => status,
            _ => unreachable!("Status always answers"),
        }
    }
    async fn stop(&self) {
        let _ = self.call(Request::new(Op::Stop)).await;
    }
}

async fn simple<C: FsClient<P, N> + ?Sized, const P: usize, const N: usize>(
    client: &C,
    op: Op,
    path: &[u8],
    data: &[u8],
) -> Result<Reply<N>, ServerError> {
    let mut request = Request::new(op);
    if !request.path.set(path) || !request.data.set(data) {
        return Err(ServerError::TooLarge);
    }
    let reply = client.call(request).await;
    reply.result.map(|_| reply)
}

impl<M: RawMutex, const P: usize, const N: usize> FsClient<P, N> for Channels<M, P, N> {
    /// Sends one request and waits for its reply. Concurrent callers are
    /// serialised. Cancel-safe in the sense of the module contract.
    ///
    /// A stale reply (from a dropped earlier call) that carries a handle is
    /// remembered, and the handle is closed by the next call before its own
    /// request, so a dropped `open`/`create` never leaks a server slot.
    async fn call(&self, request: Request<P, N>) -> Reply<N> {
        let mut state = self.client.lock().await;
        if let Some(handle) = state.orphan {
            // Cleared only once the close is answered: a drop in between
            // retries it (a repeated close answers `StaleHandle`, harmless).
            Self::exchange(&mut state, self, Request::new(Op::Close { handle })).await;
            state.orphan = None;
        }
        Self::exchange(&mut state, self, request).await
    }
}

impl<M: RawMutex, const P: usize, const N: usize> Transport<P, N> for Channels<M, P, N> {
    type Slot<'a>
        = Owned<P, N>
    where
        Self: 'a;

    async fn receive(&self) -> Owned<P, N> {
        Owned(self.requests.receive().await)
    }
    async fn reply(&self, slot: Owned<P, N>, result: Result<Value, ServerError>) {
        let Owned(request) = slot;
        self.replies
            .send(Reply {
                ticket: request.ticket,
                result,
                data: request.data,
            })
            .await
    }
}

impl<M: RawMutex, const P: usize, const N: usize> Default for Channels<M, P, N> {
    fn default() -> Self {
        Self::new()
    }
}

fn handle<const N: usize>(reply: Reply<N>) -> Result<Handle, ServerError> {
    match reply.result {
        Ok(Value::Handle(handle)) => Ok(handle),
        Ok(_) => unreachable!("open/create answer a handle"),
        Err(error) => Err(error),
    }
}

fn count<const N: usize>(reply: &Reply<N>) -> u32 {
    match reply.result {
        Ok(Value::Count(count)) => count,
        _ => 0,
    }
}

/// Lends a device to one mount, so a failed mount or an unmount never
/// loses it.
struct ByRef<'a, D>(&'a mut D);

impl<D: ReadDevice> ReadDevice for ByRef<'_, D> {
    type Error = D::Error;
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), D::Error> {
        self.0.read(block, offset, output)
    }
}

impl<D: AsyncNor> AsyncNor for ByRef<'_, D> {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        self.0.has_complete_c_v2_11_3_history()
    }
    fn has_session_bounded_history(&self) -> bool {
        self.0.has_session_bounded_history()
    }
    fn geometry(&self) -> Geometry {
        self.0.geometry()
    }
    fn program_size(&self) -> u32 {
        self.0.program_size()
    }
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, D::Error> {
        self.0.page_was_attempted(block, offset)
    }
    async fn program(&mut self, block: u32, offset: u32, page: &[u8; 256]) -> Result<(), D::Error> {
        self.0.program(block, offset, page).await
    }
    async fn erase(&mut self, block: u32) -> Result<(), D::Error> {
        self.0.erase(block).await
    }
    async fn barrier(&mut self) -> Result<(), D::Error> {
        self.0.barrier().await
    }
    async fn checkpoint(&mut self) {
        self.0.checkpoint().await
    }
}

enum Exit {
    Stop,
    Remount,
}

struct State {
    mode: Mode,
    generation: u32,
    next_tag: u32,
    last_error: Option<RwError>,
    geometry: Geometry,
}

impl State {
    fn status(&self) -> Status {
        Status {
            mode: self.mode,
            generation: self.generation,
            last_error: self.last_error,
            geometry: self.geometry,
        }
    }
}

/// Serves one volume until [`Op::Stop`]; returns the device.
///
/// `CACHE` is the core's read cache size (128 or 256). Spawn the returned
/// future as the volume's task on any executor.
pub async fn serve<
    D: AsyncNor,
    T: Transport<P, N>,
    const CACHE: usize,
    const P: usize,
    const N: usize,
>(
    mut device: D,
    workspace: &mut Workspace,
    channels: &T,
) -> D {
    let mut state = State {
        mode: Mode::ReadOnly,
        generation: 0,
        next_tag: 0,
        last_error: None,
        geometry: device.geometry(),
    };
    loop {
        state.generation = state.generation.wrapping_add(1);
        state.mode = Mode::ReadOnly;
        let exit = mount_rw_async::<_, CACHE, _>(ByRef(&mut device), workspace, async |fs| {
            session(fs, channels, &mut state).await
        })
        .await;
        match exit {
            Ok(Exit::Stop) => return device,
            Ok(Exit::Remount) => continue,
            Err(error) => {
                state.mode = Mode::Unavailable;
                state.last_error = Some(error);
                unavailable(channels, &state).await;
                return device;
            }
        }
    }
}

/// Mount failed: answer `Status`, refuse everything else, return on `Stop`.
async fn unavailable<T: Transport<P, N>, const P: usize, const N: usize>(
    channels: &T,
    state: &State,
) {
    loop {
        let mut request = channels.receive().await;
        let (result, stop) = match request.op {
            Op::Status => (Ok(Value::Status(state.status())), false),
            Op::Stop => (Ok(Value::Done), true),
            _ => (Err(ServerError::Unavailable), false),
        };
        request.data.len = 0;
        channels.reply(request, result).await;
        if stop {
            return;
        }
    }
}

type Table<'id> = [Option<(RwFile<'id>, u32)>; MAX_OPEN_FILES];

async fn session<
    'id,
    D: AsyncNor,
    T: Transport<P, N>,
    const CACHE: usize,
    const P: usize,
    const N: usize,
>(
    fs: &mut RwFs<'id, '_, D, CACHE>,
    channels: &T,
    state: &mut State,
) -> Exit {
    let mut table: Table<'id> = [None; MAX_OPEN_FILES];
    loop {
        let mut request = channels.receive().await;
        // LFS-4.6C: the reply's data is the request's own buffer (input
        // consumed first, output written in place): no second N-byte buffer
        // lives in the task future across the operation.
        let result = execute(fs, &mut table, state, &mut *request).await;
        if !returns_data(request.op) {
            request.data.len = 0;
        }
        let stop = matches!(request.op, Op::Stop) && result.is_ok();
        let poisoned = matches!(
            result,
            Err(ServerError::Fs(RwError::Indeterminate | RwError::Poisoned))
        );
        if poisoned {
            if let Err(ServerError::Fs(error)) = result {
                state.last_error = Some(error);
            }
        }
        channels.reply(request, result).await;
        if stop {
            return Exit::Stop;
        }
        if poisoned {
            // Poisoning cleared the core's handles, so unmount succeeds.
            let _ = fs.unmount();
            return Exit::Remount;
        }
    }
}

/// Operations whose reply data is output (never echoed input).
fn returns_data(op: Op) -> bool {
    matches!(
        op,
        Op::Read { .. } | Op::ListDir { .. } | Op::ReadAt { .. } | Op::ReadPath { .. }
    )
}

fn file<'id>(table: &Table<'id>, handle: Handle) -> Result<RwFile<'id>, ServerError> {
    match table.get(handle.slot as usize).copied().flatten() {
        Some((file, tag)) if tag == handle.tag => Ok(file),
        _ => Err(ServerError::StaleHandle),
    }
}

fn insert<'id>(
    table: &mut Table<'id>,
    state: &mut State,
    file: RwFile<'id>,
) -> Result<Value, ServerError> {
    let slot = table
        .iter()
        .position(Option::is_none)
        .ok_or(ServerError::TooManyOpen)?;
    state.next_tag = state.next_tag.wrapping_add(1);
    table[slot] = Some((file, state.next_tag));
    Ok(Value::Handle(Handle {
        slot: slot as u8,
        tag: state.next_tag,
    }))
}

async fn execute<'id, D: AsyncNor, const CACHE: usize, const P: usize, const N: usize>(
    fs: &mut RwFs<'id, '_, D, CACHE>,
    table: &mut Table<'id>,
    state: &mut State,
    request: &mut Request<P, N>,
) -> Result<Value, ServerError> {
    let Request { op, path, data, .. } = request;
    let (op, path) = (*op, path.as_slice());
    if returns_data(op) || op == Op::Stat {
        data.len = 0; // output-only: never echo request bytes back
    }
    let input = data.as_slice();
    let writes = match op {
        Op::Create
        | Op::Write { .. }
        | Op::WriteAt { .. }
        | Op::Truncate { .. }
        | Op::Sync { .. }
        | Op::Mkdir
        | Op::Remove
        | Op::Rename => true,
        Op::OpenEx { flags } => flags & (OPEN_CREATE | OPEN_TRUNCATE) != 0,
        _ => false,
    };
    if writes && state.mode != Mode::Write {
        return Err(ServerError::ReadOnly);
    }
    let fs_error = ServerError::Fs;
    match op {
        Op::Open => {
            if table.iter().all(Option::is_some) {
                return Err(ServerError::TooManyOpen);
            }
            let file = fs.open(path).map_err(fs_error)?;
            insert(table, state, file)
        }
        Op::Create => {
            if table.iter().all(Option::is_some) {
                return Err(ServerError::TooManyOpen);
            }
            let file = fs.create_async(path, input).await.map_err(fs_error)?;
            insert(table, state, file)
        }
        Op::Read { handle, len } => {
            let file = file(table, handle)?;
            let len = (len as usize).min(N);
            let read = data
                .fill(|bytes| fs.read(file, &mut bytes[..len]))
                .map_err(fs_error)?;
            Ok(Value::Count(read as u32))
        }
        Op::Write { handle } => {
            let file = file(table, handle)?;
            let wrote = fs.write_async(file, input).await.map_err(fs_error)?;
            Ok(Value::Count(wrote as u32))
        }
        Op::Seek { handle, position } => {
            let file = file(table, handle)?;
            Ok(Value::Count(fs.seek(file, position).map_err(fs_error)?))
        }
        Op::Size { handle } => Ok(Value::Count(
            fs.size(file(table, handle)?).map_err(fs_error)?,
        )),
        Op::Truncate { handle, size } => {
            let file = file(table, handle)?;
            fs.truncate_async(file, size).await.map_err(fs_error)?;
            Ok(Value::Done)
        }
        Op::Sync { handle } => {
            fs.sync_async(file(table, handle)?)
                .await
                .map_err(fs_error)?;
            Ok(Value::Done)
        }
        Op::Close { handle } => {
            let token = file(table, handle)?;
            table[handle.slot as usize] = None;
            // A shared core handle closes with its last server handle.
            if !table.iter().flatten().any(|(other, _)| *other == token) {
                fs.close_async(token).await.map_err(fs_error)?;
            }
            Ok(Value::Done)
        }
        Op::OpenEx { flags } => {
            if table.iter().all(Option::is_some) {
                return Err(ServerError::TooManyOpen);
            }
            let (token, shared, created) = match fs.open_shared(path) {
                Ok((token, shared)) => (token, shared, false),
                Err(RwError::Read(ReadError::NotFound)) if flags & OPEN_CREATE != 0 => (
                    fs.create_async(path, &[]).await.map_err(fs_error)?,
                    false,
                    true,
                ),
                Err(error) => return Err(fs_error(error)),
            };
            let refused = if flags & OPEN_CREATE != 0 && flags & OPEN_EXCLUSIVE != 0 && !created {
                // Exclusive: only a file this request created is acceptable.
                Some(RwError::EntryExists)
            } else {
                None
            };
            let result = match refused {
                Some(error) => Err(error),
                None if flags & OPEN_TRUNCATE != 0 && !created => fs.truncate_async(token, 0).await,
                None => Ok(()),
            };
            if let Err(error) = result {
                if !shared {
                    // Never leak the core handle of a refused open.
                    fs.close_async(token).await.map_err(fs_error)?;
                }
                return Err(fs_error(error));
            }
            let size = fs.size(token).map_err(fs_error)?;
            match insert(table, state, token)? {
                Value::Handle(handle) => Ok(Value::Opened(handle, size)),
                _ => unreachable!("insert answers a handle"),
            }
        }
        Op::ReadAt {
            handle,
            position,
            len,
        } => {
            let file = file(table, handle)?;
            fs.seek(file, position).map_err(fs_error)?;
            let len = (len as usize).min(N);
            let read = data
                .fill(|bytes| fs.read(file, &mut bytes[..len]))
                .map_err(fs_error)?;
            Ok(Value::Count(read as u32))
        }
        Op::WriteAt { handle, position } => {
            let file = file(table, handle)?;
            fs.seek(file, position).map_err(fs_error)?;
            let wrote = fs.write_async(file, input).await.map_err(fs_error)?;
            Ok(Value::Count(wrote as u32))
        }
        Op::ReadPath { position, len } => {
            let (token, shared) = fs.open_shared(path).map_err(fs_error)?;
            let len = (len as usize).min(N);
            let read = match fs.seek(token, position) {
                Ok(_) => data.fill(|bytes| fs.read(token, &mut bytes[..len])),
                Err(error) => Err(error),
            };
            if !shared {
                fs.close_async(token).await.map_err(fs_error)?;
            }
            Ok(Value::Count(read.map_err(fs_error)? as u32))
        }
        Op::Stat => stat(fs, path, data).map_err(fs_error),
        Op::Mkdir => {
            fs.mkdir_async(path).await.map_err(fs_error)?;
            Ok(Value::Done)
        }
        Op::Remove => {
            fs.remove_async(path).await.map_err(fs_error)?;
            Ok(Value::Done)
        }
        Op::Rename => {
            fs.rename_async(path, input).await.map_err(fs_error)?;
            Ok(Value::Done)
        }
        Op::ListDir { skip } => {
            let directory = fs.open_dir(path).map_err(fs_error)?;
            let mut result = Ok(Value::Entry(None));
            for index in 0..=skip {
                let mut found = None;
                // The name lands directly in the reply buffer.
                let read = data.fill(|bytes| {
                    let entry = fs.read_dir(directory, bytes)?;
                    found = entry;
                    Ok(entry.map_or(0, |entry| entry.name_len as usize))
                });
                match read.map(|_| found) {
                    Ok(Some(entry)) if index == skip => {
                        result = Ok(Value::Entry(Some((entry.kind, entry.size))));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(error) => {
                        result = Err(fs_error(error));
                        break;
                    }
                }
            }
            fs.close_dir(directory).map_err(fs_error)?;
            result
        }
        Op::GrantWrite => {
            if state.mode != Mode::Write {
                // Decision 4: recover legitimate move/orphan state, nothing
                // else, and only once write permission exists.
                fs.mkconsistent_async().await.map_err(fs_error)?;
                state.mode = Mode::Write;
            }
            Ok(Value::Done)
        }
        Op::RevokeWrite => {
            state.mode = Mode::ReadOnly;
            Ok(Value::Done)
        }
        Op::Status => Ok(Value::Status(state.status())),
        Op::Stop => {
            for index in 0..table.len() {
                if let Some((token, _)) = table[index].take() {
                    // Shared core handles close once, with their last entry.
                    if !table.iter().flatten().any(|(other, _)| *other == token) {
                        fs.close_async(token).await.map_err(fs_error)?;
                    }
                }
            }
            fs.unmount().map_err(fs_error)?;
            Ok(Value::Done)
        }
    }
}

/// [`Op::Stat`]: looks `path` up in its parent's listing. `data` is the
/// name scratch buffer (cleared by the caller before the reply).
fn stat<'id, D: AsyncNor, const CACHE: usize, const N: usize>(
    fs: &mut RwFs<'id, '_, D, CACHE>,
    path: &[u8],
    data: &mut Buf<N>,
) -> Result<Value, RwError> {
    let trimmed = path.strip_suffix(b"/").unwrap_or(path);
    let Some(split) = trimmed.iter().rposition(|byte| *byte == b'/') else {
        if trimmed.is_empty() {
            return Ok(Value::Entry(Some((FileKindOrDirectory::Directory, 0))));
        }
        return stat_in(fs, b"", trimmed, data);
    };
    let (parent, name) = (&trimmed[..split], &trimmed[split + 1..]);
    if name.is_empty() {
        return Ok(Value::Entry(Some((FileKindOrDirectory::Directory, 0))));
    }
    let parent = if parent.is_empty() { &b"/"[..] } else { parent };
    stat_in(fs, parent, name, data)
}

fn stat_in<'id, D: AsyncNor, const CACHE: usize, const N: usize>(
    fs: &mut RwFs<'id, '_, D, CACHE>,
    parent: &[u8],
    name: &[u8],
    data: &mut Buf<N>,
) -> Result<Value, RwError> {
    let directory = fs.open_dir(parent)?;
    let mut result = Ok(Value::Entry(None));
    loop {
        let mut found = None;
        let read = data.fill(|bytes| {
            let entry = fs.read_dir(directory, bytes)?;
            found = entry;
            Ok(entry.map_or(0, |entry| entry.name_len as usize))
        });
        match read.map(|_| found) {
            Ok(Some(entry)) if data.as_slice() == name => {
                if !matches!(entry.kind, FileKindOrDirectory::Superblock) {
                    result = Ok(Value::Entry(Some((entry.kind, entry.size))));
                }
                break;
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(error) => {
                result = Err(error);
                break;
            }
        }
    }
    fs.close_dir(directory)?;
    result
}

// SPDX-License-Identifier: BSD-3-Clause
