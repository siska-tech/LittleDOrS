//! VFS 1.0 scenario streaming/immutable loader and atomic VFS 1.1 save state machine.

use littledors_sdk::{
    INVALID, IO, NOT_FOUND, UNSUPPORTED,
    vfs::{self, Client, FileId, v11 as wire},
};
use littlesorcery_engine::{
    i18n::{LangPack, MAX_LANG_PACK_BYTES},
    save::SAVE_BYTES,
    types::MAX_SCENARIO_BYTES,
};

use crate::Host;

fn scenario_path(idx: usize) -> Option<&'static str> {
    match idx {
        0 => Some("/sd/scenarios/SCEN001.LSC"),
        1 => Some("/sd/assets/SCEN001.LSC"),
        2 => Some("/sd/SCEN001.LSC"),
        _ => None,
    }
}
const SAVE_PATH: &str = "/sd/data/LSAVE01.SAV";
const SAVE_TEMP: &str = "/sd/data/LSAVE01.TMP";

/// Static BSS scenario buffer (64 KiB) so scenarios can be loaded from SD/VFS without heap.
static mut SCENARIO_BUF: [u8; MAX_SCENARIO_BYTES] = [0u8; MAX_SCENARIO_BYTES];

/// Static BSS language pack buffer (24 KiB) so `.LSL` packs + subset glyphs load without heap.
static mut LANG_BUF: [u8; MAX_LANG_PACK_BYTES] = [0u8; MAX_LANG_PACK_BYTES];

fn lang_path(code: [u8; 4], alt: usize) -> Option<&'static str> {
    if code[0] == b'j' && code[1] == b'a' {
        match alt {
            0 => Some("/sd/lang/JA.LSL"),
            1 => Some("/sd/scenarios/SCEN001.JA.LSL"),
            _ => None,
        }
    } else if code[0] == b'v' && code[1] == b'i' {
        match alt {
            0 => Some("/sd/lang/VI.LSL"),
            1 => Some("/sd/scenarios/SCEN001.VI.LSL"),
            _ => None,
        }
    } else {
        match alt {
            0 => Some("/sd/lang/EN.LSL"),
            1 => Some("/sd/scenarios/SCEN001.EN.LSL"),
            _ => None,
        }
    }
}

/// Synchronous bounded VFS 1.0 loader for `.LSL` language packs (<= 24 KiB).
pub struct LangLoader {
    len: usize,
    active: bool,
}

impl LangLoader {
    pub const fn new() -> Self {
        Self {
            len: 0,
            active: false,
        }
    }

    /// Load and validate a language pack into `LANG_BUF`. On missing/corrupt pack,
    /// clears `active` so the engine falls back cleanly to embedded English.
    pub fn load(&mut self, host: &Host<'_>, code: [u8; 4]) -> Option<LangPack<'static>> {
        self.active = false;
        self.len = 0;
        let vfs = host.vfs();
        for alt in 0..2 {
            let Some(path) = lang_path(code, alt) else { continue };
            let Ok(meta) = vfs.stat(path) else { continue };
            if meta.directory || meta.size == 0 || (meta.size as usize) > MAX_LANG_PACK_BYTES {
                continue;
            }
            let Ok(file) = vfs.open(path) else { continue };
            let total = meta.size as usize;
            let dst = unsafe { &mut *core::ptr::addr_of_mut!(LANG_BUF) };
            let mut off = 0usize;
            let mut ok = true;
            while off < total {
                let end = (off + 512).min(total);
                match vfs.read(file, &mut dst[off..end]) {
                    Ok(n) if n > 0 => off += n,
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            let _ = vfs.close(file);
            if ok {
                let slice: &'static [u8] =
                    unsafe { &(&*core::ptr::addr_of!(LANG_BUF))[..total] };
                if let Ok(pack) = LangPack::parse(slice) {
                    self.len = total;
                    self.active = true;
                    return Some(pack);
                } else {
                    host.log(b"LSORCERY: rejected invalid .LSL pack, fallback EN\r\n");
                }
            }
        }
        None
    }
}

pub struct ScenarioLoader {
    mapping: Option<vfs::immutable::Mapping>,
    file: Option<FileId>,
    path_idx: usize,
    total_len: usize,
    loaded: usize,
    done: bool,
}

impl ScenarioLoader {
    pub const fn new() -> Self {
        Self {
            mapping: None,
            file: None,
            path_idx: 0,
            total_len: 0,
            loaded: 0,
            done: false,
        }
    }

    /// Incrementally load the scenario package via immutable mapping or VFS 1.0 READ (512 B/step).
    /// Returns `Ok(Some(bytes))` once complete.
    pub fn step(&mut self, host: &Host<'_>) -> Result<Option<&'static [u8]>, i32> {
        if self.done {
            return Ok(Some(self.active_slice()));
        }
        let vfs = host.vfs();

        // Try immutable Flash mapping first (instant zero-copy)
        if self.file.is_none() && self.loaded == 0 && vfs.discover_immutable().is_ok() {
            for idx in 0..3 {
                let Some(path) = scenario_path(idx) else { break };
                if let Ok(m) = vfs.map_immutable(path) {
                    if (m.length as usize) <= MAX_SCENARIO_BYTES {
                        self.mapping = Some(m);
                        self.done = true;
                        return Ok(Some(self.active_slice()));
                    } else {
                        let _ = vfs.unmap_immutable(m);
                    }
                }
            }
        }

        // Fallback: streaming VFS 1.0 READ from SD / LittleFS into static BSS buffer
        let file = match self.file {
            Some(f) => f,
            None => {
                while let Some(path) = scenario_path(self.path_idx) {
                    if let Ok(meta) = vfs.stat(path) {
                        if !meta.directory
                            && meta.size > 0
                            && (meta.size as usize) <= MAX_SCENARIO_BYTES
                        {
                            let f = vfs.open(path)?;
                            self.total_len = meta.size as usize;
                            self.loaded = 0;
                            self.file = Some(f);
                            break;
                        }
                    }
                    self.path_idx += 1;
                }
                self.file.ok_or(NOT_FOUND)?
            }
        };

        let dst = unsafe { &mut *core::ptr::addr_of_mut!(SCENARIO_BUF) };
        let end = (self.loaded + 512).min(self.total_len);
        let n = vfs.read(file, &mut dst[self.loaded..end])?;
        if n == 0 {
            let _ = vfs.close(file);
            self.file = None;
            return Err(IO);
        }
        self.loaded += n;
        if self.loaded < self.total_len {
            return Ok(None);
        }
        vfs.close(file)?;
        self.file = None;
        self.done = true;
        Ok(Some(self.active_slice()))
    }

    fn active_slice(&self) -> &'static [u8] {
        if let Some(m) = self.mapping {
            // Valid until `close()` unmaps the lease during teardown.
            unsafe {
                core::slice::from_raw_parts(
                    core::ptr::with_exposed_provenance(m.address as usize),
                    m.length as usize,
                )
            }
        } else {
            unsafe { &(&*core::ptr::addr_of!(SCENARIO_BUF))[..self.total_len] }
        }
    }

    pub fn close(&mut self, host: &Host<'_>) {
        let vfs = host.vfs();
        if let Some(f) = self.file.take() {
            let _ = vfs.close(f);
        }
        if let Some(m) = self.mapping.take() {
            let _ = vfs.unmap_immutable(m);
        }
        self.done = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SavePhase {
    Idle,
    Open,
    Write,
    Sync,
    DropOld,
    Rename,
}

pub struct SaveStorage {
    writable: bool,
    phase: SavePhase,
    completion: Option<wire::Completion>,
    file: Option<FileId>,
    payload: [u8; SAVE_BYTES],
}

impl SaveStorage {
    pub const fn new() -> Self {
        Self {
            writable: false,
            phase: SavePhase::Idle,
            completion: None,
            file: None,
            payload: [0; SAVE_BYTES],
        }
    }

    pub fn probe_and_load(&mut self, host: &Host<'_>) -> Option<[u8; SAVE_BYTES]> {
        let client = host.vfs();
        self.writable = client.features().is_ok_and(|f| {
            f.flags & (wire::WRITABLE_VOLUME | wire::WRITE_GRANTED)
                == wire::WRITABLE_VOLUME | wire::WRITE_GRANTED
        });
        // A save that was cut between DropOld and Rename is complete under its
        // temporary name. The engine checks the CRC of either.
        [SAVE_PATH, SAVE_TEMP].into_iter().find_map(|path| {
            let file = client.open(path).ok()?;
            let mut buf = [0u8; SAVE_BYTES];
            let ok = client.read(file, &mut buf) == Ok(SAVE_BYTES);
            let _ = client.close(file);
            ok.then_some(buf)
        })
    }

    pub fn begin_write(&mut self, data: [u8; SAVE_BYTES]) {
        self.payload = data;
        self.phase = SavePhase::Open;
        self.completion = None;
    }

    /// Advance atomic VFS 1.1 save (TMP -> WRITE -> SYNC -> CLOSE ->
    /// REMOVE the old save -> RENAME). On the card RENAME never replaces a file.
    /// Returns `true` while still in progress.
    pub fn step(&mut self, host: &Host<'_>) -> bool {
        if self.phase == SavePhase::Idle {
            return false;
        }
        if !self.writable {
            self.phase = SavePhase::Idle;
            host.log(b"LSORCERY: storage read-only, save skipped\r\n");
            return false;
        }
        match self.advance(host) {
            Ok(pending) => pending,
            Err(_) => {
                self.close(host);
                self.phase = SavePhase::Idle;
                host.log(b"LSORCERY: save write failed cleanly\r\n");
                false
            }
        }
    }

    fn advance(&mut self, host: &Host<'_>) -> Result<bool, i32> {
        let client = host.vfs();
        let mut output = [0u8; 8];
        let count = if let Some(ticket) = self.completion {
            let answer = client.poll(ticket, &mut output);
            if answer == Err(NOT_FOUND) && self.phase == SavePhase::DropOld {
                self.completion = None;
                self.phase = SavePhase::Rename;
                return Ok(true);
            }
            let Some(c) = answer? else {
                return Ok(true);
            };
            self.completion = None;
            c
        } else {
            let issued = match self.phase {
                SavePhase::Idle => return Ok(false),
                SavePhase::Open => client.open_ex(
                    SAVE_TEMP,
                    wire::OPEN_WRITE | wire::OPEN_CREATE | wire::OPEN_TRUNCATE,
                )?,
                SavePhase::Write => {
                    client.write(self.file.ok_or(IO)?, &self.payload)?
                }
                SavePhase::Sync => client.sync(self.file.ok_or(IO)?)?,
                SavePhase::DropOld => match client.remove(SAVE_PATH) {
                    // The first save: nothing to drop.
                    Err(NOT_FOUND) => {
                        self.phase = SavePhase::Rename;
                        return Ok(true);
                    }
                    answer => answer?,
                },
                SavePhase::Rename => client.rename(SAVE_TEMP, SAVE_PATH)?,
            };
            match issued {
                wire::Started::Pending(ticket) => {
                    self.completion = Some(ticket);
                    return Ok(true);
                }
                wire::Started::Done(c) => c,
            }
        };

        self.phase = match self.phase {
            SavePhase::Open if count == 8 => {
                self.file = Some(Client::opened(&output)?);
                SavePhase::Write
            }
            SavePhase::Write if count == SAVE_BYTES => SavePhase::Sync,
            SavePhase::Sync if count == 0 => {
                client.close(self.file.take().ok_or(IO)?)?;
                SavePhase::DropOld
            }
            SavePhase::DropOld if count == 0 => SavePhase::Rename,
            SavePhase::Rename if count == 0 => SavePhase::Idle,
            _ => return Err(INVALID),
        };
        Ok(self.phase != SavePhase::Idle)
    }

    pub fn close(&mut self, host: &Host<'_>) {
        if let Some(f) = self.file.take() {
            let _ = host.vfs().close(f);
        }
        self.completion = None;
        self.phase = SavePhase::Idle;
    }
}

#[allow(dead_code)]
const _CHECK_UNSUPPORTED: i32 = UNSUPPORTED;
