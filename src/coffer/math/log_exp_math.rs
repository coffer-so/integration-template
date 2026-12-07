// PORTED VERBATIM from the Coffer contract's `src/math/log_exp_math.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! 1e18 fixed-point `ln`, `exp`, `pow`: port of Balancer V2 `LogExpMath.sol`
//! to `u128` / `i128` (18-decimal intermediates), plus 256-bit `mul_div_down`.

use crate::coffer::errors::ErrorCode;
use crate::coffer::math::udiv::{idiv, idivrem, udiv, udivrem};
use crate::coffer::prelude::*;

/// 1e18.
const ONE: u128 = 1_000_000_000_000_000_000;

/// 46e18: largest `exp()` argument whose result (`≈ 9.5e37`) fits `u128`.
const MAX_NATURAL_EXPONENT: i128 = 46_000_000_000_000_000_000;

/// -41e18: smallest `exp()` argument with a non-zero 1e18-scale result.
const MIN_NATURAL_EXPONENT: i128 = -41_000_000_000_000_000_000;

// Decomposition table: `A_i = e^(X_i) * ONE` (Balancer's 20-decimal table / 100).
const X0: u128 = 32_000_000_000_000_000_000;
const A0: u128 = 78_962_960_182_680_695_161_000_000_000_000;

const X1: u128 = 16_000_000_000_000_000_000;
const A1: u128 = 8_886_110_520_507_872_636_760_000;

const X2: u128 = 8_000_000_000_000_000_000;
const A2: u128 = 2_980_957_987_041_728_274_740;

const X3: u128 = 4_000_000_000_000_000_000;
const A3: u128 = 54_598_150_033_144_239_078;

const X4: u128 = 2_000_000_000_000_000_000;
const A4: u128 = 7_389_056_098_930_650_227;

const X5: u128 = 1_000_000_000_000_000_000;
const A5: u128 = 2_718_281_828_459_045_235;

const X6: u128 = 500_000_000_000_000_000;
const A6: u128 = 1_648_721_270_700_128_146;

const X7: u128 = 250_000_000_000_000_000;
const A7: u128 = 1_284_025_416_687_741_484;

const X8: u128 = 125_000_000_000_000_000;
const A8: u128 = 1_133_148_453_066_826_316;

const X9: u128 = 62_500_000_000_000_000;
const A9: u128 = 1_064_494_458_917_859_429;

const STEPS: usize = 10;
const X_STEPS: [u128; STEPS] = [X0, X1, X2, X3, X4, X5, X6, X7, X8, X9];
const A_STEPS: [u128; STEPS] = [A0, A1, A2, A3, A4, A5, A6, A7, A8, A9];

/// Taylor terms in the `exp()` tail.
const EXP_TAYLOR_TERMS: usize = 12;

/// Taylor terms in the `ln()` tail.
const LN_TAYLOR_TERMS: usize = 6;

/// Namespace for log/exp/pow math.
pub struct LogExpMath;

impl LogExpMath {
    /// `x^y = exp(y * ln(x))`, all 1e18 scale. `pow(x, 0) = ONE`,
    /// `pow(0, y) = 0`, `pow(ONE, y) = ONE`. `MathOverflow` if `y * ln(x)`
    /// is outside `[MIN_NATURAL_EXPONENT, MAX_NATURAL_EXPONENT]`: for a swap this is a
    /// per-instruction size limit on steep weight ratios, not an arithmetic fault (99/1 weights:
    /// a net input above about 0.51 of the input virtual balance; 90/10: about 94 times it).
    /// Such a trade has to be split.
    pub fn pow(x: u128, y: u128) -> Result<u128> {
        if y == 0 {
            return Ok(ONE);
        }
        if x == 0 {
            return Ok(0);
        }
        if x == ONE {
            return Ok(ONE);
        }

        let ln_x = Self::ln(x)?;

        let y_i = y as i128;

        let (int_part, frac_part) = idivrem(ln_x, ONE);

        let logx_times_y = int_part
            .checked_mul(y_i)
            .ok_or(ErrorCode::MathOverflow)?
            .checked_add(idiv(
                frac_part.checked_mul(y_i).ok_or(ErrorCode::MathOverflow)?,
                ONE,
            ))
            .ok_or(ErrorCode::MathOverflow)?;

        require!(
            (MIN_NATURAL_EXPONENT..=MAX_NATURAL_EXPONENT).contains(&logx_times_y),
            ErrorCode::MathOverflow
        );

        Self::exp(logx_times_y)
    }

    /// `ln(a)`, 1e18 scale, negative for `a < ONE`. `DivisionByZero` on `a == 0`.
    pub fn ln(a: u128) -> Result<i128> {
        require!(a > 0, ErrorCode::DivisionByZero);

        if a < ONE {
            let a_inv = mul_div_down(ONE, ONE, a)?;
            return Ok(-Self::ln_positive(a_inv)?);
        }

        Self::ln_positive(a)
    }

    /// `ln` for `a >= ONE`; result ≥ 0.
    fn ln_positive(mut a: u128) -> Result<i128> {
        let mut sum: i128 = 0;

        for i in 0..STEPS {
            if a >= A_STEPS[i] {
                a = mul_div_down(a, ONE, A_STEPS[i])?;
                sum += X_STEPS[i] as i128;
            }
        }

        let a_minus_one = a.checked_sub(ONE).ok_or(ErrorCode::MathUnderflow)?;
        let a_plus_one = a.checked_add(ONE).ok_or(ErrorCode::MathOverflow)?;
        let z = mul_div_down(a_minus_one, ONE, a_plus_one)? as i128;

        let z_sq = idiv(z.checked_mul(z).ok_or(ErrorCode::MathOverflow)?, ONE);

        let mut num = z;
        let mut series_sum = num;

        for k in 1..LN_TAYLOR_TERMS {
            num = idiv(num.checked_mul(z_sq).ok_or(ErrorCode::MathOverflow)?, ONE);
            let divisor = (2 * k + 1) as u128;
            series_sum = series_sum
                .checked_add(idiv(num, divisor))
                .ok_or(ErrorCode::MathOverflow)?;
        }

        series_sum = series_sum.checked_mul(2).ok_or(ErrorCode::MathOverflow)?;

        Ok(sum + series_sum)
    }

    /// `e^x`, 1e18 scale. `MathOverflow` outside
    /// `[MIN_NATURAL_EXPONENT, MAX_NATURAL_EXPONENT]`.
    pub fn exp(x: i128) -> Result<u128> {
        require!(
            (MIN_NATURAL_EXPONENT..=MAX_NATURAL_EXPONENT).contains(&x),
            ErrorCode::MathOverflow
        );

        if x < 0 {
            let pos = Self::exp(-x)?;
            return mul_div_down(ONE, ONE, pos);
        }

        let mut x = x as u128;
        let mut product: u128 = ONE;

        for i in 0..STEPS {
            if x >= X_STEPS[i] {
                x -= X_STEPS[i];
                product = mul_div_down(product, A_STEPS[i], ONE)?;
            }
        }

        let mut series_sum: u128 = ONE;
        let mut term: u128 = x;

        series_sum = series_sum
            .checked_add(term)
            .ok_or(ErrorCode::MathOverflow)?;

        for n in 2..=EXP_TAYLOR_TERMS {
            term = udiv(mul_div_down(term, x, ONE)?, n as u128);
            series_sum = series_sum
                .checked_add(term)
                .ok_or(ErrorCode::MathOverflow)?;
        }

        mul_div_down(product, series_sum, ONE)
    }
}

/// `floor(a * b / denom)` with a 256-bit intermediate. `DivisionByZero` on
/// `denom == 0`; `MathOverflow` only if the quotient exceeds `u128::MAX`.
pub fn mul_div_down(a: u128, b: u128, denom: u128) -> Result<u128> {
    if denom == 0 {
        return Err(ErrorCode::DivisionByZero.into());
    }
    if a == 0 || b == 0 {
        return Ok(0);
    }

    if let Some(product) = a.checked_mul(b) {
        return Ok(udiv(product, denom));
    }

    let (hi, lo) = u128_mul_wide(a, b);
    div_256_by_128(hi, lo, denom)
}

/// 128×128 → 256-bit product as `(high, low)`.
fn u128_mul_wide(a: u128, b: u128) -> (u128, u128) {
    let mask: u128 = u64::MAX as u128;

    let a_lo = a & mask;
    let a_hi = a >> 64;
    let b_lo = b & mask;
    let b_hi = b >> 64;

    let p0 = a_lo * b_lo;
    let p1 = a_hi * b_lo;
    let p2 = a_lo * b_hi;
    let p3 = a_hi * b_hi;

    let mid = (p0 >> 64).wrapping_add(p1 & mask).wrapping_add(p2 & mask);

    let lo = (p0 & mask) | ((mid & mask) << 64);
    let hi = p3
        .wrapping_add(p1 >> 64)
        .wrapping_add(p2 >> 64)
        .wrapping_add(mid >> 64);

    (hi, lo)
}

/// 256-bit / 128-bit division. Requires `hi < denom` (quotient fits `u128`).
fn div_256_by_128(hi: u128, lo: u128, denom: u128) -> Result<u128> {
    if denom == 0 {
        return Err(ErrorCode::DivisionByZero.into());
    }
    if hi >= denom {
        return Err(ErrorCode::MathOverflow.into());
    }
    if hi == 0 {
        return Ok(udiv(lo, denom));
    }

    let mask: u128 = u64::MAX as u128;

    if denom <= mask {
        let d1 = (hi << 64) | (lo >> 64);
        let (q1, r1) = udivrem(d1, denom);
        let d2 = (r1 << 64) | (lo & mask);
        let q2 = udiv(d2, denom);
        return Ok((q1 << 64) | q2);
    }

    let mut rem = hi;
    let mut quot: u128 = 0;
    for i in (0..128u32).rev() {
        let bit = (lo >> i) & 1;
        let overflow = rem >> 127;
        rem = (rem << 1) | bit;
        if overflow != 0 || rem >= denom {
            // On carry the true remainder is 2^128 + rem; subtracting mod
            // 2^128 gives a result < denom by the loop invariant.
            rem = rem.wrapping_sub(denom);
            quot |= 1u128 << i;
        }
    }
    Ok(quot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mul_div_basic() {
        assert_eq!(mul_div_down(10, 20, 5).unwrap(), 40);
        assert_eq!(mul_div_down(ONE, ONE, ONE).unwrap(), ONE);
        assert_eq!(mul_div_down(0, ONE, ONE).unwrap(), 0);
    }

    #[test]
    fn test_mul_div_overflow_path() {
        let a: u128 = u128::MAX / 2;
        let b: u128 = 4;
        let denom: u128 = 2;
        let result = mul_div_down(a, b, denom).unwrap();
        assert_eq!(result, u128::MAX / 2 * 2);
    }

    #[test]
    fn test_mul_div_large_denom() {
        let a = ONE * 100;
        let b = ONE * 200;
        let denom = ONE;
        let result = mul_div_down(a, b, denom).unwrap();
        assert_eq!(result, ONE * 20_000);
    }

    #[test]
    fn test_exp_zero() {
        assert_eq!(LogExpMath::exp(0).unwrap(), ONE);
    }

    #[test]
    fn test_exp_one() {
        let result = LogExpMath::exp(ONE as i128).unwrap();
        let e_times_one = 2_718_281_828_459_045_235u128;
        let diff = result.abs_diff(e_times_one);
        assert!(
            diff < 1_000_000,
            "exp(1) = {} vs expected {}",
            result,
            e_times_one
        );
    }

    #[test]
    fn test_exp_negative() {
        let result = LogExpMath::exp(-(ONE as i128)).unwrap();
        let expected = 367_879_441_171_442_321u128;
        let diff = result.abs_diff(expected);
        assert!(
            diff < 1_000_000_000,
            "exp(-1) = {} vs expected {}",
            result,
            expected
        );
    }

    #[test]
    fn test_exp_large() {
        let result = LogExpMath::exp(44 * ONE as i128).unwrap();
        assert!(result > ONE);
        let real_value = result / ONE;
        assert!(
            real_value > 1_000_000_000_000_000_000,
            "exp(44) real ≈ 1.29e19, got {}",
            real_value
        );
        assert!(real_value < 20_000_000_000_000_000_000u128, "too large");
    }

    #[test]
    fn test_ln_one() {
        assert_eq!(LogExpMath::ln(ONE).unwrap(), 0);
    }

    #[test]
    fn test_ln_e() {
        let e_18 = 2_718_281_828_459_045_235u128;
        let result = LogExpMath::ln(e_18).unwrap();
        let diff = (result - ONE as i128).unsigned_abs();
        assert!(diff < 1_000_000_000, "ln(e) = {} vs ONE = {}", result, ONE);
    }

    #[test]
    fn test_ln_less_than_one() {
        let half = ONE / 2;
        let result = LogExpMath::ln(half).unwrap();
        assert!(result < 0);
        let expected = -693_147_180_559_945_309i128;
        let diff = (result - expected).unsigned_abs();
        assert!(
            diff < 1_000_000_000,
            "ln(0.5) = {} vs expected {}",
            result,
            expected
        );
    }

    #[test]
    fn test_ln_large() {
        let val = 10_000_000_000_000_000_000_000_000_000u128;
        let result = LogExpMath::ln(val).unwrap();
        let expected = 23_025_850_929_940_456_840i128;
        let diff = (result - expected).unsigned_abs();
        assert!(
            diff < 1_000_000_000_000,
            "ln(1e28) = {} vs expected {}",
            result,
            expected
        );
    }

    #[test]
    fn test_pow_identity() {
        let result = LogExpMath::pow(ONE * 5, ONE).unwrap();
        let expected = ONE * 5;
        let diff = result.abs_diff(expected);
        assert!(
            diff < 1_000,
            "x^1 = {} vs expected {}, diff = {}",
            result,
            expected,
            diff
        );
    }

    #[test]
    fn test_pow_zero_exponent() {
        assert_eq!(LogExpMath::pow(ONE * 5, 0).unwrap(), ONE);
    }

    #[test]
    fn test_pow_zero_base() {
        assert_eq!(LogExpMath::pow(0, ONE / 2).unwrap(), 0);
    }

    #[test]
    fn test_pow_sqrt() {
        let four = ONE * 4;
        let half = ONE / 2;
        let result = LogExpMath::pow(four, half).unwrap();
        let expected = ONE * 2;
        let diff = result.abs_diff(expected);
        assert!(
            diff < 1_000_000_000,
            "sqrt(4) = {} vs expected {}",
            result,
            expected
        );
    }

    #[test]
    fn test_pow_cube_root() {
        let twenty_seven = ONE * 27;
        let third = ONE / 3;
        let result = LogExpMath::pow(twenty_seven, third).unwrap();
        let expected = ONE * 3;
        let diff = result.abs_diff(expected);
        assert!(
            diff < 10_000_000_000,
            "cbrt(27) = {} vs expected {}, diff = {}",
            result,
            expected,
            diff
        );
    }

    #[test]
    fn test_pow_large_balance_50_50() {
        let balance = ONE;
        let weight = ONE / 2;
        let result = LogExpMath::pow(balance, weight).unwrap();
        assert_eq!(result, ONE);
    }

    #[test]
    fn test_pow_large_balance_real() {
        let balance = 1_000_000_000_000_000_000_000u128;
        let weight = ONE / 2;
        let result = LogExpMath::pow(balance, weight).unwrap();
        let expected = 31_622_776_601_683_793_319u128;
        let diff = result.abs_diff(expected);
        let tolerance = expected / 1_000_000;
        assert!(
            diff < tolerance,
            "pow(1e21, 0.5) = {} vs expected {}, diff = {}",
            result,
            expected,
            diff
        );
    }

    #[test]
    fn test_pow_fractional_base() {
        let base = ONE / 1000;
        let weight = ONE / 2;
        let result = LogExpMath::pow(base, weight).unwrap();
        let expected = 31_622_776_601_683_793u128;
        let diff = result.abs_diff(expected);
        let tolerance = expected / 100_000;
        assert!(
            diff < tolerance,
            "pow(0.001, 0.5) = {} vs expected {}, diff = {}",
            result,
            expected,
            diff
        );
    }

    #[test]
    fn test_pow_half_squared_round_trips() {
        let balance = 1_000_000_000_000_000_000_000u128;
        let weight = ONE / 2;

        let powered = LogExpMath::pow(balance, weight).unwrap();
        let squared = mul_div_down(powered, powered, ONE).unwrap();

        let expected = balance;
        let diff = squared.abs_diff(expected);
        let tolerance = expected / 1_000_000;
        assert!(
            diff < tolerance,
            "pow(x, 0.5)^2 = {} vs expected {}, diff = {}",
            squared,
            expected,
            diff
        );
    }

    /// `sqrt(a) · sqrt(b)` is constant along `a · b = const`.
    #[test]
    fn test_pow_half_product_is_geometric_mean() {
        let w = ONE / 2;
        let b_a_before = 1_000_000_000_000_000_000_000u128;
        let b_b_before = 1_000_000_000_000_000_000_000u128;

        let p_a = LogExpMath::pow(b_a_before, w).unwrap();
        let p_b = LogExpMath::pow(b_b_before, w).unwrap();
        let gm_before = mul_div_down(p_a, p_b, ONE).unwrap();

        let b_a_after = 1_100_000_000_000_000_000_000u128;
        let b_b_after = 909_090_909_090_909_090_909u128;

        let p_a2 = LogExpMath::pow(b_a_after, w).unwrap();
        let p_b2 = LogExpMath::pow(b_b_after, w).unwrap();
        let gm_after = mul_div_down(p_a2, p_b2, ONE).unwrap();

        let diff = gm_after.abs_diff(gm_before);
        let tolerance = gm_before / 10_000;
        assert!(
            diff < tolerance,
            "geometric mean drift: before = {}, after = {}, diff = {}",
            gm_before,
            gm_after,
            diff
        );
    }
}
