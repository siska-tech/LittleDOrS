//! HRI WP-05: [`Exchange`], a single-slot request/reply transport (the
//! LFS-4.6C candidate C1).
//!
//! [`Channels`](crate::server::Channels) keeps a request slot *and* a reply
//! slot. `Exchange` keeps one slot that holds, in turn, the request, the
//! in-flight marker and the reply, so its storage is the larger of the two
//! messages instead of their sum.
//!
//! It also offers a **non-blocking client** ([`Exchange::try_start`] /
//! [`Exchange::try_finish`]). That is the shape a synchronous IPC dispatch
//! needs (LittleDOʳS VFS: the Core never blocks inside dispatch, so a
//! mutation answers `CONTINUE` and the caller polls; VFS 1.1 proposal,
//! option B). The async client ([`FsClient`]) and the non-blocking client
//! must not be mixed on one exchange.
//!
//! **In-place client** (LFS-6.1, adopted from LittleCore Phase 4):
//! [`Exchange::try_start_parts`] copies only the valid path and payload
//! bytes straight into the slot, and [`Exchange::try_finish_into`] copies
//! only the valid reply bytes into the caller's output (or none). No
//! `Request`/`Reply` value is built on the caller's stack. The reply's
//! payload reuses the request's payload area; no second buffer or pool is
//! reserved.
//!
//! **Cancellation contract** (the same as `Channels`): a dropped async call
//! never cancels a filesystem operation. If its request was placed, the
//! server completes it and the next call discards the stale reply by ticket.
//! A stale reply that carries a handle is closed by the next call, so a
//! dropped `open`/`create` never leaks a server slot.

use crate::server::{FsClient, Op, Reply, Request, ServerError, Transport, Value};
use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::mutex::{Mutex, MutexGuard};
use embassy_sync::waitqueue::WakerRegistration;

#[derive(Clone, Copy)]
enum Phase {
    Empty,
    /// Placed by a client, not yet taken by the server.
    Request,
    /// Taken by the server, which holds the slot until it answers.
    InFlight,
    Reply(Result<Value, ServerError>),
}

struct Inner {
    phase: Phase,
    /// Ticket of the request in the slot (and of its reply).
    ticket: u32,
    server: WakerRegistration,
    client: WakerRegistration,
}

/// Client-side state behind the client lock.
struct ClientState {
    ticket: u32,
    orphan: Option<crate::server::Handle>,
}

/// The single-slot transport: one server, serialised clients.
///
/// LFS-6.1 WP-04: the request/reply buffer lives in `slot` and is **lent**
/// to the server in place ([`Transport::receive`] returns a guard), so the
/// server future holds a guard instead of a copy of the request.
///
/// Who may hold `slot` (all safe code; the lock is only an ownership token):
///
/// | phase | holder |
/// | --- | --- |
/// | `Empty` | nobody; a client takes it only inside `inner`'s lock to fill it |
/// | `Request` | nobody (the filling client released it before publishing) |
/// | `InFlight` | the server, across its awaits, until it answers |
/// | `Reply` | nobody; a client takes it only inside `inner`'s lock to drain it |
///
/// A client therefore never waits for `slot`, and the server finds it free
/// whenever it sees `Request`. A failed `try_lock` is treated as `Occupied`
/// (client) or as not ready yet (server); it does not panic.
pub struct Exchange<M: RawMutex, const P: usize, const N: usize> {
    inner: BlockingMutex<M, RefCell<Inner>>,
    slot: Mutex<M, Request<P, N>>,
    client: Mutex<M, ClientState>,
}

/// [`Exchange::try_start`] refused: a request is already placed or in
/// flight, or an unread reply is waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occupied;

/// A reply taken by [`Exchange::try_finish_into`]: its metadata and the
/// number of valid reply bytes (copied to the output if it was large
/// enough).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finished {
    pub ticket: u32,
    pub result: Result<Value, ServerError>,
    pub len: usize,
}

/// The server's in-place view of the request in the slot (WP-04).
pub type Lent<'a, M, const P: usize, const N: usize> = MutexGuard<'a, M, Request<P, N>>;

impl<M: RawMutex, const P: usize, const N: usize> Exchange<M, P, N> {
    pub const fn new() -> Self {
        Self {
            inner: BlockingMutex::new(RefCell::new(Inner {
                phase: Phase::Empty,
                ticket: 0,
                server: WakerRegistration::new(),
                client: WakerRegistration::new(),
            })),
            slot: Mutex::new(Request::new(Op::Status)),
            client: Mutex::new(ClientState {
                ticket: 0,
                orphan: None,
            }),
        }
    }

    /// Fills the empty slot with `fill` and publishes it, inside `inner`'s
    /// lock. `fill` returning false leaves the slot idle.
    #[inline(always)]
    fn place(
        &self,
        inner: &mut Inner,
        ticket: u32,
        fill: impl FnOnce(&mut Request<P, N>) -> bool,
    ) -> Result<bool, Occupied> {
        if !matches!(inner.phase, Phase::Empty) {
            return Err(Occupied);
        }
        let Ok(mut slot) = self.slot.try_lock() else {
            return Err(Occupied);
        };
        if !fill(&mut slot) {
            return Ok(false);
        }
        slot.ticket = ticket;
        drop(slot);
        inner.ticket = ticket;
        inner.phase = Phase::Request;
        inner.server.wake();
        Ok(true)
    }

    /// Drains a reply inside `inner`'s lock: `drain` sees the reply bytes.
    #[inline(always)]
    fn take<R>(
        &self,
        inner: &mut Inner,
        drain: impl FnOnce(&Request<P, N>, Result<Value, ServerError>) -> R,
    ) -> Option<R> {
        let Phase::Reply(result) = inner.phase else {
            return None;
        };
        let slot = self.slot.try_lock().ok()?;
        let taken = drain(&slot, result);
        drop(slot);
        inner.phase = Phase::Empty;
        Some(taken)
    }

    /// Non-blocking client: places `request` if the slot is empty and
    /// returns its ticket. The server is woken.
    pub fn try_start(&self, ticket: u32, request: Request<P, N>) -> Result<(), Occupied> {
        self.inner.lock(|inner| {
            self.place(&mut inner.borrow_mut(), ticket, |slot| {
                *slot = request;
                true
            })
            .map(|_| ())
        })
    }

    /// Places a request directly in the existing slot, copying only the
    /// supplied bytes. An input that does not fit leaves the slot idle.
    pub fn try_start_parts(
        &self,
        ticket: u32,
        op: Op,
        path: &[u8],
        data: &[u8],
    ) -> Result<bool, Occupied> {
        self.inner.lock(|inner| {
            self.place(&mut inner.borrow_mut(), ticket, |slot| {
                if !slot.path.set(path) || !slot.data.set(data) {
                    return false;
                }
                slot.op = op;
                true
            })
        })
    }

    /// Non-blocking client: takes the reply if the server has answered.
    pub fn try_finish(&self) -> Option<Reply<N>> {
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            let ticket = inner.ticket;
            self.take(&mut inner, |slot, result| Reply {
                ticket,
                result,
                data: slot.data,
            })
        })
    }

    /// Takes reply metadata and optionally copies the valid payload directly
    /// into the caller's output. A too-small output leaves it untouched and
    /// reports the required size in the consumed reply.
    pub fn try_finish_into(&self, output: Option<&mut [u8]>) -> Option<Finished> {
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            let ticket = inner.ticket;
            self.take(&mut inner, |slot, result| {
                let data = slot.data.as_slice();
                if let Some(target) = output.and_then(|bytes| bytes.get_mut(..data.len())) {
                    target.copy_from_slice(data);
                }
                Finished {
                    ticket,
                    result,
                    len: data.len(),
                }
            })
        })
    }

    /// True while a request is placed or in flight.
    pub fn busy(&self) -> bool {
        self.inner
            .lock(|inner| matches!(inner.borrow().phase, Phase::Request | Phase::InFlight))
    }

    async fn exchange(&self, state: &mut ClientState, request: Request<P, N>) -> Reply<N> {
        state.ticket = state.ticket.wrapping_add(1);
        let ticket = state.ticket;
        let mut request = Some(request);
        // Place the request once the slot is free. A reply left there by a
        // dropped earlier call is consumed first (its handle, if any, is
        // remembered as an orphan).
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if let Phase::Reply(result) = inner.phase {
                    if let Some(handle) = result.ok().and_then(|v| v.produced_handle()) {
                        state.orphan = Some(handle);
                    }
                    inner.phase = Phase::Empty;
                }
                let placed = match request.take() {
                    Some(value) => {
                        let mut value = Some(value);
                        let placed = self.place(&mut inner, ticket, |slot| {
                            *slot = value.take().expect("filled once");
                            true
                        });
                        request = value;
                        placed
                    }
                    None => Ok(true),
                };
                match placed {
                    Ok(_) => Poll::Ready(()),
                    Err(Occupied) => {
                        inner.client.register(cx.waker());
                        Poll::Pending
                    }
                }
            })
        })
        .await;
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if inner.ticket == ticket {
                    if let Some(reply) = self.take(&mut inner, |slot, result| Reply {
                        ticket,
                        result,
                        data: slot.data,
                    }) {
                        return Poll::Ready(reply);
                    }
                }
                inner.client.register(cx.waker());
                Poll::Pending
            })
        })
        .await
    }
}

impl<M: RawMutex, const P: usize, const N: usize> Default for Exchange<M, P, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: RawMutex, const P: usize, const N: usize> FsClient<P, N> for Exchange<M, P, N> {
    async fn call(&self, request: Request<P, N>) -> Reply<N> {
        let mut state = self.client.lock().await;
        if let Some(handle) = state.orphan {
            self.exchange(&mut state, Request::new(Op::Close { handle }))
                .await;
            state.orphan = None;
        }
        self.exchange(&mut state, request).await
    }
}

impl<M: RawMutex, const P: usize, const N: usize> Transport<P, N> for Exchange<M, P, N> {
    type Slot<'a>
        = Lent<'a, M, P, N>
    where
        Self: 'a;

    async fn receive(&self) -> Lent<'_, M, P, N> {
        poll_fn(|cx| {
            self.inner.lock(|inner| {
                let mut inner = inner.borrow_mut();
                if matches!(inner.phase, Phase::Request) {
                    // Free by construction (table above); if it were not,
                    // the server waits instead of copying or panicking.
                    if let Ok(slot) = self.slot.try_lock() {
                        inner.phase = Phase::InFlight;
                        return Poll::Ready(slot);
                    }
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                inner.server.register(cx.waker());
                Poll::Pending
            })
        })
        .await
    }

    async fn reply<'a>(&'a self, slot: Lent<'a, M, P, N>, result: Result<Value, ServerError>) {
        // The reply bytes are already in the slot: release it first, then
        // publish, so a client that sees `Reply` finds the slot free.
        drop(slot);
        self.inner.lock(|inner| {
            let mut inner = inner.borrow_mut();
            debug_assert!(matches!(inner.phase, Phase::InFlight));
            inner.phase = Phase::Reply(result);
            inner.client.wake();
        })
    }
}

#[cfg(test)]
mod tests {
    //! LFS-6.1 WP-03: the in-place client API of the single slot
    //! (`try_start_parts` / `try_finish_into`, adopted from LittleCore
    //! Phase 4). The server side is driven directly through `Transport`.
    use super::*;
    use crate::server::Handle;
    use embassy_futures::block_on;
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;

    type Ex = Exchange<NoopRawMutex, 8, 16>;

    /// Serves one request in place; returns a copy of what the server saw.
    fn serve_once(ex: &Ex, result: Result<Value, ServerError>, data: &[u8]) -> Request<8, 16> {
        let mut slot = block_on(ex.receive());
        let seen = Request {
            ticket: slot.ticket,
            op: slot.op,
            path: slot.path,
            data: slot.data,
        };
        assert!(slot.data.set(data));
        block_on(ex.reply(slot, result));
        seen
    }

    #[test]
    fn parts_are_placed_with_only_their_valid_bytes() {
        let ex = Ex::new();
        assert_eq!(ex.try_start_parts(7, Op::Mkdir, b"a/b", b"xy"), Ok(true));
        assert!(ex.busy());
        // The slot is held until the reply is taken.
        assert_eq!(ex.try_start_parts(8, Op::Status, b"", b""), Err(Occupied));
        let request = serve_once(&ex, Ok(Value::Done), b"");
        assert_eq!((request.ticket, request.op), (7, Op::Mkdir));
        assert_eq!(
            (request.path.as_slice(), request.data.as_slice()),
            (&b"a/b"[..], &b"xy"[..])
        );
        let done = ex.try_finish_into(None).unwrap();
        assert_eq!(
            (done.ticket, done.result, done.len),
            (7, Ok(Value::Done), 0)
        );
        assert!(!ex.busy());
        assert!(ex.try_finish_into(None).is_none());
    }

    #[test]
    fn oversized_parts_leave_the_slot_idle() {
        let ex = Ex::new();
        assert_eq!(ex.try_start_parts(1, Op::Stat, &[b'p'; 9], b""), Ok(false));
        assert_eq!(ex.try_start_parts(2, Op::Stat, b"p", &[0; 17]), Ok(false));
        assert!(!ex.busy());
        assert!(ex.try_finish().is_none());
        // Nothing was half-placed: the next request starts normally.
        assert_eq!(
            ex.try_start_parts(3, Op::Stat, &[b'p'; 8], &[1; 16]),
            Ok(true)
        );
        let request = serve_once(&ex, Ok(Value::Entry(None)), b"");
        assert_eq!((request.ticket, request.path.as_slice().len()), (3, 8));
        assert_eq!(request.data.as_slice(), &[1; 16]);
    }

    #[test]
    fn reply_bytes_go_straight_to_the_caller_output() {
        let ex = Ex::new();
        assert_eq!(ex.try_start_parts(4, Op::Stat, b"f", b""), Ok(true));
        serve_once(&ex, Ok(Value::Count(5)), b"hello");
        let mut out = [0xAA; 8];
        let done = ex.try_finish_into(Some(&mut out)).unwrap();
        assert_eq!(
            (done.ticket, done.result, done.len),
            (4, Ok(Value::Count(5)), 5)
        );
        assert_eq!(&out, b"hello\xAA\xAA\xAA");
    }

    #[test]
    fn too_small_output_is_untouched_and_the_size_is_reported() {
        let ex = Ex::new();
        assert_eq!(ex.try_start_parts(5, Op::Stat, b"f", b""), Ok(true));
        serve_once(&ex, Ok(Value::Count(6)), b"abcdef");
        let mut out = [0x55; 4];
        let done = ex.try_finish_into(Some(&mut out)).unwrap();
        // The reply is consumed: the caller sees len > capacity and decides.
        assert_eq!(done.len, 6);
        assert_eq!(out, [0x55; 4]);
        assert!(!ex.busy());
        assert!(ex.try_finish_into(None).is_none());
    }

    #[test]
    fn reply_is_not_visible_before_the_server_answers() {
        let ex = Ex::new();
        assert_eq!(ex.try_start_parts(6, Op::Status, b"", b""), Ok(true));
        assert!(ex.try_finish_into(None).is_none());
        let slot = block_on(ex.receive());
        // In flight: still busy, still no reply, still occupied.
        assert!(ex.busy() && ex.try_finish().is_none());
        assert_eq!(ex.try_start_parts(9, Op::Status, b"", b""), Err(Occupied));
        let handle = Handle::for_test(1, 42);
        block_on(ex.reply(slot, Ok(Value::Handle(handle))));
        // The metadata path keeps a produced handle visible to the caller
        // (the storage service closes it when its owner is gone).
        let done = ex.try_finish_into(None).unwrap();
        assert_eq!(
            done.result.ok().and_then(|value| value.produced_handle()),
            Some(handle)
        );
    }
}

// SPDX-License-Identifier: BSD-3-Clause
