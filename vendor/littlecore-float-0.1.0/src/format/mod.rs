//! ASCII decimal output into caller-owned slices.

mod dragon;

/// Capacity sufficient for either shortest automatic or scientific output.
pub const MAX_SHORTEST_LEN: usize = 24;
/// Conservative capacity for shortest output when forced to fixed notation.
pub const MAX_FIXED_SHORTEST_LEN: usize = 343;
#[cfg(feature = "format-precision")]
pub const MAX_PRECISION: u8 = 64;
#[cfg(feature = "format-precision")]
/// Capacity sufficient for every supported precision and binary64 value.
pub const MAX_FORMAT_LEN: usize = 375;

#[non_exhaustive]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    /// Choose the shorter of fixed and normalized scientific output.
    Shortest,
    ShortestFixed,
    ShortestScientific,
    /// Exact rounding to this many places after the point.
    #[cfg(feature = "format-precision")]
    Fixed {
        fractional_digits: u8,
    },
    /// Normalized scientific output with exactly this many significant digits.
    #[cfg(feature = "format-precision")]
    Scientific {
        significant_digits: u8,
    },
    /// Round to this many significant digits, using the shorter layout.
    #[cfg(feature = "format-precision")]
    Significant {
        digits: u8,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatError {
    Capacity { needed: usize },
    InvalidPrecision,
    DigitLimit,
}

#[cfg(feature = "format-precision")]
/// Reusable storage for the decimal digits of the precision path.
pub struct FormatScratch {
    digits: [u8; MAX_FORMAT_LEN - 2],
}

#[cfg(feature = "format-precision")]
impl FormatScratch {
    pub const fn new() -> Self {
        Self {
            digits: [0; MAX_FORMAT_LEN - 2],
        }
    }
}

#[cfg(feature = "format-precision")]
impl Default for FormatScratch {
    fn default() -> Self {
        Self::new()
    }
}

/// Classification and scientific exponent returned by the digit formatter.
#[cfg(feature = "format-precision")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignificantClass {
    Finite { exponent: i16 },
    Infinite,
    Nan,
}

#[cfg(feature = "format-precision")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignificantDigits {
    /// The IEEE sign bit, also preserved for zero and NaN.
    pub negative: bool,
    /// ASCII digits written, or zero for nonfinite values.
    pub len: usize,
    pub class: SignificantClass,
}

/// Writes exactly `digits` ASCII digits (1 through [`MAX_PRECISION`]) for
/// finite binary64 values using ties-to-even rounding. If the scientific
/// exponent is `e`, the rounded magnitude is the digit integer multiplied by
/// 10^(e - (digits - 1)). Zero has exponent zero.
///
/// Nonfinite values write nothing. Errors preserve the entire output buffer,
/// and success preserves the suffix beyond the reported length. The output
/// slice doubles as digit scratch. The rounding engine uses fixed-size
/// stack arithmetic and this API requires no separate [`FormatScratch`].
#[cfg(feature = "format-precision")]
pub fn format_f64_significant_digits(
    value: f64,
    digits: u8,
    output: &mut [u8],
) -> Result<SignificantDigits, FormatError> {
    if !(1..=MAX_PRECISION).contains(&digits) {
        return Err(FormatError::InvalidPrecision);
    }
    let binary = Binary::decode(value.to_bits(), 52, 1023);
    let (len, class) = if binary.special.is_some() {
        (
            0,
            if binary.mantissa == 1 << 52 {
                SignificantClass::Infinite
            } else {
                SignificantClass::Nan
            },
        )
    } else {
        let needed = usize::from(digits);
        let output = output
            .get_mut(..needed)
            .ok_or(FormatError::Capacity { needed })?;
        let (len, point) = significant_into(binary, digits, output);
        for digit in &mut output[..len] {
            *digit += b'0';
        }
        output[len..].fill(b'0');
        (
            needed,
            SignificantClass::Finite {
                exponent: (point - 1) as i16,
            },
        )
    };
    Ok(SignificantDigits {
        negative: binary.negative,
        len,
        class,
    })
}

#[cfg(feature = "format-precision")]
fn significant_into(value: Binary, precision: u8, digits: &mut [u8]) -> (usize, i32) {
    if value.mantissa == 0 {
        digits[0] = 0;
        return (1, 1);
    }
    #[cfg(feature = "format-fast-integer")]
    if let Some((integer, start)) = small_integer(value) {
        let len = integer.len() - start;
        if len <= usize::from(precision) {
            digits[..len].copy_from_slice(&integer[start..]);
            return (len, len as i32);
        }
    }
    dragon::rounded(value, dragon::Precision::Significant(precision), digits)
}

#[derive(Clone, Copy)]
struct Binary {
    negative: bool,
    mantissa: u64,
    exponent: i32,
    narrow_lower: bool,
    special: Option<&'static [u8]>,
}

impl Binary {
    fn decode(bits: u64, width: u32, bias: i32) -> Self {
        let hidden = 1 << width;
        let exponent_max = (2 * bias + 1) as u64;
        let negative = bits >> width > exponent_max;
        let biased = (bits >> width) & exponent_max;
        let fraction = bits & (hidden - 1);
        let mantissa = if biased == 0 {
            fraction
        } else {
            fraction | hidden
        };
        let exponent = biased.max(1) as i32 - bias - width as i32;
        let special: Option<&'static [u8]> = if biased != exponent_max {
            None
        } else if fraction != 0 {
            Some(b"NaN")
        } else if negative {
            Some(b"-inf")
        } else {
            Some(b"inf")
        };
        Self {
            negative,
            mantissa,
            exponent,
            narrow_lower: biased > 1 && fraction == 0,
            special,
        }
    }
}

/// Format a binary64 value using the shortest round-trip digits.
pub fn format_f64(value: f64, output: &mut [u8]) -> Result<usize, FormatError> {
    format_shortest(
        Binary::decode(value.to_bits(), 52, 1023),
        Format::Shortest,
        output,
    )
}

/// Format a binary32 value without widening its rounding interval to binary64.
pub fn format_f32(value: f32, output: &mut [u8]) -> Result<usize, FormatError> {
    format_shortest(
        Binary::decode(u64::from(value.to_bits()), 23, 127),
        Format::Shortest,
        output,
    )
}

pub fn format_f64_with(value: f64, style: Format, output: &mut [u8]) -> Result<usize, FormatError> {
    format_with(Binary::decode(value.to_bits(), 52, 1023), style, output)
}

pub fn format_f32_with(value: f32, style: Format, output: &mut [u8]) -> Result<usize, FormatError> {
    format_with(
        Binary::decode(u64::from(value.to_bits()), 23, 127),
        style,
        output,
    )
}

#[cfg(feature = "format-precision")]
pub fn format_f64_with_scratch(
    value: f64,
    style: Format,
    output: &mut [u8],
    scratch: &mut FormatScratch,
) -> Result<usize, FormatError> {
    format_using(
        Binary::decode(value.to_bits(), 52, 1023),
        style,
        output,
        scratch,
    )
}

#[cfg(feature = "format-precision")]
pub fn format_f32_with_scratch(
    value: f32,
    style: Format,
    output: &mut [u8],
    scratch: &mut FormatScratch,
) -> Result<usize, FormatError> {
    format_using(
        Binary::decode(u64::from(value.to_bits()), 23, 127),
        style,
        output,
        scratch,
    )
}

fn format_with(value: Binary, style: Format, output: &mut [u8]) -> Result<usize, FormatError> {
    #[cfg(feature = "format-precision")]
    if let Some(request) = precision(style)? {
        #[cfg(feature = "format-fast-integer")]
        if let Some(result) = format_small_rounded(value, request, style, output) {
            return result;
        }
        return precision_on_stack(value, request, style, output);
    }
    format_shortest(value, style, output)
}

#[cfg(feature = "format-precision")]
#[inline(never)]
fn precision_on_stack(
    value: Binary,
    request: dragon::Precision,
    style: Format,
    output: &mut [u8],
) -> Result<usize, FormatError> {
    rounded_using(value, request, style, output, &mut FormatScratch::new())
}

#[cfg(feature = "format-precision")]
fn precision(style: Format) -> Result<Option<dragon::Precision>, FormatError> {
    use dragon::Precision;
    match style {
        Format::Fixed { fractional_digits } if fractional_digits <= MAX_PRECISION => {
            Ok(Some(Precision::Fractional(fractional_digits)))
        }
        Format::Scientific {
            significant_digits: n,
        }
        | Format::Significant { digits: n }
            if (1..=MAX_PRECISION).contains(&n) =>
        {
            Ok(Some(Precision::Significant(n)))
        }
        Format::Fixed { .. } | Format::Scientific { .. } | Format::Significant { .. } => {
            Err(FormatError::InvalidPrecision)
        }
        _ => Ok(None),
    }
}

#[cfg(feature = "format-precision")]
fn format_using(
    value: Binary,
    style: Format,
    output: &mut [u8],
    scratch: &mut FormatScratch,
) -> Result<usize, FormatError> {
    let Some(request) = precision(style)? else {
        return format_shortest(value, style, output);
    };
    #[cfg(feature = "format-fast-integer")]
    if let Some(result) = format_small_rounded(value, request, style, output) {
        return result;
    }
    rounded_using(value, request, style, output, scratch)
}

#[cfg(feature = "format-precision")]
fn rounded_using(
    value: Binary,
    request: dragon::Precision,
    style: Format,
    output: &mut [u8],
    scratch: &mut FormatScratch,
) -> Result<usize, FormatError> {
    if let Some(special) = value.special {
        return copy(special, output);
    }
    let (len, point) = if value.mantissa == 0 {
        scratch.digits[0] = 0;
        (1, 1)
    } else {
        dragon::rounded(value, request, &mut scratch.digits)
    };
    render(value.negative, &scratch.digits[..len], point, style, output)
}

fn format_shortest(value: Binary, style: Format, output: &mut [u8]) -> Result<usize, FormatError> {
    if let Some(special) = value.special {
        return copy(special, output);
    }
    let mut digits = [0; 17];
    let (len, point) = if value.mantissa == 0 {
        (1, 1)
    } else {
        #[cfg(feature = "format-fast-integer")]
        if let Some((digits, start)) = small_integer(value) {
            let significant = digits[start..]
                .iter()
                .rposition(|&digit| digit != 0)
                .map_or(1, |index| index + 1);
            return render(
                value.negative,
                &digits[start..start + significant],
                (digits.len() - start) as i32,
                style,
                output,
            );
        }
        dragon::shortest(value, &mut digits).ok_or(FormatError::DigitLimit)?
    };
    render(value.negative, &digits[..len], point, style, output)
}

#[cfg(feature = "format-fast-integer")]
fn small_integer(value: Binary) -> Option<([u8; 7], usize)> {
    let shift = (-value.exponent) as u32;
    if value.special.is_some() || value.mantissa == 0 || shift >= 64 {
        return None;
    }
    let integer = value.mantissa >> shift;
    // For both widths the rounding interval around these integers excludes
    // all other integers. Fewer significant digits can only remove decimal
    // trailing zeros; an exact integer is also the nearest candidate.
    if integer >= 1 << 23 || integer << shift != value.mantissa {
        return None;
    }
    let mut integer = integer as u32;
    let mut digits = [0; 7];
    let mut start = digits.len();
    while integer != 0 {
        start -= 1;
        digits[start] = (integer % 10) as u8;
        integer /= 10;
    }
    Some((digits, start))
}

#[cfg(all(feature = "format-fast-integer", feature = "format-precision"))]
fn format_small_rounded(
    value: Binary,
    request: dragon::Precision,
    style: Format,
    output: &mut [u8],
) -> Option<Result<usize, FormatError>> {
    let (digits, start) = small_integer(value)?;
    let width = digits.len() - start;
    if matches!(request, dragon::Precision::Significant(limit) if usize::from(limit) < width) {
        return None;
    }
    Some(render(
        value.negative,
        &digits[start..],
        width as i32,
        style,
        output,
    ))
}

fn copy(input: &[u8], output: &mut [u8]) -> Result<usize, FormatError> {
    let needed = input.len();
    output
        .get_mut(..needed)
        .ok_or(FormatError::Capacity { needed })?
        .copy_from_slice(input);
    Ok(needed)
}

fn render(
    negative: bool,
    digits: &[u8],
    point: i32,
    style: Format,
    output: &mut [u8],
) -> Result<usize, FormatError> {
    let mut digit_count = digits.len();
    let mut fractional = (digit_count as i32 - point).max(0) as usize;
    #[cfg(feature = "format-precision")]
    match style {
        Format::Fixed { fractional_digits } => fractional = fractional_digits as usize,
        Format::Scientific { significant_digits }
        | Format::Significant {
            digits: significant_digits,
        } => {
            digit_count = significant_digits as usize;
            fractional = (digit_count as i32 - point).max(0) as usize;
        }
        _ => {}
    }
    #[cfg(not(feature = "format-precision"))]
    let _ = (&mut digit_count, &mut fractional);

    let exponent = point - 1;
    let mut exp_digits = [0; 3];
    let mut exp_start = exp_digits.len();
    let mut magnitude = exponent.unsigned_abs();
    loop {
        exp_start -= 1;
        exp_digits[exp_start] = b'0' + (magnitude % 10) as u8;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }

    let fixed_len = point.max(1) as usize + usize::from(fractional != 0) + fractional;
    let sci_len = digit_count
        + usize::from(digit_count > 1)
        + 1
        + usize::from(exponent < 0)
        + exp_digits.len()
        - exp_start;
    let scientific = match style {
        Format::ShortestFixed => false,
        Format::ShortestScientific => true,
        #[cfg(feature = "format-precision")]
        Format::Fixed { .. } => false,
        #[cfg(feature = "format-precision")]
        Format::Scientific { .. } => true,
        _ => sci_len < fixed_len,
    };
    let body_len = if scientific { sci_len } else { fixed_len };
    let needed = body_len + usize::from(negative);
    let target = output
        .get_mut(..needed)
        .ok_or(FormatError::Capacity { needed })?;
    let (sign, body) = target.split_at_mut(usize::from(negative));
    sign.fill(b'-');
    let digit_at = |index: i32| {
        b'0' + usize::try_from(index)
            .ok()
            .and_then(|idx| digits.get(idx))
            .copied()
            .unwrap_or(0)
    };
    if scientific {
        body[0] = digit_at(0);
        let mut end = 1;
        if digit_count > 1 {
            body[1] = b'.';
            for (index, byte) in body[2..=digit_count].iter_mut().enumerate() {
                *byte = digit_at(index as i32 + 1);
            }
            end = digit_count + 1;
        }
        body[end] = b'e';
        end += 1;
        if exponent < 0 {
            body[end] = b'-';
            end += 1;
        }
        body[end..].copy_from_slice(&exp_digits[exp_start..]);
    } else {
        let integer = point.max(1) as usize;
        for (index, byte) in body[..integer].iter_mut().enumerate() {
            *byte = if point <= 0 {
                b'0'
            } else {
                digit_at(index as i32)
            };
        }
        if fractional > 0 {
            body[integer] = b'.';
            for (index, byte) in body[integer + 1..].iter_mut().enumerate() {
                *byte = digit_at(point + index as i32);
            }
        }
    }
    Ok(needed)
}
