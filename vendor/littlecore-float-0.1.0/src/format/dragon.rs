//! Exact integer-ratio digit generation following Burger and Dybvig's
//! Dragon algorithm. The interval scaling and stopping rule are adapted
//! from Rust core b940084d7 (MIT), flt2dec/strategy/dragon.rs.

use core::cmp::Ordering;

use super::Binary;

// A binary64 boundary has denominator <= 2^1076. Decimal normalization
// and digit extraction keep the remainder and margins below 20 times
// that denominator (or below 20 * 10^309 for positive decimal scales).
const LIMBS: usize = 35;
const POW10: [u32; 9] = [
    1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000,
];

struct Wide {
    limbs: [u32; LIMBS],
    len: usize,
}

impl Wide {
    fn from_u64(value: u64) -> Self {
        let mut limbs = [0; LIMBS];
        limbs[0] = value as u32;
        limbs[1] = (value >> 32) as u32;
        let len = 2 - usize::from(limbs[1] == 0) - usize::from(value == 0);
        Self { limbs, len }
    }

    fn cmp(&self, other: &Self) -> Ordering {
        self.len.cmp(&other.len).then_with(|| {
            self.limbs[..self.len]
                .iter()
                .rev()
                .cmp(other.limbs[..other.len].iter().rev())
        })
    }

    fn mul_small(&mut self, factor: u32) {
        let mut carry = 0;
        for limb in &mut self.limbs[..self.len] {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        if carry != 0 {
            self.limbs[self.len] = carry as u32;
            self.len += 1;
        }
    }

    fn mul_pow10(&mut self, mut power: usize) {
        while power >= 9 {
            self.mul_small(1_000_000_000);
            power -= 9;
        }
        if power != 0 {
            self.mul_small(POW10[power]);
        }
    }

    fn shift(&mut self, power: usize) {
        let words = power / 32;
        let bits = power % 32;
        self.limbs.copy_within(..self.len, words);
        self.limbs[..words].fill(0);
        self.len += words;
        if bits != 0 {
            let mut carry = 0;
            for limb in &mut self.limbs[words..self.len] {
                let high = *limb >> (32 - bits);
                *limb = (*limb << bits) | carry;
                carry = high;
            }
            if carry != 0 {
                self.limbs[self.len] = carry;
                self.len += 1;
            }
        }
    }

    fn cmp_sum(&self, left: &Self, right: &Self) -> Ordering {
        // Compare from low to high so addition carry flows naturally. More
        // significant differences override earlier ones.
        let width = self.len.max(left.len).max(right.len);
        let mut carry = false;
        let mut order = Ordering::Equal;
        for i in 0..width {
            let a = if i < left.len { left.limbs[i] } else { 0 };
            let b = if i < right.len { right.limbs[i] } else { 0 };
            let x = if i < self.len { self.limbs[i] } else { 0 };
            let (sum, overflow) = a.overflowing_add(b);
            let (sum, incoming) = sum.overflowing_add(u32::from(carry));
            carry = overflow || incoming;
            if x != sum {
                order = x.cmp(&sum);
            }
        }
        if carry { Ordering::Less } else { order }
    }

    fn sub(&mut self, other: &Self) {
        let mut borrow = false;
        for (i, limb) in self.limbs[..self.len].iter_mut().enumerate() {
            let rhs = if i < other.len { other.limbs[i] } else { 0 };
            let (difference, overflow) = limb.overflowing_sub(rhs);
            let (difference, incoming) = difference.overflowing_sub(u32::from(borrow));
            *limb = difference;
            borrow = overflow || incoming;
        }
        while self.len != 0 && self.limbs[self.len - 1] == 0 {
            self.len -= 1;
        }
    }

    fn take_digit(&mut self, scale: &Self) -> u8 {
        let mut digit = 0;
        // The normalized ratio is strictly below 10.
        while self.cmp(scale) != Ordering::Less {
            self.sub(scale);
            digit += 1;
        }
        digit
    }
}

fn estimate(value: u64, exp: i32) -> i32 {
    let bits = 64 - (value - 1).leading_zeros() as i64;
    // Rust core's underestimating fixed-point log10(2).
    (((bits + i64::from(exp)) * 1_292_913_986) >> 32) as i32
}

#[inline(never)]
fn scale_ratio(num: &mut Wide, den: &mut Wide, exp: i32, estimate: i32) {
    if exp < 0 {
        den.shift((-exp) as usize);
    } else {
        num.shift(exp as usize);
    }
    if estimate < 0 {
        num.mul_pow10((-estimate) as usize);
    } else {
        den.mul_pow10(estimate as usize);
    }
}

/// Round the written digits up. A carry through all digits changes the point.
fn increment(digits: &mut [u8], point: &mut i32) {
    for digit in digits.iter_mut().rev() {
        if *digit != 9 {
            *digit += 1;
            return;
        }
        *digit = 0;
    }
    if let Some(first) = digits.first_mut() {
        *first = 1;
    }
    *point += 1;
}

#[inline(never)]
pub(super) fn shortest(input: Binary, digits: &mut [u8]) -> Option<(usize, i32)> {
    let inclusive = input.mantissa & 1 == 0;
    // Normal powers of two (except the minimum normal) have a half-sized
    // predecessor gap. Express both half-way boundaries with one exponent.
    let (mantissa, exp, upper_gap) = if input.narrow_lower {
        (input.mantissa << 2, input.exponent - 2, 2)
    } else {
        (input.mantissa << 1, input.exponent - 1, 1)
    };

    let mut point = estimate(mantissa + upper_gap, exp);
    let mut num = Wide::from_u64(mantissa);
    let mut den = Wide::from_u64(1);
    scale_ratio(&mut num, &mut den, exp, point);
    let mut lower = Wide::from_u64(1);
    let mut upper = Wide::from_u64(upper_gap);
    if exp > 0 {
        lower.shift(exp as usize);
        upper.shift(exp as usize);
    }
    if point < 0 {
        lower.mul_pow10((-point) as usize);
        upper.mul_pow10((-point) as usize);
    }
    let allow = |order| order == Ordering::Less || inclusive && order == Ordering::Equal;
    if allow(den.cmp_sum(&num, &upper)) {
        point += 1;
    } else {
        num.mul_small(10);
        lower.mul_small(10);
        upper.mul_small(10);
    }

    for i in 0..digits.len() {
        let digit = num.take_digit(&den);
        digits[i] = digit;
        let down = allow(num.cmp(&lower));
        let up = allow(den.cmp_sum(&num, &upper));
        if down || up {
            let mut len = i + 1;
            if up {
                num.mul_small(2);
                let order = num.cmp(&den);
                if !down || order == Ordering::Greater || order == Ordering::Equal && digit & 1 != 0
                {
                    increment(&mut digits[..len], &mut point);
                }
            }
            while len > 1 && digits[len - 1] == 0 {
                len -= 1;
            }
            return Some((len, point));
        }
        num.mul_small(10);
        lower.mul_small(10);
        upper.mul_small(10);
    }
    // A finite binary64 has a shortest representation in at most 17 digits.
    None
}

#[cfg(feature = "format-precision")]
#[derive(Clone, Copy)]
pub(super) enum Precision {
    Significant(u8),
    Fractional(u8),
}

#[cfg(feature = "format-precision")]
#[inline(never)]
pub(super) fn rounded(input: Binary, precision: Precision, digits: &mut [u8]) -> (usize, i32) {
    let mut point = estimate(input.mantissa, input.exponent);
    let mut num = Wide::from_u64(input.mantissa);
    let mut den = Wide::from_u64(1);
    scale_ratio(&mut num, &mut den, input.exponent, point);
    if num.cmp(&den) != Ordering::Less {
        point += 1;
    } else {
        num.mul_small(10);
    }
    let n = match precision {
        Precision::Significant(n) => i32::from(n),
        Precision::Fractional(n) => point + i32::from(n),
    };
    if n <= 0 {
        digits[0] = 0;
        if n == 0 {
            den.mul_small(5);
            if num.cmp(&den) == Ordering::Greater {
                digits[0] = 1;
                return (1, point + 1);
            }
        }
        return (1, 1);
    }

    let n = n as usize;
    let mut len = 0;
    for byte in &mut digits[..n] {
        *byte = num.take_digit(&den);
        len += 1;
        if num.len == 0 {
            return (len, point);
        }
        num.mul_small(10);
    }
    den.mul_small(5);
    let order = num.cmp(&den);
    if order == Ordering::Greater || order == Ordering::Equal && digits[n - 1] & 1 != 0 {
        increment(&mut digits[..n], &mut point);
    }
    (n, point)
}
