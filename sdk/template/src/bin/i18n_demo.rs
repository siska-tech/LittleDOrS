#![no_std]
#![no_main]

#[path = "../ime_demo/fep_view.rs"]
mod fep;

use fep::{Job, Mode, View};
#[cfg(not(feature = "xip-font"))]
use littledors_sdk::font::{Font, Glyph, VfsSource};
use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, display as w,
    font::{
        Face,
        render::{self, Display, Ink, Packet},
    },
    ime,
    input::{self, Action as Key},
    io, text, vfs,
};
#[cfg(feature = "xip-font")]
use littledors_sdk::{font::BorrowedFace, vfs::immutable::Mapping};

const ASCII: &[u8; 1024] = include_bytes!("picocalc/font8x8.bin");
const EMPTY: ime::Session = ime::Session {
    focus: 0,
    generation: 0,
    id: 0,
};

static mut I18N_TRACE: [u32; 7] = [0; 7];

#[derive(Clone, Copy)]
enum Task {
    Initial,
    Idle,
    Select(u32),
    Status,
    #[cfg(feature = "imjp-extended")]
    Probe,
    Open,
    Submit(ime::Action, char),
    #[cfg(feature = "imjp-extended")]
    Extend(ime::ExtensionAction),
    Poll,
    Ack(u32),
    Cancel,
    #[cfg(feature = "stage4b-ime-editor")]
    RetireSd,
    Position,
}

#[cfg(feature = "stage4b-ime-editor")]
#[path = "../ime_demo/recovery.rs"]
mod sd_recovery;
#[cfg(feature = "stage4b-ime-editor")]
use sd_recovery::Recovery;

#[cfg(feature = "stage4d-audio-load")]
#[path = "../ime_demo/audio_load.rs"]
mod audio_load;

struct App {
    task: Task,
    keymap: input::Keymap,
    focus: Option<input::Focus>,
    session: ime::Session,
    receiver: text::Receiver,
    engine: u32,
    #[cfg(feature = "imjp-extended")]
    extensions: Option<ime::EngineExtensions>,
    #[cfg(feature = "imjp-extended")]
    acknowledged: u32,
    #[cfg(feature = "imjp-extended")]
    partial: bool,
    #[cfg(feature = "stage4b-ime-editor")]
    recovery: Recovery,
    candidate: bool,
    line: [u8; 256],
    len: usize,
    cursor: usize,
    keys_seen: u32,
    old: ime::Session,
    verified: u32,
    view: View,
    #[cfg(not(feature = "xip-font"))]
    font: Font,
    face: Face,
    #[cfg(not(feature = "xip-font"))]
    file: Option<vfs::FileId>,
    #[cfg(feature = "xip-font")]
    mapped: Option<(Mapping, BorrowedFace<'static>)>,
    caps: Option<w::Caps>,
    handle: Option<w::Handle>,
    fence: Option<w::Fence>,
    packet: Packet,
    #[cfg(feature = "stage4d-audio-load")]
    audio_load: audio_load::Load,
}

static mut APP: App = App {
    task: Task::Initial,
    keymap: input::Keymap::new(input::Layout::Us, 0),
    focus: None,
    session: EMPTY,
    receiver: text::Receiver::new(EMPTY),
    engine: 0,
    #[cfg(feature = "imjp-extended")]
    extensions: None,
    #[cfg(feature = "imjp-extended")]
    acknowledged: 0,
    #[cfg(feature = "imjp-extended")]
    partial: false,
    #[cfg(feature = "stage4b-ime-editor")]
    recovery: Recovery::new(),
    candidate: false,
    line: [0; 256],
    len: 0,
    cursor: 0,
    keys_seen: 0,
    old: EMPTY,
    verified: 0,
    view: View::new(),
    #[cfg(not(feature = "xip-font"))]
    font: Font::new(),
    face: Face::DEFAULT,
    #[cfg(not(feature = "xip-font"))]
    file: None,
    #[cfg(feature = "xip-font")]
    mapped: None,
    caps: None,
    handle: None,
    fence: None,
    packet: [0; w::WORKER_BYTES],
    #[cfg(feature = "stage4d-audio-load")]
    audio_load: audio_load::Load::new(),
};

fn call(api: &Api, ctx: u32, op: u32, data: &[u8], reply: &mut [u8]) -> Result<usize, i32> {
    let result = unsafe {
        (api.dispatch)(
            ctx,
            op,
            data.as_ptr(),
            data.len() as u32,
            reply.as_mut_ptr(),
            reply.len() as u32,
        )
    };
    if result < 0 {
        Err(result)
    } else {
        Ok(result as usize)
    }
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

impl App {
    fn init(&mut self, api: &Api, ctx: u32, _now: u64) -> Result<(), i32> {
        let keys = unsafe { input::Client::new(api, ctx) };
        let focus = keys.acquire()?;
        self.keymap = input::Keymap::new(input::Layout::Us, focus.generation());
        self.focus = Some(focus);
        let vfs = unsafe { vfs::Client::new(api, ctx) };
        #[cfg(feature = "xip-font")]
        {
            let mapping = vfs.map_immutable("/assets/face.ldf")?;
            // The trusted Core pins this read-only range for this foreground
            // owner. stop drops the face before releasing its lease.
            let bytes = unsafe {
                core::slice::from_raw_parts(mapping.address as *const u8, mapping.length as usize)
            };
            match BorrowedFace::open(bytes) {
                Ok(mapped) => {
                    self.face = mapped.face();
                    self.mapped = Some((mapping, mapped));
                }
                Err(_) => {
                    vfs.unmap_immutable(mapping)?;
                    return Err(IO);
                }
            }
        }
        #[cfg(not(feature = "xip-font"))]
        {
            let size = vfs.stat("/face.ldf")?.size;
            self.file = Some(vfs.open("/face.ldf")?);
            self.font.reset(size, _now);
        }
        Ok(())
    }

    fn bounds(&self) -> Result<w::Rect, i32> {
        let caps = self.caps.ok_or(IO)?;
        Ok(w::Rect {
            x: 0,
            y: 0,
            width: caps.width,
            height: caps.height,
        })
    }

    fn redraw(&mut self) -> Result<(), i32> {
        #[cfg(feature = "stage4b-ime-editor")]
        let preedit = if self.recovery.active {
            self.recovery.reading()?
        } else {
            self.receiver.preedit().0
        };
        #[cfg(not(feature = "stage4b-ime-editor"))]
        let preedit = self.receiver.preedit().0;
        self.view.update(
            core::str::from_utf8(&self.line[..self.len]).map_err(|_| INVALID)?,
            self.cursor,
            preedit,
            self.face,
            self.bounds()?,
        )
    }

    #[cfg(feature = "stage4b-ime-editor")]
    fn sd_composition(&self) -> bool {
        self.extensions.is_some_and(|extensions| extensions.supports(ime::EngineExtensions::SD_BACKED))
    }

    #[cfg(feature = "stage4b-ime-editor")]
    fn recover_sd(&mut self) -> Result<i32, i32> {
        match self.recovery.pending.take() {
            Some((ime::Action::Insert, c)) => { self.recovery.edit(Key::Character(c))?; }
            Some((ime::Action::Backspace, _)) => { self.recovery.edit(Key::Backspace)?; }
            _ => {}
        }
        self.recovery.discard_prefix();
        self.recovery.capture = false;
        self.recovery.active = self.recovery.len != 0;
        if self.session.id != 0 {
            self.old = self.session;
        }
        self.direct();
        self.task = Task::RetireSd;
        self.redraw()?;
        Ok(CONTINUE)
    }

    fn direct(&mut self) {
        self.session = EMPTY;
        self.engine = 0;
        #[cfg(feature = "imjp-extended")]
        {
            self.extensions = None;
            self.acknowledged = 0;
            self.partial = false;
        }
        self.candidate = false;
        self.receiver.bind(EMPTY);
        self.view.mode = Mode::Off;
        self.view.candidate = None;
    }

    fn step(&mut self, api: &Api, ctx: u32, now: u64) -> Result<i32, i32> {
        if self.handle.is_none()
            || self.face.glyph_count() == 0
            || self.view.pending()
            || self.fence.is_some()
        {
            self.draw(api, ctx, now)?;
            return Ok(CONTINUE);
        }
        let keys = unsafe { input::Client::new(api, ctx) };
        let ime = unsafe { ime::Client::new(api, ctx) };
        let focus = self.focus.as_ref().ok_or(INVALID)?;
        let focus_bytes = focus.generation().to_le_bytes();
        let mut binding = [0; 12];
        if self.session.focus != 0 {
            ime::binding(self.session, &mut binding).unwrap();
        }
        let mut response = [0; 64];
        match self.task {
            Task::Initial | Task::Status => {
                if ime.exchange(ime::STATUS, &focus_bytes, &mut response)? != 16 {
                    return Err(INVALID);
                }
                if response[12] == 1 {
                    return Ok(CONTINUE);
                }
                let wanted = word(&response, 4);
                if matches!(self.task, Task::Initial) && wanted != 0 {
                    self.task = Task::Select(wanted);
                } else if response[12] == 2 {
                    self.engine = word(&response, 0);
                    self.session = ime::Session {
                        focus: u32::from_le_bytes(focus_bytes),
                        generation: word(&response, 8),
                        id: 0,
                    };
                    self.task = Task::Open;
                    #[cfg(feature = "imjp-extended")]
                    if self.engine == ime::JP_SERVICE {
                        self.task = Task::Probe;
                    }
                } else {
                    self.direct();
                    self.task = Task::Idle;
                    self.redraw()?;
                }
            }
            Task::Select(engine) => {
                let mut selection = [0; 8];
                selection[..4].copy_from_slice(&focus_bytes);
                selection[4..].copy_from_slice(&engine.to_le_bytes());
                match ime.exchange(ime::SELECT, &selection, &mut []) {
                    Err(BUSY) => return Err(BUSY),
                    _ => {}
                }
                if self.session.id != 0 {
                    self.old = self.session;
                }
                self.direct();
                #[cfg(feature = "stage4b-ime-editor")]
                {
                    self.recovery = Recovery::new();
                }
                self.task = Task::Status;
                self.redraw()?;
            }
            #[cfg(feature = "imjp-extended")]
            Task::Probe => {
                let result = ime.exchange(
                    ime::EXTENSION_CAPS,
                    &ime::extension_selector(self.session),
                    &mut response,
                );
                self.extensions = match ime::EngineExtensions::probe(result, &response) {
                    Ok(extensions) => extensions,
                    Err(INVALID) => None,
                    Err(error) => return Err(error),
                };
                self.task = Task::Open;
            }
            Task::Open => {
                let mut selector = [0; 8];
                selector[..4].copy_from_slice(&focus_bytes);
                selector[4..].copy_from_slice(&self.session.generation.to_le_bytes());
                if ime.exchange(ime::OPEN, &selector, &mut response)? != 4 {
                    return Err(INVALID);
                }
                self.session.id = word(&response, 0);
                self.receiver.bind(self.session);
                #[cfg(feature = "stage4b-ime-editor")]
                {
                    self.recovery = Recovery::new();
                }
                if self.old.id != 0 {
                    let mut stale = [0; 12];
                    ime::binding(self.old, &mut stale)?;
                    if ime.exchange(ime::POLL, &stale, &mut response) != Err(INVALID) {
                        return Err(IO);
                    }
                    self.verified |= 2;
                    self.old = EMPTY;
                }
                self.view.mode = if self.engine == ime::JP_SERVICE {
                    Mode::Hiragana
                } else {
                    Mode::Telex
                };
                self.task = Task::Idle;
                self.redraw()?;
            }
            Task::Submit(action, scalar) => {
                #[cfg(feature = "stage4b-ime-editor")]
                if self.sd_composition() && matches!(
                    action, ime::Action::Insert | ime::Action::Backspace | ime::Action::Escape
                        | ime::Action::Kana | ime::Action::Katakana | ime::Action::LiteralNext
                ) {
                    self.recovery.pending = Some((action, scalar));
                    self.recovery.capture = true;
                }
                let bytes = ime::action(self.session, action, scalar, scalar.is_ascii_uppercase());
                ime.exchange(ime::SUBMIT, &bytes, &mut [])?;
                match action {
                    ime::Action::Kana => self.view.mode = Mode::Hiragana,
                    ime::Action::Katakana => self.view.mode = Mode::Katakana,
                    _ => {}
                }
                self.task = Task::Poll;
            }
            #[cfg(feature = "imjp-extended")]
            Task::Extend(action) => {
                let request = ime::extension_action(self.session, self.acknowledged, action)?;
                match ime.exchange(ime::EXTENSION_ACTION, &request, &mut []) {
                    Ok(0) => {
                        self.partial = action == ime::ExtensionAction::CommitPrefix;
                        self.candidate = !self.partial;
                        self.task = Task::Poll;
                    }
                    Err(INVALID | littledors_sdk::UNSUPPORTED) => self.task = Task::Idle,
                    Err(error) => return Err(error),
                    Ok(_) => return Err(INVALID),
                }
            }
            Task::Poll => match ime.exchange(ime::POLL, &binding, &mut response)? {
                #[cfg(feature = "stage4b-ime-editor")]
                0 | 1 if self.sd_composition()
                    && (self.partial || self.recovery.awaiting_suffix()) =>
                {
                    return Err(IO);
                }
                0 if self.engine == ime::JP_SERVICE && !self.extended_engine() => {}
                0 | 1 => self.task = Task::Idle,
                count => {
                    let fragment =
                        text::Fragment::decode(&response[..count]).map_err(|_| INVALID)?;
                    #[cfg(feature = "stage4b-ime-editor")]
                    let sd = self.sd_composition();
                    let mut editor = text::Editor::resume(&mut self.line, self.len, self.cursor)
                        .map_err(|_| INVALID)?;
                    #[cfg(feature = "stage4b-ime-editor")]
                    let result = if sd {
                        self.recovery.receive(
                            &mut self.receiver,
                            self.session,
                            &response[..count],
                            &mut editor,
                            self.partial,
                        )
                    } else {
                        self.receiver.push(self.session, &response[..count], &mut editor)
                    };
                    #[cfg(not(feature = "stage4b-ime-editor"))]
                    let result = self.receiver.push(self.session, &response[..count], &mut editor);
                    if result == Err(text::Error::Capacity) {
                        #[cfg(feature = "stage4b-ime-editor")]
                        if sd && (self.partial || self.recovery.awaiting_suffix()) {
                            return self.recover_sd();
                        }
                        self.candidate = false;
                        self.task = Task::Cancel;
                        return Ok(CONTINUE);
                    }
                    if let text::Receive::Ack(sequence) = result.map_err(|_| IO)? {
                        self.cursor = editor.cursor();
                        self.len = editor.text().len();
                        #[cfg(feature = "imjp-extended")]
                        if fragment.kind == text::Kind::Cancel {
                            self.partial = false;
                        }
                        if fragment.kind == text::Kind::Commit && self.verified & 1 == 0 {
                            // Leave the first commit unacknowledged for one replay.
                            self.verified |= 1;
                        } else {
                            self.task = Task::Ack(sequence);
                        }
                    }
                }
            },
            Task::Cancel => {
                ime.exchange(ime::CANCEL, &binding, &mut [])?;
                self.task = Task::Poll;
            }
            Task::Ack(sequence) => {
                let mut ack = [0; 16];
                ack[..12].copy_from_slice(&binding);
                ack[12..].copy_from_slice(&sequence.to_le_bytes());
                ime.exchange(ime::ACK, &ack, &mut [])?;
                self.view.candidate = None;
                #[cfg(feature = "imjp-extended")]
                {
                    self.acknowledged = sequence;
                    if self.partial {
                        // The SD engine publishes the raw suffix after the commit ACK.
                        // Legacy extended engines require another conversion to publish it.
                        self.partial = false;
                        self.candidate = true;
                        #[cfg(feature = "stage4b-ime-editor")]
                        if self.sd_composition() {
                            self.candidate = false;
                            self.task = Task::Poll;
                            return Ok(CONTINUE);
                        }
                        self.task = Task::Submit(ime::Action::Convert, '\0');
                        return Ok(CONTINUE);
                    }
                }
                if self.engine == ime::JP_SERVICE
                    && self.candidate
                    && !self.receiver.preedit().0.is_empty()
                {
                    self.task = Task::Position;
                } else {
                    self.task = if self.engine == ime::JP_SERVICE {
                        Task::Idle
                    } else {
                        Task::Poll
                    };
                    self.redraw()?;
                }
            }
            #[cfg(feature = "stage4b-ime-editor")]
            Task::RetireSd => {
                let mut selection = [0; 8];
                selection[..4].copy_from_slice(&focus_bytes);
                if ime.exchange(ime::SELECT, &selection, &mut []) == Err(BUSY) {
                    return Ok(CONTINUE);
                }
                self.task = Task::Idle;
            }
            Task::Position => {
                if ime.exchange(ime::CANDIDATE_POSITION, &binding, &mut response)? == 4
                    && response[2..4] == [0, 0]
                    && (1..=response[1]).contains(&response[0])
                {
                    self.view.candidate = Some(littledors_sdk::font::fep::Position {
                        selected: response[0],
                        count: response[1],
                    });
                }
                self.task = Task::Idle;
                self.redraw()?;
            }
            Task::Idle => {
                #[cfg(feature = "stage4b-ime-editor")]
                if self.sd_composition()
                    && self.recovery.len != 0
                    && (ime.exchange(ime::STATUS, &focus_bytes, &mut response)? != 16
                        || response[12] != 2
                        || word(&response, 8) != self.session.generation)
                {
                    return self.recover_sd();
                }
                self.trace(true);
                let now_ms = milliseconds(now);
                let key = match keys.poll(focus)? {
                    Some(event) => self.keymap.event(event, now_ms),
                    None => self.keymap.tick(now_ms),
                };
                if let Some(key) = key {
                    if key != Key::Reset {
                        self.keys_seen += 1;
                    }
                    self.trace(false);
                    return self.key(api, ctx, key);
                }
            }
        }
        Ok(CONTINUE)
    }

    fn key(&mut self, api: &Api, ctx: u32, key: Key) -> Result<i32, i32> {
        #[cfg(feature = "stage4b-ime-editor")]
        if self.recovery.active {
            if key == Key::Enter {
                let mut editor = text::Editor::resume(&mut self.line, self.len, self.cursor)
                    .map_err(|_| INVALID)?;
                if editor.insert(self.recovery.reading()?).is_ok() {
                    self.cursor = editor.cursor();
                    self.len = editor.text().len();
                    self.recovery = Recovery::new();
                }
            } else {
                self.recovery.edit(key)?;
            }
            self.redraw()?;
            return Ok(CONTINUE);
        }
        let mode = match key {
            Key::Tab => Some(match self.engine {
                0 => ime::JP_SERVICE,
                ime::JP_SERVICE => ime::VI_SERVICE,
                _ => 0,
            }),
            Key::Command(0x3b) => Some(ime::JP_SERVICE),
            Key::Command(0x3c) => Some(ime::VI_SERVICE),
            Key::Command(0x41) => Some(0),
            Key::Chord {
                code: 0x20 | 0x2c,
                modifiers,
            } if modifiers & 0x11 != 0 => Some(if self.engine == 0 { ime::JP_SERVICE } else { 0 }),
            Key::Chord {
                code: 0x19 | 0x56 | 0x76,
                modifiers,
            } if modifiers & 0x11 != 0 => Some(ime::VI_SERVICE),
            _ => None,
        };
        if let Some(mode) = mode {
            if mode != self.engine {
                self.task = Task::Select(mode);
            }
            return Ok(CONTINUE);
        }
        if key == Key::Reset {
            self.direct();
            self.task = Task::Status;
            self.redraw()?;
            return Ok(CONTINUE);
        }
        // The console submits a complete line only after the current
        // preedit has been committed and acknowledged by the existing FEP.
        if cfg!(feature = "shell-editor")
            && key == Key::Enter
            && self.receiver.preedit().0.is_empty()
        {
            call(api, ctx, LOG, &self.line[..self.len], &mut [])?;
            return Ok(0);
        }
        if matches!(
            key,
            Key::Command(0x43)
                | Key::Chord {
                    code: 0x14 | 0x51 | 0x71,
                    modifiers: 1 | 16
                }
        ) || self.engine == 0 && key == Key::Escape
        {
            if cfg!(feature = "shell-editor") {
                return Ok(littledors_sdk::foreground::CANCELLED);
            }
            call(api, ctx, LOG, &self.line[..self.len], &mut [])?;
            return Ok(0);
        }
        let empty = self.receiver.preedit().0.is_empty();
        #[cfg(feature = "imjp-extended")]
        if !empty
            && let Some(action) = extension_key(key, self.candidate)
            && self
                .extensions
                .is_some_and(|caps| caps.supports(action.feature()))
        {
            self.task = Task::Extend(action);
            return Ok(CONTINUE);
        }
        if self.engine == 0
            || empty
                && matches!(
                    key,
                    Key::Backspace | Key::Left | Key::Right | Key::Delete | Key::Enter
                )
        {
            let mut editor =
                text::Editor::resume(&mut self.line, self.len, self.cursor).map_err(|_| INVALID)?;
            match key {
                Key::Character(ch) => {
                    if editor.insert(ch.encode_utf8(&mut [0; 4])) == Err(text::Error::Capacity) {
                        return Ok(CONTINUE);
                    }
                }
                Key::Enter => {
                    if editor.insert("\n") == Err(text::Error::Capacity) {
                        return Ok(CONTINUE);
                    }
                }
                Key::Backspace => editor.backspace(),
                Key::Delete => editor.delete(),
                Key::Left => editor.left(),
                Key::Right => editor.right(),
                _ => return Ok(CONTINUE),
            }
            self.cursor = editor.cursor();
            self.len = editor.text().len();
            self.redraw()?;
            return Ok(CONTINUE);
        }
        use ime::Action;
        let (op, scalar) = match key {
            Key::Character(' ') if self.engine == ime::JP_SERVICE => (Action::Convert, '\0'),
            Key::Character(ch) => (Action::Insert, ch),
            Key::Backspace => (Action::Backspace, '\0'),
            Key::Escape => (Action::Escape, '\0'),
            Key::Enter => (Action::Accept, '\0'),
            Key::Command(0x3d) if self.engine == ime::JP_SERVICE => (Action::Katakana, '\0'),
            Key::Command(0x3e) if self.engine == ime::JP_SERVICE => (Action::Kana, '\0'),
            Key::Chord {
                code: 0x17 | 0x54 | 0x74,
                modifiers,
            } if self.engine == ime::JP_SERVICE && modifiers & 0x11 != 0 => {
                (Action::Katakana, '\0')
            }
            Key::Chord {
                code: 0x0a | 0x47 | 0x67,
                modifiers,
            } if self.engine == ime::JP_SERVICE && modifiers & 0x11 != 0 => (Action::Kana, '\0'),
            Key::Command(0x3f) | Key::Up if self.engine == ime::JP_SERVICE => {
                (Action::Previous, '\0')
            }
            Key::Down if self.engine == ime::JP_SERVICE => (Action::Convert, '\0'),
            _ => return Ok(CONTINUE),
        };
        self.candidate = matches!(op, Action::Convert | Action::Previous);
        self.task = Task::Submit(op, scalar);
        Ok(CONTINUE)
    }

    fn extended_engine(&self) -> bool {
        #[cfg(feature = "imjp-extended")]
        return self.extensions.is_some();
        #[cfg(not(feature = "imjp-extended"))]
        false
    }

    fn trace(&self, ready: bool) {
        let trace = [
            self.keys_seen,
            self.engine,
            self.line.as_ptr().addr() as u32,
            self.len as u32,
            self.receiver.preedit().0.len() as u32,
            0,
            self.verified,
        ];
        let words = core::ptr::addr_of_mut!(I18N_TRACE).cast::<u32>();
        // The CPU model can sample between two stores of this diagnostic record.
        unsafe { words.add(5).write_volatile(0) };
        for (i, value) in trace.into_iter().enumerate() {
            unsafe { words.add(i).write_volatile(value) };
        }
        unsafe { words.add(5).write_volatile(u32::from(ready)) };
    }

    fn draw(&mut self, api: &Api, ctx: u32, _now: u64) -> Result<(), i32> {
        let display = unsafe { Display::new(api, ctx) };
        #[cfg(not(feature = "xip-font"))]
        let vfs = unsafe { vfs::Client::new(api, ctx) };
        let Some(handle) = self.handle else {
            self.caps = Some(display.query()?);
            self.handle = Some(display.acquire()?);
            if self.face.glyph_count() != 0 {
                self.redraw()?;
            }
            return Ok(());
        };
        #[cfg(not(feature = "xip-font"))]
        if self.face.glyph_count() == 0 {
            let mut source = VfsSource::new(&vfs, self.file.ok_or(IO)?);
            if let Some(face) = self.font.open(&mut source, _now).map_err(|_| IO)? {
                self.face = face;
                self.redraw()?;
            }
            return Ok(());
        }
        if let Some(fence) = self.fence {
            match display.poll(fence)? {
                Some(w::Outcome::Complete) => self.fence = None,
                Some(_) => return Err(IO),
                None => return Ok(()),
            }
        }
        let caps = self.caps.ok_or(IO)?;
        let work = if let Some((tile, clip)) = self.view.tile {
            Job::Paint(tile, clip)
        } else {
            self.view.job(self.face, self.bounds()?)
        };
        match work {
            Job::Done => {}
            Job::Present(rect) => {
                self.fence = Some(display.present(handle, rect)?);
                self.view.presented();
            }
            Job::Paint(tile, clip) => {
                self.view.tile = Some((tile, clip));
                let scalar = tile.cell.scalar.filter(|&ch| ch != ' ');
                #[cfg(feature = "xip-font")]
                let bits = match scalar {
                    Some(ch) => self
                        .mapped
                        .as_ref()
                        .ok_or(IO)?
                        .1
                        .glyph(ch)
                        .map_err(|_| IO)?,
                    None => None,
                };
                #[cfg(not(feature = "xip-font"))]
                let streamed = match scalar {
                    Some(ch) => {
                        let mut source = VfsSource::new(&vfs, self.file.ok_or(IO)?);
                        match self.font.glyph(&mut source, ch, _now).map_err(|_| IO)? {
                            Glyph::Pending => return Ok(()),
                            Glyph::Bitmap(bits) => Some(bits),
                            Glyph::Missing => None,
                        }
                    }
                    None => None,
                };
                #[cfg(not(feature = "xip-font"))]
                let bits = streamed.as_ref();
                let white = if caps.format == w::Format::Index4 {
                    1
                } else {
                    0xffff
                };
                let ink = if tile.inverse {
                    Ink {
                        foreground: 0,
                        background: white,
                    }
                } else {
                    Ink {
                        foreground: white,
                        background: 0,
                    }
                };
                let len = render::raster(
                    &mut self.packet,
                    caps,
                    handle.generation,
                    tile.cell,
                    clip,
                    self.face,
                    bits,
                    Some(ASCII),
                    ink,
                )?;
                if len != 0 {
                    self.fence = Some(display.transfer(handle, &self.packet[..len])?);
                }
                self.view.tile = None;
            }
        }
        Ok(())
    }

    fn stop(&mut self, api: &Api, ctx: u32) -> Result<(), i32> {
        let display = self.handle.take().map_or(Ok(()), |handle| {
            unsafe { Display::new(api, ctx) }.stop(handle)
        });

        // The foreground supervisor expires focus and retires the IME before DEINIT.
        self.focus = None;
        #[cfg(feature = "xip-font")]
        if let Some((mapping, _)) = self.mapped.take() {
            unsafe { vfs::Client::new(api, ctx) }.unmap_immutable(mapping)?;
        }
        #[cfg(not(feature = "xip-font"))]
        if let Some(id) = self.file.take() {
            unsafe { vfs::Client::new(api, ctx) }.close(id)?;
        }
        display
    }
}

#[cfg(feature = "imjp-extended")]
fn extension_key(key: Key, converting: bool) -> Option<ime::ExtensionAction> {
    use ime::ExtensionAction::*;
    Some(match key {
        Key::Command(0x3a) => KanjiPanel,
        Key::Command(0x40) => WholeExact,
        Key::Command(0x42) => ClauseExact,
        Key::Left if converting => PreviousClause,
        Key::Right if converting => NextClause,
        Key::Chord { code, modifiers } if modifiers & 0x11 != 0 => match code {
            0x0e | 0x4b | 0x6b => KanjiPanel,                   // Ctrl+K
            0x0d | 0x4a | 0x6a => WholeExact,                   // Ctrl+J
            0x0f | 0x4c | 0x6c => ClauseExact,                  // Ctrl+L
            0x05 | 0x42 | 0x62 if converting => PreviousClause, // Ctrl+B
            0x09 | 0x46 | 0x66 if converting => NextClause,     // Ctrl+F
            0x18 | 0x55 | 0x75 if converting => WidenClause,    // Ctrl+U
            0x11 | 0x4e | 0x6e if converting => NarrowClause,   // Ctrl+N
            0x13 | 0x50 | 0x70 if converting => CommitPrefix,   // Ctrl+P
            _ => return None,
        },
        _ => return None,
    })
}

fn milliseconds(micros: u64) -> u64 {
    // Divide in 16-bit limbs to keep the Thumb-1 editor within its RAM capsule.
    // Each 32-bit dividend holds a remainder below 1000 and the next limb.
    let mut part = (micros >> 32) as u32;
    let high = u64::from(part / 1000);
    part = (part % 1000) << 16 | ((micros >> 16) as u32 & 0xffff);
    let middle = u64::from(part / 1000);
    part = (part % 1000) << 16 | (micros as u32 & 0xffff);
    high << 32 | middle << 16 | u64::from(part / 1000)
}

/// # Safety
/// The native loader serializes calls and supplies the active API table.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, ctx: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let app = unsafe { &mut *core::ptr::addr_of_mut!(APP) };
    let mut execute = || {
        if matches!(op, STOP | DEINIT) {
            #[cfg(feature = "stage4d-audio-load")]
            app.audio_load.stop(api, ctx)?;
            return app.stop(api, ctx).map(|_| 0);
        }
        let mut clock = [0; 8];
        call(api, ctx, io::MONOTONIC, &io::VERSION, &mut clock)?;
        let now = u64::from_le_bytes(clock);
        match op {
            INIT => app.init(api, ctx, now).map(|_| 0),
            STEP => {
                #[cfg(feature = "stage4d-audio-load")]
                if app.audio_load.step(api, ctx, now)? && app.handle.is_some() && !app.view.pending() {
                    app.view.refresh_test_tile();
                }
                app.step(api, ctx, now)
            },
            _ => Err(INVALID),
        }
    };
    match execute() {
        Ok(result) => result,
        Err(BUSY) => CONTINUE,
        #[cfg(feature = "stage4b-ime-editor")]
        Err(INVALID | IO | littledors_sdk::DEPENDENCY | ime::SD_TIMED_OUT)
            if op == STEP && app.sd_composition() =>
        {
            app.recover_sd().unwrap_or_else(|error| error)
        }
        Err(INVALID) if op == STEP && app.engine != 0 => {
            app.direct();
            app.task = Task::Status;
            app.redraw().map_or_else(|error| error, |_| CONTINUE)
        }
        Err(error) => error,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
