//! Numerical methods for Graphing. Every method has an explicit search
//! interval, tolerance and evaluation budget, and reports failure instead of
//! a doubtful number. `f` returns `None` where the function is undefined.
//!
//! | method | algorithm | accepts a result only if |
//! |---|---|---|
//! | [`find_root`] | 128-cell sign scan, then Brent | `|f(x)| <= 1e-8·max(1, |f(a)|, |f(b)|)` at the bracket ends |
//! | [`find_extremum`] | 128-cell scan, then golden section | the best sample is interior and the refined point beats both neighbours |
//! | [`derivative`] | central difference, Richardson | forward/backward gap shrinks when h halves (no kink) and estimates agree |
//! | [`integrate`] | adaptive Simpson, explicit stack | every sample defined and the error estimate meets the tolerance |

/// Cells in the coarse scan of [`find_root`] and [`find_extremum`].
pub const SCAN_CELLS: u32 = 128;
/// Largest relative error estimate [`integrate`] accepts after depth-capped
/// segments (the normal target is [`Limits::tolerance`]).
pub const ACCEPT: f64 = 1e-7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Absolute x tolerance for roots and extrema, relative to the interval.
    pub x_tolerance: f64,
    /// Relative tolerance of integrals.
    pub tolerance: f64,
    pub max_iterations: u32,
    pub max_evaluations: u32,
}

impl Limits {
    pub const DEFAULT: Self = Self {
        x_tolerance: 1e-12,
        tolerance: 1e-10,
        max_iterations: 100,
        max_evaluations: 20_000,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The interval is empty, reversed where not allowed, or not finite.
    Interval,
    /// No sign change and no exact zero in the interval.
    NoSignChange,
    /// The sign change is a pole or jump, not a root.
    Discontinuous,
    /// The best value lies on the interval boundary, not a local extremum.
    Boundary,
    /// Undefined samples prevent a reliable answer.
    Undefined,
    /// Iteration limit reached or estimates disagree.
    NotConverged,
    /// Evaluation budget exhausted.
    Budget,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub evaluations: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Integral {
    pub value: f64,
    pub error: f64,
    pub evaluations: u32,
}

struct Counted<'f, F> {
    f: &'f mut F,
    used: u32,
    limit: u32,
}

impl<F: FnMut(f64) -> Option<f64>> Counted<'_, F> {
    fn at(&mut self, x: f64) -> Result<Option<f64>, Failure> {
        if self.used >= self.limit {
            return Err(Failure::Budget);
        }
        self.used += 1;
        Ok((self.f)(x).filter(|y| y.is_finite()))
    }
}

fn check(a: f64, b: f64) -> Result<(), Failure> {
    if a.is_finite() && b.is_finite() && a < b { Ok(()) } else { Err(Failure::Interval) }
}

fn cell(a: f64, b: f64, i: u32) -> f64 {
    a + (b - a) * f64::from(i) / f64::from(SCAN_CELLS)
}

/// First root in `[a, b]`, scanning from `a`.
pub fn find_root<F: FnMut(f64) -> Option<f64>>(
    f: &mut F,
    a: f64,
    b: f64,
    limits: Limits,
) -> Result<Point, Failure> {
    check(a, b)?;
    let mut g = Counted { f, used: 0, limit: limits.max_evaluations };
    let mut previous = (a, g.at(a)?);
    let mut saw_pole = false;
    for i in 1..=SCAN_CELLS {
        let x = cell(a, b, i);
        let y = g.at(x)?;
        match (previous.1, y) {
            (Some(y0), _) if y0 == 0.0 => {
                return Ok(Point { x: previous.0, y: 0.0, evaluations: g.used });
            }
            (Some(y0), Some(y1)) if (y0 < 0.0) != (y1 < 0.0) => {
                match brent(&mut g, previous.0, x, y0, y1, limits) {
                    Ok(point) => return Ok(point),
                    Err(Failure::Discontinuous) => saw_pole = true,
                    Err(other) => return Err(other),
                }
            }
            _ => {}
        }
        previous = (x, y);
    }
    if previous.1 == Some(0.0) {
        return Ok(Point { x: b, y: 0.0, evaluations: g.used });
    }
    Err(if saw_pole { Failure::Discontinuous } else { Failure::NoSignChange })
}

fn brent<F: FnMut(f64) -> Option<f64>>(
    g: &mut Counted<'_, F>,
    a0: f64,
    b0: f64,
    fa0: f64,
    fb0: f64,
    limits: Limits,
) -> Result<Point, Failure> {
    let (mut a, mut b, mut fa, mut fb) = (a0, b0, fa0, fb0);
    let (mut c, mut fc) = (a, fa);
    let mut d = b - a;
    let mut e = d;
    for _ in 0..limits.max_iterations {
        if (fb > 0.0) == (fc > 0.0) {
            c = a;
            fc = fa;
            d = b - a;
            e = d;
        }
        if fc.abs() < fb.abs() {
            (a, b, c) = (b, c, b);
            (fa, fb, fc) = (fb, fc, fb);
        }
        let tol = 2.0 * f64::EPSILON * b.abs() + 0.5 * limits.x_tolerance * (b0 - a0).abs().max(1.0);
        let m = 0.5 * (c - b);
        if m.abs() <= tol || fb == 0.0 {
            let scale = fa0.abs().max(fb0.abs()).max(1.0);
            if fb.abs() > 1e-8 * scale {
                return Err(Failure::Discontinuous);
            }
            return Ok(Point { x: b, y: fb, evaluations: g.used });
        }
        if e.abs() >= tol && fa.abs() > fb.abs() {
            let s = fb / fa;
            let (mut p, mut q);
            if a == c {
                p = 2.0 * m * s;
                q = 1.0 - s;
            } else {
                let qa = fa / fc;
                let r = fb / fc;
                p = s * (2.0 * m * qa * (qa - r) - (b - a) * (r - 1.0));
                q = (qa - 1.0) * (r - 1.0) * (s - 1.0);
            }
            if p > 0.0 {
                q = -q;
            } else {
                p = -p;
            }
            if 2.0 * p < (3.0 * m * q - (tol * q).abs()).min((e * q).abs()) {
                e = d;
                d = p / q;
            } else {
                d = m;
                e = m;
            }
        } else {
            d = m;
            e = m;
        }
        a = b;
        fa = fb;
        b += if d.abs() > tol { d } else { tol.copysign(m) };
        fb = g.at(b)?.ok_or(Failure::Undefined)?;
    }
    Err(Failure::NotConverged)
}

/// Local minimum (or maximum) of `f` inside `(a, b)`.
pub fn find_extremum<F: FnMut(f64) -> Option<f64>>(
    f: &mut F,
    a: f64,
    b: f64,
    maximum: bool,
    limits: Limits,
) -> Result<Point, Failure> {
    check(a, b)?;
    let sign = if maximum { -1.0 } else { 1.0 };
    let mut g = Counted { f, used: 0, limit: limits.max_evaluations };
    let mut best: Option<(u32, f64)> = None;
    for i in 0..=SCAN_CELLS {
        if let Some(y) = g.at(cell(a, b, i))? {
            let y = sign * y;
            if best.is_none_or(|(_, v)| y < v) {
                best = Some((i, y));
            }
        }
    }
    let (i, _) = best.ok_or(Failure::Undefined)?;
    if i == 0 || i == SCAN_CELLS {
        return Err(Failure::Boundary);
    }
    let (mut lo, mut hi) = (cell(a, b, i - 1), cell(a, b, i + 1));
    let left = g.at(lo)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
    let right = g.at(hi)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
    const R: f64 = 0.618_033_988_749_894_8;
    let mut x1 = hi - R * (hi - lo);
    let mut x2 = lo + R * (hi - lo);
    let mut f1 = g.at(x1)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
    let mut f2 = g.at(x2)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
    let tol = limits.x_tolerance * (b - a).max(1.0);
    let mut converged = false;
    for _ in 0..limits.max_iterations {
        if (hi - lo).abs() <= tol + 4.0 * f64::EPSILON * x1.abs() {
            converged = true;
            break;
        }
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - R * (hi - lo);
            f1 = g.at(x1)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + R * (hi - lo);
            f2 = g.at(x2)?.map(|y| sign * y).ok_or(Failure::Undefined)?;
        }
    }
    // A golden-section search narrows x to about sqrt(eps) relative when the
    // function is flat; accept a finished bracket after the iteration cap.
    if !converged && (hi - lo).abs() > 1e-7 * (b - a).max(1.0) {
        return Err(Failure::NotConverged);
    }
    let (x, y) = if f1 < f2 { (x1, f1) } else { (x2, f2) };
    if y > left || y > right {
        return Err(Failure::NotConverged);
    }
    Ok(Point { x, y: sign * y, evaluations: g.used })
}

/// dy/dx at `x`. Rejects kinks, jumps and undefined neighbourhoods.
pub fn derivative<F: FnMut(f64) -> Option<f64>>(f: &mut F, x: f64) -> Result<f64, Failure> {
    if !x.is_finite() {
        return Err(Failure::Interval);
    }
    let mut g = Counted { f, used: 0, limit: 64 };
    let y = g.at(x)?.ok_or(Failure::Undefined)?;
    let h = 1e-3 * x.abs().max(1.0);
    let mut central = [0.0; 3];
    let mut kink = [0.0; 3];
    for (i, step) in [h, h / 2.0, h / 4.0].into_iter().enumerate() {
        let up = g.at(x + step)?.ok_or(Failure::Undefined)?;
        let down = g.at(x - step)?.ok_or(Failure::Undefined)?;
        central[i] = (up - down) / (2.0 * step);
        kink[i] = ((up - y) / step - (y - down) / step).abs();
    }
    let r1 = (4.0 * central[1] - central[0]) / 3.0;
    let r2 = (4.0 * central[2] - central[1]) / 3.0;
    let scale = 1.0 + r2.abs();
    if kink[1] > 1e-6 * scale && kink[2] > 0.75 * kink[1] {
        return Err(Failure::Discontinuous);
    }
    if (r1 - r2).abs() > 1e-5 * scale {
        return Err(Failure::NotConverged);
    }
    Ok(r2)
}

/// Definite integral over `[a, b]` (`a > b` negates; `a == b` is zero).
pub fn integrate<F: FnMut(f64) -> Option<f64>>(
    f: &mut F,
    a: f64,
    b: f64,
    limits: Limits,
) -> Result<Integral, Failure> {
    let mut job = Integrator::new(a, b, limits);
    loop {
        if let Some(result) = job.run(f, u32::MAX) {
            return result;
        }
    }
}

/// One Simpson segment: (lo, hi, f(lo), f(mid), f(hi), estimate, tolerance, depth).
type Segment = (f64, f64, f64, f64, f64, f64, f64, u8);
const DEPTH: u8 = 30;

/// Resumable adaptive Simpson integration. [`Integrator::run`] performs at
/// most `budget` evaluations per call, so a long integral spreads over many
/// foreground turns and can be abandoned at any point.
pub struct Integrator {
    lo: f64,
    hi: f64,
    sign: f64,
    limits: Limits,
    stack: [Segment; 32],
    top: usize,
    total: f64,
    error: f64,
    used: u32,
    /// 0..3: initial samples taken so far; 3 = adaptive phase.
    init: u8,
    first: [f64; 3],
    done: Option<Result<Integral, Failure>>,
}

impl Integrator {
    pub fn new(a: f64, b: f64, limits: Limits) -> Self {
        let done = if !a.is_finite() || !b.is_finite() {
            Some(Err(Failure::Interval))
        } else if a == b {
            Some(Ok(Integral { value: 0.0, error: 0.0, evaluations: 0 }))
        } else {
            None
        };
        let (lo, hi, sign) = if a < b { (a, b, 1.0) } else { (b, a, -1.0) };
        Self {
            lo,
            hi,
            sign,
            limits,
            stack: [(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0); 32],
            top: 0,
            total: 0.0,
            error: 0.0,
            used: 0,
            init: 0,
            first: [0.0; 3],
            done,
        }
    }

    pub const fn evaluations(&self) -> u32 {
        self.used
    }

    /// `None` while more work remains.
    pub fn run<F: FnMut(f64) -> Option<f64>>(&mut self, f: &mut F, budget: u32) -> Option<Result<Integral, Failure>> {
        if self.done.is_none() {
            if let Err(e) = self.work(f, budget) {
                self.done = Some(Err(e));
            }
        }
        self.done
    }

    fn work<F: FnMut(f64) -> Option<f64>>(&mut self, f: &mut F, budget: u32) -> Result<(), Failure> {
        let mut spent = 0u32;
        let limit = self.limits.max_evaluations;
        let mut at = |used: &mut u32, x: f64| -> Result<f64, Failure> {
            if *used >= limit {
                return Err(Failure::Budget);
            }
            *used += 1;
            f(x).filter(|y| y.is_finite()).ok_or(Failure::Undefined)
        };
        while self.init < 3 {
            if spent >= budget {
                return Ok(());
            }
            let x = [self.lo, 0.5 * (self.lo + self.hi), self.hi][usize::from(self.init)];
            self.first[usize::from(self.init)] = at(&mut self.used, x)?;
            self.init += 1;
            spent += 1;
            if self.init == 3 {
                let [fa, fm, fb] = self.first;
                let whole = (self.hi - self.lo) / 6.0 * (fa + 4.0 * fm + fb);
                let tolerance = self.limits.tolerance * whole.abs().max(1.0);
                self.stack[0] = (self.lo, self.hi, fa, fm, fb, whole, tolerance, 0);
                self.top = 1;
            }
        }
        while self.top > 0 {
            if spent + 2 > budget {
                return Ok(());
            }
            self.top -= 1;
            let (l, h, fl, fm, fh, estimate, tol, depth) = self.stack[self.top];
            let m = 0.5 * (l + h);
            let flm = at(&mut self.used, 0.5 * (l + m))?;
            let fmh = at(&mut self.used, 0.5 * (m + h))?;
            spent += 2;
            let left = (m - l) / 6.0 * (fl + 4.0 * flm + fm);
            let right = (h - m) / 6.0 * (fm + 4.0 * fmh + fh);
            let delta = left + right - estimate;
            // At the depth cap the segment is accepted, but its error estimate
            // still counts: the final check rejects an untrustworthy total.
            if delta.abs() <= 15.0 * tol || depth >= DEPTH || (h - l) <= 4.0 * f64::EPSILON * h.abs().max(1.0) {
                self.total += left + right + delta / 15.0;
                self.error += delta.abs() / 15.0;
                continue;
            }
            if self.top + 2 > self.stack.len() {
                return Err(Failure::NotConverged);
            }
            self.stack[self.top] = (m, h, fm, fmh, fh, right, 0.5 * tol, depth + 1);
            self.stack[self.top + 1] = (l, m, fl, flm, fm, left, 0.5 * tol, depth + 1);
            self.top += 2;
        }
        if !self.total.is_finite() {
            return Err(Failure::Undefined);
        }
        if self.error > ACCEPT * self.total.abs().max(1.0) {
            return Err(Failure::NotConverged);
        }
        self.done = Some(Ok(Integral { value: self.sign * self.total, error: self.error, evaluations: self.used }));
        Ok(())
    }
}
