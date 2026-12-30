use littledors_sdk::{INVALID, ime, input::Action as Key, text};

pub(super) struct Recovery {
    bytes: [u8; text::TEXT_BYTES],
    pub(super) len: usize,
    committed: [u8; text::TEXT_BYTES],
    prefix: Option<(u32, usize)>,
    caret: usize,
    pub(super) pending: Option<(ime::Action, char)>,
    pub(super) capture: bool,
    pub(super) active: bool,
}

impl Recovery {
    pub(super) const fn new() -> Self {
        Self {
            bytes: [0; text::TEXT_BYTES],
            len: 0,
            committed: [0; text::TEXT_BYTES],
            prefix: None,
            caret: 0,
            pending: None,
            capture: false,
            active: false,
        }
    }

    fn accept(&mut self, reading: &str, caret: usize) {
        self.bytes[..reading.len()].copy_from_slice(reading.as_bytes());
        self.len = reading.len();
        self.caret = caret;
        self.pending = None;
        self.capture = false;
    }

    pub(super) fn reading(&self) -> Result<&str, i32> {
        core::str::from_utf8(&self.bytes[..self.len]).map_err(|_| INVALID)
    }

    pub(super) fn edit(&mut self, key: Key) -> Result<bool, i32> {
        let mut editor =
            text::Editor::resume(&mut self.bytes, self.len, self.caret).map_err(|_| INVALID)?;
        match key {
            Key::Character(c) => {
                let _ = editor.insert(c.encode_utf8(&mut [0; 4]));
            }
            Key::Backspace => editor.backspace(),
            Key::Delete => editor.delete(),
            Key::Left => editor.left(),
            Key::Right => editor.right(),
            Key::Escape => {
                *self = Self::new();
                return Ok(true);
            }
            _ => return Ok(false),
        }
        self.len = editor.text().len();
        self.caret = editor.cursor();
        Ok(true)
    }

    pub(super) fn awaiting_suffix(&self) -> bool {
        self.prefix.is_some()
    }

    pub(super) fn discard_prefix(&mut self) {
        self.prefix = None;
    }

    pub(super) fn receive(
        &mut self,
        receiver: &mut text::Receiver,
        session: ime::Session,
        frame: &[u8],
        editor: &mut text::Editor<'_>,
        partial: bool,
    ) -> Result<text::Receive, text::Error> {
        let sequence = text::Fragment::decode(frame)?.sequence;
        receiver.push_with(session, frame, |kind, reading, caret| {
            if kind == text::Kind::Cancel {
                *self = Self::new();
                return Ok(());
            }
            if let Some((previous, len)) = self.prefix {
                if kind != text::Kind::Preedit
                    || previous.checked_add(1) != Some(sequence)
                    || reading.is_empty()
                {
                    return Err(text::Error::Sequence);
                }
                // Publish the prefix and replacement recovery reading in this turn.
                let committed = core::str::from_utf8(&self.committed[..len])
                    .map_err(|_| text::Error::Invalid)?;
                editor.insert(committed)?;
                self.accept(reading, caret);
                self.discard_prefix();
            } else {
                match kind {
                    text::Kind::Commit if partial => {
                        if editor.text().len() + reading.len() > text::LINE_BYTES {
                            return Err(text::Error::Capacity);
                        }
                        // The wire ACK asks the engine for its raw suffix. Until it
                        // arrives, Direct recovery still owns the whole raw reading.
                        self.committed[..reading.len()].copy_from_slice(reading.as_bytes());
                        self.prefix = Some((sequence, reading.len()));
                    }
                    text::Kind::Commit => {
                        editor.insert(reading)?;
                        *self = Self::new();
                    }
                    text::Kind::Preedit if partial => return Err(text::Error::Sequence),
                    text::Kind::Preedit if self.capture => self.accept(reading, caret),
                    _ => {}
                }
            }
            Ok(())
        })
    }
}
