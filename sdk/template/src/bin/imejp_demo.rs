#![no_std]
#![no_main]

#[cfg(feature = "fep-demo")]
#[path = "../ime_demo/fep_view.rs"]
mod fep_view;

#[cfg(not(feature = "fep-demo"))]
use littledors_sdk::font::render::{Cell, Layout};

use littledors_sdk::{
    Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, display as w,
    font::{
        Face, Font, Glyph, VfsSource,
        render::{self, Display, Ink, Packet},
    },
    ime, input, io, text, vfs,
};

#[cfg(not(feature = "vi-fep-demo"))]
#[path = "../imejp/kana_keys.rs"]
mod kana_keys;

#[cfg(feature = "vi-fep-demo")]
const ENGINE: u32 = ime::VI_ID;
#[cfg(not(feature = "vi-fep-demo"))]
const ENGINE: u32 = ime::JP_ID;
const ASCII: &[u8; 1024] = include_bytes!("picocalc/font8x8.bin");
// The test document needs at most one full INDEX4 edge line plus the samples.
#[cfg(feature = "fep-demo")]
const LINE_BYTES: usize = 192;
#[cfg(not(feature = "fep-demo"))]
const LINE_BYTES: usize = 256;
#[cfg(not(feature = "fep-demo"))]
const VIEW: w::Rect = w::Rect {
    x: 16,
    y: 24,
    width: 288,
    height: 96,
};
const EMPTY: text::Session = text::Session {
    focus: 0,
    generation: 0,
    id: 0,
};
struct App {
    focus: Option<input::Focus>,
    keymap: input::Keymap,
    session: text::Session,
    receiver: text::Receiver,
    line: [u8; LINE_BYTES],
    line_len: usize,
    #[cfg(feature = "fep-demo")]
    cursor: usize,
    #[cfg(feature = "fep-demo")]
    classic: fep_view::View,
    #[cfg(feature = "vi-fep-demo")]
    after_commit: Option<input::Action>,
    #[cfg(feature = "vi-fep-demo")]
    blocked: bool,
    action: Option<ime::Action>,
    #[cfg(not(feature = "fep-demo"))]
    candidate: bool,
    #[cfg(not(feature = "vi-fep-demo"))]
    kana_keys: bool,
    #[cfg(not(feature = "fep-demo"))]
    cancelled: bool,
    face: Face,
    font: Font,
    file: Option<vfs::FileId>,
    caps: Option<w::Caps>,
    handle: Option<w::Handle>,
    fence: Option<w::Fence>,
    packet: Packet,
    #[cfg(not(feature = "fep-demo"))]
    image: [u8; 416],
    #[cfg(not(feature = "fep-demo"))]
    image_len: usize,
    #[cfg(not(feature = "fep-demo"))]
    layout: Layout,
    #[cfg(not(feature = "fep-demo"))]
    glyph: Option<Cell>,
    #[cfg(not(feature = "fep-demo"))]
    clear: u16,
    #[cfg(not(feature = "fep-demo"))]
    drawing: bool,
    #[cfg(not(feature = "fep-demo"))]
    present: bool,
}

static mut APP: App = App {
    focus: None,
    keymap: input::Keymap::new(input::Layout::Us, 0),
    session: EMPTY,
    receiver: text::Receiver::new(EMPTY),
    line: [0; LINE_BYTES],
    line_len: 0,
    #[cfg(feature = "fep-demo")]
    cursor: 0,
    #[cfg(feature = "fep-demo")]
    classic: fep_view::View::new(),
    #[cfg(feature = "vi-fep-demo")]
    after_commit: None,
    #[cfg(feature = "vi-fep-demo")]
    blocked: false,
    action: None,
    #[cfg(not(feature = "fep-demo"))]
    candidate: false,
    #[cfg(not(feature = "vi-fep-demo"))]
    kana_keys: false,
    #[cfg(not(feature = "fep-demo"))]
    cancelled: false,
    face: Face::DEFAULT,
    font: Font::new(),
    file: None,
    caps: None,
    handle: None,
    fence: None,
    packet: [0; w::WORKER_BYTES],
    #[cfg(not(feature = "fep-demo"))]
    image: [0; 416],
    #[cfg(not(feature = "fep-demo"))]
    image_len: 0,
    #[cfg(not(feature = "fep-demo"))]
    layout: Layout::new(Face::DEFAULT, VIEW),
    #[cfg(not(feature = "fep-demo"))]
    glyph: None,
    #[cfg(not(feature = "fep-demo"))]
    clear: 0,
    #[cfg(not(feature = "fep-demo"))]
    drawing: false,
    #[cfg(not(feature = "fep-demo"))]
    present: false,
};

fn call(api: &Api, context: u32, op: u32, input: &[u8], out: &mut [u8]) -> Result<usize, i32> {
    let rc = unsafe {
        (api.dispatch)(
            context,
            op,
            input.as_ptr(),
            input.len() as u32,
            out.as_mut_ptr(),
            out.len() as u32,
        )
    };
    if rc < 0 {
        Err(rc)
    } else if rc as usize > out.len() {
        Err(INVALID)
    } else {
        Ok(rc as usize)
    }
}

fn exchange(api: &Api, context: u32, op: u32, input: &[u8], out: &mut [u8]) -> Result<usize, i32> {
    // POLL may return 1 for an unconsumed edit, represented by its return code.
    call(api, context, ime::FOREGROUND + op, input, out)
}

#[cfg(not(feature = "fep-demo"))]
fn stamp(state: u32, byte: u8) -> u32 {
    state.rotate_left(5) ^ u32::from(byte)
}

impl App {
    fn drawing(&self) -> bool {
        #[cfg(not(feature = "fep-demo"))]
        {
            self.drawing
        }
        #[cfg(feature = "fep-demo")]
        {
            self.classic.pending() || self.fence.is_some()
        }
    }

    fn connect(&mut self, api: &Api, ctx: u32) -> Result<(), i32> {
        let focus = self.focus.as_ref().ok_or(INVALID)?.generation();
        let mut selector = [0; 8];
        selector[..4].copy_from_slice(&focus.to_le_bytes());
        let mut state = [0; 16];
        if exchange(api, ctx, ime::STATUS, &selector[..4], &mut state)? != 16
            || state[12] != 2
            || state[..4] != ENGINE.to_le_bytes()
        {
            return Err(INVALID);
        }
        let generation = u32::from_le_bytes(state[8..12].try_into().unwrap());
        selector[4..].copy_from_slice(&generation.to_le_bytes());
        let mut caps = [0; 16];
        if exchange(api, ctx, ime::ENGINE_CAPS, &selector, &mut caps)? != 16
            || caps[..4] != [1, 0, 64, 0]
            || caps[4..8] != ENGINE.to_le_bytes()
            || caps[12..] != [96, 0, 0, 0]
        {
            return Err(INVALID);
        }
        let mut id = [0; 4];
        if exchange(api, ctx, ime::OPEN, &selector, &mut id)? != 4 {
            return Err(INVALID);
        }
        self.session = text::Session {
            focus,
            generation,
            id: u32::from_le_bytes(id),
        };
        self.receiver.bind(self.session);
        Ok(())
    }

    fn binding(&self) -> [u8; 12] {
        let mut bytes = [0; 12];
        ime::binding(self.session, &mut bytes).unwrap();
        bytes
    }

    fn close_session(&mut self, api: &Api, ctx: u32) -> Result<(), i32> {
        #[cfg(feature = "vi-fep-demo")]
        {
            self.blocked = false;
            self.after_commit = None;
        }
        if self.session.id != 0 {
            let response = exchange(api, ctx, ime::CLOSE, &self.binding(), &mut []);
            self.session = EMPTY;
            self.receiver.bind(EMPTY);
            self.action = None;
            response?;
        }
        Ok(())
    }

    fn init(&mut self, api: &Api, ctx: u32, now: u64) -> Result<(), i32> {
        let input = unsafe { input::Client::new(api, ctx) };
        input.discover()?;
        let focus = input.acquire()?;
        self.keymap = input::Keymap::new(input::Layout::Us, focus.generation());
        self.focus = Some(focus);
        self.connect(api, ctx)?;
        let client = unsafe { vfs::Client::new(api, ctx) };
        let size = client.stat("/face.ldf")?.size;
        self.file = Some(client.open("/face.ldf")?);
        self.font.reset(size, now);
        Ok(())
    }

    #[inline(never)]
    fn edit(&mut self, api: &Api, ctx: u32, now: u64) -> Result<i32, i32> {
        if let Some(action) = self.action {
            #[cfg(feature = "vi-fep-demo")]
            let _ = action;
            let mut frame = [0; 64];
            let binding = self.binding();
            match exchange(api, ctx, ime::POLL, &binding, &mut frame)? {
                #[cfg(feature = "vi-fep-demo")]
                0 => {
                    self.action = None;
                    if let Some(key) = self.after_commit.take() {
                        self.edit_document(key)?;
                    }
                }
                #[cfg(not(feature = "vi-fep-demo"))]
                0 => {}
                1 => self.action = None,
                len => {
                    #[cfg(not(feature = "vi-fep-demo"))]
                    let kind = text::Fragment::decode(&frame[..len])
                        .map_err(|_| INVALID)?
                        .kind;
                    #[cfg(not(feature = "fep-demo"))]
                    let mut scratch = [0; 256];
                    #[cfg(not(feature = "fep-demo"))]
                    let mut editor = {
                        let mut editor = text::Editor::new(&mut scratch);
                        editor
                            .insert(
                                core::str::from_utf8(&self.line[..self.line_len])
                                    .map_err(|_| INVALID)?,
                            )
                            .map_err(|_| IO)?;
                        editor
                    };
                    #[cfg(feature = "fep-demo")]
                    let mut editor =
                        text::Editor::resume(&mut self.line, self.line_len, self.cursor)
                            .map_err(|_| INVALID)?;
                    #[cfg(not(feature = "fep-demo"))]
                    let previous = self.receiver.preedit().0.bytes().fold(0_u32, stamp);
                    let received = self.receiver.push(self.session, &frame[..len], &mut editor);
                    #[cfg(feature = "vi-fep-demo")]
                    if received == Err(text::Error::Capacity) {
                        self.blocked = true;
                        self.action = None;
                        return Ok(CONTINUE);
                    }
                    let received = received.map_err(|_| IO)?;
                    if let text::Receive::Ack(sequence) = received {
                        let mut ack = [0; 16];
                        ack[..12].copy_from_slice(&binding);
                        ack[12..].copy_from_slice(&sequence.to_le_bytes());
                        self.line_len = editor.text().len();
                        #[cfg(not(feature = "fep-demo"))]
                        self.line[..self.line_len].copy_from_slice(editor.text().as_bytes());
                        #[cfg(feature = "fep-demo")]
                        {
                            self.cursor = editor.cursor();
                        }
                        exchange(api, ctx, ime::ACK, &ack, &mut [])?;
                        #[cfg(not(feature = "vi-fep-demo"))]
                        {
                            self.action = None;
                        }
                        #[cfg(feature = "vi-fep-demo")]
                        self.redraw()?;
                        #[cfg(not(feature = "fep-demo"))]
                        {
                            if kind == text::Kind::Preedit {
                                self.candidate =
                                    matches!(action, ime::Action::Convert | ime::Action::Previous)
                                        && self.receiver.preedit().0.bytes().fold(0_u32, stamp)
                                            != previous;
                            }
                            if kind == text::Kind::Commit {
                                self.candidate = false;
                                self.cancelled = false;
                            }
                            if kind == text::Kind::Cancel {
                                self.cancelled = true;
                            }
                        }
                        #[cfg(all(feature = "fep-demo", not(feature = "vi-fep-demo")))]
                        {
                            if matches!(action, ime::Action::Kana | ime::Action::Katakana) {
                                self.classic.mode = if action == ime::Action::Kana {
                                    fep_view::Mode::Hiragana
                                } else {
                                    fep_view::Mode::Katakana
                                };
                            }
                            self.classic.candidate = if kind == text::Kind::Preedit
                                && matches!(action, ime::Action::Convert | ime::Action::Previous)
                            {
                                let mut position = [0; 4];
                                match exchange(
                                    api,
                                    ctx,
                                    ime::CANDIDATE_POSITION,
                                    &self.binding(),
                                    &mut position,
                                ) {
                                    Ok(4) if position[2..] == [0, 0] => {
                                        Some(littledors_sdk::font::fep::Position {
                                            selected: position[0],
                                            count: position[1],
                                        })
                                    }
                                    _ => None,
                                }
                            } else {
                                None
                            };
                            self.redraw()?;
                        }
                    }
                }
            }
            return Ok(CONTINUE);
        }
        let input = unsafe { input::Client::new(api, ctx) };
        let focus = self.focus.as_ref().ok_or(INVALID)?;
        #[cfg(feature = "vi-fep-demo")]
        let maybe = match input.poll(focus)? {
            Some(event) => self.keymap.event(event, now / 1000),
            None => self.keymap.tick(now / 1000),
        };
        #[cfg(not(feature = "vi-fep-demo"))]
        let maybe = match input.poll(focus)? {
            Some(event) => {
                let action = self.keymap.event(event, now / 1000);
                if self.kana_keys
                    && event.flags & input::USAGE != 0
                    && matches!(
                        action,
                        Some(input::Action::Character(_) | input::Action::Command(_))
                    )
                    && let Some(kana) = kana_keys::kana_key(event.code, event.modifiers & 0x22 != 0)
                {
                    Some(input::Action::Character(kana))
                } else {
                    action
                }
            }
            None if !self.kana_keys => self.keymap.tick(now / 1000),
            None => None,
        };
        let Some(key) = maybe else {
            return Ok(CONTINUE);
        };
        use input::Action as Key;
        #[cfg(feature = "fep-demo")]
        if self.frontend_key(api, ctx, key)? {
            return Ok(CONTINUE);
        }
        let action = match key {
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Character(' ') => ime::Action::Convert,
            Key::Character(_) => ime::Action::Insert,
            Key::Backspace => ime::Action::Backspace,
            Key::Enter => ime::Action::Accept,
            #[cfg(feature = "vi-fep-demo")]
            Key::Left | Key::Right | Key::Delete => {
                self.after_commit = Some(key);
                ime::Action::Accept
            }
            Key::Escape => {
                #[cfg(not(feature = "fep-demo"))]
                {
                    self.candidate = false;
                }
                ime::Action::Escape
            }
            #[cfg(not(feature = "fep-demo"))]
            Key::Command(0x3a) => {
                self.snapshot()?;
                return Ok(CONTINUE);
            }
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Command(0x3b) => ime::Action::Katakana,
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Command(0x3c) => ime::Action::Kana,
            Key::Command(0x3d) => ime::Action::LiteralNext,
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Command(0x3e) => {
                self.kana_keys = !self.kana_keys;
                ime::Action::Kana
            }
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Command(0x3f) => ime::Action::Previous,
            Key::Command(0x43) => return Ok(0),
            #[cfg(not(feature = "fep-demo"))]
            Key::Reset => {
                self.close_session(api, ctx)?;
                self.connect(api, ctx)?;
                self.candidate = false;
                self.cancelled = true;
                #[cfg(feature = "fep-demo")]
                {
                    self.classic.candidate = None;
                    self.redraw()?;
                }
                return Ok(CONTINUE);
            }
            _ => return Ok(CONTINUE),
        };
        let scalar = if let Key::Character(ch) = key {
            ch
        } else {
            '\0'
        };
        #[cfg(not(feature = "fep-demo"))]
        if action != ime::Action::Escape {
            self.cancelled = false;
        }
        let request = ime::action(self.session, action, scalar, scalar.is_ascii_uppercase());
        exchange(api, ctx, ime::SUBMIT, &request, &mut [])?;
        self.action = Some(action);
        Ok(CONTINUE)
    }

    #[cfg(not(feature = "fep-demo"))]
    fn snapshot(&mut self) -> Result<(), i32> {
        let preedit = self.receiver.preedit().0;
        let heading = if self.cancelled {
            "CANCELLED: "
        } else if self.candidate && !preedit.is_empty() {
            "CANDIDATE: "
        } else {
            "PREEDIT: "
        };
        let mut builder = text::Editor::new(&mut self.image);
        builder.insert(heading).map_err(|_| IO)?;
        builder.insert(preedit).map_err(|_| IO)?;
        builder.insert("\n\nCOMMITTED:\n").map_err(|_| IO)?;
        builder
            .insert(core::str::from_utf8(&self.line[..self.line_len]).map_err(|_| INVALID)?)
            .map_err(|_| IO)?;
        self.image_len = builder.text().len();
        self.layout = Layout::new(self.face, VIEW);
        self.drawing = true;
        self.clear = 0;
        self.present = false;
        Ok(())
    }

    #[cfg(not(feature = "fep-demo"))]
    fn draw(&mut self, api: &Api, ctx: u32, now: u64) -> Result<i32, i32> {
        let display = unsafe { Display::new(api, ctx) };
        let vfs = unsafe { vfs::Client::new(api, ctx) };
        if self.handle.is_none() {
            let caps = display.query()?;
            self.caps = Some(caps);
            self.handle = Some(display.acquire()?);
            return Ok(CONTINUE);
        }
        let mut source = VfsSource::new(&vfs, self.file.ok_or(INVALID)?);
        if self.face.glyph_count() == 0 {
            if let Some(face) = self.font.open(&mut source, now).map_err(|_| IO)? {
                self.face = face;
                self.snapshot()?;
            }
            return Ok(CONTINUE);
        }
        if let Some(fence) = self.fence {
            match display.poll(fence)? {
                Some(w::Outcome::Complete) => self.fence = None,
                Some(_) => return Err(IO),
                None => return Ok(CONTINUE),
            }
        }
        if self.present {
            self.present = false;
            self.drawing = false;
            call(api, ctx, LOG, &self.image[..self.image_len], &mut [])?;
            return Ok(CONTINUE);
        }
        let caps = self.caps.ok_or(INVALID)?;
        let handle = self.handle.ok_or(INVALID)?;
        if self.glyph.is_none() {
            if self.clear < VIEW.height {
                self.glyph = Some(Cell {
                    rect: w::Rect {
                        y: VIEW.y + self.clear,
                        height: 1,
                        ..VIEW
                    },
                    scalar: Some(' '),
                    voicing: None,
                });
                self.clear += 1;
            } else {
                let line =
                    core::str::from_utf8(&self.image[..self.image_len]).map_err(|_| INVALID)?;
                self.glyph = self.layout.next(line);
            }
        }
        if let Some(cell) = self.glyph {
            let glyph = match cell.scalar.filter(|ch| *ch != ' ') {
                Some(ch) => match self.font.glyph(&mut source, ch, now).map_err(|_| IO)? {
                    Glyph::Pending => return Ok(CONTINUE),
                    Glyph::Bitmap(bits) => Some(bits),
                    Glyph::Missing => None,
                },
                None => None,
            };
            let ink = if caps.format == w::Format::Index4 {
                Ink {
                    foreground: 1,
                    background: 0,
                }
            } else {
                Ink {
                    foreground: 0xffff,
                    background: 0,
                }
            };
            let len = render::raster(
                &mut self.packet,
                caps,
                handle.generation,
                cell,
                VIEW,
                self.face,
                glyph.as_ref(),
                Some(ASCII),
                ink,
            )?;
            if len != 0 {
                self.fence = Some(display.transfer(handle, &self.packet[..len])?);
            }
            self.glyph = None;
        } else {
            self.fence = Some(display.present(handle, VIEW)?);
            self.present = true;
        }
        Ok(CONTINUE)
    }

    #[cfg(feature = "fep-demo")]
    fn bounds(&self) -> Result<w::Rect, i32> {
        let caps = self.caps.ok_or(IO)?;
        Ok(w::Rect {
            x: 0,
            y: 0,
            width: caps.width,
            height: caps.height,
        })
    }

    #[cfg(feature = "fep-demo")]
    fn redraw(&mut self) -> Result<(), i32> {
        let bounds = self.bounds()?;
        self.classic.update(
            core::str::from_utf8(&self.line[..self.line_len]).map_err(|_| INVALID)?,
            self.cursor,
            self.receiver.preedit().0,
            self.face,
            bounds,
        )
    }

    #[cfg(feature = "fep-demo")]
    fn edit_document(&mut self, key: input::Action) -> Result<(), i32> {
        use input::Action as Key;
        let mut editor = text::Editor::resume(&mut self.line, self.line_len, self.cursor)
            .map_err(|_| INVALID)?;
        match key {
            Key::Left => editor.left(),
            Key::Right => editor.right(),
            Key::Delete => editor.delete(),
            Key::Backspace => editor.backspace(),
            Key::Enter => editor.insert("\n").map_err(|_| IO)?,
            Key::Character(ch) => editor.insert(ch.encode_utf8(&mut [0; 4])).map_err(|_| IO)?,
            _ => {}
        }
        self.cursor = editor.cursor();
        self.line_len = editor.text().len();
        self.redraw()
    }

    #[cfg(feature = "fep-demo")]
    fn frontend_key(&mut self, api: &Api, ctx: u32, key: input::Action) -> Result<bool, i32> {
        use fep_view::Mode;
        use input::Action as Key;
        match key {
            Key::Command(0x3a) => {
                let (body, status) = self.classic.report();
                call(api, ctx, LOG, body.as_bytes(), &mut [])?;
                call(api, ctx, LOG, status.as_bytes(), &mut [])?;
                return Ok(true);
            }
            Key::Command(0x40 | 0x41) => {
                self.close_session(api, ctx)?;
                self.classic.candidate = None;
                self.classic.mode = if key == Key::Command(0x41) && self.classic.mode != Mode::Off {
                    Mode::Off
                } else {
                    Mode::Direct
                };
                self.redraw()?;
                return Ok(true);
            }
            Key::Command(0x42) => {
                // Edge fixture: the application's caret is one cell from the
                // right edge on its bottom visible document row.
                let geometry = littledors_sdk::font::fep::Regions::new(
                    self.bounds()?,
                    self.face,
                    self.classic.mode != Mode::Off,
                )
                .ok_or(IO)?;
                let lines = usize::from(geometry.body.height / u16::from(self.face.metrics().1))
                    .saturating_sub(fep_view::TITLE_ROWS + 1);
                let padding = usize::from(geometry.columns - 1);
                self.line.get_mut(..lines).ok_or(IO)?.fill(b'\n');
                self.line
                    .get_mut(lines..lines + padding)
                    .ok_or(IO)?
                    .fill(b'x');
                self.line_len = lines + padding;
                self.cursor = self.line_len;
                self.redraw()?;
                return Ok(true);
            }
            Key::Reset => {
                let closed = self.close_session(api, ctx).is_ok();
                self.classic.candidate = None;
                if !closed {
                    self.classic.mode = Mode::Off;
                } else if !matches!(self.classic.mode, Mode::Direct | Mode::Off) {
                    self.connect(api, ctx)?;
                }
                self.redraw()?;
                return Ok(true);
            }
            #[cfg(not(feature = "vi-fep-demo"))]
            Key::Command(0x3b | 0x3c | 0x3e) if self.session.id == 0 => self.connect(api, ctx)?,
            #[cfg(feature = "vi-fep-demo")]
            Key::Command(0x3c) => {
                if self.session.id == 0 {
                    self.connect(api, ctx)?;
                }
                self.classic.mode = Mode::Telex;
                self.redraw()?;
                return Ok(true);
            }
            _ => {}
        }
        let direct = matches!(self.classic.mode, Mode::Direct | Mode::Off);
        #[cfg(feature = "vi-fep-demo")]
        if self.blocked {
            match key {
                Key::Escape => {
                    exchange(api, ctx, ime::CANCEL, &self.binding(), &mut [])?;
                    self.blocked = false;
                    self.after_commit = None;
                    self.action = Some(ime::Action::Escape);
                }
                Key::Backspace | Key::Delete => {
                    self.edit_document(key)?;
                    self.blocked = false;
                    self.action = Some(ime::Action::Accept);
                }
                _ => {}
            }
            return Ok(true);
        }
        #[cfg(feature = "vi-fep-demo")]
        if self.receiver.preedit().0.is_empty()
            && matches!(key, Key::Left | Key::Right | Key::Backspace | Key::Delete)
        {
            self.edit_document(key)?;
            return Ok(true);
        }
        if matches!(key, Key::Left | Key::Right) && self.receiver.preedit().0.is_empty()
            || direct && matches!(key, Key::Character(_) | Key::Enter | Key::Backspace)
        {
            self.edit_document(key)?;
            Ok(true)
        } else {
            Ok(self.session.id == 0 && key != Key::Command(0x43))
        }
    }

    #[cfg(feature = "fep-demo")]
    #[inline(never)]
    fn draw(&mut self, api: &Api, ctx: u32, now: u64) -> Result<i32, i32> {
        let display = unsafe { Display::new(api, ctx) };
        let vfs = unsafe { vfs::Client::new(api, ctx) };
        if self.handle.is_none() {
            self.caps = Some(display.query()?);
            self.handle = Some(display.acquire()?);
            return Ok(CONTINUE);
        }
        let mut source = VfsSource::new(&vfs, self.file.ok_or(IO)?);
        if self.face.glyph_count() == 0 {
            if let Some(face) = self.font.open(&mut source, now).map_err(|_| IO)? {
                self.face = face;
                self.redraw()?;
            }
            return Ok(CONTINUE);
        }
        if let Some(fence) = self.fence {
            match display.poll(fence)? {
                Some(w::Outcome::Complete) => self.fence = None,
                Some(_) => return Err(IO),
                None => return Ok(CONTINUE),
            }
        }
        let caps = self.caps.ok_or(IO)?;
        let handle = self.handle.ok_or(IO)?;
        let bounds = self.bounds()?;
        let work = if let Some((tile, clip)) = self.classic.tile {
            fep_view::Job::Paint(tile, clip)
        } else {
            self.classic.job(self.face, bounds)
        };
        match work {
            fep_view::Job::Done => {}
            fep_view::Job::Present(rect) => {
                self.fence = Some(display.present(handle, rect)?);
                self.classic.presented();
            }
            fep_view::Job::Paint(tile, clip) => {
                self.classic.tile = Some((tile, clip));
                let bits = match tile.cell.scalar.filter(|&ch| ch != ' ') {
                    Some(ch) => match self.font.glyph(&mut source, ch, now).map_err(|_| IO)? {
                        Glyph::Pending => return Ok(CONTINUE),
                        Glyph::Bitmap(bits) => Some(bits),
                        Glyph::Missing => None,
                    },
                    None => None,
                };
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
                let length = render::raster(
                    &mut self.packet,
                    caps,
                    handle.generation,
                    tile.cell,
                    clip,
                    self.face,
                    bits.as_ref(),
                    Some(ASCII),
                    ink,
                )?;
                if length != 0 {
                    self.fence = Some(display.transfer(handle, &self.packet[..length])?);
                }
                self.classic.tile = None;
            }
        }
        Ok(CONTINUE)
    }

    fn stop(&mut self, api: &Api, ctx: u32) -> Result<(), i32> {
        let session = self.close_session(api, ctx);
        let display = self.handle.take().map_or(Ok(()), |handle| {
            unsafe { Display::new(api, ctx) }.stop(handle)
        });
        let file = self.file.take().map_or(Ok(()), |file| {
            unsafe { vfs::Client::new(api, ctx) }.close(file)
        });
        let focus = self.focus.take().map_or(Ok(()), |focus| {
            unsafe { input::Client::new(api, ctx) }.release(focus)
        });
        session.and(display).and(file).and(focus)
    }
}

/// # Safety
/// The loader supplies the current XAP's table and serializes calls.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.module_entry")]
pub unsafe extern "C" fn module_entry(api: *const Api, ctx: u32, op: u32, _: u32) -> i32 {
    let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
        return INVALID;
    };
    let app = unsafe { &mut *core::ptr::addr_of_mut!(APP) };
    let mut run = || {
        if matches!(op, STOP | DEINIT) {
            return app.stop(api, ctx).map(|_| 0);
        }
        let mut clock = [0; 8];
        call(api, ctx, io::MONOTONIC, &io::VERSION, &mut clock)?;
        let now = u64::from_le_bytes(clock);
        match op {
            INIT => app.init(api, ctx, now).map(|_| 0),
            STEP if app.drawing() || app.face.glyph_count() == 0 => app.draw(api, ctx, now),
            STEP => app.edit(api, ctx, now),
            _ => Err(INVALID),
        }
    };
    match run() {
        Ok(value) => value,
        Err(BUSY) => CONTINUE,
        Err(error) => error,
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
