#![cfg(feature = "text")]

#[path = "../../../sdk/template/src/imejp/mod.rs"]
mod imejp;

use ime::Action;
use littledors_sdk::{BUSY, INVALID, IO, ime, text};

const IMAGE: &[u8] = include_bytes!("../../../sdk/template/assets/phase9/imejp/imejp.ldj");
const SESSION: text::Session = text::Session {
    focus: 2,
    generation: 1,
    id: 3,
};

struct Media {
    bytes: Vec<u8>,
    opened: bool,
    attached: bool,
    short: usize,
    busy: usize,
    bad_close: bool,
    reads: usize,
}

impl Media {
    fn new() -> Self {
        Self {
            bytes: IMAGE.to_vec(),
            opened: false,
            attached: true,
            short: 512,
            busy: 0,
            bad_close: false,
            reads: 0,
        }
    }
}

impl imejp::dictionary::Media for Media {
    fn validate(&mut self) -> Result<(), i32> {
        if self.attached && self.opened {
            Ok(())
        } else {
            Err(IO)
        }
    }

    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<usize, i32> {
        assert!(out.len() <= 512);
        self.reads += 1;
        if self.busy > 0 {
            self.busy -= 1;
            return Err(BUSY);
        }
        let tail = self.bytes.get(offset as usize..).ok_or(IO)?;
        let n = out.len().min(tail.len()).min(self.short);
        out[..n].copy_from_slice(&tail[..n]);
        Ok(n)
    }
}

impl imejp::Media for Media {
    fn size(&mut self) -> Result<u32, i32> {
        if !self.attached {
            return Err(IO);
        }
        self.opened = true;
        Ok(self.bytes.len() as u32)
    }

    fn close(&mut self) -> Result<(), i32> {
        if self.bad_close {
            return Err(IO);
        }
        self.opened = false;
        Ok(())
    }
}

struct Fixture {
    engine: imejp::Server,
    media: Media,
    clock: u64,
    bind: [u8; 12],
    output: [u8; 64],
}

#[test]
fn imxp_golden_and_legacy_fallback() {
    let mut legacy = Fixture::new();
    assert_eq!(legacy.call(ime::EXTENSION_CAPS, &[]), Err(INVALID));
    // The foreground supervisor translates the legacy empty worker probe.
    assert_eq!(
        ime::EngineExtensions::probe(Err(littledors_sdk::UNSUPPORTED), &legacy.output),
        Ok(None)
    );
    assert_eq!(ime::EngineExtensions::probe(Ok(0), &[]), Ok(None));
    assert_eq!(legacy.action(Action::Insert, 'a').1, "あ");
    assert_eq!(legacy.action(Action::Accept, '\0').1, "あ");

    let caps = *b"IMXP\x01\x00\x0c\x14\x1f\x00\x00\x00\x0c\x00\x00\x00";
    let extensions = ime::EngineExtensions::probe(Ok(16), &caps)
        .unwrap()
        .unwrap();
    assert!(extensions.supports(ime::ExtensionAction::CommitPrefix.feature()));
    assert!(extensions.supports(ime::EngineExtensions::CANDIDATE_RANGE));
    assert_eq!(extensions.range_limit(), 12);
    assert_eq!(ime::EngineExtensions::probe(Err(BUSY), &caps), Err(BUSY));
    let mut malformed = caps;
    malformed[13] = 1;
    assert_eq!(
        ime::EngineExtensions::probe(Ok(16), &malformed),
        Err(INVALID)
    );
    assert_eq!(ime::extension_selector(SESSION), [2, 0, 0, 0, 1, 0, 0, 0]);
    assert_eq!(
        ime::extension_action(SESSION, 0x1234, ime::ExtensionAction::CommitPrefix).unwrap(),
        [
            2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0x34, 0x12, 0, 0, 1, 4, 0, 0
        ]
    );
    assert_eq!(
        ime::extension_range(SESSION, 0x1234, 4, 2).unwrap(),
        [
            2, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0x34, 0x12, 0, 0, 1, 0, 4, 2
        ]
    );
    assert_eq!(ime::extension_range(SESSION, 0, 4, 2), Err(INVALID));
    assert_eq!(ime::extension_range(SESSION, 1, 254, 2), Err(INVALID));
    assert_eq!(
        ime::CandidateRange::decode(&[4, 2, 5, 6], 4, 2)
            .unwrap()
            .selected,
        5
    );
    assert_eq!(
        ime::CandidateRange::decode(&[4, 2, 6, 6], 4, 2),
        Err(INVALID)
    );
    assert!(ime::foreground_operation(0x0015_0030));
    assert!(ime::foreground_operation(0x0015_0032));
    assert!(!ime::foreground_operation(0x0015_002f));
    assert!(!ime::foreground_operation(0x0015_0033));
}

impl Fixture {
    fn new() -> Self {
        let mut self_ = Self {
            engine: imejp::Server::new(),
            media: Media::new(),
            clock: 0,
            bind: [0; 12],
            output: [0; 64],
        };
        ime::binding(SESSION, &mut self_.bind).unwrap();
        assert_eq!(self_.call(ime::OPEN, &self_.bind.clone()), Ok(0));
        self_
    }

    fn call(&mut self, op: u32, request: &[u8]) -> Result<usize, i32> {
        self.clock += 100;
        self.engine
            .request(op, request, &mut self.output, &mut self.media, self.clock)
    }

    fn poll(&mut self) -> usize {
        let bind = self.bind;
        self.call(ime::POLL, &bind).unwrap()
    }

    fn offer(&mut self, key: Action, ch: char) -> Result<usize, i32> {
        self.call(
            ime::SUBMIT,
            &ime::action(SESSION, key, ch, ch.is_ascii_uppercase()),
        )
    }

    fn ack(&mut self, sequence: u32) -> Result<usize, i32> {
        let mut ack = [0; 16];
        ack[..12].copy_from_slice(&self.bind);
        ack[12..].copy_from_slice(&sequence.to_le_bytes());
        self.call(ime::ACK, &ack)
    }

    fn action(&mut self, key: Action, ch: char) -> (text::Kind, String) {
        assert_eq!(self.offer(key, ch), Ok(0));
        let mut reply = String::new();
        for _ in 0..1024 {
            let length = self.poll();
            if length == 0 {
                continue;
            }
            let frame = text::Fragment::decode(&self.output[..length]).unwrap();
            assert_eq!(usize::from(frame.offset), reply.len());
            reply.push_str(frame.payload);
            if reply.len() == usize::from(frame.total) {
                let kind = frame.kind;
                let sequence = frame.sequence;
                assert_eq!(self.ack(sequence), Ok(0));
                return (kind, reply);
            }
        }
        panic!("no response");
    }

    fn text(&mut self, chars: &str) -> String {
        chars
            .chars()
            .map(|ch| self.action(Action::Insert, ch).1)
            .last()
            .unwrap()
    }
}

#[test]
fn kana_katakana_and_ascii_modes() {
    let mut f = Fixture::new();
    assert_eq!(f.text("konnichiha"), "こんにちは");
    assert_eq!(
        f.action(Action::Accept, '\0'),
        (text::Kind::Commit, "こんにちは".into())
    );
    assert_eq!(f.text("kan'i"), "かんい");
    assert_eq!(f.action(Action::Backspace, '\0').1, "かん");
    assert_eq!(f.action(Action::Escape, '\0').0, text::Kind::Cancel);
    f.action(Action::Katakana, '\0');
    assert_eq!(f.text("kyatto"), "キャット");
    f.action(Action::Accept, '\0');
    assert_eq!(f.text("l"), "");
    assert_eq!(
        f.action(Action::Insert, 'A'),
        (text::Kind::Commit, "A".into())
    );
    f.action(Action::Kana, '\0');
    assert_eq!(f.text("toukyou"), "とうきょう");
}

#[test]
fn okuri_and_candidate_cycles_keep_original_reading() {
    let mut f = Fixture::new();
    assert_eq!(f.text("TaBeru"), "たべる");
    assert_eq!(f.action(Action::Convert, '\0').1, "食べる");
    assert_eq!(f.action(Action::Accept, '\0').1, "食べる");
    assert_eq!(f.text("KaKu"), "かく");
    assert_eq!(f.action(Action::Convert, '\0').1, "書く");
    let reads = f.media.reads;
    assert_eq!(f.action(Action::Convert, '\0').1, "描く");
    assert_eq!(f.action(Action::Previous, '\0').1, "書く");
    assert_eq!(f.media.reads, reads);
    assert_eq!(f.action(Action::Escape, '\0').1, "かく");
    assert_eq!(f.action(Action::Escape, '\0').0, text::Kind::Cancel);
}

#[test]
fn short_busy_invalid_timeout_and_media_retirement() {
    let mut f = Fixture::new();
    f.media.short = 128;
    f.media.busy = 1;
    assert_eq!(f.text("Nihongo"), "にほんご");
    assert_eq!(f.action(Action::Convert, '\0').1, "日本語");
    f.media.attached = false;
    assert_eq!(
        f.action(Action::Accept, '\0'),
        (text::Kind::Preedit, "にほんご".into())
    );
    assert!(!f.media.opened);
    assert_eq!(
        f.action(Action::Accept, '\0'),
        (text::Kind::Commit, "にほんご".into())
    );

    for fault in 0..4 {
        let mut f = Fixture::new();
        f.text("Nihongo");
        match fault {
            0 => {
                f.media.bytes[12] ^= 1;
            }
            1 => {
                f.media.bytes.clear();
            }
            2 => {
                f.media.busy = 8;
            }
            3 => {
                f.media.short = 1;
            }
            _ => unreachable!(),
        }
        assert_eq!(f.action(Action::Convert, '\0').1, "にほんご");
        assert!(!f.media.opened);
        assert!(f.media.reads <= 64);
    }
    let mut f = Fixture::new();
    f.text("Nihongo");
    f.offer(Action::Convert, '\0').unwrap();
    f.clock += 750_000;
    assert!(f.poll() >= text::HEADER_BYTES);
    assert!(!f.media.opened);
}

#[test]
fn old_context_and_unacknowledged_commit_remain_bounded() {
    let mut f = Fixture::new();
    assert_eq!(f.text(&"a".repeat(16)), "あ".repeat(16));
    assert_eq!(f.offer(Action::Accept, '\0'), Ok(0));
    assert_eq!(f.offer(Action::Accept, '\0'), Err(BUSY));
    let n = f.poll();
    let first = text::Fragment::decode(&f.output[..n]).unwrap();
    let sequence = first.sequence;
    let data = f.output[..n].to_vec();
    assert_eq!(f.ack(sequence), Err(INVALID));
    assert!(f.poll() > text::HEADER_BYTES);
    let n = f.poll();
    assert_eq!(&f.output[..n], &data);
    assert_eq!(f.ack(sequence), Ok(0));
    assert_eq!(f.ack(sequence), Ok(0));
    assert_eq!(f.poll(), 0);
    let mut stale = f.bind;
    stale[4] ^= 3;
    assert_eq!(f.call(ime::POLL, &stale), Err(INVALID));
    f.text("Nihongo");
    f.action(Action::Convert, '\0');
    f.media.bad_close = true;
    assert_eq!(f.engine.stop(&mut f.media), Err(IO));
    let binding = f.bind;
    assert_eq!(f.call(ime::POLL, &binding), Err(BUSY));
    f.media.bad_close = false;
    assert_eq!(f.engine.stop(&mut f.media), Ok(()));
    assert_eq!(f.call(ime::OPEN, &binding), Err(INVALID));
    assert!(!f.media.opened);
}
