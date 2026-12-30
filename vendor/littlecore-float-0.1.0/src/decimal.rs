//! Simple Decimal Conversion (Nigel Tao and Ken Thompson).
//! Rounding and normalization adapted under MIT from Rust b940084d7,
//! library/core/src/num/imp/dec2flt/{decimal_seq,slow}. The fixed-width
//! shifts here use u32 intermediates and carry digits in place.

use crate::parse::{BinarySpec, Literal, Scratch};

const SHIFT_LIMIT: u32 = 28; // 10 * 2^28 fits in u32.

struct Decimal<'a> {
    digits: &'a mut [u8; 768],
    len: usize,
    point: i32,
    sticky: bool,
}

#[inline(never)]
pub(super) fn convert(literal: &Literal<'_>, scratch: &mut Scratch, spec: BinarySpec) -> u64 {
    if literal.point < -324 {
        return 0;
    }
    if literal.point >= 310 {
        return spec.infinity();
    }

    let mut decimal = Decimal {
        digits: &mut scratch.digits,
        len: 0,
        point: literal.point,
        sticky: false,
    };
    for digit in literal.digits() {
        if let Some(slot) = decimal.digits.get_mut(decimal.len) {
            *slot = digit;
            decimal.len += 1;
        } else {
            decimal.sticky |= digit != 0;
        }
    }
    decimal.trim();
    if decimal.len == 0 {
        return 0;
    }

    // Normalize to [0.5, 1). Divide until below 1, then multiply without
    // crossing 1. Input decimal exponents are already bounded.
    let mut exp = 0;
    while decimal.point > 0 {
        let shift = (3 * decimal.point as u32).min(SHIFT_LIMIT);
        decimal.right_shift(shift);
        exp += shift as i32;
    }
    while decimal.point <= 0 {
        let shift = if decimal.point < 0 {
            (3 * decimal.point.unsigned_abs()).min(SHIFT_LIMIT)
        } else {
            match decimal.digits[0] {
                0 | 1 => 2,
                2..=4 => 1,
                _ => break,
            }
        };
        decimal.left_shift(shift);
        exp -= shift as i32;
    }
    exp -= 1; // IEEE significands use [1, 2).
    let max_exponent = 1 - spec.min_exponent;
    if exp > max_exponent {
        return spec.infinity();
    }

    while exp < spec.min_exponent {
        let shift = ((spec.min_exponent - exp) as u32).min(SHIFT_LIMIT);
        decimal.right_shift(shift);
        exp += shift as i32;
    }
    let precision = spec.fraction_bits + 1;
    if precision > SHIFT_LIMIT {
        decimal.left_shift(precision - SHIFT_LIMIT);
    }
    decimal.left_shift(precision.min(SHIFT_LIMIT));
    let mut mantissa = decimal.round();
    let hidden_bit = 1 << spec.fraction_bits;
    if mantissa == hidden_bit * 2 {
        // Rounding carried to an exact power of two.
        mantissa = hidden_bit;
        exp += 1;
    }
    if exp > max_exponent {
        return spec.infinity();
    }
    let biased = exp - spec.min_exponent + i32::from(mantissa >= hidden_bit);
    (biased as u64) << spec.fraction_bits | (mantissa & (hidden_bit - 1))
}

impl Decimal<'_> {
    fn trim(&mut self) {
        while self.len > 0 && self.digits[self.len - 1] == 0 {
            self.len -= 1;
        }
    }

    fn round(&self) -> u64 {
        if self.point < 0 {
            return 0;
        }
        let point = self.point as usize;
        let mut integer = 0;
        for index in 0..point {
            integer *= 10;
            if index < self.len {
                integer += u64::from(self.digits[index]);
            }
        }
        if point < self.len {
            // Trailing zeros were trimmed, so a digit after 5 means
            // there is a nonzero suffix. The sticky bit covers truncation.
            let digit = self.digits[point];
            if digit > 5 || digit == 5 && (self.sticky || point + 1 < self.len || integer & 1 != 0)
            {
                integer += 1;
            }
        }
        integer
    }

    fn left_shift(&mut self, shift: u32) {
        let mut carry = 0;
        for digit in self.digits[..self.len].iter_mut().rev() {
            let n = (u32::from(*digit) << shift) + carry;
            *digit = (n % 10) as u8;
            carry = n / 10;
        }
        if carry != 0 {
            // 2^28 has 9 digits. Move the retained suffix only after the
            // multiplication has consumed the original digit sequence.
            let mut prefix = [0u8; 9];
            let mut start = prefix.len();
            while carry != 0 {
                start -= 1;
                prefix[start] = (carry % 10) as u8;
                carry /= 10;
            }
            let added = prefix.len() - start;
            let kept = self.len.min(self.digits.len() - added);
            self.sticky |= self.digits[kept..self.len].iter().any(|&digit| digit != 0);
            self.digits.copy_within(..kept, added);
            self.digits[..added].copy_from_slice(&prefix[start..]);
            self.len = kept + added;
            self.point += added as i32;
        }
        self.trim();
    }

    fn right_shift(&mut self, shift: u32) {
        if self.len == 0 {
            return;
        }
        let mut read = 0;
        let mut remainder = 0;
        while remainder >> shift == 0 {
            remainder *= 10;
            if read < self.len {
                remainder += u32::from(self.digits[read]);
            }
            read += 1;
        }
        self.point -= read as i32 - 1;

        let mask = (1u32 << shift) - 1;
        let mut written = 0;
        while read < self.len {
            self.digits[written] = (remainder >> shift) as u8;
            remainder = 10 * (remainder & mask) + u32::from(self.digits[read]);
            written += 1;
            read += 1;
        }
        while remainder != 0 {
            let digit = (remainder >> shift) as u8;
            remainder = 10 * (remainder & mask);
            if let Some(slot) = self.digits.get_mut(written) {
                *slot = digit;
                written += 1;
            } else {
                self.sticky |= digit != 0;
            }
        }
        self.len = written;
        self.trim();
    }
}
