use littledors_xlink::{Direction, Error, REPLY_MAX, Record, link::*, native, v7};
use std::collections::VecDeque;

const ENTER: &[u8] = &[0xfc, 0xd7, 0xd0, 0xd0, 0xd0, 0xe1, 0xe5, 0xe5, 0xe6, 0xfd];
const INFO: &[u8] = &[
    0xfa, 0xd0, 0xd8, 0x80, 0x90, 0x84, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x90, 0x80, 0xe4, 0xed,
    0xee, 0xea, 0xfd,
];
const READ: &[u8] = &[
    0xfb, 0xd0, 0xdc, 0x80, 0x90, 0x90, 0x87, 0x80, 0x83, 0xb2, 0x8a, 0x80, 0xb0, 0x80, 0x80, 0x80,
    0xa7, 0xb9, 0xbd, 0xee, 0xe5, 0xe9, 0xec, 0xfd,
];
const BOOT_QUERY: &[u8] = &[0x7e, 0x82, 0x00, 0x9c];

fn check(direction: Direction, kind: u8, payload: &[u8], expected: &[u8]) {
    let mut output = [0; v7::MAX_WIRE];
    let size = v7::encode(kind, payload, &mut output).unwrap();
    assert_eq!(&output[..size], expected);
    let mut parser = v7::Decoder::new(direction);
    for byte in &expected[..size - 1] {
        assert!(parser.feed(*byte).unwrap().is_none());
    }
    let record = parser.feed(expected[size - 1]).unwrap().unwrap();
    assert_eq!(record.kind, kind);
    assert_eq!(record.payload(), payload);
}

#[test]
fn wp13_wire_vectors_and_max_payload() {
    use Direction::{ToCpu, ToXiao};
    check(ToXiao, v7::ENTER, &[], ENTER);
    check(ToXiao, v7::REQUEST, &[1, 1, 0, 0, 0, 0, 1, 0], INFO);
    check(
        ToCpu,
        v7::REPLY,
        &[1, 4, 7, 0, 0x3c, 0x8a, 3, 0, 0, 2, 0x7e, 0x7d],
        READ,
    );
    let mut entered = vec![0xfc, 0xd7, 0xd1, 0xdb, 0xd4];
    entered.extend([0x20; 240]);
    entered.extend([0xe3, 0xe2, 0xe9, 0xee, 0xfd]);
    check(ToCpu, v7::ENTERED, &[0; 180], &entered);

    for length in 0..=240 {
        let payload: Vec<_> = (0..length).map(|index| (index * 227) as u8).collect();
        let mut output = [0; v7::MAX_WIRE];
        let size = v7::encode(v7::REQUEST, &payload, &mut output).unwrap();
        assert_eq!(size, 8 + (length as usize * 8).div_ceil(6));
        check(ToXiao, v7::REQUEST, &payload, &output[..size]);
    }
    let mut output = [0xfd; 64];
    assert_eq!(
        v7::encode(v7::REPLY, &[0; 61], &mut output),
        Err(Error::Length)
    );
    assert_eq!(output, [0xfd; 64]);
    assert_eq!(native::encode(ToCpu, 1, &[0; 60], &mut output), Ok(64));
    assert_eq!(
        native::encode(ToCpu, 1, &[0; 61], &mut output),
        Err(Error::Length)
    );
}

#[test]
fn false_frames_are_not_published_and_valid_starts_resynchronize() {
    for cut in 0..INFO.len() {
        let mut decoder = v7::Decoder::new(Direction::ToXiao);
        for &byte in &INFO[..cut] {
            assert!(decoder.feed(byte).unwrap().is_none());
        }
        for &byte in &ENTER[..ENTER.len() - 1] {
            assert!(decoder.feed(byte).unwrap().is_none());
        }
        assert_eq!(decoder.feed(0xfd).unwrap().unwrap().kind, v7::ENTER);
    }

    for index in 0..INFO.len() {
        for mask in 0..8 {
            let mut decoder = v7::Decoder::new(Direction::ToXiao);
            for (i, &byte) in INFO.iter().enumerate() {
                let mutated = if i == index { byte ^ (1 << mask) } else { byte };
                assert!(decoder.feed(mutated).ok().flatten().is_none());
            }
        }
    }
    let mut decoder = native::Decoder::new(Direction::ToXiao);
    for &byte in &BOOT_QUERY[..3] {
        assert!(decoder.feed(byte).unwrap().is_none());
    }
    assert!(matches!(
        decoder.feed(BOOT_QUERY[3] ^ 1),
        Err(Error::Checksum)
    ));
    for &byte in &BOOT_QUERY[..3] {
        assert!(decoder.feed(byte).unwrap().is_none());
    }
    assert_eq!(decoder.feed(BOOT_QUERY[3]).unwrap().unwrap().kind, 0x82);
}

#[derive(Default)]
struct Uart {
    time: u64,
    rx: VecDeque<u8>,
    sent: Vec<(u64, u8)>,
    full: bool,
    loss: bool,
}

impl Uart {
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.rx.len() == XIAO_FIFO {
                self.loss = true;
            } else {
                self.rx.push_back(byte);
            }
        }
    }
}

impl Transport for Uart {
    fn now_us(&self) -> u64 {
        self.time
    }

    fn receive(&mut self) -> Rx {
        if std::mem::take(&mut self.loss) {
            return Rx::Loss;
        }
        self.rx.pop_front().map(Rx::Byte).unwrap_or(Rx::Empty)
    }

    fn try_send(&mut self, byte: u8) -> bool {
        if self.full {
            return false;
        }
        self.sent.push((self.time, byte));
        true
    }
}

#[derive(Default)]
struct Backend(usize, usize);
impl Responder for Backend {
    fn boot_available(&self) -> bool {
        false
    }

    fn invalidate_session(&mut self) {
        self.1 += 1;
    }

    fn command(&mut self, _: Mode, request: &Record, output: &mut [u8; REPLY_MAX]) -> usize {
        self.0 += 1;
        output[..8].copy_from_slice(&request.payload()[..8]);
        output[8] = 0;
        9
    }
}

#[test]
fn virtual_uart_pacing_priority_and_cancel() {
    let mut uart = Uart::default();
    let mut backend = Backend::default();
    let mut link = Link::new(true);
    link.poll(&mut uart, &mut backend);
    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Protected);
    for delta in [239, 1, 300] {
        uart.time += delta;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(
        uart.sent.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
        [0, 240, 540]
    );
    for _ in 0..66 {
        uart.time += 240;
        link.poll(&mut uart, &mut backend);
    }
    let cut = uart.sent.len();
    assert_eq!(cut, 69);
    uart.push(BOOT_QUERY);
    for _ in 0..6 {
        uart.time += 87;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(link.mode(), Mode::Legacy);
    assert!(!uart.sent[..cut].iter().any(|&(_, byte)| byte == 0xfd));
    let mut frame = [0; 5];
    native::encode(Direction::ToCpu, 0xc2, &[0], &mut frame).unwrap();
    assert_eq!(
        uart.sent[cut..].iter().map(|&(_, b)| b).collect::<Vec<_>>(),
        frame
    );
    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    let sent = uart.sent.len();
    uart.time += 301;
    link.poll(&mut uart, &mut backend);
    assert_eq!(uart.sent.len(), sent);
}

#[test]
fn valid_native_hello_and_configuration_revoke_protected_mode_before_handling() {
    #[derive(Default)]
    struct NativeResponder(Vec<&'static str>);

    impl Responder for NativeResponder {
        fn boot_available(&self) -> bool {
            false
        }

        fn invalidate_session(&mut self) {
            self.0.push("invalidate");
        }

        fn command(&mut self, mode: Mode, packet: &Record, _: &mut [u8; REPLY_MAX]) -> usize {
            assert_eq!(mode, Mode::Legacy);
            assert_eq!((packet.kind, packet.payload()), (0x84, &[1][..]));
            self.0.push("configure");
            0
        }
    }

    for (kind, payload) in [(0x81, &b"K65\x02\0"[..]), (0x84, &[1][..])] {
        let mut uart = Uart::default();
        let mut backend = NativeResponder::default();
        let mut link = Link::new(true);
        link.poll(&mut uart, &mut backend);
        uart.push(ENTER);
        link.poll(&mut uart, &mut backend);
        assert_eq!(link.mode(), Mode::Protected);
        assert_eq!(uart.sent.len(), 1);
        backend.0.clear();

        let mut frame = [0; 9];
        let len = native::encode(Direction::ToXiao, kind, payload, &mut frame).unwrap();
        uart.push(&frame[..len]);
        uart.time += SEND_MIN_US;
        link.poll(&mut uart, &mut backend);
        assert_eq!(link.mode(), Mode::Legacy);
        assert_eq!(uart.sent.len(), 1);
        if kind == 0x84 {
            assert_eq!(backend.0, ["invalidate", "configure"]);
        } else {
            assert_eq!(backend.0, ["invalidate"]);
        }
    }
}

#[test]
fn stale_input_timeout_overrun_and_cpu_reset_recovery() {
    let mut uart = Uart::default();
    let mut backend = Backend::default();
    let mut link = Link::new(true);
    link.poll(&mut uart, &mut backend);
    uart.push(ENTER);
    uart.time = FRESH_US;
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Legacy);
    assert!(uart.sent.is_empty());

    uart.push(&ENTER[..5]);
    link.poll(&mut uart, &mut backend);
    uart.time += PARTIAL_US + 1;
    uart.push(&ENTER[5..]);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Legacy);

    uart.push(ENTER);
    uart.push(&[0; 64]);
    link.poll(&mut uart, &mut backend);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Legacy);
    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Protected);
    link.reset();
    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Legacy);
    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    assert_eq!(link.mode(), Mode::Protected);
}

#[test]
fn tx_idle_own_and_legacy_retry() {
    assert_eq!(owner_decision(23999, false), Ack::Waiting);
    assert_eq!(owner_decision(23999, true), Ack::Advance);
    assert_eq!(owner_decision(24000, false), Ack::Abort);
    let mut ack = StopAndWait::new(1);
    ack.sent(1);
    assert_eq!(ack.poll(123, Some(native::NAK)), Ack::Retransmit);
    ack.sent(124);
    assert_eq!(ack.poll(125, Some(native::NAK)), Ack::Abort);
    ack.sent(126);
    assert_eq!(ack.poll(127, Some(native::ACK)), Ack::Advance);
    ack.sent(128);
    assert_eq!(
        ack.poll(128 + LEGACY_ACK_TIMEOUT_US, Some(native::ACK)),
        Ack::Abort
    );
}

#[test]
fn boot_query_reserves_a_reply_without_truncating_an_in_progress_native_frame() {
    let mut uart = Uart::default();
    let mut backend = Backend::default();
    let mut link = Link::new(true);
    link.poll(&mut uart, &mut backend);
    uart.push(BOOT_QUERY);
    link.poll(&mut uart, &mut backend);
    assert_eq!(uart.sent.len(), 1);
    uart.push(BOOT_QUERY);
    uart.push(ENTER);
    for _ in 1..10 {
        uart.time += 87;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(link.mode(), Mode::Legacy);
    assert_eq!(backend.1, 2);
    assert_eq!(
        uart.sent.iter().map(|&(_, byte)| byte).collect::<Vec<_>>(),
        [0x7e, 0xc2, 1, 0, 0x4e, 0x7e, 0xc2, 1, 0, 0x4e]
    );
}

#[test]
fn maximum_open_boundaries_and_loss_require_a_fresh_empty_fifo() {
    let mut uart = Uart::default();
    let mut backend = Backend::default();
    let mut link = Link::new(true);
    link.poll(&mut uart, &mut backend);

    uart.push(ENTER);
    link.poll(&mut uart, &mut backend);
    for _ in 1..250 {
        uart.time += SEND_MIN_US;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(uart.sent.len(), 250);

    // WP-42's maximum-path workload: 96 path bytes and a 106-byte payload.
    let mut request = [0; 106];
    request[..10].copy_from_slice(&[1, 2, 1, 0, 0, 0, 1, 0, 0, 96]);
    for component in request[10..].as_chunks_mut::<32>().0 {
        component.fill(b'A');
        component[0] = b'/';
    }
    let mut encoded = [0; v7::MAX_WIRE];
    let length = v7::encode(v7::REQUEST, &request, &mut encoded).unwrap();
    assert_eq!(length, 150);
    for &byte in &encoded[..length] {
        uart.push(&[byte]);
        uart.time += 87;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(backend.0, 1);
    assert_eq!(backend.1, 1);
    assert_eq!(uart.sent.len(), 251);

    // A sticky loss precedes a full FIFO. Byte number 33 is part of the same
    // uninterrupted stream and can never serve as a re-admission witness.
    struct Stream {
        bytes: std::vec::IntoIter<u8>,
        loss: bool,
    }
    impl Transport for Stream {
        fn now_us(&self) -> u64 {
            100_000
        }

        fn receive(&mut self) -> Rx {
            if std::mem::take(&mut self.loss) {
                return Rx::Loss;
            }
            self.bytes.next().map(Rx::Byte).unwrap_or(Rx::Empty)
        }

        fn try_send(&mut self, _: u8) -> bool {
            panic!("loss emitted a stale response");
        }
    }
    let mut stream = Stream {
        bytes: [vec![0; XIAO_FIFO], BOOT_QUERY.to_vec()]
            .concat()
            .into_iter(),
        loss: true,
    };
    link.poll(&mut stream, &mut backend);
    link.poll(&mut stream, &mut backend);
    assert_eq!(link.mode(), Mode::Legacy);
    assert_eq!(backend.1, 2);

    uart.push(BOOT_QUERY);
    link.poll(&mut uart, &mut backend);
    for _ in 1..5 {
        uart.time += 87;
        link.poll(&mut uart, &mut backend);
    }
    assert_eq!(backend.1, 3);
    assert_eq!(
        uart.sent[251..]
            .iter()
            .map(|&(_, byte)| byte)
            .collect::<Vec<_>>(),
        [0x7e, 0xc2, 1, 0, 0x4e]
    );
}

#[test]
fn dos_header_rules_info_replay_and_version_precedence() {
    use littledors_xlink::wire::{self, Command, Geometry, Session};

    #[derive(Default)]
    struct Store {
        calls: u8,
        fail: bool,
        resets: u8,
    }

    impl wire::Backend for Store {
        fn geometry(&mut self) -> Result<Option<Geometry>, u8> {
            if self.fail {
                return Err(wire::IO);
            }
            Ok(Some(Geometry {
                block_size: 4096,
                total: 448,
                used: 2,
            }))
        }

        fn reset_handles(&mut self) {
            self.resets += 1;
        }

        fn execute(
            &mut self,
            command: Command<'_>,
            output: &mut [u8; wire::BODY_MAX],
        ) -> Result<usize, u8> {
            assert_eq!(
                command,
                Command::Read {
                    handle: 7,
                    offset: 0x3c,
                    count: 2
                }
            );
            self.calls += 1;
            output[..3].copy_from_slice(&[2, 0x7e, 0x7d]);
            Ok(3)
        }
    }

    let mut session = Session::new(0x8a3c);
    let mut store = Store::default();
    let mut response = [0; REPLY_MAX];
    let info = [1, 1, 0, 0, 0, 0, 1, 0];
    assert_eq!(session.handle(&info, &mut response, &mut store), 26);
    assert_eq!(
        &response[8..26],
        &[
            0, 1, 0, 0x3c, 0x8a, 0, 7, 0, 0, 0, 128, 60, 0, 16, 192, 1, 2, 0
        ]
    );
    let mut read = [1, 4, 1, 0, 0x3c, 0x8a, 1, 0, 7, 0x3c, 0, 0, 0, 2];
    assert_eq!(session.handle(&read, &mut response, &mut store), 12);
    assert_eq!(&response[8..12], &[0, 2, 0x7e, 0x7d]);
    store.fail = true;
    assert_eq!(session.handle(&info, &mut response, &mut store), 9);
    assert_eq!(response[8], wire::IO);
    assert_eq!(session.handle(&read, &mut response, &mut store), 12);
    assert_eq!((store.calls, store.resets), (1, 1));
    read[13] = 3;
    assert_eq!(session.handle(&read, &mut response, &mut store), 9);
    assert_eq!(response[8], wire::INVALID);
    assert_eq!(session.handle(&[0; 240], &mut response, &mut store), 9);
    assert_eq!(response[8], wire::INVALID);
    assert_eq!(session.handle(&[0; 8], &mut response, &mut store), 9);
    assert_eq!(response[8], wire::VERSION);
    session.invalidate(&mut store);
    assert_eq!(session.handle(&read, &mut response, &mut store), 9);
    assert_eq!(response[8], wire::STALE);
    store.fail = false;
    assert_eq!(session.handle(&info, &mut response, &mut store), 26);
    assert_eq!(&response[9..13], &[2, 0, 0x3c, 0x8a]);
    assert_eq!(session.handle(&read, &mut response, &mut store), 9);
    assert_eq!(response[8], wire::STALE);
}

#[test]
fn status_window_releases_virtual_resb_and_cpu_reset_retires_xlink_owner() {
    use littledors_xlink::s1::StatusWindow;

    struct Peer {
        uart: Uart,
        status: StatusWindow,
        consecutive_ready: usize,
        resb_asserted: bool,
        high_z: bool,
    }

    impl Transport for Peer {
        fn now_us(&self) -> u64 {
            self.uart.time
        }

        fn receive(&mut self) -> Rx {
            let next = self.uart.receive();
            if let Rx::Byte(byte) = next
                && let Some(status) = self.status.feed(byte)
                && self.resb_asserted
            {
                self.consecutive_ready = if status & 2 == 0 {
                    0
                } else {
                    self.consecutive_ready + 1
                };
                // The virtual keyboard has already settled. Physical RESB is
                // absent from this fixture and from the current firmware wiring.
                if self.consecutive_ready == 2 {
                    self.resb_asserted = false;
                    self.high_z = false;
                }
            }
            next
        }

        fn try_send(&mut self, byte: u8) -> bool {
            !self.high_z && self.uart.try_send(byte)
        }
    }

    let status_line = |state| {
        let mut bytes = [b' '; 58];
        bytes[..4].copy_from_slice(b"K65 ");
        bytes[6..8].copy_from_slice(state);
        let sum = bytes[..53]
            .iter()
            .fold(0u8, |sum, &value| sum.wrapping_add(value));
        bytes[53..56].copy_from_slice(format!("*{sum:02x}").as_bytes());
        bytes[56..].copy_from_slice(b"\r\n");
        bytes
    };
    let mut peer = Peer {
        uart: Uart::default(),
        status: StatusWindow::new(),
        consecutive_ready: 0,
        resb_asserted: true,
        high_z: true,
    };
    let mut link = Link::new(false);
    let mut backend = Backend::default();
    let ready = status_line(b"02");
    let not_ready = status_line(b"00");
    let mut bad = ready;
    bad[54] = b'Z';
    // Simulated incomplete XLINK prefix. The S1 detector sees status frames
    // even if the protocol decoder still treats bytes as a partial frame.
    for bytes in [&[0x7e, 0xa1, 200][..], &ready, &bad, &not_ready, &ready] {
        for chunk in bytes.chunks(16) {
            peer.uart.push(chunk);
            link.poll(&mut peer, &mut backend);
        }
    }
    assert!(peer.resb_asserted && peer.high_z);
    assert!(peer.uart.sent.is_empty());
    for chunk in ready.chunks(16) {
        peer.uart.push(chunk);
        link.poll(&mut peer, &mut backend);
    }
    assert!(!peer.resb_asserted && !peer.high_z);
    assert_eq!(owner_decision(23_999, false), Ack::Waiting);
    assert_eq!(owner_decision(24_000, false), Ack::Abort);

    peer.high_z = true;
    link.peer_reset(&mut backend);
    // The old CPU-to-XIAO FIFO bytes are discarded until empty.
    peer.uart.push(BOOT_QUERY);
    link.poll(&mut peer, &mut backend);
    assert!(peer.uart.sent.is_empty());
    peer.high_z = false;
    peer.uart.push(BOOT_QUERY);
    for _ in 0..8 {
        link.poll(&mut peer, &mut backend);
        peer.uart.time += 250;
    }
    assert_eq!(
        peer.uart
            .sent
            .iter()
            .map(|&(_, byte)| byte)
            .collect::<Vec<_>>(),
        [0x7e, 0xc2, 1, 0, 0x4e]
    );
}
