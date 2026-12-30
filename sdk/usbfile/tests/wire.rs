use littledors_sdk::{self as abi, vfs};
use littledors_usbfile::*;

#[derive(Default)]
struct Disk {
    calls: usize,
    fail: bool,
    read_busy: bool,
}

impl Backend for Disk {
    fn vfs(&mut self, operation: u32, _: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        self.calls += 1;
        if self.fail {
            return Err(abi::IO);
        }
        if operation == vfs::READ && self.read_busy {
            return Err(abi::BUSY);
        }
        let bytes: &[u8] = match operation {
            vfs::OPEN => &[1, 0, 0, 0, 0, 0, 0, 0],
            vfs::STAT => &[1, 0, 3, 0, 0, 0],
            vfs::READ => b"abc",
            vfs::CLOSE => &[],
            _ => panic!("unexpected backend call"),
        };
        output[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

const GENERATION: u32 = 0x1234_5678;

fn golden(name: &str) -> Vec<u8> {
    let hex = include_str!("../../../tools/usbfile/golden.hex")
        .lines()
        .find_map(|row| row.strip_prefix(name)?.strip_prefix(' '))
        .unwrap();
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn frame(op: u8, id: u32, generation: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::from(*b"LDUF\x01\x00\x00\x00");
    bytes[5] = op;
    bytes.extend(generation.to_le_bytes());
    bytes.extend(id.to_le_bytes());
    bytes.extend((payload.len() as u16).to_le_bytes());
    bytes.extend([0, 0]);
    bytes.extend(payload);
    bytes.extend(crc32(&bytes).to_le_bytes());
    bytes
}

fn exchange(session: &mut Session, disk: &mut Disk, request: &[u8]) -> Vec<u8> {
    let chunks = request.chunks(7);
    let total = chunks.len();
    for (index, chunk) in chunks.enumerate() {
        let result = session.ingest(chunk, disk);
        assert!(if index + 1 == total {
            matches!(result, Ingest::Reply)
        } else {
            matches!(result, Ingest::More)
        });
    }
    let mut reply = [0; FRAME];
    let length = session.take(&mut reply);
    reply[..length].to_vec()
}

fn start() -> (Session, Disk) {
    let mut session = Session::new();
    let mut disk = Disk::default();
    session.start(GENERATION, 2);
    assert_eq!(
        exchange(&mut session, &mut disk, &golden("hello_request")),
        golden("hello_response")
    );
    (session, disk)
}

fn status(reply: &[u8]) -> u16 {
    u16::from_le_bytes(reply[6..8].try_into().unwrap())
}

#[test]
fn deferred_commit_is_replayed_without_resubmitting_and_old_generation_is_rejected() {
    #[derive(Default)]
    struct Writer {
        requests: Vec<Vec<u8>>,
        response: Option<[u8; 4]>,
    }
    impl Backend for Writer {
        fn vfs(&mut self, _: u32, _: &[u8], _: &mut [u8]) -> Result<usize, i32> {
            panic!("commit uses the deferred mailbox");
        }
        fn write_mode(&mut self) -> bool { true }
        fn submit_write(&mut self, request: &[u8]) -> Result<(), u16> {
            self.requests.push(request.to_vec());
            Ok(())
        }
        fn poll_write(&mut self, output: &mut [u8]) -> Option<Result<usize, u16>> {
            let response = self.response.take()?;
            output[..4].copy_from_slice(&response);
            Some(Ok(4))
        }
    }
    let mut session = Session::new();
    let mut backend = Writer::default();
    session.start(GENERATION, 2);
    assert!(matches!(session.ingest(&golden("hello_request"), &mut backend), Ingest::Reply));
    let mut reply = [0; FRAME];
    session.take(&mut reply);

    let payload = [0x12; 12];
    let request = frame(COMMIT_WRITE, 2, GENERATION, &payload);
    assert!(matches!(session.ingest(&request, &mut backend), Ingest::Pending));
    assert!(!session.resume_write(&mut backend));
    assert_eq!(backend.requests.len(), 1);
    backend.response = Some([0x12; 4]);
    assert!(session.resume_write(&mut backend));
    let size = session.take(&mut reply);
    let original = reply[..size].to_vec();
    assert_eq!(status(&original), 0);
    assert!(matches!(session.ingest(&request, &mut backend), Ingest::Reply));
    let size = session.take(&mut reply);
    assert_eq!(&reply[..size], original);
    assert_eq!(backend.requests.len(), 1);

    session.start(GENERATION + 1, 2);
    session.ingest(&golden("hello_request"), &mut backend);
    session.take(&mut reply);
    assert!(matches!(session.ingest(&request, &mut backend), Ingest::Reply));
    session.take(&mut reply);
    assert_eq!(status(&reply), STALE_SESSION);
    assert_eq!(backend.requests.len(), 1);
}

#[test]
fn fragmented_golden_packets_and_read_only_gate() {
    let (mut session, mut disk) = start();
    assert_eq!(
        exchange(&mut session, &mut disk, &golden("hello_request")),
        golden("hello_response")
    );
    assert_eq!(
        exchange(&mut session, &mut disk, &golden("capabilities_request")),
        golden("capabilities_ro_response")
    );
    assert_eq!(
        exchange(&mut session, &mut disk, &golden("stat_request")),
        golden("stat_readonly_response")
    );
    assert_eq!(
        exchange(
            &mut session,
            &mut disk,
            &frame(BEGIN_WRITE, 4, GENERATION, b"/data")
        ),
        golden("read_only_error")
    );
    for op in BEGIN_WRITE + 1..=RENAME {
        assert_eq!(
            status(&exchange(
                &mut session,
                &mut disk,
                &frame(op, u32::from(op) - 6, GENERATION, &[])
            )),
            READ_ONLY
        );
    }
    assert_eq!(disk.calls, 1);
}

#[test]
fn crc_and_oversize_fail_before_backend() {
    let mut session = Session::new();
    let mut disk = Disk::default();
    session.start(GENERATION, 2);
    let mut bad = golden("hello_request");
    bad[21] ^= 1;
    assert_eq!(
        exchange(&mut session, &mut disk, &bad),
        golden("crc_error_response")
    );
    assert!(session.disconnected());
    session.start(GENERATION, 2);
    let header = frame(HELLO, 1, 0, &[0; MAX_PAYLOAD + 1]);
    assert!(matches!(
        session.ingest(&header[..HEADER], &mut disk),
        Ingest::Broken
    ));
    let mut garbage = golden("hello_request");
    garbage[0] ^= 1;
    session.start(GENERATION, 2);
    assert!(matches!(
        session.ingest(&garbage, &mut disk),
        Ingest::Broken
    ));
    assert_eq!(disk.calls, 0);
}

#[test]
fn replay_read_does_not_advance_position_or_hash_twice() {
    let (mut session, mut disk) = start();
    let opened = exchange(
        &mut session,
        &mut disk,
        &frame(OPEN_READ, 2, GENERATION, b"/f"),
    );
    let handle = &opened[HEADER..HEADER + 8];
    let mut read = Vec::from(handle);
    read.extend(3u16.to_le_bytes());
    disk.read_busy = true;
    let busy = frame(READ, 3, GENERATION, &read);
    let deferred = exchange(&mut session, &mut disk, &busy);
    assert_eq!(status(&deferred), BUSY);
    assert_eq!(exchange(&mut session, &mut disk, &busy), deferred);
    assert_eq!(disk.calls, 3);
    disk.read_busy = false;

    let request = frame(READ, 4, GENERATION, &read);
    let reply = exchange(&mut session, &mut disk, &request);
    assert_eq!(&reply[HEADER..HEADER + 3], b"abc");
    assert_eq!(exchange(&mut session, &mut disk, &request), reply);
    assert_eq!(disk.calls, 4);
    let close = exchange(
        &mut session,
        &mut disk,
        &frame(CLOSE, 5, GENERATION, handle),
    );
    assert_eq!(close[HEADER..HEADER + 4], crc32(b"abc").to_le_bytes());
    assert_eq!(
        status(&exchange(
            &mut session,
            &mut disk,
            &frame(READ, 6, GENERATION, &read)
        )),
        STALE_HANDLE
    );
}

#[test]
fn generation_sequence_and_partial_reset() {
    let (mut session, mut disk) = start();
    let reply = exchange(
        &mut session,
        &mut disk,
        &frame(STAT, 2, GENERATION - 1, b"/f"),
    );
    assert_eq!(status(&reply), STALE_SESSION);
    assert!(session.disconnected());
    let (mut session, mut disk) = start();
    let reply = exchange(&mut session, &mut disk, &frame(STAT, 3, GENERATION, b"/f"));
    assert_eq!(status(&reply), SEQUENCE);
    let (mut session, mut disk) = start();
    assert!(matches!(
        session.ingest(&golden("stat_request")[..12], &mut disk),
        Ingest::More
    ));
    session.end();
    session.start(GENERATION, 2);
    assert_eq!(
        exchange(&mut session, &mut disk, &golden("hello_request")),
        golden("hello_response")
    );
    assert_eq!(disk.calls, 0);
}

#[test]
fn path_rejection_and_vfs_failures() {
    let (mut session, mut disk) = start();
    for (index, path) in [
        b"/a/../b".as_slice(),
        b"/a//b",
        b"/b/.",
        b"a",
        b"/\xc0\xaf",
        b"/s:d",
        b"/a\\b",
    ]
    .iter()
    .enumerate()
    {
        let request = frame(STAT, 2 + index as u32, GENERATION, path);
        assert_eq!(
            status(&exchange(&mut session, &mut disk, &request)),
            INVALID
        );
    }
    assert_eq!(disk.calls, 0);
    disk.fail = true;
    assert_eq!(
        status(&exchange(
            &mut session,
            &mut disk,
            &frame(STAT, 9, GENERATION, b"/f")
        )),
        IO
    );
}

#[test]
fn cancel_closes_handle_and_disconnect_marks_session() {
    let (mut session, mut disk) = start();
    let opened = exchange(
        &mut session,
        &mut disk,
        &frame(OPEN_READ, 2, GENERATION, b"/f"),
    );
    let cancel = frame(CANCEL, 3, GENERATION, &[]);
    assert_eq!(status(&exchange(&mut session, &mut disk, &cancel)), 0);
    assert_eq!(
        status(&exchange(
            &mut session,
            &mut disk,
            &frame(CLOSE, 4, GENERATION, &opened[HEADER..HEADER + 8])
        )),
        STALE_HANDLE
    );
    assert_eq!(
        status(&exchange(
            &mut session,
            &mut disk,
            &frame(DISCONNECT, 5, GENERATION, &[])
        )),
        0
    );
    assert!(session.disconnected());
    assert_eq!(disk.calls, 3);
}
