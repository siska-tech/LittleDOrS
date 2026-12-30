#![cfg(feature = "vfs")]

use littledors_storage::{Vfs, WritableVolume};
use littledors_xlink::{
    Direction, REPLY_MAX,
    adapter::{Adapter, UartBridge},
    link::{Mode, Rx},
    v7,
    vfs::{Backend, Handles},
    wire::{self, Session, WireResponder},
};
use std::collections::VecDeque;

#[test]
fn read_only_vfs_projects_legacy_slots_and_preserves_wire_handles() {
    let mut volume = WritableVolume::format().unwrap();
    volume.create("/system.img", b"123456789").unwrap();
    volume.create("/system.nam", b"system").unwrap();
    volume.create("/slot1.nam", b"orphan").unwrap();
    volume.mkdir("/slots").unwrap();
    volume.create("/slots/1.img", b"shadowed").unwrap();
    let image = volume.finish().unwrap();

    let mut handles = Handles::new();
    let mut session = Session::new(0);
    let mut call = |operation: u8, sequence: u16, body: &[u8]| {
        // Core mounts the immutable XIP partition afresh for each wire command.
        let mut vfs = Vfs::new();
        vfs.mount_image(&image).unwrap();
        let mut input = vec![1, operation, u8::from(operation != 1), 0, 0, 0];
        input.extend(sequence.to_le_bytes());
        input.extend_from_slice(body);
        let mut reply = [0; REPLY_MAX];
        let length = session.handle(
            &input,
            &mut reply,
            &mut Backend {
                vfs: &mut vfs,
                handles: &mut handles,
            },
        );
        reply[8..length].to_vec()
    };

    assert_eq!(call(1, 1, &[])[..6], [0, 1, 0, 0, 0, 0]);
    assert_eq!(call(8, 1, b"\x06/slots"), [0, 0x81]);
    assert_eq!(call(9, 2, &[0x81]), b"\0\x01\x09\0\0\0\x050.img");
    assert_eq!(call(9, 3, &[0x81]), b"\0\x01\x06\0\0\0\x050.nam");
    assert_eq!(call(9, 4, &[0x81]), [0; 7]);
    assert_eq!(call(2, 5, b"\0\x0c/slots/0.img"), [0, 1]);
    assert_eq!(
        call(4, 6, &[1, 5, 0, 0, 0, 4]),
        [0, 4, b'6', b'7', b'8', b'9']
    );
    assert_eq!(
        call(0x11, 7, b"\x0c/slots/0.img"),
        [0, 9, 0, 0, 0, 0xb1, 0x29]
    );
    assert_eq!(call(3, 8, &[1]), [0]);
    assert_eq!(call(4, 9, &[1, 0, 0, 0, 0, 1]), [10]);
    assert_eq!(call(5, 10, &[]), [wire::READ_ONLY]);
    assert_eq!(call(7, 11, b"\x0c/slots/1.img"), [4]);
}

struct Media<'a> {
    vfs: Vfs<'a>,
    handles: Handles,
}

impl wire::Backend for Media<'_> {
    fn geometry(&mut self) -> Result<Option<wire::Geometry>, u8> {
        self.backend().geometry()
    }

    fn reset_handles(&mut self) {
        self.backend().reset_handles();
    }

    fn execute(
        &mut self,
        command: wire::Command<'_>,
        output: &mut [u8; wire::BODY_MAX],
    ) -> Result<usize, u8> {
        self.backend().execute(command, output)
    }
}

impl<'a> Media<'a> {
    fn backend(&mut self) -> Backend<'_, '_, 'a> {
        Backend {
            vfs: &mut self.vfs,
            handles: &mut self.handles,
        }
    }
}

impl wire::PlatformBackend for Media<'_> {
    fn boot_available(&self) -> bool {
        false
    }

    fn input_configuration(&mut self, _: Mode, _: u8, _: &[u8]) {}
}

#[derive(Default)]
struct VirtualUart {
    now: u64,
    input: VecDeque<Rx>,
    output: Vec<u8>,
}

impl UartBridge for VirtualUart {
    fn clock_us(&self) -> u64 {
        self.now
    }

    fn read_uart(&mut self) -> Rx {
        self.input.pop_front().unwrap_or(Rx::Empty)
    }

    fn try_uart_write(&mut self, byte: u8) -> bool {
        self.output.push(byte);
        true
    }
}

struct Peer<'a> {
    adapter: Adapter,
    uart: VirtualUart,
    responder: WireResponder<Media<'a>>,
}

impl Peer<'_> {
    fn tick(&mut self, us: u64) {
        self.uart.now += us;
        self.adapter.step(&mut self.uart, &mut self.responder);
    }

    fn send(&mut self, kind: u8, body: &[u8]) {
        let mut encoded = [0; v7::MAX_WIRE];
        let len = v7::encode(kind, body, &mut encoded).unwrap();
        self.tick(0);
        for &byte in &encoded[..len] {
            self.uart.input.push_back(Rx::Byte(byte));
            self.tick(87);
        }
    }

    fn receive(&mut self, kind: u8) -> Vec<u8> {
        for _ in 0..v7::MAX_WIRE {
            self.tick(250);
        }
        let mut parser = v7::Decoder::new(Direction::ToCpu);
        let bytes = std::mem::take(&mut self.uart.output);
        let (end, header) = bytes.split_last().unwrap();
        for &byte in header {
            assert!(parser.feed(byte).unwrap().is_none());
        }
        let record = parser.feed(*end).unwrap().unwrap();
        assert_eq!(record.kind, kind);
        record.payload().to_vec()
    }

    fn enter(&mut self) -> u32 {
        self.send(v7::ENTER, &[]);
        assert_eq!(self.receive(v7::ENTERED), [0; 180]);
        let info = self.request(1, 0, 1, &[]);
        assert_eq!(info[0], 0);
        u32::from_le_bytes(info[1..5].try_into().unwrap())
    }

    fn send_request(&mut self, op: u8, session: u32, seq: u16, body: &[u8]) {
        let mut request = vec![1, op];
        request.extend(session.to_le_bytes());
        request.extend(seq.to_le_bytes());
        request.extend(body);
        self.send(v7::REQUEST, &request);
    }

    fn request(&mut self, op: u8, session: u32, seq: u16, body: &[u8]) -> Vec<u8> {
        self.send_request(op, session, seq, body);
        let reply = self.receive(v7::REPLY);
        assert_eq!(reply[..2], [1, op]);
        assert_eq!(reply[2..6], session.to_le_bytes());
        assert_eq!(reply[6..8], seq.to_le_bytes());
        reply[8..].to_vec()
    }
}

#[test]
fn protected_read_suffix_is_cancelled_and_vfs_state_is_invalidated_on_cpu_reset() {
    let mut volume = WritableVolume::format().unwrap();
    let first = "a".repeat(31);
    let second = format!("/{first}/{}", "b".repeat(31));
    let path = format!("{second}/{}", "c".repeat(31));
    assert_eq!(path.len(), 96);
    let data: Vec<_> = (0..303).map(|byte| byte as u8).collect();
    volume.mkdir(&format!("/{first}")).unwrap();
    volume.mkdir(&second).unwrap();
    volume.create(&path, &data).unwrap();
    let image = volume.finish().unwrap();
    let mut open = vec![0, 96];
    open.extend(path.as_bytes());
    let mut max_open = vec![1, 2, 1, 0, 0x76, 0x98, 1, 0];
    max_open.extend(&open);
    assert_eq!(max_open.len(), 106);
    assert_eq!(
        v7::encode(v7::REQUEST, &max_open, &mut [0; v7::MAX_WIRE]),
        Ok(150)
    );

    // A maximum READ reply has 88 symbols. Exercise early, middle, and last
    // partial output, including the WP-42 cut after 12 received symbols.
    for cut in [1, 12, 44, 87] {
        for loss in [false, true] {
            let mut vfs = Vfs::new();
            vfs.mount_image(&image).unwrap();
            let mut peer = Peer {
                adapter: Adapter::new(true),
                uart: VirtualUart::default(),
                responder: WireResponder::new(
                    Media {
                        vfs,
                        handles: Handles::new(),
                    },
                    0x9876,
                ),
            };
            peer.adapter.start();
            let session = peer.enter();
            let opened = peer.request(2, session, 1, &open);
            assert_eq!(opened, [0, 1]);
            let read = [opened[1], 0, 0, 0, 0, 50];
            peer.send_request(4, session, 2, &read);
            for _ in 1..cut {
                peer.tick(250);
            }
            assert_eq!(peer.uart.output.len(), cut);
            let mut parser = v7::Decoder::new(Direction::ToCpu);
            for byte in peer.uart.output.drain(..) {
                assert!(parser.feed(byte).unwrap().is_none());
            }

            if loss {
                peer.uart.input.push_back(Rx::Loss);
            } else {
                peer.adapter.peer_reset(&mut peer.responder);
            }
            peer.uart.input.extend([0x7e, 0x82, 0, 0x9c].map(Rx::Byte));
            peer.tick(250);
            assert!(peer.uart.output.is_empty());
            peer.uart.input.extend([0x7e, 0x82, 0, 0x9c].map(Rx::Byte));
            for _ in 0..5 {
                peer.tick(250);
            }
            assert_eq!(
                std::mem::take(&mut peer.uart.output),
                [0x7e, 0xc2, 1, 0, 0x4e]
            );
            let fresh_session = peer.enter();
            assert_eq!((session, fresh_session), (0x98760001, 0x98760002));
            assert_eq!(peer.request(4, session, 2, &read), [wire::STALE]);
            assert_eq!(peer.request(4, fresh_session, 1, &read), [10]);
            let reopened = peer.request(2, fresh_session, 2, &open);
            assert_eq!(reopened, [0, 1]);
            let mut actual = Vec::new();
            for (index, offset) in (0..=350_u32).step_by(50).enumerate() {
                let mut body = vec![reopened[1]];
                let offset = offset.min(data.len() as u32);
                body.extend(offset.to_le_bytes());
                body.push(50);
                let reply = peer.request(4, fresh_session, 3 + index as u16, &body);
                assert_eq!(reply[0], 0);
                assert_eq!(usize::from(reply[1]), reply.len() - 2);
                assert_eq!(
                    usize::from(reply[1]),
                    (data.len() - offset as usize).min(50)
                );
                actual.extend_from_slice(&reply[2..]);
            }
            assert_eq!(actual, data);
        }
    }
}
