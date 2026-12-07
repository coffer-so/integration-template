// PORTED VERBATIM from the Coffer contract's `src/math/udiv.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Exact `u128 / u64`-sized-divisor division built from native 64-bit divisions.
//!
//! SBF lowers `u128 / u128` to a software routine costing several hundred compute
//! units. Almost every divisor in the pool math fits `u64` (`ONE`, basis-point scales,
//! balances, the `e^x` table below `e^4`), where two or three 64-bit divisions give the
//! same floor quotient. Floor division is unique, so these helpers are bit-identical to
//! `/` and `%`; a divisor above `u64::MAX` falls back to the native operators.
//!
//! Like `/` and `%`, every helper panics on a zero divisor.

const DIGIT: u64 = 0xFFFF_FFFF;

/// `floor((hi * 2^64 + lo) / divisor)` for `hi < divisor`, `divisor >= 2^32`.
/// Knuth algorithm D with 32-bit digits (Hacker's Delight `divlu`).
#[inline(always)]
fn div_wide_by_u64(hi: u64, lo: u64, divisor: u64) -> u64 {
    let shift = divisor.leading_zeros();
    let v = divisor << shift;
    let v_hi = v >> 32;
    let v_lo = v & DIGIT;
    let u_top = if shift == 0 {
        hi
    } else {
        (hi << shift) | (lo >> (64 - shift))
    };
    let u_low = lo << shift;
    let u_1 = u_low >> 32;
    let u_0 = u_low & DIGIT;

    let mut q_1 = u_top / v_hi;
    let mut r_hat = u_top.wrapping_sub(q_1.wrapping_mul(v_hi));
    while q_1 > DIGIT || q_1.wrapping_mul(v_lo) > ((r_hat << 32) | u_1) {
        q_1 = q_1.wrapping_sub(1);
        r_hat = r_hat.wrapping_add(v_hi);
        if r_hat > DIGIT {
            break;
        }
    }

    let u_mid = (u_top << 32)
        .wrapping_add(u_1)
        .wrapping_sub(q_1.wrapping_mul(v));

    let mut q_0 = u_mid / v_hi;
    let mut r_hat = u_mid.wrapping_sub(q_0.wrapping_mul(v_hi));
    while q_0 > DIGIT || q_0.wrapping_mul(v_lo) > ((r_hat << 32) | u_0) {
        q_0 = q_0.wrapping_sub(1);
        r_hat = r_hat.wrapping_add(v_hi);
        if r_hat > DIGIT {
            break;
        }
    }

    (q_1 << 32) | q_0
}

/// `numerator / divisor` for a divisor that fits `u64`.
#[inline(always)]
fn div_by_u64(numerator: u128, divisor: u64) -> u128 {
    let hi = (numerator >> 64) as u64;
    let lo = numerator as u64;
    if hi == 0 {
        return (lo / divisor) as u128;
    }
    if divisor <= DIGIT {
        // Schoolbook long division; every partial dividend is below 2^64.
        let q_hi = hi / divisor;
        let rem = hi % divisor;
        let part = (rem << 32) | (lo >> 32);
        let q_1 = part / divisor;
        let rem = part % divisor;
        let part = (rem << 32) | (lo & DIGIT);
        let q_0 = part / divisor;
        return ((q_hi as u128) << 64) | ((q_1 << 32) | q_0) as u128;
    }
    let q_hi = hi / divisor;
    let rem = hi % divisor;
    let q_lo = div_wide_by_u64(rem, lo, divisor);
    ((q_hi as u128) << 64) | q_lo as u128
}

/// `numerator / divisor`.
#[inline]
pub fn udiv(numerator: u128, divisor: u128) -> u128 {
    if divisor > u64::MAX as u128 {
        return numerator / divisor;
    }
    div_by_u64(numerator, divisor as u64)
}

/// `(numerator / divisor, numerator % divisor)`.
#[inline]
pub fn udivrem(numerator: u128, divisor: u128) -> (u128, u128) {
    if divisor > u64::MAX as u128 {
        return (numerator / divisor, numerator % divisor);
    }
    let quotient = div_by_u64(numerator, divisor as u64);
    // quotient * divisor <= numerator, so neither operation wraps.
    let remainder = numerator.wrapping_sub(quotient.wrapping_mul(divisor));
    (quotient, remainder)
}

/// `numerator % divisor`.
#[inline]
pub fn urem(numerator: u128, divisor: u128) -> u128 {
    udivrem(numerator, divisor).1
}

/// `ceil(numerator / divisor)`.
#[inline]
pub fn udiv_ceil(numerator: u128, divisor: u128) -> u128 {
    let (quotient, remainder) = udivrem(numerator, divisor);
    quotient + u128::from(remainder != 0)
}

/// `numerator / divisor` with Rust's truncation toward zero, `divisor > 0`.
/// Total: the magnitude is at most `2^127`, and `2^127` occurs only for a negative numerator,
/// where the wrapping negation of its bit pattern is exactly `i128::MIN`.
#[inline]
pub fn idiv(numerator: i128, divisor: u128) -> i128 {
    let quotient = udiv(numerator.unsigned_abs(), divisor) as i128;
    if numerator < 0 {
        quotient.wrapping_neg()
    } else {
        quotient
    }
}

/// `(numerator / divisor, numerator % divisor)` with Rust's signs, `divisor > 0`.
#[inline]
pub fn idivrem(numerator: i128, divisor: u128) -> (i128, i128) {
    let (quotient, remainder) = udivrem(numerator.unsigned_abs(), divisor);
    if numerator < 0 {
        (
            (quotient as i128).wrapping_neg(),
            (remainder as i128).wrapping_neg(),
        )
    } else {
        (quotient as i128, remainder as i128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ONE: u128 = 1_000_000_000_000_000_000;

    fn check(n: u128, d: u128) {
        assert_eq!(udiv(n, d), n / d, "udiv {n} / {d}");
        assert_eq!(urem(n, d), n % d, "urem {n} % {d}");
        assert_eq!(udivrem(n, d), (n / d, n % d));
        assert_eq!(udiv_ceil(n, d), n / d + u128::from(n % d != 0));
    }

    fn check_signed(n: i128, d: u128) {
        let d_i = d as i128;
        assert_eq!(idiv(n, d), n / d_i, "idiv {n} / {d}");
        assert_eq!(idivrem(n, d), (n / d_i, n % d_i));
    }

    #[test]
    fn signed_minimum_does_not_overflow() {
        assert_eq!(idiv(i128::MIN, 1), i128::MIN);
        assert_eq!(idivrem(i128::MIN, 1), (i128::MIN, 0));
        assert_eq!(idiv(i128::MIN, 2), i128::MIN / 2);
        assert_eq!(idiv(i128::MIN, ONE), i128::MIN / ONE as i128);
        assert_eq!(
            idivrem(i128::MIN, ONE),
            (i128::MIN / ONE as i128, i128::MIN % ONE as i128)
        );
        assert_eq!(idiv(i128::MIN, i128::MAX as u128), -1);
        assert_eq!(idivrem(i128::MIN, i128::MAX as u128), (-1, -1));
        // A divisor above `i128::MAX` has no native counterpart: the quotient is 0 or -1.
        assert_eq!(idivrem(i128::MIN, 1 << 127), (-1, 0));
        assert_eq!(idivrem(i128::MIN, (1 << 127) + 1), (0, i128::MIN));
        assert_eq!(idiv(i128::MIN + 1, 1), i128::MIN + 1);
        assert_eq!(idiv(i128::MAX, 1), i128::MAX);
    }

    const EDGE_DIVISORS: [u128; 20] = [
        1,
        2,
        3,
        10_000,
        DIGIT as u128 - 1,
        DIGIT as u128,
        DIGIT as u128 + 1,
        DIGIT as u128 + 2,
        (1 << 33) - 1,
        ONE - 1,
        ONE,
        ONE + 1,
        1_064_494_458_917_859_429,
        7_389_056_098_930_650_227,
        (1 << 63) - 1,
        1 << 63,
        (1 << 63) + 1,
        u64::MAX as u128 - 1,
        u64::MAX as u128,
        u64::MAX as u128 + 1,
    ];

    fn edge_numerators(d: u128) -> Vec<u128> {
        let mut out = vec![
            0,
            1,
            d - 1,
            d,
            d + 1,
            u64::MAX as u128,
            u64::MAX as u128 + 1,
            u128::MAX,
            u128::MAX - 1,
            u128::MAX / 2,
            ONE * ONE,
            ONE * ONE - 1,
        ];
        for k in [1u128, 2, DIGIT as u128, 1 << 32, u64::MAX as u128] {
            if let Some(m) = d.checked_mul(k) {
                out.push(m);
                out.push(m - 1);
                out.push(m.saturating_add(1));
            }
        }
        // Dividends around `d * 2^64`, where the quotient digits saturate.
        if let Some(m) = d.checked_shl(64).filter(|m| m >> 64 == d) {
            out.push(m);
            out.push(m - 1);
            out.push(m.saturating_add(d - 1));
        }
        out
    }

    #[test]
    fn edges_match_native_division() {
        for d in EDGE_DIVISORS {
            for n in edge_numerators(d) {
                check(n, d);
                if n <= i128::MAX as u128 && d <= i128::MAX as u128 {
                    check_signed(n as i128, d);
                    check_signed(-(n as i128), d);
                }
            }
        }
    }

    #[test]
    fn quotient_digit_correction_paths_match() {
        // Divisors with a maximal low digit and a minimal high digit force the
        // `q_hat` over-estimates that the correction loops repair.
        for d in [
            0x8000_0000_FFFF_FFFFu128,
            0x8000_0000_0000_0001,
            0xFFFF_FFFF_0000_0001,
            0x1_0000_0001,
            0x1_FFFF_FFFF,
        ] {
            for hi in [0u128, 1, d / 2, d - 1] {
                for lo in [0u128, 1, 0xFFFF_FFFF, 0x1_0000_0000, u64::MAX as u128] {
                    check((hi << 64) | lo, d);
                }
            }
        }
    }

    #[test]
    #[should_panic]
    fn zero_divisor_panics_like_native() {
        let _ = udiv(std::hint::black_box(5), std::hint::black_box(0));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(200_000))]

        #[test]
        fn random_matches_native(n in any::<u128>(), d in 1u128..) {
            check(n, d);
        }

        #[test]
        fn u64_divisor_matches_native(n in any::<u128>(), d in 1u64..) {
            check(n, d as u128);
        }

        #[test]
        fn u32_divisor_matches_native(n in any::<u128>(), d in 1u32..) {
            check(n, d as u128);
        }

        #[test]
        fn reduced_dividend_matches_native(hi in any::<u64>(), lo in any::<u64>(), d in 1u64..) {
            // `hi < d`: the whole quotient comes from the wide step.
            let n = (((hi % d) as u128) << 64) | lo as u128;
            check(n, d as u128);
        }

        #[test]
        fn signed_matches_native(n in any::<i128>(), d in 1u128..=(i128::MAX as u128)) {
            check_signed(n, d);
        }

        #[test]
        fn signed_minimum_matches_native(d in 1u128..=(i128::MAX as u128)) {
            check_signed(i128::MIN, d);
        }

        #[test]
        fn fixed_point_shapes_match_native(a in any::<u64>(), b in any::<u64>(), d in 1u64..) {
            let product = a as u128 * b as u128;
            check(product, ONE);
            check(product, 10_000);
            check(product, d as u128);
            if let Some(scaled) = (a as u128).checked_mul(ONE) {
                check(scaled, d as u128);
            }
        }
    }
}
