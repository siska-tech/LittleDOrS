#![cfg(feature = "text")]

use littledors_sdk::{BUSY, INVALID, ime, text};

#[path = "../../../sdk/template/src/imevi/mod.rs"]
mod imevi;

struct Peer {
    engine: imevi::Server,
    binding: [u8; 12],
    session: ime::Session,
    rx: text::Receiver,
    committed: [u8; 256],
    size: usize,
}

impl Peer {
    fn new() -> Self {
        let session = ime::Session {
            focus: 1,
            generation: 1,
            id: 1,
        };
        let mut engine = imevi::Server::new();
        let mut binding = [0; 12];
        ime::binding(session, &mut binding).unwrap();
        assert_eq!(engine.request(ime::OPEN, &binding, &mut [0; 64]), Ok(0));
        Self {
            engine,
            binding,
            session,
            rx: text::Receiver::new(session),
            committed: [0; 256],
            size: 0,
        }
    }

    fn delivered(&mut self) -> Vec<text::Kind> {
        let mut result = Vec::new();
        let mut frame = [0; 64];
        let mut editor = text::Editor::resume(&mut self.committed, self.size, self.size).unwrap();
        loop {
            let n = self
                .engine
                .request(ime::POLL, &self.binding, &mut frame)
                .unwrap();
            if n < 2 {
                break;
            }
            if let text::Receive::Ack(sequence) = self
                .rx
                .push(self.session, &frame[..n], &mut editor)
                .unwrap()
            {
                result.push(text::Fragment::decode(&frame[..n]).unwrap().kind);
                let ack = [self.binding.as_slice(), &sequence.to_le_bytes()].concat();
                for _ in 0..2 {
                    assert_eq!(self.engine.request(ime::ACK, &ack, &mut frame), Ok(0));
                }
            }
        }
        self.size = editor.text().len();
        result
    }

    fn submit(&mut self, key: ime::Action, ch: char) -> Vec<text::Kind> {
        let bytes = ime::action(self.session, key, ch, ch.is_ascii_uppercase());
        assert_eq!(
            self.engine.request(ime::SUBMIT, &bytes, &mut [0; 64]),
            Ok(0)
        );
        self.delivered()
    }

    fn keys(&mut self, keys: &str) {
        for key in keys.chars() {
            self.submit(ime::Action::Insert, key);
        }
    }

    fn next(&mut self, key: ime::Action) -> Vec<text::Kind> {
        self.submit(key, '\0')
    }

    fn committed(&self) -> &str {
        core::str::from_utf8(&self.committed[..self.size]).unwrap()
    }
}

#[test]
fn sentences_from_telex() {
    for (keys, expected) in [
        ("Xin chaof Vieetj Nam!", "Xin chào Việt Nam!"),
        ("Tieengs Vieetj", "Tiếng Việt"),
        ("Carm Own", "Cảm Ơn"),
        ("Carm own", "Cảm ơn"),
        ("Tooi yeeu Vieetj Nam.", "Tôi yêu Việt Nam."),
        ("Hoom nay trowif ddepj.", "Hôm nay trời đẹp."),
        ("Nguyeenx", "Nguyễn"),
        ("Truowngf", "Trường"),
        ("DDuowngf", "Đường"),
        ("Hoaf", "Hoà"),
        ("Nguowif", "Người"),
        ("Tieengs Vieetj vaf English", "Tiếng Việt và English"),
        ("quas gif giaf giuowngf huyeenf", "quá gì già giường huyền"),
        ("hoef huys toans masi khuya", "hoè huý toán mái khuya"),
        ("nuwowsc quyeenf", "nước quyền"),
    ] {
        let mut peer = Peer::new();
        peer.keys(keys);
        peer.next(ime::Action::Accept);
        assert_eq!(peer.committed(), expected, "{keys:?}");
    }
}

#[test]
fn every_shape_tone_and_case_is_nfc() {
    for (keys, variants) in [
        ("a", "aáàảãạ AÁÀẢÃẠ"),
        ("aw", "ăắằẳẵặ ĂẮẰẲẴẶ"),
        ("aa", "âấầẩẫậ ÂẤẦẨẪẬ"),
        ("e", "eéèẻẽẹ EÉÈẺẼẸ"),
        ("ee", "êếềểễệ ÊẾỀỂỄỆ"),
        ("i", "iíìỉĩị IÍÌỈĨỊ"),
        ("o", "oóòỏõọ OÓÒỎÕỌ"),
        ("oo", "ôốồổỗộ ÔỐỒỔỖỘ"),
        ("ow", "ơớờởỡợ ƠỚỜỞỠỢ"),
        ("u", "uúùủũụ UÚÙỦŨỤ"),
        ("uw", "ưứừửữự ƯỨỪỬỮỰ"),
        ("y", "yýỳỷỹỵ YÝỲỶỸỴ"),
    ] {
        for (upper, letters) in variants.split(' ').enumerate() {
            for (tone, scalar) in ["", "s", "f", "r", "x", "j"]
                .into_iter()
                .zip(letters.chars())
            {
                let mut peer = Peer::new();
                let first = if upper == 1 {
                    keys.to_uppercase()
                } else {
                    keys.to_string()
                };
                peer.keys(&(first + tone));
                assert_eq!(peer.rx.preedit().0, scalar.to_string());
                peer.next(ime::Action::Accept);
                assert_eq!(peer.committed(), scalar.to_string());
            }
        }
    }
}

#[test]
fn replay_cancel_literal_and_deferred_separator() {
    let mut peer = Peer::new();
    peer.keys("tieesng");
    assert_eq!(peer.rx.preedit().0, "tiếng");
    peer.keys("f");
    assert_eq!(peer.rx.preedit().0, "tiềng");
    peer.next(ime::Action::Backspace);
    assert_eq!(peer.rx.preedit().0, "tiếng");
    peer.keys("z");
    assert_eq!(peer.rx.preedit().0, "tieng");
    peer.next(ime::Action::Escape);
    assert_eq!(peer.rx.preedit().0, "");
    assert_eq!(peer.committed(), "");
    peer.keys("Ass ");
    peer.keys("aaa aww ddd ");
    peer.keys("a");
    peer.next(ime::Action::LiteralNext);
    peer.keys("s");
    assert_eq!(
        peer.submit(ime::Action::Insert, '!'),
        [text::Kind::Commit; 2]
    );
    assert_eq!(peer.committed(), "As aa aw dd as!");
}

#[test]
fn boundaries_stale_sessions_and_pending_commit() {
    let mut peer = Peer::new();
    peer.keys(&"b".repeat(32));
    assert_eq!(
        peer.submit(ime::Action::Insert, 'c'),
        [text::Kind::Commit, text::Kind::Preedit]
    );
    assert_eq!(peer.committed(), "b".repeat(32));
    assert_eq!(peer.rx.preedit().0, "c");
    peer.next(ime::Action::Escape);
    peer.keys(&"a".repeat(32));
    let request = ime::action(peer.session, ime::Action::Accept, '\0', false);
    let mut frame = [0; 64];
    assert_eq!(
        peer.engine.request(ime::SUBMIT, &request, &mut frame),
        Ok(0)
    );
    assert_eq!(
        peer.engine.request(ime::SUBMIT, &request, &mut frame),
        Err(BUSY)
    );
    let n = peer
        .engine
        .request(ime::POLL, &peer.binding, &mut frame)
        .unwrap();
    let fragment = text::Fragment::decode(&frame[..n]).unwrap();
    let mut invalid = peer.binding;
    invalid[4] += 1;
    let ack = [invalid.as_slice(), &fragment.sequence.to_le_bytes()].concat();
    assert_eq!(
        peer.engine.request(ime::ACK, &ack, &mut frame),
        Err(INVALID)
    );
    peer.engine.stop();
    assert_eq!(
        peer.engine.request(ime::OPEN, &peer.binding, &mut frame),
        Err(INVALID)
    );
    assert_eq!(
        peer.engine.request(ime::POLL, &peer.binding, &mut frame),
        Err(INVALID)
    );
    let mut new = peer.binding;
    new[8] += 1;
    assert_eq!(peer.engine.request(ime::OPEN, &new, &mut frame), Ok(0));
    assert_eq!(peer.engine.request(ime::POLL, &new, &mut frame), Ok(0));
}

#[test]
fn separator_waits_for_a_complete_ack_and_cancel_drops_it() {
    let mut peer = Peer::new();
    peer.keys("aw");
    let request = ime::action(peer.session, ime::Action::Insert, '!', false);
    let mut frame = [0; 64];
    assert_eq!(
        peer.engine.request(ime::SUBMIT, &request, &mut frame),
        Ok(0)
    );
    for _ in 0..2 {
        let n = peer
            .engine
            .request(ime::POLL, &peer.binding, &mut frame)
            .unwrap();
        let fragment = text::Fragment::decode(&frame[..n]).unwrap();
        assert_eq!((fragment.kind, fragment.payload), (text::Kind::Commit, "ă"));
    }
    assert_eq!(
        peer.engine.request(ime::CANCEL, &peer.binding, &mut frame),
        Ok(0)
    );
    assert_eq!(peer.delivered(), [text::Kind::Cancel]);
    assert_eq!(peer.committed(), "");
    assert_eq!(peer.rx.preedit().0, "");
}
