//! Calculator display of real numbers: `digits` significant digits, correctly
//! rounded (ties-to-even) by the existing LittleCore decimal formatter
//! (`littlecore-float`, also used by Littwren), trailing zeros removed, fixed
//! notation for exponents in `-5..digits`, otherwise `mantissa E exponent`.
//! Reusing it keeps `core::fmt` float formatting out of the XAP.
use littlecore_float::{SignificantClass, format_f64_significant_digits};

pub const MAX_TEXT: usize = 32;

struct Out<'a> {
    bytes: &'a mut [u8; MAX_TEXT],
    len: usize,
}

impl Out<'_> {
    fn push(&mut self, b: u8) {
        if self.len < MAX_TEXT {
            self.bytes[self.len] = b;
            self.len += 1;
        }
    }

    fn push_all(&mut self, s: &[u8]) {
        for &b in s {
            self.push(b);
        }
    }
}

/// `digits` is clamped to 1..=15.
pub fn real(value: f64, digits: usize, out: &mut [u8; MAX_TEXT]) -> &str {
    real_digits(value, digits.clamp(1, 15) as u8, out)
}

/// The shortest text (15, 16 or 17 significant digits) that [`parse`]
/// reads back as exactly `value`; for writing a number into an expression
/// without losing a bit (Pocket Sheet cell references).
pub fn exact(value: f64, out: &mut [u8; MAX_TEXT]) -> &str {
    let mut digits = 17;
    for d in [15, 16] {
        let mut probe = [0u8; MAX_TEXT];
        if parse(real_digits(value, d, &mut probe)) == Some(value) {
            digits = d;
            break;
        }
    }
    real_digits(value, digits, out)
}

/// Decimal text to `f64`, correctly rounded, by the same LittleCore parser
/// the lexer uses. `None` for anything but a plain decimal number.
pub fn parse(text: &str) -> Option<f64> {
    littlecore_float::parse_f64(text.as_bytes()).ok()
}

fn real_digits(value: f64, digits: u8, out: &mut [u8; MAX_TEXT]) -> &str {
    let mut mantissa = [0u8; 17];
    let sig = format_f64_significant_digits(value, digits, &mut mantissa);
    let mut o = Out { bytes: out, len: 0 };
    match sig {
        Ok(s) => match s.class {
            SignificantClass::Nan => o.push_all(b"NaN"),
            SignificantClass::Infinite => {
                if s.negative {
                    o.push(b'-');
                }
                o.push_all("∞".as_bytes());
            }
            SignificantClass::Finite { exponent } => {
                let mut m = s.len;
                while m > 1 && mantissa[m - 1] == b'0' {
                    m -= 1;
                }
                let exponent = if mantissa[..m] == [b'0'] { 0 } else { i32::from(exponent) };
                if s.negative && mantissa[..m] != [b'0'] {
                    o.push(b'-');
                }
                if (-5..i32::from(digits)).contains(&exponent) {
                    if exponent < 0 {
                        o.push_all(b"0.");
                        for _ in 0..(-exponent - 1) {
                            o.push(b'0');
                        }
                        o.push_all(&mantissa[..m]);
                    } else {
                        let int_digits = exponent as usize + 1;
                        for i in 0..int_digits.max(m) {
                            if i == int_digits {
                                o.push(b'.');
                            }
                            o.push(if i < m { mantissa[i] } else { b'0' });
                        }
                    }
                } else {
                    o.push(mantissa[0]);
                    if m > 1 {
                        o.push(b'.');
                        o.push_all(&mantissa[1..m]);
                    }
                    o.push(b'E');
                    if exponent < 0 {
                        o.push(b'-');
                    }
                    let e = exponent.unsigned_abs();
                    if e >= 100 {
                        o.push(b'0' + (e / 100) as u8);
                    }
                    if e >= 10 {
                        o.push(b'0' + (e / 10 % 10) as u8);
                    }
                    o.push(b'0' + (e % 10) as u8);
                }
            }
        },
        Err(_) => o.push_all(b"?"),
    }
    let len = o.len;
    core::str::from_utf8(&out[..len]).unwrap_or("")
}
