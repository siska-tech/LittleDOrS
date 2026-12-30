//! Crash-safe file jobs on VFS 1.1. Each [`Job::step`] issues at most a few
//! SDK calls, so a job spreads over many foreground turns.
//!
//! Copy and save never write the destination in place. What happens after the
//! temporary file is complete depends on the volume:
//!
//! * **Internal LittleFS**: data goes to `DEST.~tmp`, is SYNCed, and is then
//!   RENAMEd over the destination. RENAME replaces atomically there.
//! * **SD card (FAT)**: RENAME refuses an existing destination (EXISTS), and
//!   no order of FAT writes replaces a file in one step. So the temporary file
//!   is `DIR/TMP/NAME`; it is read back and compared; the old backup is
//!   removed; the document becomes the backup `DIR/BAK/NAME`; and the temporary
//!   file becomes the document. At every moment one complete version has a name.
//!   Folders, not suffixes: the backups of `A.TXT` and `A.CSV` cannot meet.
//!
//! Settings ([`Job::settings`]) are two small files written in turn, each with
//! a generation and a CRC: see [`settings`].
//!
//! A streamed save ([`Job::save_stream`], APP-10) takes its data from the
//! app one chunk at a time ([`Job::wants`] / [`Job::feed`]).
use crate::sys::{Mutation, PATH_MAX, Started, System, open, status};
use crate::text::Buf;
use crate::ui::Lang;

pub const CHUNK: usize = 512;
const TMP_SUFFIX: &str = ".~tmp";
/// Where applications may write on the card (a rule of the Core).
pub const CARD: &str = "/sd/data";
/// BUSY (another program has a file of the card open, or a transfer runs) is
/// tried again for this long, then reported.
const BUSY_MS: u64 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mkdir,
    Remove,
    Rename,
    Copy,
    /// Save `CHUNK` bytes or fewer held by the job, or a stream.
    Save,
    /// One of the two settings files.
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Begin,
    /// The folders a save needs: 0 the document's own, 1 TMP, 2 BAK.
    Folder(u8),
    OpenTemp,
    /// Removing a temp file left by an interrupted job, then OpenTemp again.
    RemoveStale,
    /// Copy: only once the temp file exists. While a file of the card is
    /// open, no other can be created there.
    OpenSource,
    ReadChunk,
    /// Streamed save: waiting for the app to [`Job::feed`] the next chunk.
    Feed,
    WriteChunk,
    Sync,
    CloseTemp,
    /// Read the temp file again and compare (card).
    Verify,
    DropBackup,
    /// The document becomes the backup.
    Keep,
    Commit,
    /// The document lost its name and the new one has not got it.
    Restore,
    /// Cleanup after `error`: close, then remove the temp file.
    Abort,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Still running; permille of bytes done when known.
    Running(u16),
    Done,
    Failed(i32),
}

pub struct Job {
    pub kind: Kind,
    pub src: Buf<PATH_MAX>,
    pub dst: Buf<PATH_MAX>,
    tmp: Buf<PATH_MAX>,
    phase: Phase,
    pending: Option<u64>,
    source: Option<u64>,
    temp: Option<u64>,
    temp_created: bool,
    chunk: [u8; CHUNK],
    chunk_len: usize,
    chunk_sent: usize,
    pub done_bytes: u32,
    pub total_bytes: u32,
    error: i32,
    retried: bool,
    cancelled: bool,
    /// Streamed save (data comes from `feed`).
    stream: bool,
    /// The destination is on the card: no atomic replacement.
    card: bool,
    /// The document existed when the save began.
    had: bool,
    /// The content came from TMP or BAK: what lies there may go.
    recovered: bool,
    /// CRC-32 of what was written, and of what was read back.
    sum: u32,
    check: u32,
    checked: u32,
    busy_since: Option<u64>,
}

/// `path` is on the card.
pub fn on_card(path: &str) -> bool {
    path.starts_with("/sd/")
}

/// The folder that apps write to on the card, or inside it. FAT ignores the
/// case of names, and a listing shows the folder the way the card spells it.
fn in_card_data(path: &str) -> bool {
    path.strip_prefix("/sd/").and_then(|rest| rest.split('/').next()).is_some_and(|first| first.eq_ignore_ascii_case("data"))
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// `DIR/FOLDER/NAME` for a document `DIR/NAME`.
fn beside(path: &str, folder: &str) -> Buf<PATH_MAX> {
    let (dir, name) = split(path);
    Buf::format(format_args!("{dir}/{folder}/{name}"))
}

/// The unfinished (`TMP`) and the previous (`BAK`) version of a document.
pub fn temp_of(path: &str) -> Buf<PATH_MAX> {
    beside(path, "TMP")
}
pub fn backup_of(path: &str) -> Buf<PATH_MAX> {
    beside(path, "BAK")
}

/// The document a file in TMP or BAK belongs to.
pub fn document_of(path: &str) -> Option<Buf<PATH_MAX>> {
    let (dir, name) = split(path);
    let (home, folder) = split(dir);
    (on_card(path) && (folder.eq_ignore_ascii_case("TMP") || folder.eq_ignore_ascii_case("BAK")))
        .then(|| Buf::format(format_args!("{home}/{name}")))
}

fn missing(sys: &mut dyn System, path: &str) -> bool {
    matches!(sys.stat(path), Err(status::NOT_FOUND))
}

/// What an interrupted save left of a document that has lost its name: the
/// finished new version when there is one, else the previous version.
pub fn left_over(sys: &mut dyn System, path: &str) -> Option<Buf<PATH_MAX>> {
    if !on_card(path) || document_of(path).is_some() || !missing(sys, path) {
        return None;
    }
    [temp_of(path), backup_of(path)].into_iter().find(|p| sys.stat(p.as_str()).is_ok_and(|e| !e.dir))
}

/// A name that a save on the card can use. `~` could be the short name of
/// another document (`LONGNA~1.TXT`), whose backup would then be taken for
/// that of this one; FAT drops a dot or a space at the end.
fn usable(path: &str) -> bool {
    let name = split(path).1;
    let long = path.len() + 4 > PATH_MAX;
    !long && !name.is_empty() && !name.contains(['~', '\\', ':', '*', '?', '"', '<', '>', '|']) && !name.ends_with(['.', ' ']) && document_of(path).is_none()
}

/// Whether a save to `path` can work at all: the volume of the nearest folder
/// that exists is writable. FEATURES alone says only that some volume is.
pub fn writable(sys: &mut dyn System, path: &str) -> bool {
    if !sys.features().is_some_and(|f| f.can_write()) || on_card(path) && !in_card_data(path) {
        return false;
    }
    let mut at = path;
    loop {
        if let Ok(entry) = sys.stat(if at.is_empty() { "/" } else { at }) {
            return !entry.read_only;
        }
        if at.is_empty() {
            return false;
        }
        at = split(at).0;
    }
}

/// The folder for new documents: `internal` where the internal volume can be
/// written, else the card. The product mounts its internal volume read-only.
pub fn documents(sys: &mut dyn System, internal: &'static str) -> &'static str {
    if writable(sys, "/") { internal } else { CARD }
}

crate::strings! {
    pub enum Trouble {
        // At most 160 bytes: the message box holds no more.
        Card => ["The card is locked. If power was lost or it was pulled out during a save, check it on a PC: chkdsk X: /f",
            "カードに書けません。保存中に電源が切れたか抜かれた時は、PC で検査してください: chkdsk X: /f",
            "Thẻ bị khóa. Nếu mất điện hay rút thẻ khi lưu, hãy kiểm tra trên PC: chkdsk X: /f"],
        NoCard => ["No SD card. Insert one and save again.", "SDカードがありません。入れてから保存し直してください。",
            "Không có thẻ SD. Hãy lắp thẻ rồi lưu lại."],
        Place => ["This place is read-only. Save under /sd/data.", "ここは読取り専用です。/sd/data に保存してください。",
            "Nơi này chỉ đọc. Hãy lưu trong /sd/data."],
        Space => ["No space left. Nothing was replaced.", "空きが足りません。元の文書はそのままです。",
            "Hết chỗ trống. Tài liệu cũ vẫn còn nguyên."],
        Leftover => ["A save was interrupted. Both versions are kept: see TMP and BAK in the same folder.",
            "保存が途中で止まりました。同じ場所の TMP と BAK に両方の版があります。",
            "Lần lưu bị gián đoạn. Cả hai bản còn trong TMP và BAK."],
        Name => ["This name cannot be used. Choose another one.", "この名前は使えません。別の名前にしてください。",
            "Không dùng được tên này. Hãy chọn tên khác."],
        Differs => ["The card did not keep what was written. Nothing was replaced. Use another card.",
            "書いた内容と読み直した内容が違います。元の文書はそのままです。別のカードを使ってください。",
            "Thẻ không giữ đúng dữ liệu đã ghi. Tài liệu cũ còn nguyên. Hãy dùng thẻ khác."],
        InUse => ["The card is in use. Try again.", "カードを使用中です。もう一度保存してください。", "Thẻ đang bận. Hãy thử lại."],
        Taken => ["That name exists already.", "その名前は既にあります。", "Tên đó đã có."],
        Recovered => ["The last save was interrupted. This is the version found. Save it to keep it.",
            "前回の保存が途中で止まっていました。見つかった版を開きました。残すには保存してください。",
            "Lần lưu trước bị gián đoạn. Đây là bản tìm thấy. Hãy lưu để giữ lại."],
    }
}

/// Why nothing can be written at `path`, or why a job there failed.
#[inline(never)]
pub fn explain(sys: &mut dyn System, code: i32, path: &str, lang: Lang) -> Buf<160> {
    let t = match code {
        status::READ_ONLY | status::IO | status::STALE | status::NOT_FOUND | status::CORRUPT if on_card(path) || path == CARD => match sys.stat("/sd") {
            Err(_) => Trouble::NoCard,
            Ok(_) if code == status::READ_ONLY && !in_card_data(path) => Trouble::Place,
            // A comparison that failed leaves the card writable.
            Ok(e) if code == status::CORRUPT && !e.read_only => Trouble::Differs,
            Ok(_) => Trouble::Card,
        },
        status::READ_ONLY => Trouble::Place,
        status::NO_SPACE => Trouble::Space,
        status::RECOVERY => Trouble::Leftover,
        status::BAD_NAME => Trouble::Name,
        status::BUSY => Trouble::InUse,
        status::EXISTS => Trouble::Taken,
        _ => return Buf::format(format_args!("{} ({code})", status::name(code))),
    };
    Buf::from(t.get(lang))
}

/// CRC-32 (IEEE), continued: start with 0.
pub fn crc32(seed: u32, data: &[u8]) -> u32 {
    const NIBBLE: [u32; 16] = {
        let mut table = [0; 16];
        let mut i = 0;
        while i < 16 {
            let (mut c, mut bit) = (i as u32, 0);
            while bit < 4 {
                c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    let mut c = !seed;
    for &b in data {
        c ^= u32::from(b);
        c = c >> 4 ^ NIBBLE[(c & 15) as usize];
        c = c >> 4 ^ NIBBLE[(c & 15) as usize];
    }
    !c
}

/// The settings on the card: two files of [`CHUNK`] bytes, written in turn.
///
/// ```text
/// 0..4 generation   4..8 length   8..12 CRC-32 of the rest and of these 8 bytes   12.. text
/// ```
///
/// A write that is cut leaves the other file as it was, one generation older.
pub mod settings {
    use super::{CHUNK, System, crc32};

    pub const FILES: [&str; 2] = ["/sd/data/SYSMGR0.CFG", "/sd/data/SYSMGR1.CFG"];
    pub const HEAD: usize = 12;
    pub const TEXT: usize = CHUNK - HEAD;

    fn sum(b: &[u8; CHUNK]) -> u32 {
        crc32(crc32(0, &b[..8]), &b[HEAD..])
    }

    fn word(b: &[u8; CHUNK], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// Generation and length of a valid file.
    pub fn valid(b: &[u8; CHUNK]) -> Option<(u32, usize)> {
        let (generation, len) = (word(b, 0), word(b, 4) as usize);
        (generation != 0 && len <= TEXT && word(b, 8) == sum(b)).then_some((generation, len))
    }

    pub(super) fn seal(b: &mut [u8; CHUNK], generation: u32, len: usize) {
        b[..4].copy_from_slice(&generation.to_le_bytes());
        b[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        let sum = sum(b);
        b[8..HEAD].copy_from_slice(&sum.to_le_bytes());
    }

    fn load(sys: &mut dyn System, path: &str, b: &mut [u8; CHUNK]) -> Option<(u32, usize)> {
        let file = sys.open(path).ok()?;
        let mut at = 0;
        while at < CHUNK {
            match sys.read(file, &mut b[at..]) {
                Ok(n) if n > 0 => at += n,
                _ => break,
            }
        }
        let _ = sys.close(file);
        if at == CHUNK { valid(b) } else { None }
    }

    /// The newest valid file: its text is `b[HEAD..HEAD + len]`. Returns the
    /// generation, the file and the length.
    #[inline(never)]
    pub fn newest(sys: &mut dyn System, b: &mut [u8; CHUNK]) -> Option<(u32, usize, usize)> {
        let first = load(sys, FILES[0], b);
        let second = load(sys, FILES[1], b);
        match (first, second) {
            (Some((a, _)), Some((g, len))) if g > a => Some((g, 1, len)),
            (Some(_), _) => load(sys, FILES[0], b).map(|(g, len)| (g, 0, len)),
            (None, Some((g, len))) => Some((g, 1, len)),
            (None, None) => None,
        }
    }
}

impl Job {
    pub fn new(kind: Kind, src: &str, dst: &str) -> Self {
        let card = on_card(dst);
        let tmp = if card && kind != Kind::Settings {
            temp_of(dst)
        } else {
            let mut tmp = Buf::from(dst);
            if kind != Kind::Settings {
                tmp.push(TMP_SUFFIX);
            }
            tmp
        };
        Self {
            kind,
            src: Buf::from(src),
            dst: Buf::from(dst),
            tmp,
            phase: Phase::Begin,
            pending: None,
            source: None,
            temp: None,
            temp_created: false,
            chunk: [0; CHUNK],
            chunk_len: 0,
            chunk_sent: 0,
            done_bytes: 0,
            total_bytes: 0,
            error: 0,
            retried: false,
            cancelled: false,
            stream: false,
            card,
            had: false,
            recovered: false,
            sum: 0,
            check: 0,
            checked: 0,
            busy_since: None,
        }
    }

    /// A save job writes `data` (at most [`CHUNK`] bytes) to `path`.
    pub fn save(path: &str, data: &[u8]) -> Self {
        let mut job = Self::new(Kind::Save, "", path);
        let n = data.len().min(CHUNK);
        job.chunk[..n].copy_from_slice(&data[..n]);
        job.chunk_len = n;
        job.total_bytes = n as u32;
        job
    }

    /// Write `text` (at most [`settings::TEXT`] bytes) as the next generation
    /// of the settings on the card.
    pub fn settings(text: &[u8]) -> Self {
        let mut job = Self::new(Kind::Settings, "", settings::FILES[0]);
        let n = text.len().min(settings::TEXT);
        job.chunk[settings::HEAD..settings::HEAD + n].copy_from_slice(&text[..n]);
        job.chunk_len = n;
        job.total_bytes = CHUNK as u32;
        job
    }

    /// A save job of `total` bytes that the app supplies with [`Job::feed`]
    /// whenever [`Job::wants`] asks. Nothing reaches `path` before the whole
    /// file is written and synced under its temporary name.
    pub fn save_stream(path: &str, total: u32) -> Self {
        let mut job = Self::new(Kind::Save, "", path);
        job.stream = true;
        job.total_bytes = total;
        job
    }

    /// The content was opened from what an interrupted save left.
    pub fn recovered(&mut self, yes: bool) {
        self.recovered = yes;
    }

    /// Output offset of the next chunk the job needs, if it is waiting.
    pub fn wants(&self) -> Option<u32> {
        (self.phase == Phase::Feed && !self.cancelled).then_some(self.done_bytes)
    }

    /// Supply up to [`CHUNK`] bytes at the offset [`Job::wants`] gave.
    /// Returns the number of bytes taken. Feeding nothing fails the job.
    pub fn feed(&mut self, data: &[u8]) -> usize {
        if self.phase != Phase::Feed {
            return 0;
        }
        let room = (self.total_bytes - self.done_bytes) as usize;
        let n = data.len().min(CHUNK).min(room);
        if n == 0 {
            self.fail(status::INVALID);
            return 0;
        }
        self.chunk[..n].copy_from_slice(&data[..n]);
        self.chunk_len = n;
        self.chunk_sent = 0;
        self.phase = Phase::WriteChunk;
        n
    }

    /// Stop at the next point where nothing is in flight. Once the document
    /// itself is being replaced the job runs to its end.
    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    fn fail(&mut self, code: i32) {
        self.error = code;
        self.busy_since = None;
        self.phase = match (self.kind, self.phase) {
            (Kind::Copy | Kind::Save, Phase::Keep | Phase::Commit) if self.card => Phase::Restore,
            (_, Phase::Restore) => {
                // Neither name could be given back: both versions are complete
                // in TMP and BAK, and nothing here may remove them.
                self.error = status::RECOVERY;
                Phase::Finished
            }
            (Kind::Copy | Kind::Save | Kind::Settings, _) => Phase::Abort,
            _ => Phase::Finished,
        };
    }

    /// Start `m`, or ask for its result when it is running. `None`: not yet.
    fn run(&mut self, sys: &mut dyn System, m: Mutation<'_>) -> Result<Option<u64>, i32> {
        let result = match self.pending {
            None => match sys.start(m)? {
                Started::Done(v) => return Ok(Some(v)),
                Started::Pending(c) => {
                    self.pending = Some(c);
                    return Ok(None);
                }
            },
            Some(c) => sys.poll(c),
        };
        if !matches!(result, Ok(None)) {
            self.pending = None;
        }
        result
    }

    fn permille(&self) -> u16 {
        if self.total_bytes == 0 {
            0
        } else {
            (u64::from(self.done_bytes) * 1000 / u64::from(self.total_bytes)) as u16
        }
    }

    pub fn step(&mut self, sys: &mut dyn System) -> Progress {
        if self.cancelled && self.pending.is_none() && !matches!(self.phase, Phase::Keep | Phase::Commit | Phase::Restore | Phase::Abort | Phase::Finished) {
            self.fail(status::CANCELLED);
        }
        match self.advance(sys) {
            Ok(()) => self.busy_since = None,
            Err(status::BUSY) if self.wait_on(sys) => {}
            // Cleanup itself failed: report the original error.
            Err(_) if self.phase == Phase::Abort => self.phase = Phase::Finished,
            Err(code) => self.fail(code),
        }
        match self.phase {
            Phase::Finished if self.error != 0 => Progress::Failed(self.error),
            Phase::Finished => Progress::Done,
            _ => Progress::Running(self.permille()),
        }
    }

    /// Nothing has changed after BUSY, so the same call can be made again.
    fn wait_on(&mut self, sys: &mut dyn System) -> bool {
        let now = sys.now_ms();
        now.saturating_sub(*self.busy_since.get_or_insert(now)) < BUSY_MS
    }

    fn advance(&mut self, sys: &mut dyn System) -> Result<(), i32> {
        // Borrow the path buffers by copy so `self` stays mutable.
        let (src, dst, tmp) = (self.src, self.dst, self.tmp);
        match self.phase {
            Phase::Begin => match self.kind {
                Kind::Mkdir | Kind::Remove | Kind::Rename => {
                    let m = match self.kind {
                        Kind::Mkdir => Mutation::Mkdir(dst.as_str()),
                        Kind::Remove => Mutation::Remove(src.as_str()),
                        _ => Mutation::Rename(src.as_str(), dst.as_str()),
                    };
                    if self.run(sys, m)?.is_some() {
                        self.phase = Phase::Finished;
                    }
                }
                Kind::Settings => self.next_generation(sys)?,
                Kind::Copy | Kind::Save => {
                    if self.kind == Kind::Copy {
                        self.total_bytes = sys.stat(src.as_str())?.size;
                    }
                    if self.card {
                        self.examine(sys)?;
                    }
                    self.phase = Phase::Folder(0);
                }
            },
            Phase::Folder(n) => {
                let dir = match n {
                    0 => split(dst.as_str()).0,
                    1 => split(tmp.as_str()).0,
                    _ => "",
                };
                let backup = backup_of(dst.as_str());
                let dir = if n == 2 { split(backup.as_str()).0 } else { dir };
                let ready = if self.pending.is_some() {
                    self.run(sys, Mutation::Mkdir(dir))?.is_some()
                } else {
                    match sys.stat(if dir.is_empty() { "/" } else { dir }) {
                        Ok(e) if e.dir => true,
                        Ok(_) => return Err(status::EXISTS),
                        Err(status::NOT_FOUND) => self.run(sys, Mutation::Mkdir(dir))?.is_some(),
                        Err(e) => return Err(e),
                    }
                };
                if ready {
                    let last = if self.card && self.kind != Kind::Settings { 2 } else { 0 };
                    self.phase = if n < last { Phase::Folder(n + 1) } else { Phase::OpenTemp };
                }
            }
            Phase::OpenTemp => {
                // The two settings files stay: the older one is written again.
                let exclusive = if self.kind == Kind::Settings { 0 } else { open::EXCLUSIVE };
                match self.run(sys, Mutation::Open(tmp.as_str(), open::WRITE | open::CREATE | exclusive)) {
                    Ok(Some(token)) => {
                        self.temp = Some(token);
                        self.temp_created = self.kind != Kind::Settings;
                        self.phase = if self.kind == Kind::Copy { Phase::OpenSource } else { Phase::ReadChunk };
                    }
                    Ok(None) => {}
                    Err(status::EXISTS) if !self.retried => {
                        self.retried = true;
                        self.phase = Phase::RemoveStale;
                    }
                    Err(e) => return Err(e),
                }
            }
            Phase::RemoveStale => {
                if self.run(sys, Mutation::Remove(tmp.as_str()))?.is_some() {
                    self.phase = Phase::OpenTemp;
                }
            }
            Phase::OpenSource => {
                self.source = Some(sys.open(src.as_str())?);
                self.phase = Phase::ReadChunk;
            }
            Phase::ReadChunk => {
                if let Some(file) = self.source {
                    self.chunk_len = sys.read(file, &mut self.chunk)?;
                    self.chunk_sent = 0;
                    self.phase = if self.chunk_len == 0 { Phase::Sync } else { Phase::WriteChunk };
                } else if self.stream {
                    self.phase = if self.done_bytes >= self.total_bytes { Phase::Sync } else { Phase::Feed };
                } else {
                    // The data is already in the chunk.
                    self.phase = if self.chunk_len == 0 { Phase::Sync } else { Phase::WriteChunk };
                }
            }
            Phase::WriteChunk => {
                let temp = self.temp.ok_or(status::INVALID)?;
                let (from, to) = (self.chunk_sent, self.chunk_len);
                let started = if self.pending.is_none() {
                    // `run` cannot borrow the chunk of the same job.
                    match sys.start(Mutation::Write(temp, &self.chunk[from..to]))? {
                        Started::Done(n) => Some(n),
                        Started::Pending(c) => {
                            self.pending = Some(c);
                            None
                        }
                    }
                } else {
                    self.run(sys, Mutation::Sync(temp))?
                };
                if let Some(n) = started {
                    let n = (n as usize).min(to - from);
                    if n == 0 {
                        return Err(status::NO_SPACE);
                    }
                    self.sum = crc32(self.sum, &self.chunk[from..from + n]);
                    self.chunk_sent += n;
                    self.done_bytes += n as u32;
                    if self.chunk_sent >= self.chunk_len {
                        self.phase = if self.source.is_some() || self.stream { Phase::ReadChunk } else { Phase::Sync };
                    }
                }
            }
            Phase::Sync => {
                let temp = self.temp.ok_or(status::INVALID)?;
                if self.run(sys, Mutation::Sync(temp))?.is_some() {
                    self.phase = Phase::CloseTemp;
                }
            }
            Phase::CloseTemp => {
                if let Some(t) = self.temp.take() {
                    sys.close(t)?;
                }
                if let Some(s) = self.source.take() {
                    sys.close(s)?;
                }
                self.phase = if self.card { Phase::Verify } else { Phase::Commit };
            }
            Phase::Verify => {
                let Some(file) = self.source else {
                    (self.check, self.checked) = (0, 0);
                    self.source = Some(sys.open(tmp.as_str())?);
                    return Ok(());
                };
                let n = sys.read(file, &mut self.chunk)?;
                if n != 0 {
                    self.check = crc32(self.check, &self.chunk[..n]);
                    self.checked += n as u32;
                    return Ok(());
                }
                self.source = None;
                sys.close(file)?;
                if (self.check, self.checked) != (self.sum, self.done_bytes) {
                    return Err(status::CORRUPT);
                }
                self.phase = match self.kind {
                    Kind::Settings => Phase::Finished,
                    _ if self.had => Phase::DropBackup,
                    // The first version: a backup from an earlier life of this
                    // name stays until there is something to replace it.
                    _ => Phase::Commit,
                };
            }
            Phase::DropBackup => {
                let backup = backup_of(dst.as_str());
                let gone = if self.pending.is_none() && missing(sys, backup.as_str()) {
                    true
                } else {
                    self.run(sys, Mutation::Remove(backup.as_str()))?.is_some()
                };
                if gone {
                    self.phase = Phase::Keep;
                }
            }
            Phase::Keep => {
                let backup = backup_of(dst.as_str());
                if self.run(sys, Mutation::Rename(dst.as_str(), backup.as_str()))?.is_some() {
                    self.phase = Phase::Commit;
                }
            }
            Phase::Commit => {
                if self.run(sys, Mutation::Rename(tmp.as_str(), dst.as_str()))?.is_some() {
                    self.temp_created = false;
                    self.phase = Phase::Finished;
                }
            }
            Phase::Restore => {
                let backup = backup_of(dst.as_str());
                let named = if self.pending.is_none() && sys.stat(dst.as_str()).is_ok() {
                    true
                } else if self.had {
                    self.run(sys, Mutation::Rename(backup.as_str(), dst.as_str()))?.is_some()
                } else {
                    // There was no document: the finished new version stays
                    // where it can be found.
                    return Err(status::RECOVERY);
                };
                if named {
                    self.phase = Phase::Abort;
                }
            }
            Phase::Abort => {
                if let Some(t) = self.temp.take() {
                    let _ = sys.close(t);
                }
                if let Some(s) = self.source.take() {
                    let _ = sys.close(s);
                }
                if self.temp_created {
                    if self.run(sys, Mutation::Remove(tmp.as_str()))?.is_none() {
                        return Ok(());
                    }
                    self.temp_created = false;
                }
                self.phase = Phase::Finished;
            }
            Phase::Feed | Phase::Finished => {}
        }
        Ok(())
    }

    /// Before a save on the card: is the name usable, and does the document
    /// exist? One that is missing while its unfinished successor lies in TMP
    /// was being replaced when the power went: starting over would destroy it.
    #[inline(never)]
    fn examine(&mut self, sys: &mut dyn System) -> Result<(), i32> {
        let (dst, tmp) = (self.dst, self.tmp);
        if !usable(dst.as_str()) {
            return Err(status::BAD_NAME);
        }
        match sys.stat(dst.as_str()) {
            Ok(e) if e.dir => return Err(status::EXISTS),
            Ok(_) => self.had = true,
            Err(status::NOT_FOUND) => {
                if !self.recovered && sys.stat(tmp.as_str()).is_ok() {
                    return Err(status::RECOVERY);
                }
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Settings: take the file that does not hold the newest generation.
    #[inline(never)]
    fn next_generation(&mut self, sys: &mut dyn System) -> Result<(), i32> {
        let mut other = [0; CHUNK];
        let (generation, used) = settings::newest(sys, &mut other).map_or((0, 1), |(g, file, _)| (g, file));
        self.dst = Buf::from(settings::FILES[1 - used]);
        self.tmp = self.dst;
        settings::seal(&mut self.chunk, generation.wrapping_add(1).max(1), self.chunk_len);
        self.chunk_len = CHUNK;
        self.phase = Phase::Folder(0);
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.phase == Phase::Finished
    }
}
