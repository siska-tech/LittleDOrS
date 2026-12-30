//! LFS-5 WP-04: the flash-window contract and the arbitrated NOR adapter.
//!
//! This module has no executor or Embassy dependency. It turns a
//! command-level NOR driver ([`RawNor`]) plus an external **flash-window
//! arbiter** ([`FlashWindow`]) into the core's
//! [`AsyncNor`].
//!
//! Responsibility boundary:
//!
//! | Concern | Owner |
//! | --- | --- |
//! | When a window may open, how long it may last, XIP stop/resume, other cores, IRQ masking | the arbiter (`FlashWindow` implementor, outside this crate) |
//! | Whether a blocking (non-sliceable) erase is permitted (maintenance mode) | the arbiter: it refuses [`WindowKind::EraseBlocking`] outside maintenance |
//! | SPI/QSPI command sequences, WIP polling, suspend/resume opcodes | the [`RawNor`] driver (outside this crate) |
//! | One medium op at a time, no window held across an await, erase slicing, finishing an erase a cancelled future left suspended | this adapter |
//! | Ordering, power-cut semantics, poisoning on cancellation | the core writer |
//!
//! Invariant: **no window is held across an await point.** A window opens
//! when [`FlashWindow::open`] completes, and the adapter closes it before
//! its next await. So dropping an operation future can never leave XIP
//! stopped. Dropping a future between erase slices leaves the erase
//! *suspended*. The adapter records that, and finishes the erase (sliced)
//! before its next medium operation or in [`Arbitrated::finish_pending`].
//! The suspended block was never referenced by committed metadata (LittleFS
//! erases a block before linking it), so completing the erase later does
//! not change any state the filesystem relies on.
//!
//! **Program history on real NOR** (hardware-readiness WP-01). A physical
//! part cannot tell, after a reset, whether a page that reads all-`0xff` was
//! ever programmed. A driver that does not claim complete history
//! ([`RawNor::has_complete_c_v2_11_3_history`] = `false`) gets the core's
//! bounded session-history profile: the adapter keeps a fixed
//! [`SessionHistory`] of blocks erased since it was created (one power
//! session), records every erase and program attempt in it, and answers
//! `page_was_attempted` from it ("unknown ⇒ attempted"). Create a new
//! adapter at every boot. Memory: `size_of::<SessionHistory<8>>()` (52 B on
//! 32-bit targets), independent of the medium size.

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use littlecore_littlefs_core::streaming::rw::{AsyncNor, SessionHistory};
use littlecore_littlefs_core::streaming::{Geometry, ReadDevice};

/// The window classes an adapter asks the arbiter for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// One page program: command plus WIP wait (≤ tPP max).
    Program,
    /// One erase slice: start or resume, run until the arbiter's slice
    /// budget expires, then suspend (≤ T_slice + tSUS).
    EraseSlice,
    /// A whole erase without suspend (up to tBE max, e.g. 400 ms). Owner
    /// decision 2: the arbiter must refuse this outside an explicit
    /// maintenance mode.
    EraseBlocking,
}

/// The arbiter refused a window (policy, not a fault).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Denied;

/// The flash-window arbiter seen from one volume. Implemented by the
/// integration layer (for LittleDOʳS: the Flash Arbiter in Core).
#[allow(async_fn_in_trait)]
pub trait FlashWindow {
    /// Waits until an exclusive window of `kind` is granted, with XIP
    /// stopped or otherwise made safe. `Err(Denied)` if policy refuses.
    async fn open(&mut self, kind: WindowKind) -> Result<(), Denied>;
    /// True once the current window's budget is spent. Only meaningful for
    /// [`WindowKind::EraseSlice`]: a program runs to completion.
    fn expired(&mut self) -> bool;
    /// Ends the window: XIP may resume.
    fn close(&mut self);
    /// Called between erase slices (window closed), so the arbiter can
    /// enforce a minimum gap. It must yield to the executor at least once.
    async fn gap(&mut self);
}

/// A command-level NOR driver. The `start_*`, `busy`, `suspend_erase` and
/// `resume_erase` methods are only called inside a granted window.
pub trait RawNor: ReadDevice {
    fn geometry(&self) -> Geometry;
    /// See `VirtualNor::has_complete_c_v2_11_3_history`. A physical part
    /// answers `false`: the adapter then supplies the bounded session
    /// history itself (module docs).
    fn has_complete_c_v2_11_3_history(&self) -> bool;
    /// See `VirtualNor::page_was_attempted`. Only called when the driver
    /// claims complete history; the default is the conservative answer.
    fn page_was_attempted(&mut self, _block: u32, _offset: u32) -> Result<bool, Self::Error> {
        Ok(true)
    }
    /// Issues a page program (records the attempt before the effect).
    fn start_program(
        &mut self,
        block: u32,
        offset: u32,
        page: &[u8; 256],
    ) -> Result<(), Self::Error>;
    /// Issues a block erase.
    fn start_erase(&mut self, block: u32) -> Result<(), Self::Error>;
    /// WIP: the issued program or erase (resumed, not suspended) is still
    /// running. A driver timeout is reported as an error.
    fn busy(&mut self) -> Result<bool, Self::Error>;
    /// The part supports erase suspend/resume.
    fn erase_suspendable(&self) -> bool;
    /// Suspends the running erase; returns once suspended (≤ tSUS).
    fn suspend_erase(&mut self) -> Result<(), Self::Error>;
    /// Resumes the suspended erase.
    fn resume_erase(&mut self) -> Result<(), Self::Error>;
}

/// Adapter errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashError<E> {
    Device(E),
    /// The arbiter refused the window (for example, a blocking erase outside
    /// maintenance mode). The filesystem treats it like any device error:
    /// the operation's effect is the prefix so far, and the instance
    /// poisons.
    Denied,
}

impl<E> From<Denied> for FlashError<E> {
    fn from(_: Denied) -> Self {
        Self::Denied
    }
}

/// Blocks tracked by the adapter's session history.
pub const SESSION_BLOCKS: usize = 8;

/// [`RawNor`] + [`FlashWindow`] → `AsyncNor`.
pub struct Arbitrated<R, W> {
    raw: R,
    window: W,
    /// An erase a dropped future left suspended (window closed).
    pending: Option<u32>,
    /// Program history of this power session (used when the driver has no
    /// complete history).
    history: SessionHistory<SESSION_BLOCKS>,
}

impl<R: RawNor, W: FlashWindow> Arbitrated<R, W> {
    pub const fn new(raw: R, window: W) -> Self {
        Self {
            raw,
            window,
            pending: None,
            history: SessionHistory::new(),
        }
    }

    /// The erase a cancelled operation left suspended, if any.
    pub fn pending_erase(&self) -> Option<u32> {
        self.pending
    }

    /// Completes an erase a cancelled operation left suspended (sliced).
    /// The server calls this after `unmount` and before remounting. Medium
    /// operations call it implicitly.
    pub async fn finish_pending(&mut self) -> Result<(), FlashError<R::Error>> {
        if let Some(block) = self.pending {
            self.erase_sliced(block, true).await?;
        }
        Ok(())
    }

    pub fn into_parts(self) -> (R, W, Option<u32>) {
        (self.raw, self.window, self.pending)
    }

    pub fn window_mut(&mut self) -> &mut W {
        &mut self.window
    }

    /// Runs `f` inside a window of `kind`, closing it on every path. `f` is
    /// synchronous, so the window is never held across an await.
    async fn in_window<T>(
        &mut self,
        kind: WindowKind,
        f: impl FnOnce(&mut R, &mut W) -> Result<T, R::Error>,
    ) -> Result<T, FlashError<R::Error>> {
        self.window.open(kind).await?;
        let result = f(&mut self.raw, &mut self.window);
        self.window.close();
        result.map_err(FlashError::Device)
    }

    async fn erase_sliced(&mut self, block: u32, resume: bool) -> Result<(), FlashError<R::Error>> {
        let mut started = resume;
        loop {
            let done = self
                .in_window(WindowKind::EraseSlice, |raw, window| {
                    if started {
                        raw.resume_erase()?;
                    } else {
                        raw.start_erase(block)?;
                    }
                    while raw.busy()? {
                        if window.expired() {
                            raw.suspend_erase()?;
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })
                .await;
            match done {
                Ok(true) => {
                    self.pending = None;
                    self.history.erase_completed(block);
                    return Ok(());
                }
                Ok(false) => {
                    started = true;
                    // Suspended, window closed: a drop from here on leaves
                    // the erase pending.
                    self.pending = Some(block);
                    self.window.gap().await;
                }
                Err(error) => {
                    // The chip state is unknown; a pending marker would
                    // make the next op resume blindly. A device error poisons
                    // the volume, and the integration re-initialises the part.
                    if started {
                        self.pending = Some(block);
                    }
                    return Err(error);
                }
            }
        }
    }
}

impl<R: RawNor, W: FlashWindow> ReadDevice for Arbitrated<R, W> {
    type Error = FlashError<R::Error>;

    /// Reads run outside any window. With XIP-mapped flash the integration
    /// reads through the cache or a DMA path that the arbiter serialises.
    /// A read of a block whose erase is pending returns indeterminate data,
    /// the same as after a power cut during that erase.
    fn read(&mut self, block: u32, offset: u32, output: &mut [u8]) -> Result<(), Self::Error> {
        self.raw
            .read(block, offset, output)
            .map_err(FlashError::Device)
    }
}

impl<R: RawNor, W: FlashWindow> AsyncNor for Arbitrated<R, W> {
    fn has_complete_c_v2_11_3_history(&self) -> bool {
        self.raw.has_complete_c_v2_11_3_history()
    }
    fn has_session_bounded_history(&self) -> bool {
        !self.raw.has_complete_c_v2_11_3_history()
    }
    fn geometry(&self) -> Geometry {
        self.raw.geometry()
    }
    fn program_size(&self) -> u32 {
        256
    }
    fn page_was_attempted(&mut self, block: u32, offset: u32) -> Result<bool, Self::Error> {
        if self.raw.has_complete_c_v2_11_3_history() {
            self.raw
                .page_was_attempted(block, offset)
                .map_err(FlashError::Device)
        } else {
            Ok(self.history.page_was_attempted(block, offset))
        }
    }
    async fn program(
        &mut self,
        block: u32,
        offset: u32,
        page: &[u8; 256],
    ) -> Result<(), Self::Error> {
        self.finish_pending().await?;
        // Recorded before the effect, even if the window is then refused.
        self.history.program_started(block, offset);
        self.in_window(WindowKind::Program, |raw, _| {
            raw.start_program(block, offset, page)?;
            while raw.busy()? {}
            Ok(())
        })
        .await
    }
    async fn erase(&mut self, block: u32) -> Result<(), Self::Error> {
        self.finish_pending().await?;
        self.history.erase_started(block);
        if self.raw.erase_suspendable() {
            self.erase_sliced(block, false).await
        } else {
            self.in_window(WindowKind::EraseBlocking, |raw, _| {
                raw.start_erase(block)?;
                while raw.busy()? {}
                Ok(())
            })
            .await?;
            self.history.erase_completed(block);
            Ok(())
        }
    }
    async fn barrier(&mut self) -> Result<(), Self::Error> {
        // NOR has no write cache: once WIP clears, the effect is durable.
        self.finish_pending().await
    }
    async fn checkpoint(&mut self) {
        YieldNow(false).await
    }
}

/// Executor-agnostic single yield: `Pending` once (waking itself), then
/// ready.
pub struct YieldNow(pub bool);

impl Future for YieldNow {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

// SPDX-License-Identifier: BSD-3-Clause
