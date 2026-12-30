//! Text Editor and Notes (APP-10).
//!
//! One UTF-8 document of at most [`CAP`] bytes is held in place: no heap,
//! no frame buffer. Rows are soft-wrapped by display columns and computed
//! from the text on demand. Saving streams the document through the
//! crash-safe [`Job`] (temp file, SYNC, RENAME), so a failed save leaves the
//! previous file untouched. A CRLF file is edited as LF and saved as CRLF.
//! Undo keeps the last [`UNDO`] edit records.
//!
//! Japanese and Vietnamese input go through the existing LittleIME services
//! with the common adapter [`crate::ime`] (APP-14): Ctrl+Space toggles
//! Japanese, Ctrl+V Vietnamese Telex. The composition is shown in a one-row
//! strip and only a whole commit enters the document, as one undo step.
//!
//! Notes is the same editor started on the `.txt` files of [`NOTES_DIR`].
use crate::ime::{self, Ime};
use crate::jobs::{self, CHUNK, Job, Progress, Trouble};
use crate::strings;
use crate::sys::{NAME_MAX, PATH_MAX, System, status};
use crate::text::{Buf, cells, extension, join, last_unit_start};
use crate::ui::{self, Answer, Buttons, Common, Ctx, Key, Lang, LineEdit, ListState, MessageBox, SCREEN_W, touches};
use crate::{App, Damage, Effect};
use littledors_gui::render::{PixelBuffer, Rect};
use littledors_gui::widget::WidgetKind;
use littledors_sdk::text::Units;

/// Document capacity in bytes.
pub const CAP: usize = 16 * 1024;
/// Undo records kept (each holds up to [`UNDO_BYTES`] bytes).
pub const UNDO: usize = 32;
const UNDO_BYTES: usize = 32;
pub const NOTES_DIR: &str = "/notes";
pub const MAX_NOTES: usize = 32;
const NEEDLE: usize = 64;

strings! {
    enum S {
        Editor => ["Editor", "エディタ", "Soạn thảo"],
        Notes => ["Notes", "メモ", "Ghi chú"],
        Save => ["Save", "保存", "Lưu"],
        SaveAs => ["Save as", "別名", "Lưu mới"],
        Find => ["Find", "検索", "Tìm"],
        Replace => ["Replace", "置換", "Thay"],
        Undo => ["Undo", "戻す", "Hoàn tác"],
        Open => ["Open", "開く", "Mở"],
        New => ["New", "新規", "Mới"],
        Quit => ["Quit", "終了", "Thoát"],
        Saved => ["Saved", "保存しました", "Đã lưu"],
        Untitled => ["(untitled)", "（無題）", "(chưa đặt tên)"],
        FindWhat => ["Find:", "検索する文字列:", "Tìm:"],
        ReplaceWhat => ["Replace:", "置換する文字列:", "Thay:"],
        ReplaceWith => ["With:", "置換後:", "Bằng:"],
        FileName => ["Save as:", "保存先:", "Lưu thành:"],
        NoteName => ["New note:", "新しいメモ:", "Ghi chú mới:"],
        NotFound => ["Not found.", "見つかりません。", "Không tìm thấy."],
        Full => ["Document is full (16 KiB).", "文書が上限（16 KiB）に達しました。", "Tài liệu đã đầy (16 KiB)."],
        TooLarge => ["The file is larger than 16 KiB and was not opened.",
            "16 KiB を超えるファイルは開けません。",
            "Tệp lớn hơn 16 KiB, không mở."],
        NotText => ["Not UTF-8 text; the file was not opened.",
            "UTF-8 のテキストではないため開けません。",
            "Không phải văn bản UTF-8, không mở."],
        Discard => ["Discard unsaved changes?", "保存していない変更を破棄しますか?", "Bỏ các thay đổi chưa lưu?"],
        Unsaved => ["Unsaved", "未保存", "Chưa lưu"],
        ReplaceAll => ["matches. Replace all? (No: this one)", "件あります。すべて置換しますか?（いいえ: この 1 件）",
            "chỗ. Thay tất cả? (Không: chỗ này)"],
        Replaced => ["replaced", "件置換", "đã thay"],
        NothingToUndo => ["Nothing to undo.", "戻せる操作がありません。", "Không có gì để hoàn tác."],
        Overwrite => ["exists. Replace it?", "は既にあります。置き換えますか?", "đã có. Thay thế?"],
        Line => ["Ln", "行", "Dòng"],
        Col => ["Col", "桁", "Cột"],
        Failed => ["Failed", "失敗", "Thất bại"],
        ImeOff => ["IME unavailable", "IME を使えません", "Không có IME"],
        ImeRecover => ["No dictionary: Enter types the reading", "辞書を読めません。Enter で読みを入力",
            "Mất từ điển: Enter nhập nguyên văn"],
        KeysFull => ["Typed too far ahead: keys not taken", "先打ちが一杯です。以降は入りません", "Gõ trước quá nhiều: phím sau bị bỏ"],
        ClauseFixed => ["This clause cannot be resized that way", "この文節の長さは変えられません", "Không đổi được độ dài cụm này"],
        NotHere => ["Not possible here", "ここではできません", "Không thực hiện được ở đây"],
        ReadingFull => ["Too long: Space converts, Enter types", "長すぎます。Space で変換、Enter で確定", "Quá dài: Space chuyển đổi, Enter nhập"],
        KeysDropped => ["Earlier typed keys were not used", "この確認より前の先打ちは使いません", "Phím gõ trước câu hỏi này không dùng"],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prompt {
    Find,
    Replace,
    With,
    SaveAs,
    NewNote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Discard,
    ReplaceAll,
    Overwrite,
}

/// What follows a successful save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Stay,
    Leave,
}

enum Mode {
    Edit,
    List,
    Prompt(Prompt),
    Confirm(MessageBox, Pending),
    Message(MessageBox),
    Saving,
}

/// One soft-wrapped row: `[start, end)` is drawn; `next` starts the next
/// row (`end + 1` after a newline, `end` after a wrap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    start: usize,
    end: usize,
    next: usize,
    last: bool,
}

#[derive(Clone, Copy)]
struct Op {
    pos: u16,
    len: u8,
    insert: bool,
    group: u16,
    bytes: [u8; UNDO_BYTES],
}

impl Op {
    const EMPTY: Self = Self { pos: 0, len: 0, insert: false, group: 0, bytes: [0; UNDO_BYTES] };
}

/// Ring of edit records. One user action is one group; a group whose oldest
/// records were dropped from the ring is not undone at all.
struct Undo {
    ops: [Op; UNDO],
    start: usize,
    len: usize,
    group: u16,
    /// Kind of the action being merged: 0 none, 1 typing, 2 deleting.
    merging: u8,
    lost: Option<u16>,
}

impl Undo {
    const fn new() -> Self {
        Self { ops: [Op::EMPTY; UNDO], start: 0, len: 0, group: 0, merging: 0, lost: None }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.merging = 0;
        self.lost = None;
    }

    /// Start an action. Consecutive actions of the same mergeable kind
    /// (1 typing, 2 deleting; 0 never merges) stay one undo step.
    fn begin(&mut self, kind: u8) {
        if kind == 0 || kind != self.merging {
            self.group = self.group.wrapping_add(1);
        }
        self.merging = kind;
    }

    fn stop(&mut self) {
        self.merging = 0;
    }

    fn top(&mut self) -> Option<&mut Op> {
        if self.len == 0 {
            return None;
        }
        Some(&mut self.ops[(self.start + self.len - 1) % UNDO])
    }

    fn push(&mut self, op: Op) {
        if self.len == UNDO {
            self.lost = Some(self.ops[self.start].group);
            self.start = (self.start + 1) % UNDO;
            self.len -= 1;
        }
        self.ops[(self.start + self.len) % UNDO] = op;
        self.len += 1;
    }

    fn record(&mut self, insert: bool, pos: usize, bytes: &[u8]) {
        let group = self.group;
        if let Some(last) = self.top().filter(|o| o.group == group && o.insert == insert) {
            let (lp, ll, n) = (usize::from(last.pos), usize::from(last.len), bytes.len());
            if ll + n <= UNDO_BYTES {
                if insert && lp + ll == pos {
                    last.bytes[ll..ll + n].copy_from_slice(bytes);
                    last.len += n as u8;
                    return;
                }
                if !insert && pos + n == lp {
                    // Backspace run: the new bytes go in front.
                    last.bytes.copy_within(0..ll, n);
                    last.bytes[..n].copy_from_slice(bytes);
                    last.len += n as u8;
                    last.pos = pos as u16;
                    return;
                }
                if !insert && pos == lp {
                    last.bytes[ll..ll + n].copy_from_slice(bytes);
                    last.len += n as u8;
                    return;
                }
            }
        }
        for (i, chunk) in bytes.chunks(UNDO_BYTES).enumerate() {
            let at = if insert { pos + i * UNDO_BYTES } else { pos };
            let mut op = Op { pos: at as u16, len: chunk.len() as u8, insert, group, bytes: [0; UNDO_BYTES] };
            op.bytes[..chunk.len()].copy_from_slice(chunk);
            self.push(op);
        }
    }

    /// Pop the newest whole group, newest record first.
    fn pop_group(&mut self, out: &mut [Op; UNDO]) -> usize {
        let Some(group) = self.top().map(|o| o.group) else { return 0 };
        if self.lost == Some(group) {
            return 0;
        }
        let mut n = 0;
        while let Some(op) = self.top().filter(|o| o.group == group).copied() {
            out[n] = op;
            n += 1;
            self.len -= 1;
        }
        self.merging = 0;
        n
    }
}

pub struct Editor {
    text: [u8; CAP],
    len: usize,
    cursor: usize,
    /// Start of the first visible row.
    top: usize,
    /// Column kept across Up/Down.
    want: Option<i16>,
    path: Buf<PATH_MAX>,
    target: Buf<PATH_MAX>,
    modified: bool,
    crlf: bool,
    /// Built as Notes: no argument opens the note list.
    pub notes: bool,
    dir: Buf<PATH_MAX>,
    listed: bool,
    mode: Mode,
    field: LineEdit<PATH_MAX>,
    /// The prompt still shows its prefilled text: typing replaces it.
    fresh: bool,
    find: Buf<NEEDLE>,
    with: Buf<NEEDLE>,
    hit: Option<(usize, usize)>,
    undo: Undo,
    job: Option<Job>,
    /// Save: source offset of the next byte to feed. Mkdir: save follows.
    save_at: usize,
    /// The document whose interrupted save the text came from.
    origin: Buf<PATH_MAX>,
    after: After,
    progress: u16,
    lang: Lang,
    notice: Option<S>,
    names: [Buf<NAME_MAX>; MAX_NOTES],
    count: usize,
    list: ListState,
    line_no: u32,
    col_no: u32,
    /// APP-14: the common IME adapter (direct input until a mode key).
    ime: Ime,
    view: View,
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Display columns of one unit (controls and zero-width units take one).
/// Text rows the screen can hold with the smaller face.
const ROWS: usize = 24;

/// What the document view shows: one value per text row and one for the
/// status bar. Two views that are equal here have the same pixels.
struct View {
    rows: [u32; ROWS],
    /// Where each row starts in the text, as long as nothing changes.
    starts: [u16; ROWS],
    status: u32,
    valid: bool,
}

impl View {
    const fn new() -> Self {
        Self { rows: [0; ROWS], starts: [0; ROWS], status: 0, valid: false }
    }
}

/// FNV-1a.
fn mix(mut h: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

fn mix_word(h: u32, word: usize) -> u32 {
    mix(h, &(word as u32).to_le_bytes())
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Editor {
    pub const fn new(notes: bool) -> Self {
        Self {
            text: [0; CAP],
            len: 0,
            cursor: 0,
            top: 0,
            want: None,
            path: Buf::new(),
            target: Buf::new(),
            modified: false,
            crlf: false,
            notes,
            dir: Buf::from_const(NOTES_DIR),
            listed: false,
            mode: Mode::Edit,
            field: LineEdit::new(),
            fresh: false,
            find: Buf::new(),
            with: Buf::new(),
            hit: None,
            undo: Undo::new(),
            job: None,
            save_at: 0,
            origin: Buf::new(),
            after: After::Stay,
            progress: 0,
            lang: Lang::En,
            notice: None,
            names: [const { Buf::new() }; MAX_NOTES],
            count: 0,
            list: ListState { len: 0, sel: 0, top: 0 },
            line_no: 1,
            col_no: 1,
            ime: Ime::new(),
            view: View::new(),
        }
    }

    pub fn ime(&self) -> &Ime {
        &self.ime
    }

    /// What the status bar says in place of the position; "" when nothing.
    pub fn notice(&self, lang: Lang) -> &'static str {
        self.notice.map_or("", |n| n.get(lang))
    }

    pub fn text(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }

    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn modified(&self) -> bool {
        self.modified
    }

    pub fn crlf(&self) -> bool {
        self.crlf
    }

    pub fn listing(&self) -> bool {
        matches!(self.mode, Mode::List)
    }

    pub fn note_names(&self) -> impl Iterator<Item = &str> {
        self.names[..self.count].iter().map(Buf::as_str)
    }

    // ------------------------------------------------------------ text ----

    /// The longest valid UTF-8 prefix of `[at, at + max)`.
    fn window(&self, at: usize, max: usize) -> &str {
        let end = (at + max).min(self.len);
        let bytes = &self.text[at.min(end)..end];
        match core::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
        }
    }

    fn slice(&self, a: usize, b: usize) -> &str {
        core::str::from_utf8(&self.text[a..b]).unwrap_or("")
    }

    fn line_start(&self, pos: usize) -> usize {
        self.text[..pos].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1)
    }

    fn row(&self, start: usize, cols: i16) -> Row {
        let s = self.window(start, cols as usize * 8 + 16);
        let (mut used, mut at) = (0, start);
        for (n, w) in cells(s) {
            if self.text[at] == b'\n' {
                return Row { start, end: at, next: at + 1, last: false };
            }
            let w = w.max(1);
            if used + w > cols {
                break;
            }
            used += w;
            at += n;
        }
        if at >= self.len {
            return Row { start, end: at, next: at, last: true };
        }
        // Never stall on a row that takes nothing.
        let next = if at == start { (start + 1..=self.len).find(|&i| i == self.len || self.text[i] & 0xc0 != 0x80).unwrap_or(self.len) } else { at };
        Row { start, end: at, next, last: false }
    }

    fn row_start_of(&self, pos: usize, cols: i16) -> usize {
        let mut s = self.line_start(pos);
        loop {
            let r = self.row(s, cols);
            if pos < r.next || r.last || r.next <= s {
                return s;
            }
            s = r.next;
        }
    }

    fn prev_row(&self, start: usize, cols: i16) -> Option<usize> {
        if start == 0 {
            return None;
        }
        let mut s = if self.text[start - 1] == b'\n' { self.line_start(start - 1) } else { self.line_start(start) };
        loop {
            let r = self.row(s, cols);
            if r.next >= start || r.last {
                return Some(s);
            }
            s = r.next;
        }
    }

    fn cols_between(&self, a: usize, b: usize) -> i16 {
        cells(self.slice(a, b)).map(|(_, w)| w.max(1)).sum()
    }

    fn pos_at_col(&self, r: Row, col: i16) -> usize {
        let mut used = 0;
        let mut at = r.start;
        for (n, w) in cells(self.slice(r.start, r.end)) {
            let w = w.max(1);
            if used + w > col {
                break;
            }
            used += w;
            at += n;
        }
        at
    }

    fn next_unit(&self, pos: usize) -> usize {
        Units::new(self.window(pos, 32)).next().map_or(pos, |u| pos + u.len())
    }

    fn prev_unit(&self, pos: usize) -> usize {
        let mut from = pos.saturating_sub(32);
        while from > 0 && self.text[from] & 0xc0 == 0x80 {
            from -= 1;
        }
        from + last_unit_start(self.slice(from, pos))
    }

    fn update_pos(&mut self) {
        let ls = self.line_start(self.cursor);
        self.line_no = self.text[..ls].iter().filter(|&&b| b == b'\n').count() as u32 + 1;
        self.col_no = Units::new(self.slice(ls, self.cursor)).count() as u32 + 1;
    }

    fn insert(&mut self, s: &str) -> bool {
        let n = s.len();
        if self.len + n > CAP {
            self.notice = Some(S::Full);
            return false;
        }
        let at = self.cursor;
        self.text.copy_within(at..self.len, at + n);
        self.text[at..at + n].copy_from_slice(s.as_bytes());
        self.len += n;
        self.undo.record(true, at, s.as_bytes());
        self.cursor = at + n;
        self.modified = true;
        self.hit = None;
        true
    }

    fn delete(&mut self, a: usize, b: usize) {
        if a >= b {
            return;
        }
        self.undo.record(false, a, &self.text[a..b]);
        self.text.copy_within(b..self.len, a);
        self.len -= b - a;
        self.cursor = a;
        self.modified = true;
        self.hit = None;
    }

    fn raw_insert(&mut self, at: usize, bytes: &[u8]) -> bool {
        if self.len + bytes.len() > CAP {
            return false;
        }
        self.text.copy_within(at..self.len, at + bytes.len());
        self.text[at..at + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        true
    }

    fn raw_delete(&mut self, a: usize, b: usize) {
        self.text.copy_within(b..self.len, a);
        self.len -= b - a;
    }

    #[inline(never)]
    fn undo(&mut self, cols: i16) {
        let mut ops = [Op::EMPTY; UNDO];
        let n = self.undo.pop_group(&mut ops);
        if n == 0 {
            self.notice = Some(S::NothingToUndo);
            return;
        }
        for op in &ops[..n] {
            let (pos, len) = (usize::from(op.pos), usize::from(op.len));
            if op.insert {
                self.raw_delete(pos, pos + len);
                self.cursor = pos;
            } else {
                self.raw_insert(pos, &op.bytes[..len]);
                self.cursor = pos + len;
            }
        }
        self.cursor = self.cursor.min(self.len);
        self.modified = true;
        self.hit = None;
        self.top = self.row_start_of(self.top.min(self.len), cols);
    }

    // ---------------------------------------------------------- search ----

    fn matches_at(&self, at: usize, needle: &[u8]) -> bool {
        at + needle.len() <= self.len && self.text[at..at + needle.len()].eq_ignore_ascii_case(needle)
    }

    /// Next match at or after `from`, wrapping once (ASCII case ignored).
    fn search(&self, from: usize, needle: &[u8], wrap: bool) -> Option<usize> {
        if needle.is_empty() || needle.len() > self.len {
            return None;
        }
        let last = self.len - needle.len();
        (from..=last).find(|&i| self.matches_at(i, needle)).or_else(|| {
            if wrap { (0..from.min(last + 1)).find(|&i| self.matches_at(i, needle)) } else { None }
        })
    }

    fn find_next(&mut self, from: usize) -> bool {
        let needle = self.find;
        match self.search(from, needle.as_str().as_bytes(), true) {
            Some(at) => {
                self.cursor = at;
                self.hit = Some((at, at + needle.len()));
                true
            }
            None => {
                self.hit = None;
                self.notice = Some(S::NotFound);
                false
            }
        }
    }

    fn count_matches(&self) -> usize {
        let needle = self.find.as_str().as_bytes();
        let (mut n, mut at) = (0, 0);
        while let Some(i) = self.search(at, needle, false) {
            n += 1;
            at = i + needle.len().max(1);
        }
        n
    }

    /// Replace the match at the cursor. False when it no longer matches or
    /// the document would overflow.
    fn replace_here(&mut self) -> bool {
        let (find, with) = (self.find, self.with);
        if !self.matches_at(self.cursor, find.as_str().as_bytes()) || self.len - find.len() + with.len() > CAP {
            return false;
        }
        let at = self.cursor;
        self.delete(at, at + find.len());
        self.insert(with.as_str())
    }

    #[inline(never)]
    fn replace_all(&mut self) -> usize {
        let (find, with) = (self.find, self.with);
        let mut n = 0;
        let mut at = 0;
        while let Some(i) = self.search(at, find.as_str().as_bytes(), false) {
            self.cursor = i;
            if !self.replace_here() {
                self.notice = Some(S::Full);
                break;
            }
            n += 1;
            at = i + with.len();
        }
        n
    }

    // ------------------------------------------------------------ files ----

    fn message(&mut self, title: &'static str, text: &str, error: bool) {
        let mut b = MessageBox::new(title, text, Buttons::Ok);
        b.error = error;
        self.mode = Mode::Message(b);
    }

    fn error(&mut self, sys: &mut dyn System, code: i32) {
        let text = jobs::explain(sys, code, self.target.as_str(), self.lang);
        self.message(S::Failed.get(self.lang), text.as_str(), true);
    }

    fn reset(&mut self) {
        self.len = 0;
        self.cursor = 0;
        self.top = 0;
        self.want = None;
        self.modified = false;
        self.crlf = false;
        self.hit = None;
        self.undo.clear();
        self.path.clear();
        self.origin.clear();
        self.update_pos();
    }

    /// Load `path`. On any failure the buffer is empty and has no path, so
    /// a later save cannot overwrite the file that failed to open.
    #[inline(never)]
    fn load(&mut self, sys: &mut dyn System, path: &str) -> Result<(), S> {
        self.reset();
        // The document has no name of its own any more, but an interrupted
        // save left a version of it.
        let left = jobs::left_over(sys, path);
        let name = path;
        let path = left.as_ref().map_or(path, |p| p.as_str());
        let size = sys.stat(path).map_err(|_| S::NotFound)?.size as usize;
        if size > CAP {
            return Err(S::TooLarge);
        }
        let file = sys.open(path).map_err(|_| S::NotFound)?;
        let mut more = [0u8; 1];
        let result = loop {
            if self.len == CAP {
                break match sys.read(file, &mut more) {
                    Ok(0) => Ok(()),
                    _ => Err(S::TooLarge),
                };
            }
            match sys.read(file, &mut self.text[self.len..]) {
                Ok(0) => break Ok(()),
                Ok(n) => self.len += n,
                Err(_) => break Err(S::NotFound),
            }
        };
        let _ = sys.close(file);
        let valid = core::str::from_utf8(&self.text[..self.len]).is_ok() && !self.text[..self.len].contains(&0);
        let result = result.and(if valid { Ok(()) } else { Err(S::NotText) });
        if let Err(e) = result {
            self.reset();
            return Err(e);
        }
        // CRLF -> LF in place; remembered for the save.
        if self.text[..self.len].windows(2).any(|w| w == b"\r\n") {
            let mut w = 0;
            for r in 0..self.len {
                let b = self.text[r];
                if b == b'\r' && r + 1 < self.len && self.text[r + 1] == b'\n' {
                    continue;
                }
                self.text[w] = b;
                w += 1;
            }
            self.len = w;
            self.crlf = true;
        }
        self.path = Buf::from(name);
        if left.is_some() {
            self.origin = self.path;
            self.modified = true;
        } else if let Some(document) = jobs::document_of(path) {
            self.origin = document;
        }
        self.update_pos();
        Ok(())
    }

    fn saved_size(&self) -> u32 {
        let lf = if self.crlf { self.text[..self.len].iter().filter(|&&b| b == b'\n').count() } else { 0 };
        (self.len + lf) as u32
    }

    fn start_save(&mut self, sys: &mut dyn System, path: &str, after: After) {
        if jobs::document_of(path).is_some() {
            // Opened from TMP or BAK: it is saved as the document itself.
            self.open_prompt(Prompt::SaveAs);
            return;
        }
        self.target = Buf::from(path);
        if !jobs::writable(sys, path) {
            self.error(sys, status::READ_ONLY);
            return;
        }
        self.after = after;
        self.progress = 0;
        self.mode = Mode::Saving;
        self.begin_save_job();
    }

    // A Job is over 1 KiB and is built on the stack before it is stored:
    // out of line, because `start_save` is on the deepest path of the Editor.
    #[inline(never)]
    fn begin_save_job(&mut self) {
        self.save_at = 0;
        let mut job = Job::save_stream(self.target.as_str(), self.saved_size());
        job.recovered(self.origin.as_str() == self.target.as_str());
        self.job = Some(job);
    }

    /// The next chunk of the document as saved (LF -> CRLF when needed).
    fn chunk(&self, from: usize, out: &mut [u8; CHUNK]) -> (usize, usize) {
        if !self.crlf {
            let n = (self.len - from).min(CHUNK);
            out[..n].copy_from_slice(&self.text[from..from + n]);
            return (n, n);
        }
        let (mut r, mut w) = (from, 0);
        while r < self.len {
            let b = self.text[r];
            let need = if b == b'\n' { 2 } else { 1 };
            if w + need > CHUNK {
                break;
            }
            if b == b'\n' {
                out[w] = b'\r';
                w += 1;
            }
            out[w] = b;
            w += 1;
            r += 1;
        }
        (r - from, w)
    }

    #[inline(never)]
    fn reload_list(&mut self, sys: &mut dyn System) {
        self.count = 0;
        let dir = self.dir;
        // Then the notes that an interrupted save left without a name.
        let unfinished = join::<PATH_MAX>(dir.as_str(), "TMP").unwrap_or_default();
        let unfinished = unfinished.as_str();
        let (mut i, mut from) = (0, dir.as_str());
        loop {
            let e = match sys.read_dir(from, i) {
                Ok(Some(e)) => e,
                _ if from != unfinished && jobs::on_card(from) => {
                    (i, from) = (0, unfinished);
                    continue;
                }
                _ => break,
            };
            i += 1;
            let known = from == unfinished && self.names[..self.count].iter().any(|n| n.as_str().eq_ignore_ascii_case(e.name()));
            if !e.dir && !known && extension(e.name()).eq_ignore_ascii_case("txt") && self.count < MAX_NOTES {
                // Insertion sort by name.
                let name = Buf::<NAME_MAX>::from(e.name());
                let mut at = self.count;
                while at > 0 && self.names[at - 1].as_str() > name.as_str() {
                    self.names[at] = self.names[at - 1];
                    at -= 1;
                }
                self.names[at] = name;
                self.count += 1;
            }
            if i > 256 {
                break;
            }
        }
        self.list.set_len(self.count);
        self.mode = Mode::List;
        self.listed = true;
    }

    fn new_note_name(&self) -> Buf<NAME_MAX> {
        for n in 1..1000 {
            let name = Buf::<NAME_MAX>::format(format_args!("NOTE{n:03}.TXT"));
            if !self.note_names().any(|x| x.eq_ignore_ascii_case(name.as_str())) {
                return name;
            }
        }
        Buf::from("NOTE.TXT")
    }

    /// Leave the document: back to the note list, or exit the app.
    fn leave(&mut self, sys: &mut dyn System) -> Effect {
        // A composition is not part of the document: it is dropped with the
        // session (the supervisor retires the engine with the focus).
        if self.listed {
            // The next note asks the supervisor again for the chosen engine.
            self.ime.restart();
            self.reset();
            self.reload_list(sys);
            Effect::Repaint
        } else {
            self.ime.stop();
            Effect::Exit
        }
    }

    fn open_prompt(&mut self, p: Prompt) {
        let initial: Buf<PATH_MAX> = match p {
            Prompt::Find | Prompt::Replace => Buf::from(self.find.as_str()),
            Prompt::With => Buf::from(self.with.as_str()),
            Prompt::SaveAs => {
                if !self.origin.is_empty() {
                    self.origin
                } else if self.path.is_empty() {
                    let dir = if self.dir.as_str() == NOTES_DIR { "" } else { self.dir.as_str() };
                    join(dir, "NEW.TXT").unwrap_or_default()
                } else {
                    self.path
                }
            }
            Prompt::NewNote => Buf::from(self.new_note_name().as_str()),
        };
        self.field.set(initial.as_str());
        self.fresh = matches!(p, Prompt::Find | Prompt::Replace | Prompt::With);
        self.mode = Mode::Prompt(p);
    }

    fn submit(&mut self, p: Prompt, sys: &mut dyn System, cols: i16) {
        let text = Buf::<PATH_MAX>::from(self.field.text());
        self.mode = Mode::Edit;
        match p {
            Prompt::Find => {
                self.find = Buf::from(text.as_str());
                let from = self.cursor + usize::from(self.hit.is_some());
                self.find_next(from);
            }
            Prompt::Replace => {
                self.find = Buf::from(text.as_str());
                if !self.find.is_empty() {
                    self.open_prompt(Prompt::With);
                }
            }
            Prompt::With => {
                self.with = Buf::from(text.as_str());
                let n = self.count_matches();
                if n == 0 || !self.find_next(self.cursor) {
                    self.notice = Some(S::NotFound);
                    return;
                }
                let msg = Buf::<160>::format(format_args!("{n} {}", S::ReplaceAll.get(self.lang)));
                self.mode = Mode::Confirm(MessageBox::new(S::Replace.get(self.lang), msg.as_str(), Buttons::YesNo), Pending::ReplaceAll);
            }
            Prompt::SaveAs => {
                let path = text.as_str().trim();
                if !path.starts_with('/') || path.ends_with('/') {
                    self.target = Buf::new();
                    self.error(sys, status::BAD_NAME);
                    return;
                }
                if path != self.path.as_str() && sys.stat(path).is_ok() {
                    self.target = Buf::from(path);
                    let msg = Buf::<200>::format(format_args!("{path} {}", S::Overwrite.get(self.lang)));
                    self.mode = Mode::Confirm(MessageBox::new(S::SaveAs.get(self.lang), msg.as_str(), Buttons::YesNo), Pending::Overwrite);
                    return;
                }
                let path = Buf::<PATH_MAX>::from(path);
                self.start_save(sys, path.as_str(), After::Stay);
            }
            Prompt::NewNote => {
                let name = text.as_str().trim();
                let Some(path) = join::<PATH_MAX>(self.dir.as_str(), name).filter(|_| !name.is_empty() && !name.contains('/')) else {
                    self.mode = Mode::List;
                    return;
                };
                if sys.stat(path.as_str()).is_ok() {
                    if self.load(sys, path.as_str()).is_err() {
                        self.mode = Mode::List;
                        return;
                    }
                } else {
                    self.reset();
                    self.path = path;
                }
                self.top = 0;
            }
        }
        let _ = cols;
    }

    // ------------------------------------------------------------- keys ----

    fn cols(ui: &Ctx<'_>) -> i16 {
        (SCREEN_W - 8) / ui.cell_w()
    }

    fn text_rect(ui: &Ctx<'_>) -> Rect {
        let body = ui.body();
        Rect::new(0, body.y + 2, SCREEN_W, body.h - 4)
    }

    fn visible(ui: &Ctx<'_>) -> usize {
        (Self::text_rect(ui).h / ui.line_h()).max(1) as usize
    }

    /// Keep the cursor row on screen.
    fn follow(&mut self, cols: i16, visible: usize) {
        if self.cursor < self.top {
            self.top = self.row_start_of(self.cursor, cols);
            return;
        }
        let mut s = self.top;
        for _ in 0..visible {
            let r = self.row(s, cols);
            if self.cursor < r.next || r.last {
                return;
            }
            s = r.next;
        }
        let mut t = self.row_start_of(self.cursor, cols);
        for _ in 1..visible {
            match self.prev_row(t, cols) {
                Some(p) => t = p,
                None => break,
            }
        }
        self.top = t;
    }

    /// Screen row index of the cursor (visible rows only).
    fn cursor_row(&self, cols: i16, visible: usize) -> Option<usize> {
        let mut s = self.top;
        for i in 0..visible {
            let r = self.row(s, cols);
            if self.cursor >= r.start && (self.cursor < r.next || r.last) {
                return Some(i);
            }
            if r.last {
                return None;
            }
            s = r.next;
        }
        None
    }

    fn vertical(&mut self, down: bool, steps: usize, cols: i16) {
        let s = self.row_start_of(self.cursor, cols);
        let col = self.want.unwrap_or_else(|| self.cols_between(s, self.cursor));
        let mut row = s;
        for _ in 0..steps {
            let next = if down {
                let r = self.row(row, cols);
                (!r.last).then_some(r.next)
            } else {
                self.prev_row(row, cols)
            };
            match next {
                Some(n) => row = n,
                None => break,
            }
        }
        let r = self.row(row, cols);
        self.cursor = self.pos_at_col(r, col);
        self.want = Some(col);
    }

    #[inline(never)]
    fn edit_key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        let (cols, visible) = (Self::cols(ui), Self::visible(ui));
        let keep_want = matches!(key, Key::Up | Key::Down | Key::PageUp | Key::PageDown);
        match key {
            Key::Char(c) => {
                self.undo.begin(if c == ' ' { 0 } else { 1 });
                let mut b = [0u8; 4];
                self.insert(c.encode_utf8(&mut b));
            }
            Key::Enter => {
                self.undo.begin(0);
                self.insert("\n");
            }
            Key::Tab => {
                self.undo.begin(0);
                self.insert("    ");
            }
            Key::Backspace => {
                if self.cursor > 0 {
                    self.undo.begin(2);
                    let a = self.prev_unit(self.cursor);
                    self.delete(a, self.cursor);
                }
            }
            Key::Delete => {
                if self.cursor < self.len {
                    self.undo.begin(2);
                    let b = self.next_unit(self.cursor);
                    self.delete(self.cursor, b);
                }
            }
            Key::Ctrl('z') | Key::F(6) => self.undo(cols),
            _ => {
                self.undo.stop();
                match key {
                    Key::Left => self.cursor = self.prev_unit(self.cursor),
                    Key::Right => self.cursor = self.next_unit(self.cursor),
                    Key::Up => self.vertical(false, 1, cols),
                    Key::Down => self.vertical(true, 1, cols),
                    Key::PageUp => self.vertical(false, visible.saturating_sub(1).max(1), cols),
                    Key::PageDown => self.vertical(true, visible.saturating_sub(1).max(1), cols),
                    Key::Home => self.cursor = self.row_start_of(self.cursor, cols),
                    Key::End => {
                        let r = self.row(self.row_start_of(self.cursor, cols), cols);
                        self.cursor = r.end;
                    }
                    Key::Ctrl('s') | Key::F(2) => {
                        if self.path.is_empty() {
                            self.open_prompt(Prompt::SaveAs);
                        } else {
                            let path = self.path;
                            self.start_save(sys, path.as_str(), After::Stay);
                        }
                        return Effect::Repaint;
                    }
                    Key::F(8) => self.open_prompt(Prompt::SaveAs),
                    Key::Ctrl('f') | Key::F(3) => self.open_prompt(Prompt::Find),
                    Key::Ctrl('g') | Key::F(4) => {
                        let from = self.cursor + usize::from(self.hit.is_some_and(|(a, _)| a == self.cursor));
                        self.find_next(from);
                    }
                    Key::Ctrl('r') | Key::F(5) => self.open_prompt(Prompt::Replace),
                    Key::Esc => {
                        if self.modified {
                            self.mode = Mode::Confirm(
                                MessageBox::new(S::Unsaved.get(self.lang), S::Discard.get(self.lang), Buttons::YesNo),
                                Pending::Discard,
                            );
                            return Effect::Repaint;
                        }
                        return self.leave(sys);
                    }
                    _ => return Effect::None,
                }
            }
        }
        if !keep_want {
            self.want = None;
        }
        self.follow(cols, visible);
        self.update_pos();
        Effect::Repaint
    }

    /// The document view as it has to be on the screen now.
    #[inline(never)]
    fn look(&self, ui: &Ctx<'_>) -> View {
        const START: u32 = 0x811c_9dc5;
        let (cols, visible) = (Self::cols(ui), Self::visible(ui).min(ROWS));
        let mut view = View { rows: [START; ROWS], starts: [0; ROWS], status: START, valid: true };
        let mut s = self.top;
        for i in 0..visible {
            let row = self.row(s, cols);
            view.starts[i] = s as u16;
            let mut h = mix(START, self.slice(row.start, row.end).as_bytes());
            if let Some((a, b)) = self.hit.filter(|&(a, b)| a < row.end.max(row.start + 1) && b > row.start) {
                h = mix_word(mix_word(mix(h, b"hit"), a.max(row.start) - row.start), b.min(row.end) - row.start);
            }
            if self.cursor >= row.start && (self.cursor < row.next || row.last) {
                h = mix_word(mix(h, b"caret"), self.cursor - row.start);
            }
            view.rows[i] = h;
            if row.last {
                // Marks the end for `paint_text`.
                view.starts[(i + 1).min(ROWS - 1)] = u16::MAX;
                break;
            }
            s = row.next;
        }
        if self.ime.composing() {
            let row = ((self.strip_rect(ui).y - Self::text_rect(ui).y) / ui.line_h()) as usize;
            let (text, caret) = self.ime.preedit();
            let (n, of) = self.ime.position().unwrap_or((0, 0));
            let mut h = mix_word(mix(START, text.as_bytes()), caret);
            let (a, b) = self.ime.focus().map_or((0, 0), |(a, b)| (a + 1, b));
            h = mix(mix(h, &[n, of, a as u8, b as u8]), Self::ime_tag(&self.ime).as_bytes());
            view.rows[row.min(ROWS - 1)] = mix(h, b"strip");
        }
        let notice = self.notice.map_or("", |n| n.get(ui.lang));
        let mut h = mix(mix(START, self.path.as_str().as_bytes()), &[u8::from(self.modified), ui.lang as u8]);
        h = mix(mix(h, notice.as_bytes()), Self::ime_tag(&self.ime).as_bytes());
        view.status = mix_word(mix_word(h, self.line_no as usize), self.col_no as usize);
        view
    }

    /// Turn "something changed" into the rows and the bar that did. Every
    /// key and tick ends here, so the view describes what is on the screen,
    /// or is about to be, whenever the document is in front.
    fn trim(&mut self, effect: Effect, ui: &Ctx<'_>) -> Effect {
        if matches!(effect, Effect::None | Effect::Exit) {
            return effect;
        }
        if !matches!(self.mode, Mode::Edit) {
            self.view.valid = false;
            return effect;
        }
        let new = self.look(ui);
        let old = core::mem::replace(&mut self.view, new);
        if !old.valid {
            return Effect::Repaint;
        }
        let r = Self::text_rect(ui);
        let (lh, visible) = (ui.line_h(), Self::visible(ui).min(ROWS));
        let mut d = Damage::new();
        if old.status != self.view.status {
            d.push(ui.status_rect());
        }
        let differs = |i: usize| i < visible && old.rows[i] != self.view.rows[i];
        let mut i = 0;
        while i < visible {
            if differs(i) {
                let from = i;
                while differs(i) {
                    i += 1;
                }
                if !d.push(Rect::new(0, r.y + from as i16 * lh, SCREEN_W, (i - from) as i16 * lh)) {
                    return Effect::Repaint;
                }
            }
            i += 1;
        }
        if d.as_slice().is_empty() { Effect::None } else { Effect::Damage(d) }
    }

    /// The first key or tick after START: the shell draws the whole screen.
    fn first_view(&mut self, ui: &Ctx<'_>) {
        if !self.view.valid && matches!(self.mode, Mode::Edit) {
            self.view = self.look(ui);
        }
    }
}

impl Editor {
    /// After [`Self::load`]: the document, or a word about what happened.
    fn opened(&mut self, result: Result<(), S>) {
        let l = self.lang;
        match result {
            Ok(()) if self.modified => self.message(S::Unsaved.get(l), Trouble::Recovered.get(l), false),
            Ok(()) => self.mode = Mode::Edit,
            Err(e) => self.message(S::Failed.get(l), e.get(l), true),
        }
    }
}

impl App for Editor {
    fn start(&mut self, sys: &mut dyn System) -> Effect {
        self.dir = Buf::from(jobs::documents(sys, NOTES_DIR));
        self.lang = crate::prefs::Prefs::load(sys).lang.unwrap_or(Lang::En);
        let arg = sys.launch().map(|f| Buf::<PATH_MAX>::from(f.argument())).unwrap_or_default();
        let arg = arg.as_str();
        if !arg.is_empty() && sys.stat(arg).is_ok_and(|e| e.dir) {
            self.dir = Buf::from(arg);
            self.reload_list(sys);
        } else if !arg.is_empty() {
            let result = self.load(sys, arg);
            self.opened(result);
        } else if self.notes {
            self.reload_list(sys);
        }
        Effect::Repaint
    }

    fn key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.first_view(ui);
        // A key clears the notice: the status bar must be redrawn then.
        let had = self.notice.take().is_some();
        // Keys stay in order: behind the ones still waiting, and behind a
        // running save (Esc cancels it at once).
        let wait = if self.job.is_some() { key != Key::Esc } else { self.ime.queued() != 0 };
        let effect = if wait && !matches!(self.mode, Mode::Edit) {
            self.ime.hold(key);
            Effect::None
        } else {
            self.key_mode(key, sys, ui)
        };
        let refused = self.ime.take_refused();
        if refused {
            self.notice = Some(S::KeysFull);
        }
        let effect = match effect {
            Effect::None if had || refused => {
                let mut d = Damage::new();
                d.push(ui.status_rect());
                Effect::Damage(d)
            }
            e => e,
        };
        self.trim(effect, ui)
    }

    fn tick(&mut self, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.first_view(ui);
        let effect = self.work(sys, ui);
        self.trim(effect, ui)
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.ime.queued() != 0 || (matches!(self.mode, Mode::Edit) && self.ime.busy())
    }

    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let l = ui.lang;
        if touches(band, ui.status_rect()) {
            self.paint_status(pb, band, ui);
        }
        let body = ui.body();
        if touches(band, body) {
            pb.fill_rect(body.intersect(band), ui.theme.bg());
        }
        if matches!(self.mode, Mode::List | Mode::Prompt(Prompt::NewNote)) || (self.listed && self.path.is_empty() && matches!(self.mode, Mode::Message(_))) {
            let r = Self::text_rect(ui);
            ui::list(pb, band, ui, r, &self.list, true, |i, line| {
                line.push(self.names[i].as_str());
            });
            ui::softkeys(pb, band, ui, &[("Enter", S::Open.get(l)), ("F7", S::New.get(l)), ("Esc", S::Quit.get(l))]);
            match &self.mode {
                Mode::Prompt(_) => self.paint_prompt(pb, band, ui),
                Mode::Message(b) => b.paint(pb, band, ui),
                _ => {}
            }
            return;
        }
        self.paint_text(pb, band, ui);
        self.paint_strip(pb, band, ui);
        ui::softkeys(pb, band, ui, &[("F2", S::Save.get(l)), ("F3", S::Find.get(l)), ("F5", S::Replace.get(l)), ("F6", S::Undo.get(l))]);
        match &self.mode {
            Mode::Prompt(_) => self.paint_prompt(pb, band, ui),
            Mode::Confirm(b, _) | Mode::Message(b) => b.paint(pb, band, ui),
            Mode::Saving => {
                let lh = ui.line_h();
                let r = ui::center(ui::screen(), 240, 3 * lh + 14);
                let mut text = Buf::<64>::from(S::Save.get(l));
                text.push("\n\n\nEsc: ");
                text.push(Common::Cancel.get(l));
                ui::widget(pb, band, ui, WidgetKind::Dialog, r, text.as_str(), false, 0, 0);
                ui::progress(pb, band, ui, Rect::new(r.x + 8, r.y + lh + 8, r.w - 16, lh - 2), self.progress);
            }
            Mode::Edit | Mode::List => {}
        }
    }
}

impl Editor {
    fn paint_status(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let l = ui.lang;
        let title = if self.notes { S::Notes } else { S::Editor };
        let name = if self.path.is_empty() { S::Untitled.get(l) } else { basename(self.path.as_str()) };
        let left = match self.mode {
            Mode::List => Buf::<96>::format(format_args!("{} · {}", title.get(l), self.dir.as_str())),
            _ => Buf::<96>::format(format_args!("{} · {}{}", title.get(l), name, if self.modified { " *" } else { "" })),
        };
        let pos = Buf::<40>::format(format_args!("{} {} {} {}", S::Line.get(l), self.line_no, S::Col.get(l), self.col_no));
        let tagged = Buf::<48>::format(format_args!("{}{}", Self::ime_tag(&self.ime), pos.as_str()));
        let right = match (self.notice, &self.mode) {
            (Some(n), _) => n.get(l),
            (None, Mode::List) => "",
            _ => tagged.as_str(),
        };
        // A long notice takes the whole bar rather than overprinting the title.
        let left = if self.notice.is_some() && ui.width(left.as_str()) + ui.width(right) + 12 > SCREEN_W {
            ""
        } else {
            left.as_str()
        };
        ui::status_bar(pb, band, ui, left, right);
    }

    fn work(&mut self, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        if self.job.is_none() {
            if self.ime.queued() == 0 || matches!(self.mode, Mode::Edit) {
                return self.ime_turn(sys, ui);
            }
            // A key typed ahead opened something in front of the text.
            if matches!(self.mode, Mode::Confirm(..) | Mode::Message(_)) {
                // Never answer a question nobody has seen yet.
                self.ime.drop_keys();
                self.notice = Some(S::KeysDropped);
                return Effect::Repaint;
            }
            return match self.ime.next_key() {
                Some(key) => self.key_mode(key, sys, ui),
                None => Effect::None,
            };
        }
        for _ in 0..8 {
            let Some(job) = self.job.as_mut() else { break };
            if job.wants().is_some() {
                let mut out = [0u8; CHUNK];
                let (took, n) = self.chunk(self.save_at, &mut out);
                let job = self.job.as_mut().unwrap_or_else(|| unreachable!());
                job.feed(&out[..n]);
                self.save_at += took;
            }
            let Some(job) = self.job.as_mut() else { break };
            match job.step(sys) {
                Progress::Running(p) => self.progress = p,
                Progress::Done => {
                    self.job = None;
                    self.path = self.target;
                    self.origin.clear();
                    self.modified = false;
                    self.mode = Mode::Edit;
                    self.notice = Some(S::Saved);
                    if self.after == After::Leave {
                        return self.leave(sys);
                    }
                    return Effect::Repaint;
                }
                Progress::Failed(code) => {
                    self.job = None;
                    self.mode = Mode::Edit;
                    if code != status::CANCELLED {
                        self.error(sys, code);
                    }
                    return Effect::Repaint;
                }
            }
        }
        Effect::Repaint
    }

    fn ime_tag(ime: &Ime) -> &'static str {
        match ime.mode() {
            _ if ime.recovering() => "[SD!] ",
            ime::Mode::Hiragana => "[あ] ",
            ime::Mode::Katakana => "[ア] ",
            ime::Mode::Telex => "[VI] ",
            ime::Mode::Direct => "",
        }
    }

    /// The composition strip: the first text row when the cursor is in the
    /// lower half, else the last one, so it never covers the cursor.
    fn strip_rect(&self, ui: &Ctx<'_>) -> Rect {
        let (cols, visible) = (Self::cols(ui), Self::visible(ui));
        let r = Self::text_rect(ui);
        let lh = ui.line_h();
        let row = match self.cursor_row(cols, visible) {
            Some(i) if i * 2 >= visible => 0,
            _ => visible.saturating_sub(1),
        };
        Rect::new(0, r.y + row as i16 * lh, SCREEN_W, lh)
    }

    /// One IME exchange; a commit enters the document as one undo step.
    fn ime_turn(&mut self, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        if !self.ime.busy() || !matches!(self.mode, Mode::Edit) {
            return Effect::None;
        }
        let recovering = self.ime.recovering();
        let t = self.ime.turn(sys, CAP - self.len);
        let mut effect = Effect::None;
        if t.commit {
            let text = Buf::<{ ime::PREEDIT_MAX }>::from(self.ime.take_commit());
            self.undo.begin(0);
            self.insert(text.as_str());
            self.undo.stop();
            self.follow(Self::cols(ui), Self::visible(ui));
            self.update_pos();
            effect = Effect::Repaint;
        }
        if let Some(key) = t.pass {
            effect = effect.or(self.edit_key(key, sys, ui));
            if !matches!(effect, Effect::None) && !matches!(self.mode, Mode::Edit) {
                return Effect::Repaint;
            }
        }
        if self.ime.recovering() && !recovering {
            self.notice = Some(S::ImeRecover);
        }
        if t.refused {
            self.notice = Some(S::ImeOff);
        }
        if t.full {
            self.notice = Some(S::ReadingFull);
            effect = Effect::Repaint;
        }
        if let Some(action) = t.declined {
            use littledors_sdk::ime::ExtensionAction::{NarrowClause, WidenClause};
            self.notice = Some(if matches!(action, WidenClause | NarrowClause) { S::ClauseFixed } else { S::NotHere });
            effect = Effect::Repaint;
        }
        if t.changed && matches!(effect, Effect::None) {
            effect = Effect::Repaint;
        }
        effect
    }

    fn paint_strip(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        if !self.ime.composing() || !matches!(self.mode, Mode::Edit) {
            return;
        }
        let r = self.strip_rect(ui);
        if !touches(band, r) {
            return;
        }
        let (t, cw, lh) = (ui.theme, ui.cell_w(), ui.line_h());
        pb.fill_rect(r.intersect(band), t.grid());
        let (text, caret) = self.ime.preedit();
        let tag = Self::ime_tag(&self.ime);
        let columns = |s: &str| cells(s).map(|(_, w)| w).sum::<i16>() * cw;
        let x0 = 4 + columns(tag.trim_end()) + cw;
        ui::draw(pb, ui, 4, r.y, tag.trim_end(), t.fg());
        let pos_w = if self.ime.position().is_some() { 6 * cw + 8 } else { 8 };
        let avail = (SCREEN_W - x0 - pos_w).max(cw);
        // Keep the caret, or the clause being converted, visible when a long
        // text exceeds the strip: units leave at the left until it fits.
        let focus = self.ime.focus();
        let head = text.get(..focus.map_or(caret, |(_, b)| b)).unwrap_or(text);
        let (mut start, mut width) = (0, columns(head));
        for (n, w) in cells(head) {
            if width <= avail {
                break;
            }
            start += n;
            width -= w * cw;
        }
        let mut end = head.len();
        let mut right = width;
        for (n, w) in cells(text.get(end..).unwrap_or("")) {
            if right + w * cw > avail {
                break;
            }
            end += n;
            right += w * cw;
        }
        let (a, b) = focus.map_or((end, end), |(a, b)| (a.max(start), b));
        let part = |a: usize, b: usize| text.get(a..b).unwrap_or("");
        let xa = x0 + columns(part(start, a));
        let xb = xa + columns(part(a, b));
        ui::draw(pb, ui, x0, r.y, part(start, a), t.fg());
        pb.fill_rect(Rect::new(x0, r.y + lh - 2, right.max(cw), 1), t.fg());
        if focus.is_some() {
            // Inverted: a conversion never looks like a reading.
            pb.fill_rect(Rect::new(xa, r.y, xb - xa, lh), t.fg());
            ui::draw(pb, ui, xa, r.y, part(a, b), t.bg());
            ui::draw(pb, ui, xb, r.y, part(b, end), t.fg());
        } else {
            let caret_x = (x0 + width).min(SCREEN_W - 4);
            pb.fill_rect(Rect::new(caret_x, r.y, 2, lh), t.accent());
        }
        if let Some((n, of)) = self.ime.position() {
            let pos = Buf::<12>::format(format_args!("{n}/{of}"));
            let w = pos.as_str().len() as i16 * cw;
            ui::text(pb, ui, SCREEN_W - 4 - w, r.y, pos.as_str(), t.fg(), None);
        }
    }

    fn field_rect(ui: &Ctx<'_>) -> Rect {
        Rect::new(12, 140, 296, ui.line_h() + 4)
    }

    fn paint_prompt(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let Mode::Prompt(p) = self.mode else { return };
        let (l, lh) = (ui.lang, ui.line_h());
        let r = Self::field_rect(ui);
        let panel = Rect::new(r.x - 6, r.y - lh - 8, r.w + 12, r.h + lh + 14);
        let label = match p {
            Prompt::Find => S::FindWhat,
            Prompt::Replace => S::ReplaceWhat,
            Prompt::With => S::ReplaceWith,
            Prompt::SaveAs => S::FileName,
            Prompt::NewNote => S::NoteName,
        };
        ui::widget(pb, band, ui, WidgetKind::Dialog, panel, label.get(l), false, 0, 0);
        self.field.paint(pb, band, ui, r, true);
    }

    #[inline(never)]
    fn paint_text(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let r = Self::text_rect(ui);
        if !touches(band, r) {
            return;
        }
        let (cols, visible) = (Self::cols(ui), Self::visible(ui));
        let focused = matches!(self.mode, Mode::Edit);
        // With a valid view the rows above the band need no layout.
        let known = self.view.valid && focused;
        // Checked when a test paints the whole screen in one piece.
        debug_assert!(!known || band.h < ui::screen().h || self.look(ui).starts == self.view.starts, "stale view");
        let first = if known { ((band.y - r.y).max(0) / lh) as usize } else { 0 };
        let mut s = self.top;
        for i in first..visible {
            let y = r.y + i as i16 * lh;
            if y >= band.bottom() as i16 {
                break;
            }
            if known && i < ROWS {
                if self.view.starts[1..=i].contains(&u16::MAX) {
                    break;
                }
                s = usize::from(self.view.starts[i]);
            }
            let row = self.row(s, cols);
            if y + lh > band.y {
                let text = self.slice(row.start, row.end);
                if text.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    // Controls (tab, lone CR) are shown as one blank cell.
                    let mut shown = Buf::<320>::new();
                    let mut b = [0u8; 4];
                    for c in text.chars() {
                        shown.push(if (c as u32) < 0x20 || c == '\u{7f}' { " " } else { c.encode_utf8(&mut b) });
                    }
                    ui::draw(pb, ui, 4, y, shown.as_str(), t.fg());
                } else {
                    ui::draw(pb, ui, 4, y, text, t.fg());
                }
                if let Some((a, b)) = self.hit.filter(|&(a, b)| a < row.end.max(row.start + 1) && b > row.start) {
                    let x0 = 4 + self.cols_between(row.start, a.max(row.start)) * cw;
                    let x1 = 4 + self.cols_between(row.start, b.min(row.end)) * cw;
                    pb.fill_rect(Rect::new(x0, y + lh - 2, (x1 - x0).max(cw), 2), t.accent());
                }
                if focused && self.cursor >= row.start && (self.cursor < row.next || row.last) {
                    let x = 4 + self.cols_between(row.start, self.cursor) * cw;
                    pb.fill_rect(Rect::new(x - 1, y, 2, lh), t.accent());
                }
            }
            if row.last {
                break;
            }
            s = row.next;
        }
    }
}

impl Editor {
    fn key_mode(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.lang = ui.lang;
        let cols = Self::cols(ui);
        match &mut self.mode {
            Mode::Edit => {
                // The IME sees every key first; it returns the ones it does not take.
                return match self.ime.key(key) {
                    Some(key) => self.edit_key(key, sys, ui),
                    None => Effect::None,
                };
            }
            Mode::List => {
                let visible = ui::rows_in(ui, Self::text_rect(ui));
                match key {
                    Key::Esc => return Effect::Exit,
                    Key::Enter => {
                        if self.count > 0 {
                            let name = self.names[self.list.sel];
                            if let Some(path) = join::<PATH_MAX>(self.dir.as_str(), name.as_str()) {
                                let result = self.load(sys, path.as_str());
                                self.opened(result);
                            }
                        }
                    }
                    Key::F(7) | Key::Ctrl('n') => {
                        self.target = self.dir;
                        if !jobs::writable(sys, self.dir.as_str()) {
                            self.error(sys, status::READ_ONLY);
                        } else {
                            self.open_prompt(Prompt::NewNote);
                        }
                    }
                    k => {
                        if !self.list.key(k, visible) {
                            return Effect::None;
                        }
                    }
                }
            }
            Mode::Prompt(p) => {
                let p = *p;
                match key {
                    Key::Esc => self.mode = if p == Prompt::NewNote { Mode::List } else { Mode::Edit },
                    Key::Enter => self.submit(p, sys, cols),
                    k => {
                        if core::mem::take(&mut self.fresh) && matches!(k, Key::Char(_) | Key::Backspace) {
                            self.field.clear();
                        }
                        if self.field.key(k) {
                            self.field.follow((Self::field_rect(ui).w - 6) / ui.cell_w());
                        }
                    }
                }
            }
            Mode::Confirm(b, pending) => {
                let pending = *pending;
                match b.key(key) {
                    Some(Answer::Accept) => {
                        self.mode = Mode::Edit;
                        match pending {
                            Pending::Discard => {
                                self.modified = false;
                                return self.leave(sys);
                            }
                            Pending::ReplaceAll => {
                                self.undo.begin(0);
                                let n = self.replace_all();
                                let _ = n;
                                self.notice = self.notice.or(Some(S::Replaced));
                            }
                            Pending::Overwrite => {
                                let target = self.target;
                                self.start_save(sys, target.as_str(), After::Stay);
                            }
                        }
                    }
                    Some(Answer::Reject) => {
                        self.mode = Mode::Edit;
                        if pending == Pending::ReplaceAll {
                            self.undo.begin(0);
                            if self.replace_here() {
                                self.notice = Some(S::Replaced);
                            }
                        }
                    }
                    None => return Effect::None,
                }
                self.follow(cols, Self::visible(ui));
                self.update_pos();
            }
            Mode::Message(b) => {
                if b.key(key).is_some() {
                    // A failed open from the note list goes back to it.
                    self.mode = if self.listed && self.path.is_empty() && !self.modified { Mode::List } else { Mode::Edit };
                }
            }
            Mode::Saving => {
                if key == Key::Esc {
                    if let Some(job) = self.job.as_mut() {
                        job.cancel();
                    }
                }
            }
        }
        Effect::Repaint
    }
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    /// A notice has the whole status bar (39 half-width cells), not more.
    #[test]
    fn ime_notices_fit_the_status_bar() {
        for n in [S::ImeOff, S::ImeRecover, S::KeysFull, S::KeysDropped, S::ReadingFull, S::ClauseFixed, S::NotHere] {
            for l in [Lang::En, Lang::Ja, Lang::Vi] {
                assert!(ui::columns(n.get(l)) <= 39, "{} = {}", n.get(l), ui::columns(n.get(l)));
            }
        }
    }
}
