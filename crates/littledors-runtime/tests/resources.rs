use littledors_runtime::resources::{Capability, Id, Leases};
use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, resource::*};

const CATALOG: &[Capability] = &[
    Capability {
        id: Id(UART, 0),
        modes: EXCLUSIVE,
        owners: &[1, 2],
    },
    Capability {
        id: Id(USB, 0),
        modes: EXCLUSIVE | SHARED,
        owners: &[],
    },
];

fn handle(output: [u8; 4]) -> [u8; 6] {
    [1, 0, output[0], output[1], output[2], output[3]]
}

#[test]
fn discovery_and_atomic_claims_enforce_board_policy_and_conflicts() {
    let mut leases = Leases::<4>::new();
    let mut first = [0; 4];
    assert_eq!(
        leases.dispatch(CATALOG, 1, DISCOVER, &[1, 0, UART, 0], &mut first[..1]),
        0
    );
    assert_eq!(first[0], EXCLUSIVE);
    assert_eq!(
        leases.dispatch(CATALOG, 7, DISCOVER, &[1, 0, UART, 0], &mut first[..1]),
        NO_RESOURCE
    );
    assert_eq!(
        leases.dispatch(CATALOG, 1, DISCOVER, &[2, 0, UART, 0], &mut first[..1]),
        UNSUPPORTED
    );
    assert_eq!(
        leases.dispatch(CATALOG, 1, ACQUIRE, &[1, 0, UART, 0, EXCLUSIVE], &mut first),
        0
    );
    let mut failed = [0xcc; 8];
    let request = [1, 0, USB, 0, SHARED, UART, 0, EXCLUSIVE];
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &request, &mut failed),
        BUSY
    );
    assert_eq!(failed, [0xcc; 8]);
    assert!(!leases.holds(2, Id(USB, 0)));
    assert_eq!(
        leases.dispatch(CATALOG, 2, RELEASE, &handle(first), &mut []),
        INVALID
    );
    leases.retire(1);
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &request, &mut failed),
        0
    );
    assert_eq!(
        leases.dispatch(CATALOG, 1, VALIDATE, &handle(first), &mut []),
        INVALID
    );
}

#[test]
fn shared_pinned_and_recycled_leases_invalidate_callback_tokens() {
    let mut leases = Leases::<2>::new();
    let mut first = [0; 4];
    let mut second = [0; 4];
    let request = [1, 0, USB, 0, SHARED];
    assert_eq!(
        leases.dispatch(CATALOG, 1, ACQUIRE, &request, &mut first),
        0
    );
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &[1, 0, USB, 0, EXCLUSIVE], &mut second),
        BUSY
    );
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &request, &mut second),
        0
    );
    leases.pin(1, Id(USB, 0));
    assert_eq!(
        leases.dispatch(CATALOG, 1, RELEASE, &handle(first), &mut []),
        BUSY
    );
    assert_eq!(
        leases.dispatch(CATALOG, 2, RELEASE, &handle(second), &mut []),
        0
    );
    assert_eq!(
        leases.dispatch(CATALOG, 2, VALIDATE, &handle(second), &mut []),
        INVALID
    );
    leases.retire(1);
    assert_eq!(
        leases.dispatch(CATALOG, 1, ACQUIRE, &request, &mut second),
        0
    );
    assert_ne!(first, second);
    assert_eq!(
        leases.dispatch(CATALOG, 1, VALIDATE, &handle(first), &mut []),
        INVALID
    );
    leases.disable();
    assert_eq!(
        leases.dispatch(CATALOG, 1, VALIDATE, &handle(second), &mut []),
        BUSY
    );
    assert!(!leases.holds(1, Id(USB, 0)));
}

#[test]
fn failed_multi_claim_at_capacity_is_atomic_and_all_slots_can_be_reused() {
    let mut leases = Leases::<2>::new();
    let shared = [1, 0, USB, 0, SHARED];
    let pair = [1, 0, USB, 0, SHARED, UART, 0, EXCLUSIVE];
    let mut first = [0; 4];
    assert_eq!(leases.dispatch(CATALOG, 3, ACQUIRE, &shared, &mut first), 0);
    let mut tokens = [0xa5; 8];
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &pair, &mut tokens),
        NO_RESOURCE
    );
    assert_eq!(tokens, [0xa5; 8]);
    assert!(!leases.holds(2, Id(USB, 0)));
    assert!(!leases.holds(2, Id(UART, 0)));
    leases.retire(3);
    assert_eq!(
        leases.dispatch(CATALOG, 3, VALIDATE, &handle(first), &mut []),
        INVALID
    );
    for _ in 0..32 {
        assert_eq!(leases.dispatch(CATALOG, 2, ACQUIRE, &pair, &mut tokens), 0);
        leases.retire(2);
    }
}

#[test]
fn backend_rollback_retires_only_its_pinned_claims() {
    let mut leases = Leases::<2>::new();
    let mut tokens = [0; 8];
    let request = [1, 0, USB, 0, SHARED, UART, 0, EXCLUSIVE];
    assert_eq!(
        leases.dispatch(CATALOG, 2, ACQUIRE, &request, &mut tokens),
        0
    );
    leases.pin(2, Id(USB, 0));
    leases.pin(2, Id(UART, 0));
    leases.retire_pinned(2, &[Id(USB, 0)]);
    assert_eq!(
        leases.dispatch(
            CATALOG,
            2,
            VALIDATE,
            &handle(tokens[..4].try_into().unwrap()),
            &mut []
        ),
        INVALID
    );
    assert_eq!(
        leases.dispatch(
            CATALOG,
            2,
            VALIDATE,
            &handle(tokens[4..].try_into().unwrap()),
            &mut []
        ),
        0
    );
}

#[test]
fn timer_retirement_at_deadline_invalidates_all_pending_slots() {
    use littledors_runtime::{io_map::TIMER_COUNT, io_timer::Timers};
    use littledors_sdk::io;

    let mut timers = Timers::new();
    let mut old = [[0; 4]; TIMER_COUNT];
    for (index, ticket) in old.iter_mut().enumerate() {
        assert_eq!(
            timers.dispatch(index, (1, 7), io::TIMER_SUBMIT, 10, 0, ticket),
            0
        );
        assert_eq!(
            timers.dispatch(index, (1, 7), io::TIMER_SUBMIT, 10, 0, &mut [0; 4]),
            BUSY
        );
    }
    timers.retire(1);
    for (index, ticket) in old.into_iter().enumerate() {
        let stale = u32::from_le_bytes(ticket);
        assert_eq!(
            timers.dispatch(index, (1, 7), io::TIMER_POLL, stale, 10, &mut []),
            INVALID
        );
        let mut next = [0; 4];
        assert_eq!(
            timers.dispatch(index, (2, 8), io::TIMER_SUBMIT, 1, 10, &mut next),
            0
        );
        assert_ne!(next, ticket);
        assert_eq!(
            timers.dispatch(index, (2, 8), io::TIMER_POLL, stale, 11, &mut []),
            INVALID
        );
        assert_eq!(
            timers.dispatch(
                index,
                (2, 8),
                io::TIMER_POLL,
                u32::from_le_bytes(next),
                11,
                &mut []
            ),
            0
        );
    }
}
