#![cfg(feature = "text")]

#[path = "../../../sdk/template/src/ime_demo/recovery.rs"]
mod recovery;

use littledors_sdk::text::{self, Editor, Error, Kind, Receive, Receiver, Session};
use recovery::Recovery;

const SESSION: Session = Session {
    focus: 3,
    generation: 8,
    id: 2,
};
const READING: &str = "にほんごのべんきょう";
const SUFFIX: &str = "のべんきょう";

struct Fixture {
    recovery: Recovery,
    receiver: Receiver,
    line: [u8; text::LINE_BYTES],
    len: usize,
}

impl Fixture {
    fn new() -> Self {
        let mut fixture = Self {
            recovery: Recovery::new(),
            receiver: Receiver::new(SESSION),
            line: [0; text::LINE_BYTES],
            len: 0,
        };
        fixture.recovery.capture = true;
        assert_eq!(
            fixture.record(Kind::Preedit, 1, READING, false),
            Ok(Receive::Ack(1))
        );
        assert_eq!(
            fixture.record(Kind::Preedit, 2, "日本語の勉強", false),
            Ok(Receive::Ack(2))
        );
        fixture
    }

    fn fragment(
        &mut self,
        session: Session,
        kind: Kind,
        seq: u32,
        content: &str,
        offset: u16,
        partial: bool,
    ) -> Result<Receive, Error> {
        let mut frame = [0; text::FRAME_BYTES];
        let size = text::encode_at_end(kind, session.focus, seq, content, offset, &mut frame)?;
        let mut editor = Editor::resume(&mut self.line, self.len, self.len)?;
        let result = self.recovery.receive(
            &mut self.receiver,
            session,
            &frame[..size],
            &mut editor,
            partial,
        );
        self.len = editor.text().len();
        result
    }

    fn record(
        &mut self,
        kind: Kind,
        seq: u32,
        content: &str,
        partial: bool,
    ) -> Result<Receive, Error> {
        self.fragment(SESSION, kind, seq, content, 0, partial)
    }

    fn state(&self) -> (&str, &str) {
        (
            std::str::from_utf8(&self.line[..self.len]).unwrap(),
            self.recovery.reading().unwrap(),
        )
    }
}

#[test]
fn removal_keeps_the_whole_reading_until_both_records_can_apply() {
    for boundary in 0..=5 {
        let mut f = Fixture::new();
        if boundary >= 1 {
            assert_eq!(
                f.record(Kind::Commit, 3, "日本語", true),
                Ok(Receive::Ack(3))
            );
            assert!(f.recovery.awaiting_suffix());
        }
        if boundary >= 2 {
            assert_eq!(
                f.record(Kind::Commit, 3, "日本語", true),
                Ok(Receive::Ack(3))
            );
        }
        // Boundaries 2 and 3 have the same Editor data before and after the wire ACK.
        if boundary >= 4 {
            assert_eq!(
                f.record(Kind::Preedit, 4, SUFFIX, false),
                Ok(Receive::Ack(4))
            );
        }
        if boundary >= 5 {
            assert_eq!(
                f.record(Kind::Preedit, 4, SUFFIX, false),
                Ok(Receive::Ack(4))
            );
        }
        f.recovery.discard_prefix();
        f.receiver.bind(Session {
            generation: 9,
            ..SESSION
        });
        assert_eq!(f.record(Kind::Commit, 3, "日本語", true), Err(Error::Stale));
        assert_eq!(
            f.state(),
            if boundary < 4 {
                ("", READING)
            } else {
                ("日本語", SUFFIX)
            }
        );
    }
}

#[test]
fn fragmented_records_and_explicit_cancellation_keep_the_editor_consistent() {
    let mut f = Fixture::new();
    let long_prefix = "漢".repeat(24);
    assert_eq!(
        f.record(Kind::Commit, 3, &long_prefix, true),
        Ok(Receive::More)
    );
    assert_eq!(f.state(), ("", READING));
    assert_eq!(
        f.fragment(SESSION, Kind::Commit, 3, &long_prefix, 42, true),
        Ok(Receive::Ack(3))
    );
    assert_eq!(f.state(), ("", READING));
    assert_eq!(f.record(Kind::Cancel, 4, "", false), Ok(Receive::Ack(4)));
    assert_eq!(f.state(), ("", ""));
    assert!(!f.recovery.awaiting_suffix());
    assert_eq!(
        f.record(Kind::Commit, 3, &long_prefix, true),
        Err(Error::Stale)
    );

    let mut f = Fixture::new();
    assert_eq!(
        f.record(Kind::Commit, 3, "日本語", true),
        Ok(Receive::Ack(3))
    );
    let long_suffix = "あ".repeat(24);
    assert_eq!(
        f.record(Kind::Preedit, 4, &long_suffix, false),
        Ok(Receive::More)
    );
    assert_eq!(f.state(), ("", READING));
    assert_eq!(
        f.fragment(SESSION, Kind::Preedit, 4, &long_suffix, 42, false),
        Ok(Receive::Ack(4))
    );
    assert_eq!(f.state(), ("日本語", long_suffix.as_str()));
    assert_eq!(
        f.record(Kind::Preedit, 5, "別の候補", false),
        Ok(Receive::Ack(5))
    );
    assert_eq!(f.state(), ("日本語", long_suffix.as_str()));
    assert_eq!(f.record(Kind::Cancel, 6, "", false), Ok(Receive::Ack(6)));
    assert_eq!(f.state(), ("日本語", ""));
}

#[test]
fn unrelated_suffix_and_insufficient_editor_capacity_withhold_ack() {
    let mut f = Fixture::new();
    assert_eq!(
        f.record(Kind::Commit, 3, "日本語", true),
        Ok(Receive::Ack(3))
    );
    assert_eq!(
        f.record(Kind::Preedit, 5, SUFFIX, false),
        Err(Error::Sequence)
    );
    assert_eq!(f.state(), ("", READING));

    let mut f = Fixture::new();
    f.line.fill(b'x');
    f.len = f.line.len();
    assert_eq!(
        f.record(Kind::Commit, 3, "日本語", true),
        Err(Error::Capacity)
    );
    assert_eq!(f.state().1, READING);
    assert!(!f.recovery.awaiting_suffix());
}

#[test]
fn cancel_retires_delayed_records_at_each_prefix_boundary() {
    for boundary in 0..=5 {
        let mut f = Fixture::new();
        if boundary >= 1 {
            assert_eq!(
                f.record(Kind::Commit, 3, "日本語", true),
                Ok(Receive::Ack(3))
            );
        }
        if boundary >= 2 {
            assert_eq!(
                f.record(Kind::Commit, 3, "日本語", true),
                Ok(Receive::Ack(3))
            );
        }
        if boundary >= 4 {
            assert_eq!(
                f.record(Kind::Preedit, 4, SUFFIX, false),
                Ok(Receive::Ack(4))
            );
        }
        if boundary >= 5 {
            assert_eq!(
                f.record(Kind::Preedit, 5, "次の候補", false),
                Ok(Receive::Ack(5))
            );
        }

        assert_eq!(f.record(Kind::Cancel, 6, "", false), Ok(Receive::Ack(6)));
        assert_eq!(f.record(Kind::Commit, 3, "日本語", true), Err(Error::Stale));
        assert_eq!(f.record(Kind::Preedit, 4, SUFFIX, false), Err(Error::Stale));
        assert_eq!(f.record(Kind::Cancel, 6, "", false), Ok(Receive::Ack(6)));
        assert!(!f.recovery.awaiting_suffix());
        assert_eq!(f.state(), (if boundary >= 4 { "日本語" } else { "" }, ""));
    }
}
