use littledors_sdk::{BUSY, INVALID, NO_RESOURCE, UNSUPPORTED, ime, text};

mod telex;
use telex::History;

const RECORD: usize = telex::KEYS * 3;

struct Reply {
    bytes: [u8; RECORD],
    len: usize,
    kind: text::Kind,
    offset: u16,
    sent: bool,
}

pub struct Server {
    word: History,
    active: Option<ime::Session>,
    retired: Option<ime::Session>,
    reply: Option<Reply>,
    deferred: Option<(char, bool)>,
    sequence: u32,
    acknowledged: u32,
    literal: bool,
    passed: bool,
}

const _: () = assert!(core::mem::size_of::<Server>() <= 384);

impl Server {
    pub const fn new() -> Self {
        Self {
            word: History::new(),
            active: None,
            retired: None,
            reply: None,
            deferred: None,
            sequence: 0,
            acknowledged: 0,
            literal: false,
            passed: false,
        }
    }

    fn clear(&mut self) {
        self.word = History::new();
        self.reply = None;
        self.deferred = None;
        self.literal = false;
        self.passed = false;
    }

    pub fn stop(&mut self) {
        self.retired = self.active.take().or(self.retired);
        self.clear();
    }

    fn publish(&mut self, kind: text::Kind, scalar: Option<char>) -> Result<(), i32> {
        self.sequence = self.sequence.checked_add(1).ok_or(NO_RESOURCE)?;
        let mut bytes = [0; RECORD];
        let len = match scalar {
            Some(ch) => ch.encode_utf8(&mut bytes).len(),
            None if kind == text::Kind::Cancel => 0,
            None => self.word.render(&mut bytes),
        };
        self.reply = Some(Reply {
            bytes,
            len,
            kind,
            offset: 0,
            sent: false,
        });
        if kind == text::Kind::Commit {
            self.word = History::new();
        }
        Ok(())
    }

    fn insert(&mut self, ch: char, literal: bool) -> Result<(), i32> {
        if (self.word.is_full() || !ch.is_ascii_alphabetic()) && !self.word.is_empty() {
            self.publish(text::Kind::Commit, None)?;
            self.deferred = Some((ch, literal));
        } else if ch.is_ascii_alphabetic() {
            self.word.push(ch as u8, literal);
            self.publish(text::Kind::Preedit, None)?;
        } else {
            self.publish(text::Kind::Commit, Some(ch))?;
        }
        Ok(())
    }

    fn submit(&mut self, request: &[u8]) -> Result<(), i32> {
        if self.reply.is_some() || self.deferred.is_some() || self.passed {
            return Err(BUSY);
        }
        // A separator or the first key after the limit can emit two records.
        if self.sequence > u32::MAX - 2 {
            return Err(NO_RESOURCE);
        }
        let (action, scalar, _) = ime::decode_action(request)?;
        match action {
            ime::Action::Insert => {
                let literal = core::mem::take(&mut self.literal);
                self.insert(scalar, literal)
            }
            ime::Action::Backspace if !self.word.is_empty() => {
                self.word.backspace();
                self.publish(text::Kind::Preedit, None)
            }
            ime::Action::Accept if !self.word.is_empty() => {
                self.literal = false;
                self.publish(text::Kind::Commit, None)
            }
            ime::Action::Escape => self.cancel(),
            ime::Action::LiteralNext => {
                self.literal = true;
                self.passed = true;
                Ok(())
            }
            ime::Action::Accept | ime::Action::Backspace => {
                self.passed = true;
                Ok(())
            }
            _ => Err(UNSUPPORTED),
        }
    }

    fn cancel(&mut self) -> Result<(), i32> {
        // Check before invalidating anything, including a partially sent record.
        if self.sequence == u32::MAX {
            return Err(NO_RESOURCE);
        }
        self.clear();
        self.publish(text::Kind::Cancel, None)
    }

    fn poll(&mut self, focus: u32, output: &mut [u8; 64]) -> Result<usize, i32> {
        if core::mem::take(&mut self.passed) {
            return Ok(1);
        }
        if self.reply.is_none()
            && let Some((ch, literal)) = self.deferred.take()
        {
            self.insert(ch, literal)?;
        }
        let Some(reply) = &mut self.reply else {
            return Ok(0);
        };
        let value = core::str::from_utf8(&reply.bytes[..reply.len]).map_err(|_| INVALID)?;
        let len = text::encode_at_end(
            reply.kind,
            focus,
            self.sequence,
            value,
            reply.offset,
            output,
        )
        .map_err(|_| INVALID)?;
        reply.offset += (len - text::HEADER_BYTES) as u16;
        if usize::from(reply.offset) == reply.len {
            reply.sent = true;
            reply.offset = 0;
        }
        Ok(len)
    }

    pub fn request(
        &mut self,
        op: u32,
        request: &[u8],
        output: &mut [u8; 64],
    ) -> Result<usize, i32> {
        if op == ime::ENGINE_CAPS && request.is_empty() {
            const MASK: u32 = (1 << 1) | (1 << 2) | (1 << 8) | (1 << 9) | (1 << 12);
            output[..16].copy_from_slice(&[
                1,
                0,
                64,
                0,
                b'I',
                b'M',
                b'V',
                b'I',
                MASK as u8,
                (MASK >> 8) as u8,
                0,
                0,
                RECORD as u8,
                0,
                0,
                0,
            ]);
            return Ok(16);
        }
        let session = ime::session(request)?;
        if op == ime::OPEN && request.len() == 12 {
            if self.active.is_some()
                || self.retired.is_some_and(|old| {
                    session.generation < old.generation
                        || session.generation == old.generation && session.id <= old.id
                })
            {
                return Err(INVALID);
            }
            self.active = Some(session);
            self.sequence = 0;
            self.acknowledged = 0;
            return Ok(0);
        }
        if self.active != Some(session) {
            return Err(INVALID);
        }
        match (op, request.len()) {
            (ime::SUBMIT, 20) => self.submit(request).map(|_| 0),
            (ime::POLL, 12) => self.poll(session.focus, output),
            (ime::ACK, 16) => {
                let seq = u32::from_le_bytes(request[12..].try_into().unwrap());
                if seq == 0 {
                    return Err(INVALID);
                }
                if seq != self.acknowledged {
                    if seq != self.sequence || !self.reply.as_ref().is_some_and(|r| r.sent) {
                        return Err(INVALID);
                    }
                    self.reply = None;
                    self.acknowledged = seq;
                }
                Ok(0)
            }
            (ime::CLOSE, 12) => {
                self.stop();
                Ok(0)
            }
            (ime::CANCEL, 12) => self.cancel().map(|_| 0),
            (ime::CANDIDATE_POSITION, 12) => Ok(0),
            (ime::SUBMIT | ime::POLL | ime::ACK | ime::CLOSE | ime::CANCEL | ime::OPEN, _) => {
                Err(INVALID)
            }
            _ => Err(UNSUPPORTED),
        }
    }
}
