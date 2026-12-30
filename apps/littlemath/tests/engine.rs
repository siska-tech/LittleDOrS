//! Parser, VM, error and limit tests. Reference values are closed forms
//! evaluated with the host `std` f64 library (an independent implementation
//! from the `libm` code the engine runs).
use littlemath::analysis::{self, Failure, Limits};
use littlemath::compile::{ANS, MEM, X};
use littlemath::integer::{self, Base, Word};
use littlemath::{Angle, MathError, Vars, compile, eval, format};

fn calc(src: &str) -> Result<f64, MathError> {
    calc_with(src, 0.0, Angle::Rad)
}

fn calc_with(src: &str, x: f64, angle: Angle) -> Result<f64, MathError> {
    let program = compile(src)?;
    eval(&program, &Vars::new().with(X, x), angle)
}

fn close(src: &str, want: f64) {
    let got = calc(src).unwrap_or_else(|e| panic!("{src}: {e:?}"));
    let tol = 1e-12 * want.abs().max(1.0);
    assert!((got - want).abs() <= tol, "{src}: got {got}, want {want}");
}

#[test]
fn precedence_and_associativity() {
    close("1+2*3", 7.0);
    close("(1+2)*3", 9.0);
    close("2^3^2", 512.0);
    close("-2^2", -4.0);
    close("(-2)^2", 4.0);
    close("2^-1", 0.5);
    close("10-4-3", 3.0);
    close("64/4/2", 8.0);
    close("2*-3", -6.0);
    close("--3", 3.0);
    close("3!", 6.0);
    close("2·3×4÷8", 3.0);
    close("5²", 25.0);
    close("√16", 4.0);
    close("√2·√2", 2.0);
    close("1 < 2", 1.0);
    close("2 <= 1", 0.0);
    close("3 = 3", 1.0);
    close("3 <> 3", 0.0);
}

#[test]
fn implicit_multiplication() {
    close("2pi", 2.0 * std::f64::consts::PI);
    close("2(3+4)", 14.0);
    close("(1+1)(2+2)", 8.0);
    close("2sin(0)", 0.0);
    close("3√4", 6.0);
    assert_eq!(calc("2 3"), Err(MathError::Syntax(2)));
    assert_eq!(calc("(2)3"), Err(MathError::Syntax(3)));
    assert_eq!(calc_with("2x^2", 3.0, Angle::Rad), Ok(18.0));
}

#[test]
fn percent_semantics() {
    close("200+10%", 220.0);
    close("200-10%", 180.0);
    close("50%", 0.5);
    close("200*10%", 20.0);
    close("200+10%*2", 200.2);
}

#[test]
fn functions_and_constants() {
    close("sin(pi/2)", 1.0);
    close("cos(0)", 1.0);
    close("ln(e)", 1.0);
    close("log(1000)", 3.0);
    close("log(8,2)", 3.0);
    close("log2(1024)", 10.0);
    close("exp(1)", std::f64::consts::E);
    close("sqrt(2)", std::f64::consts::SQRT_2);
    close("cbrt(-27)", -3.0);
    close("root(-32,5)", -2.0);
    close("abs(-3.5)", 3.5);
    close("floor(-2.5)", -3.0);
    close("ceil(-2.5)", -2.0);
    close("round(2.5)", 3.0);
    close("mod(-1,3)", 2.0);
    close("mod(7,-3)", -2.0);
    close("ncr(5,2)", 10.0);
    close("npr(5,2)", 20.0);
    close("ncr(52,5)", 2_598_960.0);
    close("min(3,1,2)", 1.0);
    close("max(3,1,2)", 3.0);
    close("sum(1,2,3,4)", 10.0);
    close("avg(1,2,3,4)", 2.5);
    close("if(1>0, 5, ln(0))", 5.0);
    close("if(0, ln(0), 7)", 7.0);
    close("gamma(5)", 24.0);
    close("0.5!", std::f64::consts::PI.sqrt() / 2.0);
    close("atan2(1,1)", std::f64::consts::FRAC_PI_4);
    close("1e3+1E-3", 1000.001);
    close("2e", 2.0 * std::f64::consts::E);
    close(".5+1.", 1.5);
}

#[test]
fn degree_mode_is_exact_on_quarter_turns() {
    for (src, want) in [("sin(180)", 0.0), ("cos(90)", 0.0), ("sin(-90)", -1.0),
        ("cos(360)", 1.0), ("sin(30)", 0.5), ("tan(45)", 1.0), ("asin(1)", 90.0)] {
        let got = calc_with(src, 0.0, Angle::Deg).unwrap();
        assert!((got - want).abs() < 1e-12, "{src}: {got}");
    }
    assert_eq!(calc_with("tan(90)", 0.0, Angle::Deg), Err(MathError::Domain));
    assert_eq!(calc_with("tan(-270)", 0.0, Angle::Deg), Err(MathError::Domain));
}

#[test]
fn errors_are_reported_not_hidden() {
    assert_eq!(calc("1/0"), Err(MathError::DivZero));
    assert_eq!(calc("mod(1,0)"), Err(MathError::DivZero));
    assert_eq!(calc("0^-1"), Err(MathError::DivZero));
    assert_eq!(calc("sqrt(-1)"), Err(MathError::Domain));
    assert_eq!(calc("ln(0)"), Err(MathError::Domain));
    assert_eq!(calc("log(-1)"), Err(MathError::Domain));
    assert_eq!(calc("asin(2)"), Err(MathError::Domain));
    assert_eq!(calc("(-8)^(1/3)"), Err(MathError::Domain));
    assert_eq!(calc("(-1)!"), Err(MathError::Domain));
    assert_eq!(calc("171!"), Err(MathError::Overflow));
    assert_eq!(calc("10^400"), Err(MathError::Overflow));
    assert_eq!(calc("exp(1000)"), Err(MathError::Overflow));
    assert_eq!(calc("1e308*10"), Err(MathError::Overflow));
    assert_eq!(calc("foo(1)"), Err(MathError::UnknownName(0)));
    assert_eq!(calc("sin(1,2)"), Err(MathError::Arity(0)));
    assert_eq!(calc("atan2(1)"), Err(MathError::Arity(0)));
    assert_eq!(calc("1+"), Err(MathError::Syntax(2)));
    assert_eq!(calc(""), Err(MathError::Syntax(0)));
    assert_eq!(calc("(1"), Err(MathError::Syntax(2)));
    assert_eq!(calc("1)"), Err(MathError::Syntax(1)));
    assert_eq!(calc("1..2"), Err(MathError::Syntax(2)));
    assert_eq!(calc("#"), Err(MathError::Syntax(0)));
    assert_eq!(calc("sin"), Err(MathError::Syntax(3)));
    assert_eq!(calc("abcdefghijklmn"), Err(MathError::UnknownName(0)));
}

#[test]
fn limits_are_enforced() {
    let deep = "(".repeat(40) + "1" + &")".repeat(40);
    assert_eq!(calc(&deep), Err(MathError::TooDeep));
    let ok = "(".repeat(20) + "1" + &")".repeat(20);
    assert_eq!(calc(&ok), Ok(1.0));
    let long = "1+".repeat(200) + "1";
    assert_eq!(calc(&long), Err(MathError::TooLong));
    // 33 distinct constants exceed the pool.
    let pool: Vec<String> = (1..=33).map(|i| format!("{i}")).collect();
    assert_eq!(calc(&pool.join("+")), Err(MathError::TooComplex));
    // Right-nested powers need one stack slot per operand.
    let tower = (0..40).map(|_| "x").collect::<Vec<_>>().join("^");
    assert!(matches!(calc(&tower), Err(MathError::TooComplex | MathError::TooDeep)));
    // Every byte sequence either compiles or fails cleanly.
    let mut seed = 0x1234_5678u32;
    let alphabet = b"0123456789.+-*/^%!()x,eE pisnco<>=";
    for _ in 0..20_000 {
        let mut text = Vec::new();
        for _ in 0..(seed % 24) {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            text.push(alphabet[(seed as usize) % alphabet.len()]);
        }
        let src = String::from_utf8(text).unwrap();
        if let Ok(program) = compile(&src) {
            assert!(program.max_stack() <= littlemath::MAX_STACK);
            let _ = eval(&program, &Vars::new().with(X, 0.7), Angle::Rad);
            let _ = eval::<f32>(&program, &Vars::new().with(X, 0.7), Angle::Rad);
        }
    }
}

#[test]
fn variables_ans_and_memory() {
    let program = compile("ans*2+m").unwrap();
    let vars = Vars::new().with(ANS, 21.0).with(MEM, 0.5);
    assert_eq!(eval(&program, &vars, Angle::Rad), Ok(42.5));
    assert!(program.uses(ANS) && !program.uses(X));
}

#[test]
fn display_format() {
    let mut buf = [0; format::MAX_TEXT];
    let cases = [
        (0.1 + 0.2, "0.3"),
        (1.0 / 3.0, "0.333333333333"),
        (2.0 / 3.0, "0.666666666667"),
        (123456789012.0, "123456789012"),
        (1234567890123.0, "1.23456789012E12"),
        (-0.000012345, "-0.000012345"),
        (0.0000012345, "1.2345E-6"),
        (100.0, "100"),
        (-2.5, "-2.5"),
        (6.02214076e23, "6.02214076E23"),
        (0.0, "0"),
    ];
    for (value, want) in cases {
        assert_eq!(format::real(value, 12, &mut buf), want, "{value}");
    }
}

#[test]
fn programmer_mode() {
    let w8s = Word { bits: 8, signed: true };
    let w8u = Word { bits: 8, signed: false };
    let w32u = Word { bits: 32, signed: false };
    let w64s = Word { bits: 64, signed: true };
    let ev = |s: &str, w: Word, b: Base| integer::eval(s, w, b, 0);
    assert_eq!(ev("0xFF", w8s, Base::Dec).map(|o| (w8s.value(o.raw), o.overflow)), Ok((-1, false)));
    assert_eq!(ev("127+1", w8s, Base::Dec).map(|o| (w8s.value(o.raw), o.overflow)), Ok((-128, true)));
    assert_eq!(ev("255+1", w8u, Base::Dec).map(|o| (o.raw, o.overflow)), Ok((0, true)));
    assert_eq!(ev("3-5", w8u, Base::Dec).map(|o| (o.raw, o.overflow)), Ok((254, true)));
    assert_eq!(ev("FF and 0F", w8u, Base::Hex).map(|o| o.raw), Ok(0x0f));
    assert_eq!(ev("0b1010 | 0b0101", w8u, Base::Dec).map(|o| o.raw), Ok(15));
    assert_eq!(ev("0xF0 ^ 0xFF", w8u, Base::Dec).map(|o| o.raw), Ok(0x0f));
    assert_eq!(ev("~0", w32u, Base::Dec).map(|o| (o.raw, o.overflow)), Ok((0xffff_ffff, false)));
    assert_eq!(ev("1 << 7", w8s, Base::Dec).map(|o| (w8s.value(o.raw), o.overflow)), Ok((-128, true)));
    assert_eq!(ev("-128 >> 1", w8s, Base::Dec).map(|o| w8s.value(o.raw)), Ok(-64));
    assert_eq!(ev("0x80 >> 1", w8u, Base::Dec).map(|o| o.raw), Ok(0x40));
    assert_eq!(ev("1 << 8", w8u, Base::Dec), Err(MathError::Domain));
    assert_eq!(ev("0x81 rol 1", w8u, Base::Dec).map(|o| (o.raw, o.overflow)), Ok((0x03, false)));
    assert_eq!(ev("0x81 ror 1", w8u, Base::Dec).map(|o| o.raw), Ok(0xc0));
    assert_eq!(ev("0x81 rol 0", w8u, Base::Dec).map(|o| o.raw), Ok(0x81));
    assert_eq!(ev("1 ror 1", w8s, Base::Dec).map(|o| (w8s.value(o.raw), o.overflow)), Ok((-128, false)));
    assert_eq!(ev("0x80000001 rol 4", w32u, Base::Dec).map(|o| o.raw), Ok(0x18));
    assert_eq!(ev("1 ror 1", w64s, Base::Dec).map(|o| w64s.value(o.raw)), Ok(i64::MIN as i128));
    assert_eq!(ev("1 rol 8", w8u, Base::Dec), Err(MathError::Domain));
    assert_eq!(ev("1 ror -1", w8u, Base::Dec), Err(MathError::Domain));
    assert_eq!(ev("7 / 0", w8u, Base::Dec), Err(MathError::DivZero));
    assert_eq!(ev("-7 / 2", w8s, Base::Dec).map(|o| w8s.value(o.raw)), Ok(-3));
    assert_eq!(ev("-7 % 2", w8s, Base::Dec).map(|o| w8s.value(o.raw)), Ok(-1));
    assert_eq!(ev("17", w8u, Base::Oct).map(|o| o.raw), Ok(15));
    assert_eq!(ev("12", w8u, Base::Bin), Err(MathError::Syntax(0)));
    assert_eq!(ev("9223372036854775807+1", w64s, Base::Dec).map(|o| (w64s.value(o.raw), o.overflow)),
        Ok((i64::MIN as i128, true)));
    assert_eq!(ev("0xFFFFFFFFFFFFFFFF", w64s, Base::Dec).map(|o| w64s.value(o.raw)), Ok(-1));
    assert_eq!(ev("0x1FFFFFFFFFFFFFFFF", w64s, Base::Dec), Err(MathError::Overflow));
    let mut buf = [0; 96];
    assert_eq!(integer::format(0xa5, w8u, Base::Bin, &mut buf), "1010 0101");
    assert_eq!(integer::format(0xff, w8s, Base::Dec, &mut buf), "-1");
    assert_eq!(integer::format(1_234_567, w32u, Base::Dec, &mut buf), "1,234,567");
    assert_eq!(integer::format(0xdead_beef, w32u, Base::Hex, &mut buf), "DEAD BEEF");
    assert_eq!(integer::format(u64::MAX, w64s, Base::Bin, &mut buf).len(), 64 + 15);
}

fn f(src: &str) -> impl FnMut(f64) -> Option<f64> {
    let program = compile(src).unwrap();
    move |x| eval(&program, &Vars::new().with(X, x), Angle::Rad).ok()
}

#[test]
fn roots() {
    let r = analysis::find_root(&mut f("x^2-2"), 0.0, 3.0, Limits::DEFAULT).unwrap();
    assert!((r.x - 2f64.sqrt()).abs() < 1e-12, "{r:?}");
    let r = analysis::find_root(&mut f("cos(x)-x"), 0.0, 1.0, Limits::DEFAULT).unwrap();
    assert!((r.x - 0.739_085_133_215_160_6).abs() < 1e-12);
    let r = analysis::find_root(&mut f("x^3-x"), -2.0, 2.0, Limits::DEFAULT).unwrap();
    assert!((r.x + 1.0).abs() < 1e-12);
    // Exact zero on a scan node is found without bracketing.
    let r = analysis::find_root(&mut f("x"), -1.0, 1.0, Limits::DEFAULT).unwrap();
    assert_eq!(r.x, 0.0);
    // A pole is not a root.
    assert_eq!(analysis::find_root(&mut f("1/x"), -1.0, 1.3, Limits::DEFAULT), Err(Failure::Discontinuous));
    assert_eq!(analysis::find_root(&mut f("tan(x)"), 1.0, 2.0, Limits::DEFAULT), Err(Failure::Discontinuous));
    assert_eq!(analysis::find_root(&mut f("x^2+1"), -3.0, 3.0, Limits::DEFAULT), Err(Failure::NoSignChange));
    assert_eq!(analysis::find_root(&mut f("x"), 1.0, 1.0, Limits::DEFAULT), Err(Failure::Interval));
    let tight = Limits { max_evaluations: 10, ..Limits::DEFAULT };
    assert_eq!(analysis::find_root(&mut f("x^2-2"), 0.0, 3.0, tight), Err(Failure::Budget));
}

#[test]
fn multiple_tangent_and_steep_zeros() {
    // Multiple zeros: the first in the range, scanning from the left; the
    // user narrows the bounds to reach the next one.
    let r = analysis::find_root(&mut f("(x+2)(x-1)(x-3)"), -2.5, 4.3, Limits::DEFAULT).unwrap();
    assert!((r.x + 2.0).abs() < 1e-12, "{r:?}");
    let r = analysis::find_root(&mut f("(x+2)(x-1)(x-3)"), -1.7, 4.3, Limits::DEFAULT).unwrap();
    assert!((r.x - 1.0).abs() < 1e-12, "{r:?}");
    let r = analysis::find_root(&mut f("(x+2)(x-1)(x-3)"), 1.3, 4.3, Limits::DEFAULT).unwrap();
    assert!((r.x - 3.0).abs() < 1e-12, "{r:?}");
    // Odd multiplicity changes sign: found, to the flatness the triple
    // zero allows (|f| < eps near 1 for |x-1| < ~6e-6).
    let r = analysis::find_root(&mut f("(x-1)^3"), -0.3, 2.9, Limits::DEFAULT).unwrap();
    assert!((r.x - 1.0).abs() < 1e-5, "{r:?}");
    // Tangent (even multiplicity) zero has no sign change: honestly
    // reported as such, never invented; Minimum finds the touching point.
    assert_eq!(analysis::find_root(&mut f("(x-1)^2"), -0.3, 2.9, Limits::DEFAULT), Err(Failure::NoSignChange));
    let p = analysis::find_extremum(&mut f("(x-1)^2"), -0.3, 2.9, false, Limits::DEFAULT).unwrap();
    assert!((p.x - 1.0).abs() < 1e-6 && p.y.abs() < 1e-12, "{p:?}");
    // Steep: the whole sign change happens within 1e-3 of the root.
    let r = analysis::find_root(&mut f("atan(1000(x-0.3))"), -1.0, 1.7, Limits::DEFAULT).unwrap();
    assert!((r.x - 0.3).abs() < 1e-12, "{r:?}");
    let r = analysis::find_root(&mut f("exp(10x)-1e6"), -2.0, 2.3, Limits::DEFAULT).unwrap();
    assert!((r.x - 1e6f64.ln() / 10.0).abs() < 1e-12, "{r:?}");
    // ln and exp zeros.
    let r = analysis::find_root(&mut f("ln(x)"), 0.1, 7.3, Limits::DEFAULT).unwrap();
    assert!((r.x - 1.0).abs() < 1e-12, "{r:?}");
    // NaN/undefined regions (sqrt of negatives) are skipped, not joined.
    let r = analysis::find_root(&mut f("sqrt(x)-1"), -3.0, 4.3, Limits::DEFAULT).unwrap();
    assert!((r.x - 1.0).abs() < 1e-12, "{r:?}");
    // Overflow (Inf) is undefined, never a root.
    assert!(analysis::find_root(&mut f("exp(1000x)"), 0.5, 1.3, Limits::DEFAULT).is_err());
}

#[test]
fn extrema() {
    let p = analysis::find_extremum(&mut f("(x-1)^2+3"), -2.0, 4.0, false, Limits::DEFAULT).unwrap();
    assert!((p.x - 1.0).abs() < 1e-6 && (p.y - 3.0).abs() < 1e-12, "{p:?}");
    let p = analysis::find_extremum(&mut f("sin(x)"), 0.0, 3.0, true, Limits::DEFAULT).unwrap();
    assert!((p.x - std::f64::consts::FRAC_PI_2).abs() < 1e-6 && (p.y - 1.0).abs() < 1e-12);
    // Monotone functions have no interior extremum.
    assert_eq!(analysis::find_extremum(&mut f("x"), 0.0, 1.0, false, Limits::DEFAULT), Err(Failure::Boundary));
    assert_eq!(analysis::find_extremum(&mut f("exp(x)"), 0.0, 1.0, true, Limits::DEFAULT), Err(Failure::Boundary));
}

#[test]
fn derivatives() {
    let d = analysis::derivative(&mut f("x^3"), 2.0).unwrap();
    assert!((d - 12.0).abs() < 1e-8, "{d}");
    let d = analysis::derivative(&mut f("sin(x)"), 1.0).unwrap();
    assert!((d - 1f64.cos()).abs() < 1e-9);
    let d = analysis::derivative(&mut f("exp(x)"), 3.0).unwrap();
    assert!((d - 3f64.exp()).abs() < 1e-7 * 3f64.exp());
    assert_eq!(analysis::derivative(&mut f("abs(x)"), 0.0), Err(Failure::Discontinuous));
    assert_eq!(analysis::derivative(&mut f("sqrt(x)"), 0.0), Err(Failure::Undefined));
    assert!(analysis::derivative(&mut f("floor(x)"), 1.0).is_err());
}

#[test]
fn integrals() {
    let cases = [
        ("x^2", 0.0, 3.0, 9.0),
        ("sin(x)", 0.0, std::f64::consts::PI, 2.0),
        ("exp(x)", 0.0, 1.0, std::f64::consts::E - 1.0),
        ("1/x", 1.0, std::f64::consts::E, 1.0),
        ("1/(1+x^2)", -1.0, 1.0, std::f64::consts::FRAC_PI_2),
        ("sqrt(1-x^2)", -1.0, 1.0, std::f64::consts::FRAC_PI_2),
        ("x^2", 3.0, 0.0, -9.0),
    ];
    for (src, a, b, want) in cases {
        let r = analysis::integrate(&mut f(src), a, b, Limits::DEFAULT).unwrap_or_else(|e| panic!("{src}: {e:?}"));
        assert!((r.value - want).abs() < 1e-8, "{src}: {} vs {want}", r.value);
    }
    assert_eq!(analysis::integrate(&mut f("1/x"), -1.0, 1.0, Limits::DEFAULT), Err(Failure::Undefined));
    assert_eq!(analysis::integrate(&mut f("ln(x)"), 0.0, 1.0, Limits::DEFAULT), Err(Failure::Undefined));
    let tight = Limits { max_evaluations: 50, ..Limits::DEFAULT };
    assert_eq!(analysis::integrate(&mut f("sin(50x)"), 0.0, 10.0, tight), Err(Failure::Budget));
}

#[test]
fn exact_literals_round_trip_bit_for_bit() {
    // Pocket Sheet writes referenced values with format::exact; the lexer's
    // parser must read every one back unchanged, and the form is short.
    use littlemath::format::{MAX_TEXT, exact, parse};
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut values = vec![0.1, 0.2, 0.1 + 0.2, 1.0 / 3.0, -2.5, 1e-300, 1.7976931348623157e308, 5e-324, 123456789012345680.0, 0.0];
    for _ in 0..20_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let v = f64::from_bits(state);
        if v.is_finite() {
            values.push(v);
        }
    }
    for v in values {
        let mut b = [0; MAX_TEXT];
        let s = exact(v, &mut b);
        assert_eq!(parse(s), Some(v), "{v:e} -> {s}");
        assert!(v == 0.0 || parse(s).unwrap().to_bits() == v.to_bits());
        // Through the full compiler too (a negative literal is unary minus).
        let src = format!("({s})");
        let got: f64 = eval(&compile(&src).unwrap(), &Vars::<f64>::new(), Angle::Rad).unwrap();
        assert!(got == v, "{v:e} -> {s} -> {got:e}");
    }
    let mut b = [0; MAX_TEXT];
    assert_eq!(exact(0.1, &mut b), "0.1");
    assert_eq!(exact(0.1 + 0.2, &mut b), "0.30000000000000004");
}
