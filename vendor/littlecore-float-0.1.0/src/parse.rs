pub const MAX_INPUT_LEN: usize = 4096;
/// Maximum byte length accepted by the bounded long parser.
#[cfg(feature = "parse-long")]
pub const MAX_LONG_INPUT_LEN: usize = 1_048_576;
const MAX_SIGNIFICANT_DIGITS: usize = 19;

use crate::{decimal, lemire};

#[derive(Clone, Copy)]
pub(super) struct BinarySpec {
    pub fraction_bits: u32,
    pub min_exponent: i32,
    pub infinite_exponent: i32,
    pub min_decimal: i32,
    pub max_decimal: i32,
    pub min_even: i32,
    pub max_even: i32,
}

impl BinarySpec {
    const F64: Self = Self {
        fraction_bits: 52,
        min_exponent: -1022,
        infinite_exponent: 2047,
        min_decimal: -342,
        max_decimal: 308,
        min_even: -4,
        max_even: 23,
    };
    const F32: Self = Self {
        fraction_bits: 23,
        min_exponent: -126,
        infinite_exponent: 255,
        min_decimal: -65,
        max_decimal: 38,
        min_even: -17,
        max_even: 10,
    };

    pub fn infinity(self) -> u64 {
        (self.infinite_exponent as u64) << self.fraction_bits
    }

    fn sign(self) -> u64 {
        ((self.infinite_exponent as u64) + 1) << self.fraction_bits
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParseError {
    Empty,
    Invalid,
    TooLong,
}

/// Reusable digit storage for the exact fallback.
#[repr(transparent)]
pub struct Scratch {
    pub(super) digits: [u8; 768],
}

impl Scratch {
    pub const fn new() -> Self {
        Self { digits: [0; 768] }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

/// Parses an entire ASCII decimal literal. The exact fallback can use
/// 768 bytes of digit storage on the native stack.
///
/// ```
/// use littlecore_float::parse_f64;
/// assert_eq!(parse_f64(b"-1.25e2"), Ok(-125.0));
/// assert_eq!(parse_f64(b"-0").unwrap().to_bits(), (-0.0_f64).to_bits());
/// ```
pub fn parse_f64(input: &[u8]) -> Result<f64, ParseError> {
    parse(input, None, BinarySpec::F64).map(f64::from_bits)
}

/// Parses with caller-owned digit storage for the exact fallback.
pub fn parse_f64_with_scratch(input: &[u8], scratch: &mut Scratch) -> Result<f64, ParseError> {
    parse(input, Some(scratch), BinarySpec::F64).map(f64::from_bits)
}

/// Parses a decimal from a caller-bounded input slice using the same fixed
/// digit storage as `parse_f64`. Scan time is linear in the slice length.
#[cfg(feature = "parse-long")]
pub fn parse_f64_long(input: &[u8]) -> Result<f64, ParseError> {
    let literal = scan::<true>(input)?;
    Ok(f64::from_bits(convert(&literal, None, BinarySpec::F64)))
}

/// Parses a complete ASCII decimal using caller-owned fallback storage.
///
/// Uses the same grammar and rounding as [`parse_f64_long`], with linear scan
/// time and a [`MAX_LONG_INPUT_LEN`] byte limit. The exponent is saturated
/// only after allowing for cancellation against the decimal point shift.
/// The fallback retains a sticky bit for discarded nonzero digits.
///
/// Initialize the 768-byte, alignment-1 storage once with [`Scratch::new`].
/// A typed scratch reference always has sufficient capacity. The scratch is
/// untouched on errors. Its contents after success are unspecified and it may
/// be reused immediately without clearing.
#[cfg(feature = "parse-long")]
pub fn parse_f64_long_with_scratch(input: &[u8], scratch: &mut Scratch) -> Result<f64, ParseError> {
    if input.len() > MAX_LONG_INPUT_LEN {
        return Err(ParseError::TooLong);
    }
    let literal = scan::<true>(input)?;
    Ok(f64::from_bits(convert(
        &literal,
        Some(scratch),
        BinarySpec::F64,
    )))
}

/// Parses with one rounding step directly to binary32.
pub fn parse_f32(input: &[u8]) -> Result<f32, ParseError> {
    parse(input, None, BinarySpec::F32).map(|bits| f32::from_bits(bits as u32))
}

/// Parses directly to binary32 with caller-owned digit storage.
pub fn parse_f32_with_scratch(input: &[u8], scratch: &mut Scratch) -> Result<f32, ParseError> {
    parse(input, Some(scratch), BinarySpec::F32).map(|bits| f32::from_bits(bits as u32))
}

fn parse(input: &[u8], scratch: Option<&mut Scratch>, spec: BinarySpec) -> Result<u64, ParseError> {
    let literal = scan::<false>(input)?;
    Ok(convert(&literal, scratch, spec))
}

fn convert(literal: &Literal<'_>, scratch: Option<&mut Scratch>, spec: BinarySpec) -> u64 {
    let significant = literal.digits();
    let mut mantissa = 0;
    let mut seen = 0;
    let mut trailing_nonzero = false;
    for digit in significant {
        if seen < MAX_SIGNIFICANT_DIGITS {
            mantissa = mantissa * 10 + u64::from(digit);
        } else {
            trailing_nonzero |= digit != 0;
        }
        seen += 1;
    }
    let fast = if mantissa == 0 {
        Some(0)
    } else {
        let exponent = literal.point - seen.min(MAX_SIGNIFICANT_DIGITS) as i32;
        // The omitted decimal suffix lies strictly between these endpoints
        // when nonzero. Correctly rounded conversion is monotone.
        lemire::convert(mantissa, exponent, spec).filter(|&bits| {
            !trailing_nonzero || lemire::convert(mantissa + 1, exponent, spec) == Some(bits)
        })
    };
    let bits = match (fast, scratch) {
        (Some(bits), _) => bits,
        (None, Some(scratch)) => decimal::convert(literal, scratch, spec),
        (None, None) => fallback_on_stack(literal, spec),
    };
    bits | if literal.negative { spec.sign() } else { 0 }
}

#[inline(never)]
fn fallback_on_stack(literal: &Literal<'_>, spec: BinarySpec) -> u64 {
    decimal::convert(literal, &mut Scratch::new(), spec)
}

pub(super) struct Literal<'a> {
    negative: bool,
    pub point: i32,
    integer: &'a [u8],
    fraction: &'a [u8],
}

impl Literal<'_> {
    pub fn digits(&self) -> impl Iterator<Item = u8> + '_ {
        self.integer
            .iter()
            .chain(self.fraction)
            .map(|&byte| byte - b'0')
    }
}

fn take_digits(input: &[u8]) -> (&[u8], &[u8]) {
    let end = input
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    input.split_at(end)
}

fn scan<const LONG: bool>(input: &[u8]) -> Result<Literal<'_>, ParseError> {
    if !LONG && input.len() > MAX_INPUT_LEN {
        return Err(ParseError::TooLong);
    }
    let (negative, unsigned) = match input {
        [] => return Err(ParseError::Empty),
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, input),
    };
    let (integer, tail) = take_digits(unsigned);
    let (fraction, tail) = match tail {
        [b'.', rest @ ..] => take_digits(rest),
        _ => (&[][..], tail),
    };
    if integer.is_empty() && fraction.is_empty() {
        return Err(ParseError::Invalid);
    }
    let integer_zeros = integer.iter().take_while(|&&digit| digit == b'0').count();
    let integer = &integer[integer_zeros..];
    let fraction_zeros = if integer.is_empty() {
        fraction.iter().take_while(|&&digit| digit == b'0').count()
    } else {
        0
    };
    let point = if LONG {
        let (exp_negative, magnitude) = match tail {
            [] => (false, 0),
            [b'e' | b'E', rest @ ..] => scan_long_exponent(rest, input.len().saturating_add(400))?,
            _ => return Err(ParseError::Invalid),
        };
        // Cancel large offsets before narrowing to the conversion engine's
        // exponent range. A residual outside ±400 only decides the range.
        let shift_negative = fraction_zeros > integer.len();
        let shift = integer.len().abs_diff(fraction_zeros);
        if exp_negative == shift_negative {
            let total = magnitude.saturating_add(shift).min(400) as i32;
            if exp_negative { -total } else { total }
        } else {
            let total = magnitude.abs_diff(shift).min(400) as i32;
            if (magnitude > shift && exp_negative) || (shift > magnitude && shift_negative) {
                -total
            } else {
                total
            }
        }
    } else {
        let exponent = match tail {
            [] => 0,
            [b'e' | b'E', rest @ ..] => scan_exponent(rest)?,
            _ => return Err(ParseError::Invalid),
        };
        exponent + integer.len() as i32 - fraction_zeros as i32
    };
    Ok(Literal {
        negative,
        point,
        integer,
        fraction: &fraction[fraction_zeros..],
    })
}

fn scan_long_exponent(input: &[u8], cap: usize) -> Result<(bool, usize), ParseError> {
    let (negative, digits) = match input {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, input),
    };
    if digits.is_empty() {
        return Err(ParseError::Invalid);
    }
    let mut magnitude = 0usize;
    for &byte in digits {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            return Err(ParseError::Invalid);
        }
        magnitude = magnitude
            .saturating_mul(10)
            .saturating_add(digit.into())
            .min(cap);
    }
    Ok((negative, magnitude))
}

fn scan_exponent(input: &[u8]) -> Result<i32, ParseError> {
    // Greater than the maximum supported displacement of the decimal point
    // plus the exponent range needed to decide overflow or underflow.
    const EXPONENT_CAP: i32 = MAX_INPUT_LEN as i32 + 400;
    let (negative, digits) = match input {
        [b'-', rest @ ..] => (true, rest),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, input),
    };
    if digits.is_empty() {
        return Err(ParseError::Invalid);
    }
    let mut magnitude = 0;
    for &byte in digits {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            return Err(ParseError::Invalid);
        }
        magnitude = (magnitude * 10 + i32::from(digit)).min(EXPONENT_CAP);
    }
    Ok(if negative { -magnitude } else { magnitude })
}
