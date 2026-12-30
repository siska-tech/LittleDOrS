use littledors_runtime::display::Display;
use littledors_runtime::lifecycle::State;
use littledors_runtime::resources::{Capability, Id, Leases};
use littledors_runtime::terminal::{Direction, Router};
use littledors_sdk::display::{self as wire, Fence, Format, Handle, Outcome, Rect};
use littledors_sdk::{BUSY, INVALID, IO, NOT_FOUND, UNSUPPORTED, resource, terminal};
use littledors_sim::display::{Terminal, Virtual};

const OWNER: u32 = 42;
const DISPLAY: u32 = 1;
const LEASE_OWNER: u32 = 99;
const PIN: Id = Id(resource::GPIO, 4);
const CATALOG: [Capability; 1] = [Capability {
    id: PIN,
    modes: resource::EXCLUSIVE,
    owners: &[],
}];

const fn rect(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn open(format: Format, width: u16, height: u16, delay: u8) -> (Virtual, Handle) {
    let mut device = Virtual::new(DISPLAY, format, width, height, delay).unwrap();
    let handle = device.supervisor().acquire(OWNER).unwrap();
    (device, handle)
}

fn complete(device: &mut Virtual, fence: Fence, ticks: usize) {
    for _ in 1..ticks {
        device.tick();
        assert_eq!(device.supervisor().poll(OWNER, fence), Ok(None));
    }
    device.tick();
    assert_eq!(
        device.supervisor().poll(OWNER, fence),
        Ok(Some(Outcome::Complete))
    );
    assert_eq!(device.supervisor().poll(OWNER, fence), Err(NOT_FOUND));
}

#[test]
fn packed_edge_tiles_and_rgb565_match_full_images() {
    let cases: &[(Format, u16, &[u8], &[u8])] = &[
        (Format::Mono1, 5, &[0xff, 0x00], &[0x38, 0x00]),
        (Format::Gray2, 5, &[0x6f, 0x93], &[0x06, 0xc0, 0x09, 0x00]),
        (
            Format::Gray4,
            5,
            &[0x1a, 0x7f, 0x93, 0x2f],
            &[0, 0x1a, 0x70, 0, 0x93, 0x20],
        ),
        (
            Format::Rgb565,
            3,
            &[0x00, 0xf8, 0xe0, 0x07, 0x1f, 0, 0xff, 0xff],
            &[0, 0, 0, 0xf8, 0xe0, 7, 0, 0, 0x1f, 0, 0xff, 0xff],
        ),
    ];
    for &(format, width, input, expected) in cases {
        let (mut device, handle) = open(format, width, 2, 0);
        let patch = if format == Format::Rgb565 {
            rect(1, 0, 2, 2)
        } else {
            rect(2, 0, 3, 2)
        };
        let mut source = input.to_vec();
        let f = device
            .supervisor()
            .transfer(handle, format, patch, (input.len() / 2) as u32, &source, 0)
            .unwrap();
        source.fill(0x55);
        assert_eq!(device.supervisor().present(handle, patch), Err(BUSY));
        complete(&mut device, f, 2);
        assert!(device.visible().iter().all(|&b| b == 0));
        let f = device.supervisor().present(handle, patch).unwrap();
        complete(&mut device, f, 1);
        assert_eq!(device.visible(), expected, "{format:?}");
    }
}

#[test]
fn index4_palette_is_versioned_and_shares_the_fence_slot() {
    let caps = wire::Caps {
        format: Format::Index4,
        width: 640,
        height: 360,
        cell_pixels: None,
        max_bytes: 640,
        partial: true,
    };
    let mut display = Display::new(DISPLAY, caps);
    let handle = display.acquire(OWNER).unwrap();
    let mut response = [0; wire::RESPONSE];
    let empty = rect(0, 0, 0, 0);
    let mut query = wire::header(wire::PALETTE_QUERY, 0, 0, 0, empty, 0);
    assert_eq!(
        display.dispatch(OWNER, &query, &mut response),
        Err(UNSUPPORTED)
    );
    query[..2].copy_from_slice(&wire::PALETTE_VERSION);
    display.dispatch(OWNER, &query, &mut response).unwrap();
    assert_eq!(&response[..5], &[1, 1, wire::PALETTE_QUERY, 16, 12]);
    let mut rgb = Display::new(
        DISPLAY,
        wire::Caps {
            format: Format::Rgb565,
            ..caps
        },
    );
    assert_eq!(rgb.dispatch(OWNER, &query, &mut response), Err(UNSUPPORTED));

    let mut packet = [0; wire::HEADER + wire::PALETTE_BYTES];
    packet[..wire::HEADER].copy_from_slice(&wire::header(
        wire::PALETTE_SET,
        0,
        handle.generation,
        0,
        empty,
        0,
    ));
    packet[..2].copy_from_slice(&wire::PALETTE_VERSION);
    packet[wire::HEADER + 1] = 0x10;
    assert_eq!(
        display.dispatch(OWNER, &packet, &mut response),
        Err(INVALID)
    );
    packet[wire::HEADER + 1] = 0x0f;
    display.dispatch(OWNER, &packet, &mut response).unwrap();
    assert_eq!(response[3], wire::Kind::Palette as u8);
    assert_eq!(display.present(handle, rect(1, 1, 3, 2)), Err(BUSY));
    let work = display.take_work().unwrap();
    assert_eq!(work.bytes, &packet[wire::HEADER..]);
    let fence = work.fence;
    display.complete(fence, Outcome::Complete).unwrap();
    assert_eq!(display.poll(OWNER, fence), Ok(Some(Outcome::Complete)));
    assert_eq!(caps.layout(Format::Index4, rect(1, 1, 3, 2), 3), Ok(5));
    assert_eq!(
        caps.layout(Format::Gray4, rect(1, 1, 3, 2), 3),
        Err(UNSUPPORTED)
    );
}

#[test]
fn geometry_and_wire_authentication_are_bounded() {
    let (mut device, _) = open(Format::Mono1, 9, 4, 0);
    let caps = device.supervisor().capabilities();
    let mut display = Display::new(DISPLAY, caps);
    let mut out = [0xa5; wire::RESPONSE];
    let empty = rect(0, 0, 0, 0);
    let mut msg = wire::header(wire::QUERY, 0, 0, 0, empty, 0);
    msg[0] = 2;
    assert_eq!(display.dispatch(OWNER, &msg, &mut out), Err(UNSUPPORTED));
    assert_eq!(out, [0xa5; wire::RESPONSE]);
    msg[0] = 1;
    display.dispatch(OWNER, &msg, &mut out).unwrap();
    assert_eq!(
        out,
        [1, 0, 0, 2, 1, 0, 0, 0, 9, 0, 4, 0, 0, 0, 0, 0, 128, 2, 1, 0]
    );

    let msg = wire::header(wire::ACQUIRE, 0, 0, 0, empty, 0);
    assert_eq!(display.dispatch(OWNER, &msg, &mut out[..1]), Err(INVALID));
    display.dispatch(OWNER, &msg, &mut out).unwrap();
    let generation = u32::from_le_bytes(out[8..12].try_into().unwrap());
    let handle = Handle {
        display: DISPLAY,
        owner: OWNER,
        generation,
    };
    let patch = rect(0, 0, 9, 4);
    assert_eq!(
        display.transfer(handle, Format::Mono1, patch, 1, &[0; 8], 0),
        Err(INVALID)
    );
    assert_eq!(
        display.transfer(handle, Format::Mono1, patch, u32::MAX, &[0; 8], 0),
        Err(INVALID)
    );
    assert_eq!(
        display.transfer(handle, Format::Mono1, rect(u16::MAX, 0, 2, 1), 1, &[0], 0),
        Err(INVALID)
    );
    assert_eq!(
        display.transfer(handle, Format::Mono1, patch, 2, &[0; 8], usize::MAX),
        Err(INVALID)
    );
    assert_eq!(
        display.transfer(handle, Format::Mono1, patch, 2, &[0; 7], 0),
        Err(INVALID)
    );
    assert_eq!(
        display.transfer(handle, Format::Gray2, patch, 3, &[0; 12], 0),
        Err(UNSUPPORTED)
    );
    assert!(Virtual::new(DISPLAY, Format::Rgb565, u16::MAX, u16::MAX, 0).is_err());

    let mut msg =
        wire::header(wire::TRANSFER, Format::Mono1 as u8, generation, 0, patch, 2).to_vec();
    msg.extend([0xff; 8]);
    assert_eq!(display.dispatch(OWNER + 1, &msg, &mut out), Err(NOT_FOUND));
    display.dispatch(OWNER, &msg, &mut out).unwrap();
    let ticket = u32::from_le_bytes(out[4..8].try_into().unwrap());
    let fence = display.take_work().unwrap().fence;
    let poll = wire::header(wire::POLL, 1, generation, ticket, empty, 0);
    display.dispatch(OWNER, &poll, &mut out).unwrap();
    assert_eq!(out[3], 0);
    assert_eq!(display.dispatch(OWNER + 1, &poll, &mut out), Err(NOT_FOUND));
    display.complete(fence, Outcome::Complete).unwrap();
    display.dispatch(OWNER, &poll, &mut out).unwrap();
    assert_eq!(out[3], 1);
}

#[test]
fn delay_cancel_failure_and_stop_are_distinct() {
    let (mut device, handle) = open(Format::Gray4, 2, 2, 3);
    let whole = rect(0, 0, 2, 2);
    assert_eq!(
        device.supervisor().present(handle, rect(0, 0, 1, 1)),
        Err(UNSUPPORTED)
    );
    let f = device
        .supervisor()
        .transfer(handle, Format::Gray4, whole, 1, &[0x12, 0x34], 0)
        .unwrap();
    device.tick();
    device.supervisor().cancel(OWNER, f).unwrap();
    assert_eq!(device.supervisor().poll(OWNER, f), Ok(None));
    assert_eq!(device.supervisor().present(handle, whole), Err(BUSY));
    device.tick();
    assert_eq!(
        device.supervisor().poll(OWNER, f),
        Ok(Some(Outcome::Cancelled))
    );

    let pending = device.supervisor().present(handle, whole).unwrap();
    complete(&mut device, pending, 4);
    assert_eq!(device.visible(), &[0x12, 0x00]);

    device.fail_present();
    let pending = device.supervisor().present(handle, whole).unwrap();
    for _ in 0..3 {
        device.tick();
        assert_eq!(device.supervisor().poll(OWNER, pending), Ok(None));
    }
    device.tick();
    assert_eq!(
        device.supervisor().poll(OWNER, pending),
        Ok(Some(Outcome::Failed))
    );
    let pending = device.supervisor().present(handle, whole).unwrap();
    device.tick();
    assert_eq!(device.supervisor().connection(false), Some(handle));
    assert_eq!(
        device.supervisor().complete(pending, Outcome::Complete),
        Err(NOT_FOUND)
    );
    device.finish_stop(handle, &mut Leases::<1>::new()).unwrap();
    assert_eq!(device.supervisor().acquire(OWNER), Err(IO));
    device.supervisor().connection(true);
    let next = device.supervisor().acquire(OWNER).unwrap();
    assert_ne!(next, handle);
    assert_eq!(device.supervisor().present(handle, whole), Err(NOT_FOUND));
    assert_eq!(
        device.supervisor().complete(pending, Outcome::Complete),
        Err(NOT_FOUND)
    );
    assert_eq!(
        device.finish_stop(handle, &mut Leases::<1>::new()),
        Err(NOT_FOUND)
    );
}

#[test]
fn retirement_during_transfer_keeps_failed_lease_quarantined() {
    let (mut device, handle) = open(Format::Mono1, 8, 2, 0);
    let mut leases = Leases::<2>::new();
    device
        .reserve(&mut leases, LEASE_OWNER, &CATALOG, &[PIN])
        .unwrap();
    let f = device
        .supervisor()
        .transfer(handle, Format::Mono1, rect(0, 0, 8, 2), 1, &[0xff; 2], 0)
        .unwrap();
    device.tick();
    assert_eq!(device.supervisor().retire(OWNER + 1), None);
    assert_eq!(device.supervisor().retire(OWNER), Some(handle));
    assert_eq!(device.supervisor().acquire(OWNER), Err(BUSY));
    device.fail_stop();
    assert_eq!(device.finish_stop(handle, &mut leases), Err(BUSY));
    assert!(matches!(device.supervisor().state(), State::Quarantined(_)));
    assert_eq!(device.supervisor().poll(OWNER, f), Err(NOT_FOUND));
    assert_eq!(
        device.supervisor().complete(f, Outcome::Complete),
        Err(NOT_FOUND)
    );
    assert_eq!(device.finish_stop(handle, &mut leases), Err(NOT_FOUND));
    device.supervisor().connection(false);
    device.supervisor().connection(true);
    assert_eq!(device.supervisor().acquire(OWNER), Err(BUSY));
    let mut other = Virtual::new(2, Format::Mono1, 8, 2, 0).unwrap();
    assert!(matches!(
        other.reserve(&mut leases, LEASE_OWNER + 1, &CATALOG, &[PIN]),
        Err(BUSY)
    ));
}

#[test]
fn router_ascii_terminal_preserves_reads_and_presents_cells() {
    let mut router = Router::new();
    let mut terminal_model = Terminal::<16, 2>::default();
    let selected = router
        .dispatch(OWNER, &terminal::request(terminal::SELECT, 1, 0, 0))
        .unwrap();
    let generation = u32::from_le_bytes(selected[..4].try_into().unwrap());
    let r = router
        .dispatch(OWNER, &terminal::request(terminal::READ, 1, generation, 1))
        .unwrap();
    let read = u32::from_le_bytes(r[..4].try_into().unwrap());
    assert!(!terminal_model.pump(&mut router, 1));
    let (transfer, direction, _, _) = router.start(1).unwrap();
    assert_eq!(direction, Direction::Read);
    assert!(router.complete(transfer, 1, b"a"));
    router
        .dispatch(
            OWNER,
            &terminal::request(terminal::POLL, 1, generation, read),
        )
        .unwrap();
    for text in [
        b"old\x1b[2".as_slice(),
        b"J\x1b[Hdiscard\rDIR\x08R\r\n",
        b"TYPE\nRUN",
    ] {
        let mut req = terminal::request(terminal::WRITE, 1, generation, text.len() as u32).to_vec();
        req.extend_from_slice(text);
        let r = router.dispatch(OWNER, &req).unwrap();
        let ticket = u32::from_le_bytes(r[..4].try_into().unwrap());
        assert!(terminal_model.pump(&mut router, 1));
        router
            .dispatch(
                OWNER,
                &terminal::request(terminal::POLL, 1, generation, ticket),
            )
            .unwrap();
    }
    assert_eq!(terminal_model.cursor(), (3, 1));
    let (mut device, handle) = open(Format::AsciiCell, 16, 2, 0);
    for (y, row) in terminal_model.rows().iter().enumerate() {
        let f = device
            .supervisor()
            .transfer(
                handle,
                Format::AsciiCell,
                rect(0, y as u16, 16, 1),
                16,
                row,
                0,
            )
            .unwrap();
        complete(&mut device, f, 1);
    }
    let f = device
        .supervisor()
        .present(handle, rect(0, 0, 16, 2))
        .unwrap();
    complete(&mut device, f, 1);
    assert_eq!(device.visible(), b"TYPE            RUN             ");
    terminal_model.write(&[12]);
    assert_eq!(terminal_model.rows(), &[[b' '; 16]; 2]);
}

#[test]
fn bounded_mono_tile_draws_mapped_glyph() {
    use littledors_sdk::graphics::{GlyphId, MonoFont, MonoTile};
    struct FixtureFont;
    impl MonoFont for FixtureFont {
        fn lookup(&self, ascii: u8) -> Option<GlyphId> {
            (ascii == b'I').then_some(1)
        }

        fn bitmap(&self, glyph: GlyphId) -> Option<(u8, &[u8])> {
            (glyph == 1).then_some((3, &[0xe0, 0x40, 0xe0]))
        }
    }
    let mut bytes = [0; 6];
    let mut tile = MonoTile::new(&mut bytes, 9, 3, 2).unwrap();
    tile.fill(rect(0, 0, 9, 3), true).unwrap();
    let font = FixtureFont;
    let glyph = font.lookup(b'I').unwrap();
    assert_ne!(glyph, u16::from(b'I'));
    assert_eq!(tile.draw_glyph(7, 0, &font, glyph), Err(INVALID));
    tile.draw_glyph(6, 0, &font, glyph).unwrap();
    assert_eq!(bytes, [0xff, 0x80, 0xfd, 0, 0xff, 0x80]);
}

#[test]
fn quiet_stop_returns_composite_reservation() {
    let (mut device, handle) = open(Format::Mono1, 8, 2, 0);
    let mut leases = Leases::<2>::new();
    let first = device
        .reserve(&mut leases, LEASE_OWNER, &CATALOG, &[PIN])
        .unwrap();
    let f = device
        .supervisor()
        .transfer(handle, Format::Mono1, rect(0, 0, 8, 2), 1, &[0xff; 2], 0)
        .unwrap();
    device.tick();
    device.supervisor().stop(handle).unwrap();
    device.finish_stop(handle, &mut leases).unwrap();
    let next = device.supervisor().acquire(OWNER).unwrap();
    let second = device
        .reserve(&mut leases, LEASE_OWNER, &CATALOG, &[PIN])
        .unwrap();
    assert_ne!(second, first);
    assert_ne!(next.generation, handle.generation);
    assert_eq!(
        device.supervisor().complete(f, Outcome::Complete),
        Err(NOT_FOUND)
    );
}

#[test]
fn router_generation_does_not_complete_old_escape() {
    let mut router = Router::new();
    let mut terminal_model = Terminal::<8, 1>::default();
    let select = |router: &mut Router| {
        let reply = router
            .dispatch(OWNER, &terminal::request(terminal::SELECT, 1, 0, 0))
            .unwrap();
        u32::from_le_bytes(reply[..4].try_into().unwrap())
    };
    let mut write = |router: &mut Router, generation, bytes: &[u8]| {
        let mut input =
            terminal::request(terminal::WRITE, 1, generation, bytes.len() as u32).to_vec();
        input.extend_from_slice(bytes);
        let reply = router.dispatch(OWNER, &input).unwrap();
        assert!(terminal_model.pump(router, 1));
        let ticket = u32::from_le_bytes(reply[..4].try_into().unwrap());
        router
            .dispatch(
                OWNER,
                &terminal::request(terminal::POLL, 1, generation, ticket),
            )
            .unwrap();
    };
    let first = select(&mut router);
    write(&mut router, first, b"KEEP\x1b[2");
    router.retire(OWNER);
    let stopping = router.stopping(1).unwrap();
    assert!(router.acknowledge_stop(1, stopping, true));
    let second = select(&mut router);
    assert_ne!(first, second);
    write(&mut router, second, b"J");
    assert_eq!(terminal_model.rows(), &[*b"KEEPJ   "]);
}
