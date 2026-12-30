//! Polling one pinned root future from the service STEP.
//!
//! This is not an executor: it never spawns, never runs on its own and has no
//! queue. The Core STEP subscription (1 ms) is the only scheduler, so the
//! existing Core ordering, watchdog and recovery stay in charge. A waker only
//! records a request for the next STEP in a Core-owned cell; its data word is
//! `(slot, generation)` and never a pointer into the service image. After
//! STOP retires the generation, a surviving waker clone has no effect, and no
//! Core structure holds an address inside the unloaded image.

use core::future::Future;
use core::pin::Pin;
use core::sync::atomic::{AtomicU32, Ordering};
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

/// Core-side wake cells, one per service slot. Generation 0 means retired.
pub struct WakeTable<const N: usize> {
    generation: [AtomicU32; N],
    pending: [AtomicU32; N],
    rejected: AtomicU32,
}

impl<const N: usize> WakeTable<N> {
    pub const fn new() -> Self {
        Self {
            generation: [const { AtomicU32::new(0) }; N],
            pending: [const { AtomicU32::new(0) }; N],
            rejected: AtomicU32::new(0),
        }
    }

    pub fn arm(&self, slot: usize, generation: u32) {
        self.pending[slot].store(0, Ordering::Relaxed);
        self.generation[slot].store(generation, Ordering::Release);
    }

    pub fn retire(&self, slot: usize) {
        self.generation[slot].store(0, Ordering::Release);
        self.pending[slot].store(0, Ordering::Relaxed);
    }

    /// Wake request from inside the image or from a Core completion path.
    pub fn request(&self, slot: usize, generation: u32) -> bool {
        if slot < N && generation != 0 && self.generation[slot].load(Ordering::Acquire) == generation {
            self.pending[slot].store(generation, Ordering::Release);
            true
        } else {
            // Load/store only: ARMv6-M has no compare-and-swap. The Core
            // updates this table from thread mode only.
            let count = self.rejected.load(Ordering::Relaxed);
            self.rejected.store(count.wrapping_add(1), Ordering::Relaxed);
            false
        }
    }

    /// Consumed by the Core before calling STEP.
    pub fn take(&self, slot: usize) -> bool {
        let generation = self.generation[slot].load(Ordering::Acquire);
        let pending = self.pending[slot].load(Ordering::Acquire);
        self.pending[slot].store(0, Ordering::Release);
        generation != 0 && pending == generation
    }

    pub fn rejected(&self) -> u32 {
        self.rejected.load(Ordering::Relaxed)
    }

    pub fn live(&self) -> usize {
        self.generation
            .iter()
            .filter(|g| g.load(Ordering::Relaxed) != 0)
            .count()
    }
}

impl<const N: usize> Default for WakeTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// The table the wakers of this image report to. In a product build this is
/// a Core object behind a dispatch operation; the image keeps no copy of it.
pub trait WakeSink: Sync {
    fn request(&self, slot: usize, generation: u32) -> bool;
}

impl<const N: usize> WakeSink for WakeTable<N> {
    fn request(&self, slot: usize, generation: u32) -> bool {
        WakeTable::request(self, slot, generation)
    }
}

static SINK: AtomicU32 = AtomicU32::new(0);
static mut TABLE: Option<&'static dyn WakeSink> = None;

/// Install the sink once per image load (single-threaded STEP context).
pub fn install(sink: &'static dyn WakeSink) {
    // SAFETY: STEP/INIT are serialized by the Core; no other reader runs.
    unsafe { TABLE = Some(sink) };
    SINK.store(1, Ordering::Release);
}

fn pack(slot: usize, generation: u32) -> *const () {
    (((slot as usize) << 24) | (generation as usize & 0x00ff_ffff)) as *const ()
}

fn unpack(data: *const ()) -> (usize, u32) {
    let word = data as usize;
    (word >> 24, (word & 0x00ff_ffff) as u32)
}

fn wake_by_ref(data: *const ()) {
    let (slot, generation) = unpack(data);
    if SINK.load(Ordering::Acquire) == 1 {
        // SAFETY: written once before any waker exists.
        if let Some(sink) = unsafe { TABLE } {
            sink.request(slot, generation);
        }
    }
}

static VTABLE: RawWakerVTable = RawWakerVTable::new(
    |data| RawWaker::new(data, &VTABLE),
    wake_by_ref,
    wake_by_ref,
    |_| {},
);

/// Generation numbers are truncated to 24 bits inside a waker word.
pub fn waker(slot: usize, generation: u32) -> Waker {
    // SAFETY: the vtable functions only read the data word as an integer.
    unsafe { Waker::from_raw(RawWaker::new(pack(slot, generation), &VTABLE)) }
}

/// One root future in service-owned storage.
pub struct StepTask<F: Future> {
    future: Option<F>,
    slot: usize,
    generation: u32,
    pub polls: u32,
}

impl<F: Future> StepTask<F> {
    pub const fn empty(slot: usize) -> Self {
        Self {
            future: None,
            slot,
            generation: 0,
            polls: 0,
        }
    }

    pub fn start(&mut self, generation: u32, future: F) {
        self.future = Some(future);
        self.generation = generation & 0x00ff_ffff;
        self.polls = 0;
    }

    pub fn is_running(&self) -> bool {
        self.future.is_some()
    }

    /// Poll once from STEP. A completed future is dropped immediately.
    pub fn step(&mut self) -> Option<F::Output> {
        let future = self.future.as_mut()?;
        let waker = waker(self.slot, self.generation);
        let mut cx = Context::from_waker(&waker);
        // SAFETY: the future is never moved while `Some`; it is dropped in place.
        let pinned = unsafe { Pin::new_unchecked(future) };
        self.polls += 1;
        match pinned.poll(&mut cx) {
            Poll::Ready(output) => {
                self.future = None;
                Some(output)
            }
            Poll::Pending => None,
        }
    }

    /// STOP: drop the future at its current await point. The caller must have
    /// stopped every bus/DMA producer the future was waiting on first.
    pub fn retire(&mut self) {
        self.future = None;
        self.generation = 0;
    }
}
