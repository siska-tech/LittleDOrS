//! Binary32 and binary64 forms of the Rust core Eisel–Lemire converter.
//! Adapted under MIT from Rust b940084d7, library/core/src/num/imp/dec2flt.

use crate::parse::BinarySpec;

/// Returns the positive IEEE bits when this approximation round-trips
/// the exact rounding decision, or None when more precision is needed.
pub(super) fn convert(w: u64, q: i32, spec: BinarySpec) -> Option<u64> {
    if w == 0 || q < spec.min_decimal {
        return Some(0);
    }
    if q > spec.max_decimal {
        return Some(spec.infinity());
    }
    #[cfg(feature = "raw-table")]
    let [power_hi, power_lo] = littlecore_pow5::raw_exponent(q).ok()?;
    #[cfg(not(feature = "raw-table"))]
    let [power_hi, power_lo] = littlecore_pow5::BUILTIN.exponent(q).ok()?;

    let leading_zeros = w.leading_zeros();
    let normalized = w << leading_zeros;
    let mut product = u128::from(normalized) * u128::from(power_hi);

    // Refine the approximation when adding the second product could carry
    // into the high bits used for the rounding decision.
    let mask = u64::MAX >> (spec.fraction_bits + 3);
    if ((product >> 64) as u64) & mask == mask {
        let low_product = u128::from(normalized) * u128::from(power_lo);
        product = product.wrapping_add(low_product >> 64);
    }
    let lo = product as u64;
    let hi = (product >> 64) as u64;
    if lo == u64::MAX && !(-27..=55).contains(&q) {
        return None;
    }

    let upper_bit = (hi >> 63) as i32;
    let shift = upper_bit + 64 - spec.fraction_bits as i32 - 3;
    let mut mantissa = hi >> shift;
    // floor(q * log2(10)) is exact over the table range with this factor.
    let power = ((q * 217_706) >> 16) + 63;
    let mut exp = power + upper_bit - leading_zeros as i32 - spec.min_exponent + 1;
    if exp <= 0 {
        let shift = 1 - exp;
        if shift >= 64 {
            return Some(0);
        }
        mantissa >>= shift;
        mantissa = (mantissa + (mantissa & 1)) >> 1;
        return Some(mantissa);
    }

    if lo <= 1
        && (spec.min_even..=spec.max_even).contains(&q)
        && mantissa & 3 == 1
        && mantissa << shift == hi
    {
        mantissa &= !1;
    }
    mantissa = (mantissa + (mantissa & 1)) >> 1;
    let hidden_bit = 1 << spec.fraction_bits;
    if mantissa >= 2 * hidden_bit {
        mantissa = hidden_bit;
        exp += 1;
    }
    if exp >= spec.infinite_exponent {
        return Some(spec.infinity());
    }
    Some((exp as u64) << spec.fraction_bits | (mantissa & (hidden_bit - 1)))
}
