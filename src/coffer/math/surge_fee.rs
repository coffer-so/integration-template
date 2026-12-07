// PORTED VERBATIM from the Coffer contract's `src/math/surge_fee.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Sell-off surge fee: rises with the max-selloff window fill, charged on
//! `amount_out`. Piecewise linear in fill: 0 up to the threshold, `low → mid`
//! to the kink, `mid → high` to 100%; values in `PERCENT_SCALE` units.

use crate::coffer::prelude::*;

use crate::coffer::constants::{ONE, PERCENT_SCALE};
use crate::coffer::errors::ErrorCode;
use crate::coffer::math::udiv::{udiv, udiv_ceil};

/// `ceil(numerator / denominator)` without overflow.
fn ceil_div(numerator: u128, denominator: u128) -> u128 {
    udiv_ceil(numerator, denominator)
}

/// Window fill at 1e18 scale, capped at ONE, rounded up (never below the
/// real fee rate). `cap` must be non-zero.
fn fill_ratio(effective_selloff: u64, cap: u64) -> u128 {
    ceil_div(effective_selloff.min(cap) as u128 * ONE, cap as u128)
}

/// Average fee rate over the taxed part of `[before, after]`, 1e18 scale:
/// `avg = ∫ rate(f) df / (f1 - f0)` by at most two trapezoids, rounded up.
/// Integrated, not sampled at the endpoint, so splitting a sell does not
/// change the charge. `kink == 0` (or outside `(threshold, 100%)`) means one
/// line from `low` to `high`. Intermediates <= 2 * ONE^2.
// Audit: M-05
#[allow(clippy::too_many_arguments)]
pub fn calc_surge_fee_rate(
    effective_selloff_before: u64,
    effective_selloff_after: u64,
    cap: u64,
    threshold_pct: u16,
    slope_low_pct: u16,
    slope_mid_pct: u16,
    slope_high_pct: u16,
    kink_pct: u8,
) -> Result<u128> {
    if cap == 0 || slope_high_pct == 0 || threshold_pct as u64 >= PERCENT_SCALE {
        return Ok(0);
    }
    let scale = PERCENT_SCALE as u128;
    let threshold = udiv(threshold_pct as u128 * ONE, scale);
    let lo = fill_ratio(effective_selloff_before, cap).max(threshold);
    let hi = fill_ratio(effective_selloff_after, cap);
    if hi <= threshold {
        return Ok(0);
    }
    let kink = udiv(kink_pct as u128 * ONE, 100);
    let has_kink = kink > threshold && kink < ONE;
    // Clamp each point to 100% and to its predecessor: an unordered curve
    // flattens instead of underflowing.
    let low_bps = (slope_low_pct as u128).min(scale);
    let mid_bps = (slope_mid_pct as u128).min(scale).max(low_bps);
    let high_bps =
        (slope_high_pct as u128)
            .min(scale)
            .max(if has_kink { mid_bps } else { low_bps });
    let low = udiv(low_bps * ONE, scale);
    let mid = udiv(mid_bps * ONE, scale);
    let high = udiv(high_bps * ONE, scale);
    let rate = |position: u128| -> u128 {
        let (start, end, base, peak) = if !has_kink {
            (threshold, ONE, low, high)
        } else if position <= kink {
            (threshold, kink, low, mid)
        } else {
            (kink, ONE, mid, high)
        };
        base + ceil_div((peak - base) * (position - start), end - start)
    };
    if hi <= lo {
        return Ok(rate(hi));
    }
    let twice_area = if has_kink && lo < kink && hi > kink {
        (rate(lo) + mid) * (kink - lo) + (mid + rate(hi)) * (hi - kink)
    } else {
        (rate(lo) + rate(hi)) * (hi - lo)
    };
    Ok(ceil_div(twice_area, 2 * (hi - lo)).min(ONE))
}

/// `calc_surge_fee_rate` in whole `PERCENT_SCALE` units, rounded up.
/// Settlement uses the 1e18 rate directly.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn calc_surge_fee_pct(
    before: u64,
    after: u64,
    cap: u64,
    threshold: u16,
    low: u16,
    mid: u16,
    high: u16,
    kink: u8,
) -> Result<u64> {
    let rate = calc_surge_fee_rate(before, after, cap, threshold, low, mid, high, kink)?;
    Ok(ceil_div(rate * PERCENT_SCALE as u128, ONE) as u64)
}

/// Surge fee in raw output units: the taxed window span is cut into
/// `SURGE_FEE_SEGMENTS` and each segment's output is charged at its own
/// average rate (the window is in input units, the fee is on concave output).
/// `cumulative_out(u)` is the curve output from the swap's start to window
/// position `u`, called at most `SURGE_FEE_SEGMENTS` times. Sums at 1e18
/// scale, rounds up once, caps at `amount_out`.
#[allow(clippy::too_many_arguments)]
pub fn calc_surge_fee_amount<F>(
    before: u64,
    after: u64,
    cap: u64,
    threshold: u16,
    low: u16,
    mid: u16,
    high: u16,
    kink: u8,
    amount_out: u64,
    mut cumulative_out: F,
) -> Result<u64>
where
    F: FnMut(u64) -> Result<u64>,
{
    if calc_surge_fee_rate(before, after, cap, threshold, low, mid, high, kink)? == 0 {
        return Ok(0);
    }
    // Threshold floored in raw window units: the remainder is taxed.
    let threshold_units = udiv(cap as u128 * threshold as u128, PERCENT_SCALE as u128);
    let taxed_lo = (before as u128).max(threshold_units);
    if after as u128 <= taxed_lo {
        return Ok(0);
    }
    let segments = crate::coffer::constants::SURGE_FEE_SEGMENTS as u128;
    let width = after as u128 - taxed_lo;
    let mut previous_u = taxed_lo;
    let mut previous_y = if taxed_lo <= before as u128 {
        0
    } else {
        cumulative_out(taxed_lo as u64)?
    };
    let mut fee_numerator = 0u128;
    for k in 1..=segments {
        let u = taxed_lo + udiv(width * k, segments);
        if u == previous_u {
            continue;
        }
        let y = if k == segments {
            amount_out
        } else {
            cumulative_out(u as u64)?
        };
        // The floored curve is monotone only up to a few ULP: a dip adds no
        // fee instead of aborting, and the running max keeps later segments exact.
        let segment_out = y.saturating_sub(previous_y);
        if segment_out > 0 {
            let rate = calc_surge_fee_rate(
                previous_u as u64,
                u as u64,
                cap,
                threshold,
                low,
                mid,
                high,
                kink,
            )?;
            fee_numerator = fee_numerator
                .checked_add(segment_out as u128 * rate)
                .ok_or(ErrorCode::MathOverflow)?;
        }
        previous_u = u;
        previous_y = y.max(previous_y);
    }
    Ok(ceil_div(fee_numerator, ONE).min(amount_out as u128) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALE: u64 = PERCENT_SCALE; // 10_000

    #[test]
    fn disabled_when_cap_zero() {
        assert_eq!(
            calc_surge_fee_pct(0, 100, 0, 8000, 200, 200, 3000, 0).unwrap(),
            0
        );
    }

    #[test]
    fn disabled_when_slope_high_zero() {
        assert_eq!(
            calc_surge_fee_pct(0, 100, 100, 8000, 0, 0, 0, 0).unwrap(),
            0
        );
    }

    #[test]
    fn zero_below_threshold() {
        assert_eq!(
            calc_surge_fee_pct(0, 50, 100, 8000, 200, 200, 3000, 0).unwrap(),
            0
        );
    }

    #[test]
    fn full_sweep_is_the_curve_average_not_the_endpoint() {
        let avg = calc_surge_fee_pct(0, 10_000, 10_000, 8000, 0, 0, 3000, 0).unwrap();
        assert!(avg > 0 && avg < 3000, "avg over full sweep = {avg}");
    }

    /// Total fee of a sell sliced into `parts` (window `from..to` each):
    /// taxed output through an equal-weight curve times the average rate.
    fn simulate(parts: &[(u64, u64)], cap: u64, thr: u16, low: u16, high: u16) -> u128 {
        use crate::coffer::math::PoolMath;
        const VB: u64 = 1_000_000;
        const W: u64 = 5_000;
        let mut vb_in = VB;
        let mut vb_out = VB;
        let mut total_fee: u128 = 0;

        for &(from, to) in parts {
            let amount_in = to - from;
            let amount_out =
                PoolMath::calc_out_given_in(vb_in, W, vb_out, W, amount_in, vb_out).unwrap();

            let avg = calc_surge_fee_pct(from, to, cap, thr, low, low, high, 0).unwrap() as u128;
            // Only the output produced above the threshold is charged.
            let thr_units = (cap as u128) * (thr as u128) / 10_000;
            let taxed_out = if (from as u128) >= thr_units {
                amount_out
            } else if (to as u128) <= thr_units {
                0
            } else {
                let untaxed_span = thr_units - from as u128;
                let x_untaxed = (amount_in as u128) * untaxed_span / (amount_in as u128);
                let x_untaxed = (x_untaxed.min(untaxed_span)) as u64;
                let y_untaxed =
                    PoolMath::calc_out_given_in(vb_in, W, vb_out, W, x_untaxed, vb_out).unwrap();
                amount_out.saturating_sub(y_untaxed)
            };
            total_fee += (taxed_out as u128) * avg / 10_000;

            vb_in += amount_in;
            vb_out -= amount_out;
        }
        total_fee
    }

    /// Whole vs split stays within 10%: the average rate over-estimates the
    /// output-weighted integral, more so in one step.
    #[test]
    fn splitting_a_sell_does_not_materially_reduce_the_fee() {
        let cap = 1_000u64;
        let (thr, low, high) = (8000u16, 0u16, 3000u16);

        let whole = simulate(&[(0, 1000)], cap, thr, low, high);
        let cases: [(&str, u128); 3] = [
            (
                "800+200",
                simulate(&[(0, 800), (800, 1000)], cap, thr, low, high),
            ),
            (
                "800+100+100",
                simulate(&[(0, 800), (800, 900), (900, 1000)], cap, thr, low, high),
            ),
            (
                "5×200",
                simulate(
                    &[(0, 200), (200, 400), (400, 600), (600, 800), (800, 1000)],
                    cap,
                    thr,
                    low,
                    high,
                ),
            ),
        ];
        for (label, split) in cases {
            assert!(split > 0, "split {label} paid nothing");
            let ratio = whole as f64 / split as f64;
            assert!(
                ratio <= 1.10,
                "split {label} vs whole {whole}, ratio too high"
            );
        }
    }

    // Audit: M-05
    #[test]
    fn regression_audit_m05_split_dodge_closed() {
        let cap = 1_000u64;
        let (thr, low, high) = (8000u16, 0u16, 3000u16);
        let whole = simulate(&[(0, 1000)], cap, thr, low, high);
        let split = simulate(&[(0, 800), (800, 1000)], cap, thr, low, high);
        assert!(
            whole as f64 / split as f64 <= 1.10,
            "whole {whole} vs split {split} — the dodge is back"
        );
    }

    #[test]
    fn neg_splitting_cannot_inflate_the_fee_either() {
        let cap = 1_000u64;
        let (thr, low, high) = (8000u16, 0u16, 3000u16);
        let whole = simulate(&[(0, 1000)], cap, thr, low, high);
        let split = simulate(&[(0, 800), (800, 1000)], cap, thr, low, high);
        assert!(split <= whole, "splitting cost MORE: {split} vs {whole}");
    }

    /// Auditor's PoC had single = 30 vs split = 6: no split may be 5x cheaper.
    // Audit: M-05
    #[test]
    fn auditor_poc_m05_numbers() {
        let cap = 1_000u64;
        let (thr, lo, hi) = (8000u16, 0u16, 3000u16);

        let single = simulate(&[(0, 1000)], cap, thr, lo, hi);
        let two_way = simulate(&[(0, 800), (800, 1000)], cap, thr, lo, hi);
        let three_way = simulate(&[(0, 800), (800, 900), (900, 1000)], cap, thr, lo, hi);
        let fifths = simulate(
            &[(0, 200), (200, 400), (400, 600), (600, 800), (800, 1000)],
            cap,
            thr,
            lo,
            hi,
        );

        println!(
            "M-05 after fix: single={single} 800+200={two_way} \
             800+100+100={three_way} 5x200={fifths}"
        );

        for (label, split) in [
            ("800+200", two_way),
            ("800+100+100", three_way),
            ("5x200", fifths),
        ] {
            assert!(split > 0, "{label} paid nothing");
            assert!(
                single < split * 5,
                "the auditor's 5x-cheaper dodge still reproduces for {label}: \
                 single={single} split={split}"
            );
        }
    }

    #[test]
    fn monotonic_in_end_fill() {
        let mut last = 0u64;
        for fill in [8001u64, 8500, 9000, 9500, 9900, 10_000] {
            let f = calc_surge_fee_pct(8000, fill, 10_000, 8000, 200, 200, 3000, 0).unwrap();
            assert!(f >= last, "fee dropped at fill {fill}: {f} < {last}");
            last = f;
        }
    }

    #[test]
    fn saturates_above_full_fill() {
        let f = calc_surge_fee_pct(10_000, 99_999, 10_000, 8000, 200, 200, 3000, 0).unwrap();
        assert!(f <= SCALE);
    }

    #[test]
    fn fee_never_exceeds_scale() {
        let f = calc_surge_fee_pct(0, 10_000, 10_000, 0, 9000, 9000, SCALE as u16, 0).unwrap();
        assert!(f <= SCALE);
    }

    #[test]
    fn degenerate_interval_uses_point_rate() {
        let f = calc_surge_fee_pct(10_000, 10_000, 10_000, 8000, 200, 200, 3000, 0).unwrap();
        assert_eq!(f, 3000);
    }

    #[test]
    fn threshold_zero_taxes_from_start() {
        let f = calc_surge_fee_pct(0, 10_000, 10_000, 0, 0, 0, 10_000, 0).unwrap();
        assert!(
            f > 0 && f < 10_000,
            "average over [0,1] of a convex curve: {f}"
        );
    }
}

/// The curve stays safe and monotone for legal and illegal configs alike.
#[cfg(test)]
mod curve_shape_tests {
    use super::*;

    const SCALE: u64 = PERCENT_SCALE;

    /// Point rate at `fill` (`before == after`).
    fn rate(fill: u64, cap: u64, thr: u16, lo: u16, mid: u16, hi: u16, kink: u8) -> u64 {
        calc_surge_fee_pct(fill, fill, cap, thr, lo, mid, hi, kink).unwrap()
    }

    #[test]
    fn pos_curve_hits_its_three_points() {
        let (cap, thr, lo, mid, hi, kink) = (10_000u64, 2_000u16, 100u16, 500u16, 5_000u16, 60u8);
        // `lo + 1`: the ramp portion rounds up.
        assert_eq!(
            rate(2_001, cap, thr, lo, mid, hi, kink),
            lo as u64 + 1,
            "just past the threshold"
        );
        assert_eq!(
            rate(6_000, cap, thr, lo, mid, hi, kink),
            mid as u64,
            "at the kink"
        );
        assert_eq!(
            rate(10_000, cap, thr, lo, mid, hi, kink),
            hi as u64,
            "at full fill"
        );
    }

    /// At the threshold the fee is 0; one unit above it is already `low`.
    #[test]
    fn pos_threshold_is_a_step_not_a_ramp() {
        let (cap, thr, lo, mid, hi, kink) = (10_000u64, 3_000u16, 250u16, 800u16, 4_000u16, 70u8);
        assert_eq!(
            rate(3_000, cap, thr, lo, mid, hi, kink),
            0,
            "at the threshold: untaxed"
        );
        assert_eq!(
            rate(3_001, cap, thr, lo, mid, hi, kink),
            lo as u64 + 1,
            "one unit above: low, plus the deliberate round-up of the ramp"
        );
    }

    #[test]
    fn pos_each_segment_is_linear() {
        let (cap, thr, lo, mid, hi, kink) = (10_000u64, 0u16, 0u16, 400u16, 2_000u16, 50u8);
        // (0 + 400) / 2 = 200
        assert_eq!(rate(2_500, cap, thr, lo, mid, hi, kink), 200);
        // (400 + 2000) / 2 = 1200
        assert_eq!(rate(7_500, cap, thr, lo, mid, hi, kink), 1_200);
    }

    #[test]
    fn pos_rate_is_monotonic_in_fill_for_every_legal_shape() {
        for (thr, lo, mid, hi, kink) in [
            (0u16, 0u16, 0u16, 10_000u16, 50u8),
            (2_000, 100, 500, 5_000, 60),
            (8_000, 0, 0, 3_000, 90),
            (5_000, 1_000, 1_000, 1_000, 75), // flat
            (0, 0, 9_999, 10_000, 1),
            (0, 0, 1, 10_000, 99),
        ] {
            let mut last = 0u64;
            for fill in (0..=10_000).step_by(97) {
                let r = rate(fill, 10_000, thr, lo, mid, hi, kink);
                assert!(
                    r >= last,
                    "fee FELL at fill {fill} for ({thr},{lo},{mid},{hi},{kink}): {r} < {last}"
                );
                last = r;
            }
        }
    }

    #[test]
    fn pos_zero_kink_is_a_single_line_and_ignores_mid() {
        let (cap, thr, lo, hi) = (10_000u64, 0u16, 0u16, 1_000u16);
        for junk_mid in [0u16, 1, 500, 9_999, u16::MAX] {
            assert_eq!(
                rate(5_000, cap, thr, lo, junk_mid, hi, 0),
                500,
                "mid must not matter"
            );
        }
    }

    #[test]
    fn neg_mid_below_low_never_dips_under_low() {
        let (cap, thr, lo, hi, kink) = (10_000u64, 0u16, 5_000u16, 8_000u16, 50u8);
        for bad_mid in [0u16, 1, 100, 4_999] {
            // Strictly above the threshold: at or below it the fee is 0.
            for fill in [1u64, 1_000, 2_500, 4_999, 5_000] {
                let r = rate(fill, cap, thr, lo, bad_mid, hi, kink);
                assert!(
                    r >= lo as u64,
                    "fee {r} dipped below low {lo} at fill {fill}"
                );
            }
        }
    }

    #[test]
    fn neg_high_below_mid_never_falls_after_the_kink() {
        let (cap, thr, lo, mid, kink) = (10_000u64, 0u16, 0u16, 6_000u16, 50u8);
        for bad_hi in [0u16, 1, 100, 5_999] {
            let at_kink = rate(5_000, cap, thr, lo, mid, bad_hi, kink);
            for fill in [5_001u64, 6_000, 8_000, 10_000] {
                let r = rate(fill, cap, thr, lo, mid, bad_hi, kink);
                assert!(
                    r >= at_kink,
                    "fee fell from {at_kink} to {r} after the kink with high={bad_hi}"
                );
            }
        }
    }

    #[test]
    fn neg_rate_never_exceeds_one_hundred_percent() {
        for (thr, lo, mid, hi, kink) in [
            (0u16, u16::MAX, u16::MAX, u16::MAX, 50u8),
            (0, 0, u16::MAX, u16::MAX, 1),
            (0, 9_000, 9_500, u16::MAX, 99),
            (9_999, 10_000, 10_000, 10_000, 0),
        ] {
            for fill in (0..=10_000).step_by(313) {
                let r = rate(fill, 10_000, thr, lo, mid, hi, kink);
                assert!(r <= SCALE, "fee {r} exceeded PERCENT_SCALE at fill {fill}");
            }
        }
    }

    /// A zero-width first segment is treated as "no kink".
    #[test]
    fn neg_kink_at_or_below_threshold_degenerates_safely() {
        let (cap, thr, lo, mid, hi) = (10_000u64, 5_000u16, 0u16, 9_000u16, 1_000u16);
        for bad_kink in [1u8, 10, 25, 50] {
            for fill in (0..=10_000).step_by(499) {
                let r = rate(fill, cap, thr, lo, mid, hi, bad_kink);
                assert!(r <= SCALE);
            }
            assert_eq!(
                rate(7_500, cap, thr, lo, mid, hi, bad_kink),
                rate(7_500, cap, thr, lo, 0, hi, 0),
            );
        }
    }

    /// A zero-width second segment is treated as "no kink".
    #[test]
    fn neg_kink_at_full_fill_degenerates_safely() {
        let (cap, thr, lo, mid, hi) = (10_000u64, 0u16, 0u16, 500u16, 1_000u16);
        for fill in (0..=10_000).step_by(499) {
            assert!(rate(fill, cap, thr, lo, mid, hi, 100) <= SCALE);
        }
        assert_eq!(
            rate(5_000, cap, thr, lo, mid, hi, 100),
            rate(5_000, cap, thr, lo, 0, hi, 0),
        );
    }

    #[test]
    fn neg_kink_above_one_hundred_does_not_wrap() {
        let (cap, thr, lo, mid, hi) = (10_000u64, 0u16, 0u16, 500u16, 1_000u16);
        for bad in [101u8, 128, 200, 255] {
            for fill in (0..=10_000).step_by(997) {
                assert!(rate(fill, cap, thr, lo, mid, hi, bad) <= SCALE);
            }
        }
    }

    #[test]
    fn neg_threshold_at_or_above_scale_never_charges() {
        for thr in [10_000u16, 10_001, 20_000, u16::MAX] {
            for fill in [0u64, 5_000, 9_999, 10_000] {
                assert_eq!(rate(fill, 10_000, thr, 0, 5_000, 10_000, 50), 0);
            }
        }
    }

    #[test]
    fn neg_zero_cap_charges_nothing() {
        for fill in [0u64, 1, u64::MAX] {
            assert_eq!(rate(fill, 0, 0, 0, 5_000, 10_000, 50), 0);
        }
    }

    #[test]
    fn neg_fill_beyond_cap_saturates() {
        let (cap, thr, lo, mid, hi, kink) = (1_000u64, 0u16, 0u16, 500u16, 1_000u16, 50u8);
        let at_full = rate(1_000, cap, thr, lo, mid, hi, kink);
        for over in [1_001u64, 5_000, u64::MAX / 2] {
            assert_eq!(rate(over, cap, thr, lo, mid, hi, kink), at_full);
        }
    }

    #[test]
    fn neg_extreme_inputs_do_not_overflow() {
        for &(before, after, cap) in &[
            (0u64, u64::MAX, u64::MAX),
            (u64::MAX - 1, u64::MAX, u64::MAX),
            (0, 1, 1),
            (u64::MAX, u64::MAX, 1),
        ] {
            for kink in [0u8, 1, 50, 99, 100, 255] {
                let r = calc_surge_fee_pct(before, after, cap, 0, 0, 5_000, 10_000, kink);
                assert!(r.is_ok(), "overflowed at ({before},{after},{cap},{kink})");
                assert!(r.unwrap() <= SCALE);
            }
        }
    }

    #[test]
    fn pos_average_is_bracketed_by_the_endpoint_rates() {
        let (cap, thr, lo, mid, hi, kink) = (10_000u64, 1_000u16, 200u16, 1_500u16, 9_000u16, 70u8);
        for (a, b) in [
            (1_000u64, 3_000u64),
            (3_000, 7_000),
            (7_000, 10_000),
            (1_000, 10_000),
            (6_900, 7_100),
        ] {
            let avg = calc_surge_fee_pct(a, b, cap, thr, lo, mid, hi, kink).unwrap();
            let ra = rate(a, cap, thr, lo, mid, hi, kink);
            let rb = rate(b, cap, thr, lo, mid, hi, kink);
            // +1 slack for the round-up.
            assert!(
                avg + 1 >= ra && avg <= rb + 1,
                "average {avg} outside [{ra}, {rb}] on [{a}, {b}]"
            );
        }
    }

    /// `avg × width` over the whole equals the two halves within 0.1%.
    #[test]
    fn pos_integral_is_additive_across_the_kink() {
        let (cap, thr, lo, mid, hi, kink) = (10_000u64, 0u16, 0u16, 1_000u16, 5_000u16, 40u8);
        let whole = calc_surge_fee_pct(0, 10_000, cap, thr, lo, mid, hi, kink).unwrap() as u128
            * 10_000u128;
        let left =
            calc_surge_fee_pct(0, 4_000, cap, thr, lo, mid, hi, kink).unwrap() as u128 * 4_000u128;
        let right = calc_surge_fee_pct(4_000, 10_000, cap, thr, lo, mid, hi, kink).unwrap() as u128
            * 6_000u128;
        let sum = left + right;
        let diff = whole.abs_diff(sum);
        assert!(
            diff * 1_000 <= whole,
            "integral not additive across the kink: whole {whole} vs {sum}"
        );
    }
}
