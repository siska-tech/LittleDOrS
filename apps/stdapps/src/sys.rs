//! The only OS boundary of the apps. Every method corresponds to an
//! existing SDK ABI operation; nothing here requires a Core change.
//!
//! | method | SDK operation |
//! |---|---|
//! | `now_ms` | `io::MONOTONIC` (no wall clock exists) |
//! | `read_dir` / `stat` / `open` / `read` / `close` / `seek` | VFS 1.0 READDIR, STAT, OPEN, READ, CLOSE, SEEK |
//! | `features` | VFS 1.1 FEATURES (`None` on a 1.0 Core) |
//! | `start` / `poll` | VFS 1.1 OPEN_EX, WRITE, SYNC, MKDIR, REMOVE, RENAME, POLL |
//! | `emit` | `LOG` (the app's output line) |
//! | `info` | memory inventory 1.0 SUMMARY / REGION when available |
//! | `clock` / `battery` | none today: no app ABI exists, so both are `None` |
//! | `launch` / `save_session` / `request` | lifecycle 1.0 FRAME, STATE_SAVE, REQUEST (`app-lifecycle` Cores only; otherwise `None` / UNSUPPORTED) |
//! | `system` | lifecycle 1.0 SYSTEM (OS name and version) |

pub const NAME_MAX: usize = 96;
pub const PATH_MAX: usize = 160;

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    name: [u8; NAME_MAX],
    len: u8,
    pub dir: bool,
    pub read_only: bool,
    pub size: u32,
}

impl Entry {
    pub fn new(name: &str, dir: bool, read_only: bool, size: u32) -> Self {
        let mut bytes = [0; NAME_MAX];
        let mut len = name.len().min(NAME_MAX);
        while !name.is_char_boundary(len) {
            len -= 1;
        }
        bytes[..len].copy_from_slice(&name.as_bytes()[..len]);
        Self { name: bytes, len: len as u8, dir, read_only, size }
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.len)]).unwrap_or("?")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Features {
    /// The mounted volume can be written at all.
    pub writable: bool,
    /// The owner granted writes for this session (`LFS GRANT`).
    pub granted: bool,
    pub max_io: u16,
}

impl Features {
    pub const fn can_write(self) -> bool {
        self.writable && self.granted
    }
}

/// VFS 1.1 OPEN_EX flags (same values as the SDK).
pub mod open {
    pub const READ: u32 = 1;
    pub const WRITE: u32 = 2;
    pub const CREATE: u32 = 4;
    pub const EXCLUSIVE: u32 = 8;
    pub const TRUNCATE: u32 = 16;
}

#[derive(Clone, Copy, Debug)]
pub enum Mutation<'a> {
    Mkdir(&'a str),
    Remove(&'a str),
    /// Replaces an existing destination of the same kind on LittleFS. On the
    /// card an existing destination is refused with EXISTS.
    Rename(&'a str, &'a str),
    Open(&'a str, u32),
    Write(u64, &'a [u8]),
    Sync(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// Finished synchronously with this value (byte count or file token).
    Done(u64),
    /// Poll this completion until it yields a value.
    Pending(u64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    /// Platform as derived from what the OS reports (empty = unknown).
    pub board: &'static str,
    /// OS version string, if an app-visible ABI reports one.
    pub version: Option<&'static str>,
    /// Memory profile (STANDARD / MINIMAL / GENERAL / LARGE_APP).
    pub profile: Option<&'static str>,
    /// Arena bytes free / total, if the memory inventory answered.
    pub arena_free: Option<u32>,
    pub arena_total: Option<u32>,
    /// SDK ABI version (lifecycle SYSTEM), if reported.
    pub abi: Option<[u8; 2]>,
    /// Lifecycle protocol version, if the Core runs the home lifecycle.
    pub lifecycle: Option<[u8; 2]>,
    /// Device name (lifecycle SYSTEM board id), empty if not reported.
    pub device: &'static str,
    /// XMEM PSRAM free / total bytes, active profile name, and error count (0.2.0+).
    pub psram_free: Option<u32>,
    pub psram_total: Option<u32>,
    pub psram_profile: Option<&'static str>,
    pub psram_errors: u32,
}

impl Info {
    /// The version part of the OS text, without the product name the
    /// shipped fonts cannot draw (`LittleDOʳS 0.1.0` -> `0.1.0`).
    pub fn os_version(&self) -> Option<&'static str> {
        self.version.map(|v| v.rsplit(' ').next().unwrap_or(v))
    }

    /// CPU core of the reported MCU (the apps are built for ARM).
    pub fn cpu(&self) -> Option<&'static str> {
        match self.board {
            b if b.starts_with("RP2350") => Some("Cortex-M33"),
            b if b.starts_with("RP2040") => Some("Cortex-M0+"),
            _ => None,
        }
    }
}

/// Calendar time from a real-time clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallClock {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

pub use littledors_sdk::launch::{CONSOLE, EXEC, NATIVE, STATE_BYTES};

/// This app's launch frame (lifecycle 1.0 FRAME), read once at start.
#[derive(Clone, Copy)]
pub struct Launch {
    bytes: [u8; littledors_sdk::launch::FRAME_BYTES],
}

impl Launch {
    pub const fn from_bytes(bytes: [u8; littledors_sdk::launch::FRAME_BYTES]) -> Self {
        Self { bytes }
    }
    fn view(&self) -> littledors_sdk::launch::Frame<'_> {
        littledors_sdk::launch::Frame(&self.bytes)
    }
    /// The argument as text (invalid UTF-8 counts as none).
    pub fn argument(&self) -> &str {
        core::str::from_utf8(self.view().argument()).unwrap_or("")
    }
    /// Session state this app saved before launching a child.
    pub fn state(&self) -> &[u8] {
        self.view().state()
    }
    /// Exit status of the child that just returned to this app.
    pub fn returned(&self) -> Option<i32> {
        self.view().returned().then(|| self.view().status())
    }
    pub fn depth(&self) -> u8 {
        self.view().depth()
    }
}

pub trait System {
    fn now_ms(&mut self) -> u64;
    /// `Ok(None)` at the end of the directory.
    fn read_dir(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32>;
    /// The screen is still being drawn: work that can wait should.
    fn drawing(&self) -> bool {
        false
    }
    /// [Self::read_dir] without size and attributes, where they cost extra.
    fn read_name(&mut self, path: &str, index: u32) -> Result<Option<Entry>, i32> {
        self.read_dir(path, index)
    }
    fn stat(&mut self, path: &str) -> Result<Entry, i32>;
    fn open(&mut self, path: &str) -> Result<u64, i32>;
    fn read(&mut self, file: u64, buf: &mut [u8]) -> Result<usize, i32>;
    fn close(&mut self, file: u64) -> Result<(), i32>;
    /// Absolute position for the next `read` (VFS 1.0 SEEK).
    fn seek(&mut self, _file: u64, _at: u32) -> Result<(), i32> {
        Err(status::UNSUPPORTED)
    }
    fn features(&mut self) -> Option<Features>;
    fn start(&mut self, m: Mutation<'_>) -> Result<Started, i32>;
    /// `Ok(None)` while the operation runs.
    fn poll(&mut self, completion: u64) -> Result<Option<u64>, i32>;
    fn emit(&mut self, text: &str) -> Result<(), i32>;
    fn info(&mut self) -> Info;
    /// RTC time. `None` unless the OS exposes a real-time clock to apps.
    fn clock(&mut self) -> Option<WallClock> {
        None
    }
    /// Battery charge in percent. `None` unless the OS reports one.
    fn battery(&mut self) -> Option<u8> {
        None
    }
    /// The launch frame when this app runs under the home lifecycle.
    fn launch(&mut self) -> Option<Launch> {
        None
    }
    /// Keep at most [`STATE_BYTES`] in Core RAM for this frame (session only).
    fn save_session(&mut self, _state: &[u8]) -> Result<(), i32> {
        Err(status::UNSUPPORTED)
    }
    /// Ask to run `path` with `argument` (EXEC) or leave the lifecycle
    /// (CONSOLE / NATIVE) after this app exits.
    fn request(&mut self, _kind: u8, _path: &str, _argument: &str) -> Result<(), i32> {
        Err(status::UNSUPPORTED)
    }
    /// One foreground IME 1.0 exchange (a `littledors_sdk::ime` operation,
    /// without the FOREGROUND base). `UNSUPPORTED` where no IME service exists.
    fn ime(&mut self, _op: u32, _input: &[u8], _output: &mut [u8]) -> Result<usize, i32> {
        Err(status::UNSUPPORTED)
    }
    /// One Audio 1.0 request (header and payload of `littledors_sdk::audio`).
    /// `UNSUPPORTED` where the Core or the board has no audio.
    fn audio(&mut self, _request: &[u8], _reply: &mut [u8; littledors_sdk::audio::RESPONSE]) -> Result<(), i32> {
        Err(status::UNSUPPORTED)
    }
    /// Generation of this app's input focus, which IME sessions bind to (0: none).
    fn focus(&mut self) -> u32 {
        0
    }
}

/// SDK status codes the apps display.
pub mod status {
    pub const INVALID: i32 = -1;
    pub const UNSUPPORTED: i32 = -2;
    pub const BUSY: i32 = -3;
    pub const NO_RESOURCE: i32 = -4;
    pub const IO: i32 = -6;
    pub const NOT_FOUND: i32 = -7;
    pub const EXISTS: i32 = -8;
    pub const NOT_EMPTY: i32 = -9;
    pub const NO_SPACE: i32 = -10;
    pub const TOO_LARGE: i32 = -11;
    pub const READ_ONLY: i32 = -12;
    pub const RECOVERY: i32 = -13;
    pub const CORRUPT: i32 = -14;
    pub const STALE: i32 = -15;
    /// Of the apps themselves, never of the Core: the user stopped a job; a
    /// document cannot have this name.
    pub const CANCELLED: i32 = -100;
    pub const BAD_NAME: i32 = -101;

    pub const fn name(code: i32) -> &'static str {
        match code {
            INVALID => "INVALID",
            UNSUPPORTED => "UNSUPPORTED",
            BUSY => "BUSY",
            NO_RESOURCE => "NO_RESOURCE",
            IO => "IO",
            NOT_FOUND => "NOT_FOUND",
            EXISTS => "EXISTS",
            NOT_EMPTY => "NOT_EMPTY",
            NO_SPACE => "NO_SPACE",
            TOO_LARGE => "TOO_LARGE",
            READ_ONLY => "READ_ONLY",
            RECOVERY => "RECOVERY_PENDING",
            CORRUPT => "CORRUPT",
            CANCELLED => "CANCELLED",
            BAD_NAME => "BAD_NAME",
            STALE => "STALE",
            _ => "ERROR",
        }
    }
}
