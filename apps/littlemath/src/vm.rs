//! Stack machine for [`Program`]. Each instruction runs at most once except
//! for the bounded loops in `nCr`/`nPr`/`!`, so one evaluation costs at most
//! [`crate::MAX_CODE`] instructions plus those loops.
use crate::MathError;
use crate::compile::{F1, F2, Op, Program, VARIABLES};
use crate::real::Real;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Angle {
    Rad,
    Deg,
}

#[derive(Clone, Copy, Debug)]
pub struct Vars<R> {
    pub values: [R; VARIABLES.len()],
}

impl<R: Real> Vars<R> {
    pub fn new() -> Self {
        Self {
            values: [R::ZERO; VARIABLES.len()],
        }
    }

    pub fn with(mut self, slot: u8, value: R) -> Self {
        self.values[usize::from(slot)] = value;
        self
    }
}

impl<R: Real> Default for Vars<R> {
    fn default() -> Self {
        Self::new()
    }
}

/// Largest argument of `!` before the result overflows f64.
pub const MAX_FACTORIAL: f64 = 170.0;
/// Above this many multiplications nCr/nPr switch to log-gamma.
const COMBINATION_LOOP: f64 = 256.0;

fn is_int<R: Real>(v: R) -> bool {
    v.is_finite() && v.trunc() == v
}

fn finite<R: Real>(result: R) -> Result<R, MathError> {
    if result.is_finite() {
        Ok(result)
    } else if result.is_nan() {
        Err(MathError::Undefined)
    } else {
        Err(MathError::Overflow)
    }
}

fn deg_to_rad<R: Real>(v: R) -> R {
    v * R::from_f64(core::f64::consts::PI / 180.0)
}

fn rad_to_deg<R: Real>(v: R) -> R {
    v * R::from_f64(180.0 / core::f64::consts::PI)
}

/// Degree trigonometry with exact results on multiples of 90°.
fn degree_trig<R: Real>(f: F1, x: R) -> Result<R, MathError> {
    let reduced = x.fmod(R::from_f64(360.0));
    let quarter = reduced / R::from_f64(90.0);
    if is_int(quarter) {
        // 0, 1, 2, 3 quarter turns (negative inputs fold into this range).
        let q = ((quarter.to_f64() as i64 % 4) + 4) % 4;
        let (s, c) = [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][q as usize];
        return match f {
            F1::Sin => Ok(R::from_f64(s)),
            F1::Cos => Ok(R::from_f64(c)),
            _ if c == 0.0 => Err(MathError::Domain),
            _ => Ok(R::from_f64(s / c)),
        };
    }
    let r = deg_to_rad(reduced);
    Ok(match f {
        F1::Sin => r.sin(),
        F1::Cos => r.cos(),
        _ => r.tan(),
    })
}

fn factorial<R: Real>(x: R) -> Result<R, MathError> {
    if x.is_nan() {
        return Err(MathError::Undefined);
    }
    if is_int(x) {
        if x < R::ZERO {
            return Err(MathError::Domain);
        }
        if x.to_f64() > MAX_FACTORIAL {
            return Err(MathError::Overflow);
        }
        let mut product = R::ONE;
        let mut k = R::from_f64(2.0);
        while k <= x {
            product = product * k;
            k = k + R::ONE;
        }
        return finite(product);
    }
    finite((x + R::ONE).gamma())
}

fn combination<R: Real>(n: R, r: R, permutation: bool) -> Result<R, MathError> {
    if !is_int(n) || !is_int(r) || n < R::ZERO || r < R::ZERO {
        return Err(MathError::Domain);
    }
    if r > n {
        return Ok(R::ZERO);
    }
    let (nf, rf) = (n.to_f64(), r.to_f64());
    let k = if permutation { rf } else { rf.min(nf - rf) };
    if k > COMBINATION_LOOP {
        let ln = libm::lgamma(nf + 1.0) - libm::lgamma(nf - rf + 1.0)
            - if permutation { 0.0 } else { libm::lgamma(rf + 1.0) };
        return finite(R::from_f64(libm::round(libm::exp(ln))));
    }
    let mut value = 1.0f64;
    let mut i = 0.0;
    while i < k {
        value = if permutation {
            value * (nf - i)
        } else {
            value * (nf - i) / (i + 1.0)
        };
        i += 1.0;
    }
    finite(R::from_f64(if permutation { value } else { libm::round(value) }))
}

fn unary<R: Real>(f: F1, x: R, angle: Angle) -> Result<R, MathError> {
    use F1::*;
    let one = R::ONE;
    let r = match f {
        Sin | Cos | Tan if angle == Angle::Deg => return degree_trig(f, x),
        Sin => x.sin(),
        Cos => x.cos(),
        Tan => x.tan(),
        Asin | Acos if x.abs() > one => return Err(MathError::Domain),
        Asin => x.asin(),
        Acos => x.acos(),
        Atan => x.atan(),
        Sinh => x.sinh(),
        Cosh => x.cosh(),
        Tanh => x.tanh(),
        Asinh => x.asinh(),
        Acosh if x < one => return Err(MathError::Domain),
        Acosh => x.acosh(),
        Atanh if x.abs() >= one => return Err(MathError::Domain),
        Atanh => x.atanh(),
        Exp => x.exp(),
        Ln | Log10 | Log2 if x <= R::ZERO => return Err(MathError::Domain),
        Ln => x.ln(),
        Log10 => x.log10(),
        Log2 => x.log2(),
        Sqrt if x < R::ZERO => return Err(MathError::Domain),
        Sqrt => x.sqrt(),
        Cbrt => x.cbrt(),
        Abs => x.abs(),
        Floor => x.floor(),
        Ceil => x.ceil(),
        Round => x.round(),
        Trunc => x.trunc(),
        Sign => {
            if x > R::ZERO {
                one
            } else if x < R::ZERO {
                -one
            } else {
                R::ZERO
            }
        }
        Gamma if x <= R::ZERO && is_int(x) => return Err(MathError::Domain),
        Gamma => x.gamma(),
    };
    let r = match f {
        Asin | Acos | Atan if angle == Angle::Deg => rad_to_deg(r),
        _ => r,
    };
    finite(r)
}

fn power<R: Real>(base: R, exponent: R) -> Result<R, MathError> {
    if base == R::ZERO && exponent < R::ZERO {
        return Err(MathError::DivZero);
    }
    if base < R::ZERO && !is_int(exponent) {
        return Err(MathError::Domain);
    }
    finite(base.pow(exponent))
}

fn binary<R: Real>(f: F2, a: R, b: R, angle: Angle) -> Result<R, MathError> {
    use F2::*;
    let r = match f {
        Atan2 => {
            if a == R::ZERO && b == R::ZERO {
                return Err(MathError::Undefined);
            }
            let r = a.atan2(b);
            if angle == Angle::Deg { rad_to_deg(r) } else { r }
        }
        Min => {
            if a <= b { a } else { b }
        }
        Max => {
            if a >= b { a } else { b }
        }
        // Floored modulo: the result has the sign of the divisor.
        Mod => {
            if b == R::ZERO {
                return Err(MathError::DivZero);
            }
            let m = a.fmod(b);
            if m != R::ZERO && ((m < R::ZERO) != (b < R::ZERO)) { m + b } else { m }
        }
        // root(x, n): real n-th root, defined for negative x when n is odd.
        Root => {
            if b == R::ZERO {
                return Err(MathError::DivZero);
            }
            if a < R::ZERO {
                let odd = is_int(b) && (b.to_f64() as i64) % 2 != 0;
                if !odd {
                    return Err(MathError::Domain);
                }
                -(-a).pow(R::ONE / b)
            } else {
                a.pow(R::ONE / b)
            }
        }
        LogBase => {
            if a <= R::ZERO || b <= R::ZERO || b == R::ONE {
                return Err(MathError::Domain);
            }
            a.ln() / b.ln()
        }
        Ncr => return combination(a, b, false),
        Npr => return combination(a, b, true),
        Pow => return power(a, b),
    };
    finite(r)
}

/// Evaluate `program` with `vars`. The program must come from
/// [`crate::compile`]; its stack bound has already been verified.
pub fn eval<R: Real>(program: &Program, vars: &Vars<R>, angle: Angle) -> Result<R, MathError> {
    let ops = program.ops();
    if ops.is_empty() {
        return Err(MathError::Syntax(0));
    }
    let mut stack = [R::ZERO; crate::MAX_STACK];
    let mut sp = 0usize;
    let mut pc = 0usize;
    macro_rules! pop {
        () => {{
            sp -= 1;
            stack[sp]
        }};
    }
    while pc < ops.len() {
        let op = ops[pc];
        pc += 1;
        let value = match op {
            Op::Const(i) => R::from_f64(program.constant(i)),
            Op::Var(slot) => vars.values[usize::from(slot)],
            Op::Jz(target) => {
                if pop!() == R::ZERO {
                    pc = usize::from(target);
                }
                continue;
            }
            Op::Jmp(target) => {
                pc = usize::from(target);
                continue;
            }
            Op::Neg => -pop!(),
            Op::Fact => factorial(pop!())?,
            Op::Pct => pop!() / R::from_f64(100.0),
            Op::F1(f) => unary(f, pop!(), angle)?,
            _ => {
                let b = pop!();
                let a = pop!();
                let truth = |c: bool| if c { R::ONE } else { R::ZERO };
                match op {
                    Op::Add => finite(a + b)?,
                    Op::Sub => finite(a - b)?,
                    Op::Mul => finite(a * b)?,
                    Op::Div => {
                        if b == R::ZERO {
                            return Err(MathError::DivZero);
                        }
                        finite(a / b)?
                    }
                    Op::Pow => power(a, b)?,
                    Op::AddPct => finite(a + a * b)?,
                    Op::SubPct => finite(a - a * b)?,
                    Op::Lt => truth(a < b),
                    Op::Le => truth(a <= b),
                    Op::Gt => truth(a > b),
                    Op::Ge => truth(a >= b),
                    Op::Eq => truth(a == b),
                    Op::Ne => truth(a != b),
                    Op::F2(f) => binary(f, a, b, angle)?,
                    _ => unreachable!(),
                }
            }
        };
        stack[sp] = value;
        sp += 1;
    }
    let result = stack[0];
    if result.is_nan() {
        return Err(MathError::Undefined);
    }
    // Normalise negative zero for display and comparisons.
    Ok(if result == R::ZERO { R::ZERO } else { result })
}
