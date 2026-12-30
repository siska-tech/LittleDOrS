//! Reference corpus. The reference is the host `std` f64 library (MSVC CRT
//! or glibc), an implementation independent of the `libm` crate that the
//! engine runs on every target. Errors are reported in ULP of the f64
//! reference and as relative error; the report table is printed with
//! `cargo test -p littlemath --test accuracy -- --nocapture`.
use littlemath::compile::{T, X};
use littlemath::{Angle, Vars, compile, eval};

struct Case {
    class: &'static str,
    src: &'static str,
    reference: fn(f64) -> f64,
    lo: f64,
    hi: f64,
    /// Allowed max relative error for f64 and f32.
    tol64: f64,
    tol32: f64,
}

fn ulps(a: f64, b: f64) -> f64 {
    if a == b {
        return 0.0;
    }
    let spacing = (b.abs() * f64::EPSILON).max(f64::MIN_POSITIVE);
    (a - b).abs() / spacing
}

const CASES: &[Case] = &[
    Case { class: "polynomial", src: "x^3-2x^2+x-5", reference: |x| x.powi(3) - 2.0 * x * x + x - 5.0, lo: -10.0, hi: 10.0, tol64: 1e-14, tol32: 2e-6 },
    Case { class: "polynomial", src: "(x-1)(x-2)(x-3)", reference: |x| (x - 1.0) * (x - 2.0) * (x - 3.0), lo: 0.0, hi: 4.0, tol64: 1e-13, tol32: 1e-5 },
    Case { class: "trigonometric", src: "sin(x)+cos(2x)", reference: |x| x.sin() + (2.0 * x).cos(), lo: -6.0, hi: 6.0, tol64: 1e-14, tol32: 1e-5 },
    Case { class: "trigonometric", src: "tan(x)", reference: |x| x.tan(), lo: -1.5, hi: 1.5, tol64: 1e-14, tol32: 2e-6 },
    Case { class: "exponential", src: "exp(-x^2/2)", reference: |x| (-x * x / 2.0).exp(), lo: -5.0, hi: 5.0, tol64: 1e-14, tol32: 2e-5 },
    Case { class: "exponential", src: "2^x", reference: |x| 2f64.powf(x), lo: -20.0, hi: 20.0, tol64: 1e-15, tol32: 2e-6 },
    Case { class: "logarithmic", src: "ln(x)", reference: |x| x.ln(), lo: -1.0, hi: 100.0, tol64: 1e-14, tol32: 2e-6 },
    Case { class: "logarithmic", src: "log(x)*x", reference: |x| x.log10() * x, lo: 0.5, hi: 50.0, tol64: 1e-14, tol32: 4e-6 },
    Case { class: "rational", src: "(x^2+1)/(x-0.5)", reference: |x| (x * x + 1.0) / (x - 0.5), lo: -3.0, hi: 3.0, tol64: 1e-14, tol32: 4e-6 },
    Case { class: "discontinuous", src: "floor(x)+sign(x)", reference: |x| x.floor() + if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }, lo: -3.3, hi: 3.3, tol64: 0.0, tol32: 0.0 },
    Case { class: "steep", src: "exp(10x)", reference: |x| (10.0 * x).exp(), lo: -2.0, hi: 2.0, tol64: 1e-14, tol32: 2e-5 },
    Case { class: "high-frequency", src: "sin(50x)", reference: |x| (50.0 * x).sin(), lo: 0.0, hi: 6.0, tol64: 1e-12, tol32: 2e-4 },
    Case { class: "restricted domain", src: "sqrt(4-x^2)", reference: |x| (4.0 - x * x).sqrt(), lo: -2.5, hi: 2.5, tol64: 1e-13, tol32: 1e-3 },
    Case { class: "restricted domain", src: "asin(x/2)", reference: |x| (x / 2.0).asin(), lo: -3.0, hi: 3.0, tol64: 1e-14, tol32: 2e-6 },
    Case { class: "special", src: "gamma(x)", reference: gamma_reference, lo: 0.3, hi: 8.0, tol64: 1e-12, tol32: 2e-5 },
];

/// Lanczos (g = 7, n = 9) gamma as an independent reference.
fn gamma_reference(x: f64) -> f64 {
    const G: [f64; 9] = [
        0.999_999_999_999_809_9, 676.520_368_121_885_1, -1_259.139_216_722_402_8,
        771.323_428_777_653_1, -176.615_029_162_140_6, 12.507_343_278_686_905,
        -0.138_571_095_265_720_12, 9.984_369_578_019_572e-6, 1.505_632_735_149_311_6e-7,
    ];
    let x = x - 1.0;
    let mut a = G[0];
    let t = x + 7.5;
    for (i, g) in G.iter().enumerate().skip(1) {
        a += g / (x + i as f64);
    }
    (2.0 * std::f64::consts::PI).sqrt() * t.powf(x + 0.5) * (-t).exp() * a
}

#[test]
fn corpus_matches_reference() {
    const SAMPLES: usize = 2001;
    println!("| class | expression | range | samples | undefined | f64 max rel | f64 max ULP | f32 max rel |");
    println!("|---|---|---|---:|---:|---:|---:|---:|");
    for case in CASES {
        let program = compile(case.src).unwrap();
        let (mut worst64, mut worst_ulp, mut worst32, mut undefined) = (0.0f64, 0.0f64, 0.0f64, 0);
        for i in 0..SAMPLES {
            let x = case.lo + (case.hi - case.lo) * i as f64 / (SAMPLES - 1) as f64;
            let want = (case.reference)(x);
            let got64 = eval(&program, &Vars::new().with(X, x), Angle::Rad);
            let got32 = eval::<f32>(&program, &Vars::new().with(X, x as f32), Angle::Rad);
            if !want.is_finite() {
                assert!(got64.is_err(), "{} at {x}: reference undefined but engine returned {got64:?}", case.src);
                undefined += 1;
                continue;
            }
            // Integer-valued step functions compare exactly away from jumps.
            let got64 = got64.unwrap_or_else(|e| panic!("{} at {x}: {e:?}", case.src));
            let scale = want.abs().max(1e-300);
            let rel = (got64 - want).abs() / scale.max(1.0);
            worst64 = worst64.max(rel);
            worst_ulp = worst_ulp.max(ulps(got64, want));
            if let Ok(v) = got32 {
                // f32 also carries the rounding of x itself.
                let want32 = (case.reference)(f64::from(x as f32));
                worst32 = worst32.max((f64::from(v) - want32).abs() / want32.abs().max(1.0));
            }
        }
        println!("| {} | `{}` | [{}, {}] | {SAMPLES} | {undefined} | {worst64:.2e} | {worst_ulp:.1} | {worst32:.2e} |",
            case.class, case.src, case.lo, case.hi);
        assert!(worst64 <= case.tol64, "{}: f64 {worst64:e}", case.src);
        assert!(worst32 <= case.tol32, "{}: f32 {worst32:e}", case.src);
    }
}

#[test]
fn polar_and_parametric_curves() {
    // Rose r = cos(3θ) and Lissajous x = sin(3t), y = sin(2t), via the t slot.
    let rose = compile("cos(3t)").unwrap();
    let lx = compile("sin(3t)").unwrap();
    let ly = compile("sin(2t)").unwrap();
    let mut worst = 0.0f64;
    for i in 0..=3600 {
        let t = i as f64 * std::f64::consts::TAU / 3600.0;
        let vars = Vars::new().with(T, t);
        let r = eval(&rose, &vars, Angle::Rad).unwrap();
        let (px, py) = (r * t.cos(), r * t.sin());
        let (rx, ry) = ((3.0 * t).cos() * t.cos(), (3.0 * t).cos() * t.sin());
        worst = worst.max((px - rx).abs()).max((py - ry).abs());
        let x = eval(&lx, &vars, Angle::Rad).unwrap();
        let y = eval(&ly, &vars, Angle::Rad).unwrap();
        worst = worst.max((x - (3.0 * t).sin()).abs()).max((y - (2.0 * t).sin()).abs());
    }
    println!("polar/parametric max abs error over 3601 samples: {worst:.2e}");
    assert!(worst < 1e-14);
}
