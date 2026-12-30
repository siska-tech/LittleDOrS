use super::*;
use core::marker::PhantomData;

const PAGE: usize = 256;
const BLOCK: usize = 4096;
const INLINE_MAX: u32 = 128;
const WINDOW: u32 = 256;
/// The pinned mount profile's `block_cycles` (oracle C 52); the writer only
/// mounts images formatted with this value, so the C revision alignment
/// stride `(block_cycles + 1) | 1` is fixed here.
const BLOCK_CYCLES: u32 = 500;
/// CMP-08: relocations one operation may perform (C `orphaningcommit`
/// cascade). Each entry maps a retired pair to its replacement so the
/// operation re-resolves the pairs it holds; when the log is full a tired
/// pair compacts in place instead (C's tired-but-NOSPC fallback, 2111-2113).
const RELOC_LOG: usize = 4;
/// C's split-search fit bound (lfs.c 2163-2168):
/// `min(metadata_max - 40, alignup(metadata_max / 2, prog_size))`
/// = 2048 at the frozen geometry (`metadata_max` unset = block size).
const HALF_FIT: u32 = {
    let aligned = (BLOCK / 2).div_ceil(PAGE) * PAGE;
    let slack = BLOCK - 40;
    if aligned < slack {
        aligned as u32
    } else {
        slack as u32
    }
};
const INVALID_MATCH: u32 = 0x8000_0000;
const MATCH_ID: u32 = 0x000f_fc00;

type Brand<'id> = PhantomData<fn(&'id ()) -> &'id ()>;

/// A folded `CREATE` (`FoldOp::Insert` unpacked): insertion id, name type,
/// name, struct type, struct payload.
type FoldInsert<'a> = (usize, u32, &'a [u8], u32, &'a [u8]);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RwError {
    Read(Error),
    UnsupportedProfile,
    UnsupportedTag(u16),
    AppendUnavailable,
    UnsupportedOperation,
    NoSpace,
    EntryExists,
    /// The C `LFS_ERR_NOTEMPTY` refusal: `rmdir` on a directory that still
    /// holds entries (or continues in a hard-tail segment).
    DirectoryNotEmpty,
    Busy,
    InvalidHandle,
    FileTooLarge,
    Indeterminate,
    Poisoned,
}

impl From<Error> for RwError {
    fn from(error: Error) -> Self {
        Self::Read(error)
    }
}

/// The implementation owns an exclusive lease over a disposable NOR volume.
/// Program attempts, even failed or unchanged attempts, are recorded before
/// their effects. Successful erasure resets that block's history. A successful
/// barrier makes all prior changes durable. Reads observe successful programs
/// and erases immediately, including before the durability barrier.
/// No callback may re-enter the filesystem.
pub trait VirtualNor: ReadDevice {
    fn has_complete_c_v2_11_3_history(&self) -> bool;
    /// The bounded session-history profile (real NOR, design LFS-5 §16):
    /// `page_was_attempted` is exact only for blocks erased in the current
    /// power session and answers `true` for every page whose history is
    /// unknown (typically from a [`SessionHistory`] table). Mount accepts a
    /// device that declares either this or complete history.
    fn has_session_bounded_history(&self) -> bool {
        false
    }
    fn geometry(&self) -> Geometry;
    fn program_size(&self) -> u32;
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, Self::Error>;
    fn program(&mut self, block: u32, offset: u32, page: &[u8; PAGE]) -> Result<(), Self::Error>;
    fn erase(&mut self, block: u32) -> Result<(), Self::Error>;
    fn barrier(&mut self) -> Result<(), Self::Error>;
}

/// LFS-5: the medium-mutating device contract with asynchronous completion.
///
/// Same semantics as [`VirtualNor`] (attempt recorded before effect, erase
/// resets history, barrier makes prior effects durable, reads observe
/// effects immediately, no callback re-enters the filesystem). Reads stay
/// synchronous through [`ReadDevice`]. A future returned by `program`,
/// `erase` or `barrier` may return `Pending` any number of times; the
/// filesystem awaits it before issuing the next medium operation, so at
/// most one medium operation is outstanding per volume.
///
/// Dropping an operation future at an await point leaves the medium exactly
/// as a power cut at that callback would; the filesystem instance is then
/// poisoned (see [`RwFs::create_async`]).
///
/// `checkpoint` is the cooperative yield point the writer awaits inside
/// long CPU/read-only loops; the default never yields.
///
/// Every [`VirtualNor`] is an `AsyncNor` whose futures are ready on their
/// first poll; that is how the synchronous API drives the same code.
/// The trait does not require `Send` futures: a volume is owned by one
/// task on one executor.
#[allow(async_fn_in_trait)]
pub trait AsyncNor: ReadDevice {
    fn has_complete_c_v2_11_3_history(&self) -> bool;
    /// See [`VirtualNor::has_session_bounded_history`]. A wrapper device
    /// must forward it.
    fn has_session_bounded_history(&self) -> bool {
        false
    }
    fn geometry(&self) -> Geometry;
    fn program_size(&self) -> u32;
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, Self::Error>;
    async fn program(
        &mut self,
        block: u32,
        offset: u32,
        page: &[u8; PAGE],
    ) -> Result<(), Self::Error>;
    async fn erase(&mut self, block: u32) -> Result<(), Self::Error>;
    async fn barrier(&mut self) -> Result<(), Self::Error>;
    async fn checkpoint(&mut self) {}
}

impl<T: VirtualNor> AsyncNor for T {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        VirtualNor::has_complete_c_v2_11_3_history(self)
    }
    fn has_session_bounded_history(&self) -> bool {
        VirtualNor::has_session_bounded_history(self)
    }
    fn geometry(&self) -> Geometry {
        VirtualNor::geometry(self)
    }
    fn program_size(&self) -> u32 {
        VirtualNor::program_size(self)
    }
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, Self::Error> {
        VirtualNor::page_was_attempted(self, block, offset)
    }
    async fn program(
        &mut self,
        block: u32,
        offset: u32,
        page: &[u8; PAGE],
    ) -> Result<(), Self::Error> {
        VirtualNor::program(self, block, offset, page)
    }
    async fn erase(&mut self, block: u32) -> Result<(), Self::Error> {
        VirtualNor::erase(self, block)
    }
    async fn barrier(&mut self) -> Result<(), Self::Error> {
        VirtualNor::barrier(self)
    }
}

/// Pages of one block (the frozen geometry: 4096 / 256 = 16), one bit each
/// in a [`SessionHistory`] entry.
const PAGES_PER_BLOCK: usize = BLOCK / PAGE;

/// WP-03: deferred per-slot errors of `insert_slot_batch`.
const SLOT_CORRUPT: u8 = 1;
const SLOT_OUT_OF_RANGE: u8 = 2;

/// WP-02 (PERF-01): tags per cooperative checkpoint in `fold_size`.
const FOLD_STRIDE: u32 = 8;

/// Bounded program-attempt history for a medium whose history does **not**
/// survive a reset, such as a physical QSPI NOR (hardware-readiness sprint
/// WP-01; design LFS-5 §16 "session-erased table").
///
/// The table remembers up to `N` blocks erased **in the current power
/// session**, each with one attempted-bit per program page. It answers
/// [`page_was_attempted`](Self::page_was_attempted) exactly for those blocks
/// and `true` ("unknown ⇒ attempted") for every other block. A device that
/// answers from this table declares
/// [`VirtualNor::has_session_bounded_history`] (or the [`AsyncNor`] twin).
///
/// The writer consults history only to append a commit to an existing
/// metadata block. An unknown page refuses the append, and the writer
/// compacts into the pair's other half, which it erases first (and so
/// enters the table). Data blocks and compaction targets are always erased
/// in the same session before they are programmed. A table miss, an
/// eviction or a lost table therefore costs one extra compaction, never
/// safety. An all-`0xff` read is never taken as proof of an unprogrammed
/// page.
///
/// Memory is fixed: `N × (4 + 2)` bytes plus a cursor, independent of the
/// medium's size. Replacement is first-in first-out by erase completion.
///
/// Contract for the device that owns the table:
///
/// - call [`erase_started`](Self::erase_started) before issuing an erase
///   and [`erase_completed`](Self::erase_completed) only after it completed
///   successfully (a failed or interrupted erase leaves the block unknown);
/// - call [`program_started`](Self::program_started) before issuing a
///   program (the attempt is recorded before its effect);
/// - start every power session with a new (or [`forget_all`](Self::forget_all)) table.
#[derive(Clone, Copy, Debug)]
pub struct SessionHistory<const N: usize> {
    /// Tracked blocks, oldest erase first (`len` valid entries).
    blocks: [u32; N],
    attempted: [u16; N],
    len: usize,
}

impl<const N: usize> SessionHistory<N> {
    pub const fn new() -> Self {
        Self {
            blocks: [INVALID_BLOCK; N],
            attempted: [0; N],
            len: 0,
        }
    }

    fn slot(&self, block: u32) -> Option<usize> {
        self.blocks[..self.len].iter().position(|b| *b == block)
    }

    fn remove(&mut self, slot: usize) {
        self.blocks.copy_within(slot + 1..self.len, slot);
        self.attempted.copy_within(slot + 1..self.len, slot);
        self.len -= 1;
    }

    /// `true` unless `block` was erased in this session, is still in the
    /// table, and the page at `offset` has had no program attempt since.
    pub fn page_was_attempted(&self, block: u32, offset: u32) -> bool {
        let page = offset as usize / PAGE;
        match self.slot(block) {
            Some(slot) if page < PAGES_PER_BLOCK => self.attempted[slot] & (1 << page) != 0,
            _ => true,
        }
    }

    /// Before an erase is issued: the block is unknown until it completes.
    pub fn erase_started(&mut self, block: u32) {
        if let Some(slot) = self.slot(block) {
            self.remove(slot);
        }
    }

    /// After an erase completed successfully: every page of `block` is
    /// known unattempted, and `block` becomes the newest entry. The oldest
    /// entry is evicted when the table is full.
    pub fn erase_completed(&mut self, block: u32) {
        if N == 0 {
            return;
        }
        if let Some(slot) = self.slot(block) {
            self.remove(slot);
        }
        if self.len == N {
            self.remove(0);
        }
        self.blocks[self.len] = block;
        self.attempted[self.len] = 0;
        self.len += 1;
    }

    /// Before a program is issued (recorded before its effect). No effect on
    /// an untracked block, which is unknown anyway.
    pub fn program_started(&mut self, block: u32, offset: u32) {
        let page = offset as usize / PAGE;
        if let Some(slot) = self.slot(block) {
            if page < PAGES_PER_BLOCK {
                self.attempted[slot] |= 1 << page;
            } else {
                // Outside the block: be conservative.
                self.remove(slot);
            }
        }
    }

    /// Forgets every block (new power session, or the driver re-initialised
    /// the part after an error).
    pub fn forget_all(&mut self) {
        self.len = 0;
    }
}

impl<const N: usize> Default for SessionHistory<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Polls `future` exactly once with a no-op waker. `None` means it was not
/// ready; it is never polled again (dropped here). This is not `block_on`:
/// it cannot wait. Used by the synchronous API, whose devices are always
/// ready, and by tests.
pub fn poll_once<F: core::future::Future>(future: F) -> Option<F::Output> {
    let mut future = core::pin::pin!(future);
    let mut context = core::task::Context::from_waker(core::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        core::task::Poll::Ready(output) => Some(output),
        core::task::Poll::Pending => None,
    }
}

#[derive(Clone, Copy)]
struct Identity {
    pair: [u32; 2],
    id: usize,
}

/// A resolved rename (C `lfs_rename_` state): source segment `src` (and its
/// fetch-ordered form, which C stores in the move gstate), destination
/// segment `dst`, the replaced destination id, the CREATE slot and the
/// same-pair source DELETE id, all in C's tag-id arithmetic.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RenamePlan {
    src: [u32; 2],
    src_fetched: [u32; 2],
    old_id: usize,
    dst: [u32; 2],
    replace: Option<usize>,
    slot: usize,
    post_delete: Option<usize>,
    is_dir: bool,
    struct_len: u32,
}

/// True when `new` names a path strictly inside directory `old`, compared
/// component-wise after collapsing slashes (the walker rejects `.`/`..`, so
/// spelling cannot alias).
fn path_within(old: &[u8], new: &[u8]) -> bool {
    let mut old = old.split(|b| *b == b'/').filter(|c| !c.is_empty());
    let mut new = new.split(|b| *b == b'/').filter(|c| !c.is_empty());
    loop {
        match (old.next(), new.next()) {
            (None, Some(_)) => return true,
            (Some(a), Some(b)) if a == b => {}
            _ => return false,
        }
    }
}

#[derive(PartialEq, Eq)]
enum NameMatch {
    Entry { id: usize, kind: u16 },
    Stop,
    Continue,
}

#[derive(Clone, Copy)]
struct Slot {
    identity: Identity,
    file: FileHandle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RwFile<'id> {
    index: usize,
    generation: u32,
    brand: Brand<'id>,
}

#[derive(Clone, Copy)]
pub struct RwDirectory<'id> {
    token: DirectoryToken,
    brand: Brand<'id>,
}

pub struct Workspace {
    page: [u8; PAGE],
    used: [u8; 32],
}

impl Workspace {
    pub const fn new() -> Self {
        Self {
            page: [0xff; PAGE],
            used: [0; 32],
        }
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

struct MountedDevice<D>(Option<D>);

impl<D: ReadDevice> ReadDevice for MountedDevice<D> {
    type Error = ();

    fn read(&mut self, block: u32, offset: u32, out: &mut [u8]) -> Result<(), ()> {
        self.0
            .as_mut()
            .ok_or(())?
            .read(block, offset, out)
            .map_err(|_| ())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Effect {
    ReadOnly,
    Attempted,
}

/// C `lfs_gstate_t` (lfs.h: synthetic `tag` = bit31 has-orphans mirror |
/// orphan count in bits 0..8 | superblock bit 9 | a pending move is
/// `DELETE id` in the type3/id fields; pair = move target). XOR'd across
/// the metadata tail chain; only MOVESTATE (kind 0x7ff, id 0x3ff, 12 B)
/// commit tags carry it (design 3C.4 WP-01 notes).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Gstate {
    tag: u32,
    pair: [u32; 2],
}

impl Gstate {
    fn from_le(bytes: [u8; 12]) -> Self {
        let word =
            |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        Gstate {
            tag: word(0),
            pair: [word(4), word(8)],
        }
    }

    fn to_le(self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(&self.tag.to_le_bytes());
        out[4..8].copy_from_slice(&self.pair[0].to_le_bytes());
        out[8..12].copy_from_slice(&self.pair[1].to_le_bytes());
        out
    }

    /// C `lfs_gstate_xor`.
    fn xor(&mut self, other: &Gstate) {
        self.tag ^= other.tag;
        self.pair[0] ^= other.pair[0];
        self.pair[1] ^= other.pair[1];
    }

    /// C `lfs_gstate_iszero`.
    fn is_zero(self) -> bool {
        self.tag == 0 && self.pair == [0; 2]
    }

    /// C `lfs_gstate_hasorphans` (`lfs_tag_size` = 10-bit size field).
    fn orphans(self) -> u32 {
        self.tag & 0x3ff
    }

    /// C `lfs_gstate_hasmove` (`lfs_tag_type1` = bits 28..30).
    fn has_move(self) -> bool {
        (self.tag >> 28) & 7 != 0
    }

    /// C `lfs_gstate_needssuperblock` (bit 9 of the size field).
    fn needs_superblock(self) -> bool {
        self.tag & 0x200 != 0
    }
}

/// Which commit engine produced a `seal_and_program` stream (design 3C.4
/// WP-01). C's `lfs_dir_append` L2301-2322 checks the masked gstate delta
/// for zero BEFORE folding the pair's on-disk gstate (so a tag that the fold
/// cancels is still written), while `lfs_dir_compact` L2046-2071 always
/// folds and checks after. The mkdir seed is a compact-path commit (C
/// `lfs_mkdir_` L2666 with `erased = false`), and its `getgstate` reads the
/// fresh dir struct (off = 4, etag = 0xffffffff) - never the medium - so the
/// fold is zero there.
#[derive(Clone, Copy)]
enum Seal {
    Append { pair: [u32; 2] },
    AllocSeed,
}

/// Where the C placement gate sends the next commit for a pair
/// (`lfs_dir_commit` lfs.c 2272/2344): append at the proven-erased site, or
/// a compaction that IS the commit (attrs folded into the candidate stream).
#[derive(Clone, Copy)]
enum Placement {
    Append(Append),
    Compact,
}

/// One folded attribute of a C-style compacting commit, mirroring the attrs
/// list C passes to `lfs_dir_splittingcompact`. CREATE/DELETE bookkeeping is
/// consumed by the id-splice arithmetic and never lands on media; the pinned
/// `lfs_dir_traverse` (lfs.c 928-953) consumes the whole source stream
/// before the attrs, so folded name/struct tags append AFTER the candidate
/// stream, and the splice arithmetic (`lfs_dir_traverse_filter` L872-876)
/// gives every candidate its post-splice id.
///
/// Only the ops the current callers fold are modelled: the `mkdir` splice and
/// the chain `TAIL` of a deorphan splice. Struct replacement and entry
/// deletion (C's flush and `rmdir`/`rm` attrs) are described in
/// docs/LFS-3C.4-DESIGN.md but deliberately not folded yet - those paths
/// still compact first and append the mutation tag, the shape the accepted
/// LFS-3B/3C.1/3C.2 batteries pin.
#[derive(Clone, Copy)]
enum FoldOp<'a> {
    /// `CREATE` of a new entry at insertion slot `id`: candidates at media
    /// id >= `id` are renumbered +1 by the fold; the entry's name and struct
    /// tags append at the end of the candidate stream.
    Insert {
        id: usize,
        name_type: u32,
        name: &'a [u8],
        struct_type: u32,
        payload: &'a [u8],
    },
    /// `TAIL`: the fold carries the given chain value instead of the pair's
    /// own tail (C `lfs_dir_drop`/`lfs_fs_deorphan`, and the mkdir splice).
    Tail { split: bool, tail: [u32; 2] },
}

/// A live DIRSTRUCT found by `fs_parent`: holder pair, entry id, and the
/// child pair as stored in the payload.
type ParentHit = ([u32; 2], usize, [u32; 2]);

pub struct RwFs<'id, 'work, D, const CACHE: usize> {
    disk: StreamingFs<MountedDevice<D>, CACHE>,
    work: &'work mut Workspace,
    identities: [Option<Identity>; MAX_OPEN_FILES],
    /// C `lfs->lookahead.start`: first block of the allocation ring window.
    la_start: u32,
    /// C `lfs->lookahead.next`: next offset inside the window to examine.
    /// `u16` is exact: the window is at most `WINDOW` (256) blocks wide.
    la_next: u16,
    /// C `lfs->lookahead.size`: window width in blocks (`<= WINDOW`), see
    /// `la_next` for the width type.
    la_size: u16,
    /// C `lfs->lookahead.ckpoint` (signed): blocks still scannable before the
    /// allocator reports out-of-storage for the current allocation burst.
    la_ckpoint: i32,
    /// C keeps blocks reserved by an in-flight `mlist` visible to every
    /// lookahead scan; this is our candidate chain for the pending data
    /// write. `head == INVALID_BLOCK` means no in-flight chain (keeps the
    /// field 8 bytes, unlike `Option<Chain>`; MEMORY-BUDGET).
    la_pending: Chain,
    file_max: u32,
    /// C `lfs->gstate`: synthetic global state (orphans / move / superblock
    /// bit), XOR'd from the metadata chain at mount and mutated by
    /// `preporphans`-style updates (design 3C.4 WP-01).
    gstate: Gstate,
    /// C `lfs->gdisk`: the gstate as currently recorded on media.
    gdisk: Gstate,
    /// C `lfs->gdelta`: gstate stolen from directories we commit over.
    gdelta: Gstate,
    /// C `lfs_mdir_t.erased` for the pair the current operation commits to.
    /// C computes `erased` only at fetch time and never refreshes it on
    /// commit: a session that compacts keeps the object non-appendable, so
    /// every later commit of that session compacts too (lfs.c 2272 plus the
    /// absent `dir->erased =` anywhere in the commit paths). Fetch points
    /// (`walk_parent`, `commit_tail`) invalidate the slot - the equivalent
    /// of a fresh `dir` object - and the only gate that consumes it,
    /// `plan_commit`, takes the snapshot from the media at that moment (no
    /// commit can have touched the pair in between). `compact_with` marks
    /// the slot non-erased, like C clearing `dir->erased` after a compact.
    pair_state: Option<([u32; 2], bool)>,
    /// Non-zero while a mounted pending move awaits `demove`: the mount's
    /// metadata pair count, for the namespace validation that runs right
    /// after the demove commit (LFS-3C.5).
    deferred_validation: u32,
    /// CMP-08 relocation log for the current operation (`follow`); cleared
    /// by `consistency_entry` and `update` at every mutation entry, so a retired pair whose blocks are
    /// later reused is never mapped.
    relocs: [([u32; 2], [u32; 2]); RELOC_LOG],
    reloc_len: u8,
    /// Set only around a relocating `fold_commit` (C `relocated`, 2047-2050
    /// and 2092-2095): the pending `gstate ^ gdisk` delta stays pending for
    /// the cascade commit that publishes the new pair.
    relocating: bool,
    /// C `lfs_fs_deorphan` running: a nested relocation cascade that
    /// orphans reports `moreorphans` instead of re-entering deorphan.
    in_deorphan: bool,
    more_orphans: bool,
    poisoned: bool,
    /// LFS-5: set while an `*_async` mutating operation runs, cleared when
    /// it completes. Still set at the next public call means the operation
    /// future was dropped mid-flight: the instance is poisoned (remount is
    /// the only recovery; the medium is at a power-cut boundary).
    in_flight: bool,
    effect: Effect,
    brand: Brand<'id>,
}

/// Runs a mount in a fresh invariant lifetime. Tokens cannot cross mounts,
/// including two nested mounts. The workspace has one owner for the mount.
///
/// A token from one scope cannot be used in another even when the devices
/// have identical geometry and assign the same slot and generation.
///
/// ```compile_fail
/// use littlecore_littlefs_core::streaming::rw::{mount_rw, VirtualNor, Workspace};
/// fn different_mounts<D: VirtualNor, E: VirtualNor>(first: D, second: E) {
///     let mut one = Workspace::new();
///     let mut two = Workspace::new();
///     let _ = mount_rw::<_, 128, _>(first, &mut one, |mut a| {
///         let token = a.open(b"a").unwrap();
///         mount_rw::<_, 128, _>(second, &mut two, |mut b| b.close(token))
///     });
/// }
/// ```
pub fn mount_rw<D: VirtualNor, const CACHE: usize, R>(
    device: D,
    workspace: &mut Workspace,
    run: impl for<'id> FnOnce(RwFs<'id, '_, D, CACHE>) -> R,
) -> Result<R, RwError> {
    check_profile::<D, CACHE>(&device)?;
    let mut fs = new_fs::<D, CACHE>(device, workspace);
    fs.inspect()?;
    Ok(run(fs))
}

/// LFS-5 async twin of [`mount_rw`]. Mount validation itself is the
/// synchronous read-only walk (owner decision 3, 2026-12-10: boot-time sync
/// mount); `run` borrows the mounted instance and uses its `*_async` API.
///
/// The instance is lent (`&mut`), not moved: a moved instance would be
/// stored once per enclosing future level (rustc keeps moved-from locals
/// of a suspended future), tripling `RwFs` in the task future.
///
/// Branding is the same as [`mount_rw`]'s:
///
/// ```compile_fail
/// use littlecore_littlefs_core::streaming::rw::{mount_rw_async, AsyncNor, Workspace};
/// async fn different_mounts<D: AsyncNor, E: AsyncNor>(first: D, second: E) {
///     let mut one = Workspace::new();
///     let mut two = Workspace::new();
///     let _ = mount_rw_async::<_, 128, _>(first, &mut one, async |a| {
///         let token = a.open(b"a").unwrap();
///         mount_rw_async::<_, 128, _>(second, &mut two, async |b| b.close_async(token).await)
///             .await
///     })
///     .await;
/// }
/// ```
pub async fn mount_rw_async<D: AsyncNor, const CACHE: usize, R>(
    device: D,
    workspace: &mut Workspace,
    run: impl for<'id> AsyncFnOnce(&mut RwFs<'id, '_, D, CACHE>) -> R,
) -> Result<R, RwError> {
    check_profile::<D, CACHE>(&device)?;
    let mut fs = new_fs::<D, CACHE>(device, workspace);
    fs.inspect()?;
    Ok(run(&mut fs).await)
}

fn check_profile<D: AsyncNor, const CACHE: usize>(device: &D) -> Result<(), RwError> {
    let geometry = device.geometry();
    if geometry.block_size != BLOCK as u32
        || geometry.block_count < 2
        || device.program_size() != PAGE as u32
        || !(device.has_complete_c_v2_11_3_history() || device.has_session_bounded_history())
        || !matches!(CACHE, 128 | 256)
    {
        return Err(RwError::UnsupportedProfile);
    }
    Ok(())
}

/// LFS-4.6B: infallible (the profile is checked first), so the instance is
/// built straight into the caller's slot instead of being moved out of a
/// `Result`, which left two copies of `RwFs` in the `mount_rw` frame.
fn new_fs<'w, D: AsyncNor, const CACHE: usize>(
    device: D,
    workspace: &'w mut Workspace,
) -> RwFs<'static, 'w, D, CACHE> {
    let geometry = device.geometry();
    RwFs {
        disk: StreamingFs {
            device: MountedDevice(Some(device)),
            geometry,
            cache: [0; CACHE],
            files: FileTable::new(),
            directory: None,
            directory_generation: 0,
            cache_block: INVALID_BLOCK,
            cache_offset: 0,
            cache_len: 0,
            root: [0, 1],
            stats: IoStats::default(),
        },
        work: workspace,
        identities: [None; MAX_OPEN_FILES],
        la_start: 0,
        la_next: 0,
        la_size: 0,
        la_ckpoint: 0,
        la_pending: NO_PENDING,
        file_max: 0,
        gstate: Gstate::default(),
        gdisk: Gstate::default(),
        gdelta: Gstate::default(),
        pair_state: None,
        deferred_validation: 0,
        relocs: [([INVALID_BLOCK; 2], [INVALID_BLOCK; 2]); RELOC_LOG],
        reloc_len: 0,
        relocating: false,
        in_deorphan: false,
        more_orphans: false,
        poisoned: false,
        in_flight: false,
        effect: Effect::ReadOnly,
        brand: PhantomData,
    }
}

impl<D: AsyncNor, const CACHE: usize> RwFs<'_, '_, D, CACHE> {
    /// LFS-4.6B: kept out of line. Inlined into `mount_rw`, its mount-time
    /// locals shared the frame that stays live under every operation.
    #[inline(never)]
    fn inspect(&mut self) -> Result<(), RwError> {
        let mut pair = [0, 1];
        let mut count = 0;
        let mut root = None;
        let mut state = [0; 12];
        while pair != [INVALID_BLOCK; 2] {
            if count >= self.disk.geometry.block_count / 2 {
                return Err(Error::Corrupt.into());
            }
            let summary = self.inspect_pair(pair)?;
            self.inspect_tags(summary)?;
            let superblock = self.disk.lookup_tag(summary, 0, 0x7ff, 0xff)?;
            let c_superblock = self.replay_name(summary, None)?;
            if c_superblock
                != if superblock.is_some() {
                    NameMatch::Entry { id: 0, kind: 0xff }
                } else {
                    NameMatch::Continue
                }
            {
                return Err(Error::Corrupt.into());
            }
            if let Some(tag) = superblock {
                if tag.len != 8
                    || !self
                        .disk
                        .matches_bytes(summary.block, tag.offset.into(), b"littlefs")?
                {
                    return Err(Error::Corrupt.into());
                }
                self.disk.check_superblock(summary)?;
                let structure = self
                    .disk
                    .lookup_tag(summary, 0, 0x7ff, 0x201)?
                    .ok_or(Error::Corrupt)?;
                let offset = u32::from(structure.offset);
                let version = self.disk.read_u32_le(summary.block, offset)?;
                if version != 0x0002_0001 {
                    return Err(Error::UnsupportedVersion(version).into());
                }
                let name_max = self.disk.read_u32_le(summary.block, offset + 12)?;
                self.file_max = self.disk.read_u32_le(summary.block, offset + 16)?;
                let attrs = self.disk.read_u32_le(summary.block, offset + 20)?;
                if name_max > 255 || self.file_max > i32::MAX as u32 || attrs > 1022 {
                    return Err(RwError::UnsupportedProfile);
                }
                // C's fetchmatch leaves dir->pair ordered [winner, loser]
                // (L1140-1141) and lfs->root inherits that order (L4524),
                // so pair[1] is the stale half commits compact into.
                let loser = if summary.block == pair[0] {
                    pair[1]
                } else {
                    pair[0]
                };
                root = Some([summary.block, loser]);
            }
            for (total, delta) in state.iter_mut().zip(summary.recovery_state) {
                *total ^= delta;
            }
            pair = summary.tail;
            count += 1;
        }
        self.disk.root = root.ok_or(Error::NotLittleFs)?;
        // Coverage scan (`lfs_fs_traverse_` equivalent): walk every window so
        // out-of-range references and broken CTZ chains anywhere on the disk
        // are caught at mount. Runs before `fold_seed` so the ring is left in
        // C's post-mount state (seeded start, size 0).
        for base in (0..self.disk.geometry.block_count).step_by(WINDOW as usize) {
            self.la_start = base;
            self.la_size = WINDOW.min(self.disk.geometry.block_count - base) as u16;
            self.fill_window(true, None, INVALID_BLOCK)?;
            self.work.used.fill(0);
        }
        self.la_start = 0;
        self.la_size = 0;
        // C seeds the allocator ring from the mount-time Crc fold (L4645).
        let seed = self.fold_seed()?;
        self.la_start = seed % self.disk.geometry.block_count;
        self.la_next = 0;
        self.la_size = 0;
        self.la_ckpoint_reset();
        // C rawmount L4626-4641: gstate is the XOR of each pair's newest
        // MOVESTATE along the tail chain (`summary.recovery_state` carries
        // that payload), then an invalid tag (bit31 set - an odd count of
        // has-orphans flushes) bumps to an orphan count of 1.
        let mut gstate = Gstate::from_le(state);
        if gstate.tag & 0x8000_0000 != 0 {
            gstate.tag += 1;
        }
        self.gstate = gstate;
        self.gdisk = gstate;
        // Orphan state is tolerated: reads work normally and the
        // `forceconsistency` entry of the next mutating op deorphans (C
        // defers deorphan the same way). The superblock bit needs the
        // `desuperblock` rewrite, which no supported op produces.
        if gstate.needs_superblock() {
            return Err(Error::RecoveryRequired(recovery_kind(state)).into());
        }
        // LFS-3C.5: a pending move (a crash between the two commits of a
        // cross-pair rename) mounts like C. Until `demove` deletes the stale
        // source the medium names the moved entry twice - a moved directory
        // even has two incoming DIRSTRUCT edges, which the strict namespace
        // validator rightly rejects - so validation is deferred to right
        // after the demove commit (`consistency_entry`), and path lookups
        // refuse `RecoveryRequired` until then (C instead hides the source
        // through its synthetic-move fetch, lfs.c 1360-1372).
        if gstate.has_move() {
            let moved = self.disk.select_pair(gstate.pair)?;
            if ((gstate.tag >> 10) & 0x3ff) as usize >= moved.count {
                return Err(Error::Corrupt.into());
            }
            self.deferred_validation = count;
            return Ok(());
        }
        if count == 1 {
            let root = self.disk.select_pair(self.disk.root)?;
            if self.disk.next_child(root, 0)?.is_some() {
                return Err(Error::UnsupportedUnlinkedMetadata.into());
            }
        }
        // An armed image legitimately chains the pair of a directory whose
        // DELETE commit landed but whose tail-splice did not; C mounts such
        // images and splices lazily (`lfs_fs_deorphan`). Tolerate up to the
        // mounted orphan count (C `lfs_gstate_getorphans`: the 10-bit size
        // minus the superblock bit) of chain nodes without an incoming edge.
        //
        // CMP-08: a power cut between the two commits of a metadata-pair
        // relocation (C `lfs_dir_orphaningcommit`: parent DIRSTRUCT, then
        // predecessor tail) leaves a half-orphan - the parent names the
        // relocated pair while the chain still links the retired one, and
        // anything the relocating commit linked (a folded mkdir's child,
        // a split tail) hangs off the new pair only. C mounts it and
        // resyncs it in `lfs_fs_deorphan` before its first allocation; the
        // strict validator cannot see the resynced chain. Under a persisted
        // orphan count, a validation failure therefore defers like a
        // pending move: lookups refuse `RecoveryRequired` until a mutating
        // op or `mkconsistent` has deorphaned, then the healed chain is
        // validated (`validate_deferred`). Without an orphan count the
        // image is corrupt, as before.
        let orphans = gstate.orphans() & 0x1ff;
        match self.disk.validate_namespace(count, orphans) {
            Ok(()) => {}
            Err(Error::Corrupt) if orphans != 0 => {
                self.deferred_validation = count;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        }
        self.validate_name_resolution()?;
        Ok(())
    }

    /// The namespace validation a deferring mount skipped (pending move or
    /// half-orphan), run once `demove` and `deorphan` have healed the
    /// medium. The chain may have changed under deorphan, so the pair
    /// count is re-walked from the anchor.
    fn validate_deferred(&mut self) -> Result<(), RwError> {
        if self.deferred_validation == 0 {
            return Ok(());
        }
        self.deferred_validation = 0;
        let mut count = 0u32;
        let mut pair = [0, 1];
        while pair != [INVALID_BLOCK; 2] {
            if count > self.disk.geometry.block_count / 2 {
                return Err(Error::Corrupt.into());
            }
            count += 1;
            pair = self.disk.select_pair(pair)?.tail;
        }
        self.disk
            .validate_namespace(count, self.gstate.orphans() & 0x1ff)?;
        self.validate_name_resolution()
    }

    /// C `lfs_dir_fetchmatch` folds every valid Crc commit into
    /// `lfs->seed` (L1219); mount then seeds the allocator ring at
    /// `seed % block_count` (L4645). Replays the fold over the superblock
    /// tail chain: the winner half is always folded, the loser half only
    /// when the winner produced no valid Crc commit (L1321-1325).
    ///
    /// `inline(never)`: these are cold mount-time walks; inlining them into
    /// the `mount_rw` frame would deepen the worst-case call chain measured
    /// by the ARM stack probe (MEMORY-BUDGET).
    #[inline(never)]
    fn fold_seed(&mut self) -> Result<u32, RwError> {
        let mut seed = 0u32;
        let mut pair = self.disk.root;
        let mut left = self.disk.geometry.block_count / 2;
        while pair != [INVALID_BLOCK; 2] {
            if left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            let a = self.rev_of(pair[0]);
            let b = self.rev_of(pair[1]);
            let (first, second) = if revision_is_newer(b, a) {
                (1, 0)
            } else {
                (0, 1)
            };
            let folded = self.fold_half(pair[first], &mut seed)?;
            if !folded {
                // C swaps halves and rescans; the loser may contribute.
                self.fold_half(pair[second], &mut seed)?;
            }
            let summary = self.disk.select_pair(pair)?;
            pair = summary.tail;
        }
        Ok(seed)
    }

    /// C reads the revision with CORRUPT tolerated (value stays 0).
    fn rev_of(&mut self, block: u32) -> u32 {
        self.disk.read_u32_le(block, 0).unwrap_or(0)
    }

    /// Folds one half of a metadata pair into `seed`, mirroring the Crc
    /// bookkeeping of `lfs_dir_fetchmatch` (L1160-1233). Returns whether a
    /// valid Crc commit was seen. `inline(never)`: see `fold_seed`.
    #[inline(never)]
    fn fold_half(&mut self, block: u32, seed: &mut u32) -> Result<bool, RwError> {
        let mut off = 0u32;
        let mut ptag = u32::MAX;
        let mut rev = [0xff; 4];
        self.disk.read_bytes(block, 0, &mut rev)?;
        let mut crc = crc_update(CRC_INIT, &rev);
        let mut folded = false;
        loop {
            // off += dsize(ptag)
            off = match off.checked_add(Self::dsize(ptag)) {
                Some(v) => v,
                None => break,
            };
            if off + 4 > BLOCK as u32 {
                break;
            }
            let mut raw = [0; 4];
            if self.disk.read_bytes(block, off, &mut raw).is_err() {
                break;
            }
            crc = crc_update(crc, &raw);
            let tag = u32::from_be_bytes(raw) ^ ptag;
            if tag & 0x8000_0000 != 0 {
                break;
            }
            if off + Self::dsize(tag) > BLOCK as u32 {
                break;
            }
            ptag = tag;
            if (tag >> 20) & 0x780 == 0x500 {
                let mut dcrc = [0; 4];
                if self.disk.read_bytes(block, off + 4, &mut dcrc).is_err() {
                    break;
                }
                if crc != u32::from_le_bytes(dcrc) {
                    break;
                }
                ptag ^= ((tag >> 20) & 1) << 31;
                *seed = crc_update(*seed, &crc.to_le_bytes());
                crc = CRC_INIT;
                folded = true;
                continue;
            }
            let mut payload = [0; 4];
            let len = (Self::dsize(tag) - 4) as usize;
            let mut folded_payload = 0usize;
            while folded_payload < len {
                let n = 4.min(len - folded_payload);
                if self
                    .disk
                    .read_bytes(block, off + 4 + folded_payload as u32, &mut payload[..n])
                    .is_err()
                {
                    break;
                }
                crc = crc_update(crc, &payload[..n]);
                folded_payload += n;
            }
            if folded_payload < len {
                break;
            }
        }
        Ok(folded)
    }

    /// C `LFS_DIR_FINAL_SIZE`-adjacent `lfs_dir_dsize` (L387): the physical
    /// width of a tag plus its (possibly padded) payload.
    fn dsize(tag: u32) -> u32 {
        let size = tag & 0x3ff;
        let isdelete = ((tag << 22) as i32 >> 22) == -1;
        4 + ((size + u32::from(isdelete)) & 0x3ff)
    }

    /// C `lfs_alignup(dir->rev, block_cycles + 1)` from `lfs_dir_alloc`
    /// (L1841-1844), with C's `uint32_t` wraparound: an erased block reads
    /// 0xffffffff, 0xffffffff + 500 wraps to 499, and alignup(499, 501) == 0,
    /// so the child seeded from an erased pair starts at revision 1.
    fn align_rev(revision: u32) -> u32 {
        let align = BLOCK_CYCLES + 1;
        let up = revision.wrapping_add(align - 1);
        up / align * align
    }

    // C selects the preferred revision as soon as it finds a valid CCRC.
    // The RO scanner can also reject semantically invalid commits. If it
    // fell back, check that C would have done so, too. Unordered revisions
    // with two valid halves could select different blocks for reversed pairs.
    fn inspect_pair(&mut self, pair: [u32; 2]) -> Result<MetadataSummary, RwError> {
        let summary = self.disk.select_pair(pair)?;
        if self.has_c_commit(summary.block, summary.end_offset, summary.end_tag, CRC_INIT)? {
            return Err(Error::Corrupt.into());
        }
        let a = self.disk.read_u32_le(pair[0], 0)?;
        let b = self.disk.read_u32_le(pair[1], 0)?;
        let difference = b.wrapping_sub(a);
        let preferred = usize::from(revision_is_newer(b, a));
        if matches!(difference, 0 | 0x8000_0000) || pair[preferred] != summary.block {
            let (other, revision) = if summary.block == pair[0] {
                (pair[1], b)
            } else {
                (pair[0], a)
            };
            if self.has_c_commit(
                other,
                4,
                u32::MAX,
                crc_update(CRC_INIT, &revision.to_le_bytes()),
            )? {
                return Err(Error::Corrupt.into());
            }
        }
        Ok(summary)
    }

    fn has_c_commit(
        &mut self,
        block: u32,
        mut offset: u32,
        mut previous: u32,
        mut crc: u32,
    ) -> Result<bool, RwError> {
        while offset + 4 <= BLOCK as u32 {
            let mut bytes = [0; 4];
            self.disk.read_bytes(block, offset, &mut bytes)?;
            let tag = u32::from_be_bytes(bytes) ^ previous;
            let len = tag_payload_len(tag) as u32;
            if tag & INVALID_MATCH != 0 || offset + 4 + len > BLOCK as u32 {
                break;
            }
            crc = crc_update(crc, &bytes);
            if (tag >> 20) & 0x780 == 0x500 {
                // C reads four CRC bytes even if the declared payload is shorter.
                return Ok(
                    offset + 8 <= BLOCK as u32 && self.disk.read_u32_le(block, offset + 4)? == crc
                );
            }
            self.disk.crc_range(block, offset + 4, len, &mut crc)?;
            previous = tag;
            offset += 4 + len;
        }
        Ok(false)
    }

    // The global tail lists each directory's split segments consecutively.
    // Carry the preceding live name across hard tails only. entry_at resolves
    // the committed tag chain and its historical ID splices.
    fn validate_name_resolution(&mut self) -> Result<(), RwError> {
        let mut pair = self.disk.root;
        let mut directory_head = pair;
        let mut previous: Option<NameRef> = None;
        while pair != [INVALID_BLOCK; 2] {
            let summary = self.disk.select_pair(pair)?;
            for id in 0..summary.count {
                let entry = self.disk.entry_at(summary, id)?;
                if entry.name_type == 0xff {
                    continue;
                }
                let current = NameRef {
                    block: summary.block,
                    offset: entry.name_offset,
                    len: entry.name_len,
                };
                if let Some(last) = previous {
                    // lfs_dir_find_match orders equal byte prefixes by *descending*
                    // length (the on-disk operand is compared with the query).
                    if self.c_name_order(last, current)? != Ordering::Less {
                        return Err(Error::Corrupt.into());
                    }
                }
                let mut segment = directory_head;
                while segment != pair {
                    let earlier = self.disk.select_pair(segment)?;
                    if self.replay_name(earlier, Some(current))? != NameMatch::Continue {
                        return Err(Error::Corrupt.into());
                    }
                    segment = earlier.tail;
                }
                if self.replay_name(summary, Some(current))?
                    != (NameMatch::Entry {
                        id,
                        kind: entry.name_type,
                    })
                {
                    return Err(Error::Corrupt.into());
                }
                previous = Some(current);
            }
            self.validate_historical_names(summary)?;
            // C's `lfs_dir_find_match` binary-searches one PAIR window: the
            // name-descending invariant is per segment, and a split's tail
            // resumes its own sorted stream (a C split leaves `aaa`-class
            // names in the head while appending fresh creates to the tail
            // segment, byte-pinned by `mkdir_split_burst_matches_c_bytes`).
            // The segment-shadow replay above keeps cross-segment name
            // resolution honest, so only the order scope resets here.
            previous = None;
            if !summary.split {
                directory_head = summary.tail;
            }
            pair = summary.tail;
        }
        Ok(())
    }

    fn c_name_order(&mut self, disk: NameRef, wanted: NameRef) -> Result<Ordering, RwError> {
        let len = disk.len.min(wanted.len);
        Ok(self
            .disk
            .compare_names(NameRef { len, ..disk }, NameRef { len, ..wanted })?
            .then_with(|| wanted.len.cmp(&disk.len)))
    }

    // With zero recovery state, a positive fetchmatch result must originate
    // in an exact NAME match in this segment. Check all such queries against
    // the final live entry. Queries unequal to every historical NAME can
    // only stop or continue, and therefore cannot resolve a ghost entry.
    fn validate_historical_names(&mut self, summary: MetadataSummary) -> Result<(), RwError> {
        let mut offset = 4;
        let mut previous = u32::MAX;
        while offset < summary.end_offset {
            let tag = self.tag(summary.block, offset, previous)?;
            let kind = (tag >> 20) as u16;
            let len = tag_payload_len(tag);
            if matches!(kind, 1 | 2) {
                let historical = NameRef {
                    block: summary.block,
                    offset: (offset + 4) as u16,
                    len: len as u16,
                };
                if let NameMatch::Entry { id, kind } =
                    self.replay_name(summary, Some(historical))?
                {
                    if id >= summary.count {
                        return Err(Error::Corrupt.into());
                    }
                    let entry = self.disk.entry_at(summary, id)?;
                    let live = NameRef {
                        offset: entry.name_offset,
                        len: entry.name_len,
                        ..historical
                    };
                    if entry.name_type != kind
                        || self.c_name_order(live, historical)? != Ordering::Equal
                    {
                        return Err(Error::Corrupt.into());
                    }
                }
            }
            previous = next_tag(tag);
            offset += 4 + len as u32;
        }
        Ok(())
    }

    // v2.11.3 lfs_dir_fetchmatch and lfs_dir_find_match. select_pair already
    // identified the last valid CCRC, so no speculative suffix is replayed.
    // None is the superblock query issued by lfs_mount_.
    fn replay_name(
        &mut self,
        summary: MetadataSummary,
        wanted: Option<NameRef>,
    ) -> Result<NameMatch, RwError> {
        let mut best = u32::MAX;
        let mut previous = u32::MAX;
        let mut offset = 4;
        while offset < summary.end_offset {
            let tag = self.tag(summary.block, offset, previous)?;
            let kind = tag >> 20;
            let len = tag_payload_len(tag);
            let id = tag & MATCH_ID;
            let best_id = best & MATCH_ID;
            match kind {
                0x4ff if id == best_id => best |= INVALID_MATCH,
                0x401 | 0x4ff if best != u32::MAX && id <= best_id => {
                    let delta = if kind == 0x401 {
                        1 << 10
                    } else {
                        0u32.wrapping_sub(1 << 10)
                    };
                    best = best.wrapping_add(delta);
                }
                _ => {}
            }
            let order = match wanted {
                Some(name) if matches!(kind, 1 | 2) => Some(self.c_name_order(
                    NameRef {
                        block: summary.block,
                        offset: (offset + 4) as u16,
                        len: len as u16,
                    },
                    name,
                )?),
                None if kind == 0xff && id == 0 => {
                    // The superblock profile fixes the on-disk length to 8.
                    if self
                        .disk
                        .matches_bytes(summary.block, offset + 4, b"littlefs")?
                    {
                        Some(Ordering::Equal)
                    } else {
                        let mut bytes = [0; 8];
                        self.disk
                            .read_bytes(summary.block, offset + 4, &mut bytes)?;
                        Some(bytes.cmp(b"littlefs"))
                    }
                }
                _ => None,
            };
            if let Some(order) = order {
                if order == Ordering::Equal {
                    best = tag;
                } else if (tag ^ best) & 0x7fff_fc00 == 0 {
                    best = u32::MAX;
                } else if order == Ordering::Greater && id <= best_id {
                    best = tag | INVALID_MATCH;
                }
            }
            previous = next_tag(tag);
            offset += 4 + len as u32;
        }
        let id = ((best & MATCH_ID) >> 10) as usize;
        Ok(if best & INVALID_MATCH == 0 {
            NameMatch::Entry {
                id,
                kind: (best >> 20) as u16,
            }
        } else if id < summary.count {
            NameMatch::Stop
        } else {
            NameMatch::Continue
        })
    }

    fn inspect_tags(&mut self, summary: MetadataSummary) -> Result<(), RwError> {
        let mut previous = u32::MAX;
        let mut offset = 4;
        let mut first_commit = true;
        let mut created = None;
        while offset < summary.end_offset {
            let tag = self.tag(summary.block, offset, previous)?;
            let kind = (tag >> 20) as u16;
            let len = tag_payload_len(tag);
            let id = (tag >> 10) & 0x3ff;
            let valid = match kind {
                1 | 2 => {
                    if !(1..=255).contains(&len)
                        || id >= 0x3ff
                        || !(first_commit || created == Some(id))
                    {
                        false
                    } else {
                        let mut valid_component = true;
                        for byte in offset + 4..offset + 4 + len as u32 {
                            valid_component &=
                                !matches!(self.disk.read_byte(summary.block, byte)?, 0 | b'/');
                        }
                        valid_component
                            && !(len <= 2
                                && self.disk.matches_bytes(
                                    summary.block,
                                    offset + 4,
                                    &b".."[..len],
                                )?)
                    }
                }
                0xff => len == 8 && id == 0,
                0x200 | 0x202 => len == 8 && id < 0x3ff,
                0x201 => len <= 1022 && id < 0x3ff,
                0x401 | 0x4ff => len == 0 && id < 0x3ff,
                0x500 | 0x501 => len >= 4 && id == 0x3ff,
                0x5ff => {
                    len == 8
                        && id == 0x3ff
                        && self.disk.read_u32_le(summary.block, offset + 4)? == PAGE as u32
                }
                0x600 | 0x601 => len == 8 && id == 0x3ff,
                0x7ff => {
                    if len != 12 || id != 0x3ff {
                        return Err(Error::Corrupt.into());
                    }
                    let global = self.disk.read_u32_le(summary.block, offset + 4)?;
                    // Only the canonical move-delete discriminator is known.
                    matches!((global >> 20) & 0x7ff, 0 | 0x4ff)
                }
                _ => return Err(RwError::UnsupportedTag(kind)),
            };
            if !valid {
                return Err(Error::Corrupt.into());
            }
            // C emits CREATE immediately before an appended regular or directory
            // name. In-place rebindings can invalidate fetchmatch historical
            // candidates even if a later tag restores the final sorted order.
            created = (kind == 0x401).then_some(id);
            if matches!(kind, 0x500 | 0x501) {
                first_commit = false;
            }
            previous = next_tag(tag);
            offset += 4 + len as u32;
        }
        if offset != summary.end_offset {
            return Err(Error::Corrupt.into());
        }
        Ok(())
    }

    fn tag(&mut self, block: u32, offset: u32, previous: u32) -> Result<u32, RwError> {
        let mut bytes = [0; 4];
        self.disk.read_bytes(block, offset, &mut bytes)?;
        let tag = u32::from_be_bytes(bytes) ^ previous;
        if tag >> 31 != 0 {
            return Err(Error::Corrupt.into());
        }
        Ok(tag)
    }

    /// Marks every block reachable from committed metadata into the window
    /// bitmap, mirroring `lfs_fs_traverse_` (with orphans): both halves of
    /// every metadata pair on the root tail chain, the CTZ chains of outlined
    /// files, and the child pairs referenced by `LFS_TYPE_DIRSTRUCT`
    /// entries (C marks those pairs but never recurses into them, L4763).
    /// `self.la_start`/`self.la_size` select the ring window, exactly like
    /// C's `lfs->lookahead`.
    ///
    /// `inline(never)`: the mount-time coverage scan would otherwise merge
    /// this walk's locals into the `mount_rw` frame measured by the ARM
    /// stack probe (MEMORY-BUDGET); its own callees stay shallow.
    #[inline(never)]
    /// The synchronous window fill (mount-time coverage scan).
    fn fill_window(
        &mut self,
        strict: bool,
        candidate: Option<Chain>,
        unlinked: u32,
    ) -> Result<(), RwError> {
        self.fill_begin()?;
        let mut pair = self.disk.root;
        let mut left = self.disk.geometry.block_count / 2;
        while pair != [INVALID_BLOCK; 2] {
            if left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = self.fill_pair(pair, strict)?;
        }
        self.fill_end(candidate, unlinked)
    }

    fn fill_begin(&mut self) -> Result<(), RwError> {
        self.work.used.fill(0);
        let pending = self.la_pending;
        if pending.head != INVALID_BLOCK {
            // C's traverse treats the in-flight mlist like a writing branch
            // and keeps those blocks reserved across rescans.
            self.mark_chain(pending, false)?;
        }
        Ok(())
    }

    /// Marks one metadata pair and everything its entries reference;
    /// returns its tail (the next pair of the walk).
    fn fill_pair(&mut self, pair: [u32; 2], strict: bool) -> Result<[u32; 2], RwError> {
        {
            for block in pair {
                self.mark(block)?;
            }
            let summary = self.disk.select_pair(pair)?;
            for id in 0..summary.count {
                let entry = self.disk.entry_at(summary, id)?;
                if entry.structure_type == 0x202 {
                    let file = self.disk.file_handle(summary.block, entry)?;
                    if file.size > self.file_max {
                        return Err(Error::Corrupt.into());
                    }
                    if file.size != 0 {
                        self.mark_chain(
                            Chain {
                                head: file.head_block,
                                size: file.size,
                            },
                            strict,
                        )?;
                    }
                } else if entry.structure_type == 0x200 {
                    // C (L4763) marks the child pair; the same pair also sits
                    // on the tail chain above, and marks are pure ORs.
                    let pair = self.disk.read_pair(summary.block, entry)?;
                    for block in pair {
                        self.mark(block)?;
                    }
                }
            }
            Ok(summary.tail)
        }
    }

    fn fill_end(&mut self, candidate: Option<Chain>, unlinked: u32) -> Result<(), RwError> {
        if let Some(chain) = candidate {
            self.mark_chain(chain, false)?;
        }
        if unlinked != INVALID_BLOCK {
            self.mark(unlinked)?;
        }
        Ok(())
    }

    fn mark_chain(&mut self, chain: Chain, strict: bool) -> Result<(), RwError> {
        let mut index = ctz_index(BLOCK, (chain.size - 1) as usize)?.0;
        if index >= self.disk.geometry.block_count as usize {
            return Err(Error::Corrupt.into());
        }
        let mut block = chain.head;
        loop {
            self.mark(block)?;
            if index == 0 {
                return Ok(());
            }
            let prior = self.disk.read_u32_le(block, 0)?;
            if strict && self.in_window(block) {
                let mut expected = prior;
                for level in 1..=index.trailing_zeros() {
                    for _ in 0..(1 << (level - 1)) {
                        expected = self.disk.read_u32_le(expected, 0)?;
                    }
                    if self.disk.read_u32_le(block, 4 * level)? != expected {
                        return Err(Error::Corrupt.into());
                    }
                }
            }
            index -= 1;
            block = prior;
        }
    }

    /// C `lfs_alloc_lookahead`: ring offset inside the current window.
    fn in_window(&self, block: u32) -> bool {
        let count = self.disk.geometry.block_count;
        let off = block + count - self.la_start;
        let off = if off >= count { off - count } else { off };
        off < self.la_size as u32
    }

    /// C `lfs_alloc`'s lookahead mark: a pure OR into the window bitmap.
    /// C never rejects duplicate marks (`lfs_fs_traverse_` only reports
    /// blocks that were *free*), and root `DIRSTRUCT` child pairs legally
    /// coincide with tail-chain nodes, so overlaps are not corruption.
    fn mark(&mut self, block: u32) -> Result<(), RwError> {
        if block >= self.disk.geometry.block_count {
            return Err(Error::Corrupt.into());
        }
        if self.in_window(block) {
            let count = self.disk.geometry.block_count;
            let mut off = block + count - self.la_start;
            if off >= count {
                off -= count;
            }
            self.work.used[(off / 8) as usize] |= 1 << (off % 8);
        }
        Ok(())
    }
}

/// The synchronous API over a [`VirtualNor`] device.
///
/// Default build: each call runs the synchronous copy of the writer that
/// `build.rs` derives from the async source (no futures, the LFS-3C frame
/// shape and memory posture). With the test feature `sync-via-async` each
/// call instead polls the async writer exactly once ([`poll_once`]) over
/// the always-ready blanket `AsyncNor` adapter, so the LFS-3B..3C batteries
/// run against the async compilation; a `Pending` there poisons rather than
/// spins.
impl<'id, D: VirtualNor, const CACHE: usize> RwFs<'id, '_, D, CACHE> {
    pub fn create(&mut self, path: &[u8], data: &[u8]) -> Result<RwFile<'id>, RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.create_io_sync(path, data);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.create_io(path, data)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn mkdir(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.mkdir_io_sync(path);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.mkdir_io(path)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn remove(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.remove_io_sync(path);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.remove_io(path)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn rename(&mut self, old: &[u8], new: &[u8]) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.rename_io_sync(old, new);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.rename_io(old, new)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn sync(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.sync_io_sync(token);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.sync_io(token)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn close(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.close_io_sync(token);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.close_io(token)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn write(&mut self, token: RwFile<'id>, input: &[u8]) -> Result<usize, RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.write_io_sync(token, input);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.write_io(token, input)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn truncate(&mut self, token: RwFile<'id>, size: u32) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.truncate_io_sync(token, size);
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.truncate_io(token, size)).unwrap_or_else(|| Err(self.poison()));
    }

    pub fn mkconsistent(&mut self) -> Result<(), RwError> {
        self.settle();
        #[cfg(not(feature = "sync-via-async"))]
        return self.mkconsistent_io_sync();
        #[cfg(feature = "sync-via-async")]
        return poll_once(self.mkconsistent_io()).unwrap_or_else(|| Err(self.poison()));
    }
}

/// LFS-5: the asynchronous API over an [`AsyncNor`] device. Each mutating
/// operation awaits at every medium operation (and at `checkpoint`s).
///
/// Cancellation: dropping one of these futures before completion leaves the
/// medium at a power-cut boundary of the operation, and the instance is
/// poisoned at its next public call (`Poisoned`; `unmount` still returns the
/// device). Remount is the recovery, exactly as after a power cut.
impl<'id, D: AsyncNor, const CACHE: usize> RwFs<'id, '_, D, CACHE> {
    pub async fn create_async(&mut self, path: &[u8], data: &[u8]) -> Result<RwFile<'id>, RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.create_io(path, data).await;
        self.in_flight = false;
        result
    }

    pub async fn mkdir_async(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.mkdir_io(path).await;
        self.in_flight = false;
        result
    }

    pub async fn remove_async(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.remove_io(path).await;
        self.in_flight = false;
        result
    }

    pub async fn rename_async(&mut self, old: &[u8], new: &[u8]) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.rename_io(old, new).await;
        self.in_flight = false;
        result
    }

    pub async fn sync_async(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.sync_io(token).await;
        self.in_flight = false;
        result
    }

    pub async fn close_async(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.close_io(token).await;
        self.in_flight = false;
        result
    }

    pub async fn write_async(
        &mut self,
        token: RwFile<'id>,
        input: &[u8],
    ) -> Result<usize, RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.write_io(token, input).await;
        self.in_flight = false;
        result
    }

    pub async fn truncate_async(&mut self, token: RwFile<'id>, size: u32) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.truncate_io(token, size).await;
        self.in_flight = false;
        result
    }

    pub async fn mkconsistent_async(&mut self) -> Result<(), RwError> {
        self.settle();
        self.in_flight = true;
        let result = self.mkconsistent_io().await;
        self.in_flight = false;
        result
    }
}

#[cfg(not(feature = "sync-via-async"))]
include!(concat!(env!("OUT_DIR"), "/rw_sync.rs"));

const fn next_tag(tag: u32) -> u32 {
    if (tag >> 27) & 0xf == 0xa {
        tag ^ (((tag >> 20) & 1) << 31)
    } else {
        tag
    }
}

#[derive(Clone, Copy)]
struct Chain {
    head: u32,
    size: u32,
}

/// `la_pending` "no in-flight chain" value: a real head block is always
/// `< block_count`, so the sentinel cannot alias a live chain.
const NO_PENDING: Chain = Chain {
    head: INVALID_BLOCK,
    size: 0,
};

#[derive(Clone, Copy)]
struct Append {
    block: u32,
    begin: u32,
    end: u32,
    previous: u32,
    fcrc: Option<u32>,
}

impl<'id, D: AsyncNor, const CACHE: usize> RwFs<'id, '_, D, CACHE> {
    pub fn unmount(&mut self) -> Result<D, RwError> {
        self.settle();
        if self.identities.iter().any(Option::is_some) || self.disk.directory.is_some() {
            return Err(RwError::Busy);
        }
        self.invalidate();
        self.disk.device.0.take().ok_or(RwError::InvalidHandle)
    }

    /// Poisons an instance whose last `*_async` operation was abandoned.
    fn settle(&mut self) {
        if self.in_flight {
            self.in_flight = false;
            self.poison();
        }
    }

    fn ready(&self) -> Result<(), RwError> {
        if self.disk.device.0.is_none() {
            Err(RwError::InvalidHandle)
        } else if self.poisoned {
            Err(RwError::Poisoned)
        } else {
            Ok(())
        }
    }

    /// Path lookups during a mounted pending move would see the moved entry
    /// twice (see `inspect`); they refuse until `mkconsistent` or any
    /// mutating op has run `demove`.
    fn lookup_ready(&self) -> Result<(), RwError> {
        if self.deferred_validation != 0 {
            return Err(Error::RecoveryRequired(recovery_kind(self.gdisk.to_le())).into());
        }
        Ok(())
    }

    fn poison(&mut self) -> RwError {
        self.poisoned = true;
        self.identities.fill(None);
        self.disk.files.handles.fill(None);
        self.pair_state = None;
        self.disk.directory = None;
        self.invalidate();
        self.work.used.fill(0);
        self.work.page.fill(0xff);
        // C error paths drop the lookahead so a later scan restarts fresh.
        self.la_drop();
        RwError::Indeterminate
    }

    fn invalidate(&mut self) {
        self.disk.cache_block = INVALID_BLOCK;
        self.disk.cache_len = 0;
    }

    async fn barrier(&mut self) -> Result<(), RwError> {
        self.effect = Effect::Attempted;
        if self
            .disk
            .device
            .0
            .as_mut()
            .ok_or(RwError::InvalidHandle)?
            .barrier()
            .await
            .is_err()
        {
            return Err(self.poison());
        }
        self.invalidate();
        Ok(())
    }

    pub fn open(&mut self, path: &[u8]) -> Result<RwFile<'id>, RwError> {
        self.open_inner(path, false).map(|(file, _)| file)
    }

    /// Like [`open`](Self::open), but a file that is already open is not
    /// `Busy`: its existing handle is returned with `true` (LFS-6 D7). The
    /// handle, and its position, are shared: a caller that multiplexes it
    /// positions every read or write explicitly and closes it once, after
    /// its last user.
    pub fn open_shared(&mut self, path: &[u8]) -> Result<(RwFile<'id>, bool), RwError> {
        self.open_inner(path, true)
    }

    fn open_inner(&mut self, path: &[u8], share: bool) -> Result<(RwFile<'id>, bool), RwError> {
        self.settle();
        self.ready()?;
        self.lookup_ready()?;
        let free = available_slot(&self.identities, self.disk.files.generations);
        if !share && free.is_none() {
            return Err(RwError::Busy);
        }
        let mut directory = DirectoryState::new();
        if path.contains(&0) {
            return Err(Error::InvalidPath.into());
        }
        self.disk.open(path, &mut directory)?;
        let summary = directory.summary;
        let name = path
            .rsplit(|byte| *byte == b'/')
            .next()
            .ok_or(Error::Corrupt)?;
        // Resolve the last component with the same exact matcher and ordering
        // as StreamingFs::open. Build both handles from this single entry.
        let mut resolved = None;
        for base in (0..summary.count).step_by(LOOKUP_BATCH) {
            let count = min(LOOKUP_BATCH, summary.count - base);
            if let Some(id) = self.disk.match_name_batch(summary, base, count, name)? {
                resolved = Some(id);
                break;
            }
        }
        let id = resolved.ok_or(Error::Corrupt)?;
        let entry = self.disk.entry_at(summary, id)?;
        if entry.name_type != 1 {
            return Err(Error::Corrupt.into());
        }
        let file = self.disk.file_handle(summary.block, entry)?;
        let identity = Identity {
            pair: directory.pair,
            id,
        };
        if let Some(open) = self.identities.iter().position(|slot| {
            slot.is_some_and(|slot| same_pair(slot.pair, identity.pair) && slot.id == id)
        }) {
            if !share {
                return Err(RwError::Busy);
            }
            return Ok((
                RwFile {
                    index: open,
                    generation: self.disk.files.generations[open],
                    brand: PhantomData,
                },
                true,
            ));
        }
        let index = free.ok_or(RwError::Busy)?;
        self.disk.files.generations[index] += 1;
        self.identities[index] = Some(identity);
        self.disk.files.handles[index] = Some(file);
        Ok((
            RwFile {
                index,
                generation: self.disk.files.generations[index],
                brand: PhantomData,
            },
            false,
        ))
    }

    fn slot(&self, token: RwFile<'id>) -> Result<Slot, RwError> {
        self.ready()?;
        if self.disk.files.generations.get(token.index) != Some(&token.generation) {
            return Err(RwError::InvalidHandle);
        }
        Ok(Slot {
            identity: self.identities[token.index].ok_or(RwError::InvalidHandle)?,
            file: self.disk.files.handles[token.index].ok_or(RwError::InvalidHandle)?,
        })
    }

    pub fn read(&mut self, token: RwFile<'id>, output: &mut [u8]) -> Result<usize, RwError> {
        self.settle();
        let mut slot = self.slot(token)?;
        let read = self.disk.read(&mut slot.file, output)?;
        self.disk.files.handles[token.index] = Some(slot.file);
        Ok(read)
    }

    pub fn size(&self, token: RwFile<'id>) -> Result<u32, RwError> {
        if self.in_flight {
            return Err(RwError::Poisoned);
        }
        Ok(self.slot(token)?.file.size)
    }

    pub fn seek(&mut self, token: RwFile<'id>, position: u32) -> Result<u32, RwError> {
        self.settle();
        let mut slot = self.slot(token)?;
        if position > self.file_max {
            return Err(RwError::FileTooLarge);
        }
        slot.file.position = position;
        self.disk.files.handles[token.index] = Some(slot.file);
        Ok(position)
    }

    /// The scoped writer accepts only existing-file changes.
    /// Create-exclusive of a regular file with initial contents (empty
    /// contents create an empty file, LFS-6 WP-01), committed as the single
    /// append page of design 3.1:
    /// `CREATE(count) NAME(count) INLINESTRUCT(count)+data` (or
    /// `CTZSTRUCT(count){head,size}` after the chain is durable). The new
    /// entry takes the tail id `count`, so no existing identity, inline
    /// offset or historical lookup moves. Every refusal is typed and performs
    /// no media change.
    /// Walks the parent components of `path` with the `open` grammar (typed
    /// `InvalidPath` / `NameTooLong` / `NotDirectory` errors), returning the
    /// destination directory pair and the leaf name. Used by mutations whose
    /// leaf is deliberately not resolvable yet (`create`, `rename`).
    async fn walk_parent<'p>(&mut self, path: &'p [u8]) -> Result<([u32; 2], &'p [u8]), RwError> {
        let mut directory = DirectoryState::new();
        let mut traversed = 0u32;
        let mut pair = self.disk.root;
        let mut remaining = path;
        let name;
        loop {
            let component = tiny_path::take(&mut remaining, [b'/'; 2]).ok_or(Error::NameTooLong)?;
            if component.is_empty() || component.len() > MAX_NAME_BYTES {
                return Err(Error::NameTooLong.into());
            }
            if component == b"." || component == b".." {
                return Err(Error::InvalidPath.into());
            }
            let next = skip_slashes(remaining);
            if next.is_empty() {
                name = component;
                break;
            }
            remaining = next;
            let found = self
                .disk
                .find_name(pair, component, &mut directory, &mut traversed)?;
            if found.entry.name_type != 2 {
                return Err(Error::NotDirectory.into());
            }
            pair = self.disk.read_pair(found.metadata_block, found.entry)?;
            // WP-02 (PERF-01): one directory fetch per poll.
            self.checkpoint().await;
        }
        // C reaches the parent as a freshly fetched mdir (`lfs_dir_find`).
        // Invalidate the session's placement slot here (the equivalent of a
        // new `dir` object); the erased snapshot C computes at fetch time is
        // taken lazily by `plan_commit`, the only gate that consumes it
        // (mkdir splice, deorphan tail), so read-only and append-planner ops
        // see no extra media reads.
        self.pair_state = None;
        Ok((pair, name))
    }

    /// The segment a `lfs_dir_find` miss leaves the cursor on and C inserts
    /// into (mkdir's `while (pred.split) fetch(pred.tail)` descent,
    /// L2655-2658; the create path is equivalent, L3090). Ids stay
    /// segment-local below here.
    async fn last_segment(&mut self, head: [u32; 2]) -> Result<[u32; 2], RwError> {
        let mut pair = head;
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            // WP-02 (PERF-01): one pair fetch per poll.
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            if !summary.split {
                return Ok(pair);
            }
            if left == 0 || summary.tail == [INVALID_BLOCK; 2] {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    /// The segment a `lfs_dir_find` miss stops on, which is where C inserts
    /// (`cwd.m` of `lfs_mkdir_` / `lfs_file_opencfg_` / `lfs_rename_`).
    /// `lfs_dir_fetchmatch` returns NOENT as soon as a segment holds a live
    /// name greater than the query (lfs.c 1366-1372: invalid best tag with
    /// `id < count`), so the walk stops at the FIRST such segment, and only
    /// runs on to the last segment when every earlier one sorts below the
    /// name. Inserting anywhere else leaves a name C can list but never
    /// find by path (the 3C.2 long-name battery caught exactly that).
    async fn insert_segment(&mut self, head: [u32; 2], name: &[u8]) -> Result<[u32; 2], RwError> {
        let mut pair = head;
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            // WP-02 (PERF-01): one pair fetch per poll.
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            if !summary.split || self.insert_slot(summary, name)? < summary.count {
                return Ok(pair);
            }
            if left == 0 || summary.tail == [INVALID_BLOCK; 2] {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    /// `lfs_dir_find`'s segment walk (L1568-1586) for one name: the segment
    /// pair plus segment-local id where the name resolves, or `None` when
    /// this directory's entry chain does not hold it.
    async fn find_in_segments(
        &mut self,
        head: [u32; 2],
        name: &[u8],
    ) -> Result<Option<([u32; 2], usize)>, RwError> {
        let mut pair = head;
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            // WP-02 (PERF-01): one pair fetch per poll.
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            for base in (0..summary.count).step_by(LOOKUP_BATCH) {
                let width = min(LOOKUP_BATCH, summary.count - base);
                if let Some(id) = self.disk.match_name_batch(summary, base, width, name)? {
                    return Ok(Some((pair, id)));
                }
            }
            if !summary.split {
                return Ok(None);
            }
            if left == 0 || summary.tail == [INVALID_BLOCK; 2] {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    /// The chain-walk form of the design-6 alias gate: a handle on an entry
    /// named `name` in ANY segment of this directory would be shadowed by
    /// a same-name insert into the last segment, so create/mkdir refuse
    /// Busy (Busy keeps precedence over EntryExists, design 5/6 matrix).
    async fn handle_aliases(&mut self, head: [u32; 2], name: &[u8]) -> Result<bool, RwError> {
        let mut pair = head;
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            // WP-02 (PERF-01): one pair fetch per poll.
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            for slot in self.identities.iter().flatten() {
                if same_pair(slot.pair, pair) {
                    let entry = self.disk.entry_at(summary, slot.id)?;
                    if entry.name_len as usize == name.len()
                        && self.disk.matches_bytes(
                            summary.block,
                            u32::from(entry.name_offset),
                            name,
                        )?
                    {
                        return Ok(true);
                    }
                }
            }
            if !summary.split {
                return Ok(false);
            }
            if left == 0 || summary.tail == [INVALID_BLOCK; 2] {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    async fn create_io(&mut self, path: &[u8], data: &[u8]) -> Result<RwFile<'id>, RwError> {
        self.ready()?;
        // C `lfs_file_opencfg_` L3069-3072: write-opens run
        // forceconsistency before anything else (deorphan commits join this
        // op's effect window).
        self.consistency_entry().await?;
        if path.is_empty() || path.contains(&0) || path.ends_with(b"/") {
            // Design 5: an empty path or trailing '/' names no leaf entry.
            return Err(Error::InvalidPath.into());
        }
        // Design 6 (v1): CREATE splices ids, so any open walker refuses every
        // namespace mutation.
        if self.disk.directory.is_some() {
            return Err(RwError::Busy);
        }
        // LFS-6 WP-01 (owner decision D6): empty data creates an empty file.
        // The commit below is then `CREATE NAME INLINESTRUCT(0)`, the single
        // commit C's `lfs_file_opencfg_` makes for `O_CREAT` (lfs.c
        // 3099-3110); C marks the new file clean, so its close adds nothing.
        // Every reader path already accepts a zero-length inline struct.
        if data.len() > self.file_max as usize {
            return Err(RwError::FileTooLarge);
        }
        let index =
            available_slot(&self.identities, self.disk.files.generations).ok_or(RwError::Busy)?;
        // Design 6: mutations target one pair; resolve the parent directory
        // and leaf name before touching the directory state. The insert
        // targets the segment C's `lfs_dir_find` miss stops on (lfs.c 3090,
        // `insert_segment`); ids are segment-local.
        let (head, name) = self.walk_parent(path).await?;
        let pair = self.insert_segment(head, name).await?;
        let mut directory = DirectoryState::new();
        self.disk.load_directory(pair, &mut directory)?;
        let summary = directory.summary;
        // Design 6: CREATE at the tail id shifts nothing, but a handle on an
        // existing entry with the same name (in any segment - a new entry
        // would shadow it in name resolution) is aliased by the new entry;
        // Busy takes precedence over EntryExists (design 5/6 matrix).
        if self.handle_aliases(head, name).await? {
            return Err(RwError::Busy);
        }
        // C's `lfs_dir_find` walks the entry chain, so an existing name in
        // any segment is LFS_ERR_EXIST.
        if self.find_in_segments(head, name).await?.is_some() {
            return Err(RwError::EntryExists);
        }
        if summary.count >= 0x3ff {
            return Err(RwError::NoSpace);
        }
        // Single-page commit limit (design 4.1): CREATE + NAME + struct tag
        // with inline payload (or an 8-byte CTZ struct) must fit one page.
        // The contract caps are the design bounds; `plan_append_payload` may
        // refuse slightly earlier because the 12-byte FCRC also fits the page.
        let inline = data.len() <= INLINE_MAX as usize;
        if inline {
            if name.len() + data.len() > 236 {
                return Err(RwError::AppendUnavailable);
            }
        } else if name.len() > 244 {
            return Err(RwError::AppendUnavailable);
        }
        // LFS-3C.1 media shape kept deliberately: C opens with `CREATE NAME
        // INLINESTRUCT(size 0)` (lfs.c 3099-3110) and lets the closing flush
        // replace the struct - two commits placed by the fetched `erased`
        // flag - while Rust commits `CREATE NAME STRUCT+data` once through
        // the append planner. Same entry bytes, one commit earlier, and no
        // "name without struct" crash window. Splitting the commit the way C
        // does would re-lay-out media the accepted LFS-3B/3C.1/3C.2 byte and
        // power-cut batteries pin, so it stays a documented divergence
        // (docs/LFS-3C.4-DESIGN.md).
        // Space accounting runs before the planner so a refusal never lands
        // after a compaction erased the inactive half.
        let payload = 12 + name.len() as u32 + if inline { data.len() as u32 } else { 8 };
        if !inline {
            self.check_space(data.len() as u32, 0).await?;
        }
        // The planner may compact AND split `pair` to make room, which moves
        // the segment boundaries: C folds the insert into that splitting
        // compaction, so the new name lands in whichever segment's window
        // holds it. The append-first shape re-resolves C's insert segment
        // on the post-split chain instead and plans again there (a fresh
        // split half always has room, so this settles in a few rounds).
        let mut pair = pair;
        let mut head = head;
        let mut rounds = 0;
        let append = loop {
            let append = self.plan_append_pair(pair, payload, 1).await?;
            // CMP-08: a relocating compaction (or its cascade) may have
            // moved the segment or the directory head.
            pair = self.follow(pair);
            head = self.follow(head);
            let target = self.insert_segment(head, name).await?;
            if same_pair(target, pair) {
                break append;
            }
            rounds += 1;
            if rounds > 4 {
                return Err(RwError::NoSpace);
            }
            pair = target;
        };
        self.effect = Effect::ReadOnly;
        let result = self.commit_create(pair, append, name, data).await;
        let (new_id, file) = match result {
            Ok(created) => created,
            Err(error) if self.effect == Effect::ReadOnly => {
                self.invalidate();
                self.work.page.fill(0xff);
                return Err(error);
            }
            Err(_) => return Err(self.poison()),
        };
        self.disk.files.generations[index] += 1;
        self.identities[index] = Some(Identity { pair, id: new_id });
        self.disk.files.handles[index] = Some(file);
        Ok(RwFile {
            index,
            generation: self.disk.files.generations[index],
            brand: PhantomData,
        })
    }

    /// Creates a directory with the two-commit shape of design 3C.3, mirroring
    /// `lfs_mkdir_` (pinned oracle C 2626-2720): first a self-contained
    /// commit page - soft tail toward `[INVALID, INVALID]` - is written to a
    /// freshly allocated, freshly erased metadata pair and barrier-ed
    /// durably; only then is the `CREATE` + dir-name (`0x201`) + dir-struct
    /// (`0x202`, the pair as two little-endian words) entry appended to the
    /// parent, sealed by the shared `seal_and_program`. A power cut between
    /// the two commits leaves an unreferenced child pair - exactly C's
    /// crash-consistent state, reclaimed by a later mount or 3C.5 orphan
    /// pass. Every refusal happens before the first media change; a split
    /// insert segment takes C's split-parent branch (pred SOFTTAIL commit).
    /// An existing
    /// name - file or directory - yields `EntryExists` (C `LFS_ERR_EXIST`).
    async fn mkdir_io(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.ready()?;
        // C `lfs_mkdir_` L2628: forceconsistency precedes the path checks.
        self.consistency_entry().await?;
        if path.is_empty() || path.contains(&0) || path.ends_with(b"/") {
            // Design 5: an empty path or trailing '/' names no leaf entry.
            return Err(Error::InvalidPath.into());
        }
        // Design 6 (v1): CREATE splices ids, so any open walker refuses every
        // namespace mutation.
        if self.disk.directory.is_some() {
            return Err(RwError::Busy);
        }
        let index =
            available_slot(&self.identities, self.disk.files.generations).ok_or(RwError::Busy)?;
        let _ = index;
        // Resolve the parent directory and leaf name before touching the
        // directory state (design 6); typed errors match `create`. The entry
        // goes to C's `cwd.m` (the `lfs_dir_find` miss segment); the soft
        // tail goes to the END of the parent's segment list (C's `pred`
        // descent, lfs.c 2655-2658), which differs when `cwd.m` is split.
        let (head, name) = self.walk_parent(path).await?;
        let pair = self.insert_segment(head, name).await?;
        let pred = self.last_segment(head).await?;
        let mut directory = DirectoryState::new();
        self.disk.load_directory(pair, &mut directory)?;
        let summary = directory.summary;
        // A handle on an entry with the same name (in any segment of this
        // directory) would be aliased or shadowed by the CREATE splice;
        // Busy takes precedence (design 5/6 matrix).
        if self.handle_aliases(head, name).await? {
            return Err(RwError::Busy);
        }
        if self.find_in_segments(head, name).await?.is_some() {
            // C mkdir returns LFS_ERR_EXIST for an existing name whatever
            // its type; the writer refuses instead of splicing (design 5).
            return Err(RwError::EntryExists);
        }
        if summary.count >= 0x3ff {
            return Err(RwError::NoSpace);
        }
        // Single-page commit limit (design 4.1): CREATE + DIR name tag + name
        // + DIRSTRUCT (12) + soft-tail splice (12) must fit one page together
        // with the 12-byte FCRC and the 4+8-byte closing tag + CRC the
        // planner accounts for, i.e. 52 + name.len() bytes in total.
        if name.len() + 52 > PAGE {
            return Err(RwError::AppendUnavailable);
        }
        let payload = 32 + name.len() as u32;
        let placement = match self.plan_commit(pair, payload, 1) {
            Ok(placement) => placement,
            Err(error) => {
                self.work.page.fill(0xff);
                return Err(error);
            }
        };
        self.effect = Effect::ReadOnly;
        // C checkpoints the lookahead once per mkdir (L2648); allocation
        // failures land before the first media write, like C's ENOSPC.
        self.la_begin();
        let result = self.mkdir_on_medium(pair, pred, placement, name).await;
        match result {
            Ok(()) => Ok(()),
            Err(error) if self.effect == Effect::ReadOnly => {
                self.invalidate();
                self.work.page.fill(0xff);
                Err(error)
            }
            Err(_) => Err(self.poison()),
        }
    }

    /// The media phase of `mkdir`, mirroring `lfs_mkdir_` C 2648-2712:
    /// allocate the child pair backwards, seed the child through the compact
    /// shape (erase the commit half, write rev+1 and the compact tail tag,
    /// program, barrier), then splice the directory entry into the parent at
    /// the planned site (validated before the first media change, so the
    /// append phase cannot fail for capacity).
    async fn mkdir_on_medium(
        &mut self,
        pair: [u32; 2],
        pred: [u32; 2],
        placement: Placement,
        name: &[u8],
    ) -> Result<(), RwError> {
        let summary = self.disk.select_pair(pair)?;
        let count = summary.count;
        // C seeds the child with `pred.tail` (the end of the parent's
        // segment list, lfs.c 2655-2665); equal to `summary.tail` unless
        // the insert segment is split.
        let pred_tail = if same_pair(pred, pair) {
            summary.tail
        } else {
            self.disk.select_pair(pred)?.tail
        };
        let id = self.insert_slot(summary, name)?;
        // C allocates pair[1] first (lfs_dir_alloc C 1818-1823); allocation
        // order is part of byte-for-byte parity with the oracle. The seed
        // commit lands on pair[1] and the compact path swaps the pair, so
        // the committed pair is [block1, block0].
        let block1 = self.allocate(None).await?;
        let block0 = self.allocate(None).await?;
        let child = [block1, block0];
        // C `lfs_dir_alloc` 1826-1843: the child revision is the raw LE32 at
        // the fresh pair[0] (CORRUPT tolerated as 0), aligned up to the
        // block-cycle modulus (an erased 0xffffffff aligns to 0), and the
        // compact seed writes rev+1.
        let child_rev = Self::align_rev(self.rev_of(block0)).wrapping_add(1);
        // The seed commit goes through the compact path, which erases only
        // the commit block (C `lfs_dir_compact`: erase pair[1], write rev
        // and attrs there, swap). pair[0] is left as allocated, exactly as
        // C leaves it: stale bytes there cannot win selection because the
        // seed revision exceeds any aligned revision read at allocation.
        self.effect = Effect::Attempted;
        match self.disk.device.0.as_mut() {
            Some(device) => device.erase(block1).await,
            None => return Err(RwError::InvalidHandle),
        }
        .map_err(|_| Error::Io)?;
        self.invalidate();
        // Seed commit on the new pair (C lfs_mkdir_ 2665-2667 "seed the tail
        // of the new dir" + lfs_dir_compact): the seed page carries rev+1,
        // the compact-written tail tag (C relocatingcommit absorbs the
        // SOFTTAIL attr into dir->tail and compact 2032-2044 skips null
        // tails), and an FCRC blessing the next page so later commits inside
        // the new directory satisfy the same planner contract as every other
        // Rust commit. The erase above must leave the next page erased; it
        // also supplies the FCRC value, and a dirty page after a clean erase
        // means the medium cannot be trusted.
        self.disk
            .read_bytes(block1, PAGE as u32, &mut self.work.page)?;
        if self.work.page.iter().any(|byte| *byte != 0xff) {
            return Err(Error::Corrupt.into());
        }
        let seed_fcrc = crc_update(CRC_INIT, &self.work.page);
        self.work.page.fill(0xff);
        self.work.page[..4].copy_from_slice(&child_rev.to_le_bytes());
        let mut cursor = 4;
        let mut previous = u32::MAX;
        // C `lfs_dir_relocatingcommit` absorbs TAIL attrs into dir->tail and
        // `lfs_dir_compact` 2032-2044 only writes the tail tag when non-null,
        // so a null parent-chain tail leaves no tag at all on the seed page.
        if pred_tail != [INVALID_BLOCK; 2] {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x600 << 20 | (0x3ff << 10) | 8,
            );
            for block in pred_tail {
                self.work.page[cursor..cursor + 4].copy_from_slice(&block.to_le_bytes());
                cursor += 4;
            }
        }
        // The FCRC is part of the seal (`lfs_dir_commitcrc`), so it rides
        // `seal_and_program` after the attrs and gstate flush - C's seed
        // stream is [rev][tail][movestate][fcrc][ccrc].
        let seed = Append {
            block: block1,
            begin: 0,
            end: PAGE as u32,
            previous,
            fcrc: Some(seed_fcrc),
        };
        // `seal_and_program` writes the closing tag and CRC over the whole
        // page from the revision word, programs, barriers and reads back.
        self.seal_and_program(&seed, cursor, &mut previous, Seal::AllocSeed)
            .await?;
        self.invalidate();
        // The child must parse exactly as C leaves it: a one-page stream on
        // block1 at rev+1, no entries, soft (not split) tail carrying the
        // parent's tail. A divergence after the seed was written means the
        // medium cannot be trusted, so the instance is poisoned (design 7).
        let built = self.disk.select_pair(child)?;
        if built.block != block1
            || built.revision != child_rev
            || built.count != 0
            || built.split
            || built.tail != pred_tail
            || built.end_offset != PAGE as u32
            || built.end_tag != previous
        {
            return Err(self.poison());
        }
        // Parent entry (C 2704-2712): CREATE + DIR name tag (type 0x002) +
        // name + 8-byte DIRSTRUCT (0x200) with the child pair + the C
        // soft-tail splice carrying the child pair (the split-parent variant
        // is unreachable: `mkdir` refuses split parents before the first
        // media change). The append form ends with FCRC + closing at the
        // page end per the Rust commit convention; the compact form folds
        // the entry and the tail splice into the compaction stream exactly
        // like C's relocatingcommit absorbs the attrs.
        // C 2672-2702: a split `cwd.m` is not the end of the list, so the
        // soft tail moves to `pred` in its own commit, bracketed by an
        // orphan mark (the desync window: a crash here leaves a child pair
        // on the chain with no parent entry, healed by deorphan). The mark
        // is cleared before the parent commit, whose flush carries it.
        let (mut pair, mut placement, mut summary, mut count, mut id) =
            (pair, placement, summary, count, id);
        if summary.split {
            let mark = self.reloc_len;
            self.preporphans(1);
            self.commit_tail(pred, false, child).await?;
            self.preporphans(-1);
            if self.reloc_len != mark {
                // CMP-08: the predecessor relocated, and its cascade may
                // have committed to (even relocated) this segment - the
                // predecessor's predecessor. Re-plan against the medium.
                // The segment stays C's insert segment unless a split of
                // the relocating compaction moved the insertion point into
                // a new tail, which the append-first shape cannot follow
                // here: indeterminate (the child is a marked orphan on
                // media, healed by the next mount's deorphan).
                pair = self.follow(pair);
                summary = self.disk.select_pair(pair)?;
                count = summary.count;
                id = self.insert_slot(summary, name)?;
                if id >= summary.count && summary.split {
                    self.preporphans(1);
                    return Err(self.poison());
                }
                self.pair_state = None;
                placement = self.plan_commit(pair, 32 + name.len() as u32, 1)?;
            }
        }
        let mut entry_offset = None;
        match placement {
            Placement::Append(append) => {
                self.work.page.fill(0xff);
                let mut cursor = 0;
                let mut previous = append.previous;
                put_tag(
                    &mut self.work.page,
                    &mut cursor,
                    &mut previous,
                    0x401 << 20 | (id as u32) << 10,
                );
                put_tag(
                    &mut self.work.page,
                    &mut cursor,
                    &mut previous,
                    0x002 << 20 | (id as u32) << 10 | name.len() as u32,
                );
                self.work.page[cursor..cursor + name.len()].copy_from_slice(name);
                cursor += name.len();
                put_tag(
                    &mut self.work.page,
                    &mut cursor,
                    &mut previous,
                    0x200 << 20 | (id as u32) << 10 | 8,
                );
                for block in child {
                    self.work.page[cursor..cursor + 4].copy_from_slice(&block.to_le_bytes());
                    cursor += 4;
                }
                if !summary.split {
                    put_tag(
                        &mut self.work.page,
                        &mut cursor,
                        &mut previous,
                        0x600 << 20 | (0x3ff << 10) | 8,
                    );
                    for block in child {
                        self.work.page[cursor..cursor + 4].copy_from_slice(&block.to_le_bytes());
                        cursor += 4;
                    }
                }
                self.seal_and_program(&append, cursor, &mut previous, Seal::Append { pair })
                    .await?;
                entry_offset = Some(append.begin + 12 + name.len() as u32);
                let summary = self.disk.select_pair(pair)?;
                if summary.block != append.block
                    || summary.end_offset != append.end
                    || summary.end_tag != previous
                    || summary.count != count + 1
                {
                    return Err(self.poison());
                }
                self.inspect_tags(summary)?;
            }
            Placement::Compact => {
                let mut child_bytes = [0u8; 8];
                for (word, block) in child_bytes.chunks_mut(4).zip(child) {
                    word.copy_from_slice(&block.to_le_bytes());
                }
                let fresh = self
                    .compact_with(
                        pair,
                        &[
                            FoldOp::Insert {
                                id,
                                name_type: 0x002,
                                name,
                                struct_type: 0x200,
                                payload: &child_bytes,
                            },
                            FoldOp::Tail {
                                split: summary.split,
                                tail: if summary.split { summary.tail } else { child },
                            },
                        ],
                    )
                    .await?;
                // Without a split the head holds every entry plus the new
                // one; with one the tail segments carry the overflow and the
                // chain resolution below pins the placement.
                if !fresh.split && fresh.count != count + 1 {
                    return Err(self.poison());
                }
                // CMP-08: a tired parent relocated with the entry folded in
                // (the C shape); verify at its new address.
                pair = self.follow(pair);
            }
        }
        // Post-commit verification, same discipline as `commit_create`: the
        // name resolves as a directory pointing at the child pair across the
        // parent's segment chain (a WP-02 fold may have landed it in a tail
        // segment); with no split it must sit at exactly the insertion slot,
        // and in the append form at the committed struct offset. The child
        // still parses as built.
        let head = self.disk.select_pair(pair)?;
        let (summary, located_id) = if !head.split {
            let mut located = None;
            for base in (0..head.count).step_by(LOOKUP_BATCH) {
                let width = min(LOOKUP_BATCH, head.count - base);
                if let Some(found) = self.disk.match_name_batch(head, base, width, name)? {
                    located = Some(found);
                    break;
                }
            }
            // The name is unique here (preflight proved absence), so exactly
            // one match is expected, at the insertion slot.
            if located != Some(id) {
                return Err(self.poison());
            }
            (head, id)
        } else {
            let (segment_pair, found_id) = self
                .find_in_segments(pair, name)
                .await?
                .ok_or_else(|| self.poison())?;
            (self.disk.select_pair(segment_pair)?, found_id)
        };
        let entry = self.disk.entry_at(summary, located_id)?;
        if entry.name_type != 2
            || entry.name_len as usize != name.len()
            || entry.structure_type != 0x200
            || entry_offset.is_some_and(|offset| u32::from(entry.structure_offset) != offset)
        {
            return Err(self.poison());
        }
        let got_child = self.disk.read_pair(summary.block, entry)?;
        if got_child != child {
            return Err(self.poison());
        }
        let built = self.disk.select_pair(child)?;
        if built.block != block1 || built.count != 0 || built.split || built.revision != child_rev {
            return Err(self.poison());
        }
        // A live cursor on this pair must use the new end tag (same refresh
        // as the create/rename paths).
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, pair) && directory.summary.is_some() {
                directory.summary = Some(head);
            }
        }
        // The CREATE inserted at slot `id` shifts every live id >= `id` up by
        // one; rebind other open handles in the parent to their expected new
        // ids (same rule as `commit_create`). The fold path already rebound
        // them once through `compact_with`'s fixmlist walk (which additionally
        // follows WP-02 segment splits), so that ownership lives there - a
        // second bump would skip an id.
        if entry_offset.is_some() {
            for slot in 0..MAX_OPEN_FILES {
                let Some(other) = self.identities[slot] else {
                    continue;
                };
                if !same_pair(other.pair, pair) {
                    continue;
                }
                let expected = other.id + usize::from(other.id >= id);
                self.remap_one(head, slot, expected)?;
            }
        }
        Ok(())
    }

    /// Removes an existing regular file with the single DELETE commit of
    /// design 3.2. Every refusal is typed and performs no media change.
    async fn remove_io(&mut self, path: &[u8]) -> Result<(), RwError> {
        self.ready()?;
        // C `lfs_remove_` L3890: consistency work (deorphan) precedes even
        // the path checks; its commits are part of this op's effect window.
        self.consistency_entry().await?;
        // Design 5 grammar (as `create`): empty, NUL and trailing-'/' paths
        // name no leaf. C's `lfs_dir_find` collapses trailing slashes and
        // would remove through them; the stricter contract is kept.
        if path.is_empty() || path.contains(&0) || path.ends_with(b"/") {
            return Err(Error::InvalidPath.into());
        }
        // Design 6 (v1): positional directory cursors cannot survive an id
        // splice, so any open walker refuses every namespace mutation.
        if self.disk.directory.is_some() {
            return Err(RwError::Busy);
        }
        // C's `lfs_dir_find` resolves the leaf itself and `lfs_remove_`
        // branches on its type, so the walk stops at the parent (typed
        // NameTooLong / NotDirectory / NotFound / InvalidPath, all before
        // any write). WP-02: the leaf resolves anywhere in the directory's
        // segment chain and the DELETE commits to the FOUND segment, the
        // fetched `dir` of C's `lfs_remove_` (L3896/L3936). A per-pair
        // MOVESTATE payload is normal gstate storage under WP-01; the soft
        // tail (0x600) that C mkdir commits emit toward child pairs carries
        // no entries and is safe: the golden `rm-inline` fixture removes
        // from exactly such a root pair.
        let (head, name) = self.walk_parent(path).await?;
        let (pair, id) = match self.find_in_segments(head, name).await? {
            Some(found) => found,
            None => return Err(Error::NotFound.into()),
        };
        let summary = self.disk.select_pair(pair)?;
        let entry = self.disk.entry_at(summary, id)?;
        // A name that resolves but is not a regular file follows the
        // same typed mapping as `open` (design 5), except directories,
        // which take the C `lfs_remove_` directory branch.
        let dir_target = match entry.name_type {
            1 => None,
            2 => {
                // C L3904-3919: fetch the child pair from the
                // DIRSTRUCT payload; `count > 0 || split` is the
                // ENOTEMPTY gate, checked BEFORE preporphans. A split
                // child does hold entries (in its tail segment), so it
                // keeps refusing DirectoryNotEmpty.
                if entry.structure_type != 0x200 || entry.structure_len != 8 {
                    return Err(Error::Corrupt.into());
                }
                let child = [
                    self.disk
                        .read_u32_le(summary.block, u32::from(entry.structure_offset))?,
                    self.disk
                        .read_u32_le(summary.block, u32::from(entry.structure_offset) + 4)?,
                ];
                let child_summary = self.disk.select_pair(child)?;
                // C's `dir.m.pair` is the fetch-ordered [winner,
                // loser] pair; fs_pred compares tails verbatim.
                let child_fetched = [
                    child_summary.block,
                    if child_summary.block == child[0] {
                        child[1]
                    } else {
                        child[0]
                    },
                ];
                if child_summary.count != 0 || child_summary.split {
                    return Err(RwError::DirectoryNotEmpty);
                }
                Some((child_fetched, child_summary))
            }
            _ => return Err(Error::NotFound.into()),
        };
        let identity = Identity { pair, id };
        if self
            .identities
            .iter()
            .flatten()
            .any(|slot| same_pair(slot.pair, identity.pair) && slot.id == id)
        {
            return Err(RwError::Busy);
        }
        // C L3922-3926: mark the filesystem as orphaned before commit A so
        // the DELETE's flush carries the has-orphans MOVESTATE; a crash
        // before commit B then leaves a self-healing image (next mount bumps
        // to an orphan count of 1, next mutating op splices the pair out).
        if dir_target.is_some() {
            self.preporphans(1);
        }
        // A DELETE tag word has no payload, so the commit always fits the
        // single-page limit of design 4.1; the append site itself may not.
        // LFS-3C.4 note: C would instead fold the DELETE into a compaction
        // when the fetched dir is not erased (no DELETE tag lands on media).
        // That shape is deferred with the rest of the fold re-baselining
        // (docs/LFS-3C.4-DESIGN.md); here the pair compacts first and the
        // DELETE appends, as accepted by LFS-3B/3C.1/3C.2.
        let append = self.plan_append_pair(identity.pair, 4, -1).await?;
        // CMP-08: a relocating compaction moved the segment, and its
        // cascade may have committed to the removed child itself (a child
        // can be its parent's chain predecessor), so re-read both.
        let identity = Identity {
            pair: self.follow(identity.pair),
            id,
        };
        let summary = self.disk.select_pair(identity.pair)?;
        let dir_target = match dir_target {
            Some((child_fetched, _)) => {
                let child = self.follow(child_fetched);
                let child_summary = self.disk.select_pair(child)?;
                let fetched = [
                    child_summary.block,
                    if child_summary.block == child[0] {
                        child[1]
                    } else {
                        child[0]
                    },
                ];
                Some((fetched, child_summary))
            }
            None => None,
        };
        let count = summary.count;
        self.effect = Effect::ReadOnly;
        let mut result = self
            .commit_delete(identity, &append, Some(name), count)
            .await;
        match result {
            Ok(()) => {}
            Err(error) if self.effect == Effect::ReadOnly => {
                if dir_target.is_some() {
                    // Undo the +1 so the typed refusal stays fully inert;
                    // nothing has reached the media.
                    self.preporphans(-1);
                }
                self.invalidate();
                self.work.page.fill(0xff);
                return Err(error);
            }
            Err(_) => return Err(self.poison()),
        }
        if let Some((child_fetched, child_summary)) = dir_target {
            // C L3943-3962: `hasorphans(gstate)` is true (the +1 mark), so
            // undo it and hand the child's tail to its chain predecessor
            // (`lfs_dir_drop`). Phase B matches C's error handling: a
            // refusal before the splice write (fs_pred's NOENT, capacity)
            // returns typed with commit A durably in place - the orphaned
            // pair self-heals on the next mount plus mutating op, exactly
            // like C - while a failure inside `commit_tail`'s program is
            // indeterminate.
            self.preporphans(-1);
            self.effect = Effect::ReadOnly;
            result = match self.fs_pred(child_fetched).await {
                Ok(pred) => {
                    // Steal state, then steal tail (L1861-1874).
                    self.gdelta
                        .xor(&Gstate::from_le(child_summary.recovery_state));
                    self.commit_tail(pred, child_summary.split, child_summary.tail)
                        .await
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {}
                Err(error) if self.effect == Effect::ReadOnly => {
                    self.invalidate();
                    self.work.page.fill(0xff);
                    return Err(error);
                }
                Err(_) => return Err(self.poison()),
            }
        }
        Ok(())
    }

    /// Renames or moves an entry, porting C `lfs_rename_` (lfs.c 3969-4093)
    /// for regular files AND directories, within one directory, across
    /// directories, and across segments of one split directory.
    ///
    /// * The destination segment is C's `newcwd`: the segment holding an
    ///   existing destination, else the `lfs_dir_find` miss segment
    ///   (`insert_segment`).
    /// * `samepair` (source segment == destination segment): one commit
    ///   `[DELETE new] CREATE NAME STRUCT-copy DELETE old` (design 3.3 ids,
    ///   golden-verified for the absent case).
    /// * Otherwise the C two-commit move: commit 1 on the destination
    ///   carries `[DELETE new] CREATE NAME STRUCT-copy` plus the move gstate
    ///   (`prepmove(old_id, oldcwd.pair)`) in its flush; commit 2 deletes
    ///   the source and clears the move (`delete_move_source`). A crash
    ///   between them leaves a pending move that the next mount accepts and
    ///   `demove` (any mutating op, or `mkconsistent`) completes.
    /// * Replacing an existing destination of the same type: a file is
    ///   simply deleted by the commit (its data blocks become free); an
    ///   EMPTY directory is deleted and its pair dropped from the metadata
    ///   chain afterwards under the orphan bracket (C 4038-4049, 4082-4100).
    ///
    /// Struct payloads are copied verbatim, so file data and directory
    /// pairs never move. Refusals (all before any media change): type
    /// mismatch (`IsDirectory`/`NotDirectory`), non-empty destination
    /// directory (`DirectoryNotEmpty`), a directory moved into its own
    /// subtree (`InvalidPath`; C would create a cycle), open handles on the
    /// source or the replaced entry or an open directory walker (`Busy`).
    async fn rename_io(&mut self, old: &[u8], new: &[u8]) -> Result<(), RwError> {
        self.ready()?;
        // C `lfs_rename_` L3971: forceconsistency precedes the path checks.
        self.consistency_entry().await?;
        if old.is_empty()
            || new.is_empty()
            || old.contains(&0)
            || new.contains(&0)
            || old.ends_with(b"/")
            || new.ends_with(b"/")
        {
            return Err(Error::InvalidPath.into());
        }
        // Design 6 (v1): CREATE/DELETE splice ids, so any open walker refuses
        // every namespace mutation.
        if self.disk.directory.is_some() {
            return Err(RwError::Busy);
        }
        let (mut old_head, old_name) = self.walk_parent(old).await?;
        let (mut new_head, new_name) = self.walk_parent(new).await?;
        // Resolve, plan (the planner may compact and even split the
        // destination, which moves segment boundaries and ids), re-resolve;
        // settle when the plan survives its own planning (see `create`).
        let mut rounds = 0;
        let (plan, append) = loop {
            let Some(plan) = self
                .rename_resolve(old, new, (old_head, old_name), (new_head, new_name))
                .await?
            else {
                // C: "we're renaming to ourselves??" - success, no media.
                return Ok(());
            };
            let samepair = same_pair(plan.src, plan.dst);
            let deletes = usize::from(plan.replace.is_some()) + usize::from(samepair);
            let payload = 12 + new_name.len() as u32 + plan.struct_len + 4 * deletes as u32;
            // The move/orphan marker is armed only after planning. Budget
            // its tag without letting a planner compaction persist it early.
            let future_flush = !samepair || (plan.is_dir && plan.replace.is_some());
            if payload + 20 + 16 * u32::from(future_flush) > PAGE as u32 {
                return Err(RwError::AppendUnavailable);
            }
            let append = self
                .plan_append_pair(plan.dst, payload, 1 - deletes as i32)
                .await?;
            // CMP-08: a relocation moves pairs out from under the plan; the
            // re-resolve below then differs and the loop plans again.
            old_head = self.follow(old_head);
            new_head = self.follow(new_head);
            let again = self
                .rename_resolve(old, new, (old_head, old_name), (new_head, new_name))
                .await?;
            if again == Some(plan) {
                break (plan, append);
            }
            rounds += 1;
            if rounds > 4 {
                return Err(RwError::NoSpace);
            }
        };
        let samepair = same_pair(plan.src, plan.dst);
        // The replaced directory (if any), captured before commit 1 hides it.
        let replaced_dir = match plan.replace {
            Some(id) if plan.is_dir => {
                let summary = self.disk.select_pair(plan.dst)?;
                let entry = self.disk.entry_at(summary, id)?;
                let child = self.disk.read_pair(summary.block, entry)?;
                let child_summary = self.disk.select_pair(child)?;
                let fetched = [
                    child_summary.block,
                    if child_summary.block == child[0] {
                        child[1]
                    } else {
                        child[0]
                    },
                ];
                Some((fetched, child_summary))
            }
            _ => None,
        };
        // Gstate after planning (see `delete_move_source`): a planner
        // compaction must never persist a move whose destination entry does
        // not exist yet.
        let saved = self.gstate;
        if replaced_dir.is_some() {
            self.preporphans(1);
        }
        if !samepair {
            self.prepmove(Some((plan.old_id, plan.src_fetched)));
        }
        self.effect = Effect::ReadOnly;
        let mut result = self.commit_move(&plan, append, new_name).await;
        if result.is_ok() && !samepair {
            // C 4069-4078: commit 2 deletes the source and clears the move.
            result = self
                .delete_move_source(plan.src, plan.old_id, Some(old_name))
                .await;
        }
        if result.is_ok() {
            if let Some((fetched, _)) = replaced_dir {
                // C 4082-4100: undo the mark and drop the replaced (empty)
                // directory's pair from the chain via its predecessor. As in
                // `remove`, a typed refusal here leaves a durable,
                // self-healing armed state.
                self.preporphans(-1);
                // CMP-08: the source DELETE's planner may have relocated
                // pairs whose cascade committed to the replaced directory
                // (its tail link), so drop it as it is on media now.
                result = self.drop_pair(self.follow(fetched)).await;
            }
        }
        match result {
            Ok(()) => Ok(()),
            Err(error) if self.effect == Effect::ReadOnly => {
                self.gstate = saved;
                self.invalidate();
                self.work.page.fill(0xff);
                Err(error)
            }
            Err(_) => Err(self.poison()),
        }
    }

    /// C `lfs_dir_drop` (L1861-1874) through `lfs_fs_pred`: steal the
    /// dropped pair's gstate, then hand its tail to its chain predecessor.
    /// The pair is read as it is on media now (`fs_pred` matches any
    /// shared block, so the fetch order does not matter).
    async fn drop_pair(&mut self, pair: [u32; 2]) -> Result<(), RwError> {
        let dropped = self.disk.select_pair(pair)?;
        let pred = self.fs_pred(pair).await?;
        self.gdelta.xor(&Gstate::from_le(dropped.recovery_state));
        self.commit_tail(pred, dropped.split, dropped.tail).await
    }

    /// One resolution of a rename against the current medium: source and
    /// destination segments and ids, typed refusals, and C's id arithmetic.
    /// `None` means the rename names the source itself.
    async fn rename_resolve(
        &mut self,
        old: &[u8],
        new: &[u8],
        old_parent: ([u32; 2], &[u8]),
        new_parent: ([u32; 2], &[u8]),
    ) -> Result<Option<RenamePlan>, RwError> {
        let (old_head, old_name) = old_parent;
        let (new_head, new_name) = new_parent;
        let Some((src, old_id)) = self.find_in_segments(old_head, old_name).await? else {
            return Err(Error::NotFound.into());
        };
        let src_summary = self.disk.select_pair(src)?;
        let source = self.disk.entry_at(src_summary, old_id)?;
        let is_dir = match source.name_type {
            1 => false,
            2 => true,
            _ => return Err(Error::NotFound.into()),
        };
        match (is_dir, source.structure_type) {
            (true, 0x200) if source.structure_len == 8 => {}
            (false, 0x201 | 0x202) => {}
            (true, _) => return Err(Error::Corrupt.into()),
            (false, _) => return Err(RwError::UnsupportedOperation),
        }
        if is_dir && path_within(old, new) {
            return Err(Error::InvalidPath.into());
        }
        // Single-page commit bound (design 4.1), as for create.
        let struct_len = u32::from(source.structure_len);
        if source.structure_type == 0x201 {
            if new_name.len() + struct_len as usize > 236 {
                return Err(RwError::AppendUnavailable);
            }
        } else if new_name.len() > 236 {
            return Err(RwError::AppendUnavailable);
        }
        let (dst, replace) = match self.find_in_segments(new_head, new_name).await? {
            Some((dst, id)) => {
                if same_pair(dst, src) && id == old_id {
                    return Ok(None);
                }
                let summary = self.disk.select_pair(dst)?;
                let target = self.disk.entry_at(summary, id)?;
                match (target.name_type, is_dir) {
                    (1, false) => {}
                    (2, true) => {
                        // C 4010-4031: must be empty before removal.
                        let child = self.disk.read_pair(summary.block, target)?;
                        let child = self.disk.select_pair(child)?;
                        if child.count != 0 || child.split {
                            return Err(RwError::DirectoryNotEmpty);
                        }
                    }
                    (2, false) => return Err(Error::IsDirectory.into()),
                    (1, true) => return Err(Error::NotDirectory.into()),
                    _ => return Err(Error::NotFound.into()),
                }
                (dst, Some(id))
            }
            None => (self.insert_segment(new_head, new_name).await?, None),
        };
        let dst_summary = self.disk.select_pair(dst)?;
        if replace.is_none() && dst_summary.count >= 0x3ff {
            return Err(RwError::NoSpace);
        }
        // Design 6: open handles on the source or on the replaced entry
        // cannot follow the splice; refuse up front.
        if self.identities.iter().flatten().any(|slot| {
            (same_pair(slot.pair, src) && slot.id == old_id)
                || replace.is_some_and(|id| same_pair(slot.pair, dst) && slot.id == id)
        }) {
            return Err(RwError::Busy);
        }
        let samepair = same_pair(src, dst);
        // C ids: an existing destination is deleted and re-created at its
        // own id; an absent one is created at C's insertion slot, and in the
        // same pair the source's post-splice id shifts up when the slot sits
        // at or below it (`newoldid += 1`, C 3998-4002).
        let slot = match replace {
            Some(id) => id,
            None => self.insert_slot(dst_summary, new_name)?,
        };
        let post_delete = samepair.then(|| {
            if replace.is_none() && slot <= old_id {
                old_id + 1
            } else {
                old_id
            }
        });
        let other = if src_summary.block == src[0] {
            src[1]
        } else {
            src[0]
        };
        Ok(Some(RenamePlan {
            src,
            src_fetched: [src_summary.block, other],
            old_id,
            dst,
            replace,
            slot,
            post_delete,
            is_dir,
            struct_len,
        }))
    }

    async fn sync_io(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.slot(token)?;
        self.barrier().await
    }

    async fn close_io(&mut self, token: RwFile<'id>) -> Result<(), RwError> {
        self.slot(token)?;
        self.identities[token.index] = None;
        self.disk.files.handles[token.index] = None;
        self.barrier().await
    }

    pub fn open_dir(&mut self, path: &[u8]) -> Result<RwDirectory<'id>, RwError> {
        self.settle();
        self.ready()?;
        self.lookup_ready()?;
        if self.disk.directory_generation == u32::MAX {
            return Err(RwError::Busy);
        }
        let result = self.disk.open_dir(path, &mut DirectoryState::new())?;
        Ok(RwDirectory {
            token: result,
            brand: PhantomData,
        })
    }

    pub fn read_dir(
        &mut self,
        token: RwDirectory<'id>,
        name: &mut [u8],
    ) -> Result<Option<DirectoryEntry>, RwError> {
        self.settle();
        self.ready()?;
        Ok(self
            .disk
            .read_dir(token.token, &mut DirectoryState::new(), name)?)
    }

    pub fn close_dir(&mut self, token: RwDirectory<'id>) -> Result<(), RwError> {
        self.settle();
        self.ready()?;
        Ok(self.disk.close_dir(token.token)?)
    }

    async fn write_io(&mut self, token: RwFile<'id>, input: &[u8]) -> Result<usize, RwError> {
        let slot = self.slot(token)?;
        if input.is_empty() {
            return Ok(0);
        }
        let end = slot
            .file
            .position
            .checked_add(u32::try_from(input.len()).map_err(|_| RwError::FileTooLarge)?)
            .ok_or(RwError::FileTooLarge)?;
        self.update(token, slot, slot.file.size.max(end), input, end)
            .await?;
        Ok(input.len())
    }

    async fn truncate_io(&mut self, token: RwFile<'id>, size: u32) -> Result<(), RwError> {
        let slot = self.slot(token)?;
        if size == slot.file.size {
            return Ok(());
        }
        self.update(token, slot, size, &[], slot.file.position)
            .await
    }

    async fn update(
        &mut self,
        token: RwFile<'id>,
        slot: Slot,
        size: u32,
        input: &[u8],
        position: u32,
    ) -> Result<(), RwError> {
        // CMP-08: C runs `lfs_fs_forceconsistency` when a file is opened for
        // writing (L3069-3072); the bounded handle has no open mode, so the
        // write path runs it here. It matters now: in a mounted half-orphan
        // image (power cut between a relocation's parent and predecessor
        // commits) the relocated pair is off the tail chain, and the
        // allocator must not see its new block as free. Also starts the
        // per-operation relocation log. A clean medium does no I/O here.
        self.consistency_entry().await?;
        if size > self.file_max {
            return Err(RwError::FileTooLarge);
        }
        let inline = size <= INLINE_MAX;
        let prefix = if inline {
            0
        } else {
            self.prefix_size(slot.file, size, input)?
        };
        // Space accounting runs before the planner so a refusal never lands
        // after a compaction erased the inactive half.
        if !inline {
            self.check_space(size, prefix).await?;
        }
        // LFS-3B planner kept deliberately: C's `lfs_file_rawflush` commits
        // through the fetched `file->m` (erased) and folds the struct attr
        // into a compaction when that flag is clear. Adopting that shape
        // re-lays-out media the accepted LFS-3B/3B.2/3C.2 byte and power-cut
        // batteries pin, so the folded flush stays a documented divergence
        // (docs/LFS-3C.4-DESIGN.md) until that re-baselining is decided.
        // The plan may move the handle's entry: a relocation keeps its id
        // and moves the pair (the cascade re-anchors the handle exactly as
        // `follow` maps it), while a split or a superblock expansion
        // renumbers it into another pair (the fold's fixmlist walk
        // re-anchors identity and file). The append planned at the old
        // address is then useless, so plan again at the handle's current
        // address - C commits through the updated mlist entry the same way
        // (WP-02 refused this once with `NoSpace`; CMP-08 makes the
        // expansion path reachable from ordinary root writes). A fresh
        // compaction leaves append room, so this settles in a few rounds.
        let _ = slot;
        let payload = if inline { size + 4 } else { 12 };
        let mut rounds = 0;
        let (slot, append) = loop {
            let identity = self.identities[token.index].ok_or(RwError::InvalidHandle)?;
            let append = self.plan_append_pair(identity.pair, payload, 0).await?;
            let after = self.identities[token.index].ok_or(RwError::InvalidHandle)?;
            if after.pair == self.follow(identity.pair) && after.id == identity.id {
                let file = self.disk.files.handles[token.index].ok_or(RwError::InvalidHandle)?;
                break (
                    Slot {
                        identity: after,
                        file,
                    },
                    append,
                );
            }
            rounds += 1;
            if rounds > 4 {
                return Err(RwError::NoSpace);
            }
        };
        self.effect = Effect::ReadOnly;
        let result = self
            .build_and_publish(slot, size, input, append, prefix)
            .await;
        let mut file = match result {
            Ok(file) => file,
            Err(error) if self.effect == Effect::ReadOnly => {
                self.invalidate();
                self.work.page.fill(0xff);
                return Err(error);
            }
            Err(_) => return Err(self.poison()),
        };
        file.position = position;
        self.disk.files.handles[token.index] = Some(file);
        Ok(())
    }

    /// Append-site plan for a commit whose tags carry `payload` total payload
    /// bytes (design 4.1 generalization: CREATE+NAME+struct commits are
    /// multi-tag, DELETE and single-struct commits pass their one payload).
    fn plan_append_payload(
        &mut self,
        pair: [u32; 2],
        payload: u32,
        count_delta: i32,
    ) -> Result<Append, RwError> {
        let summary = self.disk.select_pair(pair)?;
        // C's append gate (L2272): `dir->erased && dir->count < 0xff` with
        // the POST-attr count - a segment that would commit to 255 entries
        // compacts (and the split search keeps tail windows < 0xff).
        if (summary.count as i32 + count_delta) >= 0xff {
            return Err(RwError::AppendUnavailable);
        }
        let begin = summary.end_offset;
        let end = (begin + payload + 20).div_ceil(PAGE as u32) * PAGE as u32;
        if begin % PAGE as u32 != 0 || end > BLOCK as u32 || end - begin != PAGE as u32 {
            return Err(RwError::AppendUnavailable);
        }
        // Locate the last covered FCRC. No earlier commit may authorize
        // writing the page following a newer commit.
        let mut offset = 4;
        let mut previous = u32::MAX;
        let mut pending = None;
        let mut committed = None;
        while offset < begin {
            let tag = self.tag(summary.block, offset, previous)?;
            if (tag >> 20) == 0x5ff {
                pending = Some(self.disk.read_u32_le(summary.block, offset + 8)?);
            }
            if matches!(tag >> 20, 0x500 | 0x501) {
                committed = pending.take();
            }
            previous = next_tag(tag);
            offset += 4 + tag_payload_len(tag) as u32;
        }
        self.disk
            .read_bytes(summary.block, begin, &mut self.work.page)?;
        if committed != Some(crc_update(CRC_INIT, &self.work.page))
            || !self.work.page.iter().all(|byte| *byte == 0xff)
            || self
                .disk
                .device
                .0
                .as_mut()
                .ok_or(RwError::InvalidHandle)?
                .page_was_attempted(summary.block, begin)
                .map_err(|_| Error::Io)?
        {
            return Err(RwError::AppendUnavailable);
        }
        let fcrc = if end < BLOCK as u32 {
            self.disk
                .read_bytes(summary.block, end, &mut self.work.page)?;
            // Mark unsafe following pages as unavailable by refusing this
            // operation rather than blessing previously programmed bytes.
            if !self.work.page.iter().all(|byte| *byte == 0xff)
                || self
                    .disk
                    .device
                    .0
                    .as_mut()
                    .ok_or(RwError::InvalidHandle)?
                    .page_was_attempted(summary.block, end)
                    .map_err(|_| Error::Io)?
            {
                return Err(RwError::AppendUnavailable);
            }
            Some(crc_update(CRC_INIT, &self.work.page))
        } else {
            None
        };
        Ok(Append {
            block: summary.block,
            begin,
            end,
            previous: summary.end_tag,
            fcrc,
        })
    }

    /// C `lfs_dir_fetchmatch`/`lfs_dir_fetch` erased derivation (lfs.c
    /// 1328-1355) recomputed from the media: the last commit ends
    /// program-aligned and carries an FCRC blessing the following program
    /// unit as erased. No fit question - C asks that separately, and a full
    /// append site still ends in `goto compact` (lfs.c 2293-2296).
    fn media_erased(&mut self, pair: [u32; 2]) -> Result<bool, RwError> {
        let summary = self.disk.select_pair(pair)?;
        let begin = summary.end_offset;
        if begin % PAGE as u32 != 0 || begin >= BLOCK as u32 {
            return Ok(false);
        }
        let mut offset = 4;
        let mut previous = u32::MAX;
        let mut pending = None;
        let mut committed = None;
        while offset < begin {
            let tag = self.tag(summary.block, offset, previous)?;
            if (tag >> 20) == 0x5ff {
                pending = Some(self.disk.read_u32_le(summary.block, offset + 8)?);
            }
            if matches!(tag >> 20, 0x500 | 0x501) {
                committed = pending.take();
            }
            previous = next_tag(tag);
            offset += 4 + tag_payload_len(tag) as u32;
        }
        let Some(committed) = committed else {
            return Ok(false);
        };
        self.disk
            .read_bytes(summary.block, begin, &mut self.work.page)?;
        Ok(committed == crc_update(CRC_INIT, &self.work.page)
            && !self
                .disk
                .device
                .0
                .as_mut()
                .ok_or(RwError::InvalidHandle)?
                .page_was_attempted(summary.block, begin)
                .map_err(|_| Error::Io)?)
    }

    /// The C placement gate (`lfs_dir_commit` lfs.c 2272 plus the
    /// `goto compact` fallbacks 2293-2331): append iff the pair's C dir
    /// object was fetched as erased AND the folded commit fits the next
    /// program unit; anything else is a compaction that carries the
    /// operation's attrs. `pair_state` is the session's dir-object slot:
    /// fetch points invalidate it, and the snapshot is taken from the media
    /// here on a miss (lfs.c 1328-1355's fetch-time probe, deferred to the
    /// gate because only fold-path ops consume it). A pair that compacted
    /// keeps the stored `false` until the next fetch, exactly like C.
    fn plan_commit(
        &mut self,
        pair: [u32; 2],
        payload: u32,
        count_delta: i32,
    ) -> Result<Placement, RwError> {
        // The append-form gstate flush (C L2301-2322) rides the same commit,
        // so its 16 bytes are budgeted up-front; the compact form folds the
        // delta inside the walk instead.
        let gstate_extra = u32::from(self.append_gstate_flush().is_some()) * 16;
        let erased = match self.pair_state {
            Some((stored, erased)) if same_pair(stored, pair) => erased,
            _ => self.media_erased(pair)?,
        };
        self.pair_state = Some((pair, erased));
        if !erased {
            return Ok(Placement::Compact);
        }
        match self.plan_append_payload(pair, payload + gstate_extra, count_delta) {
            Ok(append) => Ok(Placement::Append(append)),
            Err(RwError::AppendUnavailable) => Ok(Placement::Compact),
            Err(error) => Err(error),
        }
    }

    /// Compaction with an empty attribute list (C
    /// `lfs_dir_splittingcompact(dir, NULL, 0, dir, 0, dir->count)`): the
    /// surviving tag stream of `pair` is rewritten into the half that is not
    /// the active block under `rev + 1` and sealed with a full FCRC/CCRC
    /// commit; the split search may splice whole windows into fresh pairs
    /// exactly like the attr-carrying fold below.
    async fn compact(&mut self, pair: [u32; 2]) -> Result<MetadataSummary, RwError> {
        self.compact_with(pair, &[]).await
    }

    /// Compaction whose candidate stream folds the operation's attrs - the
    /// C shape where the compaction IS the commit: a port of
    /// `lfs_dir_splittingcompact` (C 2126-2231) with the commit's
    /// attr-absorb (`source = dir`, `begin = 0`, `end` = the post-commit
    /// entry count the CREATE/DELETE accounting yields, 2243-2248) plus
    /// the `fixmlist` handling (2356-2400). `compact` is the empty attr
    /// list. Fold rules pinned by the oracle traces: CREATE tags never
    /// land on media; an inserted entry's name and struct tags enter the
    /// candidate stream in the segment that receives the insertion id
    /// (C 928-953 lets attrs ride the same candidate pipe as stream
    /// tags), with candidates at or above that id renumbered +1; the
    /// fold's chain attr replaces the pair's own tail *before* the split
    /// search (C absorbs TAIL attrs at 2250-2255), so a split mkdir
    /// parent's new tail pair inherits the child splice and the head
    /// hard-tails to the split pair.
    ///
    /// LFS-3C.4 WP-02: the C halving split search (2129-2196) finds the
    /// largest tail window `[split, end)` whose filtered size fits the C
    /// fit bound (`min(metadata_max - 40, alignup(metadata_max / 2,
    /// prog_size))` = 2048 at the frozen geometry) and is narrower than
    /// `0xff`; every round splices that window into a fresh pair
    /// (`fold_split`, C `lfs_dir_split` 1881-1912) and re-runs on the
    /// shortened head. The superblock expansion (2198-2228) then moves
    /// the whole remaining window into a fresh pair and re-anchors the
    /// root when the pair is literally `{0, 1}`, the block-cycle
    /// modulus `(block_cycles + 1) | 1` is reached, and more than
    /// `block_count / 8` blocks are free. A final `fold_commit` writes
    /// the head window `[begin, end)`, and open handles are rebound the
    /// way C's fixmlist does: bump over the folded CREATE, then walk the
    /// segment chain, skipping the count subtraction for a tail that is
    /// the (id-preserving) expanded root (2391-2395).
    ///
    /// Deliberate divergences (docs/LFS-3C.4-DESIGN.md): allocation
    /// failure degrades to the unsplit commit like C (2187-2192, media
    /// untouched), a physically oversized window is refused `NoSpace`
    /// before the erase C would attempt.
    ///
    /// CMP-08: a tired pair (C `lfs_dir_needsrelocation`, the same
    /// rev-modulus trigger) outside the superblock anchor is relocated:
    /// `compact_core` writes the compaction into a freshly allocated block
    /// (C 1975-1977, 2096-2118) and this wrapper publishes the new pair
    /// through the flattened `lfs_dir_orphaningcommit` cascade, then runs
    /// `lfs_dir_commit`'s `deorphan(false)` if a parent relocated too.
    async fn compact_with(
        &mut self,
        pair: [u32; 2],
        ops: &[FoldOp<'_>],
    ) -> Result<MetadataSummary, RwError> {
        let (fresh, moved) = self.compact_core(pair, ops, true).await?;
        if let Some(new) = moved {
            let orphans = self.relocate_cascade(pair, new).await?;
            self.after_cascade(orphans).await?;
        }
        Ok(fresh)
    }

    /// The compaction itself (C `lfs_dir_splittingcompact` +
    /// `lfs_dir_compact`): returns the sealed summary and, when the pair was
    /// relocated, the new fetch-ordered pair `[new, source]` (C swaps
    /// `dir->pair` after the commit). `may_relocate` is false only where a
    /// caller cannot follow a moved pair.
    async fn compact_core(
        &mut self,
        pair: [u32; 2],
        ops: &[FoldOp<'_>],
        may_relocate: bool,
    ) -> Result<(MetadataSummary, Option<[u32; 2]>), RwError> {
        let mut insert: Option<FoldInsert<'_>> = None;
        let mut tail_attr: Option<(bool, [u32; 2])> = None;
        for op in ops {
            match *op {
                FoldOp::Insert {
                    id,
                    name_type,
                    name,
                    struct_type,
                    payload,
                } => insert = Some((id, name_type, name, struct_type, payload)),
                FoldOp::Tail { split, tail: t } => tail_attr = Some((split, t)),
            }
        }
        let summary = self.inspect_pair(pair)?;
        let mut dir_split = tail_attr.map_or(summary.split, |(split, _)| split);
        let mut dir_tail = tail_attr.map_or(summary.tail, |(_, tail)| tail);
        // The C-ordered dir object: `pair[0]` is the fetched (source)
        // half, `pair[1]` takes the compacted write (C 1984-1996, swap
        // at 2084).
        let other = if summary.block == pair[0] {
            pair[1]
        } else {
            pair[0]
        };
        let dir_pair = [summary.block, other];
        let begin = 0usize;
        // C's `dir->count` after the attr accounting of 2243-2248: the
        // folded CREATE splices one id in (no caller folds a DELETE).
        let mut end = summary.count + usize::from(insert.is_some());
        loop {
            // C 2129-2173: the halving starts at `begin` and never
            // decreases, moving the largest tail the fit bound allows.
            let mut split = begin;
            while end - split > 1 {
                // WP-02 (PERF-01): one sizing walk per poll (before any erase).
                self.checkpoint().await;
                let (size, _) = self.fold_size(&summary, insert, split, end).await?;
                if end - split < 0xff && size <= HALF_FIT {
                    break;
                }
                split += (end - split) / 2;
            }
            if split == begin {
                break;
            }
            if self
                .fold_split(
                    dir_pair,
                    &mut dir_split,
                    &mut dir_tail,
                    &summary,
                    insert,
                    split,
                    end,
                )
                .await?
            {
                end = split;
            } else {
                // C 2187-2192: no block to split into; the head commit
                // degrades to the unsplit shape.
                break;
            }
        }
        // C 2198-2228: superblock expansion. `tired` tests the fetched
        // revision (the loop's folds have not bumped the dir object);
        // the superblock comparison is C's `lfs_pair_cmp` (any shared
        // block), so the anchor expands whichever half is active.
        let tired = (summary.revision + 1) % (BLOCK_CYCLES + 1) == 0;
        if tired && pairs_overlap(dir_pair, [0, 1]) {
            let blocks = self.disk.geometry.block_count;
            let used = self.fs_used().await?;
            if blocks.saturating_sub(used) > blocks / 8
                && self
                    .fold_split(
                        dir_pair,
                        &mut dir_split,
                        &mut dir_tail,
                        &summary,
                        insert,
                        begin,
                        end,
                    )
                    .await?
            {
                end = 1;
            }
        }
        // CMP-08 (C 1955-1975, 2096-2118): a tired pair that is not the
        // superblock anchor relocates the half being written to a fresh
        // block; the source half keeps the pair identity (`[new, source]`
        // shares a block with the old pair, C `lfs_pair_cmp`). The new
        // block is unreferenced until the cascade commits it, so a power
        // cut anywhere in here leaves the old pair live and the new block
        // free. Allocation failure while tired compacts in place (C
        // 2111-2113 continues with `relocated` set and the same pair; the
        // in-place form writes the same image without the no-op parent and
        // predecessor commits - documented divergence), and so does a full
        // relocation log.
        let mut write_pair = dir_pair;
        if tired
            && may_relocate
            && !pairs_overlap(dir_pair, [0, 1])
            && usize::from(self.reloc_len) < RELOC_LOG
        {
            match self.allocate(None).await {
                Ok(block) => write_pair = [summary.block, block],
                Err(RwError::NoSpace) => {}
                Err(error) => return Err(error),
            }
        }
        let relocated = write_pair != dir_pair;
        let rev = self.disk.read_u32_le(summary.block, 0)?.wrapping_add(1);
        self.relocating = relocated;
        let folded = self
            .fold_commit(
                &summary,
                write_pair,
                rev,
                insert,
                begin,
                end,
                (dir_split, dir_tail),
            )
            .await;
        self.relocating = false;
        let fresh = folded?;
        // C swaps `dir->pair` after a successful compaction: the written
        // half leads.
        let effective = if relocated {
            [write_pair[1], summary.block]
        } else {
            pair
        };
        // `fixmlist` (C 2356-2400) over the open-handle table: bump ids
        // over the folded CREATE, then follow the segment chain while
        // the id left the segment (`while id >= count && split`),
        // skipping the subtraction when the segment's tail is the root
        // pair because an expansion renumbered nothing (2391-2395). The
        // refreshed handle carries the new inline offsets.
        for index in 0..MAX_OPEN_FILES {
            let Some(identity) = self.identities[index] else {
                continue;
            };
            if !same_pair(identity.pair, pair) {
                continue;
            }
            let expected =
                identity.id + usize::from(insert.is_some_and(|(k, ..)| identity.id >= k));
            let old = match self.disk.files.handles[index] {
                Some(old) => old,
                None => return Err(self.poison()),
            };
            let mut segment = fresh;
            let mut segment_pair = if relocated { effective } else { dir_pair };
            let mut id = expected;
            let mut left = self.disk.geometry.block_count / 2;
            while id >= segment.count && segment.split {
                if left == 0 || segment.tail == [INVALID_BLOCK; 2] {
                    return Err(self.poison());
                }
                left -= 1;
                if !pairs_overlap(segment.tail, self.disk.root) {
                    id -= segment.count;
                }
                segment_pair = segment.tail;
                segment = match self.disk.select_pair(segment_pair) {
                    Ok(segment) => segment,
                    Err(_) => return Err(self.poison()),
                };
            }
            let entry = match self.disk.entry_at(segment, id) {
                Ok(entry) => entry,
                Err(_) => return Err(self.poison()),
            };
            let file = match self.disk.file_handle(segment.block, entry) {
                Ok(file) => file,
                Err(_) => return Err(self.poison()),
            };
            let observed = match file.kind {
                FileKind::Inline => 0,
                FileKind::Ctz => 1,
            };
            let expected_kind = match old.kind {
                FileKind::Inline => 0,
                FileKind::Ctz => 1,
            };
            if observed != expected_kind
                || file.size != old.size
                || file.head_block != old.head_block
            {
                return Err(self.poison());
            }
            self.disk.files.handles[index] = Some(FileHandle {
                position: old.position,
                ..file
            });
            self.identities[index] = Some(Identity {
                pair: if same_pair(identity.pair, segment_pair) {
                    identity.pair
                } else {
                    segment_pair
                },
                id,
            });
        }
        // A live cursor on this pair must use the new end tag (same
        // refresh as the create/rename paths).
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, pair) && directory.summary.is_some() {
                directory.summary = Some(fresh);
                directory.pair = effective;
            }
        }
        // C hands the caller the compacted target (`*dir = target`), whose
        // `erased` flag `lfs_dir_alloc` set false, so every later commit
        // through the same session snapshot compacts too until the next
        // fetch refreshes it.
        if let Some((stored, _)) = self.pair_state {
            if same_pair(stored, pair) {
                self.pair_state = Some((effective, false));
            }
        }
        Ok((fresh, relocated.then_some(effective)))
    }

    /// Size and entry count of a fold's candidate stream over the window
    /// `[begin, end)` - the walk behind C's `lfs_dir_commit_size` fits
    /// (2135-2147) and the `lfs_dir_compact` write pass: the filter-
    /// adjusted candidate ids carry the folded CREATE's bump (the attr
    /// tags ride the same candidate stream at the insertion id, and the
    /// C 996-1000 window test runs on the filter-adjusted id), while the
    /// `jdiff` renumbering (`-split`) is a write-side concern applied by
    /// `fold_commit`.
    async fn fold_size(
        &mut self,
        src: &MetadataSummary,
        insert: Option<FoldInsert<'_>>,
        begin: usize,
        end: usize,
    ) -> Result<(u32, usize), RwError> {
        // Folded widths enter the C fit bound exactly like the attrs of
        // `lfs_dir_commit_size` do (tags are 4 bytes over their payload).
        let mut size = 0u32;
        let mut live = 0usize;
        if let Some((k, _, name, _, payload)) = insert {
            if k >= begin && k < end {
                size = size
                    .checked_add(8 + name.len() as u32 + payload.len() as u32)
                    .ok_or(RwError::NoSpace)?;
                live += 1;
            }
        }
        let source = src.block;
        let mut previous = u32::MAX;
        let mut offset = 4u32;
        let mut walked = 0u32;
        while offset < src.end_offset {
            // WP-02 (PERF-01): the walk is read-only and each tag's
            // superseded check scans ahead, so a full walk is the longest
            // stretch without an effect; yield every `FOLD_STRIDE` tags.
            walked += 1;
            if walked.is_multiple_of(FOLD_STRIDE) {
                self.checkpoint().await;
            }
            let tag = self.tag(source, offset, previous)?;
            let next = offset + tag_dsize(tag);
            if next > src.end_offset {
                return Err(Error::Corrupt.into());
            }
            if (tag >> 20) & 0x400 == 0 {
                if let Some(candidate) =
                    self.compact_filter(source, src.end_offset, next, tag, tag)?
                {
                    let cid = ((candidate >> 10) & 0x3ff) as usize;
                    if cid < src.count {
                        let fid = cid + usize::from(insert.is_some_and(|(k, ..)| cid >= k));
                        if fid >= begin && fid < end {
                            size = size.checked_add(tag_dsize(tag)).ok_or(RwError::NoSpace)?;
                            // Entry tags per the read-only scanner's counting
                            // rule (`apply_summary_tag`), superblock name included.
                            if matches!(candidate >> 20, 0x001 | 0x002 | 0x0ff) {
                                live += 1;
                            }
                        }
                    }
                }
            }
            previous = next_tag(tag);
            offset = next;
        }
        Ok((size, live))
    }

    /// Port of `lfs_dir_split` (C 1881-1912): allocate a fresh metadata
    /// pair the way `lfs_dir_alloc` does (1816-1856 - pair[1] first, the
    /// seed revision read from pair[0] and aligned to the block-cycle
    /// modulus), fold the source window into it through the same commit
    /// engine, and splice it in as the head's hard tail. The new pair's
    /// own split/tail inherit the dir object's current values (1891-1893),
    /// so the chain - and a mkdir's absorbed soft-tail splice - continue
    /// *after* the new segment. Returns `false` on allocation failure,
    /// which makes C degrade to an unsplit commit (2187-2192); here that
    /// happens before any media change. A split of the root pair at
    /// `window_begin == 0` re-anchors `self.disk.root` (1906-1909).
    #[allow(clippy::too_many_arguments)]
    async fn fold_split(
        &mut self,
        dir_pair: [u32; 2],
        dir_split: &mut bool,
        dir_tail: &mut [u32; 2],
        src: &MetadataSummary,
        insert: Option<FoldInsert<'_>>,
        window_begin: usize,
        end: usize,
    ) -> Result<bool, RwError> {
        let block1 = match self.allocate(None).await {
            Ok(block) => block,
            Err(RwError::NoSpace) => return Ok(false),
            Err(error) => return Err(error),
        };
        let block0 = match self.allocate(None).await {
            Ok(block) => block,
            Err(RwError::NoSpace) => return Ok(false),
            Err(error) => return Err(error),
        };
        let rev = Self::align_rev(self.rev_of(block0)).wrapping_add(1);
        self.fold_commit(
            src,
            [block0, block1],
            rev,
            insert,
            window_begin,
            end,
            (*dir_split, *dir_tail),
        )
        .await?;
        // The pair swaps after the commit (C 2084): pair[1] - the block
        // allocated first - carries the stream and is the fetched winner.
        *dir_tail = [block1, block0];
        *dir_split = true;
        if pairs_overlap(dir_pair, self.disk.root) && window_begin == 0 {
            self.disk.root = *dir_tail;
        }
        Ok(true)
    }

    /// `lfs_dir_compact` plus `lfs_dir_commitcrc` (C 1953-2122,
    /// 1670-1812): erase `write_pair[1]`, write the revision, every
    /// candidate of the window `[begin, end)` renumbered by `-begin`, the
    /// carried (possibly new) split/tail tag, the gstate flush, then seal
    /// with FCRC/CCRC and read the commit back. The source half stays
    /// byte-intact until the new seal is on the medium, so a power cut at
    /// any erase or program boundary leaves the read-only scanner
    /// selecting the untouched source; the swap becomes visible on the
    /// next mount. A soft tail (`0x600`) is carried exactly like C
    /// 2031-2044, and so is the pending gstate (C 2046-2071, LFS-3C.4
    /// WP-01); a hard tail (`0x601`) now rides along too (WP-02), and the
    /// gstate flush lands in the first fold of a splitting commit exactly
    /// where C's first `lfs_dir_compact` flushes it.
    #[allow(clippy::too_many_arguments)]
    async fn fold_commit(
        &mut self,
        src: &MetadataSummary,
        write_pair: [u32; 2],
        rev: u32,
        insert: Option<FoldInsert<'_>>,
        begin: usize,
        end: usize,
        carry: (bool, [u32; 2]),
    ) -> Result<MetadataSummary, RwError> {
        let summary = *src;
        let source = src.block;
        let target = write_pair[1];
        if target == INVALID_BLOCK {
            return Err(RwError::NoSpace);
        }
        // Physical fit bound before any erase: the candidate stream plus
        // C's 40-byte slack (tail, gstate, crc; C 2149-2155) must fit one
        // block. C instead runs out of `commit.end` at `metadata_max - 8`
        // after already erasing the target - refusing here is strictly
        // less destructive (documented divergence).
        let (size, live) = self.fold_size(src, insert, begin, end).await?;
        if size > (BLOCK - 40) as u32 {
            return Err(RwError::NoSpace);
        }

        self.invalidate();
        let outcome = match self.disk.device.0.as_mut() {
            Some(device) => device.erase(target).await,
            None => return Err(RwError::InvalidHandle),
        };
        if outcome.is_err() {
            return Err(Error::Io.into());
        }
        // From here on the medium has changed. The source half is still
        // intact, but a failed compaction commit may leave partial tags on
        // the target, so every later failure is indeterminate (the next
        // mount re-validates the pair).
        self.effect = Effect::Attempted;

        // Write pass (C 2016-2029): re-emit every surviving candidate,
        // splice-adjusted exactly as the pinned walk decides, payload bytes
        // copied unchanged.
        self.work.page.fill(0xff);
        self.work.page[..4].copy_from_slice(&rev.to_le_bytes());
        let mut writer = CommitWriter {
            buf_base: 0,
            off: 4,
            ptag: u32::MAX,
            crc: crc_update(CRC_INIT, &self.work.page[..4]),
            dirty: true,
        };
        let mut previous = u32::MAX;
        let mut offset = 4u32;
        while offset < summary.end_offset {
            let tag = match self.tag(source, offset, previous) {
                Ok(tag) => tag,
                Err(_) => return Err(self.poison()),
            };
            let dsize = tag_dsize(tag);
            let next = offset + dsize;
            if next > summary.end_offset {
                return Err(self.poison());
            }
            if (tag >> 20) & 0x400 == 0 {
                let candidate =
                    match self.compact_filter(source, summary.end_offset, next, tag, tag) {
                        Ok(Some(candidate))
                            if ((candidate >> 10) & 0x3ff) < summary.count as u32 =>
                        {
                            Some(candidate)
                        }
                        Ok(_) => None,
                        Err(_) => return Err(self.poison()),
                    };
                if let Some(candidate) = candidate {
                    // C's `lfs_dir_traverse` filter (L872-876) bumps a
                    // candidate over every later CREATE, so the materialized
                    // stream carries the post-splice ids. (A folded DELETE
                    // would shrink ids below its own; no caller folds one -
                    // see the `FoldOp` note above.) The window test runs on
                    // the filter-adjusted id (C 996-1000), and the emitted
                    // id is renumbered by `-begin` (the write-side jdiff).
                    let cid = ((candidate >> 10) & 0x3ff) as usize;
                    let fid = cid + usize::from(insert.is_some_and(|(k, ..)| cid >= k));
                    if fid >= begin && fid < end {
                        let out = (candidate & !(0x3ff << 10)) | (((fid - begin) as u32) << 10);
                        self.writer_tag(target, &mut writer, out).await?;
                        self.writer_stream(target, &mut writer, source, offset + 4, dsize - 4)
                            .await?;
                    }
                }
            }
            previous = next_tag(tag);
            offset = next;
        }
        // The pinned traversal consumes the whole source stream before the
        // attrs (lfs.c 928-953), so the folded entry tags land at the end of
        // the candidate stream - never merged by id. The entry rides in the
        // one segment whose window contains its insertion id.
        if let Some((k, name_type, name, struct_type, payload)) = insert {
            if k >= begin && k < end {
                self.fold_entry(
                    target,
                    &mut writer,
                    k - begin,
                    name_type,
                    name,
                    struct_type,
                    payload,
                )
                .await?;
            }
        }
        // C 2031-2044: the pair's chain tag is carried verbatim after the
        // candidates (12 bytes, already inside the fit slack): a soft tail
        // (`0x600`) continues the metadata list, a hard tail (`0x601`) the
        // entry stream (WP-02 folds split segments too). `compact_with`
        // passes the chain state after any attr absorption and split
        // splices, so the head fold carries its new hard tail here.
        let (carry_split, carry_tail) = carry;
        if carry_tail != [INVALID_BLOCK; 2] {
            self.writer_tag(
                target,
                &mut writer,
                (0x600 + u32::from(carry_split)) << 20 | 0x3ff << 10 | 8,
            )
            .await?;
            self.writer_bytes(target, &mut writer, &carry_tail[0].to_le_bytes(), true)
                .await?;
            self.writer_bytes(target, &mut writer, &carry_tail[1].to_le_bytes(), true)
                .await?;
        }

        // C 2046-2071: carry pending gstate through the compaction. Compact
        // folds the pair's current on-disk gstate (the pre-swap winner's
        // newest MOVESTATE) first and writes only a non-zero folded delta -
        // unlike the append path, which checks zero before folding. The
        // erased target's newest MOVESTATE after the commit is exactly
        // `gstate_flush`, verified below.
        // A relocating compaction (C `relocated`, 2047-2050) carries only
        // `gdelta` and the pair's own state: the new block is not
        // referenced yet, so the pending delta must ride the cascade
        // commit that publishes it.
        let mut gstate_delta = Gstate::default();
        if !self.relocating {
            gstate_delta = self.gdisk;
            gstate_delta.xor(&self.gstate);
        }
        gstate_delta.xor(&self.gdelta);
        gstate_delta.tag &= !0x3ff;
        // C fetches the old delta from the destination directory object.
        // A fresh split pair has none even though its entries are copied
        // from the same source that the head compaction still replaces.
        if write_pair.contains(&source) {
            gstate_delta.xor(&Gstate::from_le(summary.recovery_state));
        }
        let gstate_flush = if gstate_delta.is_zero() {
            [0u8; 12]
        } else {
            let payload = gstate_delta.to_le();
            self.writer_tag(target, &mut writer, 0x7ff << 20 | 0x3ff << 10 | 12)
                .await?;
            self.writer_bytes(target, &mut writer, &payload, true)
                .await?;
            payload
        };

        // Seal (C `lfs_dir_commitcrc` 1670-1812). Padding between CRC
        // commits is never programmed (the medium stays erased there) and
        // never CRCed; each CRC commit resets the running CRC. Only the
        // final segment carries the optional FCRC over the following erased
        // program unit, read back from the medium.
        let end_seal = (writer.off + 20)
            .min(BLOCK as u32)
            .next_multiple_of(PAGE as u32);
        let mut off1 = 0u32;
        let mut crc1 = 0u32;
        let mut seal_tag = 0u32;
        while writer.off < end_seal {
            let base = writer.off + 4;
            if base >= end_seal {
                return Err(self.poison());
            }
            let mut noff = (end_seal - base).min(0x3fe) + base;
            if noff < end_seal {
                // leave room for one more CCRC record (4+4)
                noff = noff.min(end_seal - 20);
            }
            let mut eperturb = 0xffu8;
            if noff >= end_seal && noff <= BLOCK as u32 - PAGE as u32 {
                // The following program unit is read back through the disk
                // read cache (never the commit buffer) so the buffered
                // segment bytes survive the seal.
                self.invalidate();
                eperturb = match self.disk.read_byte(target, noff) {
                    Ok(byte) => byte,
                    Err(_) => return Err(self.poison()),
                };
                let mut fcrc = CRC_INIT;
                if self
                    .disk
                    .crc_range(target, noff, PAGE as u32, &mut fcrc)
                    .is_err()
                {
                    return Err(self.poison());
                }
                let fcrc_tag = 0x5ff << 20 | 0x3ff << 10 | 8;
                self.writer_tag(target, &mut writer, fcrc_tag).await?;
                for word in [PAGE as u32, fcrc] {
                    self.writer_bytes(target, &mut writer, &word.to_le_bytes(), true)
                        .await?;
                }
            }
            // CCRC tag, then its CRC word: the word completes the segment but
            // never feeds the checksum it seals, so it is buffered raw. The
            // size field spans from just past the CCRC tag to `noff`, measured
            // after any FCRC advanced the write position (C 1743-1745 uses the
            // post-FCRC `commit->off`).
            let ccrc = (0x500 + u32::from((0xff ^ eperturb) >> 7)) << 20
                | 0x3ff << 10
                | (noff - (writer.off + 4));
            self.writer_tag(target, &mut writer, ccrc).await?;
            if off1 == 0 {
                off1 = writer.off;
                crc1 = writer.crc;
            }
            let crc_value = writer.crc;
            self.writer_bytes(target, &mut writer, &crc_value.to_le_bytes(), false)
                .await?;
            seal_tag = ccrc;
            let ptag = ccrc ^ ((0x80 & !u32::from(eperturb)) << 24);
            self.writer_seek(target, &mut writer, noff, ptag).await?;
        }
        self.writer_finish(target, &mut writer).await?;
        if off1 == 0 || writer.off != end_seal || !writer.off.is_multiple_of(PAGE as u32) {
            return Err(self.poison());
        }

        // C 1780-1809: re-read the commit from the medium and check the
        // non-padding checksum, then that the CRC word completes the chain
        // to zero.
        self.invalidate();
        let mut crc = CRC_INIT;
        if self.disk.crc_range(target, 0, off1, &mut crc).is_err() {
            return Err(self.poison());
        }
        if crc != crc1 {
            return Err(self.poison());
        }
        if self.disk.crc_range(target, off1, 4, &mut crc).is_err() {
            return Err(self.poison());
        }
        if crc != 0 {
            return Err(self.poison());
        }

        self.barrier().await?;
        self.invalidate();
        let fresh = match self.inspect_pair(write_pair) {
            Ok(fresh) => fresh,
            Err(_) => return Err(self.poison()),
        };
        // C 2082-2087: the compaction is acknowledged only if the swap is
        // observable with the bumped revision, filtered count, and seal.
        if fresh.block != target {
            return Err(self.poison());
        }
        if fresh.revision != rev {
            return Err(self.poison());
        }
        // WP-01: the erased target's newest MOVESTATE must read back exactly
        // the flush written above (all-zero when no flush was emitted). The
        // sealed tail is the fold's carried value.
        if fresh.split != carry_split
            || fresh.tail != carry_tail
            || fresh.recovery_state != gstate_flush
        {
            return Err(self.poison());
        }
        if fresh.count != live {
            return Err(self.poison());
        }
        if fresh.end_offset != end_seal {
            return Err(self.poison());
        }
        if fresh.end_tag != seal_tag {
            return Err(self.poison());
        }

        // C 2088-2095: the compaction adopts the in-memory gstate unless it
        // relocated (CMP-08), in which case `gdisk` stays put. A splitting commit's
        // FIRST fold (a tail pair) therefore carries the flush - like C,
        // where every `lfs_dir_compact` clears `gdelta` and adopts
        // `gdisk`, leaving later folds of the same commit with a zero
        // delta. The fixmlist handle rebinding and the `pair_state`
        // refresh happen once in `compact_with`.
        self.gdelta = Gstate::default();
        if !self.relocating {
            self.gdisk = self.gstate;
        }
        Ok(fresh)
    }

    /// Emit an inserted entry's name + struct tag pair into the fold stream
    /// (the compacted form of a `CREATE` attr; the CREATE/DELETE bookkeeping
    /// tags themselves are consumed by the id arithmetic and never written).
    #[allow(clippy::too_many_arguments)]
    async fn fold_entry(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
        id: usize,
        name_type: u32,
        name: &[u8],
        struct_type: u32,
        payload: &[u8],
    ) -> Result<(), RwError> {
        self.writer_tag(
            target,
            writer,
            name_type << 20 | (id as u32) << 10 | name.len() as u32,
        )
        .await?;
        self.writer_bytes(target, writer, name, true).await?;
        self.writer_tag(
            target,
            writer,
            struct_type << 20 | (id as u32) << 10 | payload.len() as u32,
        )
        .await?;
        self.writer_bytes(target, writer, payload, true).await
    }

    /// C `lfs_dir_traverse_filter` (852-879) applied to one candidate tag:
    /// scan every tag following the candidate; kill it when a later tag is
    /// redundant with it under the pinned mask, or a later DELETE names the
    /// candidate's (possibly adjusted) id. Otherwise accumulate the splice id
    /// adjustment from later CREATE/DELETE tags: chunk is always 0 for tags
    /// this filesystem writes, so the delta is `+1` for CREATE and `-1` for
    /// DELETE (C 873-875). Returns the adjusted candidate, or `None` when the
    /// candidate dies. Candidates are only called with `0x400`-clear tags, so
    /// C's `lfs_tag_isdelete(*filtertag)` branch is provably inert.
    fn compact_filter(
        &mut self,
        block: u32,
        end_offset: u32,
        mut offset: u32,
        mut previous: u32,
        mut filter: u32,
    ) -> Result<Option<u32>, RwError> {
        while offset < end_offset {
            let tag = self.tag(block, offset, previous)?;
            previous = next_tag(tag);
            offset = offset.checked_add(tag_dsize(tag)).ok_or(Error::Corrupt)?;
            let mask = if tag & (0x100 << 20) != 0 {
                0x7ff << 20 | 0x3ff << 10
            } else {
                0x700 << 20 | 0x3ff << 10
            };
            if (mask & tag) == (mask & filter)
                || ((tag >> 20) & 0x7ff == 0x4ff && (tag >> 10) & 0x3ff == (filter >> 10) & 0x3ff)
            {
                return Ok(None);
            }
            // SPLICE (type1 == 0x400): later CREATE/DELETE at id <= the
            // candidate id shift the candidate id (C 872-876). The delta is
            // the signed low byte of the tag type, the same rule the
            // read-only replay applies.
            if (tag >> 20) & 0x700 == 0x400 && (tag >> 10) & 0x3ff <= (filter >> 10) & 0x3ff {
                let id = (((filter >> 10) & 0x3ff) as isize + splice(tag >> 20 & 0x7ff)) as u32;
                filter = (filter & !(0x3ff << 10)) | (id & 0x3ff) << 10;
            }
        }
        Ok(Some(filter))
    }

    async fn writer_program(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
    ) -> Result<(), RwError> {
        let outcome = match self.disk.device.0.as_mut() {
            Some(device) => {
                device
                    .program(target, writer.buf_base, &self.work.page)
                    .await
            }
            None => return Err(self.poison()),
        };
        if outcome.is_err() {
            return Err(self.poison());
        }
        self.work.page.fill(0xff);
        writer.buf_base += PAGE as u32;
        writer.dirty = false;
        Ok(())
    }

    /// Append bytes at the logical cursor of the shared `work.page` buffer,
    /// programming each page as it fills. Invariant: the cursor is always
    /// inside the buffered page (`writer_program` runs at the exact fill).
    async fn writer_bytes(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
        mut bytes: &[u8],
        crced: bool,
    ) -> Result<(), RwError> {
        while !bytes.is_empty() {
            let cursor = (writer.off - writer.buf_base) as usize;
            let n = bytes.len().min(PAGE - cursor);
            self.work.page[cursor..cursor + n].copy_from_slice(&bytes[..n]);
            if crced {
                writer.crc = crc_update(writer.crc, &self.work.page[cursor..cursor + n]);
            }
            writer.off += n as u32;
            writer.dirty = true;
            if n == PAGE - cursor {
                self.writer_program(target, writer).await?;
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }

    /// Stream `left` payload bytes from `source` straight into the commit
    /// buffer at the logical cursor: no staging copy (the single-page
    /// budget of design 3.3). The disk read cache is the only other buffer
    /// touched, and it never aliases the commit buffer.
    async fn writer_stream(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
        source: u32,
        mut at: u32,
        mut left: u32,
    ) -> Result<(), RwError> {
        while left != 0 {
            let cursor = (writer.off - writer.buf_base) as usize;
            let n = left.min((PAGE - cursor) as u32) as usize;
            if self
                .disk
                .read_bytes(source, at, &mut self.work.page[cursor..cursor + n])
                .is_err()
            {
                return Err(self.poison());
            }
            writer.crc = crc_update(writer.crc, &self.work.page[cursor..cursor + n]);
            writer.off += n as u32;
            writer.dirty = true;
            if n == PAGE - cursor {
                self.writer_program(target, writer).await?;
            }
            at += n as u32;
            left -= n as u32;
        }
        Ok(())
    }

    async fn writer_tag(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
        tag: u32,
    ) -> Result<(), RwError> {
        let word = (tag ^ writer.ptag).to_be_bytes();
        self.writer_bytes(target, writer, &word, true).await?;
        writer.ptag = tag;
        Ok(())
    }

    /// Advance the logical write position past seal padding. Pages that
    /// hold only padding stay unprogrammed (erased) unless the buffered
    /// page still needs flushing, exactly like the C program cache.
    async fn writer_seek(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
        off: u32,
        ptag: u32,
    ) -> Result<(), RwError> {
        while off >= writer.buf_base + PAGE as u32 {
            if writer.dirty {
                self.writer_program(target, writer).await?;
            } else {
                writer.buf_base += PAGE as u32;
            }
        }
        writer.off = off;
        writer.ptag = ptag;
        writer.crc = CRC_INIT;
        Ok(())
    }

    /// Flush the buffered page, the equivalent of the trailing
    /// `lfs_bd_sync` of `lfs_dir_commitcrc`.
    async fn writer_finish(
        &mut self,
        target: u32,
        writer: &mut CommitWriter,
    ) -> Result<(), RwError> {
        if writer.dirty {
            self.writer_program(target, writer).await?;
        }
        Ok(())
    }

    /// Plan an append, compacting the pair once first when the active half
    /// cannot fit another fresh page (C runs `lfs_dir_splittingcompact`
    /// whenever the append-fit test fails). Compaction that would require
    /// a split refuses with `NoSpace` before touching the medium, so the
    /// caller's contract is unchanged.
    async fn plan_append_pair(
        &mut self,
        pair: [u32; 2],
        payload: u32,
        count_delta: i32,
    ) -> Result<Append, RwError> {
        // The append gstate flush (C L2301-2322) rides the same commit, so
        // its 16 bytes (tag + payload) are budgeted up-front. The fold can
        // only cancel the payload, never remove the tag once the masked
        // pre-fold delta is non-zero, so the pre-fold predicate is the
        // conservative size question. `compact` below performs the
        // compact-form flush itself and cleans `gdisk`/`gdelta` on success,
        // so the retry never needs the extra again.
        let gstate_extra = u32::from(self.append_gstate_flush().is_some()) * 16;
        match self.plan_append_payload(pair, payload + gstate_extra, count_delta) {
            Err(RwError::AppendUnavailable) => {
                self.compact(pair).await?;
                // WP-02: the plain compaction runs the split search, so the
                // compacted head always carries at most the fit-bound window
                // and fresh append room. A failing retry means the page-fit
                // geometry itself (or a 0xff post-commit count); the
                // internal `AppendUnavailable` still never escapes.
                // CMP-08: a relocated pair is planned at its new address
                // (callers `follow` the pairs they hold), and a relocating
                // compaction leaves the gstate flush pending unless the
                // cascade already carried it, so the budget is re-derived.
                let pair = self.follow(pair);
                let gstate_extra = u32::from(self.append_gstate_flush().is_some()) * 16;
                self.plan_append_payload(pair, payload + gstate_extra, count_delta)
                    .map_err(|error| match error {
                        RwError::AppendUnavailable => RwError::NoSpace,
                        other => other,
                    })
            }
            other => other,
        }
    }

    fn prefix_size(&self, old: FileHandle, size: u32, input: &[u8]) -> Result<u32, RwError> {
        if old.kind != FileKind::Ctz {
            return Ok(0);
        }
        if input.is_empty() && size <= old.size {
            return Ok(size);
        }
        let unchanged = if input.is_empty() {
            old.size
        } else {
            old.size.min(old.position)
        };
        let (index, offset) = ctz_index(BLOCK, unchanged as usize)?;
        let header = header_size(index);
        Ok(unchanged - (offset - header) as u32)
    }

    /// C `lfs_alloc_ckpoint` (L615): the checkpoint covers the whole ring,
    /// not just the current window.
    fn la_ckpoint_reset(&mut self) {
        self.la_ckpoint = self.disk.geometry.block_count as i32;
    }

    /// Start of a C operation that calls `lfs_alloc_ckpoint` up front
    /// (mkdir); no in-flight candidate block is reserved for rescans.
    fn la_begin(&mut self) {
        self.la_pending = NO_PENDING;
        self.la_ckpoint_reset();
    }

    /// C `lfs_alloc_drop` (L620): abandon the current window.
    fn la_drop(&mut self) {
        self.la_next = 0;
        self.la_size = 0;
        self.la_ckpoint_reset();
    }

    /// LFS-5: `fill_window` for the writer, yielding at a cooperative
    /// checkpoint after every metadata pair (and its CTZ chains).
    async fn scan_window(
        &mut self,
        candidate: Option<Chain>,
        unlinked: u32,
    ) -> Result<(), RwError> {
        self.fill_begin()?;
        let mut pair = self.disk.root;
        let mut left = self.disk.geometry.block_count / 2;
        while pair != [INVALID_BLOCK; 2] {
            if left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = self.fill_pair(pair, false)?;
            self.checkpoint().await;
        }
        self.fill_end(candidate, unlinked)
    }

    /// LFS-5 cooperative checkpoint: the writer's yield point inside long
    /// read-only loops (one metadata pair per step). The synchronous writer
    /// (build.rs) replaces it with a no-op. Never between a medium operation
    /// and the state update that records it, so a drop here leaves the
    /// medium at an operation boundary.
    async fn checkpoint(&mut self) {
        if let Some(device) = self.disk.device.0.as_mut() {
            device.checkpoint().await;
        }
    }

    /// C `lfs_alloc_scan` (L641): slide the ring window forward, clear the
    /// bitmap, and mark every committed block reachable from metadata.
    async fn la_scan(&mut self) -> Result<(), RwError> {
        let count = self.disk.geometry.block_count;
        self.la_start = (self.la_start + self.la_next as u32) % count;
        self.la_next = 0;
        // C L646: size = min(lookahead_size, ckpoint); the window may wrap
        // past the ring end (ckpoint <= block_count keeps indices unique).
        let ck = self.la_ckpoint.max(0) as u32;
        self.la_size = WINDOW.min(ck) as u16;
        self.scan_window(None, INVALID_BLOCK).await
    }

    /// C `lfs_alloc` (L666) verbatim: the inner loop stops *at* (not past)
    /// the next free bit, so subsequent allocations resume exactly there.
    async fn la_alloc(&mut self) -> Result<u32, RwError> {
        loop {
            while self.la_next < self.la_size {
                if !self.in_use(self.la_next as u32) {
                    let mut block = self.la_start + self.la_next as u32;
                    let count = self.disk.geometry.block_count;
                    if block >= count {
                        block -= count;
                    }
                    loop {
                        self.la_next += 1;
                        self.la_ckpoint -= 1;
                        if self.la_next >= self.la_size || !self.in_use(self.la_next as u32) {
                            return Ok(block);
                        }
                    }
                } else {
                    self.la_next += 1;
                    self.la_ckpoint -= 1;
                }
            }
            if self.la_ckpoint <= 0 {
                return Err(RwError::NoSpace);
            }
            self.la_scan().await?;
        }
    }

    fn in_use(&self, index: u32) -> bool {
        self.work.used[(index / 8) as usize] & (1 << (index % 8)) != 0
    }

    /// Total-free check used by create/write pre-flights. C has no explicit
    /// pre-flight; it fails inside interleaved `lfs_alloc`/`lfs_dir_alloc`
    /// calls, so this scan-based total-free count only approximates the exact
    /// failure ordering (documented divergence).
    async fn check_space(&mut self, size: u32, prefix: u32) -> Result<(), RwError> {
        let count = self.disk.geometry.block_count;
        let last = ctz_index(BLOCK, (size - 1) as usize)?.0;
        let first = ctz_index(BLOCK, prefix as usize)?.0;
        let mut needed = if prefix == size {
            0
        } else {
            (last + 1 - first) as u32
        };
        if needed == 0 {
            return Ok(());
        }
        // Scan the whole ring without disturbing allocator state. The
        // preflight overwrites `work.used` with its own window marks, so the
        // live window bitmap must be saved and restored with the window
        // indices - resuming allocation over foreign bits would hand out
        // in-use blocks (up to and including the root pair).
        let save = (self.la_start, self.la_next, self.la_size);
        let saved_used = self.work.used;
        let mut covered = 0u32;
        let mut result = Ok(());
        while covered < count && needed > 0 {
            self.la_start = covered;
            self.la_size = WINDOW.min(count - covered) as u16;
            if let Err(error) = self.scan_window(None, INVALID_BLOCK).await {
                result = Err(error);
                break;
            }
            for index in 0..self.la_size as u32 {
                if needed == 0 {
                    break;
                }
                if !self.in_use(index) {
                    needed -= 1;
                }
            }
            covered += self.la_size as u32;
        }
        self.la_start = save.0;
        self.la_next = save.1;
        self.la_size = save.2;
        self.work.used = saved_used;
        result?;
        if needed == 0 {
            Ok(())
        } else {
            Err(RwError::NoSpace)
        }
    }

    /// C `lfs_fs_size_` (L5188-5196): the traversal-set block count.
    /// Ported as the allocator's coverage walk - every window of the ring
    /// with `fill_window`, counting marked blocks - under the same
    /// save/restore discipline as `check_space` (a foreign bitmap must
    /// never resume a live allocation window).
    async fn fs_used(&mut self) -> Result<u32, RwError> {
        let count = self.disk.geometry.block_count;
        let save = (self.la_start, self.la_next, self.la_size);
        let saved_used = self.work.used;
        let mut covered = 0u32;
        let mut used = 0u32;
        let mut result = Ok(());
        while covered < count {
            self.la_start = covered;
            self.la_size = WINDOW.min(count - covered) as u16;
            if let Err(error) = self.scan_window(None, INVALID_BLOCK).await {
                result = Err(error);
                break;
            }
            for index in 0..self.la_size as u32 {
                if self.in_use(index) {
                    used += 1;
                }
            }
            covered += self.la_size as u32;
        }
        self.la_start = save.0;
        self.la_next = save.1;
        self.la_size = save.2;
        self.work.used = saved_used;
        result?;
        Ok(used)
    }

    /// C-compatible single-block allocation for the data-write path. The
    /// candidate chain (C's in-flight mlist) stays reserved across rescans.
    async fn allocate(&mut self, candidate: Option<Chain>) -> Result<u32, RwError> {
        self.la_pending = candidate.unwrap_or(NO_PENDING);
        self.la_alloc().await
    }

    async fn build_and_publish(
        &mut self,
        slot: Slot,
        size: u32,
        input: &[u8],
        append: Append,
        prefix: u32,
    ) -> Result<FileHandle, RwError> {
        let chain = if size > INLINE_MAX {
            let chain = self.build_chain(slot.file, input, size, prefix).await?;
            self.barrier().await?;
            Some(chain)
        } else {
            None
        };
        self.work.page.fill(0xff);
        let mut cursor = 0;
        let mut previous = append.previous;
        let length = if chain.is_some() { 8 } else { size as usize };
        let kind = if chain.is_some() { 0x202 } else { 0x201 };
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            kind << 20 | (slot.identity.id as u32) << 10 | length as u32,
        );
        if let Some(chain) = chain {
            self.work.page[cursor..cursor + 4].copy_from_slice(&chain.head.to_le_bytes());
            self.work.page[cursor + 4..cursor + 8].copy_from_slice(&size.to_le_bytes());
        } else {
            fill_payload(
                &mut self.disk,
                slot.file,
                input,
                0,
                &mut self.work.page[cursor..cursor + length],
            )?;
        }
        cursor += length;
        self.seal_and_program(
            &append,
            cursor,
            &mut previous,
            Seal::Append {
                pair: slot.identity.pair,
            },
        )
        .await?;
        let summary = self.disk.select_pair(slot.identity.pair)?;
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
        {
            return Err(Error::Corrupt.into());
        }
        let entry = self.disk.entry_at(summary, slot.identity.id)?;
        let file = self.disk.file_handle(summary.block, entry)?;
        if file.size != size || file.head_block != chain.map_or(INVALID_BLOCK, |chain| chain.head) {
            return Err(Error::Corrupt.into());
        }
        // Append leaves all other IDs and inline offsets unchanged. A live
        // cursor on this pair must use the new end tag when it decodes sizes.
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, slot.identity.pair) && directory.summary.is_some() {
                directory.summary = Some(summary);
            }
        }
        Ok(file)
    }

    /// Appends the padding end tag and CCRC to the composed page, programs it
    /// at the planned append site, crosses the barrier, and verifies the full
    /// page byte-for-byte through readback. `previous` advances to the end tag.
    /// C `lfs_dir_append` L2301-2306: the masked gstate delta that makes an
    /// append commit carry a MOVESTATE attribute. Only the bit31 has-orphans
    /// mirror and move bits survive the mask, so orphan counts never reach
    /// the media un-masked (mount re-derives them via the invalid-tag bump).
    fn append_gstate_flush(&self) -> Option<Gstate> {
        let mut delta = self.gstate;
        delta.xor(&self.gdisk);
        delta.xor(&self.gdelta);
        delta.tag &= !0x3ff;
        (!delta.is_zero()).then_some(delta)
    }

    /// C `lfs_fs_preporphans` L4903-4911. `gstate`/`gdisk` bookkeeping only;
    /// the media side rides the next commit's flush.
    fn preporphans(&mut self, orphans: i8) {
        // C asserts `size > 0 || orphans >= 0` (L4904). The one reachable
        // underflow is C's own: a nested relocation's `deorphan(false)`
        // zeroes the count under an operation's open orphan bracket (mkdir
        // split parent), whose closing -1 then finds zero. Saturate.
        if orphans < 0 && self.gstate.tag & 0x1ff < u32::from(orphans.unsigned_abs()) {
            self.gstate.tag &= !0x1ff;
            self.gstate.tag &= !0x8000_0000;
            self.gstate.tag |= u32::from(self.gstate.tag & 0x3ff != 0) << 31;
            return;
        }
        let tag = self.gstate.tag.wrapping_add(orphans as u32);
        self.gstate.tag = (tag & !0x8000_0000) | u32::from(tag & 0x3ff != 0) << 31;
    }

    /// C `lfs_fs_pred` L4805-4833: walk the tail chain from the root and
    /// return the pair whose soft/hard tail names `target`. Tortoise-and-hare
    /// is replaced by the mount-time `block_count / 2` chain cap. Like C the
    /// walk starts at the superblock anchor `{0, 1}` (an expanded root has
    /// the anchor as predecessor) and matches with `lfs_pair_cmp` (any
    /// shared block), so a relocated pair still finds the link that names
    /// its old address.
    async fn fs_pred(&mut self, target: [u32; 2]) -> Result<[u32; 2], RwError> {
        let mut pair = [0, 1];
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            if summary.tail == [INVALID_BLOCK; 2] {
                return Err(Error::NotFound.into());
            }
            if pairs_overlap(summary.tail, target) {
                return Ok(pair);
            }
            if left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    /// C `lfs_fs_parent` L4865-4894: find the pair holding a live
    /// `DIRSTRUCT` entry whose payload equals `target` (the fetchmatch
    /// replay makes spliced-out entries invisible, as C's besttag
    /// invalidation L1256-1262 does). Returns holder pair, entry id, and the
    /// payload as stored. Hard-tail edges are not DIRSTRUCTs and never
    /// match, matching C's fetch mask. The walk starts at `{0, 1}` and the
    /// payload test is `lfs_pair_cmp` (C `lfs_fs_parent_match`), so a
    /// half-orphan's parent - whose DIRSTRUCT already names the relocated
    /// pair - is still found from the stale chain link (CMP-08).
    async fn fs_parent(&mut self, target: [u32; 2]) -> Result<Option<ParentHit>, RwError> {
        let mut pair = [0, 1];
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            self.checkpoint().await;
            let summary = self.disk.select_pair(pair)?;
            let mut next = 0;
            while let Some((edge, slot)) = self.disk.next_child(summary, next)? {
                if slot < summary.count && pairs_overlap(edge, target) {
                    return Ok(Some((pair, slot, edge)));
                }
                next = slot + 1;
            }
            if summary.tail == [INVALID_BLOCK; 2] {
                return Ok(None);
            }
            if left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            pair = summary.tail;
        }
    }

    /// The single-attribute TAIL commit of C `lfs_dir_drop` L1867-1874 and
    /// the deorphan splice L5100-5103: `TAIL + split` (0x600/0x601, id
    /// 0x3ff, 8 B) written verbatim, then the shared seal (which carries any
    /// pending gstate flush). A bare TAIL splice never splices ids, so no
    /// handle remap is required; the walker-open gate (`Busy`) keeps entry
    /// cursors out of the window.
    async fn commit_tail(
        &mut self,
        pair: [u32; 2],
        split: bool,
        tail: [u32; 2],
    ) -> Result<(), RwError> {
        if let Some(moved) = self.commit_tail_core(pair, split, tail).await? {
            let orphans = self.relocate_cascade(pair, moved).await?;
            self.after_cascade(orphans).await?;
        }
        Ok(())
    }

    /// `commit_tail` without the relocation cascade: returns the pair's new
    /// address when its (fold-placed) compaction relocated it. Deorphan
    /// commits through this so that nothing reachable from `deorphan`
    /// leads back to `compact_with` or `deorphan` - the call graph stays
    /// acyclic (no recursion; the static stack bound needs it).
    async fn commit_tail_core(
        &mut self,
        pair: [u32; 2],
        split: bool,
        tail: [u32; 2],
    ) -> Result<Option<[u32; 2]>, RwError> {
        // C callers (`lfs_fs_deorphan`, `lfs_remove_`'s drop via
        // `lfs_fs_pred`) commit on a pred dir object they fetched moments
        // ago, so placement starts from the pred pair's media state, not a
        // snapshot any earlier op left behind.
        self.pair_state = None;
        match self.plan_commit(pair, 12, 0)? {
            Placement::Append(append) => {
                self.work.page.fill(0xff);
                let mut cursor = 0;
                let mut previous = append.previous;
                put_tag(
                    &mut self.work.page,
                    &mut cursor,
                    &mut previous,
                    (0x600 + u32::from(split)) << 20 | (0x3ff << 10) | 8,
                );
                for block in tail {
                    self.work.page[cursor..cursor + 4].copy_from_slice(&block.to_le_bytes());
                    cursor += 4;
                }
                self.seal_and_program(&append, cursor, &mut previous, Seal::Append { pair })
                    .await?;
                let summary = self.disk.select_pair(pair)?;
                if summary.block != append.block
                    || summary.end_offset != append.end
                    || summary.end_tag != previous
                {
                    return Err(Error::Corrupt.into());
                }
                self.inspect_tags(summary)?;
                if let Some(directory) = self.disk.directory.as_mut() {
                    if same_pair(directory.pair, pair) && directory.summary.is_some() {
                        directory.summary = Some(summary);
                    }
                }
            }
            Placement::Compact => {
                return Ok(self
                    .compact_core(pair, &[FoldOp::Tail { split, tail }], true)
                    .await?
                    .1);
            }
        }
        Ok(None)
    }

    /// CMP-08: the address a pair held by the running operation has now -
    /// `pair` itself unless a relocation in this operation retired it. The
    /// log is per-operation (`ready` clears it), so the mapping chains at
    /// most `RELOC_LOG` times.
    fn follow(&self, pair: [u32; 2]) -> [u32; 2] {
        let mut current = pair;
        for _ in 0..RELOC_LOG {
            let Some(&(_, new)) = self.relocs[..usize::from(self.reloc_len)]
                .iter()
                .find(|(old, _)| same_pair(*old, current))
            else {
                break;
            };
            current = new;
        }
        current
    }

    /// The in-memory half of one relocation step (C `orphaningcommit`
    /// 2481-2498): log it, re-anchor the root and every tracked object
    /// (open handles, the directory walker, the placement snapshot). A
    /// pending move whose source pair moved is re-pointed: the retarget
    /// rides the cascade commit that publishes the new pair, so the medium
    /// never records a move into a pair it no longer references (Rust's
    /// append-first planner relocates before a source DELETE is written,
    /// where C folds the DELETE into the relocating compaction).
    fn note_relocation(&mut self, old: [u32; 2], new: [u32; 2]) {
        let len = usize::from(self.reloc_len);
        if len < RELOC_LOG {
            self.relocs[len] = (old, new);
            self.reloc_len += 1;
        }
        if pairs_overlap(old, self.disk.root) {
            self.disk.root = new;
        }
        for identity in self.identities.iter_mut().flatten() {
            if same_pair(identity.pair, old) {
                identity.pair = new;
            }
        }
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, old) {
                directory.pair = new;
            }
        }
        if let Some((stored, _)) = self.pair_state {
            if same_pair(stored, old) {
                self.pair_state = None;
            }
        }
        if self.gstate.has_move() && same_pair(self.gstate.pair, old) {
            self.gstate.pair = new;
        }
    }

    /// C `lfs_gstate_hasmovehere` + `lfs_fs_prepmove(0x3ff)`: a pending
    /// move whose source lives in `pair` is completed by the commit about
    /// to land there (C 2512-2521, 2545-2553); returns the id to delete.
    fn take_move_here(&mut self, pair: [u32; 2]) -> Option<usize> {
        if self.gstate.has_move() && pairs_overlap(self.gstate.pair, pair) {
            let id = ((self.gstate.tag >> 10) & 0x3ff) as usize;
            self.prepmove(None);
            Some(id)
        } else {
            None
        }
    }

    /// The flattened relocation loop of C `lfs_dir_orphaningcommit`
    /// (2478-2589) after `compact_core` moved `old` to `new`: point the
    /// parent's DIRSTRUCT at the new pair under an orphan mark, then the
    /// chain predecessor's tail, following relocations of those commits in
    /// turn (a parent that relocates restarts the loop on itself and leaves
    /// the child's predecessor desynced, reported as `orphans`). No
    /// recursion: every cascade commit is a non-cascading `commit_link`.
    ///
    /// Crash safety: until the parent commit lands the old pair stays live
    /// and the new block is unreferenced; after it, a stale predecessor
    /// link is a half-orphan carried by the persisted orphan count (C's
    /// `preporphans(+1)` rides that commit), healed by `deorphan`; the
    /// predecessor commit clears the mark.
    async fn relocate_cascade(&mut self, old: [u32; 2], new: [u32; 2]) -> Result<bool, RwError> {
        let (mut lpair, mut ldir) = (old, new);
        let mut orphans = false;
        let mut guard = self.disk.geometry.block_count;
        loop {
            if guard == 0 {
                return Err(Error::Corrupt.into());
            }
            guard -= 1;
            self.note_relocation(lpair, ldir);
            let parent = self.fs_parent(lpair).await?;
            let hasparent = parent.is_some();
            if let Some((ppair, mut id, _)) = parent {
                // A parent implies a predecessor, so this always creates an
                // orphan until the predecessor commit below.
                self.preporphans(1);
                let moveid = self.take_move_here(ppair);
                if moveid.is_some_and(|moved| moved < id) {
                    id -= 1;
                }
                let tag = 0x200 << 20 | (id as u32) << 10 | 8;
                if let Some(moved) = self.commit_link(ppair, moveid, tag, ldir).await? {
                    lpair = ppair;
                    ldir = moved;
                    orphans = true;
                    continue;
                }
            }
            let pred = match self.fs_pred(lpair).await {
                Ok(pred) => pred,
                // C: "if we can't find dir, it must be new".
                Err(RwError::Read(Error::NotFound)) if !hasparent => return Ok(orphans),
                Err(error) => return Err(error),
            };
            if self.gstate.tag & 0x3ff != 0 {
                self.preporphans(-i8::from(hasparent));
            }
            let moveid = self.take_move_here(pred);
            let split = self.disk.select_pair(pred)?.split;
            let tag = (0x600 + u32::from(split)) << 20 | 0x3ff << 10 | 8;
            match self.commit_link(pred, moveid, tag, ldir).await? {
                Some(moved) => {
                    lpair = pred;
                    ldir = moved;
                }
                None => return Ok(orphans),
            }
        }
    }

    /// C `lfs_dir_commit` 2604-2615: an orphaning cascade is cleaned up
    /// with `deorphan(false)` - or, inside deorphan itself, reported as
    /// `moreorphans` (C 5070-5073) so the passes restart instead of
    /// recursing.
    async fn after_cascade(&mut self, orphans: bool) -> Result<(), RwError> {
        if !orphans {
            Ok(())
        } else if self.in_deorphan {
            self.more_orphans = true;
            Ok(())
        } else {
            self.deorphan(false).await
        }
    }

    /// One cascade commit: `[DELETE moveid] TAG(link)` on `pair` through
    /// the append-first planner, whose compaction may itself relocate
    /// `pair` (returned, never cascaded here - the caller's loop does that,
    /// keeping the stack flat). The commit lands on the relocated pair
    /// before anything references it, exactly where C's relocating
    /// compaction folds the same attrs.
    async fn commit_link(
        &mut self,
        pair: [u32; 2],
        moveid: Option<usize>,
        tag: u32,
        link: [u32; 2],
    ) -> Result<Option<[u32; 2]>, RwError> {
        self.pair_state = None;
        let payload = 12 + 4 * u32::from(moveid.is_some());
        let delta = -i32::from(moveid.is_some());
        let extra = u32::from(self.append_gstate_flush().is_some()) * 16;
        let mut target = pair;
        let mut moved = None;
        let append = match self.plan_append_payload(pair, payload + extra, delta) {
            Err(RwError::AppendUnavailable) => {
                if let (_, Some(new)) = self.compact_core(pair, &[], true).await? {
                    target = new;
                    moved = Some(new);
                }
                let extra = u32::from(self.append_gstate_flush().is_some()) * 16;
                self.plan_append_payload(target, payload + extra, delta)
                    .map_err(|error| match error {
                        RwError::AppendUnavailable => RwError::NoSpace,
                        other => other,
                    })?
            }
            other => other?,
        };
        let before = self.disk.select_pair(target)?.count;
        self.work.page.fill(0xff);
        let mut cursor = 0;
        let mut previous = append.previous;
        if let Some(id) = moveid {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x4ff << 20 | (id as u32) << 10,
            );
        }
        put_tag(&mut self.work.page, &mut cursor, &mut previous, tag);
        for block in link {
            self.work.page[cursor..cursor + 4].copy_from_slice(&block.to_le_bytes());
            cursor += 4;
        }
        self.seal_and_program(
            &append,
            cursor,
            &mut previous,
            Seal::Append { pair: target },
        )
        .await?;
        let summary = self.disk.select_pair(target)?;
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
            || summary.count + usize::from(moveid.is_some()) != before
        {
            return Err(Error::Corrupt.into());
        }
        self.inspect_tags(summary)?;
        if let Some(id) = moveid {
            // C fixmlist for the DELETE: later ids of this pair shift down;
            // a handle on the deleted move source cannot exist (rename
            // refuses Busy, mount has none).
            for slot in 0..MAX_OPEN_FILES {
                let Some(other) = self.identities[slot] else {
                    continue;
                };
                if !same_pair(other.pair, target) {
                    continue;
                }
                if other.id == id {
                    return Err(self.poison());
                }
                if other.id > id {
                    self.remap_one(summary, slot, other.id - 1)?;
                }
            }
        }
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, target) && directory.summary.is_some() {
                directory.summary = Some(summary);
            }
        }
        Ok(moved)
    }

    /// C `lfs_fs_deorphan` L5000-5127 (`powerloss` = full-orphan pass;
    /// true from `forceconsistency`, false after a relocation cascade).
    /// Two passes: half-orphans (chain link desynced from its `DIRSTRUCT`
    /// payload) then, with `powerloss`, full-orphans (chain link no parent
    /// references), each fixed by a tail commit on the chain predecessor.
    /// Without `powerloss` the full-orphan pass only walks: orphans an
    /// operation creates on purpose (mkdir's split-parent bracket) must
    /// survive a nested relocation's cleanup (C 5084-5087).
    ///
    /// CMP-08: a fix commit may relocate the predecessor; its cascade then
    /// reports `moreorphans` (C 5070-5073) through `in_deorphan`, and the
    /// passes restart at the half-orphan scan. A pending move here is
    /// reachable now (a relocation inside a move's source DELETE planning),
    /// so the `hasmovehere` delete (C 5055-5062) rides the fix commit.
    async fn deorphan(&mut self, powerloss: bool) -> Result<(), RwError> {
        if self.gstate.orphans() == 0 {
            return Ok(());
        }
        let outer = (self.in_deorphan, self.more_orphans);
        self.in_deorphan = true;
        let result = self.deorphan_passes(powerloss).await;
        (self.in_deorphan, self.more_orphans) = outer;
        result?;
        // C L5126: mark the orphans as fixed (`getorphans` = count bits).
        // The clean gstate is dirty against `gdisk`, so the next commit
        // flushes the correction, exactly like C.
        self.preporphans(-((self.gstate.tag & 0x1ff) as i8));
        Ok(())
    }

    async fn deorphan_passes(&mut self, powerloss: bool) -> Result<(), RwError> {
        let mut pass = 0;
        // C restarts unboundedly on `moreorphans`; every restart needs a
        // relocation, which needs a tired pair, so the block count bounds
        // any honest run.
        let mut restarts = self.disk.geometry.block_count;
        while pass < 2 {
            self.more_orphans = false;
            // C uses tortoise-and-hare cycle detection (its `break` is
            // LFS_ERR_CORRUPT); bound every pass by the block count, which
            // is a larger budget than any acyclic chain plus one fix per
            // visited link.
            let mut guard = self.disk.geometry.block_count;
            // C's sentinel predecessor `{split: true, tail: {0, 1}}`: start
            // at the root pair and run no check on the first hop.
            let mut pdir_pair = [0, 1];
            let mut pdir_tail = self.disk.root;
            let mut pdir_split = true;
            while pdir_tail != [INVALID_BLOCK; 2] {
                if guard == 0 {
                    return Err(Error::Corrupt.into());
                }
                guard -= 1;
                self.checkpoint().await;
                let dir = self.disk.select_pair(pdir_tail)?;
                if !pdir_split {
                    let parent = self.fs_parent(pdir_tail).await?;
                    if pass == 0 {
                        if let Some((_, _, payload)) = parent {
                            // C `lfs_pair_issync`: either order is healthy.
                            if payload != pdir_tail && payload != [pdir_tail[1], pdir_tail[0]] {
                                // Half-orphan: re-anchor the predecessor's
                                // soft tail to the payload the parent
                                // actually names (C L5064-5069). C absorbs
                                // the SOFTTAIL attr into `pdir.tail` inside
                                // `lfs_dir_orphaningcommit`, and the `continue`
                                // refetches along the NEW tail.
                                pdir_pair = self.deorphan_fix(pdir_pair, false, payload).await?;
                                pdir_tail = payload;
                                pdir_split = false;
                                continue;
                            }
                        }
                    } else if parent.is_none() && powerloss {
                        // Full orphan (powerloss): steal the child's state,
                        // then splice it out of the chain (C L5088-5115);
                        // the TAIL attr is absorbed into `pdir` exactly as
                        // above, so the walk continues at the stolen tail.
                        self.gdelta.xor(&Gstate::from_le(dir.recovery_state));
                        pdir_pair = self.deorphan_fix(pdir_pair, dir.split, dir.tail).await?;
                        pdir_tail = dir.tail;
                        pdir_split = dir.split;
                        continue;
                    }
                }
                pdir_pair = pdir_tail;
                pdir_tail = dir.tail;
                pdir_split = dir.split;
            }
            if self.more_orphans {
                if restarts == 0 {
                    return Err(Error::Corrupt.into());
                }
                restarts -= 1;
                pass = 0;
            } else {
                pass += 1;
            }
        }
        Ok(())
    }

    /// One deorphan fix commit (C `lfs_dir_orphaningcommit` on `pdir`):
    /// the tail attr, preceded by the `hasmovehere` DELETE when a pending
    /// move lives in `pdir`. Returns `pdir`'s address afterwards (a fix
    /// may relocate it).
    async fn deorphan_fix(
        &mut self,
        pdir: [u32; 2],
        split: bool,
        tail: [u32; 2],
    ) -> Result<[u32; 2], RwError> {
        let moved = match self.take_move_here(pdir) {
            None => self.commit_tail_core(pdir, split, tail).await?,
            Some(moveid) => {
                let tag = (0x600 + u32::from(split)) << 20 | 0x3ff << 10 | 8;
                self.commit_link(pdir, Some(moveid), tag, tail).await?
            }
        };
        // The C `orphaningcommit` cascade of the fix commit; its orphans
        // are C's `moreorphans` (restart the passes), set directly so no
        // path from deorphan re-enters deorphan.
        if let Some(moved) = moved {
            if self.relocate_cascade(pdir, moved).await? {
                self.more_orphans = true;
            }
        }
        Ok(self.follow(pdir))
    }

    /// C `lfs_fs_forceconsistency` L5131-5148 at mutating-op entry (L2628,
    /// L3070-3072, L3890, L3971): demove, then deorphan. Desuperblock is
    /// refusal-gated at mount (superblock bit), never set by a supported
    /// op. A deferred pending-move mount validates right after demove.
    /// Deorphan's commits are part of the op's effect window: a failure
    /// before any media change stays typed, afterwards it is
    /// indeterminate.
    async fn consistency_entry(&mut self) -> Result<(), RwError> {
        self.effect = Effect::ReadOnly;
        // CMP-08: every namespace mutation starts here; the relocation log
        // is per operation.
        self.reloc_len = 0;
        // C order: desuperblock (refused at mount), demove, deorphan.
        let result = self.forceconsistency().await;
        match result {
            Ok(()) => Ok(()),
            Err(error) if self.effect == Effect::ReadOnly => Err(error),
            Err(_) => Err(self.poison()),
        }
    }

    /// C `lfs_fs_forceconsistency`'s work list, in C order.
    async fn forceconsistency(&mut self) -> Result<(), RwError> {
        self.demove().await?;
        self.deorphan(true).await?;
        self.validate_deferred()
    }

    /// The empty gstate-flush commit on the root (`mkconsistent`).
    async fn flush_root(&mut self, root: [u32; 2]) -> Result<(), RwError> {
        let append = self.plan_append_pair(root, 0, 0).await?;
        self.commit_flush(self.follow(root), &append).await
    }

    /// Explicit recovery, C `lfs_fs_mkconsistent` L5152-5183: run the
    /// consistency work (`demove`, `deorphan`), then flush any pending
    /// gstate with an empty commit on the root so the medium itself is
    /// clean (no armed orphan count, no pending move) - after this a
    /// power-on mount needs no recovery. Idempotent: a clean medium sees
    /// no media callbacks at all.
    async fn mkconsistent_io(&mut self) -> Result<(), RwError> {
        self.ready()?;
        self.consistency_entry().await?;
        let mut delta = self.gdisk;
        delta.xor(&self.gstate);
        if delta.is_zero() {
            return Ok(());
        }
        self.effect = Effect::ReadOnly;
        let root = self.disk.root;
        self.pair_state = None;
        let result = self.flush_root(root).await;
        match result {
            Ok(()) => Ok(()),
            Err(error) if self.effect == Effect::ReadOnly => {
                self.invalidate();
                self.work.page.fill(0xff);
                Err(error)
            }
            Err(_) => Err(self.poison()),
        }
    }

    /// An attribute-less append commit: only the pending gstate flush and
    /// the seal (C `lfs_dir_commit(lfs, &root, NULL, 0)`).
    async fn commit_flush(&mut self, pair: [u32; 2], append: &Append) -> Result<(), RwError> {
        self.work.page.fill(0xff);
        let mut previous = append.previous;
        self.seal_and_program(append, 0, &mut previous, Seal::Append { pair })
            .await?;
        let summary = self.disk.select_pair(pair)?;
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
        {
            return Err(Error::Corrupt.into());
        }
        self.inspect_tags(summary)
    }

    /// C `lfs_fs_prepmove` L4913-4919: record (`Some`) or clear (`None`) the
    /// pending move in the in-memory gstate; the media side rides the next
    /// commit's flush.
    fn prepmove(&mut self, moved: Option<(usize, [u32; 2])>) {
        self.gstate.tag = (self.gstate.tag & !(0x7ff << 20 | 0x3ff << 10))
            | moved.map_or(0, |(id, _)| 0x4ff << 20 | (id as u32) << 10);
        self.gstate.pair = moved.map_or([0; 2], |(_, pair)| pair);
    }

    /// C `lfs_fs_demove` L4964-4997: a move recorded on media (`gdisk`)
    /// whose source DELETE never landed; delete the stale source now. Then
    /// run the namespace validation a pending-move mount deferred.
    async fn demove(&mut self) -> Result<(), RwError> {
        if self.gdisk.has_move() {
            let id = ((self.gdisk.tag >> 10) & 0x3ff) as usize;
            self.delete_move_source(self.gdisk.pair, id, None).await?;
        }
        // The deferred namespace validation runs after deorphan too
        // (`consistency_entry` -> `validate_deferred`, CMP-08).
        Ok(())
    }

    /// The source half of a move: C's second `lfs_rename_` commit
    /// (L4069-4078) and `lfs_fs_demove`'s commit - `DELETE id` on the source
    /// pair with the cleared move riding the flush.
    ///
    /// Ordering is the crash-safety argument. C folds the DELETE into a
    /// compaction; the append-first planner compacts BEFORE appending, so
    /// the planner runs while the move is still pending in memory (its
    /// compaction flush carries the move unchanged - a crash there re-arms
    /// `demove`), and only then is the move cleared and the DELETE + flush
    /// appended in one sealed page. Clearing first would let a compaction
    /// persist "no move" while the source still exists: two live entries
    /// sharing one CTZ chain. A planner split keeps ids `[0, count)` in the
    /// head and renumbers the rest into the tail (the fixmlist rule), which
    /// relocates the source before the DELETE is placed.
    async fn delete_move_source(
        &mut self,
        pair: [u32; 2],
        id: usize,
        name: Option<&[u8]>,
    ) -> Result<(), RwError> {
        self.pair_state = None;
        let mut append = self.plan_append_pair(pair, 4, -1).await?;
        // CMP-08: the planner may have relocated the source pair (the
        // pending move was re-pointed with it, `note_relocation`), or a
        // cascade commit may already have completed the move through C's
        // `hasmovehere` DELETE - then the source is gone and so is the move.
        if !self.gstate.has_move() {
            return Ok(());
        }
        let pair = self.follow(pair);
        let (mut segment, mut sid) = (pair, id);
        let mut left = self.disk.geometry.block_count / 2;
        loop {
            let summary = self.disk.select_pair(segment)?;
            if sid < summary.count {
                break;
            }
            if !summary.split || left == 0 {
                return Err(Error::Corrupt.into());
            }
            left -= 1;
            sid -= summary.count;
            segment = summary.tail;
        }
        if !same_pair(segment, pair) {
            append = self.plan_append_pair(segment, 4, -1).await?;
            if !self.gstate.has_move() {
                return Ok(());
            }
            segment = self.follow(segment);
        }
        let summary = self.disk.select_pair(segment)?;
        if sid >= summary.count {
            return Err(Error::Corrupt.into());
        }
        let saved = self.gstate;
        self.prepmove(None);
        let result = self
            .commit_delete(
                Identity {
                    pair: segment,
                    id: sid,
                },
                &append,
                name,
                summary.count,
            )
            .await;
        if result.is_err() && self.effect == Effect::ReadOnly {
            self.gstate = saved;
        }
        result
    }

    async fn seal_and_program(
        &mut self,
        append: &Append,
        mut cursor: usize,
        previous: &mut u32,
        seal: Seal,
    ) -> Result<(), RwError> {
        // C commit flush (design 3C.4 WP-01): a pending gstate rides the
        // commit stream after the op attrs and before the seal. Append form
        // decides on the masked pre-fold delta (the fold may cancel the
        // payload but never the tag - `plan_append_pair` budgeted 16 bytes
        // for exactly this); compact form folds first and writes only a
        // non-zero folded delta.
        let flush = match seal {
            Seal::Append { pair } => match self.append_gstate_flush() {
                None => None,
                Some(mut delta) => {
                    let disk = Gstate::from_le(self.disk.select_pair(pair)?.recovery_state);
                    delta.xor(&disk);
                    Some(delta)
                }
            },
            Seal::AllocSeed => {
                let mut delta = self.gdisk;
                delta.xor(&self.gstate);
                delta.xor(&self.gdelta);
                delta.tag &= !0x3ff;
                (!delta.is_zero()).then_some(delta)
            }
        };
        let seal_size =
            8 + 12 * usize::from(append.fcrc.is_some()) + 16 * usize::from(flush.is_some());
        if cursor > PAGE - seal_size {
            return Err(RwError::AppendUnavailable);
        }
        if let Some(delta) = flush {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                previous,
                0x7ff << 20 | (0x3ff << 10) | 12,
            );
            self.work.page[cursor..cursor + 12].copy_from_slice(&delta.to_le());
            cursor += 12;
        }
        // C `lfs_dir_commitcrc` L1695-1736: the fcrc entry is part of the
        // seal, appended after every attr INCLUDING the gstate flush, so the
        // page order is attrs -> flush -> fcrc -> padding -> ccrc.
        if let Some(fcrc) = append.fcrc {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                previous,
                0x5ff0_0000 | (0x3ff << 10) | 8,
            );
            self.work.page[cursor..cursor + 4].copy_from_slice(&(PAGE as u32).to_le_bytes());
            self.work.page[cursor + 4..cursor + 8].copy_from_slice(&fcrc.to_le_bytes());
            cursor += 8;
        }
        let padding = PAGE - cursor - 4;
        put_tag(
            &mut self.work.page,
            &mut cursor,
            previous,
            0x5000_0000 | (0x3ff << 10) | padding as u32,
        );
        let crc = crc_update(CRC_INIT, &self.work.page[..cursor]);
        self.work.page[cursor..cursor + 4].copy_from_slice(&crc.to_le_bytes());
        self.program(append.block, append.begin).await?;
        self.barrier().await?;
        let mut observed = [0; 16];
        for (index, expected) in self.work.page.chunks(observed.len()).enumerate() {
            self.disk.read_bytes(
                append.block,
                append.begin + (index * observed.len()) as u32,
                &mut observed,
            )?;
            if observed != expected {
                return Err(Error::Corrupt.into());
            }
        }
        // C L2333-2339 / L2088-2092: a successful commit adopts the in-memory
        // gstate (the compact `relocated` variant is inert here, see WP-01
        // notes), so the medium and `gdisk` stay in step.
        self.gdisk = self.gstate;
        self.gdelta = Gstate::default();
        Ok(())
    }

    /// The single-commit namespace delete of design 3.2: one 0x4ff splice tag,
    /// sealed exactly like the LFS-3B append path. Every refusal happens in
    /// `remove` before this runs; after programming, the re-selected pair must
    /// show count-1, a clean tag stream, and the removed name absent.
    /// Design 4.2: the deterministic post-commit identity remap. The live
    /// entry at the expected post-splice id must be the very file still
    /// recorded in the handle table - inline entries are anchored by their
    /// exact stream offset (unique per entry, and an append commit never
    /// moves live bytes), CTZ files by their chain head - and the identity
    /// is then rebound to the new id. The handle table IS the pre-commit
    /// fingerprint (nothing mutates it during a commit), so remapping costs
    /// no extra stack. Any divergence is genuine inconsistency:
    /// `Indeterminate`, which the caller turns into poison. Predictable
    /// splices are no longer refused (replaces the LFS-3C.1 over-refusal).
    fn remap_one(
        &mut self,
        summary: MetadataSummary,
        slot: usize,
        expected_id: usize,
    ) -> Result<(), RwError> {
        let identity = self.identities[slot].ok_or(RwError::Indeterminate)?;
        let old = self.disk.files.handles[slot].ok_or(RwError::Indeterminate)?;
        let expected_kind = match old.kind {
            FileKind::Inline => 0,
            FileKind::Ctz => 1,
        };
        if expected_id >= summary.count {
            return Err(RwError::Indeterminate);
        }
        let entry = self.disk.entry_at(summary, expected_id)?;
        let entry_kind = match entry.structure_type {
            0x201 => 0,
            0x202 => 1,
            _ => return Err(RwError::Indeterminate),
        };
        if entry_kind != expected_kind {
            return Err(RwError::Indeterminate);
        }
        if entry_kind == 0 {
            if entry.structure_len as u32 != old.size {
                return Err(RwError::Indeterminate);
            }
        } else {
            let csize = self
                .disk
                .read_u32_le(summary.block, u32::from(entry.structure_offset) + 4)?;
            if csize != old.size {
                return Err(RwError::Indeterminate);
            }
        }
        let file = self.disk.file_handle(summary.block, entry)?;
        if file.inline_offset != old.inline_offset || file.head_block != old.head_block {
            return Err(RwError::Indeterminate);
        }
        self.identities[slot] = Some(Identity {
            pair: identity.pair,
            id: expected_id,
        });
        Ok(())
    }

    async fn commit_delete(
        &mut self,
        identity: Identity,
        append: &Append,
        name: Option<&[u8]>,
        count: usize,
    ) -> Result<(), RwError> {
        self.work.page.fill(0xff);
        let mut cursor = 0;
        let mut previous = append.previous;
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            0x4ff << 20 | (identity.id as u32) << 10,
        );
        // LFS-3C.4 WP-01: the pending gstate (a directory remove marks the
        // filesystem orphaned before this commit) rides the seal inside
        // `seal_and_program`, exactly like C's append flush.
        self.seal_and_program(
            append,
            cursor,
            &mut previous,
            Seal::Append {
                pair: identity.pair,
            },
        )
        .await?;
        let summary = self.disk.select_pair(identity.pair)?;
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
            || summary.count + 1 != count
        {
            return Err(Error::Corrupt.into());
        }
        self.inspect_tags(summary)?;
        if let Some(name) = name {
            if self.match_name_all(summary, name)?.is_some() {
                return Err(Error::Corrupt.into());
            }
        }
        // Design 4.2: the DELETE splices ids above `identity.id` down by one;
        // rebind every other open handle in the pair to its expected id
        // (verified against the handle table, never a search).
        for slot in 0..MAX_OPEN_FILES {
            let Some(other) = self.identities[slot] else {
                continue;
            };
            if !same_pair(other.pair, identity.pair) || other.id == identity.id {
                continue;
            }
            let expected = other.id - usize::from(other.id > identity.id);
            self.remap_one(summary, slot, expected)?;
        }
        Ok(())
    }

    /// The single-commit namespace create of design 3.1, kept unchanged
    /// through LFS-3C.4: `CREATE NAME INLINESTRUCT+data` (or a durable CTZ
    /// chain first, then `CREATE NAME CTZSTRUCT`) in one page, sealed by the
    /// shared `seal_and_program`. C splits the same mutation into an open
    /// commit (`CREATE NAME INLINESTRUCT(size 0)`, lfs.c 3099-3110) plus a
    /// closing flush that replaces the struct; the entry bytes are identical,
    /// they just arrive one commit later there. Post-commit the re-selected
    /// pair must show count+1 with the new entry resolving to exactly the
    /// committed payload/chain. Returns the new id and a handle for the
    /// created file.
    async fn commit_create(
        &mut self,
        pair: [u32; 2],
        append: Append,
        name: &[u8],
        data: &[u8],
    ) -> Result<(usize, FileHandle), RwError> {
        let summary = self.disk.select_pair(pair)?;
        let count = summary.count;
        // C places a CREATE at the insertion slot for the new name, not
        // always at the tail (`big`@2 in seed-c1); mid-pair splices are
        // replayed identically by the reader.
        let id = self.insert_slot(summary, name)?;
        // CTZ: data blocks are erased, programmed and barrier-ed durably
        // before the metadata commit, the same ordering rule as LFS-3B
        // updates. A power-cut in between leaves orphan blocks, the same
        // accepted residual as LFS-3B allocation.
        let chain = if data.len() > INLINE_MAX as usize {
            let empty = FileHandle {
                kind: FileKind::Inline,
                size: 0,
                position: 0,
                metadata_block: INVALID_BLOCK,
                inline_offset: 0,
                head_block: INVALID_BLOCK,
            };
            let chain = self.build_chain(empty, data, data.len() as u32, 0).await?;
            self.barrier().await?;
            Some(chain)
        } else {
            None
        };
        self.work.page.fill(0xff);
        let mut cursor = 0;
        let mut previous = append.previous;
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            0x401 << 20 | (id as u32) << 10,
        );
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            0x001 << 20 | (id as u32) << 10 | name.len() as u32,
        );
        self.work.page[cursor..cursor + name.len()].copy_from_slice(name);
        cursor += name.len();
        if let Some(chain) = chain {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x202 << 20 | (id as u32) << 10 | 8,
            );
            self.work.page[cursor..cursor + 4].copy_from_slice(&chain.head.to_le_bytes());
            self.work.page[cursor + 4..cursor + 8].copy_from_slice(&chain.size.to_le_bytes());
            cursor += 8;
        } else {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x201 << 20 | (id as u32) << 10 | data.len() as u32,
            );
            self.work.page[cursor..cursor + data.len()].copy_from_slice(data);
            cursor += data.len();
        }
        self.seal_and_program(&append, cursor, &mut previous, Seal::Append { pair })
            .await?;
        let summary = self.disk.select_pair(pair)?;
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
            || summary.count != count + 1
        {
            return Err(Error::Corrupt.into());
        }
        self.inspect_tags(summary)?;
        if self.match_name_all(summary, name)? != Some(id) {
            return Err(Error::Corrupt.into());
        }
        let entry = self.disk.entry_at(summary, id)?;
        if entry.name_type != 1
            || entry.name_len as usize != name.len()
            || !self
                .disk
                .matches_bytes(summary.block, u32::from(entry.name_offset), name)?
        {
            return Err(Error::Corrupt.into());
        }
        let file = self.disk.file_handle(summary.block, entry)?;
        if file.size as usize != data.len() {
            return Err(Error::Corrupt.into());
        }
        match (entry.structure_type, chain) {
            (0x201, None) => {
                // The inline payload must sit at exactly the committed offset:
                // CREATE tag + NAME tag + name bytes + struct tag (+4 payload).
                if u32::from(entry.structure_offset) != append.begin + 12 + name.len() as u32 {
                    return Err(Error::Corrupt.into());
                }
            }
            (0x202, Some(chain)) => {
                if file.head_block != chain.head
                    || file.size != chain.size
                    || u32::from(entry.structure_offset) != append.begin + 12 + name.len() as u32
                {
                    return Err(Error::Corrupt.into());
                }
            }
            _ => return Err(Error::Corrupt.into()),
        }
        // A live cursor on this pair must use the new end tag when it decodes
        // sizes (same refresh as the LFS-3B append path).
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, pair) && directory.summary.is_some() {
                directory.summary = Some(summary);
            }
        }
        // Design 4.2: the CREATE inserted at slot `id` shifts every live id
        // >= `id` up by one; rebind other open handles in the pair to their
        // expected new ids (the new file's own identity is bound by the
        // caller after this returns).
        for slot in 0..MAX_OPEN_FILES {
            let Some(other) = self.identities[slot] else {
                continue;
            };
            if !same_pair(other.pair, pair) {
                continue;
            }
            let expected = other.id + usize::from(other.id >= id);
            self.remap_one(summary, slot, expected)?;
        }
        Ok((id, file))
    }

    /// C's insertion slot (`lfs_dir_find`'s `*id`, lfs.c:1371:
    /// `lfs_min(lfs_tag_id(besttag), dir->count)`): the lowest live id whose
    /// entry name is a *greater match* for `query` per
    /// `lfs_dir_find_match` (lfs.c:1454-1476) -- byte-greater over the
    /// common prefix, or equal prefix with the entry SHORTER than the query
    /// (a proper-prefix entry is a greater match: the seed's `big` lands at
    /// id 2 because entry `b` is such a candidate, and `bigger` reinserts
    /// over its own `big` entry the same way). With no candidate C clamps
    /// to `count`. The superblock entry's 0x0ff name tag is not a NAME-type
    /// match and never participates. Golden-pinned by the seed-c1 tag
    /// stream and the wp02 r-inline-* / r-ctz renames.
    ///
    /// HRI WP-03 (PERF-02): ids are resolved `LOOKUP_BATCH` at a time by
    /// one reverse walk (the `match_name_batch` scheme) instead of two
    /// `lookup_tag` walks per id. Per id the walk applies exactly
    /// `lookup_tag`'s splice and match rules for the NAME (mask 0x700,
    /// kind 0) and STRUCT (0x200) tags, and ids are judged in id order with
    /// `entry_at`'s validity check, so the slot and every `Corrupt` an id
    /// below the slot would raise are unchanged.
    // Not inlined: its name scratch must not join the frame of `mkdir`'s
    // deep compaction path (HRI WP-03 stack check).
    #[inline(never)]
    fn insert_slot(&mut self, summary: MetadataSummary, query: &[u8]) -> Result<usize, Error> {
        let mut scratch = [0u8; MAX_NAME_BYTES];
        for base in (0..summary.count).step_by(LOOKUP_BATCH) {
            let width = min(LOOKUP_BATCH, summary.count - base);
            if let Some(id) = self.insert_slot_batch(summary, base, width, query, &mut scratch)? {
                return Ok(id);
            }
        }
        Ok(summary.count)
    }

    /// One `insert_slot` window: ids `base..base + count`.
    #[inline(never)]
    fn insert_slot_batch(
        &mut self,
        summary: MetadataSummary,
        base: usize,
        count: usize,
        query: &[u8],
        scratch: &mut [u8; MAX_NAME_BYTES],
    ) -> Result<Option<usize>, Error> {
        // Per window slot: the id as seen at the current tag (END_ID once
        // resolved), the NAME tag, the STRUCT kind, and whether a lookup
        // for it failed (`None` or a lookup error: `entry_at` Corrupt).
        // Failures are recorded per slot and raised only when the slot is
        // judged in id order, as the per-id walks would.
        let mut ids: [usize; LOOKUP_BATCH] =
            core::array::from_fn(|index| if index < count { base + index } else { END_ID });
        let mut names: [Option<TagRef>; LOOKUP_BATCH] = [None; LOOKUP_BATCH];
        let mut structs: [Option<u16>; LOOKUP_BATCH] = [None; LOOKUP_BATCH];
        // 0: fine; otherwise the deferred error (`SLOT_*`), one byte per slot.
        let mut bad = [0u8; LOOKUP_BATCH];
        let mut next = 0;
        let mut offset = summary.end_offset;
        let mut tag = summary.end_tag;
        while offset > 4 {
            let len = tag_payload_len(tag);
            offset = offset
                .checked_sub(4 + len as u32)
                .filter(|off| *off >= 4)
                .ok_or(Error::Corrupt)?;
            let tag_id = (tag >> 10 & 0x3ff) as usize;
            let kind = (tag >> 20 & 0x7ff) as u16;
            if matches!(kind & 0x700, 0 | 0x200 | 0x400) {
                for slot in 0..count {
                    let id = ids[slot];
                    if id == END_ID {
                        continue;
                    }
                    if kind & 0x700 == 0x400 && tag_id <= id {
                        let delta = splice(u32::from(kind));
                        if delta > 0 && id < tag_id + delta as usize {
                            bad[slot] = SLOT_CORRUPT;
                            ids[slot] = END_ID;
                        } else {
                            // `lookup_tag` fails here only for this id.
                            match id.checked_add_signed(-delta).filter(|id| *id < END_ID) {
                                Some(id) => ids[slot] = id,
                                None => {
                                    bad[slot] = SLOT_CORRUPT;
                                    ids[slot] = END_ID;
                                }
                            }
                        }
                    } else if tag_id == id && kind & 0x700 != 0x400 {
                        let wanted = if kind & 0x700 == 0 {
                            names[slot].is_none()
                        } else {
                            structs[slot].is_none()
                        };
                        if wanted {
                            if tag & 0x3ff == 0x3ff {
                                bad[slot] = SLOT_CORRUPT;
                                ids[slot] = END_ID;
                            } else if kind & 0x700 == 0 {
                                match to_u16(offset + 4) {
                                    Ok(name_offset) => {
                                        names[slot] = Some(TagRef {
                                            kind,
                                            offset: name_offset,
                                            len: len as u16,
                                        })
                                    }
                                    Err(_) => {
                                        // `to_u16` fails only with `OutOfRange`.
                                        bad[slot] = SLOT_OUT_OF_RANGE;
                                        ids[slot] = END_ID;
                                    }
                                }
                            } else {
                                structs[slot] = Some(kind);
                            }
                            if names[slot].is_some() && structs[slot].is_some() {
                                ids[slot] = END_ID;
                            }
                        }
                    }
                }
                while next < count && ids[next] == END_ID {
                    match bad[next] {
                        0 => {}
                        SLOT_OUT_OF_RANGE => return Err(Error::OutOfRange),
                        _ => return Err(Error::Corrupt),
                    }
                    let (name, structure) = match (names[next], structs[next]) {
                        (Some(name), Some(structure)) => (name, structure),
                        _ => return Err(Error::Corrupt),
                    };
                    if !matches!(
                        (name.kind, structure),
                        (1, 0x201 | 0x202) | (2, 0x200) | (0xff, 0x201)
                    ) || !(1..=MAX_NAME_BYTES).contains(&usize::from(name.len))
                    {
                        return Err(Error::Corrupt);
                    }
                    if name.kind == 1 || name.kind == 2 {
                        let len = usize::from(name.len);
                        self.disk.read_bytes(
                            summary.block,
                            u32::from(name.offset),
                            &mut scratch[..len],
                        )?;
                        let shared = min(len, query.len());
                        let candidate = match scratch[..shared].cmp(&query[..shared]) {
                            core::cmp::Ordering::Greater => true,
                            core::cmp::Ordering::Equal => len < query.len(),
                            core::cmp::Ordering::Less => false,
                        };
                        if candidate {
                            return Ok(Some(base + next));
                        }
                    }
                    next += 1;
                }
                if next == count {
                    return Ok(None);
                }
            }
            let mut raw = [0; 4];
            self.disk.read_bytes(summary.block, offset, &mut raw)?;
            tag = (u32::from_be_bytes(raw) ^ tag) & 0x7fff_ffff;
        }
        // The walk reached the head with `ids[next]` unresolved: its
        // `lookup_tag` returns `None`, so `entry_at` is Corrupt.
        Err(Error::Corrupt)
    }

    /// Full-name scan across the summary in `LOOKUP_BATCH` windows.
    fn match_name_all(
        &mut self,
        summary: MetadataSummary,
        name: &[u8],
    ) -> Result<Option<usize>, RwError> {
        for base in (0..summary.count).step_by(LOOKUP_BATCH) {
            let width = min(LOOKUP_BATCH, summary.count - base);
            if let Some(id) = self.disk.match_name_batch(summary, base, width, name)? {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Commit 1 of a rename (the whole rename when `samepair`):
    /// `[DELETE replace] CREATE(slot) NAME STRUCT-copy [DELETE post]` in one
    /// page on the destination segment, the pending gstate (move and/or
    /// orphan mark) riding the seal. The struct payload is copied verbatim
    /// from the source segment (possibly another block), so data never
    /// moves. Post-commit: the count moved by exactly +1 - deletes, the new
    /// name resolves at its expected id with the source's exact struct
    /// bytes, and every other open handle in the segment is rebound through
    /// the same splice steps (never a search).
    async fn commit_move(
        &mut self,
        plan: &RenamePlan,
        append: Append,
        new_name: &[u8],
    ) -> Result<(), RwError> {
        let pair = plan.dst;
        let summary = self.disk.select_pair(pair)?;
        if summary.block != append.block || summary.end_offset != append.begin {
            return Err(Error::Corrupt.into());
        }
        let count = summary.count;
        let src_summary = self.disk.select_pair(plan.src)?;
        let source = self.disk.entry_at(src_summary, plan.old_id)?;
        let struct_len = source.structure_len as usize;
        let name_type = u32::from(source.name_type);
        self.work.page.fill(0xff);
        let mut cursor = 0;
        let mut previous = append.previous;
        if let Some(id) = plan.replace {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x4ff << 20 | (id as u32) << 10,
            );
        }
        let slot = plan.slot as u32;
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            0x401 << 20 | slot << 10,
        );
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            name_type << 20 | slot << 10 | new_name.len() as u32,
        );
        self.work.page[cursor..cursor + new_name.len()].copy_from_slice(new_name);
        cursor += new_name.len();
        put_tag(
            &mut self.work.page,
            &mut cursor,
            &mut previous,
            u32::from(source.structure_type) << 20 | slot << 10 | struct_len as u32,
        );
        let struct_at = append.begin + cursor as u32;
        self.disk.read_bytes(
            src_summary.block,
            u32::from(source.structure_offset),
            &mut self.work.page[cursor..cursor + struct_len],
        )?;
        cursor += struct_len;
        if let Some(id) = plan.post_delete {
            put_tag(
                &mut self.work.page,
                &mut cursor,
                &mut previous,
                0x4ff << 20 | (id as u32) << 10,
            );
        }
        self.seal_and_program(&append, cursor, &mut previous, Seal::Append { pair })
            .await?;
        let summary = self.disk.select_pair(pair)?;
        let deletes = usize::from(plan.replace.is_some()) + usize::from(plan.post_delete.is_some());
        if summary.block != append.block
            || summary.end_offset != append.end
            || summary.end_tag != previous
            || summary.count + deletes != count + 1
        {
            return Err(Error::Corrupt.into());
        }
        self.inspect_tags(summary)?;
        let final_id = match plan.post_delete {
            Some(delete) if delete < plan.slot => plan.slot - 1,
            _ => plan.slot,
        };
        if self.match_name_all(summary, new_name)? != Some(final_id) {
            return Err(Error::Corrupt.into());
        }
        let entry = self.disk.entry_at(summary, final_id)?;
        if u32::from(entry.name_type) != name_type
            || entry.structure_type != source.structure_type
            || entry.structure_len as usize != struct_len
            || u32::from(entry.structure_offset) != struct_at
        {
            return Err(Error::Corrupt.into());
        }
        // Data invariance: the committed struct equals the source's bytes,
        // which the append never touched.
        self.disk
            .read_bytes(summary.block, struct_at, &mut self.work.page[..struct_len])?;
        if !self.disk.matches_bytes(
            src_summary.block,
            u32::from(source.structure_offset),
            &self.work.page[..struct_len],
        )? {
            return Err(Error::Corrupt.into());
        }
        for index in 0..MAX_OPEN_FILES {
            let Some(other) = self.identities[index] else {
                continue;
            };
            if !same_pair(other.pair, pair) {
                continue;
            }
            let mut expected = other.id;
            if plan.replace.is_some_and(|id| expected > id) {
                expected -= 1;
            }
            if expected >= plan.slot {
                expected += 1;
            }
            if plan.post_delete.is_some_and(|id| expected > id) {
                expected -= 1;
            }
            self.remap_one(summary, index, expected)?;
        }
        if let Some(directory) = self.disk.directory.as_mut() {
            if same_pair(directory.pair, pair) && directory.summary.is_some() {
                directory.summary = Some(summary);
            }
        }
        Ok(())
    }

    async fn program(&mut self, block: u32, offset: u32) -> Result<(), RwError> {
        self.effect = Effect::Attempted;
        self.disk
            .device
            .0
            .as_mut()
            .ok_or(RwError::InvalidHandle)?
            .program(block, offset, &self.work.page)
            .await
            .map_err(|_| Error::Io)?;
        self.invalidate();
        Ok(())
    }

    async fn build_chain(
        &mut self,
        old: FileHandle,
        input: &[u8],
        size: u32,
        prefix: u32,
    ) -> Result<Chain, RwError> {
        let mut done = prefix;
        let mut candidate = if prefix == 0 {
            None
        } else {
            Some(Chain {
                head: self
                    .disk
                    .ctz_find(old.head_block, old.size, (prefix - 1) as usize)?
                    .0,
                size: prefix,
            })
        };
        while done < size {
            // C `lfs_file_flushedwrite` L3615: each extend starts with a
            // fresh allocation checkpoint, so one extend's rescan may walk
            // the whole ring even after earlier extends consumed it. The
            // in-flight chain stays reserved through `la_pending` (C marks
            // the writing file's mlist during the refill traverse).
            self.la_ckpoint_reset();
            let block = self.allocate(candidate).await?;
            self.effect = Effect::Attempted;
            self.disk
                .device
                .0
                .as_mut()
                .ok_or(RwError::InvalidHandle)?
                .erase(block)
                .await
                .map_err(|_| Error::Io)?;
            self.invalidate();
            let index = ctz_index(BLOCK, done as usize)?.0;
            let header = header_size(index);
            let data_len = (size - done).min((BLOCK - header) as u32) as usize;
            for page_start in (0..header + data_len).step_by(PAGE) {
                self.work.page.fill(0xff);
                if page_start == 0 && header != 0 {
                    let mut target = candidate.ok_or(Error::Corrupt)?.head;
                    for offset in (0..header).step_by(4) {
                        self.work.page[offset..offset + 4].copy_from_slice(&target.to_le_bytes());
                        if offset + 4 < header {
                            target = self.disk.read_u32_le(target, offset as u32)?;
                        }
                    }
                }
                let start = page_start.max(header);
                let end = (page_start + PAGE).min(header + data_len);
                fill_payload(
                    &mut self.disk,
                    old,
                    input,
                    done + (start - header) as u32,
                    &mut self.work.page[start - page_start..end - page_start],
                )?;
                self.program(block, page_start as u32).await?;
            }
            done += data_len as u32;
            candidate = Some(Chain {
                head: block,
                size: done,
            });
        }
        // C L3658: the last write iteration also checkpoints, leaving a
        // fresh budget for whatever commits next in this mount.
        self.la_ckpoint_reset();
        candidate.ok_or(Error::Corrupt.into())
    }
}

fn header_size(index: usize) -> usize {
    if index == 0 {
        0
    } else {
        4 * (index.trailing_zeros() as usize + 1)
    }
}

fn put_tag(page: &mut [u8; PAGE], cursor: &mut usize, previous: &mut u32, tag: u32) {
    page[*cursor..*cursor + 4].copy_from_slice(&(tag ^ *previous).to_be_bytes());
    *cursor += 4;
    *previous = tag;
}

fn fill_payload<D: ReadDevice, const CACHE: usize>(
    disk: &mut StreamingFs<D, CACHE>,
    mut old: FileHandle,
    input: &[u8],
    position: u32,
    output: &mut [u8],
) -> Result<(), RwError> {
    let write_start = old.position;
    let write_end = write_start + input.len() as u32;
    let mut done = 0;
    while done < output.len() {
        let at = position + done as u32;
        if !input.is_empty() && at >= write_start && at < write_end {
            let offset = (at - write_start) as usize;
            let length = (output.len() - done).min(input.len() - offset);
            output[done..done + length].copy_from_slice(&input[offset..offset + length]);
            done += length;
        } else {
            let limit = if !input.is_empty() && at < write_start {
                (output.len() - done).min((write_start - at) as usize)
            } else {
                output.len() - done
            };
            old.position = at;
            let read = disk.read(&mut old, &mut output[done..done + limit])?;
            output[done + read..done + limit].fill(0);
            done += limit;
        }
    }
    Ok(())
}

fn available_slot(
    identities: &[Option<Identity>; MAX_OPEN_FILES],
    generations: [u32; MAX_OPEN_FILES],
) -> Option<usize> {
    identities
        .iter()
        .zip(generations)
        .position(|(slot, generation)| slot.is_none() && generation != u32::MAX)
}

/// Full on-disk width of a tag: the 4-byte tag word plus its payload.
fn tag_dsize(tag: u32) -> u32 {
    4 + tag_payload_len(tag) as u32
}

/// Writer state for one compaction commit (design 3.3: zero extra stack,
/// workspace unchanged). The bytes themselves live in the mount-owned
/// `work.page`, reused as the commit buffer; producers write at the logical
/// cursor and `writer_program` programs each full page, mirroring the
/// program-cache flush and CRC discipline of `lfs_dir_commitprog`/
/// `lfs_dir_commitattr`. The buffer stays 0xff-filled beyond the logical
/// cursor, which reproduces the bytes C's cache flush leaves where commit
/// padding skips the (erased) medium. Fed bytes advance the running commit
/// CRC; raw writes (a CRC word) are appended without feeding back into the
/// checksum they seal.
struct CommitWriter {
    buf_base: u32,
    off: u32,
    ptag: u32,
    crc: u32,
    dirty: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retires_generation_wrap_slots() {
        let occupied = Identity {
            pair: [0, 1],
            id: 0,
        };
        let slots = [None, Some(occupied), None, None];
        assert_eq!(
            available_slot(&slots, [u32::MAX, 1, u32::MAX - 1, 0]),
            Some(2)
        );
        assert_eq!(available_slot(&slots, [u32::MAX; MAX_OPEN_FILES]), None);
    }
}

// SPDX-License-Identifier: BSD-3-Clause
