//! File Manager.
//!
//! Reading uses VFS 1.0. Changes use VFS 1.1 and are offered only when
//! FEATURES reports a writable volume with an owner grant; otherwise every
//! change command explains that the volume is read-only. Delete and
//! overwrite always ask first (default answer: No). Copy goes through the
//! crash-safe [`Job`]; move and rename use RENAME; directories are removed
//! only when empty (no recursive delete).
use crate::jobs::{self, Job, Kind, Progress};
use crate::sys::{Entry, Features, PATH_MAX, System, status};
use crate::text::{Buf, extension, join, parent, size};
use crate::{App, Effect};
use crate::strings;
use crate::ui::{self, Answer, Buttons, Common, Ctx, Key, Lang, LineEdit, ListState, MessageBox, columns, fit, touches};
use littledors_gui::render::{PixelBuffer, Rect};

pub const MAX_ENTRIES: usize = 64;

strings! {
    enum S {
        Title => ["Files", "ファイル", "Tệp"],
        Copy => ["Copy", "複写", "Chép"],
        Move => ["Move", "移動", "Chuyển"],
        Mkdir => ["MkDir", "新規", "Tạo"],
        Delete => ["Del", "削除", "Xóa"],
        Sort => ["Sort", "並替", "Sắp"],
        Name => ["Name", "名前", "Tên"],
        Size => ["Size", "サイズ", "Cỡ"],
        Type => ["Type", "種類", "Loại"],
        Items => ["items", "項目", "mục"],
        Truncated => ["first 64 shown", "先頭64件", "64 mục đầu"],
        CopyTo => ["Copy to:", "複写先:", "Chép tới:"],
        MoveTo => ["Move/rename to:", "移動・改名先:", "Chuyển/đổi tên:"],
        NewDir => ["New directory:", "新しいディレクトリ:", "Thư mục mới:"],
        ConfirmDelete => ["Delete", "削除の確認", "Xác nhận xóa"],
        ConfirmOverwrite => ["Overwrite", "上書きの確認", "Ghi đè"],
        Overwrite => ["exists. Replace it?", "は既にあります。置き換えますか?", "đã có. Thay thế?"],
        DeleteQ => ["will be deleted. Continue?", "を削除します。よろしいですか?", "sẽ bị xóa. Tiếp tục?"],
        Info => ["Info", "情報", "Thông tin"],
        Directory => ["Directory", "ディレクトリ", "Thư mục"],
        File => ["File", "ファイル", "Tệp"],
        Bytes => ["bytes", "バイト", "byte"],
        Protected => ["read-only", "読取り専用", "chỉ đọc"],
        Writable => ["writable", "書込み可", "ghi được"],
        OpenNeedsAbi => ["Opening documents needs an argument ABI (REQ-03). Start the app from the Launcher.",
            "文書を開くには引数 ABI（REQ-03）が必要です。Launcher からアプリを起動してください。",
            "Mở tài liệu cần ABI tham số (REQ-03). Hãy mở ứng dụng từ Launcher."],
        NoApp => ["No installed app opens this file type.", "この種類のファイルを開くアプリがありません。", "Không có ứng dụng mở loại tệp này."],
        LaunchFailed => ["The app could not be started.", "アプリを起動できませんでした。", "Không thể khởi động ứng dụng."],
        Failed => ["Failed", "失敗", "Thất bại"],
        Done => ["Done", "完了", "Xong"],
        NotEmpty => ["Directory is not empty.", "ディレクトリが空ではありません。", "Thư mục không trống."],
        Same => ["Source and destination are the same.", "元と先が同じです。", "Nguồn và đích trùng nhau."],
        Up => ["Up", "上へ", "Lên"],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Name,
    Size,
    Type,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Prompt {
    Copy,
    Move,
    Mkdir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Delete,
    Overwrite(Kind),
}

enum Mode {
    Browse,
    Prompt(Prompt),
    Confirm(MessageBox, Pending),
    Message(MessageBox),
    Info,
    Job,
}

pub struct Files {
    cwd: Buf<PATH_MAX>,
    entries: [Option<Entry>; MAX_ENTRIES],
    count: usize,
    truncated: bool,
    order: [u8; MAX_ENTRIES],
    shown: usize,
    filter: Buf<24>,
    sort: Sort,
    list: ListState,
    mode: Mode,
    field: LineEdit<PATH_MAX>,
    target: Buf<PATH_MAX>,
    job: Option<Job>,
    progress: u16,
    features: Option<Features>,
    /// The folder shown can be changed.
    writable: bool,
    sd: Option<bool>,
    lang: Lang,
    read_error: Option<i32>,
    /// One-shot completion note in the status bar, cleared by the next key.
    notice: Option<S>,
    /// Running under the home lifecycle (lifecycle 1.0 FRAME answered).
    lifecycle: bool,
}

/// File associations: extension -> app that takes the file as its argument.
/// Only offered when the app is installed (STAT) and the lifecycle runs.
pub const ASSOCIATIONS: &[(&str, &str)] = &[
    ("txt", "/bin/edit.xap"),
    ("md", "/bin/edit.xap"),
    ("csv", "/bin/sheet.xap"),
    ("bmp", "/bin/image.xap"),
    ("wav", "/bin/audio.xap"),
];

pub fn association(name: &str) -> Option<&'static str> {
    let ext = extension(name);
    ASSOCIATIONS.iter().find(|(e, _)| ext.eq_ignore_ascii_case(e)).map(|(_, app)| *app)
}

impl Default for Files {
    fn default() -> Self {
        Self::new("/")
    }
}

impl Files {
    pub const fn new(path: &str) -> Self {
        Self {
            cwd: Buf::from_const(path),
            entries: [None; MAX_ENTRIES],
            count: 0,
            truncated: false,
            order: [0; MAX_ENTRIES],
            shown: 0,
            filter: Buf::new(),
            sort: Sort::Name,
            list: ListState { len: 0, sel: 0, top: 0 },
            mode: Mode::Browse,
            field: LineEdit::new(),
            notice: None,
            target: Buf::new(),
            job: None,
            progress: 0,
            features: None,
            writable: false,
            sd: None,
            lang: Lang::En,
            read_error: None,
            lifecycle: false,
        }
    }

    pub fn cwd(&self) -> &str {
        self.cwd.as_str()
    }

    fn can_write(&self) -> bool {
        self.features.is_some_and(|f| f.can_write())
    }

    fn reload(&mut self, sys: &mut dyn System) {
        self.count = 0;
        self.truncated = false;
        self.read_error = None;
        let cwd = self.cwd;
        for index in 0.. {
            match sys.read_dir(cwd.as_str(), index) {
                Ok(Some(e)) if self.count < MAX_ENTRIES => {
                    self.entries[self.count] = Some(e);
                    self.count += 1;
                }
                Ok(Some(_)) => {
                    self.truncated = true;
                    break;
                }
                Ok(None) => break,
                Err(e) => {
                    self.read_error = Some(e);
                    break;
                }
            }
        }
        self.features = sys.features();
        self.writable = jobs::writable(sys, cwd.as_str());
        self.sd = match sys.stat("/sd") {
            Ok(e) => Some(e.dir),
            Err(status::NOT_FOUND) => Some(false),
            Err(_) => None,
        };
        self.resort(12);
    }

    fn resort(&mut self, visible: usize) {
        let needle = self.filter;
        let mut n = 0;
        for i in 0..self.count {
            let e = self.entries[i].unwrap();
            let name = e.name().as_bytes();
            let f = needle.as_str().as_bytes();
            if f.is_empty() || (f.len() <= name.len() && name.windows(f.len()).any(|w| w.eq_ignore_ascii_case(f))) {
                self.order[n] = i as u8;
                n += 1;
            }
        }
        let sort = self.sort;
        let entries = &self.entries;
        let key = |i: u8| {
            let e = entries[usize::from(i)].unwrap();
            (!e.dir, e)
        };
        let less = |a: u8, b: u8| {
            let (da, ea) = key(a);
            let (db, eb) = key(b);
            if da != db {
                return da < db;
            }
            let by_name = || cmp_ci(ea.name(), eb.name()) == core::cmp::Ordering::Less;
            match sort {
                Sort::Name => by_name(),
                Sort::Size => ea.size > eb.size || (ea.size == eb.size && by_name()),
                Sort::Type => {
                    let (xa, xb) = (extension(ea.name()), extension(eb.name()));
                    match cmp_ci(xa, xb) {
                        core::cmp::Ordering::Equal => by_name(),
                        o => o == core::cmp::Ordering::Less,
                    }
                }
            }
        };
        let order = &mut self.order[..n];
        for i in 1..order.len() {
            let mut j = i;
            while j > 0 && less(order[j], order[j - 1]) {
                order.swap(j, j - 1);
                j -= 1;
            }
        }
        self.shown = n;
        self.list.set_len(n);
        self.list.follow(visible);
    }

    fn selected(&self) -> Option<Entry> {
        (self.shown > 0).then(|| self.entries[usize::from(self.order[self.list.sel])]).flatten()
    }

    fn selected_path(&self) -> Option<Buf<PATH_MAX>> {
        join(self.cwd.as_str(), self.selected()?.name())
    }

    fn rows(ui: &Ctx<'_>) -> (Rect, usize) {
        let body = ui.body();
        let top = body.y + 2 * (ui.line_h() + 2);
        let r = Rect::new(0, top, body.w, body.bottom() as i16 - top);
        (r, ui::rows_in(ui, r))
    }

    fn message(&mut self, title: &'static str, text: &str, error: bool) {
        let mut b = MessageBox::new(title, text, Buttons::Ok);
        b.error = error;
        self.mode = Mode::Message(b);
    }

    fn error(&mut self, sys: &mut dyn System, code: i32, path: &str) {
        let l = self.lang;
        let text = match code {
            status::NOT_EMPTY => Buf::from(S::NotEmpty.get(l)),
            _ => jobs::explain(sys, code, path, l),
        };
        self.message(S::Failed.get(l), text.as_str(), true);
    }

    fn require_write(&mut self, sys: &mut dyn System) -> bool {
        if self.can_write() {
            return true;
        }
        // With a card in, FEATURES has the write bit: it is missing or locked.
        self.error(sys, status::READ_ONLY, jobs::CARD);
        false
    }

    fn open_prompt(&mut self, sys: &mut dyn System, prompt: Prompt) {
        if !self.require_write(sys) {
            return;
        }
        let initial = match prompt {
            Prompt::Mkdir => join::<PATH_MAX>(self.cwd.as_str(), "").unwrap_or_default(),
            _ => match self.selected_path() {
                Some(p) => p,
                None => return,
            },
        };
        self.field.set(initial.as_str());
        self.mode = Mode::Prompt(prompt);
    }

    fn run(&mut self, kind: Kind, src: &str, dst: &str) {
        self.job = Some(Job::new(kind, src, dst));
        self.progress = 0;
        self.mode = Mode::Job;
    }

    fn submit_prompt(&mut self, prompt: Prompt, sys: &mut dyn System) {
        let dst = Buf::<PATH_MAX>::from(self.field.text().trim());
        if dst.is_empty() || !dst.as_str().starts_with('/') {
            self.error(sys, status::BAD_NAME, "");
            return;
        }
        let kind = match prompt {
            Prompt::Mkdir => {
                self.run(Kind::Mkdir, "", dst.as_str());
                return;
            }
            Prompt::Copy => Kind::Copy,
            Prompt::Move => Kind::Rename,
        };
        let Some(src) = self.selected_path() else { return };
        if src.as_str() == dst.as_str() {
            self.message(S::Failed.get(self.lang), S::Same.get(self.lang), true);
            return;
        }
        if kind == Kind::Copy && self.selected().is_some_and(|e| e.dir) {
            self.error(sys, status::UNSUPPORTED, "");
            return;
        }
        self.target = dst;
        if sys.stat(dst.as_str()).is_ok() {
            let text = Buf::<160>::format(format_args!("{} {}", dst.as_str(), S::Overwrite.get(self.lang)));
            self.mode = Mode::Confirm(
                MessageBox::new(S::ConfirmOverwrite.get(self.lang), text.as_str(), Buttons::YesNo),
                Pending::Overwrite(kind),
            );
            return;
        }
        self.run(kind, src.as_str(), dst.as_str());
    }

    fn browse_key(&mut self, key: Key, sys: &mut dyn System, visible: usize) -> Effect {
        match key {
            Key::Enter => {
                let Some(e) = self.selected() else { return Effect::None };
                let Some(path) = self.selected_path() else { return Effect::None };
                if e.dir {
                    self.cwd = path;
                    self.filter.clear();
                    self.list = ListState::default();
                    self.reload(sys);
                } else if self.lifecycle {
                    return self.open_with(sys, path.as_str(), e.name());
                } else if extension(e.name()).eq_ignore_ascii_case("xap") {
                    let line = Buf::<{ PATH_MAX + 8 }>::format(format_args!("RUN {}", path.as_str()));
                    if sys.emit(line.as_str()).is_ok() {
                        return Effect::Exit;
                    }
                } else {
                    self.message(S::Info.get(self.lang), S::OpenNeedsAbi.get(self.lang), false);
                }
            }
            Key::Backspace if !self.filter.is_empty() => {
                let mut f = self.filter;
                let end = crate::text::last_unit_start(f.as_str());
                f.truncate(end);
                self.filter = f;
                self.resort(visible);
            }
            Key::Backspace | Key::Ctrl('u') => {
                let up = Buf::<PATH_MAX>::from(parent(self.cwd.as_str()));
                if up.as_str() != self.cwd.as_str() {
                    let child = Buf::<PATH_MAX>::from(self.cwd.as_str().rsplit('/').next().unwrap_or(""));
                    self.cwd = up;
                    self.list = ListState::default();
                    self.reload(sys);
                    // Keep the directory we came from selected.
                    if let Some(i) = (0..self.shown).find(|&i| {
                        self.entries[usize::from(self.order[i])].is_some_and(|e| e.name() == child.as_str())
                    }) {
                        self.list.sel = i;
                        self.list.follow(visible);
                    }
                }
            }
            Key::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.resort(visible);
            }
            Key::Esc | Key::Ctrl('q') => return Effect::Exit,
            Key::F(2) | Key::Ctrl('i') => {
                if self.selected().is_some() {
                    self.mode = Mode::Info;
                }
            }
            Key::F(3) | Key::Ctrl('s') => {
                self.sort = match self.sort {
                    Sort::Name => Sort::Size,
                    Sort::Size => Sort::Type,
                    Sort::Type => Sort::Name,
                };
                self.resort(visible);
            }
            Key::F(5) | Key::Ctrl('c') => self.open_prompt(sys, Prompt::Copy),
            Key::F(6) | Key::Ctrl('r') => self.open_prompt(sys, Prompt::Move),
            Key::F(7) | Key::Ctrl('n') => self.open_prompt(sys, Prompt::Mkdir),
            Key::F(8) | Key::Delete | Key::Ctrl('d') => {
                if !self.require_write(sys) {
                    return Effect::Repaint;
                }
                let Some(path) = self.selected_path() else { return Effect::None };
                self.target = path;
                let text = Buf::<160>::format(format_args!("{} {}", path.as_str(), S::DeleteQ.get(self.lang)));
                self.mode = Mode::Confirm(MessageBox::new(S::ConfirmDelete.get(self.lang), text.as_str(), Buttons::YesNo), Pending::Delete);
            }
            Key::Char(c) if !c.is_control() => {
                let mut b = [0; 4];
                self.filter.push(c.encode_utf8(&mut b));
                self.list.sel = 0;
                self.resort(visible);
            }
            k => {
                return if self.list.key(k, visible) { Effect::Repaint } else { Effect::None };
            }
        }
        Effect::Repaint
    }
}

fn cmp_ci(a: &str, b: &str) -> core::cmp::Ordering {
    let la = a.bytes().map(|c| c.to_ascii_lowercase());
    let lb = b.bytes().map(|c| c.to_ascii_lowercase());
    la.cmp(lb)
}

impl Files {
    /// Run an XAP, or the associated app with this file as its argument;
    /// the directory and selection come back from the session state.
    fn open_with(&mut self, sys: &mut dyn System, path: &str, name: &str) -> Effect {
        let (app, arg) = if extension(name).eq_ignore_ascii_case("xap") {
            (path, "")
        } else {
            match association(name).filter(|app| sys.stat(app).is_ok_and(|e| !e.dir)) {
                Some(app) => (app, path),
                None => {
                    self.message(S::Info.get(self.lang), S::NoApp.get(self.lang), false);
                    return Effect::Repaint;
                }
            }
        };
        let state = self.session_text();
        let _ = sys.save_session(state.as_str().as_bytes());
        if arg.len() > littledors_sdk::launch::ARG_BYTES || sys.request(crate::sys::EXEC, app, arg).is_err() {
            self.message(S::Failed.get(self.lang), S::LaunchFailed.get(self.lang), true);
            return Effect::Repaint;
        }
        Effect::Exit
    }

    /// `cwd`, selected name and scroll row, newest format first.
    fn session_text(&self) -> Buf<{ crate::sys::STATE_BYTES }> {
        let mut out = Buf::new();
        let sel = self.selected().map(|e| Buf::<{ crate::sys::NAME_MAX }>::from(e.name())).unwrap_or_default();
        let line = Buf::<{ crate::sys::STATE_BYTES }>::format(format_args!(
            "top={}\nsel={}\ncwd={}\n",
            self.list.top,
            sel.as_str(),
            self.cwd.as_str()
        ));
        // Too long to keep whole: the directory alone is still useful.
        if line.len() < crate::sys::STATE_BYTES {
            out.push(line.as_str());
        } else if self.cwd.len() + 5 < crate::sys::STATE_BYTES {
            out.push("cwd=");
            out.push(self.cwd.as_str());
        }
        out
    }

    fn restore(&mut self, sys: &mut dyn System, state: &[u8], argument: &str) {
        let text = core::str::from_utf8(state).unwrap_or("");
        let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('='));
        let dir = field("cwd").or((!argument.is_empty()).then_some(argument));
        if let Some(dir) = dir.filter(|d| d.starts_with('/') && sys.stat(d).is_ok_and(|e| e.dir)) {
            self.cwd = Buf::from(dir);
        }
        self.reload(sys);
        if let Some(name) = field("sel") {
            if let Some(i) = (0..self.shown).find(|&i| {
                self.entries[usize::from(self.order[i])].is_some_and(|e| e.name() == name)
            }) {
                self.list.sel = i;
                self.list.top = field("top").and_then(|t| t.parse().ok()).unwrap_or(0).min(i);
            }
        }
    }
}

impl App for Files {
    fn start(&mut self, sys: &mut dyn System) -> Effect {
        self.features = sys.features();
        match sys.launch() {
            Some(frame) => {
                self.lifecycle = true;
                self.restore(sys, frame.state(), frame.argument());
            }
            None => self.reload(sys),
        }
        Effect::Repaint
    }

    fn key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        // A key clears the notice: the status bar must be redrawn then.
        let had = self.notice.take().is_some();
        match self.key_mode(key, sys, ui) {
            Effect::None if had => Effect::Repaint,
            e => e,
        }
    }

    fn tick(&mut self, sys: &mut dyn System, _ui: &Ctx<'_>) -> Effect {
        let Some(job) = self.job.as_mut() else { return Effect::None };
        // Several job steps per turn keep copies moving; each is one call.
        for _ in 0..4 {
            match job.step(sys) {
                Progress::Running(p) => self.progress = p,
                Progress::Done => {
                    self.job = None;
                    self.mode = Mode::Browse;
                    self.reload(sys);
                    self.notice = Some(S::Done);
                    return Effect::Repaint;
                }
                Progress::Failed(code) => {
                    let path = if job.kind == Kind::Remove { job.src } else { job.dst };
                    self.job = None;
                    self.reload(sys);
                    if code == status::CANCELLED {
                        self.mode = Mode::Browse;
                    } else {
                        self.error(sys, code, path.as_str());
                    }
                    return Effect::Repaint;
                }
            }
        }
        Effect::Repaint
    }

    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, l, lh, cw) = (ui.theme, ui.lang, ui.line_h(), ui.cell_w());
        let body = ui.body();
        if touches(band, body) {
            pb.fill_rect(body.intersect(band), t.bg());
        }
        // Path bar with the volume state; a long path keeps its tail.
        let path_r = Rect::new(0, body.y, body.w, lh + 2);
        if touches(band, path_r) {
            let badge = if self.writable { S::Writable.get(l) } else { Common::ReadOnly.get(l) };
            let bw = (columns(badge) + 2) * cw;
            ui::text(pb, ui, path_r.w - bw, body.y + 1, badge, t.accent(), None);
            let room = (path_r.w - bw - 8) / cw;
            ui::text(pb, ui, 4, body.y + 1, ui::tail(self.cwd.as_str(), room), t.fg(), None);
            pb.draw_hline(0, path_r.bottom() as i16 - 1, path_r.w, t.dim());
        }
        let (rows, _) = Self::rows(ui);
        let cols = (rows.w - 6) / cw;
        let size_cols = 9;
        let sort_label = match self.sort {
            Sort::Name => S::Name,
            Sort::Size => S::Size,
            Sort::Type => S::Type,
        };
        let head = Rect::new(0, body.y + lh + 2, body.w, lh + 2);
        if touches(band, head) {
            let name_label = Buf::<32>::format(format_args!("{}{}", S::Name.get(l), if self.sort == Sort::Name { " ▲" } else { "" }));
            let size_label = Buf::<32>::format(format_args!("{}{}", S::Size.get(l), if self.sort == Sort::Size { " ▼" } else { "" }));
            ui::text(pb, ui, 4, head.y + 1, name_label.as_str(), t.dim(), None);
            ui::text(pb, ui, 4 + (cols - size_cols) * cw, head.y + 1, size_label.as_str(), t.dim(), None);
        }
        ui::list(pb, band, ui, rows, &self.list, matches!(self.mode, Mode::Browse), |i, line| {
            let Some(e) = self.entries[usize::from(self.order[i])] else { return };
            let label = Buf::<{ crate::sys::NAME_MAX + 2 }>::format(format_args!("{}{}", e.name(), if e.dir { "/" } else { "" }));
            let room = cols - size_cols - 1;
            let (name, used) = fit(label.as_str(), room);
            line.push(name);
            let mut used = used;
            if name.len() < label.len() {
                line.push("…");
                used += 1;
            }
            let right = if e.dir { Buf::<16>::from(if e.read_only { "RO" } else { "" }) } else { size(e.size) };
            for _ in used..(cols - columns(right.as_str()) - 1) {
                line.push(" ");
            }
            line.push(right.as_str());
        });
        if let Some(code) = self.read_error {
            let text = Buf::<64>::format(format_args!("{}: {}", Common::Error.get(l), status::name(code)));
            if touches(band, rows) {
                ui::text(pb, ui, 8, rows.y + lh + 4, text.as_str(), t.error(), None);
            }
        }
        let sd = match self.sd {
            Some(true) => "SD ok",
            Some(false) => "SD -",
            None => "SD ?",
        };
        let mut left = Buf::<64>::format(format_args!("{} · {} {}  {}: {}", S::Title.get(l), self.shown, S::Items.get(l), S::Sort.get(l), sort_label.get(l)));
        if self.truncated {
            left.push("  (");
            left.push(S::Truncated.get(l));
            left.push(")");
        }
        ui::status_bar(pb, band, ui, left.as_str(), self.notice.map_or(sd, |n| n.get(l)));
        ui::softkeys(pb, band, ui, &[("F5", S::Copy.get(l)), ("F6", S::Move.get(l)), ("F7", S::Mkdir.get(l)), ("F8", S::Delete.get(l)), ("BS", S::Up.get(l))]);
        match &self.mode {
            Mode::Browse => {}
            Mode::Prompt(p) => {
                let r = Self::field_rect(ui);
                let panel = Rect::new(r.x - 6, r.y - lh - 8, r.w + 12, r.h + lh + 14);
                let label = match p {
                    Prompt::Copy => S::CopyTo,
                    Prompt::Move => S::MoveTo,
                    Prompt::Mkdir => S::NewDir,
                };
                ui::widget(pb, band, ui, littledors_gui::widget::WidgetKind::Dialog, panel, label.get(l), false, 0, 0);
                self.field.paint(pb, band, ui, r, true);
            }
            Mode::Confirm(b, _) | Mode::Message(b) => b.paint(pb, band, ui),
            Mode::Info => self.paint_info(pb, band, ui),
            Mode::Job => {
                let r = ui::center(ui::screen(), 240, 3 * lh + 14);
                let what = self.job.as_ref().map_or("", |j| match j.kind {
                    Kind::Copy => S::Copy.get(l),
                    Kind::Rename => S::Move.get(l),
                    Kind::Mkdir => S::Mkdir.get(l),
                    Kind::Remove => S::Delete.get(l),
                    Kind::Save | Kind::Settings => Common::Busy.get(l),
                });
                let mut text = Buf::<64>::from(what);
                text.push("\n\n\nEsc: ");
                text.push(Common::Cancel.get(l));
                ui::widget(pb, band, ui, littledors_gui::widget::WidgetKind::Dialog, r, text.as_str(), false, 0, 0);
                ui::progress(pb, band, ui, Rect::new(r.x + 8, r.y + lh + 8, r.w - 16, lh - 2), self.progress);
            }
        }
    }
}

impl Files {
    fn field_rect(ui: &Ctx<'_>) -> Rect {
        Rect::new(12, 140, 296, ui.line_h() + 4)
    }

    fn paint_info(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, l, lh, cw) = (ui.theme, ui.lang, ui.line_h(), ui.cell_w());
        let Some(e) = self.selected() else { return };
        let r = ui::center(ui::screen(), 296, 6 * lh + 12);
        if !touches(band, r) {
            return;
        }
        ui::widget(pb, band, ui, littledors_gui::widget::WidgetKind::Dialog, r, S::Info.get(l), false, 0, 0);
        let path = self.selected_path().unwrap_or_default();
        let kind = if e.dir { S::Directory.get(l) } else { S::File.get(l) };
        let access = if e.read_only || !self.writable { S::Protected.get(l) } else { S::Writable.get(l) };
        let size = Buf::<48>::format(format_args!("{} ({} {})", size(e.size).as_str(), e.size, S::Bytes.get(l)));
        let ext = extension(e.name());
        let lines: [(&str, &str); 4] = [
            (S::Name.get(l), path.as_str()),
            (S::Type.get(l), if e.dir || ext.is_empty() { kind } else { ext }),
            (S::Size.get(l), if e.dir { "-" } else { size.as_str() }),
            ("RO/RW", access),
        ];
        let mut y = r.y + lh + 8;
        for (label, value) in lines {
            ui::text(pb, ui, r.x + 8, y, label, t.dim(), None);
            let x = r.x + 8 + 8 * cw;
            let (v, _) = fit(value, (r.right() as i16 - x - 6) / cw);
            ui::text(pb, ui, x, y, v, t.fg(), None);
            y += lh;
        }
    }
}

impl Files {
    fn key_mode(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.lang = ui.lang;
        let (_, visible) = Self::rows(ui);
        match &mut self.mode {
            Mode::Browse => return self.browse_key(key, sys, visible),
            Mode::Prompt(p) => {
                let p = *p;
                match key {
                    Key::Esc => self.mode = Mode::Browse,
                    Key::Enter => {
                        self.mode = Mode::Browse;
                        self.submit_prompt(p, sys);
                    }
                    k => {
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
                        let target = self.target;
                        match pending {
                            Pending::Delete => self.run(Kind::Remove, target.as_str(), ""),
                            Pending::Overwrite(kind) => {
                                if let Some(src) = self.selected_path() {
                                    self.run(kind, src.as_str(), target.as_str());
                                }
                            }
                        }
                    }
                    Some(Answer::Reject) => self.mode = Mode::Browse,
                    None => {}
                }
            }
            Mode::Message(b) => {
                if b.key(key).is_some() {
                    self.mode = Mode::Browse;
                }
            }
            Mode::Info => {
                if matches!(key, Key::Esc | Key::Enter | Key::F(2) | Key::Ctrl('i')) {
                    self.mode = Mode::Browse;
                }
            }
            Mode::Job => {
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
