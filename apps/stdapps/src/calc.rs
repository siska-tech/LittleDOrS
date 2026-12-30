//! Calculator: Standard / Scientific / Graphing / Programmer.
//!
//! Replaces the Littwren demo calculator (integer four-function buttons)
//! for daily use; that LWC stays available as a Littwren sample. All modes
//! share one expression line on the SDK `text::Editor`; real modes evaluate
//! with LittleMath (`f64`), Programmer with its integer evaluator. Errors are
//! shown as errors with the failing position, never as a number.
use crate::graph::{Graph, View};
use crate::strings;
use crate::text::Buf;
use crate::ui::{self, Ctx, Key, Lang, LineEdit, ListState, SCREEN_W, touches};
use crate::{App, Effect, System};
use littledors_gui::render::{PixelBuffer, Rect};
use littledors_gui::widget::WidgetKind;
use littlemath::compile::{ANS, MEM};
use littlemath::integer::{self, Base, Word};
use littlemath::{Angle, MathError, Vars, compile, eval, format};

pub const HISTORY: usize = 12;

strings! {
    pub enum S {
        Title => ["Calculator", "電卓", "Máy tính"],
        Standard => ["Standard", "標準", "Cơ bản"],
        Scientific => ["Scientific", "関数", "Khoa học"],
        Graphing => ["Graphing", "グラフ", "Đồ thị"],
        Programmer => ["Programmer", "プログラマ", "Lập trình"],
        Mode => ["Mode", "モード", "Chế độ"],
        Angle => ["DEG/RAD", "角度", "Độ/Rad"],
        Recall => ["History", "履歴", "Lịch sử"],
        Memory => ["M+ M- MR", "メモリ", "Bộ nhớ"],
        Word => ["Word", "語長", "Độ dài"],
        BaseKey => ["Base", "基数", "Cơ số"],
        Signed => ["Signed", "符号付き", "Có dấu"],
        Unsigned => ["Unsigned", "符号なし", "Không dấu"],
        Overflow => ["overflow, wrapped", "桁あふれ（折返し）", "tràn số, quay vòng"],
        Error => ["Error", "エラー", "Lỗi"],
        At => ["at", "位置", "tại"],
        // APP-9: the cause of a LittleMath error, per language.
        ESyntax => ["syntax", "構文の誤り", "sai cú pháp"],
        EName => ["unknown name", "未知の名前", "tên không rõ"],
        EArity => ["argument count", "引数の数", "số đối số"],
        ELong => ["too long", "長すぎる", "quá dài"],
        EDeep => ["nested too deep", "入れ子が深すぎる", "lồng quá sâu"],
        EComplex => ["too complex", "複雑すぎる", "quá phức tạp"],
        EDomain => ["domain", "定義域外", "ngoài miền"],
        EDivZero => ["division by 0", "0 で除算", "chia cho 0"],
        EOverflow => ["overflow", "桁あふれ", "tràn số"],
        EUndefined => ["undefined", "未定義", "không xác định"],
        EBudget => ["limit reached", "計算上限", "quá giới hạn"],
        Quit => ["Quit", "終了", "Thoát"],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Standard,
    Scientific,
    Graphing,
    Programmer,
}

const MODES: [Mode; 4] = [Mode::Standard, Mode::Scientific, Mode::Graphing, Mode::Programmer];

impl Mode {
    fn label(self) -> S {
        match self {
            Self::Standard => S::Standard,
            Self::Scientific => S::Scientific,
            Self::Graphing => S::Graphing,
            Self::Programmer => S::Programmer,
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    expr: Buf<64>,
    result: Buf<48>,
    error: bool,
}

impl Entry {
    const EMPTY: Self = Self { expr: Buf::new(), result: Buf::new(), error: false };
}

pub struct Calc {
    pub mode: Mode,
    pub line: LineEdit<128>,
    history: [Entry; HISTORY],
    count: usize,
    recall: Option<usize>,
    pub ans: f64,
    pub memory: f64,
    pub angle: Angle,
    pub word: Word,
    pub base: Base,
    int_ans: u64,
    menu: Option<ListState>,
    pub graph: Graph,
}

impl Default for Calc {
    fn default() -> Self {
        Self::new()
    }
}

/// Error text: code and 1-based column where available.
/// Localized cause of a LittleMath error (shared with graphing).
pub fn cause(e: MathError, l: Lang) -> &'static str {
    match e {
        MathError::Syntax(_) => S::ESyntax,
        MathError::UnknownName(_) => S::EName,
        MathError::Arity(_) => S::EArity,
        MathError::TooLong => S::ELong,
        MathError::TooDeep => S::EDeep,
        MathError::TooComplex => S::EComplex,
        MathError::Domain => S::EDomain,
        MathError::DivZero => S::EDivZero,
        MathError::Overflow => S::EOverflow,
        MathError::Undefined => S::EUndefined,
        MathError::Budget => S::EBudget,
    }
    .get(l)
}

fn error_text(e: MathError, l: Lang) -> Buf<48> {
    match e.position() {
        Some(p) => Buf::format(format_args!("{}: {} ({} {})", S::Error.get(l), cause(e, l), S::At.get(l), p + 1)),
        None => Buf::format(format_args!("{}: {}", S::Error.get(l), cause(e, l))),
    }
}

impl Calc {
    /// Constant: a XAP static holds the calculator in place. The graph
    /// examples are compiled in `start`.
    pub const fn new() -> Self {
        Self {
            mode: Mode::Scientific,
            line: LineEdit::new(),
            history: [Entry::EMPTY; HISTORY],
            count: 0,
            recall: None,
            ans: 0.0,
            memory: 0.0,
            angle: Angle::Rad,
            word: Word { bits: 32, signed: true },
            base: Base::Dec,
            int_ans: 0,
            menu: None,
            graph: Graph::blank(),
        }
    }

    pub fn last(&self) -> Option<(&str, &str, bool)> {
        self.entry(0).map(|e| (e.expr.as_str(), e.result.as_str(), e.error))
    }

    /// `back` = 0 is the newest entry.
    fn entry(&self, back: usize) -> Option<&Entry> {
        (back < self.count.min(HISTORY)).then(|| &self.history[(self.count - 1 - back) % HISTORY])
    }

    fn push(&mut self, expr: &str, result: &str, error: bool) {
        self.history[self.count % HISTORY] = Entry { expr: Buf::from(expr), result: Buf::from(result), error };
        self.count += 1;
    }

    fn vars(&self) -> Vars<f64> {
        Vars::new().with(ANS, self.ans).with(MEM, self.memory)
    }

    /// Evaluate the line as a real expression.
    fn real(&self, src: &str) -> Result<f64, MathError> {
        compile(src).and_then(|p| eval(&p, &self.vars(), self.angle))
    }

    /// Evaluate the line, record it, and clear the line. A bare operator
    /// prefix continues from `ans` (`+3` means `ans+3`).
    pub fn enter(&mut self, l: Lang) {
        let text = Buf::<128>::from(self.line.text().trim());
        if text.is_empty() {
            return;
        }
        let mut src = Buf::<136>::new();
        let continues = matches!(text.as_str().as_bytes()[0], b'+' | b'*' | b'/' | b'^' | b'%') && self.count > 0;
        if continues {
            src.push("ans");
        }
        src.push(text.as_str());
        if self.mode == Mode::Programmer {
            match integer::eval(src.as_str(), self.word, self.base, self.int_ans) {
                Ok(out) => {
                    self.int_ans = out.raw;
                    let mut b = [0; 96];
                    let s = integer::format(out.raw, self.word, self.base, &mut b);
                    let mut r = Buf::<48>::from(s);
                    if out.overflow {
                        r.push(" !");
                    }
                    self.push(src.as_str(), r.as_str(), false);
                    if out.overflow {
                        self.push("", S::Overflow.get(l), true);
                    }
                }
                Err(e) => self.push(src.as_str(), error_text(e, l).as_str(), true),
            }
        } else {
            match self.real(src.as_str()) {
                Ok(v) => {
                    self.ans = v;
                    let mut b = [0; format::MAX_TEXT];
                    let digits = if self.mode == Mode::Standard { 10 } else { 12 };
                    let s = format::real(v, digits, &mut b);
                    let r = Buf::<48>::from(s);
                    self.push(src.as_str(), r.as_str(), false);
                }
                Err(e) => {
                    self.push(src.as_str(), error_text(e, l).as_str(), true);
                    // Keep the text so the user can fix it in place.
                    self.line.set(text.as_str());
                    self.recall = None;
                    return;
                }
            }
        }
        self.line.clear();
        self.recall = None;
    }

    fn memory_op(&mut self, op: char, l: Lang) {
        let src = Buf::<128>::from(self.line.text().trim());
        let value = if src.is_empty() { Ok(self.ans) } else { self.real(src.as_str()) };
        match (op, value) {
            ('m', Ok(v)) => self.memory += v,
            ('n', Ok(v)) => self.memory -= v,
            ('r', _) => {
                let mut b = [0; format::MAX_TEXT];
                let s = Buf::<32>::from(format::real(self.memory, 15, &mut b));
                self.line.insert(s.as_str());
            }
            ('k', _) => self.memory = 0.0,
            (_, Err(e)) => self.push(src.as_str(), error_text(e, l).as_str(), true),
            _ => {}
        }
    }

    fn cycle_base(&mut self) {
        self.base = match self.base {
            Base::Dec => Base::Hex,
            Base::Hex => Base::Bin,
            Base::Bin => Base::Oct,
            Base::Oct => Base::Dec,
        };
    }

    fn cycle_word(&mut self) {
        self.word.bits = match self.word.bits {
            8 => 16,
            16 => 32,
            32 => 64,
            _ => 8,
        };
    }

    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.recall = None;
        if m == Mode::Graphing {
            self.graph.angle = self.angle;
            self.graph.view = View::Edit;
        }
    }

    fn key_mode_menu(&mut self, key: Key) -> bool {
        let Some(mut menu) = self.menu else { return false };
        match key {
            Key::Enter => {
                self.menu = None;
                self.set_mode(MODES[menu.sel]);
            }
            Key::Char(c @ '1'..='4') => {
                self.menu = None;
                self.set_mode(MODES[c as usize - '1' as usize]);
            }
            Key::Esc | Key::F(10) => self.menu = None,
            k => {
                menu.key(k, MODES.len());
                self.menu = Some(menu);
            }
        }
        true
    }

    /// The input field and the strip around it, down to the softkey bar.
    fn field_rects(ctx: &Ctx<'_>) -> (Rect, Rect) {
        let (lh, body) = (ctx.line_h(), ctx.body());
        let field = Rect::new(4, body.bottom() as i16 - lh - 10, SCREEN_W - 8, lh + 6);
        (field, Rect::new(0, field.y - 2, SCREEN_W, body.bottom() as i16 - (field.y - 2)))
    }

    fn paint_calc(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>) {
        let (t, lh, l) = (ctx.theme, ctx.line_h(), ctx.lang);
        let body = ctx.body();
        let (field, strip) = Self::field_rects(ctx);
        let hist = Rect::new(0, body.y, SCREEN_W, field.y - body.y - 2);
        if touches(band, hist) {
            pb.fill_rect(hist.intersect(band), t.bg());
            // Newest at the bottom, each entry on two lines (expr, = result).
            let mut y = hist.bottom() as i16 - 2 * lh - 2;
            let mut back = 0;
            while y >= hist.y {
                let Some(e) = self.entry(back) else { break };
                let selected = self.recall == Some(back);
                let row = Rect::new(0, y, SCREEN_W, 2 * lh);
                if !touches(band, row) {
                    // Outside this band: nothing to draw (APP-9, long lines).
                    y -= 2 * lh + 2;
                    back += 1;
                    continue;
                }
                if selected {
                    if t.mono {
                        pb.draw_border(row, 1, t.fg());
                    } else {
                        pb.fill_rect(row, ui::Theme::LIGHT.grid());
                    }
                }
                if !e.expr.is_empty() {
                    let (s, _) = ui::fit(e.expr.as_str(), (SCREEN_W - 8) / ctx.cell_w());
                    ui::text(pb, ctx, 4, y, s, t.dim(), None);
                }
                let mut r = Buf::<56>::new();
                if !e.error {
                    r.push("= ");
                }
                r.push(e.result.as_str());
                let w = ctx.width(r.as_str());
                ui::text(pb, ctx, (SCREEN_W - 4 - w).max(4), y + lh, r.as_str(), if e.error { t.error() } else { t.fg() }, None);
                y -= 2 * lh + 2;
                back += 1;
            }
        }
        // Everything from the history to the softkey bar belongs to the
        // field strip: test the strip, not the field, so a band below the
        // field still paints the rows above the softkey bar.
        if touches(band, strip) {
            pb.fill_rect(strip.intersect(band), t.bg());
        }
        self.line.paint(pb, band, ctx, field, self.menu.is_none());
        if self.mode == Mode::Programmer {
            self.paint_programmer(pb, band, ctx, Rect::new(0, body.y, SCREEN_W, 3 * lh + 6));
        }
        let _ = l;
    }

    fn paint_programmer(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>, r: Rect) {
        if !touches(band, r) {
            return;
        }
        let t = ctx.theme;
        pb.fill_rect(r.intersect(band), t.bg());
        let mut y = r.y + 2;
        for (name, base) in [("HEX", Base::Hex), ("DEC", Base::Dec), ("BIN", Base::Bin)] {
            let mut b = [0; 96];
            let s = integer::format(self.int_ans, self.word, base, &mut b);
            let (s, _) = ui::fit(s, (SCREEN_W - 44) / ctx.cell_w());
            let c = if base == self.base { t.accent() } else { t.dim() };
            ui::text(pb, ctx, 4, y, name, c, None);
            ui::text(pb, ctx, 40, y, s, t.fg(), None);
            y += ctx.line_h();
        }
        pb.draw_hline(0, r.bottom() as i16 - 1, SCREEN_W, t.dim());
    }

    fn status_text(&self, l: Lang) -> (Buf<64>, Buf<40>) {
        let left = Buf::format(format_args!("{} · {}", S::Title.get(l), self.mode.label().get(l)));
        let right = match self.mode {
            Mode::Programmer => {
                let base = match self.base {
                    Base::Bin => "BIN",
                    Base::Oct => "OCT",
                    Base::Dec => "DEC",
                    Base::Hex => "HEX",
                };
                let sign = if self.word.signed { "S" } else { "U" };
                Buf::format(format_args!("{base} {}{sign}", self.word.bits))
            }
            _ => {
                let angle = if self.angle == Angle::Deg { "DEG" } else { "RAD" };
                if self.memory != 0.0 { Buf::format(format_args!("M {angle}")) } else { Buf::from(angle) }
            }
        };
        (left, right)
    }

    fn hints(&self, l: Lang) -> [(&'static str, &'static str); 4] {
        match self.mode {
            Mode::Graphing => self.graph.hints(l),
            Mode::Programmer => [("^B", S::BaseKey.get(l)), ("^W", S::Word.get(l)), ("^U", S::Signed.get(l)), ("F10", S::Mode.get(l))],
            Mode::Scientific => [("^D", S::Angle.get(l)), ("↑", S::Recall.get(l)), ("^M", S::Memory.get(l)), ("F10", S::Mode.get(l))],
            Mode::Standard => [("↑", S::Recall.get(l)), ("^M", S::Memory.get(l)), ("Esc", S::Quit.get(l)), ("F10", S::Mode.get(l))],
        }
    }
}

// APP-7: arms that are not on the Enter -> parser path stay out of line, so
// their locals do not enlarge `App::key`'s frame under the deepest
// (LittleMath recursion) chain. Behaviour is unchanged.
impl Calc {
    #[inline(never)]
    fn key_graph(&mut self, key: Key, ctx: &Ctx<'_>) -> Effect {
        if self.graph.key(key, ctx) { Effect::Repaint } else { Effect::None }
    }

    #[inline(never)]
    fn edit_recalled(&mut self, back: usize) {
        // Recalled entry: bring its expression back for editing.
        if let Some(e) = self.entry(back) {
            let expr = e.expr;
            self.line.set(expr.as_str());
        }
        self.recall = None;
    }

    #[inline(never)]
    fn key_line(&mut self, k: Key, ctx: &Ctx<'_>) -> Effect {
        if !self.line.key(k) {
            return Effect::None;
        }
        let recalled = self.recall.take().is_some();
        self.line.follow((SCREEN_W - 14) / ctx.cell_w());
        // APP-9: an edit changes only the field (status, softkeys and the
        // programmer pane do not depend on it), unless a highlighted
        // history row must be cleared.
        if recalled {
            return Effect::Repaint;
        }
        let mut d = crate::Damage::new();
        d.push(Self::field_rects(ctx).1);
        Effect::Damage(d)
    }
}

impl App for Calc {
    fn start(&mut self, _sys: &mut dyn System) -> Effect {
        self.graph.install_defaults();
        Effect::Repaint
    }

    fn key(&mut self, key: Key, _sys: &mut dyn System, ctx: &Ctx<'_>) -> Effect {
        let l = ctx.lang;
        if self.key_mode_menu(key) {
            return Effect::Repaint;
        }
        if key == Key::F(10) || key == Key::Ctrl('o') {
            self.menu = Some(ListState { len: MODES.len(), sel: MODES.iter().position(|m| *m == self.mode).unwrap_or(0), top: 0 });
            return Effect::Repaint;
        }
        if key == Key::Ctrl('d') {
            self.angle = if self.angle == Angle::Rad { Angle::Deg } else { Angle::Rad };
            self.graph.angle = self.angle;
            if self.mode == Mode::Graphing {
                self.graph.refresh();
            }
            return Effect::Repaint;
        }
        if self.mode == Mode::Graphing {
            if key == Key::Esc && self.graph.view == View::Edit && !self.graph.editing() {
                return Effect::Exit;
            }
            return self.key_graph(key, ctx);
        }
        match key {
            Key::Enter => {
                if let Some(back) = self.recall {
                    self.edit_recalled(back);
                } else {
                    self.enter(l);
                }
            }
            Key::Esc => {
                if self.recall.is_some() {
                    self.recall = None;
                } else if self.line.text().is_empty() {
                    return Effect::Exit;
                } else {
                    self.line.clear();
                }
            }
            Key::Up => {
                let n = self.count.min(HISTORY);
                if n > 0 {
                    self.recall = Some(self.recall.map_or(0, |b| (b + 1).min(n - 1)));
                }
            }
            Key::Down => self.recall = self.recall.and_then(|b| b.checked_sub(1)),
            Key::Ctrl(c @ ('m' | 'n' | 'r' | 'k')) => self.memory_op(c, l),
            Key::Ctrl('b') if self.mode == Mode::Programmer => self.cycle_base(),
            Key::Ctrl('w') if self.mode == Mode::Programmer => self.cycle_word(),
            Key::Ctrl('u') if self.mode == Mode::Programmer => self.word.signed = !self.word.signed,
            k => return self.key_line(k, ctx),
        }
        Effect::Repaint
    }

    fn tick(&mut self, _sys: &mut dyn System, ctx: &Ctx<'_>) -> Effect {
        if self.mode == Mode::Graphing && self.graph.tick(ctx) { Effect::Repaint } else { Effect::None }
    }

    fn busy(&self) -> bool {
        self.mode == Mode::Graphing && self.graph.busy()
    }

    fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ctx: &Ctx<'_>) {
        let l = ctx.lang;
        let (left, right) = self.status_text(l);
        ui::status_bar(pb, band, ctx, left.as_str(), right.as_str());
        if self.mode == Mode::Graphing {
            // Graph view tabs in the strip above the plot.
            let body = ctx.body();
            let strip = Rect::new(0, body.y, SCREEN_W, ctx.line_h() + 4);
            if touches(band, strip) {
                pb.fill_rect(strip.intersect(band), ctx.theme.bg());
                let tabs = self.graph.tabs(l);
                let mut x = 2;
                for (label, active) in tabs {
                    let w = (ui::columns(label) + 2) * ctx.cell_w();
                    ui::button(pb, band, ctx, Rect::new(x, strip.y + 1, w, strip.h - 2), label, active);
                    x += w + 2;
                }
            }
            self.graph.paint(pb, band, ctx);
        } else {
            self.paint_calc(pb, band, ctx);
        }
        let hints = self.hints(l);
        ui::softkeys(pb, band, ctx, &hints);
        if let Some(menu) = self.menu {
            let lh = ctx.line_h();
            let r = Rect::new(SCREEN_W - 150, ctx.bar_h() + 4, 146, 5 * lh + 8);
            let mut rows = Buf::<256>::from(S::Mode.get(l));
            for (i, m) in MODES.iter().enumerate() {
                rows.push("\n");
                let _ = core::fmt::Write::write_fmt(&mut rows, format_args!("{} {}", i + 1, m.label().get(l)));
            }
            ui::widget(pb, band, ctx, WidgetKind::Menu, r, rows.as_str(), true, menu.sel as u8 + 1, 0);
        }
    }
}
