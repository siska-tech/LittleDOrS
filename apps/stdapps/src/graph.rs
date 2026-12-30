//! Graphing mode: Y= editor, plot, TRACE, TABLE, WINDOW, ZOOM, analysis.
//!
//! Sampling evaluates each enabled function once per screen column and
//! stores the pixel row (`i16`), not the value: 8 × 320 × 2 B. Sampling is
//! incremental ([`SAMPLES_PER_TICK`] evaluations per turn) and restarts
//! when the window or a function changes, so input stays responsive.
//! A segment between two columns is not drawn when the jump exceeds
//! [`JUMP_PX`] and the midpoint value is undefined or outside the two end
//! values: this removes the false vertical line across poles such as
//! `tan(x)` while keeping steep continuous curves connected.
use crate::text::Buf;
use littlemath::analysis::{self, Failure, Integrator, Limits};
use littlemath::compile::X;
use littlemath::Real as _;
use littlemath::{Angle, MathError, Program, Vars, compile, eval, format};
use crate::strings;
use crate::ui::{self, Ctx, Key, Lang, LineEdit, ListState, SCREEN_W, columns, touches};
use littledors_gui::render::{Color, PixelBuffer, Rect};

pub const FUNCS: usize = 8;
const W: usize = SCREEN_W as usize;
pub const SAMPLES_PER_TICK: usize = 48;
pub const JUMP_PX: i32 = 12;
const NONE: i16 = i16::MIN;
const TABLE_ROWS: usize = 14;
/// Integration evaluations per turn.
const INTEGRATE_PER_TICK: u32 = 96;

strings! {
    pub enum G {
        Yeq => ["Y=", "Y=", "Y="],
        Window => ["Window", "範囲", "Cửa sổ"],
        Zoom => ["Zoom", "拡縮", "Thu phóng"],
        Trace => ["Trace", "追跡", "Dò"],
        Graph => ["Graph", "グラフ", "Đồ thị"],
        Table => ["Table", "数表", "Bảng"],
        Calc => ["Calc", "解析", "Tính"],
        Zero => ["Zero", "零点", "Nghiệm"],
        Minimum => ["Minimum", "極小", "Cực tiểu"],
        Maximum => ["Maximum", "極大", "Cực đại"],
        Intersect => ["Intersect", "交点", "Giao điểm"],
        Derivative => ["dy/dx", "微分係数", "Đạo hàm"],
        Integral => ["∫f(x)dx", "定積分", "Tích phân"],
        Value => ["Value", "値", "Giá trị"],
        LeftBound => ["Left bound? Move, Enter", "左端? 移動してEnter", "Cận trái? Di chuyển, Enter"],
        RightBound => ["Right bound? Move, Enter", "右端? 移動してEnter", "Cận phải? Di chuyển, Enter"],
        Point => ["Point? Move, Enter", "位置? 移動してEnter", "Điểm? Di chuyển, Enter"],
        NoSign => ["No sign change: try Min/Max", "符号変化なし (接点は最小/最大で)", "Không đổi dấu: thử Min/Max"],
        Pole => ["Discontinuity, not a solution", "不連続点のため解ではありません", "Điểm gián đoạn, không phải nghiệm"],
        Boundary => ["Extremum at range edge", "端点で最大/最小（極値ではない）", "Cực trị ở biên"],
        Undefined => ["Undefined in range", "範囲内で未定義", "Không xác định trong khoảng"],
        NoConverge => ["Did not converge", "収束しませんでした", "Không hội tụ"],
        Budget => ["Evaluation limit reached", "評価回数の上限", "Vượt giới hạn tính"],
        BadRange => ["Invalid range", "範囲が不正です", "Khoảng không hợp lệ"],
        NeedTwo => ["Needs two functions", "関数が2つ必要です", "Cần hai hàm"],
        Sampling => ["Drawing", "描画中", "Đang vẽ"],
        Integrating => ["Integrating", "積分中", "Đang tích phân"],
        Empty => ["(empty)", "（未定義）", "(trống)"],
        Edit => ["Edit", "編集", "Sửa"],
        Toggle => ["On/Off", "表示切替", "Bật/Tắt"],
        ZStandard => ["Standard", "標準", "Chuẩn"],
        ZTrig => ["Trig", "三角関数", "Lượng giác"],
        ZFit => ["Fit Y", "Y自動", "Tự động Y"],
        ZIn => ["Zoom in", "拡大", "Phóng to"],
        ZOut => ["Zoom out", "縮小", "Thu nhỏ"],
        ZSquare => ["Square", "等倍", "Vuông"],
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub xmin: f64,
    pub xmax: f64,
    pub ymin: f64,
    pub ymax: f64,
    pub xscl: f64,
    pub yscl: f64,
}

impl Window {
    pub const STANDARD: Self = Self { xmin: -10.0, xmax: 10.0, ymin: -10.0, ymax: 10.0, xscl: 1.0, yscl: 1.0 };
    pub const TRIG: Self = Self {
        xmin: -2.0 * core::f64::consts::PI,
        xmax: 2.0 * core::f64::consts::PI,
        ymin: -4.0,
        ymax: 4.0,
        xscl: core::f64::consts::FRAC_PI_2,
        yscl: 1.0,
    };

    fn valid(&self) -> bool {
        let finite = [self.xmin, self.xmax, self.ymin, self.ymax, self.xscl, self.yscl].iter().all(|v| v.is_finite());
        finite && self.xmin < self.xmax && self.ymin < self.ymax && self.xscl > 0.0 && self.yscl > 0.0
            && (self.xmax - self.xmin) > 1e-12 * self.xmax.abs().max(1.0)
            && (self.ymax - self.ymin) > 1e-12 * self.ymax.abs().max(1.0)
    }
}

pub struct Func {
    pub src: Buf<64>,
    prog: Program,
    pub enabled: bool,
    pub error: Option<MathError>,
}

impl Func {
    const EMPTY: Self = Self { src: Buf::new(), prog: Program::EMPTY, enabled: false, error: None };

    fn set(&mut self, src: &str) {
        self.src = Buf::from(src.trim());
        if self.src.is_empty() {
            self.prog = Program::EMPTY;
            self.error = None;
            self.enabled = false;
            return;
        }
        match compile(self.src.as_str()) {
            Ok(p) => {
                self.prog = p;
                self.error = None;
                self.enabled = true;
            }
            Err(e) => {
                self.prog = Program::EMPTY;
                self.error = Some(e);
                self.enabled = false;
            }
        }
    }

    fn live(&self) -> bool {
        self.enabled && !self.prog.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Edit,
    Plot,
    Table,
    Window,
    Zoom,
    Calc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Zero,
    Minimum,
    Maximum,
    Intersect,
    Derivative,
    Integral,
    Value,
}

const METHODS: [Method; 7] = [
    Method::Zero, Method::Minimum, Method::Maximum, Method::Intersect,
    Method::Derivative, Method::Integral, Method::Value,
];

impl Method {
    fn label(self) -> G {
        match self {
            Self::Zero => G::Zero,
            Self::Minimum => G::Minimum,
            Self::Maximum => G::Maximum,
            Self::Intersect => G::Intersect,
            Self::Derivative => G::Derivative,
            Self::Integral => G::Integral,
            Self::Value => G::Value,
        }
    }

    fn needs_range(self) -> bool {
        !matches!(self, Self::Derivative | Self::Value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Left,
    Right(usize),
    Integrating(usize, usize),
}

const ZOOMS: [G; 6] = [G::ZIn, G::ZOut, G::ZStandard, G::ZTrig, G::ZFit, G::ZSquare];

pub struct Graph {
    pub funcs: [Func; FUNCS],
    pub window: Window,
    pub angle: Angle,
    pub view: View,
    rows: [[i16; W]; FUNCS],
    breaks: [[u32; W / 32]; FUNCS],
    sample_at: usize,
    pub sampling: bool,
    fit_pending: bool,
    fit: Option<(f64, f64)>,
    list: ListState,
    editing: bool,
    field: LineEdit<64>,
    trace: Option<(usize, usize)>,
    analysis: Option<(Method, Stage)>,
    integrator: Option<Integrator>,
    marker: Option<(f64, f64)>,
    shade: Option<(usize, usize, usize)>,
    pub message: Buf<96>,
    message_error: bool,
    menu: ListState,
    win_fields: [LineEdit<24>; 6],
    win_focus: usize,
    table_x0: f64,
    table_dx: f64,
    table_first: usize,
    table: [[Option<f64>; 4]; TABLE_ROWS],
    table_sel: usize,
}

fn x_at(w: &Window, col: usize) -> f64 {
    w.xmin + (w.xmax - w.xmin) * col as f64 / (W - 1) as f64
}

/// Tick spacing for an axis of `span` units over `px` pixels: `scl` while
/// its ticks stay at least `min_px` apart, otherwise `scl` times the
/// smallest 1-2-5×10ⁿ multiple that does, so ticks always fall on
/// multiples of the user's scale.
pub fn tick_step(span: f64, scl: f64, px: f64, min_px: f64) -> f64 {
    let need = span * min_px / (px * scl);
    if !(need > 1.0) {
        return scl;
    }
    let mag = libm::pow(10.0, libm::floor(libm::log10(need)));
    let m = need / mag;
    scl * mag * if m <= 1.0 { 1.0 } else if m <= 2.0 { 2.0 } else if m <= 5.0 { 5.0 } else { 10.0 }
}

/// Visit every multiple of `step` in `[lo, hi]`, at most [`MAX_TICKS`]
/// times, so a degenerate step can never hang the paint.
pub fn each_tick(lo: f64, hi: f64, step: f64, mut f: impl FnMut(f64)) {
    if !(step.is_finite() && step > 0.0) {
        return;
    }
    let mut k = libm::ceil(lo / step);
    for _ in 0..MAX_TICKS {
        let v = k * step;
        if !(v <= hi) {
            break;
        }
        f(v);
        k += 1.0;
    }
}

const MAX_TICKS: usize = 400;

/// Labels at `step` are distinct with 6 significant digits only while the
/// step is not lost against the magnitude of the values (extreme zoom far
/// from the origin): otherwise no label is drawn rather than wrong ones.
pub fn labelable(lo: f64, hi: f64, step: f64) -> bool {
    step.is_finite() && step >= lo.abs().max(hi.abs()) * 1e-5
}

impl Graph {
    pub fn new() -> Self {
        let mut g = Self::blank();
        g.install_defaults();
        g
    }

    /// The two example functions, unless the user already has some.
    pub fn install_defaults(&mut self) {
        if self.funcs.iter().all(|f| f.src.is_empty()) {
            self.funcs[0].set("sin(x)");
            self.funcs[1].set("x^2/4-2");
        }
    }

    /// Constant initial state (no compilation): lets a XAP static hold the
    /// app in place instead of building it on the 8 KiB process stack.
    pub const fn blank() -> Self {
        Self {
            funcs: [Func::EMPTY, Func::EMPTY, Func::EMPTY, Func::EMPTY, Func::EMPTY, Func::EMPTY, Func::EMPTY, Func::EMPTY],
            window: Window::STANDARD,
            angle: Angle::Rad,
            view: View::Edit,
            rows: [[NONE; W]; FUNCS],
            breaks: [[0; W / 32]; FUNCS],
            sample_at: 0,
            sampling: false,
            fit_pending: false,
            fit: None,
            list: ListState { len: FUNCS, sel: 0, top: 0 },
            editing: false,
            field: LineEdit::new(),
            trace: None,
            analysis: None,
            integrator: None,
            marker: None,
            shade: None,
            message: Buf::new(),
            message_error: false,
            menu: ListState { len: METHODS.len(), sel: 0, top: 0 },
            win_fields: [LineEdit::new(), LineEdit::new(), LineEdit::new(), LineEdit::new(), LineEdit::new(), LineEdit::new()],
            win_focus: 0,
            table_x0: 0.0,
            table_dx: 1.0,
            table_first: 0,
            table: [[None; 4]; TABLE_ROWS],
            table_sel: 0,
        }
    }

    pub fn plot_rect(ui: &Ctx<'_>) -> Rect {
        let body = ui.body();
        let top = body.y + ui.line_h() + 4;
        let bottom = body.bottom() as i16 - ui.line_h() - 2;
        Rect::new(0, top, SCREEN_W, bottom - top)
    }

    fn info_rect(ui: &Ctx<'_>) -> Rect {
        let p = Self::plot_rect(ui);
        Rect::new(0, p.bottom() as i16, p.w, ui.line_h() + 2)
    }

    fn eval(&self, f: usize, x: f64) -> Result<f64, MathError> {
        eval(&self.funcs[f].prog, &Vars::new().with(X, x), self.angle)
    }

    fn resample(&mut self) {
        self.sample_at = 0;
        self.sampling = true;
        self.fit = None;
        self.marker = None;
        self.shade = None;
    }

    fn y_to_row(&self, plot_h: i16, y: f64) -> i16 {
        let w = &self.window;
        let t = (w.ymax - y) / (w.ymax - w.ymin) * f64::from(plot_h - 1);
        t.clamp(-4000.0, 4000.0) as i16
    }

    /// Evaluate up to `budget` samples. Returns true when sampling finished.
    pub fn sample(&mut self, plot_h: i16, budget: usize) -> bool {
        let mut left = budget;
        while self.sampling && left > 0 {
            let f = self.sample_at / W;
            let col = self.sample_at % W;
            if f >= FUNCS {
                self.sampling = false;
                if self.fit_pending {
                    self.fit_pending = false;
                    if let Some((lo, hi)) = self.fit {
                        let pad = ((hi - lo) * 0.05).max(1e-9 * hi.abs().max(1.0)).max(if hi == lo { 1.0 } else { 0.0 });
                        self.window.ymin = lo - pad;
                        self.window.ymax = hi + pad;
                        self.resample();
                        continue;
                    }
                }
                break;
            }
            if !self.funcs[f].live() {
                self.sample_at = (f + 1) * W;
                continue;
            }
            let x = x_at(&self.window, col);
            let value = self.eval(f, x).ok();
            self.rows[f][col] = value.map_or(NONE, |y| self.y_to_row(plot_h, y));
            let bit = 1u32 << (col % 32);
            self.breaks[f][col / 32] &= !bit;
            if col > 0 {
                let (r0, r1) = (self.rows[f][col - 1], self.rows[f][col]);
                if r0 != NONE && r1 != NONE && (i32::from(r1) - i32::from(r0)).abs() > JUMP_PX {
                    let mid = self.eval(f, 0.5 * (x_at(&self.window, col - 1) + x)).ok();
                    let (lo, hi) = (r0.min(r1), r0.max(r1));
                    let connected = mid.is_some_and(|y| {
                        let r = self.y_to_row(plot_h, y);
                        r >= lo && r <= hi
                    });
                    if !connected {
                        self.breaks[f][col / 32] |= bit;
                    }
                    left = left.saturating_sub(1);
                }
            }
            if let Some(y) = value {
                let edge = col > 0 && self.breaks[f][col / 32] & bit != 0;
                if !edge && y.abs() < 1e12 {
                    self.fit = Some(self.fit.map_or((y, y), |(lo, hi)| (lo.min(y), hi.max(y))));
                }
            }
            self.sample_at += 1;
            left = left.saturating_sub(1);
        }
        !self.sampling
    }

    fn set_message(&mut self, text: &str, error: bool) {
        self.message = Buf::from(text);
        self.message_error = error;
    }

    fn failure(&mut self, ui: &Ctx<'_>, f: Failure) {
        let l = ui.lang;
        let text = match f {
            Failure::NoSignChange => G::NoSign,
            Failure::Discontinuous => G::Pole,
            Failure::Boundary => G::Boundary,
            Failure::Undefined => G::Undefined,
            Failure::NotConverged => G::NoConverge,
            Failure::Budget => G::Budget,
            Failure::Interval => G::BadRange,
        };
        self.set_message(text.get(l), true);
    }

    fn live_funcs(&self) -> impl Iterator<Item = usize> + '_ {
        (0..FUNCS).filter(|&f| self.funcs[f].live())
    }

    fn start_trace(&mut self) {
        if self.trace.is_none() {
            let first = self.live_funcs().next();
            if let Some(f) = first {
                self.trace = Some((f, W / 2));
            }
        }
    }

    /// Traced function and screen column, if tracing.
    pub fn trace_point(&self) -> Option<(usize, usize)> {
        self.trace
    }

    fn trace_x(&self) -> Option<f64> {
        self.trace.map(|(_, col)| x_at(&self.window, col))
    }

    fn zoom(&mut self, factor: f64) {
        let w = &mut self.window;
        let (cx, cy) = match self.trace {
            Some((_, col)) => (x_at(w, col), (w.ymin + w.ymax) / 2.0),
            None => ((w.xmin + w.xmax) / 2.0, (w.ymin + w.ymax) / 2.0),
        };
        let (hx, hy) = ((w.xmax - w.xmin) * factor / 2.0, (w.ymax - w.ymin) * factor / 2.0);
        let next = Window { xmin: cx - hx, xmax: cx + hx, ymin: cy - hy, ymax: cy + hy, ..*w };
        if next.valid() {
            *w = next;
            if let Some((f, _)) = self.trace {
                self.trace = Some((f, W / 2));
            }
            self.resample();
        }
    }

    fn pan(&mut self, dx: f64, dy: f64) {
        let w = &mut self.window;
        let (sx, sy) = ((w.xmax - w.xmin) * dx, (w.ymax - w.ymin) * dy);
        let next = Window { xmin: w.xmin + sx, xmax: w.xmax + sx, ymin: w.ymin + sy, ymax: w.ymax + sy, ..*w };
        // Like zoom: a pan that would overflow or lose the span is refused.
        if next.valid() {
            *w = next;
            self.resample();
        }
    }

    fn apply_zoom(&mut self, which: G, ui: &Ctx<'_>) {
        match which {
            G::ZIn => self.zoom(0.5),
            G::ZOut => self.zoom(2.0),
            G::ZStandard => {
                self.window = Window::STANDARD;
                self.resample();
            }
            G::ZTrig => {
                self.window = Window::TRIG;
                self.resample();
            }
            G::ZFit => {
                self.fit_pending = true;
                self.resample();
            }
            _ => {
                // Square pixels: widen whichever axis is too narrow.
                let p = Self::plot_rect(ui);
                let w = &mut self.window;
                let ux = (w.xmax - w.xmin) / f64::from(p.w);
                let uy = (w.ymax - w.ymin) / f64::from(p.h);
                if ux > uy {
                    let c = (w.ymin + w.ymax) / 2.0;
                    let h = ux * f64::from(p.h) / 2.0;
                    (w.ymin, w.ymax) = (c - h, c + h);
                } else {
                    let c = (w.xmin + w.xmax) / 2.0;
                    let h = uy * f64::from(p.w) / 2.0;
                    (w.xmin, w.xmax) = (c - h, c + h);
                }
                self.resample();
            }
        }
        self.view = View::Plot;
    }

    fn open_window(&mut self) {
        let w = self.window;
        for (field, v) in self.win_fields.iter_mut().zip([w.xmin, w.xmax, w.xscl, w.ymin, w.ymax, w.yscl]) {
            let mut b = [0; format::MAX_TEXT];
            field.set(format::real(v, 10, &mut b));
        }
        self.win_focus = 0;
        self.view = View::Window;
    }

    fn apply_window(&mut self, ui: &Ctx<'_>) -> bool {
        let mut v = [0.0; 6];
        for (out, field) in v.iter_mut().zip(&self.win_fields) {
            match compile(field.text()).and_then(|p| eval(&p, &Vars::new(), self.angle)) {
                Ok(x) => *out = x,
                Err(_) => {
                    self.set_message(G::BadRange.get(ui.lang), true);
                    return false;
                }
            }
        }
        let next = Window { xmin: v[0], xmax: v[1], xscl: v[2], ymin: v[3], ymax: v[4], yscl: v[5] };
        if !next.valid() {
            self.set_message(G::BadRange.get(ui.lang), true);
            return false;
        }
        self.window = next;
        self.trace = None;
        self.resample();
        true
    }

    fn fill_table(&mut self) {
        let live: [Option<usize>; 3] = {
            let mut it = self.live_funcs().skip(self.table_first);
            [it.next(), it.next(), it.next()]
        };
        for row in 0..TABLE_ROWS {
            let x = self.table_x0 + self.table_dx * row as f64;
            self.table[row][0] = Some(x);
            for (k, f) in live.iter().enumerate() {
                self.table[row][k + 1] = f.and_then(|f| self.eval(f, x).ok());
            }
        }
    }

    fn table_funcs(&self) -> [Option<usize>; 3] {
        let mut it = self.live_funcs().skip(self.table_first);
        [it.next(), it.next(), it.next()]
    }

    fn compute(&mut self, method: Method, a: usize, b: usize, ui: &Ctx<'_>) {
        let Some((f, col)) = self.trace else { return };
        let (xa, xb) = (x_at(&self.window, a.min(b)), x_at(&self.window, a.max(b)));
        let limits = Limits::DEFAULT;
        let prog = &self.funcs[f].prog;
        let angle = self.angle;
        let mut func = |x: f64| eval(prog, &Vars::new().with(X, x), angle).ok();
        let mut buf = [0; format::MAX_TEXT];
        let mut buf2 = [0; format::MAX_TEXT];
        let l = ui.lang;
        let result = match method {
            Method::Zero => analysis::find_root(&mut func, xa, xb, limits).map(|p| (p.x, p.y, G::Zero)),
            Method::Minimum => analysis::find_extremum(&mut func, xa, xb, false, limits).map(|p| (p.x, p.y, G::Minimum)),
            Method::Maximum => analysis::find_extremum(&mut func, xa, xb, true, limits).map(|p| (p.x, p.y, G::Maximum)),
            Method::Intersect => {
                let Some(g) = self.live_funcs().find(|&g| g != f) else {
                    self.set_message(G::NeedTwo.get(l), true);
                    return;
                };
                let other = &self.funcs[g].prog;
                let mut diff = |x: f64| {
                    let v = Vars::new().with(X, x);
                    Some(eval(prog, &v, angle).ok()? - eval(other, &v, angle).ok()?)
                };
                analysis::find_root(&mut diff, xa, xb, limits)
                    .map(|p| (p.x, eval(prog, &Vars::new().with(X, p.x), angle).unwrap_or(f64::NAN), G::Intersect))
            }
            Method::Derivative => {
                let x = x_at(&self.window, col);
                analysis::derivative(&mut func, x).map(|d| (x, d, G::Derivative))
            }
            Method::Value => {
                let x = x_at(&self.window, col);
                match eval(prog, &Vars::new().with(X, x), angle) {
                    Ok(y) => Ok((x, y, G::Value)),
                    Err(_) => Err(Failure::Undefined),
                }
            }
            Method::Integral => {
                self.integrator = Some(Integrator::new(xa, xb, limits));
                self.analysis = Some((method, Stage::Integrating(a.min(b), a.max(b))));
                self.set_message(G::Integrating.get(l), false);
                return;
            }
        };
        self.analysis = None;
        match result {
            Ok((x, y, label)) => {
                // A root found within the solver tolerance of 0 is shown as 0, not
                // as round-off noise such as 1.5E-24.
                // Only for roots: an extremum value is shown as computed.
                let root = matches!(method, Method::Zero | Method::Intersect);
                let snap = 1e-12 * (self.window.xmax - self.window.xmin);
                let x = if root && x.abs() < snap { 0.0 } else { x };
                let y = if method == Method::Zero && y.abs() < 1e-12 { 0.0 } else { y };
                let xs = format::real(x, 10, &mut buf);
                let ys = format::real(y, 10, &mut buf2);
                let text = match method {
                    Method::Derivative => Buf::<96>::format(format_args!("{} x={xs}  dy/dx={ys}", label.get(l))),
                    _ => Buf::<96>::format(format_args!("{} x={xs}  y={ys}", label.get(l))),
                };
                self.marker = (method != Method::Derivative).then_some((x, y));
                if let Some((f, _)) = self.trace {
                    let col = ((x - self.window.xmin) / (self.window.xmax - self.window.xmin) * (W - 1) as f64).round();
                    if (0.0..W as f64).contains(&col) {
                        self.trace = Some((f, col as usize));
                    }
                }
                self.message = text;
                self.message_error = false;
            }
            Err(e) => self.failure(ui, e),
        }
    }

    /// Advance incremental work. Returns true if the screen changed.
    pub fn tick(&mut self, ui: &Ctx<'_>) -> bool {
        let mut changed = false;
        if self.sampling {
            self.sample(Self::plot_rect(ui).h, SAMPLES_PER_TICK);
            changed = !self.sampling || self.sample_at % (W / 2) < SAMPLES_PER_TICK;
        }
        if let (Some(job), Some((_, Stage::Integrating(a, b)))) = (self.integrator.as_mut(), self.analysis) {
            let Some((f, _)) = self.trace else { return changed };
            let prog = &self.funcs[f].prog;
            let angle = self.angle;
            let mut func = |x: f64| eval(prog, &Vars::new().with(X, x), angle).ok();
            if let Some(result) = job.run(&mut func, INTEGRATE_PER_TICK) {
                self.integrator = None;
                self.analysis = None;
                match result {
                    Ok(r) => {
                        let mut b1 = [0; format::MAX_TEXT];
                        let mut b2 = [0; format::MAX_TEXT];
                        let v = format::real(r.value, 10, &mut b1);
                        let e = format::real(r.error, 2, &mut b2);
                        self.message = Buf::format(format_args!("∫ = {v}  (±{e}, n={})", r.evaluations));
                        self.message_error = false;
                        self.shade = Some((f, a, b));
                    }
                    Err(e) => self.failure(ui, e),
                }
            }
            changed = true;
        }
        changed
    }

    /// Re-sample after an outside change (angle unit).
    pub fn refresh(&mut self) {
        self.resample();
    }

    pub fn editing(&self) -> bool {
        self.editing
    }

    /// Y= / WINDOW / ZOOM / TRACE / TABLE / CALC, all one key away (F1–F7 or
    /// the letters y w z t b c, because F6–F10 need Shift on PicoCalc).
    pub fn tabs(&self, l: Lang) -> [(&'static str, bool); 6] {
        let v = self.view;
        [
            (G::Yeq.get(l), v == View::Edit),
            (G::Window.get(l), v == View::Window),
            (G::Zoom.get(l), v == View::Zoom),
            (G::Trace.get(l), v == View::Plot && self.trace.is_some()),
            (G::Table.get(l), v == View::Table),
            (G::Calc.get(l), v == View::Calc),
        ]
    }

    pub fn busy(&self) -> bool {
        self.sampling || self.integrator.is_some()
    }

    pub fn key(&mut self, key: Key, ui: &Ctx<'_>) -> bool {
        // View switches work everywhere except while typing.
        let typing = self.editing || self.view == View::Window;
        if !typing {
            let target = match key {
                Key::F(1) | Key::Char('y') => Some(View::Edit),
                Key::F(2) | Key::Char('w') => {
                    self.open_window();
                    return true;
                }
                Key::F(3) | Key::Char('z') => Some(View::Zoom),
                Key::F(4) | Key::Char('t') => {
                    self.start_trace();
                    Some(View::Plot)
                }
                Key::F(5) | Key::Char('g') => Some(View::Plot),
                Key::F(6) | Key::Char('b') => {
                    if let Some(x) = self.trace_x() {
                        self.table_x0 = x;
                    }
                    self.fill_table();
                    Some(View::Table)
                }
                Key::F(7) | Key::Char('c') => {
                    self.start_trace();
                    Some(View::Calc)
                }
                _ => None,
            };
            if let Some(v) = target {
                if v == View::Plot && self.view == View::Edit {
                    self.resample();
                }
                self.view = v;
                self.message.clear();
                return true;
            }
        }
        match self.view {
            View::Edit => self.edit_key(key, ui),
            View::Plot => self.plot_key(key, ui),
            View::Table => self.table_key(key),
            View::Window => self.window_key(key, ui),
            View::Zoom => {
                let mut menu = ListState { len: ZOOMS.len(), sel: self.menu.sel.min(ZOOMS.len() - 1), top: 0 };
                match key {
                    Key::Enter => self.apply_zoom(ZOOMS[menu.sel], ui),
                    Key::Esc => self.view = View::Plot,
                    Key::Char(c @ '1'..='6') => self.apply_zoom(ZOOMS[c as usize - '1' as usize], ui),
                    k => {
                        menu.key(k, ZOOMS.len());
                        self.menu.sel = menu.sel;
                    }
                }
                true
            }
            View::Calc => {
                let mut menu = ListState { len: METHODS.len(), sel: self.menu.sel.min(METHODS.len() - 1), top: 0 };
                match key {
                    Key::Enter => {
                        let m = METHODS[menu.sel];
                        self.analysis = Some((m, Stage::Left));
                        self.view = View::Plot;
                        let prompt = if m.needs_range() { G::LeftBound } else { G::Point };
                        self.set_message(prompt.get(ui.lang), false);
                    }
                    Key::Esc => self.view = View::Plot,
                    k => {
                        menu.key(k, METHODS.len());
                        self.menu.sel = menu.sel;
                    }
                }
                true
            }
        }
    }

    fn edit_key(&mut self, key: Key, ui: &Ctx<'_>) -> bool {
        if self.editing {
            match key {
                Key::Enter => {
                    let text = Buf::<64>::from(self.field.text());
                    self.funcs[self.list.sel].set(text.as_str());
                    self.editing = false;
                    self.message.clear();
                    if let Some(e) = self.funcs[self.list.sel].error {
                        let t = Buf::<96>::format(format_args!("Y{}: {} @{}", self.list.sel + 1, crate::calc::cause(e, ui.lang), e.position().unwrap_or(0)));
                        self.set_message(t.as_str(), true);
                    }
                    self.resample();
                }
                Key::Esc => self.editing = false,
                k => {
                    self.field.key(k);
                    self.field.follow(Self::field_cols(ui));
                }
            }
            return true;
        }
        match key {
            Key::Enter => {
                let src = self.funcs[self.list.sel].src;
                self.field.set(src.as_str());
                self.editing = true;
            }
            Key::Char(' ') => {
                let f = &mut self.funcs[self.list.sel];
                if !f.prog.is_empty() {
                    f.enabled = !f.enabled;
                    self.resample();
                }
            }
            Key::Delete | Key::Backspace => {
                self.funcs[self.list.sel].set("");
                self.resample();
            }
            k => return self.list.key(k, FUNCS),
        }
        true
    }

    fn plot_key(&mut self, key: Key, ui: &Ctx<'_>) -> bool {
        if let Some((method, stage)) = self.analysis {
            if matches!(stage, Stage::Integrating(..)) {
                if key == Key::Esc {
                    self.integrator = None;
                    self.analysis = None;
                    self.message.clear();
                }
                return true;
            }
            match key {
                Key::Enter => {
                    let col = self.trace.map_or(0, |t| t.1);
                    match (method.needs_range(), stage) {
                        (false, _) => self.compute(method, col, col, ui),
                        (true, Stage::Left) => {
                            self.analysis = Some((method, Stage::Right(col)));
                            self.set_message(G::RightBound.get(ui.lang), false);
                        }
                        (true, Stage::Right(a)) => self.compute(method, a, col, ui),
                        _ => {}
                    }
                    return true;
                }
                Key::Esc => {
                    self.analysis = None;
                    self.message.clear();
                    return true;
                }
                _ => {}
            }
        }
        if let Some((f, col)) = self.trace {
            let step = |c: usize, d: isize| (c as isize + d).clamp(0, W as isize - 1) as usize;
            match key {
                Key::Left => self.trace = Some((f, step(col, -1))),
                Key::Right => self.trace = Some((f, step(col, 1))),
                Key::PageUp | Key::Home => self.trace = Some((f, step(col, -16))),
                Key::PageDown | Key::End => self.trace = Some((f, step(col, 16))),
                Key::Up | Key::Down => {
                    let live: [Option<usize>; FUNCS] = core::array::from_fn(|i| self.funcs[i].live().then_some(i));
                    let mut next = f;
                    for k in 1..=FUNCS {
                        let i = if key == Key::Down { (f + k) % FUNCS } else { (f + FUNCS - k) % FUNCS };
                        if live[i].is_some() {
                            next = i;
                            break;
                        }
                    }
                    self.trace = Some((next, col));
                }
                Key::Esc => {
                    self.trace = None;
                    self.message.clear();
                }
                Key::Char('+') => self.zoom(0.5),
                Key::Char('-') => self.zoom(2.0),
                _ => return false,
            }
            return true;
        }
        match key {
            Key::Left => self.pan(-0.125, 0.0),
            Key::Right => self.pan(0.125, 0.0),
            Key::Up => self.pan(0.0, 0.125),
            Key::Down => self.pan(0.0, -0.125),
            Key::Char('+') => self.zoom(0.5),
            Key::Char('-') => self.zoom(2.0),
            Key::Enter => self.start_trace(),
            _ => return false,
        }
        true
    }

    fn table_key(&mut self, key: Key) -> bool {
        match key {
            Key::Up => {
                if self.table_sel > 0 {
                    self.table_sel -= 1;
                } else {
                    self.table_x0 -= self.table_dx;
                }
            }
            Key::Down => {
                if self.table_sel + 1 < TABLE_ROWS {
                    self.table_sel += 1;
                } else {
                    self.table_x0 += self.table_dx;
                }
            }
            Key::PageUp => self.table_x0 -= self.table_dx * TABLE_ROWS as f64,
            Key::PageDown => self.table_x0 += self.table_dx * TABLE_ROWS as f64,
            Key::Char('+') => self.table_dx *= 2.0,
            Key::Char('-') => self.table_dx /= 2.0,
            Key::Right => {
                if self.table_first + 3 < self.live_funcs().count() {
                    self.table_first += 1;
                }
            }
            Key::Left => self.table_first = self.table_first.saturating_sub(1),
            Key::Esc => {
                self.view = View::Plot;
                return true;
            }
            _ => return false,
        }
        self.fill_table();
        true
    }

    fn window_key(&mut self, key: Key, ui: &Ctx<'_>) -> bool {
        match key {
            Key::Up => self.win_focus = (self.win_focus + 5) % 6,
            Key::Down | Key::Tab => self.win_focus = (self.win_focus + 1) % 6,
            Key::Enter => {
                if self.apply_window(ui) {
                    self.view = View::Plot;
                    self.message.clear();
                }
            }
            Key::Esc => self.view = View::Plot,
            k => {
                self.win_fields[self.win_focus].key(k);
            }
        }
        true
    }

    fn field_rect(ui: &Ctx<'_>) -> Rect {
        let p = Self::plot_rect(ui);
        let (lh, cw) = (ui.line_h(), ui.cell_w());
        Rect::new(4 + 4 * cw, p.bottom() as i16 - lh - 8, p.w - 8 - 4 * cw, lh + 4)
    }

    fn field_cols(ui: &Ctx<'_>) -> i16 {
        (Self::field_rect(ui).w - 6) / ui.cell_w().max(1)
    }

    pub fn hints(&self, l: Lang) -> [(&'static str, &'static str); 4] {
        match self.view {
            View::Edit => [("Enter", G::Edit.get(l)), ("Space", G::Toggle.get(l)), ("F5", G::Graph.get(l)), ("F2", G::Window.get(l))],
            _ => [("F3", G::Zoom.get(l)), ("F4", G::Trace.get(l)), ("F6", G::Table.get(l)), ("F7", G::Calc.get(l))],
        }
    }


    pub fn paint(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        match self.view {
            View::Edit => self.paint_edit(pb, band, ui),
            View::Table => self.paint_table(pb, band, ui),
            _ => {
                self.paint_plot(pb, band, ui);
                match self.view {
                    View::Window => self.paint_window(pb, band, ui),
                    View::Zoom => self.paint_menu(pb, band, ui, &ZOOMS.map(|z| z.get(ui.lang)), G::Zoom.get(ui.lang)),
                    View::Calc => self.paint_menu(pb, band, ui, &METHODS.map(|m| m.label().get(ui.lang)), G::Calc.get(ui.lang)),
                    _ => {}
                }
            }
        }
        self.paint_info(pb, band, ui);
    }

    /// Color and line pattern. On MONO the pattern, not the color, identifies
    /// the series, so monochrome and e-paper panels stay readable.
    fn series_style(&self, ui: &Ctx<'_>, f: usize) -> (Color, u16) {
        const PATTERNS: [u16; FUNCS] = [0xffff, 0xf0f0, 0xcccc, 0xff18, 0xfe10, 0xaaaa, 0xffc0, 0xe4e4];
        (ui.theme.series[f], if ui.theme.mono { PATTERNS[f] } else { 0xffff })
    }

    fn paint_edit(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, l) = (ui.theme, ui.lang);
        let p = Self::plot_rect(ui);
        if touches(band, p) {
            pb.fill_rect(p, t.bg());
        }
        let row_h = ui.line_h() + 4;
        for (i, f) in self.funcs.iter().enumerate() {
            let r = Rect::new(0, p.y + 2 + i as i16 * row_h, p.w, row_h);
            if !touches(band, r) {
                continue;
            }
            let sel = i == self.list.sel;
            let (fg, bg) = if sel && !t.mono { (t.bg(), t.accent()) } else { (t.fg(), t.bg()) };
            pb.fill_rect(r, bg);
            if sel && t.mono {
                pb.draw_border(r, 2, t.fg());
            }
            let (color, pattern) = self.series_style(ui, i);
            let (sx, sy) = (4, r.y + row_h / 2);
            if f.enabled {
                let c = if sel && !t.mono { fg } else { color };
                ui::pattern_line(pb, sx, sy, sx + 14, sy, c, pattern);
                ui::pattern_line(pb, sx, sy + 1, sx + 14, sy + 1, c, pattern);
            } else {
                pb.draw_border(Rect::new(sx, sy - 1, 15, 3), 1, t.dim());
            }
            let label = Buf::<8>::format(format_args!("Y{}=", i + 1));
            let x = 22 + ui::text(pb, ui, 22, r.y + 2, label.as_str(), if f.enabled || sel { fg } else { t.dim() }, None);
            if self.editing && sel {
                continue;
            }
            if f.src.is_empty() {
                ui::text(pb, ui, x + ui.cell_w(), r.y + 2, G::Empty.get(l), if sel { fg } else { t.dim() }, None);
            } else {
                let (s, _) = ui::fit(f.src.as_str(), (p.w - x - 20) / ui.cell_w());
                let c = if f.error.is_some() && !sel { t.error() } else { fg };
                ui::text(pb, ui, x + ui.cell_w(), r.y + 2, s, c, None);
                if f.error.is_some() {
                    ui::text(pb, ui, p.w - 2 * ui.cell_w(), r.y + 2, "!", c, None);
                }
            }
        }
        if self.editing {
            let r = Self::field_rect(ui);
            let strip = Rect::new(0, r.y - 2, p.w, r.h + 4);
            if touches(band, strip) {
                pb.fill_rect(strip, t.bg());
                pb.draw_hline(0, strip.y, p.w, t.fg());
                let label = Buf::<8>::format(format_args!("Y{}=", self.list.sel + 1));
                ui::text(pb, ui, 4, r.y + 3, label.as_str(), t.accent(), None);
            }
            self.field.paint(pb, band, ui, r, true);
        }
    }

    fn paint_plot(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let t = ui.theme;
        let p = Self::plot_rect(ui);
        if !touches(band, p) {
            return;
        }
        pb.fill_rect(p.intersect(band), t.bg());
        let prev = ui::clip(pb, p);
        let w = &self.window;
        let col_of = |x: f64| ((x - w.xmin) / (w.xmax - w.xmin) * (W - 1) as f64).round();
        let row_of = |y: f64| f64::from(p.y) + ((w.ymax - y) / (w.ymax - w.ymin) * f64::from(p.h - 1)).round();
        // Grid only when it stays readable (lines at least 6 px apart).
        let gx = (w.xmax - w.xmin) / w.xscl;
        let gy = (w.ymax - w.ymin) / w.yscl;
        if !t.mono && gx <= f64::from(p.w) / 6.0 && gy <= f64::from(p.h) / 6.0 {
            each_tick(w.xmin, w.xmax, w.xscl, |v| pb.draw_vline(col_of(v) as i16, p.y, p.h, t.grid()));
            each_tick(w.ymin, w.ymax, w.yscl, |v| pb.draw_hline(0, row_of(v) as i16, p.w, t.grid()));
        }
        // Shaded integral (every other column, so it reads on MONO too).
        if let Some((f, a, b)) = self.shade {
            let zero = row_of(0.0).clamp(f64::from(p.y) - 1.0, f64::from(p.bottom())) as i16;
            for col in a..=b.min(W - 1) {
                let r = self.rows[f][col];
                if r != NONE && col % 2 == 0 {
                    let y = p.y + r;
                    let (lo, hi) = (y.min(zero), y.max(zero));
                    pb.draw_vline(col as i16, lo, hi - lo, self.series_style(ui, f).0);
                }
            }
        }
        // Axes and ticks: Xscl/Yscl while ticks stay 4 px apart, else an
        // automatic multiple of it (see `tick_step`).
        let x_axis = (w.ymin <= 0.0 && w.ymax >= 0.0).then(|| row_of(0.0) as i16);
        let y_axis = (w.xmin <= 0.0 && w.xmax >= 0.0).then(|| col_of(0.0) as i16);
        if let Some(y) = x_axis {
            pb.draw_hline(0, y, p.w, t.fg());
            let step = tick_step(w.xmax - w.xmin, w.xscl, f64::from(p.w), 4.0);
            each_tick(w.xmin, w.xmax, step, |v| pb.draw_vline(col_of(v) as i16, y - 2, 5, t.fg()));
        }
        if let Some(x) = y_axis {
            pb.draw_vline(x, p.y, p.h, t.fg());
            let step = tick_step(w.ymax - w.ymin, w.yscl, f64::from(p.h), 4.0);
            each_tick(w.ymin, w.ymax, step, |v| pb.draw_hline(x - 2, row_of(v) as i16, 5, t.fg()));
        }
        self.paint_axis_labels(pb, ui, p, x_axis, y_axis);
        // Series: one vertical span per column, meeting the previous column
        // halfway; break bits suppress spans across discontinuities.
        let (band_top, band_bottom) = (band.y - p.y, band.bottom() as i16 - p.y);
        let done = if self.sampling { self.sample_at } else { FUNCS * W };
        for f in 0..FUNCS {
            if !self.funcs[f].live() {
                continue;
            }
            let (color, pattern) = self.series_style(ui, f);
            let rows = &self.rows[f];
            let limit = done.saturating_sub(f * W).min(W);
            for col in 0..limit {
                let r1 = rows[col];
                if r1 == NONE || pattern & (0x8000 >> (col % 16)) == 0 {
                    continue;
                }
                let joined = |c: usize| c > 0 && c < limit && self.breaks[f][c / 32] & (1 << (c % 32)) == 0;
                let r0 = if joined(col) { rows[col - 1] } else { NONE };
                let r2 = if joined(col + 1) { rows[col + 1] } else { NONE };
                let (mut lo, mut hi) = (r1, r1);
                // Each column spans halfway to both neighbours, so steep but
                // continuous parts stay connected and the line stays thin.
                for r in [r0, r2] {
                    if r != NONE {
                        let mid = ((i32::from(r) + i32::from(r1)) / 2) as i16;
                        lo = lo.min(mid);
                        hi = hi.max(mid);
                    }
                }
                if hi < band_top || lo >= band_bottom {
                    continue;
                }
                pb.draw_vline(col as i16, p.y + lo, hi - lo + 1, color);
            }
        }
        // Trace cursor, analysis bound and result marker.
        if let Some((f, col)) = self.trace {
            let x = col as i16;
            ui::pattern_line(pb, x, p.y, x, p.bottom() as i16, t.dim(), 0xcccc);
            if let Ok(y) = self.eval(f, x_at(w, col)) {
                let y = row_of(y);
                if y > -1000.0 && y < 2000.0 {
                    let y = y as i16;
                    pb.draw_border(Rect::new(x - 3, y - 3, 7, 7), 1, t.accent());
                    pb.set_pixel(x, y, self.series_style(ui, f).0);
                }
            }
            if let Some((_, Stage::Right(a))) = self.analysis {
                ui::pattern_line(pb, a as i16, p.y, a as i16, p.bottom() as i16, t.accent(), 0xf0f0);
            }
        }
        if let Some((x, y)) = self.marker {
            let (cx, cy) = (col_of(x), row_of(y));
            if cx > -10.0 && cx < 400.0 && cy > -1000.0 && cy < 2000.0 {
                let (cx, cy) = (cx as i16, cy as i16);
                pb.draw_line(cx - 5, cy - 5, cx + 5, cy + 5, t.accent());
                pb.draw_line(cx - 5, cy + 5, cx + 5, cy - 5, t.accent());
            }
        }
        ui::restore(pb, prev);
        pb.draw_hline(0, p.bottom() as i16 - 1, p.w, t.fg());
    }

    fn paint_info(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let r = Self::info_rect(ui);
        if !touches(band, r) {
            return;
        }
        let (t, l) = (ui.theme, ui.lang);
        pb.fill_rect(r, t.bg());
        let mut b1 = [0; format::MAX_TEXT];
        let mut b2 = [0; format::MAX_TEXT];
        let text: Buf<96> = if !self.message.is_empty() {
            self.message
        } else if self.sampling {
            let pct = self.sample_at * 100 / (FUNCS * W);
            Buf::format(format_args!("{}… {pct}%", G::Sampling.get(l)))
        } else if let (Some((f, col)), true) = (self.trace, self.view == View::Plot) {
            let x = x_at(&self.window, col);
            let xs = format::real(x, 8, &mut b1);
            match self.eval(f, x) {
                Ok(y) => Buf::format(format_args!("Y{} x={xs} y={}", f + 1, format::real(y, 8, &mut b2))),
                Err(e) => Buf::format(format_args!("Y{} x={xs} y=({})", f + 1, crate::calc::cause(e, ui.lang))),
            }
        } else {
            let w = &self.window;
            let a = Buf::<32>::from(format::real(w.xmin, 5, &mut b1));
            let b = Buf::<32>::from(format::real(w.xmax, 5, &mut b2));
            let mut b3 = [0; format::MAX_TEXT];
            let mut b4 = [0; format::MAX_TEXT];
            Buf::format(format_args!(
                "x[{},{}] y[{},{}] {}",
                a.as_str(),
                b.as_str(),
                format::real(w.ymin, 5, &mut b3),
                format::real(w.ymax, 5, &mut b4),
                if self.angle == Angle::Deg { "DEG" } else { "RAD" }
            ))
        };
        let room = if self.sampling { r.w - 72 } else { r.w - 8 };
        let (s, _) = ui::fit(text.as_str(), room / ui.cell_w());
        let error = self.message_error && !self.message.is_empty();
        ui::text(pb, ui, 4, r.y + 1, s, if error { t.error() } else { t.fg() }, None);
        if self.sampling {
            let pr = Rect::new(r.right() as i16 - 64, r.y + 2, 60, r.h - 4);
            ui::progress(pb, band, ui, pr, (self.sample_at * 1000 / (FUNCS * W)) as u16);
        }
    }

    fn paint_menu(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>, items: &[&str], title: &str) {
        let (lh, cw) = (ui.line_h(), ui.cell_w());
        let width = items.iter().map(|s| columns(s)).max().unwrap_or(8).max(columns(title)) + 4;
        let r = Rect::new(SCREEN_W - width * cw - 12, Self::plot_rect(ui).y + 4, width * cw + 8, (items.len() as i16 + 1) * lh + 8);
        if !touches(band, r) {
            return;
        }
        let mut rows = Buf::<512>::new();
        rows.push(title);
        for (i, item) in items.iter().enumerate() {
            rows.push("\n");
            let _ = core::fmt::Write::write_fmt(&mut rows, format_args!("{} {item}", i + 1));
        }
        // The title is row 0, so the selection is aux = sel + 1.
        let sel = self.menu.sel.min(items.len() - 1) as u8 + 1;
        ui::widget(pb, band, ui, littledors_gui::widget::WidgetKind::Menu, r, rows.as_str(), true, sel, 0);
    }

    fn paint_window(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let r = ui::center(ui::screen(), 250, 7 * (lh + 4) + 10);
        if !touches(band, r) {
            return;
        }
        ui::widget(pb, band, ui, littledors_gui::widget::WidgetKind::Dialog, r, G::Window.get(ui.lang), false, 0, 0);
        let labels = ["Xmin", "Xmax", "Xscl", "Ymin", "Ymax", "Yscl"];
        for (i, (label, field)) in labels.iter().zip(&self.win_fields).enumerate() {
            let y = r.y + (i as i16 + 1) * (lh + 4) + 4;
            ui::text(pb, ui, r.x + 8, y + 2, label, t.fg(), None);
            field.paint(pb, band, ui, Rect::new(r.x + 8 + 6 * cw, y, r.w - 16 - 6 * cw, lh + 4), i == self.win_focus);
        }
    }

    /// Tick values along both axes (or along the plot edge when an axis is
    /// off screen): x labels at least 8 cells apart, y labels at least two
    /// lines apart, always on multiples of Xscl/Yscl. The origin is not
    /// labelled, and nothing is labelled when 6 digits cannot tell the
    /// ticks apart.
    #[inline(never)]
    fn paint_axis_labels(&self, pb: &mut PixelBuffer<'_>, ui: &Ctx<'_>, p: Rect, x_axis: Option<i16>, y_axis: Option<i16>) {
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let w = &self.window;
        let bottom = p.bottom() as i16;
        let step = tick_step(w.xmax - w.xmin, w.xscl, f64::from(p.w), f64::from(8 * cw));
        if labelable(w.xmin, w.xmax, step) {
            let y = match x_axis {
                Some(y) if y + 3 + lh <= bottom => y + 3,
                Some(y) => y - 2 - lh,
                None => bottom - lh,
            };
            each_tick(w.xmin, w.xmax, step, |v| {
                if v == 0.0 {
                    return;
                }
                let mut b = [0; format::MAX_TEXT];
                let s = format::real(v, 6, &mut b);
                let tw = ui.width(s);
                let col = ((v - w.xmin) / (w.xmax - w.xmin) * (W - 1) as f64).round() as i16;
                let x = (col - tw / 2).clamp(1, (p.w - tw - 1).max(1));
                ui::text(pb, ui, x, y, s, t.dim(), None);
            });
        }
        let step = tick_step(w.ymax - w.ymin, w.yscl, f64::from(p.h), f64::from(2 * lh));
        if labelable(w.ymin, w.ymax, step) {
            each_tick(w.ymin, w.ymax, step, |v| {
                if v == 0.0 {
                    return;
                }
                let mut b = [0; format::MAX_TEXT];
                let s = format::real(v, 6, &mut b);
                let tw = ui.width(s);
                let x = match y_axis {
                    Some(x) if x + 4 + tw < p.w => x + 4,
                    Some(x) => (x - 3 - tw).max(1),
                    None => 2,
                };
                let row = p.y + ((w.ymax - v) / (w.ymax - w.ymin) * f64::from(p.h - 1)).round() as i16;
                let y = (row - lh / 2).clamp(p.y + 1, (bottom - lh - 1).max(p.y + 1));
                ui::text(pb, ui, x, y, s, t.dim(), None);
            });
        }
    }

    fn paint_table(&self, pb: &mut PixelBuffer<'_>, band: Rect, ui: &Ctx<'_>) {
        let (t, lh, cw) = (ui.theme, ui.line_h(), ui.cell_w());
        let p = Self::plot_rect(ui);
        if !touches(band, p) {
            return;
        }
        pb.fill_rect(p.intersect(band), t.bg());
        let funcs = self.table_funcs();
        let col_w = p.w / 4;
        let head = Rect::new(0, p.y, p.w, lh + 2);
        if touches(band, head) {
            for k in 0..4 {
                let label = match k {
                    0 => Buf::<8>::from("X"),
                    _ => funcs[k - 1].map_or(Buf::new(), |f| Buf::format(format_args!("Y{}", f + 1))),
                };
                ui::text(pb, ui, 4 + k as i16 * col_w, p.y + 1, label.as_str(), t.dim(), None);
            }
            pb.draw_hline(0, head.bottom() as i16 - 1, p.w, t.fg());
        }
        for row in 0..TABLE_ROWS {
            let y = p.y + lh + 4 + row as i16 * lh;
            let rr = Rect::new(0, y, p.w, lh);
            if !touches(band, rr) {
                continue;
            }
            let sel = row == self.table_sel;
            let (fg, bg) = if sel && !t.mono { (t.bg(), t.accent()) } else { (t.fg(), t.bg()) };
            pb.fill_rect(rr, bg);
            if sel && t.mono {
                pb.draw_border(rr, 1, t.fg());
            }
            for k in 0..4 {
                let mut b = [0; format::MAX_TEXT];
                let s = match self.table[row][k] {
                    Some(v) => format::real(v, 7, &mut b),
                    None if k > 0 && funcs[k - 1].is_some() => "ERR",
                    None => "",
                };
                let (s, _) = ui::fit(s, col_w / cw - 1);
                let c = if sel { fg } else if k == 0 { t.accent() } else { t.fg() };
                ui::text(pb, ui, 4 + k as i16 * col_w, y, s, c, None);
            }
            for k in 1..4 {
                pb.draw_vline(k as i16 * col_w, y, lh, t.dim());
            }
        }
    }
}
