//! Organizer (APP-10): calendar, agenda, to-do list and contacts.
//!
//! Every list is a plain UTF-8 text file of one entry per line, readable and
//! editable with the Text Editor too:
//!
//! - `/data/agenda.txt`   `YYYY-MM-DD text` (lines without a valid date are
//!   kept, undated, at the end, so nothing in a file is ever dropped)
//! - `/data/todo.txt`     `[ ] text` / `[x] text`
//! - `/data/contacts.txt` free text, e.g. `Name, phone, e-mail`
//!
//! Notes are the existing Notes app: F6 hands over to `/bin/notes.xap`.
//!
//! The device has no real-time clock reachable by apps today. Without one
//! the calendar never claims a "today": it shows the month of a date the
//! user typed (F5), labelled as entered by hand, and only for this session.
//! When the OS reports a clock ([`System::clock`]), that date is used and
//! marked as today.
//!
//! Each change is saved at once through the crash-safe [`Job`] (temporary
//! file, SYNC, RENAME). On read-only media the change stays for the session
//! and the app says so.
use crate::jobs::{self, CHUNK, Job, Progress};
use crate::strings;
use crate::sys::{EXEC, System};
use crate::text::Buf;
use crate::ui::{self, Answer, Buttons, Ctx, Key, Lang, LineEdit, ListState, MessageBox, SCREEN_W, touches};
use crate::{App, Effect};
use littledors_gui::render::{PixelBuffer, Rect};
use littledors_gui::widget::WidgetKind;

pub const MAX_ITEMS: usize = 64;
/// Entry text in bytes (without the date or check-box prefix).
pub const TEXT: usize = 80;
pub const FILES: [&str; 3] = ["/data/agenda.txt", "/data/todo.txt", "/data/contacts.txt"];
/// The same on the card, where the internal volume is read-only.
pub const CARD_FILES: [&str; 3] = ["/sd/data/AGENDA.TXT", "/sd/data/TODO.TXT", "/sd/data/CONTACTS.TXT"];
const NOTES_APP: &str = "/bin/notes.xap";

strings! {
    enum S {
        Title => ["Organizer", "オーガナイザ", "Sổ tay"],
        Calendar => ["Calendar", "カレンダー", "Lịch"],
        Agenda => ["Agenda", "予定", "Lịch hẹn"],
        Todo => ["To-do", "やること", "Việc cần làm"],
        Contacts => ["Contacts", "連絡先", "Danh bạ"],
        Notes => ["Notes", "メモ", "Ghi chú"],
        New => ["New", "新規", "Mới"],
        Edit => ["Edit", "編集", "Sửa"],
        Done => ["Done", "完了", "Xong"],
        SetDate => ["Date", "日付", "Ngày"],
        Quit => ["Quit", "終了", "Thoát"],
        Today => ["Today", "今日", "Hôm nay"],
        NoClock => ["Typed date (no clock)", "手入力の日付（時計なし）", "Ngày nhập tay"],
        NeedDate => ["No real-time clock. Press F5 and enter a date (YYYY-MM-DD) to show a month.",
            "時計がありません。F5 で日付（YYYY-MM-DD）を入力すると月を表示します。",
            "Không có đồng hồ. Nhấn F5 và nhập ngày (YYYY-MM-DD) để xem tháng."],
        DatePrompt => ["Date (YYYY-MM-DD):", "日付（YYYY-MM-DD）:", "Ngày (YYYY-MM-DD):"],
        EntryPrompt => ["Entry (YYYY-MM-DD text):", "予定（YYYY-MM-DD 内容）:", "Lịch hẹn (YYYY-MM-DD nội dung):"],
        TextPrompt => ["Text:", "内容:", "Nội dung:"],
        BadDate => ["Not a date. Use YYYY-MM-DD (1900-2099).", "日付ではありません。YYYY-MM-DD（1900〜2099）で入力してください。",
            "Không phải ngày. Dùng YYYY-MM-DD (1900-2099)."],
        Undated => ["(no date)", "（日付なし）", "(không ngày)"],
        DeleteQ => ["Delete this entry?", "この項目を削除しますか?", "Xóa mục này?"],
        Full => ["The list is full (64 entries).", "一覧が上限（64 件）に達しました。", "Danh sách đã đầy (64 mục)."],
        Truncated => ["Some lines were too long or too many and were shortened or not loaded.",
            "長すぎる行・多すぎる行は短くするか読み込んでいません。",
            "Một số dòng quá dài hoặc quá nhiều đã bị cắt hoặc không được nạp."],
        SessionOnly => ["Read-only: kept for this session", "読取り専用: この起動中だけ保持", "Chỉ đọc: chỉ giữ trong phiên này"],
        Saved => ["Saved", "保存しました", "Đã lưu"],
        Failed => ["Failed", "失敗", "Thất bại"],
        NoNotes => ["Notes (notes.xap) is not installed.", "メモ（notes.xap）がありません。", "Chưa cài Ghi chú (notes.xap)."],
        Delete => ["Delete", "削除", "Xóa"],
        NoEntries => ["No entries", "予定なし", "Không có mục"],
    }
}

const MONTHS_EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const WEEK: [[&str; 7]; 3] = [
    ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"],
    ["日", "月", "火", "水", "木", "金", "土"],
    ["CN", "T2", "T3", "T4", "T5", "T6", "T7"],
];

/// A calendar date. Ordered, so a list sorts by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl Date {
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        ((1900..=2099).contains(&year) && (1..=12).contains(&month) && day >= 1 && day <= days_in(year, month)).then_some(Self { year, month, day })
    }

    /// `YYYY-MM-DD` at the start of `s`.
    pub fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let num = |r: core::ops::Range<usize>| s.get(r).filter(|t| t.bytes().all(|c| c.is_ascii_digit()))?.parse::<u16>().ok();
        Self::new(num(0..4)?, num(5..7)? as u8, num(8..10)? as u8)
    }

    pub fn text(self) -> Buf<10> {
        Buf::format(format_args!("{:04}-{:02}-{:02}", self.year, self.month, self.day))
    }

    /// 0 = Sunday (Sakamoto).
    pub fn weekday(self) -> usize {
        const T: [u16; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let y = self.year - u16::from(self.month < 3);
        usize::from((y + y / 4 - y / 100 + y / 400 + T[usize::from(self.month) - 1] + u16::from(self.day)) % 7)
    }

    fn add_days(self, n: i32) -> Self {
        let mut d = self;
        for _ in 0..n.unsigned_abs() {
            d = if n > 0 { d.next() } else { d.prev() };
        }
        d
    }

    fn next(self) -> Self {
        if self.day < days_in(self.year, self.month) {
            Self { day: self.day + 1, ..self }
        } else if self.month < 12 {
            Self { month: self.month + 1, day: 1, ..self }
        } else if self.year < 2099 {
            Self { year: self.year + 1, month: 1, day: 1 }
        } else {
            self
        }
    }

    fn prev(self) -> Self {
        if self.day > 1 {
            Self { day: self.day - 1, ..self }
        } else if self.month > 1 {
            Self { month: self.month - 1, day: days_in(self.year, self.month - 1), ..self }
        } else if self.year > 1900 {
            Self { year: self.year - 1, month: 12, day: 31 }
        } else {
            self
        }
    }

    /// The same day in the month `n` months away (clamped to its length).
    fn add_months(self, n: i32) -> Self {
        let m = i32::from(self.year) * 12 + i32::from(self.month) - 1 + n;
        let (year, month) = ((m / 12).clamp(1900, 2099) as u16, (m % 12 + 1) as u8);
        Self { year, month, day: self.day.min(days_in(year, month)) }
    }
}

pub fn days_in(year: u16, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

#[derive(Clone, Copy)]
struct Item {
    date: Option<Date>,
    done: bool,
    text: Buf<TEXT>,
}

impl Item {
    const EMPTY: Self = Self { date: None, done: false, text: Buf::new() };
}

struct List {
    items: [Item; MAX_ITEMS],
    len: usize,
    view: ListState,
}

impl List {
    const fn new() -> Self {
        Self { items: [Item::EMPTY; MAX_ITEMS], len: 0, view: ListState { len: 0, sel: 0, top: 0 } }
    }

    fn insert(&mut self, item: Item, kind: usize) -> Option<usize> {
        if self.len == MAX_ITEMS {
            return None;
        }
        // Agenda: by date (undated last); contacts: by name; to-do: append.
        let at = match kind {
            AGENDA => self.items[..self.len].iter().position(|o| match (o.date, item.date) {
                (Some(a), Some(b)) => a > b,
                (None, Some(_)) => true,
                _ => false,
            }),
            CONTACTS => self.items[..self.len].iter().position(|o| cmp_text(o.text.as_str(), item.text.as_str()).is_gt()),
            _ => None,
        }
        .unwrap_or(self.len);
        self.items.copy_within(at..self.len, at + 1);
        self.items[at] = item;
        self.len += 1;
        self.view.set_len(self.len);
        Some(at)
    }

    fn remove(&mut self, i: usize) -> Item {
        let item = self.items[i];
        self.items.copy_within(i + 1..self.len, i);
        self.len -= 1;
        self.view.set_len(self.len);
        item
    }
}

/// ASCII case-insensitive order (other text by bytes).
fn cmp_text(a: &str, b: &str) -> core::cmp::Ordering {
    a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

const AGENDA: usize = 0;
const TODO: usize = 1;
const CONTACTS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Calendar,
    Agenda,
    Todo,
    Contacts,
}

const TABS: [Tab; 4] = [Tab::Calendar, Tab::Agenda, Tab::Todo, Tab::Contacts];

impl Tab {
    fn list(self) -> usize {
        match self {
            Tab::Calendar | Tab::Agenda => AGENDA,
            Tab::Todo => TODO,
            Tab::Contacts => CONTACTS,
        }
    }

    fn name(self) -> S {
        match self {
            Tab::Calendar => S::Calendar,
            Tab::Agenda => S::Agenda,
            Tab::Todo => S::Todo,
            Tab::Contacts => S::Contacts,
        }
    }
}

enum Mode {
    Browse,
    /// Editing `list`'s entry `index` (`None`: a new one).
    Prompt { list: usize, index: Option<usize> },
    DatePrompt,
    Confirm(MessageBox, usize),
    Message(MessageBox),
}

pub struct Organizer {
    lists: [List; 3],
    tab: Tab,
    /// Day shown by the calendar: from the clock or typed by the user.
    day: Option<Date>,
    /// The clock's date, when the OS reports one.
    today: Option<Date>,
    mode: Mode,
    field: LineEdit<{ TEXT + 11 }>,
    job: Option<Job>,
    /// Lists waiting to be written, as bits; `saving` is the one in flight.
    queue: u8,
    saving: usize,
    session_only: bool,
    /// Esc pressed while writes were pending: exit when they finish.
    leaving: bool,
    files: &'static [&'static str; 3],
    lang: Lang,
    notice: Option<S>,
}

impl Default for Organizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Organizer {
    pub const fn new() -> Self {
        Self {
            lists: [List::new(), List::new(), List::new()],
            tab: Tab::Calendar,
            day: None,
            today: None,
            mode: Mode::Browse,
            field: LineEdit::new(),
            job: None,
            queue: 0,
            saving: 0,
            session_only: false,
            leaving: false,
            files: &CARD_FILES,
            lang: Lang::En,
            notice: None,
        }
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn day(&self) -> Option<Date> {
        self.day
    }

    pub fn today(&self) -> Option<Date> {
        self.today
    }

    pub fn len(&self, tab: Tab) -> usize {
        self.lists[tab.list()].len
    }

    pub fn is_empty(&self, tab: Tab) -> bool {
        self.len(tab) == 0
    }

    /// Entry `i` of a list as it is saved.
    pub fn line(&self, tab: Tab, i: usize) -> Buf<{ TEXT + 11 }> {
        self.encode(tab.list(), i)
    }

    pub fn selected(&self) -> usize {
        self.lists[self.tab.list()].view.sel
    }

    pub fn session_only(&self) -> bool {
        self.session_only
    }

    fn encode(&self, list: usize, i: usize) -> Buf<{ TEXT + 11 }> {
        let it = &self.lists[list].items[i];
        let mut b = Buf::new();
        match list {
            AGENDA => {
                if let Some(d) = it.date {
                    b.push(d.text().as_str());
                    b.push(" ");
                }
            }
            TODO => {
                b.push(if it.done { "[x] " } else { "[ ] " });
            }
            _ => {}
        }
        b.push(it.text.as_str());
        b
    }

    fn decode(list: usize, line: &str) -> Item {
        let mut it = Item::EMPTY;
        let mut rest = line;
        match list {
            AGENDA => {
                if let Some(d) = Date::parse(line) {
                    it.date = Some(d);
                    rest = line[10..].trim_start();
                }
            }
            TODO => {
                if let Some(r) = line.strip_prefix("[x] ").or_else(|| line.strip_prefix("[X] ")) {
                    it.done = true;
                    rest = r;
                } else if let Some(r) = line.strip_prefix("[ ] ") {
                    rest = r;
                }
            }
            _ => {}
        }
        it.text = Buf::from(fit_bytes(rest, TEXT));
        it
    }

    // ------------------------------------------------------------ files ----

    /// Read one list. Returns true if something did not fit.
    fn load(&mut self, sys: &mut dyn System, list: usize) -> bool {
        let left = jobs::left_over(sys, self.files[list]);
        let mut at = left.as_ref().map_or(self.files[list], |p| p.as_str());
        if left.is_none() && sys.stat(at).is_err() {
            // Nothing of its own on the card yet: what the medium came with.
            at = FILES[list];
        }
        let Ok(file) = sys.open(at) else { return false };
        let mut buf = [0u8; CHUNK];
        let mut line = [0u8; 256];
        let (mut n, mut over, mut cut) = (0usize, false, false);
        let finish = |s: &mut Self, bytes: &[u8], cut: &mut bool, over: &mut bool| {
            let text = core::str::from_utf8(bytes).unwrap_or("").trim_end_matches('\r');
            if text.trim().is_empty() {
                return;
            }
            let it = Self::decode(list, text);
            if s.encode_len(list, &it) < text.len() {
                *cut = true;
            }
            if s.lists[list].insert(it, list).is_none() {
                *over = true;
            }
        };
        while let Ok(k) = sys.read(file, &mut buf) {
            if k == 0 {
                break;
            }
            for &b in &buf[..k] {
                if b == b'\n' {
                    finish(self, &line[..n], &mut cut, &mut over);
                    n = 0;
                } else if n < line.len() {
                    line[n] = b;
                    n += 1;
                } else {
                    cut = true;
                }
            }
        }
        if n > 0 {
            finish(self, &line[..n], &mut cut, &mut over);
        }
        let _ = sys.close(file);
        self.lists[list].view = ListState { len: self.lists[list].len, sel: 0, top: 0 };
        over || cut
    }

    fn encode_len(&self, list: usize, it: &Item) -> usize {
        let prefix = match (list, it.date) {
            (AGENDA, Some(_)) => 11,
            (TODO, _) => 4,
            _ => 0,
        };
        prefix + it.text.len()
    }

    /// The file bytes of `list` from offset `from` into `out`: (total, written).
    fn bytes(&self, list: usize, from: usize, out: &mut [u8]) -> (usize, usize) {
        let (mut at, mut w) = (0usize, 0usize);
        for i in 0..self.lists[list].len {
            let line = self.encode(list, i);
            for &b in line.as_str().as_bytes().iter().chain(b"\n") {
                if at >= from && w < out.len() {
                    out[w] = b;
                    w += 1;
                }
                at += 1;
            }
        }
        (at, w)
    }

    fn changed(&mut self, list: usize) {
        self.queue |= 1 << list;
    }

    /// Start the next save. True when nothing can be written there.
    fn next_save(&mut self, sys: &mut dyn System) -> bool {
        if self.job.is_some() || self.queue == 0 {
            return false;
        }
        let list = self.queue.trailing_zeros() as usize;
        if !jobs::writable(sys, self.files[list]) {
            self.queue = 0;
            self.session_only = true;
            self.notice = Some(S::SessionOnly);
            return true;
        }
        self.queue &= !(1 << list);
        self.saving = list;
        self.begin_write();
        false
    }

    #[inline(never)]
    fn begin_write(&mut self) {
        let total = self.bytes(self.saving, 0, &mut []).0;
        let mut job = Job::save_stream(self.files[self.saving], total as u32);
        // The list on screen was read from what the interrupted save left.
        job.recovered(true);
        self.job = Some(job);
    }

    // ------------------------------------------------------------- keys ----

    fn message(&mut self, title: &'static str, text: &str, error: bool) {
        let mut b = MessageBox::new(title, text, Buttons::Ok);
        b.error = error;
        self.mode = Mode::Message(b);
    }

    fn prompt_new(&mut self, list: usize, first: Option<char>) {
        if self.lists[list].len == MAX_ITEMS {
            self.notice = Some(S::Full);
            return;
        }
        self.field.clear();
        if list == AGENDA
            && let Some(d) = self.day
        {
            self.field.insert(d.text().as_str());
            self.field.insert(" ");
        }
        if let Some(c) = first {
            let mut b = [0u8; 4];
            self.field.insert(c.encode_utf8(&mut b));
        }
        self.mode = Mode::Prompt { list, index: None };
    }

    fn prompt_edit(&mut self, list: usize, i: usize) {
        let text = if list == TODO { Buf::from(self.lists[list].items[i].text.as_str()) } else { self.encode(list, i) };
        self.field.set(text.as_str());
        self.mode = Mode::Prompt { list, index: Some(i) };
    }

    /// Commit the prompt. False (and a message) when an agenda entry has no date.
    fn commit(&mut self, list: usize, index: Option<usize>) -> bool {
        let text = Buf::<{ TEXT + 11 }>::from(self.field.text().trim());
        let mut it = Self::decode(list, text.as_str());
        if list == AGENDA && it.date.is_none() {
            self.message(S::Agenda.get(self.lang), S::BadDate.get(self.lang), true);
            return false;
        }
        if let Some(i) = index {
            it.done = list == TODO && self.lists[list].items[i].done;
            if list == TODO && !it.text.is_empty() {
                // To-do keeps its order: replace in place.
                self.lists[list].items[i] = it;
                self.mode = Mode::Browse;
                self.changed(list);
                return true;
            }
            self.lists[list].remove(i);
        }
        if it.text.is_empty() && it.date.is_none() {
            // Emptied: the entry is deleted.
            self.mode = Mode::Browse;
            self.changed(list);
            return true;
        }
        self.mode = Mode::Browse;
        if let Some(at) = self.lists[list].insert(it, list) {
            self.lists[list].view.sel = at;
            self.lists[list].view.follow(8);
            if let Some(d) = it.date.filter(|_| self.tab == Tab::Calendar) {
                self.day = Some(d);
            }
        }
        self.changed(list);
        true
    }

    /// Entries of the agenda on `day`.
    fn on_day(&self, day: Date) -> impl Iterator<Item = usize> + '_ {
        let l = &self.lists[AGENDA];
        (0..l.len).filter(move |&i| l.items[i].date == Some(day))
    }

    /// Top of the day grid (below the month title and the weekday names).
    fn grid_top(ui: &Ctx<'_>) -> i16 {
        Self::list_rect(ui).y + 2 * ui.line_h() + 4
    }

    /// The cell of `date` in its month's grid.
    fn day_rect(ui: &Ctx<'_>, date: Date) -> Rect {
        let area = Self::list_rect(ui);
        let (cw, rh) = (area.w / 7, ui.line_h() + 2);
        let cell = Date { day: 1, ..date }.weekday() + usize::from(date.day) - 1;
        Rect::new(area.x + (cell % 7) as i16 * cw, Self::grid_top(ui) + (cell / 7) as i16 * rh, cw, rh)
    }

    /// A day move: within the month only the two cells, the day's entries
    /// and the status bar change.
    fn calendar_move(&mut self, key: Key, ui: &Ctx<'_>) -> Effect {
        let before = self.day;
        if !self.calendar_key(key) {
            return Effect::None;
        }
        match (before, self.day, &self.mode) {
            (Some(a), Some(b), Mode::Browse) if (a.year, a.month) == (b.year, b.month) => {
                let area = Self::list_rect(ui);
                let detail = Self::grid_top(ui) + 6 * (ui.line_h() + 2) + 2;
                let mut d = crate::Damage::new();
                d.push(Self::day_rect(ui, a));
                d.push(Self::day_rect(ui, b));
                d.push(Rect::new(area.x, detail, area.w, area.bottom() as i16 - detail));
                d.push(ui.status_rect());
                Effect::Damage(d)
            }
            _ => Effect::Repaint,
        }
    }

    fn calendar_key(&mut self, key: Key) -> bool {
        let Some(d) = self.day else {
            return false;
        };
        self.day = Some(match key {
            Key::Left => d.add_days(-1),
            Key::Right => d.add_days(1),
            Key::Up => d.add_days(-7),
            Key::Down => d.add_days(7),
            Key::PageUp => d.add_months(-1),
            Key::PageDown => d.add_months(1),
            Key::Home => match self.today {
                Some(t) => t,
                None => return false,
            },
            Key::Enter => {
                self.prompt_new(AGENDA, None);
                return true;
            }
            _ => return false,
        });
        true
    }

    fn browse_key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        match key {
            Key::Tab => {
                let i = TABS.iter().position(|&t| t == self.tab).unwrap_or(0);
                self.tab = TABS[(i + 1) % TABS.len()];
                return Effect::Repaint;
            }
            Key::F(n @ 1..=4) => {
                self.tab = TABS[usize::from(n - 1)];
                return Effect::Repaint;
            }
            Key::F(5) => {
                let d = self.day.map_or(Buf::new(), |d| d.text());
                self.field.set(d.as_str());
                self.mode = Mode::DatePrompt;
                return Effect::Repaint;
            }
            Key::F(6) => {
                if sys.stat(NOTES_APP).is_err() || sys.request(EXEC, NOTES_APP, "").is_err() {
                    self.message(S::Notes.get(self.lang), S::NoNotes.get(self.lang), true);
                    return Effect::Repaint;
                }
                return self.leave();
            }
            Key::Esc => return self.leave(),
            _ => {}
        }
        if self.tab == Tab::Calendar {
            if self.day.is_none() && key == Key::Enter {
                return self.browse_key(Key::F(5), sys, ui);
            }
            return self.calendar_move(key, ui);
        }
        let list = self.tab.list();
        let rows = ui::rows_in(ui, Self::list_rect(ui));
        let l = &mut self.lists[list];
        match key {
            Key::Enter => {
                if l.len == 0 {
                    self.prompt_new(list, None);
                } else {
                    let i = l.view.sel;
                    self.prompt_edit(list, i);
                }
            }
            Key::Delete | Key::Backspace if l.len > 0 => {
                let m = MessageBox::new(self.tab.name().get(self.lang), S::DeleteQ.get(self.lang), Buttons::YesNo);
                self.mode = Mode::Confirm(m, list);
            }
            Key::Char(' ') if list == TODO && l.len > 0 => {
                let i = l.view.sel;
                l.items[i].done = !l.items[i].done;
                self.changed(list);
            }
            Key::Char(c) if !c.is_control() => self.prompt_new(list, Some(c)),
            k => {
                if !l.view.key(k, rows) {
                    return Effect::None;
                }
            }
        }
        Effect::Repaint
    }

    /// Leave once pending writes are done (`tick` exits when they are).
    fn leave(&mut self) -> Effect {
        if self.job.is_some() || self.queue != 0 {
            self.notice = Some(S::Saved);
            self.mode = Mode::Browse;
            self.leaving = true;
            return Effect::Repaint;
        }
        Effect::Exit
    }

    fn list_rect(ui: &Ctx<'_>) -> Rect {
        let body = ui.body();
        let top = body.y + ui.line_h() + 8;
        Rect::new(4, top, SCREEN_W - 8, body.bottom() as i16 - top - 2)
    }
}

/// The longest prefix of `s` within `max` bytes that ends on a char boundary.
fn fit_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

impl App for Organizer {
    fn start(&mut self, sys: &mut dyn System) -> Effect {
        self.files = if jobs::documents(sys, "") == jobs::CARD { &CARD_FILES } else { &FILES };
        self.lang = crate::prefs::Prefs::load(sys).lang.unwrap_or(Lang::En);
        if let Some(c) = sys.clock() {
            self.today = Date::new(c.year, c.month, c.day);
            self.day = self.today;
        }
        let mut cut = false;
        for list in 0..3 {
            cut |= self.load(sys, list);
        }
        if cut {
            self.message(S::Title.get(self.lang), S::Truncated.get(self.lang), true);
        }
        Effect::Repaint
    }

    fn key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.lang = ui.lang;
        // A key clears the notice: the status bar must be redrawn then.
        let had = !self.leaving && self.notice.take().is_some();
        match self.key_mode(key, sys, ui) {
            Effect::None if had => Effect::Repaint,
            e => e,
        }
    }

    fn tick(&mut self, sys: &mut dyn System, _ui: &Ctx<'_>) -> Effect {
        let refused = self.next_save(sys);
        if self.job.is_none() {
            return if self.leaving {
                Effect::Exit
            } else if refused {
                Effect::Repaint
            } else {
                Effect::None
            };
        }
        for _ in 0..8 {
            let Some(job) = self.job.as_ref() else { break };
            if let Some(at) = job.wants() {
                let mut out = [0u8; CHUNK];
                let (_, n) = self.bytes(self.saving, at as usize, &mut out);
                if let Some(job) = self.job.as_mut() {
                    job.feed(&out[..n]);
                }
            }
            let Some(job) = self.job.as_mut() else { break };
            match job.step(sys) {
                Progress::Running(_) => {}
                Progress::Done => {
                    self.job = None;
                    self.next_save(sys);
                    if self.job.is_none() {
                        if self.leaving {
                            return Effect::Exit;
                        }
                        self.notice = Some(S::Saved);
                        return Effect::Repaint;
                    }
                }
                Progress::Failed(code) => {
                    self.job = None;
                    self.queue = 0;
                    self.session_only = true;
                    self.leaving = false;
                    let text = jobs::explain(sys, code, self.files[self.saving], self.lang);
                    self.message(S::Failed.get(self.lang), text.as_str(), true);
                    return Effect::Repaint;
                }
            }
        }
        Effect::None
    }

    fn busy(&self) -> bool {
        self.job.is_some() || self.queue != 0 || self.leaving
    }

    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let l = ui.lang;
        let left = Buf::<64>::format(format_args!("{} · {}", S::Title.get(l), self.tab.name().get(l)));
        let right = match (self.notice, self.today, self.day) {
            (Some(n), _, _) => Buf::<48>::from(n.get(l)),
            (None, Some(t), _) => Buf::format(format_args!("{} {}", S::Today.get(l), t.text().as_str())),
            (None, None, Some(d)) => Buf::format(format_args!("{}*", d.text().as_str())),
            (None, None, None) => Buf::new(),
        };
        ui::status_bar(pb, band, ui, left.as_str(), right.as_str());
        let body = ui.body();
        if touches(band, body) {
            pb.fill_rect(body.intersect(band), ui.theme.bg());
        }
        self.paint_tabs(pb, band, ui);
        if self.tab == Tab::Calendar {
            self.paint_calendar(pb, band, ui);
        } else {
            let list = self.tab.list();
            let lst = &self.lists[list];
            ui::list(pb, band, ui, Self::list_rect(ui), &lst.view, true, |i, out| {
                let it = &lst.items[i];
                match list {
                    AGENDA => match it.date {
                        Some(d) => {
                            out.push(d.text().as_str());
                            out.push(" ");
                        }
                        None => {
                            out.push(S::Undated.get(l));
                            out.push(" ");
                        }
                    },
                    TODO => {
                        out.push(if it.done { "[x] " } else { "[ ] " });
                    }
                    _ => {}
                }
                out.push(fit_bytes(it.text.as_str(), 96 - out.len()));
            });
        }
        let keys: &[(&str, &str)] = match self.tab {
            Tab::Calendar => &[("Enter", S::New.get(l)), ("F5", S::SetDate.get(l)), ("F6", S::Notes.get(l)), ("Esc", S::Quit.get(l))],
            Tab::Todo => &[("Enter", S::Edit.get(l)), ("Spc", S::Done.get(l)), ("F6", S::Notes.get(l)), ("Esc", S::Quit.get(l))],
            _ => &[("Enter", S::Edit.get(l)), ("Del", S::Delete.get(l)), ("F6", S::Notes.get(l)), ("Esc", S::Quit.get(l))],
        };
        ui::softkeys(pb, band, ui, keys);
        match &self.mode {
            Mode::Prompt { list, .. } => {
                let label = match *list {
                    AGENDA => S::EntryPrompt,
                    _ => S::TextPrompt,
                };
                self.paint_prompt(pb, band, ui, label.get(l));
            }
            Mode::DatePrompt => self.paint_prompt(pb, band, ui, S::DatePrompt.get(l)),
            Mode::Confirm(b, _) | Mode::Message(b) => b.paint(pb, band, ui),
            Mode::Browse => {}
        }
    }
}

impl Organizer {
    fn paint_prompt(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>, label: &str) {
        let lh = ui.line_h();
        let r = Rect::new(12, 140, 296, lh + 4);
        let panel = Rect::new(r.x - 6, r.y - lh - 8, r.w + 12, r.h + lh + 14);
        ui::widget(pb, band, ui, WidgetKind::Dialog, panel, label, false, 0, 0);
        self.field.paint(pb, band, ui, r, true);
    }

    fn paint_tabs(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let body = ui.body();
        let r = Rect::new(0, body.y, SCREEN_W, ui.line_h() + 6);
        if !touches(band, r) {
            return;
        }
        // Button widgets, the active one focused (as the Launcher's tabs).
        let mut x = 2;
        for t in TABS {
            let label = t.name().get(ui.lang);
            let w = (ui::columns(label) + 2) * ui.cell_w();
            if x + w > SCREEN_W {
                break;
            }
            ui::button(pb, band, ui, Rect::new(x, r.y + 2, w, r.h - 4), label, t == self.tab);
            x += w + 2;
        }
    }

    #[inline(never)]
    fn paint_calendar(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, lh, l) = (ui.theme, ui.line_h(), ui.lang);
        let area = Self::list_rect(ui);
        if !touches(band, area) {
            return;
        }
        let Some(day) = self.day else {
            let r = Rect::new(area.x + 4, area.y + 8, area.w - 8, 4 * lh);
            ui::widget(pb, band, ui, WidgetKind::Label, r, S::NeedDate.get(l), false, 0, 0);
            return;
        };
        let title = match l {
            Lang::Ja => Buf::<40>::format(format_args!("{}年{}月", day.year, day.month)),
            Lang::Vi => Buf::format(format_args!("Tháng {} {}", day.month, day.year)),
            Lang::En => Buf::format(format_args!("{} {}", MONTHS_EN[usize::from(day.month) - 1], day.year)),
        };
        // Each row is drawn only in the bands it touches: the presenter
        // calls paint once per band.
        let row = |y: i16, h: i16| touches(band, Rect::new(area.x, y, area.w, h));
        let mut y = area.y;
        if row(y, lh) {
            ui::text(pb, ui, area.x + 2, y, title.as_str(), t.fg(), None);
        }
        if self.today.is_none() && row(y, lh) {
            let note = S::NoClock.get(l);
            let w = ui.width(note);
            ui::text(pb, ui, area.right() as i16 - w - 2, y, note, t.dim(), None);
        }
        y += lh + 2;
        let cw = area.w / 7;
        let week = &WEEK[l as usize];
        for (k, name) in week.iter().enumerate().filter(|_| row(y, lh)) {
            let x = area.x + k as i16 * cw + (cw - ui.width(name)) / 2;
            ui::text(pb, ui, x, y, name, if k == 0 { t.error() } else { t.dim() }, None);
        }
        y += lh;
        pb.draw_hline(area.x, y, area.w, t.dim());
        y += 2;
        debug_assert_eq!(y, Self::grid_top(ui));
        let first = Date { day: 1, ..day };
        let offset = first.weekday();
        let rh = lh + 2;
        for d in 1..=days_in(day.year, day.month) {
            let cell = offset + usize::from(d) - 1;
            let (cx, cy) = (area.x + (cell % 7) as i16 * cw, y + (cell / 7) as i16 * rh);
            if !row(cy, rh) {
                continue;
            }
            let date = Date { day: d, ..day };
            let r = Rect::new(cx + 1, cy, cw - 2, rh);
            if date == day {
                if t.mono {
                    pb.draw_border(r, 2, t.fg());
                } else {
                    pb.fill_rect(r, ui::Theme::LIGHT.grid());
                    pb.draw_border(r, 1, t.accent());
                }
            } else if Some(date) == self.today {
                pb.draw_border(r, 1, t.fg());
            }
            let s = Buf::<3>::format(format_args!("{d}"));
            let x = cx + (cw - ui.width(s.as_str())) / 2;
            ui::text(pb, ui, x, cy + 1, s.as_str(), if date.weekday() == 0 { t.error() } else { t.fg() }, None);
            if self.on_day(date).next().is_some() {
                // A mark under days that have entries.
                pb.fill_rect(Rect::new(cx + cw / 2 - 4, cy + rh - 3, 8, 2), t.accent());
            }
        }
        y += 6 * rh + 4;
        pb.draw_hline(area.x, y - 2, area.w, t.dim());
        if !row(y - 2, area.bottom() as i16 - y + 2) {
            return;
        }
        let head = Buf::<48>::format(format_args!("{} ({})", day.text().as_str(), WEEK[l as usize][day.weekday()]));
        ui::text(pb, ui, area.x + 2, y, head.as_str(), t.accent(), None);
        y += lh;
        let mut any = false;
        for i in self.on_day(day) {
            if y + lh > area.bottom() as i16 {
                break;
            }
            any = true;
            let (s, _) = ui::fit(self.lists[AGENDA].items[i].text.as_str(), (area.w - 12) / ui.cell_w());
            ui::text(pb, ui, area.x + 10, y, s, t.fg(), None);
            y += lh;
        }
        if !any {
            ui::text(pb, ui, area.x + 10, y, S::NoEntries.get(l), t.dim(), None);
        }
    }
}

impl Organizer {
    fn key_mode(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        match &mut self.mode {
            Mode::Browse => {
                if self.leaving {
                    return Effect::None;
                }
                return self.browse_key(key, sys, ui);
            }
            Mode::Prompt { list, index } => {
                let (list, index) = (*list, *index);
                match key {
                    Key::Esc => self.mode = Mode::Browse,
                    Key::Enter => {
                        self.commit(list, index);
                    }
                    k => {
                        if self.field.key(k) {
                            self.field.follow(36);
                        }
                    }
                }
            }
            Mode::DatePrompt => match key {
                Key::Esc => self.mode = Mode::Browse,
                Key::Enter => match Date::parse(self.field.text().trim()).filter(|_| self.field.text().trim().len() == 10) {
                    Some(d) => {
                        self.day = Some(d);
                        self.tab = Tab::Calendar;
                        self.mode = Mode::Browse;
                    }
                    None => self.message(S::SetDate.get(self.lang), S::BadDate.get(self.lang), true),
                },
                k => {
                    self.field.key(k);
                }
            },
            Mode::Confirm(b, list) => {
                let list = *list;
                match b.key(key) {
                    Some(Answer::Accept) => {
                        let i = self.lists[list].view.sel;
                        self.lists[list].remove(i);
                        self.mode = Mode::Browse;
                        self.changed(list);
                    }
                    Some(Answer::Reject) => self.mode = Mode::Browse,
                    None => return Effect::None,
                }
            }
            Mode::Message(b) => {
                if b.key(key).is_some() {
                    self.mode = Mode::Browse;
                }
            }
        }
        Effect::Repaint
    }
}
