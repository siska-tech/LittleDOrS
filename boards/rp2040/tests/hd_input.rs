#[path = "../src/xlink_hd.rs"]
mod xlink_hd;

use littledors_usb::{
    hid::{Address, Host, Protocol},
    input::Queue,
};
use littledors_xlink::{
    Direction, hd,
    native::{self, Decoder},
};

#[test]
fn hid_reports_reach_virtual_hd_peer_and_disconnect_stops_repeat() {
    let address = Address {
        device: 1,
        interface: 0,
    };
    let mut host = Host::default();
    host.attach(address, Protocol::Keyboard).unwrap();
    let mut queue = Queue::default();
    let generation = queue.attach(Protocol::Keyboard).unwrap();
    let mut bridge = xlink_hd::Bridge::new();
    let mut peer = Decoder::new(Direction::ToCpu);
    let mut records = Vec::new();
    let mut hello = [0; hd::FRAME_BYTES];
    let hello_len = native::encode(Direction::ToXiao, hd::HELLO, b"KHD1", &mut hello).unwrap();
    let mut incoming = hello[..hello_len].iter();
    let mut tick = |now, queue: &mut Queue| {
        let mut write = |byte| {
            if let Some(record) = peer.feed(byte).unwrap() {
                records.push((record.kind, record.payload().to_vec()));
            }
            true
        };
        for _ in 0..5 {
            bridge.step(
                now,
                Some(queue),
                |byte| {
                    let Some(next) = incoming.next() else {
                        return 0;
                    };
                    *byte = *next;
                    1
                },
                &mut write,
            );
        }
    };

    tick(0, &mut queue);
    let shifted = host.report(address, &[2, 0, 4, 0, 0, 0, 0, 0]).unwrap();
    queue.report(generation, shifted);
    tick(10, &mut queue);
    tick(510, &mut queue);
    queue.report(generation, host.report(address, &[0; 8]).unwrap());
    tick(520, &mut queue);
    queue.report(generation, shifted);
    tick(530, &mut queue);
    queue.disconnect_all();
    tick(540, &mut queue);
    tick(1100, &mut queue);
    assert_eq!(
        records,
        [
            (0xc5, b"KHDK\x01\x01".to_vec()),
            (1, vec![4, 2, 5, b'A']),
            (1, vec![4, 2, 7, b'A']),
            (1, vec![4, 0, 0, b'a']),
            (1, vec![4, 2, 5, b'A']),
            (0xc5, b"KHDK\x01\x00".to_vec()),
        ]
    );
}

#[test]
fn virtual_uart_negotiates_and_ignores_stale_frames_after_fifo_reset() {
    use littledors_usb::{
        hid::{Event as HidEvent, Keyboard, Protocol},
        input::Queue,
    };
    use littledors_xlink::{
        Direction,
        hd_session::{FRAME_BYTES, Input, Receiver},
        native,
    };
    use std::collections::VecDeque;

    let mut receiver = Receiver::new();
    let mut bridge = xlink_hd::Bridge::new();
    let mut queue = Queue::default();
    let mut generation = queue.attach(Protocol::Keyboard).unwrap();
    let mut buffer = [0; FRAME_BYTES];
    let start = receiver.begin(1, [9; 16], &mut buffer).unwrap();
    let mut to_bridge = VecDeque::from(buffer[..start.tx].to_vec());
    let mut observed = Vec::new();
    let mut to_host = VecDeque::new();
    for now in 1..130 {
        if now == 35 {
            queue.report(
                generation,
                HidEvent::Keyboard(Keyboard {
                    modifiers: 0,
                    keys: [4, 0, 0, 0, 0, 0],
                }),
            );
        }
        if now == 48 {
            queue.report(generation, HidEvent::Keyboard(Keyboard::default()));
        }
        if now == 52 {
            queue.report(
                generation,
                HidEvent::Keyboard(Keyboard {
                    modifiers: 0,
                    keys: [5, 0, 0, 0, 0, 0],
                }),
            );
        }
        if now == 54 {
            queue.disconnect_all();
            generation = queue.attach(Protocol::Keyboard).unwrap();
            queue.report(
                generation,
                HidEvent::Keyboard(Keyboard {
                    modifiers: 2,
                    keys: [5, 0, 0, 0, 0, 0],
                }),
            );
        }
        if now == 90 {
            for usage in 6..32 {
                queue.report(
                    generation,
                    HidEvent::Keyboard(Keyboard {
                        modifiers: 2,
                        keys: [usage, 0, 0, 0, 0, 0],
                    }),
                );
            }
        }
        bridge.step_with_nonce(
            now,
            Some(&mut queue),
            |byte| {
                let Some(value) = to_bridge.pop_front() else {
                    return 0;
                };
                *byte = value;
                1
            },
            |byte| {
                // Inject bounded TX backpressure on every iteration.
                if to_host.len() == 7 {
                    return false;
                }
                to_host.push_back(byte);
                true
            },
            || Some([10; 16]),
        );
        while let Some(byte) = to_host.pop_front() {
            let result = receiver.byte(now, byte, &mut buffer).unwrap();
            if result.input != Input::Ignored {
                observed.push(result.input);
            }
            to_bridge.extend(&buffer[..result.tx]);
        }
    }
    assert!(
        observed
            .iter()
            .any(|input| matches!(input, Input::State(state) if state.connected))
    );
    assert!(observed.contains(&Input::Key([4, 0, 1, b'a'])));
    assert!(observed.contains(&Input::Key([4, 0, 0, b'a'])));
    assert!(
        !observed
            .iter()
            .any(|input| matches!(input, Input::Key([5, ..])))
    );
    assert!(observed.contains(&Input::State(littledors_xlink::hd_session::Snapshot::EMPTY)));
    let states: Vec<_> = observed
        .iter()
        .filter_map(|input| match input {
            Input::State(state) if state.connected => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(states.last().unwrap().modifiers, 2);
    assert_ne!(states.last().unwrap().keys[3] & 0x80, 0);
    assert_eq!(receiver.transport_error(), Input::Clear);

    let mut stale = [0; 24];
    stale[..16].fill(9);
    stale[16..20].copy_from_slice(&40u32.to_le_bytes());
    stale[20..].copy_from_slice(&[4, 0, 1, b'a']);
    let mut wire = [0; FRAME_BYTES];
    let size = native::encode(
        Direction::ToCpu,
        littledors_xlink::hd_session::EVENT,
        &stale,
        &mut wire,
    )
    .unwrap();
    receiver.begin(137, [11; 16], &mut buffer).unwrap();
    for &byte in &wire[..size] {
        assert_eq!(
            receiver.byte(138, byte, &mut buffer).unwrap().input,
            Input::Ignored
        );
    }
    assert_eq!(receiver.tick(3_000), Input::Clear);
    assert_eq!(receiver.allow_legacy(3_001), Input::Clear);
    let length = littledors_xlink::hd::status(true, (&mut wire[..10]).try_into().unwrap());
    for &byte in &wire[..length] {
        assert_eq!(
            receiver.byte(3_002, byte, &mut buffer).unwrap().input,
            Input::Ignored
        );
    }
}

#[test]
fn boot_keyboard_report_replays_through_both_sdk_layouts() {
    use littledors_sdk::input as wire;
    use littledors_usb::input::Event;

    let address = Address {
        device: 1,
        interface: 0,
    };
    let mut host = Host::default();
    host.attach(address, Protocol::Keyboard).unwrap();
    for (layout, expected) in [(wire::Layout::Us, '@'), (wire::Layout::Jis, '"')] {
        let mut queue = Queue::default();
        let generation = queue.attach(Protocol::Keyboard).unwrap();
        for bytes in [[2, 0, 0x1f, 0, 0, 0, 0, 0], [0; 8]] {
            queue.report(generation, host.report(address, &bytes).unwrap());
        }
        let mut map = wire::Keymap::new(layout, 1);
        let mut mods = 0;
        let actions = std::iter::from_fn(|| queue.pop())
            .filter_map(|event| {
                let (kind, code, flags) = match event {
                    Event::Connected { .. } => (wire::CONNECT, 0, 0),
                    Event::Modifiers { state, .. } => {
                        mods = state;
                        (wire::MODIFIERS, 0, 0)
                    }
                    Event::Key { usage, down, .. } => {
                        (wire::KEY, u16::from(usage), wire::USAGE | u8::from(down))
                    }
                    _ => unreachable!(),
                };
                map.event(
                    wire::Event {
                        kind,
                        source: wire::USB,
                        source_generation: generation,
                        focus_generation: 1,
                        code,
                        modifiers: mods,
                        flags,
                    },
                    0,
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(actions, [wire::Action::Character(expected)]);
        assert_eq!(map.tick(500), None);
    }
}
