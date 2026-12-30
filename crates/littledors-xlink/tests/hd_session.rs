use littledors_xlink::{
    Direction, Error, hd,
    hd_session::{self as session, FRAME_BYTES, Host, Input, Peer, Snapshot},
    native,
};

fn decode(direction: Direction, frame: &[u8]) -> (u8, Vec<u8>) {
    let mut decoder = native::Decoder::new(direction);
    for &byte in frame {
        if let Some(record) = decoder.feed(byte).unwrap() {
            return (record.kind, record.payload().to_vec());
        }
    }
    panic!("incomplete native frame");
}

fn negotiate(host: &mut Host, peer: &mut Peer, host_nonce: u8, peer_nonce: u8) -> Vec<u8> {
    let mut frame = [0; FRAME_BYTES];
    let size = host.begin([host_nonce; 16], &mut frame).unwrap();
    let (kind, probe) = decode(Direction::ToXiao, &frame[..size]);
    assert_eq!(kind, session::PROBE);
    let offer = peer.probe(&probe, || Some([peer_nonce; 16])).unwrap();
    assert_eq!(
        peer.probe(&probe, || panic!("retry rotated nonce")),
        Some(offer)
    );
    let size = offer.encode(session::OFFER, &mut frame).unwrap();
    let (_, payload) = decode(Direction::ToCpu, &frame[..size]);
    let size = host.offer(&payload, &mut frame).unwrap().unwrap();
    let (_, commit) = decode(Direction::ToXiao, &frame[..size]);
    assert_eq!(peer.commit(&commit), Some((offer, true)));
    assert_eq!(peer.commit(&commit), Some((offer, false)));
    let size = offer.encode(session::READY, &mut frame).unwrap();
    let (_, ready) = decode(Direction::ToCpu, &frame[..size]);
    assert!(host.ready(&ready));
    assert!(!host.ready(&ready));
    ready
}

#[test]
fn accepts_authoritative_state_and_rejects_stale_fifo_after_reboot() {
    let mut host = Host::new();
    let mut peer = Peer::new();
    let old_ready = negotiate(&mut host, &mut peer, 1, 2);
    let mut frame = [0; FRAME_BYTES];
    let mut state = Snapshot {
        connected: true,
        ..Snapshot::EMPTY
    };
    state.keys[0] = 0x10;
    assert_eq!(peer.key([4, 0, 1, b'a'], &mut frame), Err(Error::Frame));
    let state_n = peer.state(state, &mut frame).unwrap();
    assert_eq!(state_n, FRAME_BYTES);
    let (kind, payload) = decode(Direction::ToCpu, &frame[..state_n]);
    assert_eq!(host.input(kind, &payload), Input::State(state));
    assert_eq!(host.input(kind, &payload), Input::Ignored);
    for key in [[4, 2, 5, b'A'], [4, 2, 7, b'A'], [4, 0, 0, b'a']] {
        let size = peer.key(key, &mut frame).unwrap();
        let (kind, payload) = decode(Direction::ToCpu, &frame[..size]);
        assert_eq!(host.input(kind, &payload), Input::Key(key));
    }
    let size = peer.key([5, 0, 1, b'b'], &mut frame).unwrap();
    let (old_kind, old_payload) = decode(Direction::ToCpu, &frame[..size]);

    peer = Peer::new();
    negotiate(&mut host, &mut peer, 3, 4);
    assert!(!host.ready(&old_ready));
    assert_eq!(host.input(old_kind, &old_payload), Input::Ignored);
    let size = peer.state(Snapshot::EMPTY, &mut frame).unwrap();
    let (kind, payload) = decode(Direction::ToCpu, &frame[..size]);
    assert_eq!(host.input(kind, &payload), Input::State(Snapshot::EMPTY));
}

#[test]
fn loss_requires_new_state_and_sequence_does_not_wrap() {
    let mut host = Host::new();
    let mut peer = Peer::new();
    negotiate(&mut host, &mut peer, 1, 2);
    let mut frame = [0; FRAME_BYTES];
    let state = Snapshot {
        connected: true,
        ..Snapshot::EMPTY
    };
    let size = peer.state(state, &mut frame).unwrap();
    let (kind, payload) = decode(Direction::ToCpu, &frame[..size]);
    assert_eq!(host.input(kind, &payload), Input::State(state));
    peer.key([4, 0, 1, b'a'], &mut frame).unwrap(); // dropped by transport
    let size = peer.key([4, 0, 0, b'a'], &mut frame).unwrap();
    let (kind, mut payload) = decode(Direction::ToCpu, &frame[..size]);
    assert_eq!(host.input(kind, &payload), Input::Clear);
    let size = host.resync(&mut frame).unwrap();
    let (_, request) = decode(Direction::ToXiao, &frame[..size]);
    assert!(peer.accepts_resync(&request));
    let size = peer.state(state, &mut frame).unwrap();
    let (kind, state_payload) = decode(Direction::ToCpu, &frame[..size]);
    assert_eq!(host.input(kind, &state_payload), Input::State(state));
    payload[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(host.input(session::EVENT, &payload), Input::Clear);
    assert_eq!(host.input(session::STATE, &state_payload), Input::Ignored);
}

#[test]
fn controls_are_distinct_from_legacy_input_and_bad_crc_cannot_negotiate() {
    let mut host = Host::new();
    let mut peer = Peer::new();
    let mut frame = [0; FRAME_BYTES];
    assert_eq!(host.begin([0; 16], &mut frame), Err(Error::Frame));
    let size = host.begin([7; 16], &mut frame).unwrap();
    let (kind, probe) = decode(Direction::ToXiao, &frame[..size]);
    assert_ne!(kind, hd::HELLO);
    assert_ne!(kind, hd::CONFIG);
    assert!(hd::config(&probe).is_none());
    assert!(peer.probe(&probe, || None).is_none());
    let mut extended = probe.clone();
    extended[5] |= 0x80;
    assert!(peer.probe(&extended, || Some([8; 16])).is_some());
    extended[5] = 0x80;
    assert!(peer.probe(&extended, || Some([8; 16])).is_none());
    let result = peer.probe(&probe, || Some([8; 16])).unwrap();
    let size = result.encode(session::OFFER, &mut frame).unwrap();
    assert_ne!(frame[1], 1);
    assert_ne!(frame[1], 0xc5);
    frame[size - 1] ^= 1;
    let mut decoder = native::Decoder::new(Direction::ToCpu);
    for &byte in &frame[..size - 1] {
        assert!(decoder.feed(byte).unwrap().is_none());
    }
    assert!(matches!(
        decoder.feed(frame[size - 1]),
        Err(Error::Checksum)
    ));
    let mut legacy = [0; hd::FRAME_BYTES];
    let size = hd::key(4, 0, true, false, false, &mut legacy);
    let (kind, payload) = decode(Direction::ToCpu, &legacy[..size]);
    assert_eq!(host.input(kind, &payload), Input::Ignored);
}
