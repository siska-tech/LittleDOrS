use super::{Editor, Error, checked_text, copy, is_boundary};

pub const VERSION: [u8; 2] = [1, 0];
pub const HEADER_BYTES: usize = 20;
pub const FRAME_BYTES: usize = 64;
pub const TEXT_BYTES: usize = 96;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Kind {
    Commit = 1,
    Preedit = 2,
    Cancel = 3,
}

impl TryFrom<u8> for Kind {
    type Error = Error;

    fn try_from(value: u8) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::Commit),
            2 => Ok(Self::Preedit),
            3 => Ok(Self::Cancel),
            _ => Err(Error::Invalid),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fragment<'a> {
    pub kind: Kind,
    pub focus: u32,
    pub sequence: u32,
    pub total: u16,
    pub offset: u16,
    pub caret: u16,
    pub payload: &'a str,
}

impl<'a> Fragment<'a> {
    pub fn decode(frame: &'a [u8]) -> Result<Self, Error> {
        let (header, bytes) = frame
            .split_first_chunk::<HEADER_BYTES>()
            .ok_or(Error::Invalid)?;
        if frame.len() > FRAME_BYTES
            || header[0] != VERSION[0]
            || header[1] != VERSION[1]
            || header[3] != 0
            || usize::from(u16::from_le_bytes([header[16], header[17]])) != bytes.len()
        {
            return Err(Error::Invalid);
        }
        let fragment = Self {
            kind: header[2].try_into()?,
            focus: u32::from_le_bytes([header[4], header[5], header[6], header[7]]),
            sequence: u32::from_le_bytes([header[8], header[9], header[10], header[11]]),
            total: u16::from_le_bytes([header[12], header[13]]),
            offset: u16::from_le_bytes([header[14], header[15]]),
            caret: u16::from_le_bytes([header[18], header[19]]),
            payload: checked_text(bytes)?,
        };
        if !fragment.valid() {
            return Err(Error::Invalid);
        }
        Ok(fragment)
    }

    fn valid(&self) -> bool {
        self.focus != 0
            && self.sequence != 0
            && usize::from(self.total) <= TEXT_BYTES
            && self.end() <= usize::from(self.total)
            && (self.total == 0 || !self.payload.is_empty())
            && (self.kind != Kind::Cancel || self.total == 0)
            && (self.kind != Kind::Preedit && self.caret == 0
                || self.kind == Kind::Preedit && self.caret <= self.total)
    }

    fn end(&self) -> usize {
        usize::from(self.offset) + self.payload.len()
    }
}

/// Encode the next scalar-aligned fragment. Use offset zero for an empty record.
/// The receiver validates the caret after reconstructing all fragments.
pub fn encode(
    kind: Kind,
    focus: u32,
    sequence: u32,
    text: &str,
    caret: u16,
    offset: u16,
    out: &mut [u8; FRAME_BYTES],
) -> Result<usize, Error> {
    if text.len() > TEXT_BYTES || kind == Kind::Preedit && !is_boundary(text, usize::from(caret)) {
        return Err(Error::Invalid);
    }
    encode_record(kind, focus, sequence, text, caret, offset, out)
}

/// Encode the same Text ABI record with the caret at the end of preedit.
pub fn encode_at_end(
    kind: Kind,
    focus: u32,
    sequence: u32,
    text: &str,
    offset: u16,
    out: &mut [u8; FRAME_BYTES],
) -> Result<usize, Error> {
    let caret = if kind == Kind::Preedit {
        text.len() as u16
    } else {
        0
    };
    encode_record(kind, focus, sequence, text, caret, offset, out)
}

fn encode_record(
    kind: Kind,
    focus: u32,
    sequence: u32,
    text: &str,
    caret: u16,
    offset: u16,
    out: &mut [u8; FRAME_BYTES],
) -> Result<usize, Error> {
    if text.len() > TEXT_BYTES
        || !text.is_char_boundary(usize::from(offset))
        || !text.chars().all(super::permitted)
    {
        return Err(Error::Invalid);
    }
    let mut end = (usize::from(offset) + FRAME_BYTES - HEADER_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let fragment = Fragment {
        kind,
        focus,
        sequence,
        total: text.len() as u16,
        offset,
        caret,
        payload: text.get(usize::from(offset)..end).ok_or(Error::Invalid)?,
    };
    if !fragment.valid() {
        return Err(Error::Invalid);
    }
    let len = fragment.payload.len();
    let (header, payload) = out
        .split_first_chunk_mut::<HEADER_BYTES>()
        .ok_or(Error::Invalid)?;
    let [f0, f1, f2, f3] = focus.to_le_bytes();
    let [s0, s1, s2, s3] = sequence.to_le_bytes();
    *header = [
        VERSION[0],
        VERSION[1],
        kind as u8,
        0,
        f0,
        f1,
        f2,
        f3,
        s0,
        s1,
        s2,
        s3,
        fragment.total as u8,
        0,
        offset as u8,
        0,
        len as u8,
        0,
        caret as u8,
        0,
    ];
    copy(payload, fragment.payload.as_bytes());
    Ok(20 + len)
}

/// Authenticated transport binding, carried alongside the Text ABI frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Session {
    pub focus: u32,
    pub generation: u32,
    pub id: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Receive {
    More,
    /// The logical record was applied, or was already applied. Send this ACK.
    Ack(u32),
}

/// One receiver, one incomplete record, and one visible preedit. Confirmation
/// follows only a successful, whole-record update of the editor and preedit.
pub struct Receiver {
    session: Session,
    applied: u32,
    cancelled: u32,
    sequence: u32,
    kind: Kind,
    total: u8,
    received: u8,
    caret: u8,
    pending: [u8; TEXT_BYTES],
    preedit: [u8; TEXT_BYTES],
    preedit_len: u8,
    preedit_caret: u8,
}

impl Receiver {
    pub const fn new(session: Session) -> Self {
        Self {
            session,
            applied: 0,
            cancelled: 0,
            sequence: 0,
            kind: Kind::Cancel,
            total: 0,
            received: 0,
            caret: 0,
            pending: [0; TEXT_BYTES],
            preedit: [0; TEXT_BYTES],
            preedit_len: 0,
            preedit_caret: 0,
        }
    }

    /// Start a newly authenticated session, preserving watermarks on a rebind
    /// to the same session.
    pub fn bind(&mut self, session: Session) {
        if self.session != session {
            self.session = session;
            self.applied = 0;
            self.cancelled = 0;
            self.discard_partial();
            self.clear_preedit();
        }
    }

    /// Cancel visible and incomplete input. The transport supplies the highest
    /// issued sequence it cancelled, including replies not yet delivered.
    pub fn cancel_through(&mut self, sequence: u32) {
        self.cancelled = self.cancelled.max(sequence).max(self.sequence);
        self.discard_partial();
        self.clear_preedit();
    }

    fn clear_preedit(&mut self) {
        self.preedit_len = 0;
        self.preedit_caret = 0;
    }

    fn discard_partial(&mut self) {
        self.sequence = 0;
        self.received = 0;
    }

    pub fn preedit(&self) -> (&str, usize) {
        // The stored prefix was copied from a complete validated record.
        let text = unsafe {
            core::str::from_utf8_unchecked(
                self.preedit.get_unchecked(..usize::from(self.preedit_len)),
            )
        };
        (text, usize::from(self.preedit_caret))
    }

    pub fn push(
        &mut self,
        session: Session,
        frame: &[u8],
        editor: &mut Editor<'_>,
    ) -> Result<Receive, Error> {
        let result = self.accept(session, frame, |kind, text, _| {
            if kind == Kind::Commit {
                editor.replace_valid(editor.cursor(), editor.cursor(), text)?;
            }
            Ok(())
        });
        if result.is_err() {
            self.discard_partial();
        }
        result
    }

    /// Publish one complete logical record to a caller-owned sink. Capacity
    /// errors withhold the ACK and keep earlier fragments for a final-fragment retry.
    pub fn push_with(
        &mut self,
        session: Session,
        frame: &[u8],
        apply: impl FnOnce(Kind, &str, usize) -> Result<(), Error>,
    ) -> Result<Receive, Error> {
        let result = self.accept(session, frame, apply);
        if result.is_err() && result != Err(Error::Capacity) {
            self.discard_partial();
        }
        result
    }

    fn accept(
        &mut self,
        session: Session,
        frame: &[u8],
        apply: impl FnOnce(Kind, &str, usize) -> Result<(), Error>,
    ) -> Result<Receive, Error> {
        let fragment = Fragment::decode(frame)?;
        if self.session != session
            || session.id == 0
            || session.generation == 0
            || fragment.focus != session.focus
            || fragment.sequence <= self.cancelled
        {
            return Err(Error::Stale);
        }
        if fragment.sequence <= self.applied {
            if fragment.sequence != self.applied {
                return Err(Error::Stale);
            }
            return if fragment.end() == usize::from(fragment.total) {
                Ok(Receive::Ack(fragment.sequence))
            } else {
                Ok(Receive::More)
            };
        }
        if fragment.kind == Kind::Cancel {
            if fragment.sequence < self.sequence {
                return Err(Error::Stale);
            }
            apply(Kind::Cancel, "", 0)?;
            self.discard_partial();
            self.clear_preedit();
            self.applied = fragment.sequence;
            return Ok(Receive::Ack(self.applied));
        }
        if self.sequence == 0 && fragment.offset == 0 {
            self.sequence = fragment.sequence;
            self.kind = fragment.kind;
            self.total = fragment.total as u8;
            self.caret = fragment.caret as u8;
        }
        if fragment.sequence != self.sequence
            || fragment.kind != self.kind
            || fragment.offset != u16::from(self.received)
            || fragment.total != u16::from(self.total)
            || fragment.caret != u16::from(self.caret)
        {
            return Err(Error::Sequence);
        }
        let end = fragment.end();
        copy(
            self.pending
                .get_mut(usize::from(self.received)..)
                .ok_or(Error::Invalid)?,
            fragment.payload.as_bytes(),
        );
        if end != usize::from(self.total) {
            self.received = end as u8;
            return Ok(Receive::More);
        }

        // Each fragment ends on a scalar boundary and was separately validated.
        let text = unsafe {
            core::str::from_utf8_unchecked(self.pending.get(..end).ok_or(Error::Invalid)?)
        };
        if self.kind == Kind::Preedit && !is_boundary(text, usize::from(self.caret)) {
            return Err(Error::Invalid);
        }
        apply(self.kind, text, usize::from(self.caret))?;
        match self.kind {
            Kind::Commit => self.clear_preedit(),
            Kind::Preedit => {
                copy(&mut self.preedit, text.as_bytes());
                self.preedit_len = self.total;
                self.preedit_caret = self.caret;
            }
            Kind::Cancel => return Err(Error::Invalid),
        }
        self.applied = fragment.sequence;
        self.discard_partial();
        Ok(Receive::Ack(self.applied))
    }
}
