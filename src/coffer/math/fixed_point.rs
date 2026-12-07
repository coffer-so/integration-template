// PORTED VERBATIM from the Coffer contract's `src/math/fixed_point.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! 18-decimal fixed-point primitives (`ONE = 1e18`). `_down` / `_up` give the
//! rounding direction: user receives -> down, pool keeps -> up.

use crate::coffer::constants::*;
use crate::coffer::errors::ErrorCode;
use crate::coffer::math::udiv::udiv;
use crate::coffer::prelude::*;

/// Namespace for the fixed-point helpers.
pub struct FixedPoint;

impl FixedPoint {
    /// `floor(a * b / ONE)`. `MathOverflow` if `a * b` overflows `u128`.
    pub fn mul_down(a: u128, b: u128) -> Result<u128> {
        let product = a.checked_mul(b).ok_or(ErrorCode::MathOverflow)?;
        Ok(udiv(product, ONE))
    }

    /// `floor(a * ONE / b)`. `DivisionByZero` on `b == 0`.
    pub fn div_down(a: u128, b: u128) -> Result<u128> {
        if b == 0 {
            return Err(ErrorCode::DivisionByZero.into());
        }
        let numerator = a.checked_mul(ONE).ok_or(ErrorCode::MathOverflow)?;
        Ok(udiv(numerator, b))
    }

    /// `ceil(a * ONE / b)`. `DivisionByZero` on `b == 0`.
    pub fn div_up(a: u128, b: u128) -> Result<u128> {
        if b == 0 {
            return Err(ErrorCode::DivisionByZero.into());
        }
        let numerator = a.checked_mul(ONE).ok_or(ErrorCode::MathOverflow)?;
        if numerator == 0 {
            return Ok(0);
        }
        let result = udiv(numerator - 1, b) + 1;
        Ok(result)
    }

    /// `ONE - x`. `MathOverflow` if `x > ONE`.
    pub fn complement(x: u128) -> Result<u128> {
        if x > ONE {
            return Err(ErrorCode::MathOverflow.into());
        }
        Ok(ONE - x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mul_down() {
        let a = 2 * ONE;
        let b = 3 * ONE;
        let result = FixedPoint::mul_down(a, b).unwrap();
        assert_eq!(result, 6 * ONE);
    }

    #[test]
    fn test_div_down() {
        let a = 6 * ONE;
        let b = 2 * ONE;
        let result = FixedPoint::div_down(a, b).unwrap();
        assert_eq!(result, 3 * ONE);
    }

    #[test]
    fn test_div_up_rounds_up() {
        // ceil(ONE / 3) = ONE / 3 + 1
        let result = FixedPoint::div_up(1, 3).unwrap();
        assert!(result > ONE / 3);
    }

    #[test]
    fn test_complement() {
        let x = ONE / 4;
        let result = FixedPoint::complement(x).unwrap();
        assert_eq!(result, 3 * ONE / 4);
    }
}
