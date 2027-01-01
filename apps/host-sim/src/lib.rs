//! Host harness. The display path is the real one: apps paint through the
//! `littledors-gui` `BandPresenter` (one Display operation per turn) into the
//! existing `VirtualDisplay`, which enforces the Display ABI 1.0 640 B /
//! single-fence contract. Results are host-model evidence only, never
//! hardware evidence.
pub mod ime_mock;

use littledors_gui::backend::VirtualDisplay;
use littledors_gui::ldf1::Ldf1Font;
use littledors_gui::render::{BandPresenter, DirtyList, PresentStep, Rect};
use littledors_sdk::display::{Caps, Format};
use std::collections::BTreeMap;
use stdapps::sys::{Entry, Features, Info, Mutation, Started, System, open, status};
use stdapps::ui::{Ctx, Key, Lang, Theme};
use stdapps::{App, Effect};

pub const W: usize = 320;
pub const H: usize = 320;

/// A report of a test: `target/reports/NAME`.
pub fn report(name: &str, bytes: impl AsRef<[u8]>) {
    let dir = repo().join("target/reports");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), bytes).unwrap();
}

pub fn repo() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// 8×16 Unifont-JP LDF1 shipped in the SDK template, or the 6×13 face that
/// `scripts/make-compact-ldf1.mjs` generates into `target/standard-apps`.
pub fn face(compact: bool) -> Vec<u8> {
    let path = if compact {
        repo().join("target/standard-apps/face13.ldf")
    } else {
        repo().join("sdk/template/assets/phase9/mixed.ldf")
    };
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

// ------------------------------------------------------------------ VFS ----

#[derive(Clone)]
struct Node {
    dir: bool,
    data: Vec<u8>,
}

struct Handle {
    path: String,
    pos: usize,
    write: bool,
}

pub struct MemFs {
    nodes: BTreeMap<String, Node>,
    handles: BTreeMap<u64, Handle>,
    next: u64,
    pending: BTreeMap<u64, (u32, Result<u64, i32>)>,
    pub features: Option<Features>,
    /// Product rules: see [`Self::product`].
    pub card: bool,
    pub locked: bool,
    /// Polls before an asynchronous mutation completes (0 = synchronous).
    pub delay: u32,
    pub now: u64,
    /// Milliseconds that a directory entry or an open of the card takes.
    pub lag: u64,
    pub emitted: Vec<String>,
    /// Fail the next mutation with this status (fault injection).
    pub fail_next: Option<i32>,
    pub mutations: u32,
    /// Test fixture only: an RTC / battery the device does not have, to
    /// exercise the "show only when available" branches.
    pub clock: Option<stdapps::sys::WallClock>,
    pub battery: Option<u8>,
    /// VFS calls made (start-up cost of an app).
    pub calls: u32,
    /// The Core's lifecycle launch stack when `HOME=` is configured.
    pub lifecycle: Option<littledors_runtime::launch::LaunchStack>,
    /// Test fixture: the OS version text lifecycle SYSTEM reports.
    pub version: Option<&'static str>,
    /// The foreground IME supervisor and engine (APP-14); `None`: a Core
    /// without the IME product, every request UNSUPPORTED.
    pub ime: Option<ime_mock::MockIme>,
    /// Audio 1.0 at 16 kHz mono with a strict owner check; `None`: no audio.
    pub audio: Option<MockAudio>,
}

/// What an Audio 1.0 client did.
#[derive(Default, Debug)]
pub struct MockAudio {
    pub session: Option<u32>,
    pub playing: bool,
    pub samples: Vec<i16>,
    pub starts: u32,
    pub acquired: u32,
    /// Refuse ACQUIRE, as while another owner plays.
    pub taken: bool,
}

fn parent(p: &str) -> &str {
    match p.rfind('/') {
        Some(0) => "/",
        Some(i) => &p[..i],
        None => "/",
    }
}

impl MemFs {
    /// Configure `HOME=` and start the lifecycle, as the Core does at boot.
    pub fn with_home(mut self, home: &str) -> Self {
        let mut stack = littledors_runtime::launch::LaunchStack::new();
        stack.configure(Some(home.as_bytes()));
        assert!(stack.begin(), "HOME= rejected");
        self.lifecycle = Some(stack);
        self
    }

    /// The Core's next step: the path at the top of the launch stack.
    pub fn next_app(&mut self) -> Option<String> {
        let mut path = [0u8; littledors_sdk::launch::PATH_BYTES];
        let n = self.lifecycle.as_mut()?.top(&mut path)?;
        Some(String::from_utf8(path[..n].to_vec()).unwrap())
    }

    /// The running app has exited with `status` (lease released).
    pub fn exit_app(&mut self, status: i32) -> littledors_runtime::launch::Request {
        self.lifecycle.as_mut().expect("lifecycle").exited(status)
    }

    /// The top app could not be started.
    pub fn start_failed(&mut self, status: i32) -> bool {
        self.lifecycle.as_mut().expect("lifecycle").start_failed(status)
    }

    pub fn new(writable: bool) -> Self {
        let mut fs = Self {
            nodes: BTreeMap::new(),
            handles: BTreeMap::new(),
            next: 1,
            pending: BTreeMap::new(),
            features: Some(Features { writable, granted: writable, max_io: 512 }),
            card: false,
            locked: false,
            delay: 0,
            now: 0,
            lag: 0,
            emitted: Vec::new(),
            fail_next: None,
            mutations: 0,
            clock: None,
            battery: None,
            calls: 0,
            lifecycle: None,
            version: None,
            ime: None,
            audio: None,
        };
        fs.mkdir_p("/");
        fs
    }

    /// The directory layout seen on the Stage 4D GENERAL media, with sample files.
    pub fn sample(writable: bool) -> Self {
        let mut fs = Self::new(writable);
        for d in ["/bin", "/apps", "/app", "/assets", "/data", "/docs", "/etc", "/sys"] {
            fs.mkdir_p(d);
        }
        for f in ["calc.xap", "files.xap", "editor.xap", "launcher.xap", "littwren.xap", "border.xap", "hello.xap", "mem.xap", "shell.xap"] {
            fs.file(&format!("/bin/{f}"), &vec![0; 4096 + f.len() * 512]);
        }
        fs.file("/apps/megademo.xap", &[0; 65536]);
        fs.file("/assets/face.ldf", &[0; 260592]);
        fs.file("/docs/readme.txt", "LittleDOʳS 標準アプリ / Ứng dụng chuẩn\n".as_bytes());
        fs.file("/docs/ノート.txt", "日本語のファイル名".as_bytes());
        fs.file("/data/report-2026.csv", b"a,b\n1,2\n");
        fs.file("/CONFIG.SYS", b"MEMORY=GENERAL\n");
        fs
    }

    pub fn mkdir_p(&mut self, path: &str) {
        self.nodes.insert(path.to_string(), Node { dir: true, data: Vec::new() });
    }

    /// Remove a path and everything under it (e.g. pull the SD card: "/sd").
    pub fn remove_tree(&mut self, path: &str) {
        let prefix = format!("{path}/");
        self.nodes.retain(|p, _| p != path && !p.starts_with(&prefix));
    }

    pub fn file(&mut self, path: &str, data: &[u8]) {
        self.nodes.insert(path.to_string(), Node { dir: false, data: data.to_vec() });
    }

    pub fn exists(&self, path: &str) -> bool {
        self.nodes.contains_key(path)
    }

    pub fn data(&self, path: &str) -> Option<&[u8]> {
        self.nodes.get(path).map(|n| n.data.as_slice())
    }

    pub fn paths(&self) -> Vec<String> {
        self.nodes.keys().cloned().collect()
    }

    /// Under /sd names match case-insensitively, as on the Core's FAT
    /// reader; elsewhere (LittleFS) they match exactly.
    fn resolve(&self, path: &str) -> String {
        if self.nodes.contains_key(path) || !(path == "/sd" || path.starts_with("/sd/")) {
            return path.to_string();
        }
        self.nodes.keys().find(|k| k.eq_ignore_ascii_case(path)).cloned().unwrap_or_else(|| path.to_string())
    }

    fn children(&self, dir: &str) -> Vec<(String, Node)> {
        self.nodes
            .iter()
            .filter(|(p, _)| p.as_str() != "/" && parent(p) == dir)
            .map(|(p, n)| (p.rsplit('/').next().unwrap_or("").to_string(), n.clone()))
            .collect()
    }

    fn writable(&self) -> bool {
        self.features.is_some_and(|f| f.can_write())
    }

    /// The product: a read-only internal volume, a card that can be written
    /// (`locked`: not after an interrupted write).
    pub fn product() -> Self {
        let mut fs = Self::sample(true);
        fs.card = true;
        fs.mkdir_p("/sd");
        fs
    }

    fn path_writable(&self, path: &str) -> bool {
        self.writable() && (!self.card || !self.locked && (path == "/sd" || path.starts_with("/sd/")))
    }

    /// The rules of the Core for a card: only /sd/data, no directory change
    /// while any file of the card is open, no replacing rename.
    fn card_rules(&self, m: &Mutation<'_>) -> Result<(), i32> {
        let (Mutation::Mkdir(p) | Mutation::Remove(p) | Mutation::Open(p, _) | Mutation::Rename(p, _)) = m else { return Ok(()) };
        let own = |p: &str| p.split('/').nth(1) == Some("sd") && p.split('/').nth(2).is_some_and(|d| d.eq_ignore_ascii_case("data"));
        if !self.path_writable(p) || !own(p) || matches!(m, Mutation::Rename(_, to) if !own(to)) {
            return Err(status::READ_ONLY);
        }
        if self.handles.values().any(|h| h.path.starts_with("/sd/") && (h.write || h.path.split('/').count() > 3)) {
            return Err(status::BUSY);
        }
        if matches!(m, Mutation::Rename(_, to) if self.exists(&self.resolve(to))) {
            return Err(status::EXISTS);
        }
        Ok(())
    }

    fn mutate(&mut self, m: Mutation<'_>) -> Result<u64, i32> {
        if let Some(code) = self.fail_next.take() {
            return Err(code);
        }
        if !self.writable() && !matches!(m, Mutation::Write(..) | Mutation::Sync(_)) {
            return Err(status::READ_ONLY);
        }
        if self.card {
            self.card_rules(&m)?;
        }
        self.mutations += 1;
        match m {
            Mutation::Mkdir(p) => {
                if self.exists(p) {
                    return Err(status::EXISTS);
                }
                if !self.nodes.get(parent(p)).is_some_and(|n| n.dir) {
                    return Err(status::NOT_FOUND);
                }
                self.mkdir_p(p);
                Ok(0)
            }
            Mutation::Remove(p) => {
                let node = self.nodes.get(p).ok_or(status::NOT_FOUND)?;
                if node.dir && !self.children(p).is_empty() {
                    return Err(status::NOT_EMPTY);
                }
                self.nodes.remove(p);
                Ok(0)
            }
            Mutation::Rename(a, b) => {
                let node = self.nodes.get(a).cloned().ok_or(status::NOT_FOUND)?;
                if let Some(old) = self.nodes.get(b)
                    && old.dir != node.dir
                {
                    return Err(status::EXISTS);
                }
                if node.dir {
                    let moved: Vec<String> = self.nodes.keys().filter(|k| k.starts_with(&format!("{a}/"))).cloned().collect();
                    for k in moved {
                        let n = self.nodes.remove(&k).unwrap();
                        self.nodes.insert(format!("{b}{}", &k[a.len()..]), n);
                    }
                }
                self.nodes.remove(a);
                self.nodes.insert(b.to_string(), node);
                Ok(0)
            }
            Mutation::Open(p, flags) => {
                let exists = self.exists(p);
                if exists && flags & open::EXCLUSIVE != 0 {
                    return Err(status::EXISTS);
                }
                if !exists {
                    if flags & open::CREATE == 0 {
                        return Err(status::NOT_FOUND);
                    }
                    self.file(p, &[]);
                } else if flags & open::TRUNCATE != 0 {
                    self.file(p, &[]);
                }
                let h = self.next;
                self.next += 1;
                self.handles.insert(h, Handle { path: p.to_string(), pos: 0, write: flags & open::WRITE != 0 });
                Ok(h)
            }
            Mutation::Write(h, data) => {
                let handle = self.handles.get_mut(&h).ok_or(status::INVALID)?;
                if !handle.write {
                    return Err(status::READ_ONLY);
                }
                let node = self.nodes.get_mut(&handle.path).ok_or(status::STALE)?;
                let end = node.data.len().max(handle.pos + data.len());
                node.data.resize(end, 0);
                node.data[handle.pos..handle.pos + data.len()].copy_from_slice(data);
                handle.pos += data.len();
                Ok(data.len() as u64)
            }
            Mutation::Sync(h) => self.handles.get(&h).map(|_| 0).ok_or(status::INVALID),
        }
    }
}

impl System for MemFs {
    fn ime(&mut self, op: u32, input: &[u8], output: &mut [u8]) -> Result<usize, i32> {
        match self.ime.as_mut() {
            Some(ime) => ime.call(op, input, output),
            None => Err(status::UNSUPPORTED),
        }
    }

    fn focus(&mut self) -> u32 {
        self.ime.as_ref().map_or(0, |ime| ime.focus)
    }

    fn now_ms(&mut self) -> u64 {
        self.now
    }

    fn read_dir(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32> {
        self.calls += 1;
        if path.starts_with("/sd") {
            self.now += self.lag;
        }
        if !self.nodes.get(path).ok_or(status::NOT_FOUND)?.dir {
            return Err(status::INVALID);
        }
        let ro = !self.path_writable(path);
        Ok(self.children(path).get(index as usize).map(|(name, n)| Entry::new(name, n.dir, ro, n.data.len() as u32)))
    }

    fn stat(&mut self, path: &str) -> Result<Entry, i32> {
        self.calls += 1;
        let path = &self.resolve(path);
        let n = self.nodes.get(path).ok_or(status::NOT_FOUND)?;
        Ok(Entry::new(path.rsplit('/').next().unwrap_or(""), n.dir, !self.path_writable(path), n.data.len() as u32))
    }

    fn open(&mut self, path: &str) -> Result<u64, i32> {
        self.calls += 1;
        let path = &self.resolve(path);
        if self.nodes.get(path).ok_or(status::NOT_FOUND)?.dir {
            return Err(status::INVALID);
        }
        let h = self.next;
        self.next += 1;
        self.handles.insert(h, Handle { path: path.to_string(), pos: 0, write: false });
        Ok(h)
    }

    fn read(&mut self, file: u64, buf: &mut [u8]) -> Result<usize, i32> {
        self.calls += 1;
        let h = self.handles.get_mut(&file).ok_or(status::INVALID)?;
        let data = &self.nodes.get(&h.path).ok_or(status::STALE)?.data;
        let n = buf.len().min(data.len().saturating_sub(h.pos));
        buf[..n].copy_from_slice(&data[h.pos..h.pos + n]);
        h.pos += n;
        Ok(n)
    }

    fn close(&mut self, file: u64) -> Result<(), i32> {
        self.calls += 1;
        self.handles.remove(&file).map(|_| ()).ok_or(status::INVALID)
    }

    fn audio(&mut self, request: &[u8], reply: &mut [u8; 32]) -> Result<(), i32> {
        use littledors_sdk::audio as a;
        let m = self.audio.as_mut().ok_or(status::UNSUPPORTED)?;
        assert!((a::HEADER..=a::HEADER + a::MAX_WRITE).contains(&request.len()));
        let word = |i: usize| u32::from_le_bytes(request[i..i + 4].try_into().unwrap());
        let op = request[2];
        if op == a::QUERY {
            *reply = a::Caps {
                backend: a::Backend::Pwm, rate: 16_000, ring_frames: 2048, channels: 2, voices: 4, output_bits: 8,
                flags: a::CAP_PCM | a::CAP_VOLUME, device_rate: 16_000, latency_frames: 256,
            }
            .encode();
            return Ok(());
        }
        let mut value = 0;
        if op == a::ACQUIRE {
            if m.taken || m.session.is_some() {
                return Err(status::NO_RESOURCE);
            }
            m.acquired += 1;
            m.session = Some(m.acquired);
            value = m.acquired;
        } else {
            assert_eq!(Some(word(4)), m.session, "stale session");
        }
        match op {
            a::WRITE => {
                let data = &request[a::HEADER..];
                m.samples.extend(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                value = data.len() as u32 / 2;
            }
            a::START => {
                m.playing = true;
                m.starts += 1;
            }
            a::RELEASE => (m.session, m.playing) = (None, false),
            _ => {}
        }
        *reply = a::Status { value, ..Default::default() }.encode(op);
        Ok(())
    }

    fn seek(&mut self, file: u64, at: u32) -> Result<(), i32> {
        self.calls += 1;
        let h = self.handles.get_mut(&file).ok_or(status::INVALID)?;
        if at as usize > self.nodes.get(&h.path).ok_or(status::STALE)?.data.len() {
            return Err(status::INVALID);
        }
        h.pos = at as usize;
        Ok(())
    }

    fn features(&mut self) -> Option<Features> {
        self.features
    }

    fn start(&mut self, m: Mutation<'_>) -> Result<Started, i32> {
        let result = self.mutate(m);
        if self.delay == 0 {
            return result.map(Started::Done);
        }
        let id = self.next;
        self.next += 1;
        self.pending.insert(id, (self.delay, result));
        Ok(Started::Pending(id))
    }

    fn poll(&mut self, completion: u64) -> Result<Option<u64>, i32> {
        let (left, result) = self.pending.get_mut(&completion).ok_or(status::INVALID)?;
        if *left > 0 {
            *left -= 1;
            return Ok(None);
        }
        let result = *result;
        self.pending.remove(&completion);
        result.map(Some)
    }

    fn emit(&mut self, text: &str) -> Result<(), i32> {
        self.emitted.push(text.to_string());
        Ok(())
    }

    fn info(&mut self) -> Info {
        // The Stage 4E hardware log reports 323,584 B free of a 335,872 B
        // (328 KiB) Arena with no foreground app; the host shows that figure.
        // Under the lifecycle the Core answers SYSTEM (same text as VERSION_INFO).
        let lc = self.lifecycle.is_some();
        Info {
            board: "RP2350 (host model)",
            version: self.version.or(lc.then_some("LittleDOʳS 0.1.0")),
            profile: Some("GENERAL"),
            arena_free: Some(323_584),
            arena_total: Some(335_872),
            abi: lc.then_some([1, 0]),
            lifecycle: lc.then_some([1, 0]),
            device: if lc { "PicoCalc RP2350" } else { "" },
            psram_free: Some(8 * 1024 * 1024),
            psram_total: Some(8 * 1024 * 1024),
            psram_profile: Some("PRODUCT"),
            psram_errors: 0,
        }
    }

    fn clock(&mut self) -> Option<stdapps::sys::WallClock> {
        self.clock
    }

    fn launch(&mut self) -> Option<stdapps::sys::Launch> {
        use littledors_sdk::launch as wire;
        let mut frame = [0u8; wire::FRAME_BYTES];
        let n = self.lifecycle.as_mut()?.call(wire::FRAME, &[], &mut frame);
        (n == wire::FRAME_BYTES as i32).then(|| stdapps::sys::Launch::from_bytes(frame))
    }

    fn save_session(&mut self, state: &[u8]) -> Result<(), i32> {
        let stack = self.lifecycle.as_mut().ok_or(littledors_sdk::UNSUPPORTED)?;
        match stack.call(littledors_sdk::launch::STATE_SAVE, state, &mut []) {
            0 => Ok(()),
            e => Err(e),
        }
    }

    fn request(&mut self, kind: u8, path: &str, argument: &str) -> Result<(), i32> {
        use littledors_sdk::launch as wire;
        let stack = self.lifecycle.as_mut().ok_or(littledors_sdk::UNSUPPORTED)?;
        let mut bytes = [0u8; wire::REQUEST_HEADER + wire::PATH_BYTES + wire::ARG_BYTES];
        let n = wire::request(kind, path.as_bytes(), argument.as_bytes(), &mut bytes).ok_or(littledors_sdk::INVALID)?;
        match stack.call(wire::REQUEST, &bytes[..n], &mut []) {
            0 => Ok(()),
            e => Err(e),
        }
    }

    fn battery(&mut self) -> Option<u8> {
        self.battery
    }
}

// ------------------------------------------------------------- display ----

pub const CAPS: Caps = Caps { format: Format::Rgb565, width: 320, height: 320, cell_pixels: None, max_bytes: 640, partial: true };

/// The panel. Buffers are leaked so the existing `VirtualDisplay` can borrow
/// them for the whole run (host tests only).
pub struct Screen {
    pub display: VirtualDisplay<'static>,
    band: [u8; 640],
    pub presenter: BandPresenter,
    dirty: DirtyList<8>,
    hashes: Vec<u32>,
    pub use_cache: bool,
    /// Presenter calls (at most one Display operation each).
    pub turns: u64,
}

impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen {
    pub fn new() -> Self {
        let gram: &'static mut [u8] = Box::leak(vec![0u8; W * H * 2].into_boxed_slice());
        let visible: &'static mut [u8] = Box::leak(vec![0u8; W * H * 2].into_boxed_slice());
        let mut dirty = DirtyList::new(320, 320, 1);
        dirty.mark_all();
        Self {
            display: VirtualDisplay::new(CAPS, 1, gram, visible).expect("virtual display"),
            band: [0; 640],
            presenter: BandPresenter::new(),
            dirty,
            hashes: vec![0; H],
            use_cache: true,
            turns: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.dirty.mark_all();
    }

    pub fn damage(&mut self, rects: &[Rect]) {
        for &r in rects {
            self.dirty.push(r);
        }
    }

    /// Drive the presenter until nothing is dirty and nothing is in flight.
    pub fn flush(&mut self, app: &dyn App, ctx: &Ctx<'_>) {
        loop {
            self.turns += 1;
            let hashes: &mut [u32] = if self.use_cache { &mut self.hashes } else { &mut [] };
            let step = self
                .presenter
                .step_cached(&mut self.display, &mut self.dirty, &mut self.band, hashes, |pb, band| app.paint(pb, band, ctx))
                .unwrap_or_else(|e| panic!("display error {e}"));
            if step == PresentStep::Idle && !self.presenter.busy() && self.dirty.is_empty() {
                break;
            }
            assert!(self.turns < 50_000_000, "presenter did not converge");
        }
    }

    pub fn rgb(&self, x: usize, y: usize) -> (u8, u8, u8) {
        self.display.pixel_rgb8(x as u16, y as u16)
    }

    pub fn png(&self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(H * (1 + W * 3));
        for y in 0..H {
            raw.push(0);
            for x in 0..W {
                let (r, g, b) = self.rgb(x, y);
                raw.extend_from_slice(&[r, g, b]);
            }
        }
        png::encode(W as u32, H as u32, &raw)
    }

    pub fn save(&self, name: &str) -> std::path::PathBuf {
        let dir = repo().join("target/reports/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.png"));
        std::fs::write(&path, self.png()).unwrap();
        path
    }

    pub fn hash(&self) -> u64 {
        self.display.visible_hash()
    }

    /// Pixels whose color is not the background (for "something was drawn" checks).
    pub fn count(&self, area: Rect, pred: impl Fn((u8, u8, u8)) -> bool) -> usize {
        let mut n = 0;
        for y in area.y.max(0) as usize..(area.bottom() as usize).min(H) {
            for x in area.x.max(0) as usize..(area.right() as usize).min(W) {
                n += usize::from(pred(self.rgb(x, y)));
            }
        }
        n
    }
}

/// Minimal PNG writer, enough for evidence images: one deflate block with
/// the fixed Huffman code and greedy LZ77 matches (lossless; flat UI
/// frames shrink from 307 KB stored to a few KB). Host harness only.
mod png {
    struct Bits {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }

    impl Bits {
        /// `count` bits of `v`, least significant first.
        fn put(&mut self, v: u32, count: u32) {
            self.acc |= v << self.n;
            self.n += count;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }

        /// A Huffman code, most significant bit first.
        fn code(&mut self, code: u32, len: u32) {
            let mut r = 0;
            for i in 0..len {
                r |= ((code >> i) & 1) << (len - 1 - i);
            }
            self.put(r, len);
        }

        fn literal(&mut self, v: u32) {
            match v {
                0..=143 => self.code(0x30 + v, 8),
                144..=255 => self.code(0x190 + v - 144, 9),
                256..=279 => self.code(v - 256, 7),
                _ => self.code(0xc0 + v - 280, 8),
            }
        }
    }

    const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
    const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

    fn deflate(raw: &[u8]) -> Vec<u8> {
        const WINDOW: usize = 32768;
        const HASH: usize = 1 << 15;
        let mut bits = Bits { out: vec![0x78, 0x01], acc: 0, n: 0 };
        bits.put(1, 1); // final block
        bits.put(1, 2); // fixed Huffman
        let mut head = vec![usize::MAX; HASH];
        let mut prev = vec![usize::MAX; raw.len()];
        let hash = |i: usize| ((usize::from(raw[i]) << 10) ^ (usize::from(raw[i + 1]) << 5) ^ usize::from(raw[i + 2])) & (HASH - 1);
        let insert = |i: usize, head: &mut Vec<usize>, prev: &mut Vec<usize>| {
            if i + 2 < raw.len() {
                let h = hash(i);
                prev[i] = head[h];
                head[h] = i;
            }
        };
        let mut i = 0;
        while i < raw.len() {
            let (mut best, mut dist) = (0usize, 0usize);
            if i + 2 < raw.len() {
                let mut cand = head[hash(i)];
                let mut chain = 64;
                while cand != usize::MAX && i - cand <= WINDOW && chain > 0 {
                    let max = (raw.len() - i).min(258);
                    let mut l = 0;
                    while l < max && raw[cand + l] == raw[i + l] {
                        l += 1;
                    }
                    if l > best {
                        best = l;
                        dist = i - cand;
                        if l == max {
                            break;
                        }
                    }
                    cand = prev[cand];
                    chain -= 1;
                }
            }
            if best >= 3 {
                let lc = LEN_BASE.iter().rposition(|&b| usize::from(b) <= best).unwrap();
                bits.literal(257 + lc as u32);
                bits.put((best - usize::from(LEN_BASE[lc])) as u32, u32::from(LEN_EXTRA[lc]));
                let dc = DIST_BASE.iter().rposition(|&b| usize::from(b) <= dist).unwrap();
                bits.code(dc as u32, 5);
                bits.put((dist - usize::from(DIST_BASE[dc])) as u32, u32::from(DIST_EXTRA[dc]));
                for k in i..i + best {
                    insert(k, &mut head, &mut prev);
                }
                i += best;
            } else {
                bits.literal(u32::from(raw[i]));
                insert(i, &mut head, &mut prev);
                i += 1;
            }
        }
        bits.literal(256);
        if bits.n > 0 {
            bits.out.push(bits.acc as u8);
        }
        bits.out
    }

    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
    }

    pub fn encode(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
        let mut z = deflate(raw);
        let (mut a, mut b) = (1u32, 0u32);
        for &x in raw {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        z.extend_from_slice(&((b << 16) | a).to_be_bytes());
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        chunk(&mut out, b"IDAT", &z);
        chunk(&mut out, b"IEND", &[]);
        out
    }
}

// ------------------------------------------------------------- session ----

/// One app session: keys in, turns run, the panel kept up to date.
pub struct Session<'f, A: App> {
    pub app: A,
    pub fs: MemFs,
    pub screen: Screen,
    font: Ldf1Font<'f>,
    pub lang: Lang,
    pub theme: Theme,
    pub exited: bool,
    /// Background ticks used by the last `settle`.
    pub last_ticks: u64,
    /// Compare the panel with a full repaint after every key.
    pub check: bool,
}

impl<'f, A: App> Session<'f, A> {
    pub fn new(app: A, fs: MemFs, face: &'f [u8], lang: Lang, theme: Theme) -> Self {
        let font = Ldf1Font::open(face, 2).expect("LDF1 face");
        let mut s = Self { app, fs, screen: Screen::new(), font, lang, theme, exited: false, last_ticks: 0, check: false };
        let effect = s.app.start(&mut s.fs);
        s.apply(effect);
        s.settle();
        s
    }

    fn apply(&mut self, e: Effect) {
        match e {
            Effect::Exit => self.exited = true,
            Effect::Repaint => self.screen.invalidate(),
            Effect::Damage(d) => self.screen.damage(d.as_slice()),
            Effect::None => {}
        }
    }

    /// Run background ticks until the app is idle, then present.
    pub fn settle(&mut self) {
        self.last_ticks = 0;
        loop {
            let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
            let e = self.app.tick(&mut self.fs, &ctx);
            match e {
                Effect::Exit => self.exited = true,
                Effect::Repaint => self.screen.invalidate(),
                Effect::Damage(d) => self.screen.damage(d.as_slice()),
                Effect::None => {}
            }
            self.fs.now += 1;
            self.last_ticks += 1;
            if !self.app.busy() || self.exited || self.last_ticks > 2_000_000 {
                break;
            }
        }
        // APP-8: follow the app's settings (System Manager) like the XAP shell.
        if let Some((lang, theme)) = self.app.ui_prefs()
            && (lang, theme) != (self.lang, self.theme)
        {
            self.lang = lang;
            self.theme = theme;
            self.screen.invalidate();
        }
        let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
        self.screen.flush(&self.app, &ctx);
        self.checked();
    }

    /// With `check`, what is on the panel is what a full repaint would show.
    fn checked(&self) {
        if self.check && !self.exited {
            assert_eq!(self.reference_mismatch(), None, "a change was not redrawn");
        }
    }

    pub fn key(&mut self, k: Key) {
        let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
        let e = self.app.key(k, &mut self.fs, &ctx);
        self.apply(e);
        self.settle();
    }

    /// A key that comes in before the app has finished with the last ones:
    /// `turns` background ticks follow, not a full `settle`.
    pub fn key_ahead(&mut self, k: Key, turns: u32) {
        let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
        let e = self.app.key(k, &mut self.fs, &ctx);
        self.apply(e);
        self.ticks(turns);
    }

    pub fn type_ahead(&mut self, text: &str) {
        for c in text.chars() {
            self.key_ahead(Key::Char(c), 1);
        }
    }

    pub fn ticks(&mut self, turns: u32) {
        for _ in 0..turns {
            if !self.app.busy() || self.exited {
                break;
            }
            let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
            let e = self.app.tick(&mut self.fs, &ctx);
            self.apply(e);
            self.fs.now += 1;
        }
        let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
        self.screen.flush(&self.app, &ctx);
        self.checked();
    }

    pub fn keys(&mut self, ks: &[Key]) {
        for &k in ks {
            self.key(k);
        }
    }

    pub fn type_str(&mut self, s: &str) {
        for c in s.chars() {
            self.key(Key::Char(c));
        }
    }

    /// End the session and hand the file system (and launch stack) back.
    pub fn into_fs(self) -> MemFs {
        self.fs
    }

    /// APP-7 reference: paint the whole frame once, unclipped and untranslated,
    /// into a plain RGB565 buffer, and return the first pixel (x, y) where the
    /// panel differs. Independent of bands, clipping and the row-hash cache.
    pub fn reference_mismatch(&self) -> Option<(usize, usize)> {
        let mut frame = vec![0u8; W * H * 2];
        let mut pb = littledors_gui::render::PixelBuffer::new(&mut frame, littledors_sdk::display::Format::Rgb565, W as u16, H as u16).expect("frame");
        let ctx = Ctx { font: &self.font, lang: self.lang, theme: self.theme };
        self.app.paint(&mut pb, Rect::new(0, 0, W as i16, H as i16), &ctx);
        let panel = self.screen.display.visible_bytes();
        (0..W * H).find(|&i| frame[i * 2..i * 2 + 2] != panel[i * 2..i * 2 + 2]).map(|i| (i % W, i / W))
    }

    /// Re-render everything (e.g. after a theme or language change).
    pub fn redraw(&mut self) {
        self.screen.invalidate();
        self.settle();
    }
}
