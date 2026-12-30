//! Pocket Sheet: a small Lotus-style spreadsheet (APP-10).
//!
//! A 26 × 99 grid (A1..Z99) holds at most [`MAX_CELLS`] non-empty cells in
//! place. A cell is a number, a label or a formula (`=` first). Formulas
//! are evaluated by LittleMath: the formula text is rewritten with every
//! cell reference replaced by its value as an exact literal (the shortest
//! 15-17 digit form LittleCore's decimal parser reads back bit for bit), and every range reduced inside SUM, MIN,
//! MAX, AVERAGE and COUNT. Everything else (operators, comparisons, IF and
//! the other functions) is LittleMath's own grammar.
//!
//! Recalculation is a depth-first walk with an explicit stack: each formula
//! is evaluated once after the formulas it references, and a reference back
//! to a cell still on the stack is a circular reference (`#CIRC!`), which
//! then propagates to every cell that depends on it. No recursion: the
//! stack depth of the app does not grow with the sheet.
//!
//! Files are CSV: formulas are saved as their text, so a sheet reopens as
//! it was. Saving streams through the crash-safe [`Job`].
use crate::jobs::{self, CHUNK, Job, Progress, Trouble};
use crate::strings;
use crate::sys::{PATH_MAX, System, status};
use crate::text::Buf;
use crate::ui::{self, Answer, Buttons, Common, Ctx, Key, Lang, LineEdit, ListState, MessageBox, SCREEN_W, touches};
use crate::{App, Damage, Effect};
use littlemath::Real as _;
use littledors_gui::render::{PixelBuffer, Rect};
use littledors_gui::widget::WidgetKind;
use littlemath::{Angle, MathError, Vars, compile, eval, format};

pub const COLS: usize = 26;
pub const ROWS: usize = 99;
pub const MAX_CELLS: usize = 256;
/// Cell text, as typed.
pub const SRC: usize = 64;
const COL_CHARS: i16 = 9;

strings! {
    enum S {
        Title => ["Sheet", "表計算", "Bảng tính"],
        Menu => ["Menu", "メニュー", "Menu"],
        Edit => ["Edit", "編集", "Sửa"],
        Graph => ["Graph", "グラフ", "Biểu đồ"],
        Quit => ["Quit", "終了", "Thoát"],
        Back => ["Back", "戻る", "Quay lại"],
        Save => ["Save", "保存", "Lưu"],
        SaveAs => ["Save as", "別名で保存", "Lưu mới"],
        Clear => ["Erase sheet", "全消去", "Xóa trang"],
        Saved => ["Saved", "保存しました", "Đã lưu"],
        Untitled => ["(untitled)", "（無題）", "(chưa đặt tên)"],
        FileName => ["Save as (CSV):", "保存先（CSV）:", "Lưu thành (CSV):"],
        Discard => ["Discard unsaved changes?", "保存していない変更を破棄しますか?", "Bỏ các thay đổi chưa lưu?"],
        Unsaved => ["Unsaved", "未保存", "Chưa lưu"],
        EraseQ => ["Erase every cell?", "すべてのセルを消去しますか?", "Xóa mọi ô?"],
        Overwrite => ["exists. Replace it?", "は既にあります。置き換えますか?", "đã có. Thay thế?"],
        Full => ["Sheet is full (256 cells).", "セルが上限（256）に達しました。", "Trang đã đầy (256 ô)."],
        Truncated => ["Part of the file did not fit and was not loaded.",
            "ファイルの一部は入りきらないため読み込んでいません。",
            "Một phần tệp không vừa và không được nạp."],
        NotFound => ["The file could not be read.", "ファイルを読めませんでした。", "Không đọc được tệp."],
        NoNumbers => ["No numbers in this column.", "この列に数値がありません。", "Cột này không có số."],
        Failed => ["Failed", "失敗", "Thất bại"],
    }
}

/// Spreadsheet error values, shown in the cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CellError {
    /// Text where a number is needed, or a range outside SUM/MIN/MAX/AVERAGE/COUNT.
    Value,
    /// A reference outside A1..Z99.
    Ref,
    Div0,
    Circ,
    /// Domain, overflow or an undefined result.
    Num,
    /// Unknown function or name.
    Name,
    /// Syntax, arity, or a formula too long/complex once references are expanded.
    Err,
}

impl CellError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Value => "#VALUE!",
            Self::Ref => "#REF!",
            Self::Div0 => "#DIV/0!",
            Self::Circ => "#CIRC!",
            Self::Num => "#NUM!",
            Self::Name => "#NAME?",
            Self::Err => "#ERR!",
        }
    }

    fn from_math(e: MathError) -> Self {
        match e {
            MathError::DivZero => Self::Div0,
            MathError::Domain | MathError::Overflow | MathError::Undefined => Self::Num,
            MathError::UnknownName(_) => Self::Name,
            _ => Self::Err,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Empty,
    Num(f64),
    Text,
    Error(CellError),
}

#[derive(Clone, Copy)]
struct Cell {
    col: u8,
    row: u8,
    src: Buf<SRC>,
    value: Value,
}

impl Cell {
    const EMPTY: Self = Self { col: 0, row: 0, src: Buf::new(), value: Value::Empty };

    fn formula(&self) -> Option<&str> {
        self.src.as_str().strip_prefix('=')
    }
}

/// `A1` -> (0, 0). One letter, then a row 1..=99.
pub fn parse_ref(s: &str) -> Option<(usize, usize)> {
    let s = s.trim().trim_start_matches('$');
    let mut chars = s.chars();
    let c = chars.next()?.to_ascii_uppercase();
    if !c.is_ascii_uppercase() {
        return None;
    }
    let digits = chars.as_str().trim_start_matches('$');
    let row: usize = digits.parse().ok()?;
    (1..=ROWS).contains(&row).then_some((c as usize - 'A' as usize, row - 1))
}

pub fn name_of(col: usize, row: usize) -> Buf<4> {
    Buf::format(format_args!("{}{}", (b'A' + col as u8) as char, row + 1))
}

/// A token of a formula as the rewriter sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    /// A reference, or a range when `to` is set; `bad` when out of the grid.
    Ref { at: (usize, usize), to: Option<(usize, usize)>, bad: bool },
    /// A name followed by `(`.
    Call(Agg),
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Agg {
    Sum,
    Min,
    Max,
    Avg,
    Count,
    Plain,
}

/// Split a cell-like word: letters then digits (`$` allowed before each).
fn ref_word(w: &[u8]) -> Option<(usize, usize, bool)> {
    let w: &[u8] = if w.first() == Some(&b'$') { &w[1..] } else { w };
    let letters = w.iter().take_while(|b| b.is_ascii_alphabetic()).count();
    let rest = &w[letters..];
    let rest: &[u8] = if rest.first() == Some(&b'$') { &rest[1..] } else { rest };
    if letters == 0 || rest.is_empty() || !rest.iter().all(u8::is_ascii_digit) || letters > 2 {
        return None;
    }
    let row: usize = core::str::from_utf8(rest).ok()?.parse().ok()?;
    if letters == 2 {
        // Two letters (AA1..) is a reference beyond Z: #REF!.
        return Some((0, 0, true));
    }
    let col = (w[0].to_ascii_uppercase() - b'A') as usize;
    if (1..=ROWS).contains(&row) { Some((col, row - 1, false)) } else { Some((0, 0, true)) }
}

pub struct Sheet {
    cells: [Cell; MAX_CELLS],
    count: usize,
    /// (col, row) -> cell index + 1.
    index: [u16; COLS * ROWS],
    pub cur: (usize, usize),
    left: usize,
    top: usize,
    path: Buf<PATH_MAX>,
    target: Buf<PATH_MAX>,
    modified: bool,
    editing: bool,
    field: LineEdit<SRC>,
    mode: Mode,
    menu: ListState,
    job: Option<Job>,
    save_at: usize,
    leave_after: bool,
    progress: u16,
    /// Where a new sheet is saved.
    dir: &'static str,
    /// The document whose interrupted save the cells came from.
    origin: Buf<PATH_MAX>,
    lang: Lang,
    notice: Option<S>,
    /// Recalculation scratch: 0 new, 1 on the stack, 2 done.
    state: [u8; MAX_CELLS],
    stack: [u16; MAX_CELLS],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Discard,
    Erase,
    Overwrite,
}

enum Mode {
    Grid,
    Menu,
    Prompt,
    Graph,
    Confirm(MessageBox, Pending),
    Message(MessageBox),
    Saving,
}

const MENU: [S; 5] = [S::Save, S::SaveAs, S::Graph, S::Clear, S::Quit];

impl Default for Sheet {
    fn default() -> Self {
        Self::new()
    }
}

impl Sheet {
    pub const fn new() -> Self {
        Self {
            cells: [Cell::EMPTY; MAX_CELLS],
            count: 0,
            index: [0; COLS * ROWS],
            cur: (0, 0),
            left: 0,
            top: 0,
            path: Buf::new(),
            target: Buf::new(),
            modified: false,
            editing: false,
            field: LineEdit::new(),
            mode: Mode::Grid,
            menu: ListState { len: MENU.len(), sel: 0, top: 0 },
            job: None,
            save_at: 0,
            leave_after: false,
            progress: 0,
            dir: jobs::CARD,
            origin: Buf::new(),
            lang: Lang::En,
            notice: None,
            state: [0; MAX_CELLS],
            stack: [0; MAX_CELLS],
        }
    }

    // ------------------------------------------------------------ cells ----

    fn find(&self, col: usize, row: usize) -> Option<usize> {
        let i = self.index[row * COLS + col];
        (i != 0).then(|| usize::from(i) - 1)
    }

    pub fn value(&self, cell: &str) -> Value {
        parse_ref(cell).and_then(|(c, r)| self.find(c, r)).map_or(Value::Empty, |i| self.cells[i].value)
    }

    pub fn source(&self, cell: &str) -> &str {
        parse_ref(cell).and_then(|(c, r)| self.find(c, r)).map_or("", |i| self.cells[i].src.as_str())
    }

    pub fn modified(&self) -> bool {
        self.modified
    }

    pub fn path(&self) -> &str {
        self.path.as_str()
    }

    pub fn graphing(&self) -> bool {
        matches!(self.mode, Mode::Graph)
    }

    /// Set a cell's text (empty clears it). False when the sheet is full.
    pub fn set(&mut self, col: usize, row: usize, src: &str) -> bool {
        let src = src.trim_end();
        match (self.find(col, row), src.is_empty()) {
            (Some(i), true) => {
                // Remove: move the last cell into the hole.
                let last = self.count - 1;
                self.index[row * COLS + col] = 0;
                if i != last {
                    self.cells[i] = self.cells[last];
                    let (c, r) = (usize::from(self.cells[i].col), usize::from(self.cells[i].row));
                    self.index[r * COLS + c] = i as u16 + 1;
                }
                self.count -= 1;
            }
            (Some(i), false) => self.cells[i].src = Buf::from(src),
            (None, true) => {}
            (None, false) => {
                if self.count == MAX_CELLS {
                    return false;
                }
                self.cells[self.count] = Cell { col: col as u8, row: row as u8, src: Buf::from(src), value: Value::Empty };
                self.count += 1;
                self.index[row * COLS + col] = self.count as u16;
            }
        }
        true
    }

    fn clear_all(&mut self) {
        self.count = 0;
        self.index = [0; COLS * ROWS];
    }

    /// Every cell of `[a, b]` that exists.
    fn each_in(&self, a: (usize, usize), b: (usize, usize), mut f: impl FnMut(usize)) {
        let (c0, c1) = (a.0.min(b.0), a.0.max(b.0));
        let (r0, r1) = (a.1.min(b.1), a.1.max(b.1));
        if (c1 - c0 + 1) * (r1 - r0 + 1) <= self.count {
            for r in r0..=r1 {
                for c in c0..=c1 {
                    if let Some(i) = self.find(c, r) {
                        f(i);
                    }
                }
            }
        } else {
            for i in 0..self.count {
                let (c, r) = (usize::from(self.cells[i].col), usize::from(self.cells[i].row));
                if (c0..=c1).contains(&c) && (r0..=r1).contains(&r) {
                    f(i);
                }
            }
        }
    }

    // ------------------------------------------------------- formulas ----

    /// Walk the tokens of a formula, calling `f(token, byte range)`.
    fn tokens(src: &str, mut f: impl FnMut(Tok, usize, usize)) {
        let b = src.as_bytes();
        let mut i = 0;
        while i < b.len() {
            let start = i;
            if b[i].is_ascii_alphabetic() || b[i] == b'$' {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'$' || b[i] == b'_') {
                    i += 1;
                }
                let word = &b[start..i];
                if let Some((c, r, bad)) = ref_word(word) {
                    // A range: REF ':' REF.
                    let mut j = i;
                    while j < b.len() && b[j] == b' ' {
                        j += 1;
                    }
                    if j < b.len() && b[j] == b':' {
                        let k0 = j + 1;
                        let mut k = k0;
                        while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'$') {
                            k += 1;
                        }
                        if let Some((c2, r2, bad2)) = ref_word(&b[k0..k]) {
                            f(Tok::Ref { at: (c, r), to: Some((c2, r2)), bad: bad || bad2 }, start, k);
                            i = k;
                            continue;
                        }
                    }
                    f(Tok::Ref { at: (c, r), to: None, bad }, start, i);
                    continue;
                }
                let mut j = i;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                if j < b.len() && b[j] == b'(' {
                    let lower = |w: &str| word.eq_ignore_ascii_case(w.as_bytes());
                    let agg = if lower("sum") {
                        Agg::Sum
                    } else if lower("min") {
                        Agg::Min
                    } else if lower("max") {
                        Agg::Max
                    } else if lower("average") || lower("avg") || lower("mean") {
                        Agg::Avg
                    } else if lower("count") {
                        Agg::Count
                    } else {
                        Agg::Plain
                    };
                    f(Tok::Call(agg), start, j + 1);
                    i = j + 1;
                    continue;
                }
                f(Tok::Other, start, i);
                continue;
            }
            i += 1;
            // Numbers keep their exponent letters with them (1e5 is not E5).
            if b[start].is_ascii_digit() || b[start] == b'.' {
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                    i += 1;
                }
                if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                    let mut k = i + 1;
                    if k < b.len() && (b[k] == b'+' || b[k] == b'-') {
                        k += 1;
                    }
                    if k < b.len() && b[k].is_ascii_digit() {
                        i = k;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
            }
            f(Tok::Other, start, i);
        }
    }

    /// Formula cells a formula references (directly or through a range).
    fn deps(&self, src: &str, mut f: impl FnMut(usize)) {
        Self::tokens(src, |t, _, _| {
            if let Tok::Ref { at, to, bad: false } = t {
                match to {
                    Some(to) => self.each_in(at, to, |i| {
                        if self.cells[i].formula().is_some() {
                            f(i)
                        }
                    }),
                    None => {
                        if let Some(i) = self.find(at.0, at.1).filter(|&i| self.cells[i].formula().is_some()) {
                            f(i);
                        }
                    }
                }
            }
        });
    }

    /// Rewrite and evaluate one formula; references must be up to date.
    #[inline(never)]
    fn evaluate(&self, formula: &str) -> Value {
        let mut out = Buf::<{ littlemath::MAX_SOURCE }>::new();
        // Open calls: (kind, paren depth at the call, numbers counted for AVERAGE/COUNT, arg state).
        let mut calls: [(Agg, u8, u32, u8); 8] = [(Agg::Plain, 0, 0, 0); 8];
        let mut open = 0usize;
        let mut depth = 0u8;
        let mut error: Option<CellError> = None;
        // Arg state bits: 1 = has a range, 2 = has something else.
        let mut overflow = false;
        let b = formula.as_bytes();
        let mut push = |out: &mut Buf<{ littlemath::MAX_SOURCE }>, s: &str| {
            if !out.push(s) {
                overflow = true;
            }
        };
        Self::tokens(formula, |t, s, e| {
            if error.is_some() {
                return;
            }
            let text = &formula[s..e];
            let ctx = if open > 0 { Some(open - 1) } else { None };
            let counting = ctx.is_some_and(|c| calls[c].0 == Agg::Count && calls[c].1 == depth);
            match t {
                Tok::Ref { bad: true, .. } => error = Some(CellError::Ref),
                Tok::Ref { at, to: Some(to), .. } => {
                    let Some(c) = ctx.filter(|&c| calls[c].0 != Agg::Plain && calls[c].1 == depth) else {
                        error = Some(CellError::Value);
                        return;
                    };
                    calls[c].3 |= 1;
                    let (mut sum, mut lo, mut hi, mut n) = (0.0f64, f64::INFINITY, f64::NEG_INFINITY, 0u32);
                    self.each_in(at, to, |i| match self.cells[i].value {
                        Value::Num(v) => {
                            sum += v;
                            lo = lo.min(v);
                            hi = hi.max(v);
                            n += 1;
                        }
                        Value::Error(e) => error = error.or(Some(e)),
                        _ => {}
                    });
                    match calls[c].0 {
                        Agg::Count => calls[c].2 += n,
                        Agg::Avg => {
                            calls[c].2 += n;
                            let lit = literal(sum);
                            push(&mut out, lit.as_str());
                        }
                        kind => {
                            // An empty range adds nothing to the fold.
                            let v = match kind {
                                Agg::Min if n > 0 => lo,
                                Agg::Max if n > 0 => hi,
                                Agg::Min | Agg::Max => {
                                    // Drop a trailing comma left by an empty range.
                                    return;
                                }
                                _ => sum,
                            };
                            let lit = literal(v);
                            push(&mut out, lit.as_str());
                        }
                    }
                }
                Tok::Ref { at, to: None, .. } => {
                    let v = self.find(at.0, at.1).map_or(Value::Empty, |i| self.cells[i].value);
                    if let Some(c) = ctx.filter(|&c| calls[c].1 == depth) {
                        calls[c].3 |= 2;
                        if counting {
                            calls[c].2 += u32::from(matches!(v, Value::Num(_)));
                            return;
                        }
                    }
                    match v {
                        Value::Num(x) => {
                            let lit = literal(x);
                            push(&mut out, lit.as_str());
                        }
                        Value::Empty => push(&mut out, "0"),
                        Value::Text => error = Some(CellError::Value),
                        Value::Error(e) => error = Some(e),
                    }
                }
                Tok::Call(kind) => {
                    if counting {
                        // COUNT takes references and ranges only.
                        error = Some(CellError::Value);
                        return;
                    }
                    if let Some(c) = ctx.filter(|&c| calls[c].1 == depth) {
                        calls[c].3 |= 2;
                    }
                    if open == calls.len() {
                        error = Some(CellError::Err);
                        return;
                    }
                    depth += 1;
                    calls[open] = (kind, depth, 0, 0);
                    open += 1;
                    match kind {
                        Agg::Avg => push(&mut out, "(sum("),
                        Agg::Count => {}
                        _ => push(&mut out, text),
                    }
                }
                Tok::Other => {
                    for &ch in &b[s..e] {
                        match ch {
                            b'(' => depth += 1,
                            b')' | b',' => {
                                if let Some(c) = ctx.filter(|&c| calls[c].1 == depth) {
                                    // End of one argument of an aggregate call.
                                    let st = calls[c].3;
                                    if st == 3 {
                                        error = Some(CellError::Value);
                                    }
                                    if calls[c].0 == Agg::Avg && st == 2 {
                                        calls[c].2 += 1;
                                    }
                                    calls[c].3 = 0;
                                    if ch == b')' {
                                        let (kind, _, n, _) = calls[c];
                                        open -= 1;
                                        depth -= 1;
                                        match kind {
                                            Agg::Avg => {
                                                if n == 0 {
                                                    error = Some(CellError::Div0);
                                                }
                                                let lit = Buf::<24>::format(format_args!(")/{n})"));
                                                push(&mut out, lit.as_str());
                                            }
                                            Agg::Count => {
                                                let lit = Buf::<16>::format(format_args!("({n})"));
                                                push(&mut out, lit.as_str());
                                            }
                                            _ => push(&mut out, ")"),
                                        }
                                        return;
                                    }
                                    if calls[c].0 != Agg::Count {
                                        push(&mut out, ",");
                                    }
                                    return;
                                }
                                if ch == b')' {
                                    depth = depth.saturating_sub(1);
                                }
                            }
                            b' ' => {}
                            _ => {
                                if counting {
                                    error = Some(CellError::Value);
                                    return;
                                }
                                if let Some(c) = ctx.filter(|&c| calls[c].1 == depth) {
                                    calls[c].3 |= 2;
                                }
                            }
                        }
                        if !counting {
                            let mut tmp = [0u8; 4];
                            push(&mut out, (ch as char).encode_utf8(&mut tmp));
                        }
                    }
                }
            }
        });
        if let Some(e) = error {
            return Value::Error(e);
        }
        if overflow || open != 0 {
            return Value::Error(CellError::Err);
        }
        // Empty-range MIN/MAX arguments can leave ",)" or "(,": tidy them.
        let mut clean = Buf::<{ littlemath::MAX_SOURCE }>::new();
        let s = out.as_str();
        let bytes = s.as_bytes();
        for (i, ch) in s.char_indices() {
            if ch == ',' && (bytes.get(i + 1) == Some(&b')') || bytes.get(i + 1) == Some(&b',') || i > 0 && bytes[i - 1] == b'(') {
                continue;
            }
            let mut tmp = [0u8; 4];
            clean.push(ch.encode_utf8(&mut tmp));
        }
        let clean = clean.as_str().replace_empty_fold();
        match compile(clean.as_str()).and_then(|p| eval(&p, &Vars::<f64>::new(), Angle::Rad)) {
            Ok(v) if v.is_finite() => Value::Num(v),
            Ok(_) => Value::Error(CellError::Num),
            Err(e) => Value::Error(CellError::from_math(e)),
        }
    }

    /// Recompute every formula once, dependencies first.
    #[inline(never)]
    pub fn recalc(&mut self) {
        for i in 0..self.count {
            self.state[i] = 0;
            let c = &mut self.cells[i];
            if c.formula().is_none() {
                c.value = classify(c.src.as_str());
                self.state[i] = 2;
            }
        }
        for root in 0..self.count {
            if self.state[root] != 0 {
                continue;
            }
            let mut sp = 0;
            self.stack[sp] = root as u16;
            sp += 1;
            self.state[root] = 1;
            while sp > 0 {
                let top = usize::from(self.stack[sp - 1]);
                let src = self.cells[top].src;
                let formula = src.as_str().strip_prefix('=').unwrap_or("");
                let (mut next, mut cycle) = (None, false);
                self.deps(formula, |d| match self.state[d] {
                    0 if next.is_none() => next = Some(d),
                    1 => cycle = true,
                    _ => {}
                });
                if cycle {
                    self.cells[top].value = Value::Error(CellError::Circ);
                } else if let Some(d) = next {
                    self.state[d] = 1;
                    self.stack[sp] = d as u16;
                    sp += 1;
                    continue;
                } else {
                    self.cells[top].value = self.evaluate(formula);
                }
                self.state[top] = 2;
                sp -= 1;
            }
        }
    }

    // ------------------------------------------------------------- CSV ----

    /// Byte length of the CSV the sheet saves as.
    fn csv_len(&self) -> usize {
        self.csv_bytes(0, &mut []).0
    }

    /// Write the CSV bytes from offset `from` into `out`. Returns (total
    /// length, bytes written).
    fn csv_bytes(&self, from: usize, out: &mut [u8]) -> (usize, usize) {
        let (mut cols, mut rows) = (0, 0);
        for c in &self.cells[..self.count] {
            cols = cols.max(usize::from(c.col) + 1);
            rows = rows.max(usize::from(c.row) + 1);
        }
        let (mut at, mut w) = (0usize, 0usize);
        let mut emit = |byte: u8| {
            if at >= from && w < out.len() {
                out[w] = byte;
                w += 1;
            }
            at += 1;
        };
        for r in 0..rows {
            for c in 0..cols {
                if c > 0 {
                    emit(b',');
                }
                let Some(i) = self.find(c, r) else { continue };
                let s = self.cells[i].src.as_str();
                let quote = s.bytes().any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r')) || s.starts_with(' ');
                if quote {
                    emit(b'"');
                }
                for b in s.bytes() {
                    if b == b'"' {
                        emit(b'"');
                    }
                    emit(b);
                }
                if quote {
                    emit(b'"');
                }
            }
            emit(b'\n');
        }
        (at, w)
    }

    /// Load a CSV file. Fields that do not fit (cells, columns, rows or
    /// the 64-byte cell text) are dropped and reported.
    #[inline(never)]
    fn load(&mut self, sys: &mut dyn System, path: &str) -> Result<bool, S> {
        self.clear_all();
        self.path.clear();
        self.origin.clear();
        let left = jobs::left_over(sys, path);
        let file = sys.open(left.as_ref().map_or(path, |p| p.as_str())).map_err(|_| S::NotFound)?;
        let mut buf = [0u8; CHUNK];
        let (mut col, mut row) = (0usize, 0usize);
        let mut field_bytes = [0u8; SRC];
        let mut flen = 0usize;
        let (mut quoted, mut quote_seen, mut truncated) = (false, false, false);
        let mut prev_quote = false;
        let store = |s: &mut Self, col: usize, row: usize, bytes: &[u8], truncated: &mut bool| {
            let text = core::str::from_utf8(bytes).unwrap_or("");
            if text.is_empty() {
                return;
            }
            if col >= COLS || row >= ROWS || !s.set(col, row, text) {
                *truncated = true;
            }
        };
        let result = loop {
            let n = match sys.read(file, &mut buf) {
                Ok(0) => break Ok(()),
                Ok(n) => n,
                Err(_) => break Err(S::NotFound),
            };
            for &b in &buf[..n] {
                if quoted {
                    if b == b'"' {
                        quoted = false;
                        prev_quote = true;
                        continue;
                    }
                } else {
                    match b {
                        b'"' if prev_quote => {
                            // "" inside quotes: one quote.
                            quoted = true;
                            prev_quote = false;
                        }
                        b'"' if flen == 0 && !quote_seen => {
                            quoted = true;
                            quote_seen = true;
                            continue;
                        }
                        b',' | b'\n' => {
                            store(self, col, row, &field_bytes[..flen], &mut truncated);
                            flen = 0;
                            quote_seen = false;
                            prev_quote = false;
                            if b == b',' {
                                col += 1;
                            } else {
                                col = 0;
                                row += 1;
                            }
                            continue;
                        }
                        b'\r' => continue,
                        _ => prev_quote = false,
                    }
                }
                if flen < SRC {
                    field_bytes[flen] = b;
                    flen += 1;
                } else {
                    truncated = true;
                }
            }
        };
        let _ = sys.close(file);
        if flen > 0 {
            store(self, col, row, &field_bytes[..flen], &mut truncated);
        }
        result?;
        self.path = Buf::from(path);
        if left.is_some() {
            self.origin = self.path;
            self.modified = true;
        } else if let Some(document) = jobs::document_of(path) {
            self.origin = document;
        }
        self.recalc();
        Ok(truncated)
    }

    // ------------------------------------------------------------- save ----

    fn message(&mut self, title: &'static str, text: &str, error: bool) {
        let mut b = MessageBox::new(title, text, Buttons::Ok);
        b.error = error;
        self.mode = Mode::Message(b);
    }

    fn start_save(&mut self, sys: &mut dyn System, path: &str, leave: bool) {
        if jobs::document_of(path).is_some() {
            // Opened from TMP or BAK: it is saved as the document itself.
            self.ask_name();
            return;
        }
        self.target = Buf::from(path);
        if !jobs::writable(sys, path) {
            self.failed(sys, status::READ_ONLY);
            return;
        }
        self.leave_after = leave;
        self.progress = 0;
        self.mode = Mode::Saving;
        self.begin_save_job();
    }

    fn failed(&mut self, sys: &mut dyn System, code: i32) {
        let text = jobs::explain(sys, code, self.target.as_str(), self.lang);
        self.message(S::Failed.get(self.lang), text.as_str(), true);
    }

    fn ask_name(&mut self) {
        let name = if !self.origin.is_empty() {
            self.origin
        } else if self.path.is_empty() {
            Buf::format(format_args!("{}/SHEET.CSV", self.dir))
        } else {
            self.path
        };
        self.field.set(name.as_str());
        self.mode = Mode::Prompt;
    }

    #[inline(never)]
    fn begin_save_job(&mut self) {
        self.save_at = 0;
        let mut job = Job::save_stream(self.target.as_str(), self.csv_len() as u32);
        job.recovered(self.origin.as_str() == self.target.as_str());
        self.job = Some(job);
    }

    // ------------------------------------------------------------- view ----

    fn grid_rect(ui: &Ctx<'_>) -> Rect {
        let body = ui.body();
        let top = body.y + ui.line_h() + 6;
        Rect::new(0, top, SCREEN_W, body.bottom() as i16 - top)
    }

    fn head_w(ui: &Ctx<'_>) -> i16 {
        3 * ui.cell_w() + 4
    }

    fn col_w(ui: &Ctx<'_>) -> i16 {
        COL_CHARS * ui.cell_w()
    }

    fn visible(ui: &Ctx<'_>) -> (usize, usize) {
        let g = Self::grid_rect(ui);
        let cols = ((SCREEN_W - Self::head_w(ui)) / Self::col_w(ui)).max(1) as usize;
        let rows = ((g.h / ui.line_h()) - 1).max(1) as usize;
        (cols, rows)
    }

    fn follow(&mut self, ui: &Ctx<'_>) {
        let (vc, vr) = Self::visible(ui);
        let (c, r) = self.cur;
        if c < self.left {
            self.left = c;
        } else if c >= self.left + vc {
            self.left = c + 1 - vc;
        }
        if r < self.top {
            self.top = r;
        } else if r >= self.top + vr {
            self.top = r + 1 - vr;
        }
    }

    fn cell_rect(&self, ui: &Ctx<'_>, col: usize, row: usize) -> Option<Rect> {
        let (vc, vr) = Self::visible(ui);
        if col < self.left || col >= self.left + vc || row < self.top || row >= self.top + vr {
            return None;
        }
        let g = Self::grid_rect(ui);
        let lh = ui.line_h();
        let x = Self::head_w(ui) + (col - self.left) as i16 * Self::col_w(ui);
        let y = g.y + lh + (row - self.top) as i16 * lh;
        Some(Rect::new(x, y, Self::col_w(ui), lh))
    }

    /// The text shown in a cell, fitted to the column.
    fn shown(&self, i: usize, room: i16) -> (Buf<SRC>, bool) {
        let c = &self.cells[i];
        match c.value {
            Value::Num(v) => {
                let mut b = [0; format::MAX_TEXT];
                for digits in (1..=10).rev() {
                    let s = format::real(v, digits, &mut b);
                    if ui::columns(s) <= room {
                        return (Buf::from(s), true);
                    }
                }
                (Buf::from("#"), true)
            }
            Value::Error(e) => (Buf::from(e.code()), true),
            Value::Text => {
                let s = c.src.as_str();
                let s = s.strip_prefix('\'').unwrap_or(s);
                (Buf::from(ui::fit(s, room).0), false)
            }
            Value::Empty => (Buf::new(), false),
        }
    }

    // ------------------------------------------------------------- keys ----

    fn commit(&mut self) -> bool {
        let (c, r) = self.cur;
        let text = Buf::<SRC>::from(self.field.text());
        self.editing = false;
        if !self.set(c, r, text.as_str()) {
            self.notice = Some(S::Full);
            return false;
        }
        self.modified = true;
        self.recalc();
        true
    }

    fn leave(&mut self) -> Effect {
        Effect::Exit
    }

    #[inline(never)]
    fn grid_key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        let before = (self.cur, self.left, self.top);
        if self.editing {
            match key {
                Key::Esc => {
                    self.editing = false;
                    return Self::line_damage(ui);
                }
                Key::Enter | Key::Down | Key::Up | Key::Tab => {
                    if self.commit() {
                        match key {
                            Key::Enter | Key::Down => self.cur.1 = (self.cur.1 + 1).min(ROWS - 1),
                            Key::Up => self.cur.1 = self.cur.1.saturating_sub(1),
                            _ => self.cur.0 = (self.cur.0 + 1).min(COLS - 1),
                        }
                    }
                }
                k => {
                    self.field.key(k);
                    self.field.follow((SCREEN_W - 8) / ui.cell_w() - 5);
                    return Self::line_damage(ui);
                }
            }
            self.follow(ui);
            return Effect::Repaint;
        }
        let (vc, vr) = Self::visible(ui);
        match key {
            Key::Left => self.cur.0 = self.cur.0.saturating_sub(1),
            Key::Right | Key::Tab => self.cur.0 = (self.cur.0 + 1).min(COLS - 1),
            Key::Up => self.cur.1 = self.cur.1.saturating_sub(1),
            Key::Down | Key::Enter => self.cur.1 = (self.cur.1 + 1).min(ROWS - 1),
            Key::PageUp => self.cur.1 = self.cur.1.saturating_sub(vr),
            Key::PageDown => self.cur.1 = (self.cur.1 + vr).min(ROWS - 1),
            Key::Home => self.cur = (0, 0),
            Key::End => self.cur.0 = (self.cur.0 + vc).min(COLS - 1),
            Key::Delete | Key::Backspace => {
                let (c, r) = self.cur;
                if self.find(c, r).is_some() {
                    self.set(c, r, "");
                    self.modified = true;
                    self.recalc();
                }
                return Effect::Repaint;
            }
            Key::F(2) => {
                let (c, r) = self.cur;
                let src = self.find(c, r).map_or(Buf::new(), |i| self.cells[i].src);
                self.field.set(src.as_str());
                self.field.follow((SCREEN_W - 8) / ui.cell_w() - 5);
                self.editing = true;
                return Self::line_damage(ui);
            }
            Key::Char('/') => {
                self.menu.sel = 0;
                self.mode = Mode::Menu;
                return Effect::Repaint;
            }
            Key::Char(ch) => {
                self.field.clear();
                let mut b = [0u8; 4];
                self.field.insert(ch.encode_utf8(&mut b));
                self.editing = true;
                return Self::line_damage(ui);
            }
            Key::Ctrl('s') => {
                self.save(sys, false);
                return Effect::Repaint;
            }
            Key::F(6) => {
                self.open_graph();
                return Effect::Repaint;
            }
            Key::Esc => return self.quit(),
            _ => return Effect::None,
        }
        self.follow(ui);
        if (self.left, self.top) != (before.1, before.2) {
            return Effect::Repaint;
        }
        // Moving the cell pointer: the two rows (cell and row number), the
        // column letters, the control line, the bar.
        let mut d = Damage::new();
        for (c, r) in [before.0, self.cur] {
            if let Some(rect) = self.cell_rect(ui, c, r) {
                d.push(Rect::new(0, rect.y - 1, SCREEN_W, rect.h + 2));
            }
        }
        let g = Self::grid_rect(ui);
        d.push(Rect::new(0, g.y, SCREEN_W, ui.line_h()));
        d.push(Self::control_rect(ui));
        d.push(ui.status_rect());
        Effect::Damage(d)
    }

    fn quit(&mut self) -> Effect {
        if self.modified {
            self.mode = Mode::Confirm(MessageBox::new(S::Unsaved.get(self.lang), S::Discard.get(self.lang), Buttons::YesNo), Pending::Discard);
            return Effect::Repaint;
        }
        self.leave()
    }

    fn save(&mut self, sys: &mut dyn System, leave: bool) {
        if self.path.is_empty() {
            self.ask_name();
        } else {
            let path = self.path;
            self.start_save(sys, path.as_str(), leave);
        }
    }

    fn open_graph(&mut self) {
        let col = self.cur.0;
        let any = self.cells[..self.count].iter().any(|c| usize::from(c.col) == col && matches!(c.value, Value::Num(_)));
        if any {
            self.mode = Mode::Graph;
        } else {
            self.message(S::Graph.get(self.lang), S::NoNumbers.get(self.lang), false);
        }
    }

    /// Only the control line (and the status bar, whose notice a key clears).
    fn line_damage(ui: &Ctx<'_>) -> Effect {
        let mut d = Damage::new();
        d.push(Self::control_rect(ui));
        d.push(ui.status_rect());
        Effect::Damage(d)
    }

    fn control_rect(ui: &Ctx<'_>) -> Rect {
        let body = ui.body();
        Rect::new(0, body.y, SCREEN_W, ui.line_h() + 6)
    }
}

/// Number, label or empty, for a cell that is not a formula.
fn classify(src: &str) -> Value {
    let t = src.trim();
    if t.is_empty() {
        return Value::Empty;
    }
    if t.starts_with('\'') {
        return Value::Text;
    }
    match format::parse(t) {
        Some(v) if v.is_finite() && t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) => Value::Num(v),
        _ => Value::Text,
    }
}

/// A value as an exact parenthesised literal (the shortest form LittleCore's
/// parser reads back bit for bit), so a reference loses nothing.
fn literal(v: f64) -> Buf<36> {
    let mut b = [0; format::MAX_TEXT];
    let mut out = Buf::from("(");
    out.push(format::exact(v, &mut b));
    out.push(")");
    out
}

/// `min()` / `max()` left without arguments by empty ranges are 0.
trait EmptyFold {
    fn replace_empty_fold(&self) -> Buf<{ littlemath::MAX_SOURCE }>;
}

impl EmptyFold for str {
    fn replace_empty_fold(&self) -> Buf<{ littlemath::MAX_SOURCE }> {
        let mut out = Buf::new();
        let mut rest = self;
        while !rest.is_empty() {
            let lower_hit = ["min()", "max()", "MIN()", "MAX()", "Min()", "Max()"].iter().find(|p| rest.starts_with(**p));
            if let Some(p) = lower_hit {
                out.push("0");
                rest = &rest[p.len()..];
                continue;
            }
            let ch = rest.chars().next().unwrap_or(' ');
            let mut tmp = [0u8; 4];
            out.push(ch.encode_utf8(&mut tmp));
            rest = &rest[ch.len_utf8()..];
        }
        out
    }
}

impl App for Sheet {
    fn start(&mut self, sys: &mut dyn System) -> Effect {
        self.dir = jobs::documents(sys, "/data");
        self.lang = crate::prefs::Prefs::load(sys).lang.unwrap_or(Lang::En);
        let arg = sys.launch().map(|f| Buf::<PATH_MAX>::from(f.argument())).unwrap_or_default();
        if !arg.is_empty() {
            match self.load(sys, arg.as_str()) {
                Ok(false) if self.modified => self.message(S::Unsaved.get(self.lang), Trouble::Recovered.get(self.lang), false),
                Ok(false) => {}
                Ok(true) => self.message(S::Title.get(self.lang), S::Truncated.get(self.lang), true),
                Err(e) => {
                    self.clear_all();
                    self.path.clear();
                    self.message(S::Failed.get(self.lang), e.get(self.lang), true);
                }
            }
        }
        Effect::Repaint
    }

    fn key(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        self.lang = ui.lang;
        // A key clears the notice: the status bar must be redrawn then.
        let had = self.notice.take().is_some();
        match self.key_mode(key, sys, ui) {
            Effect::None if had => Effect::Repaint,
            e => e,
        }
    }

    fn tick(&mut self, sys: &mut dyn System, _ui: &Ctx<'_>) -> Effect {
        if self.job.is_none() {
            return Effect::None;
        }
        for _ in 0..8 {
            let Some(job) = self.job.as_ref() else { break };
            if let Some(at) = job.wants() {
                let mut out = [0u8; CHUNK];
                let (_, n) = self.csv_bytes(at as usize, &mut out);
                if let Some(job) = self.job.as_mut() {
                    job.feed(&out[..n]);
                }
            }
            let Some(job) = self.job.as_mut() else { break };
            match job.step(sys) {
                Progress::Running(p) => self.progress = p,
                Progress::Done => {
                    self.job = None;
                    self.path = self.target;
                    self.origin.clear();
                    self.modified = false;
                    self.mode = Mode::Grid;
                    self.notice = Some(S::Saved);
                    if self.leave_after {
                        return self.leave();
                    }
                    return Effect::Repaint;
                }
                Progress::Failed(code) => {
                    self.job = None;
                    self.mode = Mode::Grid;
                    if code != status::CANCELLED {
                        self.failed(sys, code);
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
        let l = ui.lang;
        let name = if self.path.is_empty() { S::Untitled.get(l) } else { self.path.as_str().rsplit('/').next().unwrap_or("") };
        let left = Buf::<96>::format(format_args!("{} · {}{}", S::Title.get(l), name, if self.modified { " *" } else { "" }));
        let addr = name_of(self.cur.0, self.cur.1);
        let right = self.notice.map_or(addr.as_str(), |n| n.get(l));
        ui::status_bar(pb, band, ui, left.as_str(), right);
        let body = ui.body();
        if touches(band, body) {
            pb.fill_rect(body.intersect(band), ui.theme.bg());
        }
        if matches!(self.mode, Mode::Graph) {
            self.paint_graph(pb, band, ui);
            ui::softkeys(pb, band, ui, &[("Esc", S::Back.get(l))]);
            return;
        }
        self.paint_control(pb, band, ui);
        self.paint_grid(pb, band, ui);
        ui::softkeys(pb, band, ui, &[("/", S::Menu.get(l)), ("F2", S::Edit.get(l)), ("F6", S::Graph.get(l)), ("Esc", S::Quit.get(l))]);
        match &self.mode {
            Mode::Menu => {
                let lh = ui.line_h();
                let r = Rect::new(SCREEN_W - 170, ui.bar_h() + 4, 166, MENU.len() as i16 * lh + 8 + lh);
                let mut rows = Buf::<256>::from(S::Menu.get(l));
                for m in MENU {
                    rows.push("\n");
                    rows.push(m.get(l));
                }
                ui::widget(pb, band, ui, WidgetKind::Menu, r, rows.as_str(), true, self.menu.sel as u8 + 1, 0);
            }
            Mode::Prompt => {
                let lh = ui.line_h();
                let r = Rect::new(12, 140, 296, lh + 4);
                let panel = Rect::new(r.x - 6, r.y - lh - 8, r.w + 12, r.h + lh + 14);
                ui::widget(pb, band, ui, WidgetKind::Dialog, panel, S::FileName.get(l), false, 0, 0);
                self.field.paint(pb, band, ui, r, true);
            }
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
            Mode::Grid | Mode::Graph => {}
        }
    }
}

impl Sheet {
    fn paint_control(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let r = Self::control_rect(ui);
        if !touches(band, r) {
            return;
        }
        let t = ui.theme;
        let addr = name_of(self.cur.0, self.cur.1);
        let x = 4 + ui::text(pb, ui, 4, r.y + 2, addr.as_str(), t.accent(), None) + ui.cell_w();
        if self.editing {
            let f = Rect::new(x, r.y + 1, SCREEN_W - x - 4, r.h - 2);
            self.field.paint(pb, band, ui, f, true);
        } else {
            let (c, row) = self.cur;
            if let Some(i) = self.find(c, row) {
                let room = (SCREEN_W - x - 4) / ui.cell_w();
                let (s, _) = ui::fit(self.cells[i].src.as_str(), room);
                ui::text(pb, ui, x, r.y + 2, s, t.fg(), None);
            }
        }
        pb.draw_hline(0, r.bottom() as i16 - 1, SCREEN_W, t.dim());
    }

    #[inline(never)]
    fn paint_grid(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let g = Self::grid_rect(ui);
        if !touches(band, g) {
            return;
        }
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let (vc, vr) = Self::visible(ui);
        let (hw, colw) = (Self::head_w(ui), Self::col_w(ui));
        // Column letters.
        for k in 0..vc {
            let c = self.left + k;
            if c >= COLS {
                break;
            }
            let x = hw + k as i16 * colw;
            let letter = [b'A' + c as u8];
            let s = core::str::from_utf8(&letter).unwrap_or("");
            let sel = c == self.cur.0;
            ui::text(pb, ui, x + colw / 2 - cw / 2, g.y + 1, s, if sel { t.accent() } else { t.dim() }, None);
        }
        pb.draw_hline(0, g.y + lh, SCREEN_W, t.dim());
        pb.draw_vline(hw - 2, g.y, g.h, t.dim());
        for k in 0..vr {
            let row = self.top + k;
            if row >= ROWS {
                break;
            }
            let y = g.y + lh + k as i16 * lh;
            if y >= band.bottom() as i16 || y + lh <= band.y {
                continue;
            }
            let num = Buf::<4>::format(format_args!("{:>2}", row + 1));
            ui::text(pb, ui, 2, y + 1, num.as_str(), if row == self.cur.1 { t.accent() } else { t.dim() }, None);
            for kc in 0..vc {
                let c = self.left + kc;
                if c >= COLS {
                    break;
                }
                let x = hw + kc as i16 * colw;
                let sel = (c, row) == self.cur;
                if sel {
                    let r = Rect::new(x, y, colw, lh);
                    if t.mono {
                        pb.draw_border(r, 2, t.fg());
                    } else {
                        pb.fill_rect(r, ui::Theme::LIGHT.grid());
                        pb.draw_border(r, 1, t.accent());
                    }
                }
                let Some(i) = self.find(c, row) else { continue };
                let (s, right) = self.shown(i, COL_CHARS - 1);
                let w = ui::columns(s.as_str()) * cw;
                let tx = if right { x + colw - w - cw / 2 } else { x + cw / 2 };
                let color = if matches!(self.cells[i].value, Value::Error(_)) { t.error() } else { t.fg() };
                ui::text(pb, ui, tx, y + 1, s.as_str(), color, None);
            }
        }
    }

    /// Bars of the numeric cells of the current column, by row.
    #[inline(never)]
    fn paint_graph(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let body = ui.body();
        if !touches(band, body) {
            return;
        }
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let col = self.cur.0;
        let mut rows = [0u8; ROWS];
        let mut vals = [0f64; ROWS];
        let mut n = 0;
        for r in 0..ROWS {
            if let Some(i) = self.find(col, r) {
                if let Value::Num(v) = self.cells[i].value {
                    rows[n] = r as u8;
                    vals[n] = v;
                    n += 1;
                }
            }
        }
        let title = Buf::<32>::format(format_args!("{} {}", S::Graph.get(ui.lang), (b'A' + col as u8) as char));
        ui::text(pb, ui, 4, body.y + 2, title.as_str(), t.fg(), None);
        if n == 0 {
            return;
        }
        let lo = vals[..n].iter().copied().fold(0.0f64, f64::min);
        let hi = vals[..n].iter().copied().fold(0.0f64, f64::max);
        let span = if hi > lo { hi - lo } else { 1.0 };
        let plot = Rect::new(8 * cw, body.y + lh + 8, SCREEN_W - 8 * cw - 8, body.h - 2 * lh - 16);
        let y_of = |v: f64| plot.y + ((hi - v) / span * f64::from(plot.h - 1)).round() as i16;
        let zero = y_of(0.0);
        pb.draw_vline(plot.x - 2, plot.y, plot.h, t.fg());
        pb.draw_hline(plot.x - 2, zero, plot.w + 2, t.fg());
        let mut b = [0; format::MAX_TEXT];
        for (v, y) in [(hi, plot.y), (lo, plot.bottom() as i16 - lh)] {
            let s = format::real(v, 6, &mut b);
            let (s, _) = ui::fit(s, 7);
            ui::text(pb, ui, 2, y, s, t.dim(), None);
        }
        let slot = (plot.w / n as i16).max(2);
        let bar = (slot * 2 / 3).max(1);
        for k in 0..n {
            let x = plot.x + k as i16 * slot + (slot - bar) / 2;
            let y = y_of(vals[k]);
            let (top, h) = if y < zero { (y, zero - y) } else { (zero + 1, y - zero) };
            let r = Rect::new(x, top, bar, h.max(1));
            if t.mono {
                pb.draw_border(r, 1, t.fg());
                for yy in (r.y..r.bottom() as i16).step_by(3) {
                    pb.draw_hline(r.x, yy, r.w, t.fg());
                }
            } else {
                pb.fill_rect(r, t.series[k % 2]);
            }
            if slot >= 3 * cw {
                let label = Buf::<4>::format(format_args!("{}", rows[k] + 1));
                ui::text(pb, ui, x, plot.bottom() as i16 + 2, label.as_str(), t.dim(), None);
            }
        }
    }
}

impl Sheet {
    fn key_mode(&mut self, key: Key, sys: &mut dyn System, ui: &Ctx<'_>) -> Effect {
        match &mut self.mode {
            Mode::Grid => return self.grid_key(key, sys, ui),
            Mode::Menu => match key {
                Key::Esc => self.mode = Mode::Grid,
                Key::Enter => {
                    self.mode = Mode::Grid;
                    match MENU[self.menu.sel] {
                        S::Save => self.save(sys, false),
                        S::SaveAs => self.ask_name(),
                        S::Graph => self.open_graph(),
                        S::Clear => {
                            self.mode = Mode::Confirm(MessageBox::new(S::Clear.get(self.lang), S::EraseQ.get(self.lang), Buttons::YesNo), Pending::Erase);
                        }
                        _ => return self.quit(),
                    }
                }
                k => {
                    if !self.menu.key(k, MENU.len()) {
                        return Effect::None;
                    }
                }
            },
            Mode::Prompt => match key {
                Key::Esc => self.mode = Mode::Grid,
                Key::Enter => {
                    let path = Buf::<PATH_MAX>::from(self.field.text().trim());
                    self.mode = Mode::Grid;
                    if !path.as_str().starts_with('/') || path.as_str().ends_with('/') {
                        self.message(S::Failed.get(self.lang), status::name(status::INVALID), true);
                    } else if path.as_str() != self.path.as_str() && sys.stat(path.as_str()).is_ok() {
                        self.target = path;
                        let msg = Buf::<200>::format(format_args!("{} {}", path.as_str(), S::Overwrite.get(self.lang)));
                        self.mode = Mode::Confirm(MessageBox::new(S::SaveAs.get(self.lang), msg.as_str(), Buttons::YesNo), Pending::Overwrite);
                    } else {
                        self.start_save(sys, path.as_str(), false);
                    }
                }
                k => {
                    if self.field.key(k) {
                        self.field.follow(36);
                    }
                }
            },
            Mode::Graph => {
                if matches!(key, Key::Esc | Key::Enter | Key::F(6)) {
                    self.mode = Mode::Grid;
                } else {
                    return Effect::None;
                }
            }
            Mode::Confirm(b, pending) => {
                let pending = *pending;
                match b.key(key) {
                    Some(Answer::Accept) => {
                        self.mode = Mode::Grid;
                        match pending {
                            Pending::Discard => return self.leave(),
                            Pending::Erase => {
                                self.clear_all();
                                self.modified = true;
                                self.cur = (0, 0);
                                self.left = 0;
                                self.top = 0;
                            }
                            Pending::Overwrite => {
                                let t = self.target;
                                self.start_save(sys, t.as_str(), false);
                            }
                        }
                    }
                    Some(Answer::Reject) => self.mode = Mode::Grid,
                    None => return Effect::None,
                }
            }
            Mode::Message(b) => {
                if b.key(key).is_some() {
                    self.mode = Mode::Grid;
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
