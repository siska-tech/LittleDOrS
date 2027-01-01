//! Shared XAP shell: maps the standard apps onto existing SDK ABI only.
//!
//! | need | existing ABI |
//! |---|---|
//! | keys | Input 1.0 ACQUIRE/POLL/RELEASE + SDK `Keymap` |
//! | pixels | Display 1.0 via `littledors-gui` `SdkDisplaySink` + `BandPresenter` (one op per turn) |
//! | glyphs | VFS immutable MAP of `/assets/face.ldf` (RP2350 GENERAL) + `Ldf1Font` |
//! | files | VFS 1.0 + VFS 1.1 (async, POLL) |
//! | time | `io::MONOTONIC` (uptime only; no RTC exists) |
//! | result line | `LOG` (the Shell runs it when launched in the editor slot) |
//! | IME | foreground IME 1.0 (`ime::Client`, FOREGROUND + op), bound to the input focus |
use littledors_gui::ldf1::Ldf1Font;
use littledors_gui::render::{BandPresenter, DirtyList};
use littledors_gui::sdk_sink::SdkDisplaySink;
use littledors_sdk::display::{self as w, Caps, Format, Handle};
use littledors_sdk::font::render::Display;
use littledors_sdk::input::{self, Focus, Keymap, Layout};
use littledors_sdk::vfs::{self, immutable::Mapping, v11};
use littledors_sdk::{Api, BUSY, CONTINUE, DEINIT, INIT, INVALID, IO, LOG, STEP, STOP, io};
use stdapps::sys::{Entry, Features, Info, Mutation, Started, System};
use stdapps::ui::{Ctx, Key, Lang, Theme};
use stdapps::{App, Effect};

use littledors_sdk::launch;

pub fn call(api: &Api, ctx: u32, op: u32, data: &[u8], reply: &mut [u8]) -> Result<usize, i32> {
    let r = unsafe { (api.dispatch)(ctx, op, data.as_ptr(), data.len() as u32, reply.as_mut_ptr(), reply.len() as u32) };
    if r < 0 { Err(r) } else { Ok(r as usize) }
}

const PENDING: usize = 4;

/// `System` over the SDK clients. Completions are kept in a small table so
/// the apps can hold plain ids.
pub struct Sys<'a> {
    api: &'a Api,
    ctx: u32,
    pending: &'a mut [Option<(v11::Completion, bool)>; PENDING],
    /// Input focus generation (0 before ACQUIRE or after RELEASE).
    focus: u32,
    drawing: bool,
}

impl Sys<'_> {
    fn vfs(&self) -> vfs::Client<'_> {
        unsafe { vfs::Client::new(self.api, self.ctx) }
    }
    /// VFS 1.1 calls are methods of the same SDK client.
    fn v11(&self) -> vfs::Client<'_> {
        self.vfs()
    }
}

impl System for Sys<'_> {
    fn ime(&mut self, op: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        unsafe { littledors_sdk::ime::Client::new(self.api, self.ctx) }.exchange(op, input, output)
    }

    fn audio(&mut self, request: &[u8], reply: &mut [u8; littledors_sdk::audio::RESPONSE]) -> Result<(), i32> {
        call(self.api, self.ctx, littledors_sdk::audio::DISPATCH, request, reply).map(|_| ())
    }

    fn focus(&mut self) -> u32 {
        self.focus
    }

    fn now_ms(&mut self) -> u64 {
        let mut clock = [0; 8];
        // The Core fills the 8 bytes and returns 0 (hardware_resources.rs).
        match call(self.api, self.ctx, io::MONOTONIC, &io::VERSION, &mut clock) {
            Ok(_) => u64::from_le_bytes(clock) / 1000,
            Err(_) => 0,
        }
    }

    fn read_dir(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32> {
        let mut out = [0u8; 8 + stdapps::sys::NAME_MAX];
        let Some((dir, name)) = self.vfs().read_dir(path, index, &mut out)? else { return Ok(None) };
        let mut full = [0u8; stdapps::sys::PATH_MAX];
        let mut size = 0;
        let mut read_only = false;
        let n = path.len() + 1 + name.len();
        if n <= full.len() {
            full[..path.len()].copy_from_slice(path.as_bytes());
            let mut at = path.len();
            if !path.ends_with('/') {
                full[at] = b'/';
                at += 1;
            }
            full[at..at + name.len()].copy_from_slice(name.as_bytes());
            if let Ok(p) = core::str::from_utf8(&full[..at + name.len()])
                && let Ok(m) = self.vfs().stat(p)
            {
                size = m.size;
                read_only = m.read_only;
            }
        }
        Ok(Some(Entry::new(name, dir, read_only, size)))
    }

    fn drawing(&self) -> bool {
        self.drawing
    }

    fn read_name(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32> {
        let mut out = [0u8; 8 + stdapps::sys::NAME_MAX];
        Ok(self.vfs().read_dir(path, index, &mut out)?.map(|(dir, name)| Entry::new(name, dir, false, 0)))
    }

    fn stat(&mut self, path: &str) -> Result<Entry, i32> {
        let m = self.vfs().stat(path)?;
        Ok(Entry::new(path.rsplit('/').next().unwrap_or(""), m.directory, m.read_only, m.size))
    }

    fn open(&mut self, path: &str) -> Result<u64, i32> {
        self.vfs().open(path).map(|f| f.token())
    }

    fn read(&mut self, file: u64, buf: &mut [u8]) -> Result<usize, i32> {
        self.vfs().read(vfs::FileId::from_token(file), buf)
    }

    fn close(&mut self, file: u64) -> Result<(), i32> {
        self.vfs().close(vfs::FileId::from_token(file))
    }

    fn seek(&mut self, file: u64, at: u32) -> Result<(), i32> {
        self.vfs().seek(vfs::FileId::from_token(file), at)
    }

    fn features(&mut self) -> Option<Features> {
        let f = self.v11().features().ok()?;
        Some(Features { writable: f.flags & v11::WRITABLE_VOLUME != 0, granted: f.flags & v11::WRITE_GRANTED != 0, max_io: f.max_io })
    }

    fn start(&mut self, m: Mutation<'_>) -> Result<Started, i32> {
        let c = self.v11();
        let is_open = matches!(m, Mutation::Open(..));
        let started = match m {
            Mutation::Mkdir(p) => c.mkdir(p),
            Mutation::Remove(p) => c.remove(p),
            Mutation::Rename(a, b) => c.rename(a, b),
            Mutation::Open(p, flags) => c.open_ex(p, flags),
            Mutation::Write(t, d) => c.write(vfs::FileId::from_token(t), d),
            Mutation::Sync(t) => c.sync(vfs::FileId::from_token(t)),
        }?;
        match started {
            v11::Started::Done(n) => Ok(Started::Done(n as u64)),
            v11::Started::Pending(completion) => {
                let slot = self.pending.iter().position(Option::is_none).ok_or(BUSY)?;
                self.pending[slot] = Some((completion, is_open));
                Ok(Started::Pending(slot as u64))
            }
        }
    }

    fn poll(&mut self, completion: u64) -> Result<Option<u64>, i32> {
        let slot = usize::try_from(completion).map_err(|_| INVALID)?;
        let (c, is_open) = self.pending.get(slot).copied().flatten().ok_or(INVALID)?;
        let mut out = [0u8; 8];
        let result = self.v11().poll(c, &mut out);
        match result {
            Ok(None) => Ok(None),
            Ok(Some(n)) => {
                self.pending[slot] = None;
                if is_open { vfs::Client::opened(&out).map(|f| Some(f.token())) } else { Ok(Some(n as u64)) }
            }
            Err(e) => {
                self.pending[slot] = None;
                Err(e)
            }
        }
    }

    fn emit(&mut self, text: &str) -> Result<(), i32> {
        call(self.api, self.ctx, LOG, text.as_bytes(), &mut []).map(|_| ())
    }

    /// Memory inventory 1.0 (existing app ABI). Anything it does not
    /// answer stays `None`/empty and is shown as unknown; there is no app
    /// ABI for the OS version, an RTC or a battery.
    fn info(&mut self) -> Info {
        use littledors_sdk::memory_inventory as inv;
        let mut info = Info::default();
        let mut reply = [0u8; inv::SUMMARY_BYTES];
        if call(self.api, self.ctx, inv::SUMMARY, &[1, 0, 4, inv::FAST], &mut reply) == Ok(inv::SUMMARY_BYTES)
            && let Some(s) = inv::Summary::decode(&reply)
            && s.state == inv::ONLINE
        {
            // 520 KiB of SRAM is an RP2350, 264 KiB an RP2040 (Core source).
            info.board = match s.physical {
                0x8_2000 => "RP2350",
                0x4_2000 => "RP2040",
                _ => "",
            };
            info.profile = Some(match s.profile {
                inv::STANDARD => "STANDARD",
                inv::MINIMAL => "MINIMAL",
                inv::GENERAL => "GENERAL",
                inv::LARGE_APP => "LARGE_APP",
                _ => "?",
            });
            // An RP2040 STANDARD Core leaves the Arena fields at zero.
            if s.free != 0 || s.live != 0 {
                info.arena_free = Some(s.free);
            }
        }
        let mut region = [0u8; inv::REGION_BYTES];
        if info.arena_free.is_some()
            && call(self.api, self.ctx, inv::REGION, &[1, 0, 4, inv::ARENA], &mut region) == Ok(inv::REGION_BYTES)
            && let Some(r) = inv::Region::decode(&region)
            && r.bytes != 0
            && r.bytes != inv::UNKNOWN
        {
            info.arena_total = Some(r.bytes);
        }
        // Lifecycle 1.0 SYSTEM: the OS name and version (app-lifecycle Cores).
        let mut reply = [0u8; 8 + VERSION_MAX];
        if let Ok(n) = call(self.api, self.ctx, launch::SYSTEM, &[], &mut reply)
            && n > 8
            && let Ok(text) = core::str::from_utf8(&reply[8..n])
        {
            // SAFETY: single-threaded XAP; VERSION is only written here and
            // read through the returned &'static str until the next info().
            let version = unsafe { &mut *core::ptr::addr_of_mut!(VERSION) };
            version[..text.len()].copy_from_slice(text.as_bytes());
            info.version = core::str::from_utf8(&version[..text.len()]).ok();
            info.abi = Some([reply[0], reply[1]]);
            info.lifecycle = Some([reply[2], reply[3]]);
            info.device = match reply[4] {
                launch::BOARD_PICOCALC_RP2350 => "PicoCalc RP2350",
                launch::BOARD_PICOCALC_RP2040 => "PicoCalc RP2040",
                _ => "",
            };
        }
        // XMEM PSRAM status (0.2.0+ ABI v1.1): gracefully omitted on non-PSRAM boards.
        let xmem = littledors_sdk::psram::PsramClient::new(self.api, self.ctx);
        if let Ok(caps) = xmem.capabilities()
            && caps.present
        {
            info.psram_total = Some(caps.capacity_bytes);
            info.psram_profile = Some(match caps.profile {
                littledors_sdk::extended_memory::PROFILE_SAFE => "SAFE",
                littledors_sdk::extended_memory::PROFILE_PRODUCT => "PRODUCT",
                littledors_sdk::extended_memory::PROFILE_STRETCH => "STRETCH",
                _ => "CUSTOM",
            });
            if let Ok(pi) = xmem.info() {
                info.psram_free = Some(pi.free);
            }
            if let Ok(ps) = xmem.stats() {
                info.psram_errors = ps.errors;
            }
        }
        info
    }

    fn launch(&mut self) -> Option<stdapps::sys::Launch> {
        let mut frame = [0u8; launch::FRAME_BYTES];
        (call(self.api, self.ctx, launch::FRAME, &[], &mut frame) == Ok(launch::FRAME_BYTES))
            .then(|| stdapps::sys::Launch::from_bytes(frame))
    }

    fn save_session(&mut self, state: &[u8]) -> Result<(), i32> {
        call(self.api, self.ctx, launch::STATE_SAVE, state, &mut []).map(|_| ())
    }

    fn request(&mut self, kind: u8, path: &str, argument: &str) -> Result<(), i32> {
        let mut bytes = [0u8; launch::REQUEST_HEADER + launch::PATH_BYTES + launch::ARG_BYTES];
        let n = launch::request(kind, path.as_bytes(), argument.as_bytes(), &mut bytes)
            .ok_or(littledors_sdk::INVALID)?;
        call(self.api, self.ctx, launch::REQUEST, &bytes[..n], &mut []).map(|_| ())
    }
}

const VERSION_MAX: usize = 48;
static mut VERSION: [u8; VERSION_MAX] = [0; VERSION_MAX];

/// The app lives inside the static Shell from the first byte of the image:
/// `Shell::new(App::new())` is evaluated at compile time, so INIT never
/// builds the (large) app value on the 8 KiB process stack.
///
/// `BAND` is the drawing buffer: the Display request header and at least one
/// row of 640 B. More rows make drawing cheaper, not the transfers larger.
pub struct Shell<A: App + 'static, const BAND: usize = { band(1) }> {
    pub app: A,
    started: bool,
    focus: Option<Focus>,
    keymap: Keymap,
    mapping: Option<Mapping>,
    font: Option<Ldf1Font<'static>>,
    caps: Option<Caps>,
    handle: Option<Handle>,
    presenter: BandPresenter,
    dirty: DirtyList<{ stdapps::DAMAGE_RECTS }>,
    hashes: [u32; 320],
    /// Display request header + rows, rendered in place (APP-7).
    band: [u8; BAND],
    pending: [Option<(v11::Completion, bool)>; PENDING],
    exit: bool,
    /// APP-8: from /etc/sysmgr.cfg at INIT, then the app's `ui_prefs`.
    lang: Lang,
    theme: Theme,
}

/// Buffer size for `rows` full-width rows.
pub const fn band(rows: usize) -> usize {
    littledors_sdk::display::HEADER + rows * w::MAX_TRANSFER
}

impl<A: App + 'static, const BAND: usize> Shell<A, BAND> {
    pub const fn new(app: A) -> Self {
        Self {
            app,
            started: false,
            focus: None,
            keymap: Keymap::new(Layout::Us, 0),
            mapping: None,
            font: None,
            caps: None,
            handle: None,
            presenter: BandPresenter::new(),
            dirty: DirtyList::new(320, 320, 1),
            hashes: [0; 320],
            band: [0; BAND],
            pending: [None; PENDING],
            exit: false,
            lang: Lang::En,
            theme: Theme::LIGHT,
        }
    }

    fn init(&mut self, api: &Api, ctx: u32) -> Result<i32, i32> {
        let keys = unsafe { input::Client::new(api, ctx) };
        let focus = keys.acquire()?;
        self.keymap = Keymap::new(Layout::Us, focus.generation());
        self.focus = Some(focus);
        let vfs = unsafe { vfs::Client::new(api, ctx) };
        let mapping = vfs.map_immutable("/assets/face.ldf")?;
        // The Core pins this read-only range for this foreground owner until
        // UNMAP in stop(); the font is dropped first.
        let bytes: &'static [u8] = unsafe { core::slice::from_raw_parts(mapping.address as *const u8, mapping.length as usize) };
        let Some(font) = Ldf1Font::open(bytes, 2) else {
            vfs.unmap_immutable(mapping)?;
            return Err(IO);
        };
        self.font = Some(font);
        self.mapping = Some(mapping);
        let display = unsafe { Display::new(api, ctx) };
        let caps = display.query()?;
        if caps.format != Format::Rgb565 || caps.width != 320 || caps.height < 320 || !caps.partial {
            return Err(littledors_sdk::UNSUPPORTED);
        }
        self.handle = Some(display.acquire()?);
        self.caps = Some(caps);
        let focus = self.focus.as_ref().map_or(0, Focus::generation);
        let mut sys = Sys { api, ctx, pending: &mut self.pending, focus, drawing: false };
        let prefs = stdapps::prefs::Prefs::load(&mut sys);
        self.lang = prefs.lang.unwrap_or(Lang::En);
        self.theme = prefs.theme().unwrap_or(Theme::LIGHT);
        let _ = self.app.start(&mut sys);
        self.started = true;
        self.dirty.mark_all();
        Ok(0)
    }

    fn step(&mut self, api: &Api, ctx: u32) -> Result<i32, i32> {
        let (theme, lang) = (self.theme, self.lang);
        let (true, Some(font), Some(caps), Some(handle)) = (self.started, self.font.as_ref(), self.caps, self.handle) else {
            return Err(INVALID);
        };
        let app = &mut self.app;
        let c = Ctx { font, lang, theme };
        let focus = self.focus.as_ref().map_or(0, Focus::generation);
        let drawing = self.presenter.busy() || !self.dirty.as_slice().is_empty();
        let mut sys = Sys { api, ctx, pending: &mut self.pending, focus, drawing };
        // Keymap expects monotonic milliseconds (crates/littledors-sdk/src/input/keymap.rs).
        let now = sys.now_ms();
        if !self.exit {
            let keys = unsafe { input::Client::new(api, ctx) };
            let focus = self.focus.as_ref().ok_or(INVALID)?;
            let action = match keys.poll(focus)? {
                Some(event) => self.keymap.event(event, now),
                None => self.keymap.tick(now),
            };
            let mut effect = Effect::None;
            if let Some(key) = action.and_then(Key::from_action) {
                effect = app.key(key, &mut sys, &c);
            }
            effect = effect.or(app.tick(&mut sys, &c));
            match effect {
                Effect::Exit => self.exit = true,
                Effect::Repaint => self.dirty.mark_all(),
                Effect::Damage(d) => d.as_slice().iter().for_each(|&r| self.dirty.push(r)),
                Effect::None => {}
            }
            if let Some((l, t)) = app.ui_prefs()
                && (l, t) != (lang, theme)
            {
                self.lang = l;
                self.theme = t;
                self.dirty.mark_all();
            }
        }
        if self.exit && !self.presenter.busy() {
            return Ok(0);
        }
        let display = unsafe { Display::new(api, ctx) };
        let mut sink = SdkDisplaySink::new(display, caps, handle);
        match self.presenter.step_cached(&mut sink, &mut self.dirty, &mut self.band, &mut self.hashes, |pb, band| app.paint(pb, band, &c)) {
            Ok(_) | Err(BUSY) => Ok(CONTINUE),
            Err(e) => {
                self.presenter.reset();
                self.hashes = [0; 320];
                Err(e)
            }
        }
    }

    fn stop(&mut self, api: &Api, ctx: u32) -> Result<i32, i32> {
        self.started = false;
        self.font = None;
        if let Some(handle) = self.handle.take() {
            let _ = unsafe { Display::new(api, ctx) }.stop(handle);
        }
        if let Some(mapping) = self.mapping.take() {
            let _ = unsafe { vfs::Client::new(api, ctx) }.unmap_immutable(mapping);
        }
        if let Some(focus) = self.focus.take() {
            let _ = unsafe { input::Client::new(api, ctx) }.release(focus);
        }
        self.presenter.reset();
        Ok(0)
    }

    /// # Safety
    /// Called only from `module_entry`, which the loader serializes.
    pub unsafe fn entry(&mut self, api: *const Api, ctx: u32, op: u32) -> i32 {
        let Some(api) = (unsafe { api.as_ref() }).filter(|api| api.compatible(0)) else {
            return INVALID;
        };
        let result = match op {
            INIT => self.init(api, ctx),
            STEP => self.step(api, ctx),
            STOP | DEINIT => self.stop(api, ctx),
            _ => Ok(0),
        };
        match result {
            Ok(r) => r,
            Err(BUSY) => CONTINUE,
            Err(e) => e,
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
