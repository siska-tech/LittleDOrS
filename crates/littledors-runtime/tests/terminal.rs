use littledors_runtime::terminal::{Router, virtual_backend::VirtualConsole};
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND, UNSUPPORTED, terminal as w};

const OWNER: u32 = 7;

fn word(reply: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(reply[index * 4..index * 4 + 4].try_into().unwrap())
}

fn write(id: u32, generation: u32, bytes: &[u8]) -> Vec<u8> {
    let mut request = w::request(w::WRITE, id, generation, bytes.len() as u32).to_vec();
    request.extend_from_slice(bytes);
    request
}

#[test]
fn bounded_loopback_and_switch_discard_unread_input() {
    let mut console = VirtualConsole::new();
    let get = |console: &mut VirtualConsole, op, id, generation, arg| {
        console.dispatch(OWNER, &w::request(op, id, generation, arg))
    };
    assert_eq!(
        word(&get(&mut console, w::ENUMERATE, 0, 0, 1).unwrap(), 0),
        2
    );
    assert_eq!(get(&mut console, w::ENUMERATE, 0, 0, 2), Err(NOT_FOUND));
    assert_eq!(get(&mut console, w::SIZE, 1, 0, 0), Err(UNSUPPORTED));

    let old = word(&get(&mut console, w::SELECT, 1, 0, 0).unwrap(), 0);
    console.configure(1, 1, 3, false).unwrap();
    let request = write(1, old, b"abcdef");
    let ticket = word(&console.dispatch(OWNER, &request).unwrap(), 0);
    assert_eq!(console.dispatch(OWNER, &request), Err(BUSY));
    assert_eq!(console.dispatch(OWNER + 1, &request), Err(INVALID));
    assert_eq!(
        console.dispatch(OWNER, &request[..request.len() - 1]),
        Err(INVALID)
    );
    console.turn();
    assert_eq!(get(&mut console, w::POLL, 1, old, ticket), Err(BUSY));
    console.turn();
    assert_eq!(
        word(&get(&mut console, w::POLL, 1, old, ticket).unwrap(), 1),
        3
    );
    let ticket = word(&get(&mut console, w::READ, 1, old, 2).unwrap(), 0);
    console.turn();
    let response = get(&mut console, w::POLL, 1, old, ticket).unwrap();
    assert_eq!(&response[w::HEADER..w::HEADER + 2], b"ab");

    console.set_online(2, false).unwrap();
    assert_eq!(get(&mut console, w::SELECT, 2, 0, 0), Err(IO));
    assert_eq!(word(&get(&mut console, w::ROUTE, 0, 0, 0).unwrap(), 1), 1);
    console.set_online(2, true).unwrap();
    get(&mut console, w::SELECT, 2, 0, 0).unwrap();
    assert_eq!(get(&mut console, w::SELECT, 1, 0, 0), Err(BUSY));
    console.turn();
    let new = word(&get(&mut console, w::SELECT, 1, 0, 0).unwrap(), 0);
    assert_ne!(new, old);
    assert_eq!(get(&mut console, w::READ, 1, old, 1), Err(INVALID));
    let ticket = word(&get(&mut console, w::READ, 1, new, 1).unwrap(), 0);
    console.turn();
    assert_eq!(get(&mut console, w::POLL, 1, new, ticket), Err(BUSY));
    get(&mut console, w::CANCEL, 1, new, ticket).unwrap();
    assert_eq!(
        word(&get(&mut console, w::POLL, 1, new, ticket).unwrap(), 0),
        w::CANCELLED
    );
}

#[test]
fn disconnect_and_stale_backend_events_cannot_mutate_a_new_session() {
    let mut router = Router::new();
    let get = |router: &mut Router, op, id, generation, arg| {
        router.dispatch(OWNER, &w::request(op, id, generation, arg))
    };
    let old = word(&get(&mut router, w::SELECT, 1, 0, 0).unwrap(), 0);
    get(&mut router, w::READ, 1, old, 4).unwrap();
    let (delayed, ..) = router.start(1).unwrap();
    router.set_online(1, false).unwrap();
    let stopping = router.stopping(1).unwrap();
    router.set_online(1, true).unwrap();
    assert_eq!(get(&mut router, w::POLL, 1, old, delayed.ticket), Err(IO));
    assert_eq!(get(&mut router, w::SELECT, 1, 0, 0), Err(BUSY));
    assert_eq!(word(&get(&mut router, w::ROUTE, 0, 0, 0).unwrap(), 1), 0);
    assert!(router.acknowledge_stop(1, stopping, true));
    let new = word(&get(&mut router, w::SELECT, 1, 0, 0).unwrap(), 0);
    let ticket = word(&get(&mut router, w::READ, 1, new, 1).unwrap(), 0);
    let (current, ..) = router.start(1).unwrap();
    assert!(!router.acknowledge_stop(1, stopping, true));
    assert!(!router.complete(delayed, 1, b"x"));
    assert!(!router.complete(current, 2, b"zz"));
    assert!(router.complete(current, 1, b"y"));
    assert!(!router.complete(current, 1, b"z"));
    assert_eq!(
        get(&mut router, w::POLL, 1, new, ticket).unwrap()[w::HEADER],
        b'y'
    );
}

#[test]
fn failed_stop_keeps_port_isolated_and_recovery_route_available() {
    let mut console = VirtualConsole::new();
    let get = |console: &mut VirtualConsole, op, id, generation, arg| {
        console.dispatch(OWNER, &w::request(op, id, generation, arg))
    };
    let generation = word(&get(&mut console, w::SELECT, 1, 0, 0).unwrap(), 0);
    console.configure(1, 0, 1, true).unwrap();
    console
        .dispatch(OWNER, &write(1, generation, b"held"))
        .unwrap();
    console.retire(OWNER);
    assert_eq!(
        word(&get(&mut console, w::DESCRIBE, 1, 0, 0).unwrap(), 2),
        w::QUARANTINED
    );
    console.set_online(1, false).unwrap();
    console.set_online(1, true).unwrap();
    assert_eq!(get(&mut console, w::SELECT, 1, 0, 0), Err(IO));
    assert_eq!(word(&get(&mut console, w::ROUTE, 0, 0, 0).unwrap(), 1), 0);
    get(&mut console, w::SELECT, 2, 0, 0).unwrap();
}

#[test]
fn full_mailbox_applies_backpressure_until_a_queued_write_is_cancelled() {
    let mut console = VirtualConsole::new();
    let get = |console: &mut VirtualConsole, op, epoch, arg| {
        console.dispatch(OWNER, &w::request(op, 1, epoch, arg))
    };
    let epoch = word(&get(&mut console, w::SELECT, 0, 0).unwrap(), 0);
    console.configure(1, 0, w::CAPACITY, false).unwrap();
    let fill = write(1, epoch, &[b'a'; w::CAPACITY]);
    let ticket = word(&console.dispatch(OWNER, &fill).unwrap(), 0);
    console.turn();
    assert_eq!(
        word(&get(&mut console, w::POLL, epoch, ticket).unwrap(), 1),
        w::CAPACITY as u32
    );
    let ticket = word(&console.dispatch(OWNER, &write(1, epoch, b"x")).unwrap(), 0);
    console.turn();
    assert_eq!(get(&mut console, w::POLL, epoch, ticket), Err(BUSY));
    get(&mut console, w::CANCEL, epoch, ticket).unwrap();
    get(&mut console, w::POLL, epoch, ticket).unwrap();
    let ticket = word(&get(&mut console, w::READ, epoch, 64).unwrap(), 0);
    console.turn();
    let response = get(&mut console, w::POLL, epoch, ticket).unwrap();
    assert_eq!(&response[w::HEADER..], &[b'a'; w::CAPACITY]);
}
