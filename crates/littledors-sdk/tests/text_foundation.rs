#![cfg(feature = "text")]

use littledors_sdk::text::{
    self, Editor, Error, Fragment, Kind, Position, Receive, Receiver, Session, Units, Utf8Stream,
};

const SESSION: Session = Session {
    focus: 0x12345678,
    generation: 10,
    id: 20,
};

fn frame(kind: Kind, seq: u32, value: &str, caret: u16, offset: u16) -> Vec<u8> {
    let mut bytes = [0; text::FRAME_BYTES];
    let len = text::encode(kind, SESSION.focus, seq, value, caret, offset, &mut bytes).unwrap();
    bytes[..len].to_vec()
}

fn stream(bytes: &[u8], split: usize) -> String {
    let mut decoder = Utf8Stream::new();
    let mut output = String::new();
    for chunk in [&bytes[..split], &bytes[split..]] {
        for &byte in chunk {
            decoder.push(byte, |scalar| output.push(scalar));
        }
    }
    decoder.finish(|scalar| output.push(scalar));
    output
}

#[test]
fn utf8_every_split_uses_maximal_subparts() {
    let cases: &[&[u8]] = &[
        "A日本語 Tiếng Việt 𠀀😀".as_bytes(),
        b"\xE2\x82Z\xF0\x90\x80",
        b"\x80\xC0\xAF\xED\xA0\x80\xF4\x90\x80\x80",
        b"\xE0\x9F\x80\xE0\xA0\x80\xF0\x8F\xBF\xBF",
        b"\xC2\x80\xDF\xBF\xF4\x8F\xBF\xBF",
    ];
    for bytes in cases {
        for split in 0..=bytes.len() {
            assert_eq!(stream(bytes, split), String::from_utf8_lossy(bytes));
        }
    }
    for lead in 0..=255 {
        for tail in 0..=255 {
            let bytes = [lead, tail, b'A'];
            assert_eq!(stream(&bytes, 1), String::from_utf8_lossy(&bytes));
        }
    }
    let mut decoder = Utf8Stream::new();
    decoder.push(0xE2, |_| panic!("prefix"));
    decoder.reset();
    decoder.finish(|_| panic!("reset emitted text"));
    decoder.push(b'Q', |c| assert_eq!(c, 'Q'));
}

#[test]
fn editing_preserves_original_bytes_and_cell_boundaries() {
    let text = "A\tか\u{3099}e\u{0302}\u{0301}ｶﾞ\r\n\u{0301}";
    assert_eq!(
        Units::new(text).collect::<Vec<_>>(),
        [
            "A",
            "\t",
            "か\u{3099}",
            "e\u{0302}\u{0301}",
            "ｶﾞ",
            "\r\n",
            "\u{0301}"
        ]
    );
    assert_eq!(
        text::position(text, text.len(), 5, false),
        Some(Position {
            byte: text.len(),
            unit: 7,
            row: 2,
            column: 1,
        })
    );
    assert_eq!(text::position(text, 3, 5, false), None);
    assert_eq!(text::position("ab\r", 3, 5, true).unwrap().column, 0);
    assert_eq!(text::position("ab\r", 3, 5, false).unwrap().column, 3);
    assert_eq!(text::position("ab\t", 3, 3, false).unwrap().column, 3);
    assert_eq!(Units::new("e\u{0304}\u{0301}").count(), 3);
    assert_eq!(text::scalar_width('𠀀'), 2);
    assert_eq!(text::scalar_width('ｶ'), 1);
    assert_eq!(text::scalar_width('Ａ'), 2);
    assert_eq!(text::scalar_width('é'), 1);
    let mut bytes = [0; text::LINE_BYTES];
    let mut line = Editor::new(&mut bytes);
    line.insert(text).unwrap();
    line.left();
    line.left();
    line.backspace();
    assert_eq!(line.text(), "A\tか\u{3099}e\u{0302}\u{0301}\r\n\u{0301}");
    line.left();
    line.delete();
    assert_eq!(line.text(), "A\tか\u{3099}\r\n\u{0301}");
    assert_eq!(line.set_cursor(5), Err(Error::Invalid));
    assert_eq!(line.replace(2, 5, "X"), Err(Error::Invalid));
    line.replace(0, line.text().len(), &"a".repeat(256))
        .unwrap();
    assert_eq!(line.insert("é"), Err(Error::Capacity));
    assert_eq!(line.cursor(), 256);
    assert_eq!(line.text(), "a".repeat(256));
    assert_eq!(line.insert("\u{0080}"), Err(Error::Invalid));
}

#[test]
fn edits_can_join_units_without_leaving_cursor_inside() {
    let mut bytes = [0; 20];
    let mut line = Editor::new(&mut bytes);
    line.insert("\u{301}").unwrap();
    line.set_cursor(0).unwrap();
    line.insert("e").unwrap();
    assert_eq!(line.cursor(), line.text().len());
    line.backspace();
    assert_eq!(line.text(), "");
    line.insert("\rX\n").unwrap();
    line.set_cursor(1).unwrap();
    line.delete();
    assert_eq!(line.text(), "\r\n");
    assert_eq!(line.cursor(), 2);
}

#[test]
fn subset_matches_ucd_normalization_vectors() {
    fn scalars(field: &str) -> String {
        field
            .split_whitespace()
            .map(|hex| char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap())
            .collect()
    }
    let mut count = 0;
    for row in include_str!("text-normalization.txt")
        .lines()
        .filter(|row| !row.starts_with('#'))
    {
        let mut fields = row.split(';').map(scalars);
        let input = fields.next().unwrap();
        let nfc = fields.next().unwrap().chars().next().unwrap();
        let nfd = fields.next().unwrap();
        assert_eq!(text::composed_scalar(&input), Some(nfc), "{row}");
        assert_eq!(text::composed_scalar(&nfd), Some(nfc), "{row}");
        count += 1;
    }
    assert!(count > 100);
    assert_eq!(text::composed_scalar("e\u{0302}\u{0323}"), Some('ệ'));
    assert_eq!(text::composed_scalar("ê\u{0323}"), Some('ệ'));
    assert_eq!(text::composed_scalar("e\u{0301}\u{0301}"), None);
}

#[test]
fn endian_golden_and_invalid_wire() {
    let data = frame(Kind::Preedit, 0x23456789, "か\u{3099}", 6, 0);
    assert_eq!(
        data,
        [
            1, 0, 2, 0, 0x78, 0x56, 0x34, 0x12, 0x89, 0x67, 0x45, 0x23, 6, 0, 0, 0, 6, 0, 6, 0,
            0xe3, 0x81, 0x8b, 0xe3, 0x82, 0x99,
        ]
    );
    for (index, value) in [
        (0, 2),
        (2, 9),
        (3, 1),
        (12, 97),
        (14, 7),
        (16, 4),
        (19, 1),
        (20, 0xf5),
    ] {
        let mut invalid = data.clone();
        invalid[index] = value;
        assert_eq!(Fragment::decode(&invalid), Err(Error::Invalid));
    }
    for length in 0..data.len() {
        assert_eq!(Fragment::decode(&data[..length]), Err(Error::Invalid));
    }
    let mut out = [0xEE; text::FRAME_BYTES];
    assert_eq!(
        text::encode(Kind::Commit, 1, 1, &"a".repeat(97), 0, 0, &mut out),
        Err(Error::Invalid)
    );
    assert_eq!(out, [0xEE; text::FRAME_BYTES]);
}

#[test]
fn a_fragment_boundary_can_split_an_editing_unit_but_never_a_scalar() {
    let value = "A".repeat(43) + "e\u{301}𠀀";
    let first = frame(Kind::Preedit, 1, &value, 46, 0);
    let second = frame(Kind::Preedit, 1, &value, 46, 44);
    assert_eq!(first.len(), 64);
    assert_eq!(Fragment::decode(&second).unwrap().payload, "\u{301}𠀀");
    let mut storage = [0; 64];
    let mut line = Editor::new(&mut storage);
    let mut receiver = Receiver::new(SESSION);
    assert_eq!(receiver.push(SESSION, &first, &mut line), Ok(Receive::More));
    assert_eq!(
        receiver.push(SESSION, &second, &mut line),
        Ok(Receive::Ack(1))
    );
    assert_eq!(receiver.preedit(), (value.as_str(), 46));

    let value = "A".repeat(43) + "𠀀";
    let first = frame(Kind::Commit, 2, &value, 0, 0);
    assert_eq!(first.len(), 63);
    assert_eq!(
        Fragment::decode(&frame(Kind::Commit, 2, &value, 0, 43))
            .unwrap()
            .payload,
        "𠀀"
    );
}

#[test]
fn fragments_apply_atomically_and_ack_replays_without_reinserting() {
    let mut bytes = [0; 96];
    let mut line = Editor::new(&mut bytes);
    let mut rx = Receiver::new(SESSION);
    let value = "日".repeat(32);
    let a = frame(Kind::Commit, 5, &value, 0, 0);
    let b = frame(Kind::Commit, 5, &value, 0, 42);
    let c = frame(Kind::Commit, 5, &value, 0, 84);
    assert_eq!(
        rx.push(SESSION, &frame(Kind::Preedit, 4, "候補", 6, 0), &mut line),
        Ok(Receive::Ack(4))
    );
    assert_eq!(rx.push(SESSION, &a, &mut line), Ok(Receive::More));
    assert_eq!(rx.push(SESSION, &c, &mut line), Err(Error::Sequence));
    assert_eq!(rx.push(SESSION, &a, &mut line), Ok(Receive::More));
    assert_eq!(rx.push(SESSION, &a, &mut line), Err(Error::Sequence));
    assert_eq!(line.text(), "");
    for fragment in [&a, &b] {
        assert_eq!(rx.push(SESSION, fragment, &mut line), Ok(Receive::More));
    }
    line.insert("x").unwrap();
    assert_eq!(rx.push(SESSION, &c, &mut line), Err(Error::Capacity));
    assert_eq!(line.text(), "x");
    assert_eq!(line.cursor(), 1);
    assert_eq!(rx.preedit(), ("候補", 6));
    line.backspace();
    for _ in 0..2 {
        assert_eq!(rx.push(SESSION, &a, &mut line), Ok(Receive::More));
        assert_eq!(rx.push(SESSION, &b, &mut line), Ok(Receive::More));
        assert_eq!(rx.push(SESSION, &c, &mut line), Ok(Receive::Ack(5)));
        assert_eq!(line.text(), value);
        assert_eq!(rx.preedit(), ("", 0));
    }
}

#[test]
fn cancel_generation_and_whole_record_caret_validation() {
    let mut bytes = [0; 256];
    let mut line = Editor::new(&mut bytes);
    let mut rx = Receiver::new(SESSION);
    let mut invalid = frame(Kind::Preedit, 1, "e\u{301}", 3, 0);
    invalid[18] = 1; // scalar boundary, but inside an editing unit
    assert_eq!(rx.push(SESSION, &invalid, &mut line), Err(Error::Invalid));
    let first = frame(Kind::Commit, 2, &"A".repeat(50), 0, 0);
    assert_eq!(rx.push(SESSION, &first, &mut line), Ok(Receive::More));
    assert_eq!(
        rx.push(SESSION, &frame(Kind::Cancel, 3, "", 0, 0), &mut line),
        Ok(Receive::Ack(3))
    );
    assert_eq!(rx.push(SESSION, &first, &mut line), Err(Error::Stale));
    rx.cancel_through(4);
    assert_eq!(
        rx.push(SESSION, &frame(Kind::Commit, 4, "old", 0, 0), &mut line),
        Err(Error::Stale)
    );
    let new = Session {
        generation: 11,
        ..SESSION
    };
    rx.bind(new);
    assert_eq!(
        rx.push(SESSION, &frame(Kind::Commit, 5, "old", 0, 0), &mut line),
        Err(Error::Stale)
    );
    assert_eq!(
        rx.push(new, &frame(Kind::Commit, 1, "new", 0, 0), &mut line),
        Ok(Receive::Ack(1))
    );
    rx.bind(new);
    assert_eq!(
        rx.push(new, &frame(Kind::Commit, 1, "new", 0, 0), &mut line),
        Ok(Receive::Ack(1))
    );
    assert_eq!(line.text(), "new");
}

#[test]
#[ignore = "run using scripts/verify-phase9-text.ps1 with a native C compiler"]
fn c_and_rust_wire_roundtrip() {
    let binary = std::env::var_os("LD_PHASE9_C_FIXTURE").expect("path to the compiled C fixture");
    let dir = std::path::Path::new(&binary).parent().unwrap();
    let rust = dir.join("rust.frame");
    let c = dir.join("c.frame");
    let input = frame(Kind::Preedit, 0x23456789, &"あ".repeat(32), 42, 0);
    std::fs::write(&rust, input).unwrap();
    assert!(
        std::process::Command::new(&binary)
            .args([&rust, &c])
            .status()
            .unwrap()
            .success()
    );
    let bytes = std::fs::read(&c).unwrap();
    assert_eq!(bytes, frame(Kind::Commit, 0x2345678a, "か\u{3099}", 0, 0));
    assert_eq!(Fragment::decode(&bytes).unwrap().payload, "か\u{3099}");
}
