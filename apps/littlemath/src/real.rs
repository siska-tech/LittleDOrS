//! Number abstraction so the same bytecode runs in `f32` or `f64`.
//! Both instantiations use `libm` (the version Littwren already pins), so
//! RP2040, RP2350 and the host evaluate the same software algorithms.
use core::ops::{Add, Div, Mul, Neg, Sub};

pub trait Real:
    Copy
    + PartialOrd
    + PartialEq
    + Add<Output = Self>
    + Sub<Output = Self>
    + Mul<Output = Self>
    + Div<Output = Self>
    + Neg<Output = Self>
{
    const ZERO: Self;
    const ONE: Self;
    /// Largest integer below which every integer is exact.
    const EXACT_INT: f64;
    fn from_f64(v: f64) -> Self;
    fn to_f64(self) -> f64;
    fn is_finite(self) -> bool;
    fn is_nan(self) -> bool;
    fn abs(self) -> Self;
    fn floor(self) -> Self;
    fn ceil(self) -> Self;
    fn round(self) -> Self;
    fn trunc(self) -> Self;
    fn sqrt(self) -> Self;
    fn cbrt(self) -> Self;
    fn exp(self) -> Self;
    fn ln(self) -> Self;
    fn log10(self) -> Self;
    fn log2(self) -> Self;
    fn pow(self, e: Self) -> Self;
    fn sin(self) -> Self;
    fn cos(self) -> Self;
    fn tan(self) -> Self;
    fn asin(self) -> Self;
    fn acos(self) -> Self;
    fn atan(self) -> Self;
    fn atan2(self, x: Self) -> Self;
    fn sinh(self) -> Self;
    fn cosh(self) -> Self;
    fn tanh(self) -> Self;
    fn asinh(self) -> Self;
    fn acosh(self) -> Self;
    fn atanh(self) -> Self;
    fn gamma(self) -> Self;
    fn fmod(self, d: Self) -> Self;
}

macro_rules! real {
    ($t:ty, $exact:expr, $($name:ident = $f:path),* ; $($name2:ident = $f2:path),*) => {
        impl Real for $t {
            const ZERO: Self = 0.0;
            const ONE: Self = 1.0;
            const EXACT_INT: f64 = $exact;
            #[inline]
            fn from_f64(v: f64) -> Self { v as $t }
            #[inline]
            fn to_f64(self) -> f64 { self as f64 }
            #[inline]
            fn is_finite(self) -> bool { <$t>::is_finite(self) }
            #[inline]
            fn is_nan(self) -> bool { <$t>::is_nan(self) }
            #[inline]
            fn abs(self) -> Self { <$t>::abs(self) }
            $(#[inline] fn $name(self) -> Self { $f(self) })*
            $(#[inline] fn $name2(self, other: Self) -> Self { $f2(self, other) })*
        }
    };
}

real!(f64, 9_007_199_254_740_992.0,
    floor = libm::floor, ceil = libm::ceil, round = libm::round, trunc = libm::trunc,
    sqrt = libm::sqrt, cbrt = libm::cbrt, exp = libm::exp, ln = libm::log,
    log10 = libm::log10, log2 = libm::log2, sin = libm::sin, cos = libm::cos,
    tan = libm::tan, asin = libm::asin, acos = libm::acos, atan = libm::atan,
    sinh = libm::sinh, cosh = libm::cosh, tanh = libm::tanh, asinh = libm::asinh,
    acosh = libm::acosh, atanh = libm::atanh, gamma = libm::tgamma;
    pow = libm::pow, atan2 = libm::atan2, fmod = libm::fmod);

real!(f32, 16_777_216.0,
    floor = libm::floorf, ceil = libm::ceilf, round = libm::roundf, trunc = libm::truncf,
    sqrt = libm::sqrtf, cbrt = libm::cbrtf, exp = libm::expf, ln = libm::logf,
    log10 = libm::log10f, log2 = libm::log2f, sin = libm::sinf, cos = libm::cosf,
    tan = libm::tanf, asin = libm::asinf, acos = libm::acosf, atan = libm::atanf,
    sinh = libm::sinhf, cosh = libm::coshf, tanh = libm::tanhf, asinh = libm::asinhf,
    acosh = libm::acoshf, atanh = libm::atanhf, gamma = libm::tgammaf;
    pow = libm::powf, atan2 = libm::atan2f, fmod = libm::fmodf);
