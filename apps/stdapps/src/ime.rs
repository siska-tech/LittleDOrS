//! Common input adapter for the existing LittleIME services (APP-14).
//!
//! This is the foreground IME 1.0 exchange of the existing command-line
//! editor (`sdk/template/src/bin/i18n_demo.rs`, the Stage 4D `editor.xap`)
//! taken out of its 256 B line, so that any standard app can own its text.
//! No IME is implemented here: the engines are the existing `imejp.xsv`,
//! `imejp-sd.xsv` (LDJ1 / CLP1 dictionaries) and `imevi.xsv` behind the
//! Core's foreground supervisor (`ime_product.rs`).
//!
//! * One supervisor exchange per [`Ime::turn`]. A queued request answers
//!   `BUSY` until the service has run, and the same request is sent again
//!   on the next turn (the mailbox contract of the supervisor).
//! * Keys typed while an exchange is in flight, or while the engine starts,
//!   wait in a fixed queue of [`QUEUE`] keys and are used in order. A key is
//!   never lost in silence: when the queue is full the app is told
//!   ([`Ime::take_refused`]), and nothing more is taken until the queue is
//!   empty, so what does arrive is what was typed up to one point.
//! * Commits arrive as Text ABI records through the SDK
//!   [`text::Receiver`]; a whole record is copied to a [`PREEDIT_MAX`]-byte
//!   buffer and taken by the app with [`Ime::take_commit`] in the same turn.
//!   A commit larger than the room the app reports is refused, and the
//!   composition is cancelled: the document is never half-written.
//! * When an SD-backed composition fails (dictionary removed or
//!   unreadable, service restarted), the raw reading is kept and edited
//!   locally, exactly like the command line's recovery: Enter inserts it,
//!   Esc drops it.
use crate::sys::System;
use crate::ui::Key;
use littledors_sdk::ime::{self as w, Action, EngineExtensions, ExtensionAction};
use littledors_sdk::text::{self, Kind, Receive, Receiver, Session};
use littledors_sdk::{BUSY, DEPENDENCY, INVALID, IO, NO_RESOURCE, NOT_FOUND, UNSUPPORTED};

/// Largest preedit and largest single commit (Text ABI record limit).
pub const PREEDIT_MAX: usize = text::TEXT_BYTES;
/// Keys held while an exchange is in flight or the engine starts. A held key
/// repeats 20 times a second, and the SD engine needs up to 2.7 s.
pub const QUEUE: usize = 64;

/// The queue. One slot more than [`QUEUE`], so that a key can always go back.
struct Keys {
    slots: [u32; QUEUE + 1],
    head: u8,
    len: u8,
    /// It was full: closed until it is empty.
    closed: bool,
    refused: bool,
}

const NAMED: [Key; 13] = [
    Key::Enter,
    Key::Esc,
    Key::Tab,
    Key::Backspace,
    Key::Delete,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
];

impl Keys {
    const fn new() -> Self {
        Self { slots: [0; QUEUE + 1], head: 0, len: 0, closed: false, refused: false }
    }

    fn pack(key: Key) -> u32 {
        match key {
            Key::Char(c) => c as u32,
            Key::Ctrl(c) => 1 << 24 | c as u32,
            Key::F(n) => 2 << 24 | u32::from(n),
            key => 3 << 24 | NAMED.iter().position(|&k| k == key).unwrap_or(0) as u32,
        }
    }

    fn unpack(word: u32) -> Key {
        let c = char::from_u32(word & 0xff_ffff).unwrap_or(' ');
        match word >> 24 {
            0 => Key::Char(c),
            1 => Key::Ctrl(c),
            2 => Key::F(word as u8),
            _ => NAMED[usize::from(word as u8) % NAMED.len()],
        }
    }

    fn push(&mut self, key: Key) {
        if self.closed || usize::from(self.len) >= QUEUE {
            self.closed = true;
            self.refused = true;
            return;
        }
        self.slots[(usize::from(self.head) + usize::from(self.len)) % (QUEUE + 1)] = Self::pack(key);
        self.len += 1;
    }

    /// A key taken a moment ago goes back to the front.
    fn push_front(&mut self, key: Key) {
        debug_assert!(usize::from(self.len) <= QUEUE);
        self.head = ((usize::from(self.head) + QUEUE) % (QUEUE + 1)) as u8;
        self.slots[usize::from(self.head)] = Self::pack(key);
        self.len += 1;
    }

    fn pop(&mut self) -> Option<Key> {
        if self.len == 0 {
            return None;
        }
        let key = Self::unpack(self.slots[usize::from(self.head)]);
        self.head = ((usize::from(self.head) + 1) % (QUEUE + 1)) as u8;
        self.len -= 1;
        self.closed &= self.len != 0;
        Some(key)
    }
}

const EMPTY: Session = Session { focus: 0, generation: 0, id: 0 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Direct,
    Hiragana,
    Katakana,
    Telex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Task {
    Initial,
    Status,
    Select(u32),
    Probe,
    Open,
    Submit(Action, char),
    Extend(ExtensionAction),
    Poll,
    Ack(u32),
    Cancel,
    Retire,
    Position,
    /// Let the engine verify more of its dictionary while nothing is typed.
    Verify,
    Idle,
    /// No IME service answers on this Core: direct input only.
    Off,
}

/// Quiet time after a key or an answer before the engine goes on verifying,
/// once it can convert.
const REST_MS: u64 = 40;
/// The same while it cannot convert yet: just enough to draw the letter.
const DRAW_MS: u64 = 8;
/// Under keys that leave no quiet time the verification still gets one step
/// in this time, so that it ends whatever is typed.
const STARVED_MS: u64 = 50;

/// What one turn did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    /// The preedit, mode or candidate position changed: redraw the strip.
    pub changed: bool,
    /// A commit is waiting in [`Ime::take_commit`].
    pub commit: bool,
    /// A key the IME did not take; the app handles it as typed.
    pub pass: Option<Key>,
    /// A mode key asked for an engine that is not there, or the engine
    /// stopped while in use: tell the user. (The silent start-up probe on
    /// a Core without the IME product does not set it.)
    pub refused: bool,
    /// The reading has no room for this key: it was not taken.
    pub full: bool,
    /// The engine turned this command down; the conversion is as before.
    pub declined: Option<ExtensionAction>,
}

/// Local copy of an SD-backed reading (port of `ime_demo/recovery.rs`).
struct Recovery {
    bytes: [u8; PREEDIT_MAX],
    len: usize,
    committed: [u8; PREEDIT_MAX],
    prefix: Option<(u32, usize)>,
    caret: usize,
    pending: Option<(Action, char)>,
    capture: bool,
    active: bool,
}

impl Recovery {
    const fn new() -> Self {
        Self {
            bytes: [0; PREEDIT_MAX],
            len: 0,
            committed: [0; PREEDIT_MAX],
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

    fn reading(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    /// Edit the reading as plain text (the engine is gone). False if it is full.
    fn edit(&mut self, key: Key) -> bool {
        let mut editor = match text::Editor::resume(&mut self.bytes, self.len, self.caret) {
            Ok(editor) => editor,
            Err(_) => return false,
        };
        let mut fits = true;
        match key {
            Key::Char(c) => fits = editor.insert(c.encode_utf8(&mut [0; 4])).is_ok(),
            Key::Backspace => editor.backspace(),
            Key::Delete => editor.delete(),
            Key::Left => editor.left(),
            Key::Right => editor.right(),
            _ => return true,
        }
        self.len = editor.text().len();
        self.caret = editor.cursor();
        fits
    }
}

pub struct Ime {
    task: Task,
    engine: u32,
    session: Session,
    receiver: Receiver,
    ext: Option<EngineExtensions>,
    acknowledged: u32,
    partial: bool,
    converting: bool,
    position: Option<(u8, u8)>,
    /// Bytes of the shown text that are being converted.
    focus: Option<(u8, u8)>,
    /// The engine does not know `extension_focus`.
    no_focus: bool,
    /// The engine still verifies its dictionary and needs turns for it.
    verifying: bool,
    /// It can convert already.
    usable: bool,
    /// The verification keeps out of the way of keys and drawing until then.
    rest_at_ms: u64,
    /// When the verification had its last step.
    stepped_ms: u64,
    mode: Mode,
    recovery: Recovery,
    /// The key behind the last SUBMIT, for an engine pass-through.
    submitted: Option<Key>,
    keys: Keys,
    /// The engine being started, until it is open.
    starting: u32,
    /// A mode key is waiting for the composition to be committed.
    leaving: bool,
    busy_since_ms: Option<u64>,
    out: [u8; PREEDIT_MAX],
    out_len: usize,
    /// Last error the supervisor returned (shown by the app as a notice).
    pub failure: Option<i32>,
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

impl Default for Ime {
    fn default() -> Self {
        Self::new()
    }
}

impl Ime {
    pub const fn new() -> Self {
        Self {
            task: Task::Initial,
            engine: 0,
            session: EMPTY,
            receiver: Receiver::new(EMPTY),
            ext: None,
            acknowledged: 0,
            partial: false,
            converting: false,
            position: None,
            focus: None,
            no_focus: false,
            verifying: false,
            usable: false,
            rest_at_ms: 0,
            stepped_ms: 0,
            mode: Mode::Direct,
            recovery: Recovery::new(),
            submitted: None,
            keys: Keys::new(),
            starting: 0,
            leaving: false,
            busy_since_ms: None,
            out: [0; PREEDIT_MAX],
            out_len: 0,
            failure: None,
        }
    }

    // ------------------------------------------------------------ state ----

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// No IME service answered: the app is in direct input only.
    pub fn unavailable(&self) -> bool {
        self.task == Task::Off
    }

    /// Text not yet in the document and its caret (bytes).
    pub fn preedit(&self) -> (&str, usize) {
        if self.recovery.active {
            (self.recovery.reading(), self.recovery.caret)
        } else {
            self.receiver.preedit()
        }
    }

    /// A conversion is shown: `(selected, count)`, 1-based.
    pub fn position(&self) -> Option<(u8, u8)> {
        self.position
    }

    /// A conversion is shown, also when it looks like the reading: the bytes
    /// of `preedit` the next candidate key changes (one clause, or all).
    pub fn focus(&self) -> Option<(usize, usize)> {
        let text = self.preedit().0;
        self.focus
            .filter(|_| !self.recovery.active)
            .map(|(a, b)| (usize::from(a), usize::from(b)))
            .filter(|&(a, b)| a < b && text.get(a..b).is_some())
    }

    /// The reading is held locally after an SD dictionary failure.
    pub fn recovering(&self) -> bool {
        self.recovery.active
    }

    /// Something is on screen that is not in the document.
    pub fn composing(&self) -> bool {
        !self.preedit().0.is_empty()
    }

    /// The app must keep calling [`Ime::turn`].
    pub fn busy(&self) -> bool {
        !matches!(self.task, Task::Idle | Task::Off) || self.keys.len != 0 || self.verifying
    }

    /// Keys still waiting for their turn.
    pub fn queued(&self) -> usize {
        usize::from(self.keys.len)
    }

    /// Keys were refused since the last call: tell the user.
    pub fn take_refused(&mut self) -> bool {
        core::mem::take(&mut self.keys.refused)
    }

    /// Queue a key behind the ones already waiting.
    pub fn hold(&mut self, key: Key) {
        self.keys.push(key);
    }

    /// The oldest waiting key, for a prompt that opened in front of the text.
    pub fn next_key(&mut self) -> Option<Key> {
        self.keys.pop()
    }

    /// Forget the waiting keys. True if there were any.
    pub fn drop_keys(&mut self) -> bool {
        let any = self.keys.len != 0;
        self.keys = Keys::new();
        any
    }

    /// Another document: ask the supervisor again, keep the waiting keys.
    pub fn restart(&mut self) {
        let keys = core::mem::replace(&mut self.keys, Keys::new());
        *self = Self::new();
        self.keys = keys;
    }

    fn starting(&self) -> u32 {
        match self.task {
            Task::Select(engine) => engine,
            Task::Probe | Task::Open => self.engine,
            _ => self.starting,
        }
    }

    pub fn take_commit(&mut self) -> &str {
        let n = core::mem::take(&mut self.out_len);
        core::str::from_utf8(&self.out[..n]).unwrap_or("")
    }

    /// The app is leaving: forget the session. The supervisor retires the
    /// engine when the app's input focus is released.
    pub fn stop(&mut self) {
        *self = Self::new();
        self.task = Task::Idle;
    }

    fn direct(&mut self) {
        self.session = EMPTY;
        self.engine = 0;
        self.starting = 0;
        self.leaving = false;
        self.ext = None;
        self.acknowledged = 0;
        self.partial = false;
        self.converting = false;
        self.receiver.bind(EMPTY);
        self.mode = Mode::Direct;
        self.position = None;
        self.focus = None;
        self.no_focus = false;
        self.verifying = false;
        self.usable = false;
        self.rest_at_ms = 0;
        self.submitted = None;
    }

    fn sd(&self) -> bool {
        self.ext.is_some_and(|e| e.supports(EngineExtensions::SD_BACKED))
    }

    fn jp(&self) -> bool {
        self.engine == w::JP_SERVICE
    }

    // ------------------------------------------------------------- keys ----

    /// Offer a key. `Some(key)` goes straight to the app; `None` means the
    /// IME holds it (it may come back later as [`Turn::pass`]).
    pub fn key(&mut self, key: Key) -> Option<Key> {
        let toggle = matches!(key, Key::Ctrl(' ') | Key::Ctrl('v'));
        if self.task == Task::Off && !toggle {
            return Some(key);
        }
        // Direct input, nothing pending: the app types as before.
        if self.engine == 0 && !self.recovery.active && !self.busy() && !toggle {
            return Some(key);
        }
        // A mode key while the engine starts and nothing was typed for it yet:
        // turn round at once. After typed letters it waits for its turn, so
        // they are still read in the mode they were typed in.
        let starting = self.starting();
        if toggle && starting != 0 && self.keys.len == 0 {
            let off = key == Key::Ctrl(' ') || starting == w::VI_SERVICE;
            self.task = Task::Select(if off { 0 } else { w::VI_SERVICE });
            return None;
        }
        self.keys.push(key);
        None
    }

    /// The reading held after an SD failure goes into the document, if it fits.
    fn commit_recovery(&mut self, room: usize, t: &mut Turn) -> bool {
        let reading = self.recovery.reading();
        if reading.len() > room {
            return false;
        }
        self.out[..reading.len()].copy_from_slice(reading.as_bytes());
        self.out_len = reading.len();
        t.commit = self.out_len != 0;
        t.changed = true;
        self.recovery = Recovery::new();
        true
    }

    /// Route one key at an idle moment (port of i18n_demo `key`).
    fn route(&mut self, key: Key, room: usize, t: &mut Turn) {
        // Mode keys of the existing command line: Ctrl+Space toggles
        // Japanese, Ctrl+V selects Vietnamese Telex (Ctrl+Space leaves it).
        let select = match key {
            Key::Ctrl(' ') => Some(if self.engine == 0 { w::JP_SERVICE } else { 0 }),
            Key::Ctrl('v') if self.engine != w::VI_SERVICE => Some(w::VI_SERVICE),
            Key::Ctrl('v') => Some(0),
            _ => None,
        };
        if let Some(engine) = select {
            // What is being composed is typed text: it enters the document
            // before the engine that holds it goes away.
            if self.recovery.active {
                if !self.commit_recovery(room, t) {
                    t.refused = true;
                    return;
                }
            } else if !self.receiver.preedit().0.is_empty() && !self.leaving {
                self.leaving = true;
                self.keys.push_front(key);
                self.converting = false;
                self.submitted = None;
                self.task = Task::Submit(Action::Accept, '\0');
                return;
            }
            self.leaving = false;
            if engine != self.engine {
                self.task = Task::Select(engine);
            }
            return;
        }
        if self.recovery.active {
            match key {
                Key::Enter => {
                    self.commit_recovery(room, t);
                }
                Key::Esc => self.recovery = Recovery::new(),
                k => t.full = !self.recovery.edit(k),
            }
            t.changed = true;
            return;
        }
        if self.engine == 0 {
            t.pass = Some(key);
            return;
        }
        let empty = self.receiver.preedit().0.is_empty();
        if !empty
            && let Some(action) = extension_key(key, self.converting)
            && self.ext.is_some_and(|caps| caps.supports(action.feature()))
        {
            self.task = Task::Extend(action);
            return;
        }
        let jp = self.jp();
        if empty {
            // Nothing composed: editing and app keys stay with the app. A
            // space types a space (there is nothing to convert).
            let kana_toggle = jp && key == Key::Ctrl('t');
            if !kana_toggle && !matches!(key, Key::Char(c) if c != ' ' || !jp) {
                t.pass = Some(key);
                return;
            }
        }
        let (op, scalar) = match key {
            Key::Char(' ') if jp => (Action::Convert, '\0'),
            Key::Char(_) if jp && self.converting => {
                // Built-in imejp.xsv refuses Action::Insert with Err(BUSY) while
                // a conversion candidate is active. Auto-commit the active
                // candidate first and replay this character as the next reading.
                self.keys.push_front(key);
                self.converting = false;
                self.submitted = None;
                self.task = Task::Submit(Action::Accept, '\0');
                return;
            }
            // The next kana would not fit the reading: refuse the letter in
            // sight. (Letters that already began a kana may finish it.)
            Key::Char(_)
                if jp
                    && self.receiver.preedit().0.len() + 3 > PREEDIT_MAX
                    && !self.receiver.preedit().0.ends_with(|c: char| c.is_ascii_alphabetic()) =>
            {
                t.full = true;
                return;
            }
            Key::Char(c) => (Action::Insert, c),
            Key::Backspace => (Action::Backspace, '\0'),
            Key::Esc => (Action::Escape, '\0'),
            Key::Enter => (Action::Accept, '\0'),
            Key::Ctrl('t') if jp && empty && self.mode == Mode::Katakana => (Action::Kana, '\0'),
            Key::F(4) | Key::Ctrl('t') if jp => (Action::Katakana, '\0'),
            Key::F(5) | Key::Ctrl('g') if jp => (Action::Kana, '\0'),
            Key::F(6) | Key::Up if jp => (Action::Previous, '\0'),
            Key::Down if jp => (Action::Convert, '\0'),
            // App commands (save, find, quit...) still reach the app; the
            // composition stays on screen. Cursor keys are held back so the
            // insertion point does not move under the preedit.
            Key::Ctrl(_) | Key::F(_) => {
                t.pass = Some(key);
                return;
            }
            _ => return,
        };
        self.converting = matches!(op, Action::Convert | Action::Previous);
        self.submitted = Some(key);
        self.task = Task::Submit(op, scalar);
    }

    // ------------------------------------------------------------ turns ----

    /// One step of the exchange. `room` is the number of bytes the app can
    /// still insert at its cursor.
    pub fn turn(&mut self, sys: &mut dyn System, room: usize) -> Turn {
        let mut t = Turn::default();
        let focus = sys.focus();
        if focus == 0 && self.task != Task::Off {
            // No input focus to bind an engine to: direct input only.
            self.task = Task::Off;
            t.changed = true;
        }
        if self.task == Task::Off {
            // Keys queued before the service failed go back in order; a mode
            // key asks the supervisor again.
            match self.next_key() {
                Some(Key::Ctrl(' ') | Key::Ctrl('v')) if focus != 0 => {
                    self.failure = None;
                    self.task = Task::Status;
                    t.changed = true;
                }
                Some(Key::Ctrl(' ') | Key::Ctrl('v')) => {
                    t.changed = true;
                    t.refused = true;
                }
                key => t.pass = key,
            }
            return t;
        }
        let resting = matches!(self.task, Task::Verify | Task::Idle) && self.keys.len == 0;
        let result = self.step(sys, focus, room, &mut t);
        if !resting && self.verifying {
            self.rest_at_ms = sys.now_ms() + if self.usable { REST_MS } else { DRAW_MS };
        }
        match result {
            Ok(()) => {
                self.busy_since_ms = None;
            }
            Err(BUSY) => {
                // Only guard Task::Submit(Action::Insert, _) with a wall-clock
                // timeout (1500 ms). Select/Probe/Open/Poll legitimately return
                // BUSY for hundreds of milliseconds while loading SD dictionaries.
                if let Task::Submit(Action::Insert, c) = self.task
                    && self.jp()
                {
                    let now = sys.now_ms();
                    let since = *self.busy_since_ms.get_or_insert(now);
                    if now.saturating_sub(since) >= 1500 {
                        self.busy_since_ms = None;
                        self.keys.push_front(Key::Char(c));
                        self.converting = false;
                        self.submitted = None;
                        self.task = Task::Submit(Action::Accept, '\0');
                        t.changed = true;
                    }
                } else {
                    self.busy_since_ms = None;
                }
            }
            Err(NO_RESOURCE) if matches!(self.task, Task::Submit(..) | Task::Extend(_)) => {
                // The engine has no room for this key or this conversion. It
                // keeps the composition, and so does the app.
                self.failure = Some(NO_RESOURCE);
                self.recovery.pending = None;
                self.recovery.capture = false;
                self.submitted = None;
                self.converting = self.position.is_some();
                self.task = Task::Idle;
                t.changed = true;
                t.full = true;
            }
            Err(e) if self.sd() => {
                // Whatever the reason, what was typed is still here.
                self.failure = Some(e);
                self.recover_sd(&mut t);
            }
            Err(e) if self.recovery.active => {
                // The service fails while the engine is given up, or it is
                // quarantined: the reading is held here and needs neither.
                self.failure = Some(e);
                self.task = Task::Idle;
            }
            Err(e @ (UNSUPPORTED | NOT_FOUND)) if matches!(self.task, Task::Initial | Task::Status) => {
                // This Core or this medium has no IME service.
                t.refused = self.task == Task::Status;
                self.failure = Some(e);
                self.direct();
                self.task = Task::Off;
                t.changed = true;
            }
            Err(e) => {
                self.failure = Some(e);
                // Back to direct input; a mode key tries the engine again.
                self.direct();
                self.recovery = Recovery::new();
                t.refused = e == DEPENDENCY;
                self.task = if e == DEPENDENCY { Task::Off } else { Task::Idle };
                t.changed = true;
            }
        }
        t
    }

    fn recover_sd(&mut self, t: &mut Turn) {
        match self.recovery.pending.take() {
            Some((Action::Insert, c)) => t.full = !self.recovery.edit(Key::Char(c)),
            Some((Action::Backspace, _)) => {
                self.recovery.edit(Key::Backspace);
            }
            _ => {}
        }
        self.recovery.prefix = None;
        self.recovery.capture = false;
        self.recovery.active = self.recovery.len != 0;
        // Nothing on screen would show that the mode changed: say it.
        t.refused = !self.recovery.active;
        self.direct();
        self.task = Task::Retire;
        t.changed = true;
    }

    fn step(&mut self, sys: &mut dyn System, focus: u32, room: usize, t: &mut Turn) -> Result<(), i32> {
        let focus_bytes = focus.to_le_bytes();
        let mut binding = [0u8; 12];
        if self.session.focus != 0 {
            w::binding(self.session, &mut binding)?;
        }
        let mut response = [0u8; 64];
        match self.task {
            Task::Off => {}
            Task::Initial | Task::Status => {
                if sys.ime(w::STATUS, &focus_bytes, &mut response)? != 16 {
                    return Err(INVALID);
                }
                if response[12] == 1 {
                    return Ok(()); // a selection is still running
                }
                let wanted = word(&response, 4);
                if self.task == Task::Initial && wanted != 0 {
                    // The engine chosen in the previous app stays chosen.
                    self.task = Task::Select(wanted);
                } else if response[12] == 2 {
                    self.engine = word(&response, 0);
                    self.session = Session { focus, generation: word(&response, 8), id: 0 };
                    self.task = if self.jp() { Task::Probe } else { Task::Open };
                } else {
                    // The engine did not start: say so, the keys are typed directly.
                    t.refused = self.starting != 0 && response[12] == 3;
                    self.direct();
                    self.task = Task::Idle;
                    t.changed = true;
                }
            }
            Task::Select(engine) => {
                let mut selection = [0u8; 8];
                selection[..4].copy_from_slice(&focus_bytes);
                selection[4..].copy_from_slice(&engine.to_le_bytes());
                sys.ime(w::SELECT, &selection, &mut [])?;
                self.direct();
                self.starting = engine;
                self.recovery = Recovery::new();
                self.task = Task::Status;
                t.changed = true;
            }
            Task::Probe => {
                let result = sys.ime(w::EXTENSION_CAPS, &w::extension_selector(self.session), &mut response);
                if result == Err(BUSY) {
                    return Err(BUSY);
                }
                self.ext = match EngineExtensions::probe(result, &response) {
                    Ok(ext) => ext,
                    Err(INVALID) => None,
                    Err(e) => return Err(e),
                };
                self.task = Task::Open;
            }
            Task::Open => {
                let mut selector = [0u8; 8];
                selector[..4].copy_from_slice(&focus_bytes);
                selector[4..].copy_from_slice(&self.session.generation.to_le_bytes());
                if sys.ime(w::OPEN, &selector, &mut response)? != 4 {
                    return Err(INVALID);
                }
                self.session.id = word(&response, 0);
                self.receiver.bind(self.session);
                self.starting = 0;
                self.recovery = Recovery::new();
                self.mode = if self.jp() { Mode::Hiragana } else { Mode::Telex };
                self.verifying = self.sd();
                self.stepped_ms = sys.now_ms();
                self.task = Task::Idle;
                self.failure = None;
                t.changed = true;
            }
            Task::Submit(action, scalar) => {
                if self.sd()
                    && matches!(
                        action,
                        Action::Insert | Action::Backspace | Action::Escape | Action::Kana | Action::Katakana | Action::LiteralNext
                    )
                {
                    self.recovery.pending = Some((action, scalar));
                    self.recovery.capture = true;
                }
                let bytes = w::action(self.session, action, scalar, scalar.is_ascii_uppercase());
                sys.ime(w::SUBMIT, &bytes, &mut [])?;
                match action {
                    Action::Kana => self.mode = Mode::Hiragana,
                    Action::Katakana => self.mode = Mode::Katakana,
                    _ => {}
                }
                self.task = Task::Poll;
                t.changed = true;
            }
            Task::Extend(action) => {
                let request = w::extension_action(self.session, self.acknowledged, action)?;
                match sys.ime(w::EXTENSION_ACTION, &request, &mut []) {
                    Ok(0) => {
                        self.partial = action == ExtensionAction::CommitPrefix;
                        self.converting = !self.partial;
                        self.task = Task::Poll;
                    }
                    Err(INVALID | UNSUPPORTED) => {
                        t.declined = Some(action);
                        self.task = Task::Idle;
                    }
                    Err(e) => return Err(e),
                    Ok(_) => return Err(INVALID),
                }
            }
            Task::Poll => {
                let count = sys.ime(w::POLL, &binding, &mut response)?;
                match count {
                    0 | 1 if self.sd() && (self.partial || self.recovery.prefix.is_some()) => return Err(IO),
                    0 if self.jp() && self.ext.is_none() => {} // the plain engine answers later
                    1 => {
                        // The engine passed the key through: type it.
                        t.pass = self.submitted.take();
                        self.task = Task::Idle;
                    }
                    0 => self.task = Task::Idle,
                    count => self.receive(&response[..count.min(64)], room, t)?,
                }
            }
            Task::Cancel => {
                sys.ime(w::CANCEL, &binding, &mut [])?;
                self.task = Task::Poll;
            }
            Task::Ack(sequence) => {
                let mut ack = [0u8; 16];
                ack[..12].copy_from_slice(&binding);
                ack[12..].copy_from_slice(&sequence.to_le_bytes());
                sys.ime(w::ACK, &ack, &mut [])?;
                self.position = None;
                self.focus = None;
                self.acknowledged = sequence;
                t.changed = true;
                if self.converting {
                    // The answer is drawn before the verification goes on.
                    self.usable = true;
                    self.stepped_ms = sys.now_ms();
                }
                if self.partial {
                    // The SD engine publishes the raw suffix after the commit
                    // ACK; a legacy extended engine needs another conversion.
                    self.partial = false;
                    if self.sd() {
                        self.converting = false;
                        self.task = Task::Poll;
                    } else {
                        self.converting = true;
                        self.task = Task::Submit(Action::Convert, '\0');
                    }
                    return Ok(());
                }
                self.task = if self.jp() && self.converting && !self.receiver.preedit().0.is_empty() {
                    Task::Position
                } else if self.jp() {
                    Task::Idle
                } else {
                    Task::Poll
                };
            }
            Task::Retire => {
                let mut selection = [0u8; 8];
                selection[..4].copy_from_slice(&focus_bytes);
                sys.ime(w::SELECT, &selection, &mut [])?;
                self.task = Task::Idle;
            }
            Task::Position => {
                if self.ext.is_some() && !self.no_focus {
                    let request = w::extension_focus(self.session, self.acknowledged)?;
                    match sys.ime(w::EXTENSION_RANGE, &request, &mut response) {
                        Ok(4) if response[2] <= response[3] => {
                            self.focus = Some((response[0], response[1]));
                            self.position = (response[2] != 0).then_some((response[2], response[3]));
                            self.task = Task::Idle;
                            t.changed = true;
                        }
                        Err(e) if !matches!(e, INVALID | UNSUPPORTED) => return Err(e),
                        // An older engine: only the position is known.
                        _ => self.no_focus = true,
                    }
                    return Ok(());
                }
                self.focus = Some((0, self.receiver.preedit().0.len() as u8));
                if sys.ime(w::CANDIDATE_POSITION, &binding, &mut response)? == 4
                    && response[2..4] == [0, 0]
                    && (1..=response[1]).contains(&response[0])
                {
                    self.position = Some((response[0], response[1]));
                }
                self.task = Task::Idle;
                t.changed = true;
            }
            Task::Verify => {
                self.stepped_ms = sys.now_ms();
                let result = sys.ime(w::EXTENSION_CAPS, &w::extension_selector(self.session), &mut response);
                if result == Err(BUSY) {
                    return Err(BUSY);
                }
                let ext = EngineExtensions::probe(result, &response)?;
                self.verifying = ext.is_some_and(|e| e.supports(EngineExtensions::AUDITING));
                self.usable = !ext.is_some_and(|e| e.supports(EngineExtensions::VERIFYING));
                self.task = Task::Idle;
            }
            Task::Idle if self.verifying && sys.now_ms() >= self.stepped_ms + STARVED_MS => {
                self.task = Task::Verify;
            }
            Task::Idle if self.verifying && self.keys.len == 0 => {
                if sys.now_ms() >= self.rest_at_ms {
                    self.task = Task::Verify;
                }
            }
            Task::Idle => {
                if self.sd() && self.recovery.len != 0 {
                    // The dictionary may have gone while the reading was shown.
                    let status = sys.ime(w::STATUS, &focus_bytes, &mut response)?;
                    if status != 16 || response[12] != 2 || word(&response, 8) != self.session.generation {
                        return Err(IO);
                    }
                }
                if let Some(key) = self.next_key() {
                    self.route(key, room, t);
                }
            }
        }
        Ok(())
    }

    fn receive(&mut self, frame: &[u8], room: usize, t: &mut Turn) -> Result<(), i32> {
        let fragment = text::Fragment::decode(frame).map_err(|_| INVALID)?;
        let (kind, sequence) = (fragment.kind, fragment.sequence);
        let (sd, partial, session) = (self.sd(), self.partial, self.session);
        let Self { receiver, recovery, out, out_len, .. } = self;
        let result = receiver.push_with(session, frame, |kind, reading, caret| {
            if !sd {
                if kind == Kind::Commit {
                    if reading.len() > room {
                        return Err(text::Error::Capacity);
                    }
                    out[..reading.len()].copy_from_slice(reading.as_bytes());
                    *out_len = reading.len();
                }
                return Ok(());
            }
            // SD-backed engine: keep the raw reading for recovery.
            if kind == Kind::Cancel {
                *recovery = Recovery::new();
                return Ok(());
            }
            if let Some((previous, len)) = recovery.prefix {
                if kind != Kind::Preedit || previous.checked_add(1) != Some(sequence) || reading.is_empty() {
                    return Err(text::Error::Sequence);
                }
                if len > room {
                    return Err(text::Error::Capacity);
                }
                // Publish the prefix and the replacement reading together.
                out[..len].copy_from_slice(&recovery.committed[..len]);
                *out_len = len;
                recovery.accept(reading, caret);
                recovery.prefix = None;
                return Ok(());
            }
            match kind {
                Kind::Commit if partial => {
                    if reading.len() > room {
                        return Err(text::Error::Capacity);
                    }
                    // The suffix follows after the ACK; until then recovery
                    // still owns the whole raw reading.
                    recovery.committed[..reading.len()].copy_from_slice(reading.as_bytes());
                    recovery.prefix = Some((sequence, reading.len()));
                }
                Kind::Commit => {
                    if reading.len() > room {
                        return Err(text::Error::Capacity);
                    }
                    out[..reading.len()].copy_from_slice(reading.as_bytes());
                    *out_len = reading.len();
                    *recovery = Recovery::new();
                }
                Kind::Preedit if partial => return Err(text::Error::Sequence),
                Kind::Preedit if recovery.capture => recovery.accept(reading, caret),
                _ => {}
            }
            Ok(())
        });
        match result {
            Err(text::Error::Capacity) => {
                if sd && (self.partial || self.recovery.prefix.is_some()) {
                    return Err(IO);
                }
                // The commit does not fit: cancel it, the document is unchanged.
                self.out_len = 0;
                self.converting = false;
                self.failure = Some(NO_RESOURCE);
                self.task = Task::Cancel;
            }
            Err(_) => return Err(IO),
            Ok(Receive::More) => {}
            Ok(Receive::Ack(sequence)) => {
                if kind == Kind::Cancel {
                    self.partial = false;
                }
                self.submitted = None;
                t.commit = self.out_len != 0;
                t.changed = true;
                self.task = Task::Ack(sequence);
            }
        }
        Ok(())
    }
}

/// IMXP extension keys of the existing command line.
fn extension_key(key: Key, converting: bool) -> Option<ExtensionAction> {
    use ExtensionAction::*;
    Some(match key {
        Key::F(1) | Key::Ctrl('k') => KanjiPanel,
        Key::F(7) | Key::Ctrl('j') => WholeExact,
        Key::F(9) | Key::Ctrl('l') => ClauseExact,
        Key::Left | Key::Ctrl('b') if converting => PreviousClause,
        Key::Right | Key::Ctrl('f') if converting => NextClause,
        Key::Ctrl('u') if converting => WidenClause,
        Key::Ctrl('n') if converting => NarrowClause,
        Key::Ctrl('p') if converting => CommitPrefix,
        _ => return None,
    })
}
