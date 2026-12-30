#![cfg(feature = "font")]

use littledors_sdk::{
    display::Rect,
    font::{
        Face,
        fep::{self, Frame, Position, Regions, Status},
    },
    text::Editor,
};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 320,
    height: 320,
};

#[test]
fn inline_is_a_projection_at_an_edit_boundary() {
    let mut out = [0; 32];
    let original = "A東京Z";
    let (n, highlighted) = fep::inline(original, 4, "かな", &mut out).unwrap();
    assert_eq!(core::str::from_utf8(&out[..n]).unwrap(), "A東かな京Z");
    assert_eq!(highlighted, 4..10);
    assert!(fep::inline(original, 2, "かな", &mut out).is_none());
    assert!(fep::inline("e\u{301}x", 1, "かな", &mut out).is_none());
    assert!(fep::inline(original, 4, "かな", &mut out[..4]).is_none());

    let mut bytes = *b"a.........";
    let mut resumed = Editor::resume(&mut bytes, 1, 1).unwrap();
    resumed.insert("か").unwrap();
    assert_eq!(resumed.text(), "aか");
    assert!(Editor::resume(&mut bytes, 4, 2).is_err());
}

#[test]
fn status_is_generic_and_truncates_in_cells() {
    let vietnamese = Status {
        tag: "[VI]",
        mode: "Telex",
        candidate: "Tie\u{302}\u{301}ng Việt",
        position: None,
    };
    let mut bytes = [0; 64];
    let len = vietnamese.write(40, &mut bytes);
    assert_eq!(
        &bytes[..len],
        " [VI] Telex | Tie\u{302}\u{301}ng Việt"
            .trim_start()
            .as_bytes()
    );
    let message = Status {
        tag: "[JP]",
        mode: "R漢",
        candidate: "漢字変換",
        position: Some(Position {
            selected: 2,
            count: 3,
        }),
    };
    let len = message.write(17, &mut bytes);
    assert_eq!(&bytes[..len], "[JP] R漢 | 漢 2/3".as_bytes());
    let len = message.write(12, &mut bytes);
    assert_eq!(&bytes[..len], "[JP] R漢".as_bytes());
}

#[test]
fn bottom_row_uses_the_open_face_and_hide_restores_it() {
    let mut header = [0; 24];
    header[..9].copy_from_slice(b"LDF1\x01\x00\x06\x0d\x0b");
    header[12..16].copy_from_slice(&1_u32.to_le_bytes());
    header[16..20].copy_from_slice(&24_u32.to_le_bytes());
    header[20..24].copy_from_slice(&60_u32.to_le_bytes());
    let face = Face::parse(&header, 60).unwrap();
    let on = Regions::new(SCREEN, face, true).unwrap();
    let off = Regions::new(SCREEN, face, false).unwrap();
    assert_eq!(on.band.height, 13);
    assert_eq!(on.band.y, 307);
    assert_eq!(on.body.y + on.body.height, on.band.y);
    assert_eq!(off.body.height, on.body.height + on.band.height);
    assert!(
        Regions::new(
            Rect {
                x: u16::MAX,
                ..SCREEN
            },
            face,
            true
        )
        .is_none()
    );
}

#[test]
fn damage_of_typing_and_status_is_disjoint() {
    let before = Frame {
        body: "ab",
        status: Some("[JP] ひらがな"),
        preedit: 2..2,
        scroll: 0,
    };
    let after = Frame {
        body: "abか",
        status: Some("[JP] R漢"),
        preedit: 2..5,
        scroll: 0,
    };
    let [body, band] = after.damage(&before, Face::DEFAULT, SCREEN).unwrap();
    assert_eq!(
        body,
        Some(Rect {
            x: 16,
            y: 0,
            width: 16,
            height: 16
        })
    );
    assert_eq!(band.unwrap().y, 304);
    let regions = Regions::new(SCREEN, Face::DEFAULT, true).unwrap();
    let mut tiles = after.tiles(Face::DEFAULT, regions, false);
    assert!(!tiles.next().unwrap().inverse && !tiles.next().unwrap().inverse);
    assert!(tiles.next().unwrap().inverse);
    let hidden = Frame {
        status: None,
        ..after
    };
    assert_eq!(
        hidden.damage(&before, Face::DEFAULT, SCREEN).unwrap()[1],
        band
    );
}

#[test]
fn wrapped_preedit_scrolls_as_a_unit_under_the_status_line() {
    let screen = Rect {
        width: 24,
        height: 32,
        ..SCREEN
    };
    let regions = Regions::new(screen, Face::DEFAULT, true).unwrap();
    let frame = Frame {
        body: "xx漢",
        status: Some("[A]"),
        preedit: 2..5,
        scroll: 1,
    };
    let mut body = frame.tiles(Face::DEFAULT, regions, false);
    let tile = body.next().unwrap();
    assert_eq!((tile.cell.rect.x, tile.cell.rect.y), (0, 0));
    assert_eq!(tile.cell.scalar, Some('漢'));
    assert!(tile.inverse && body.next().is_none());
    let mut line = frame.tiles(Face::DEFAULT, regions, true);
    assert_eq!(line.next().unwrap().cell.rect.y, 16);
}
