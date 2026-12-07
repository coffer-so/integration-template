//! A conservative routing domain for the contract's segmented surge fee.
//!
//! Past the surge threshold the contract carves a fee out of the output in
//! four moving segments, each charged at its own average rate. That charge is
//! not the integral of a pointwise rate, so no marginal price reproduces it,
//! and with a curve reaching 100% the net output stops growing. Titan needs a
//! monotone output with a positive, non-increasing marginal price, so the
//! venue advertises only the prefix on which the surge fee is provably zero.
//! The exact quote remains responsible for every other contract limit.

use crate::coffer::{
    constants::PERCENT_SCALE, errors::ErrorCode, math::max_selloff::check_and_advance,
    state::CofferPool,
};

/// Net input remaining before the contract enters its surge zone.
///
/// `None` means surge imposes no additional routing limit. `Some(0)` means
/// the current window has no remaining surge-free prefix.
///
/// `calc_surge_fee_amount` returns zero for every swap whose window position
/// after the swap is at most `floor(cap * threshold / PERCENT_SCALE)` (its
/// `taxed_lo`), and taxes the remainder above it. The window transition runs
/// first, through the contract's own `check_and_advance`, so decay, rollover,
/// snapshot changes and carry-over rescaling all agree with the program.
pub(super) fn surge_free_headroom(
    pool: &CofferPool,
    in_idx: u8,
    now: i64,
) -> Result<Option<u64>, ErrorCode> {
    let idx = in_idx as usize;
    if idx >= pool.token_count as usize || idx >= pool.tokens.len() {
        return Err(ErrorCode::InvalidTokenIndex);
    }
    let slot = &pool.tokens[idx];
    let cfg = &slot.config;
    if cfg.max_selloff_pct == 0
        || cfg.variable_fee_slope_high_pct == 0
        || u64::from(cfg.variable_fee_threshold_pct) >= PERCENT_SCALE
    {
        return Ok(None);
    }

    let mut dynamics = slot.dynamics;
    let virtual_balance = dynamics.virtual_balance;
    let window = match check_and_advance(
        &mut dynamics,
        u64::from(cfg.max_selloff_pct),
        cfg.max_selloff_period_length,
        0,
        virtual_balance,
        now,
    ) {
        Ok(Some(window)) => window,
        Ok(None) => return Ok(None),
        Err(ErrorCode::MaxSelloffExceeded) => return Ok(Some(0)),
        Err(error) => return Err(error),
    };

    // A u64 cap times a threshold below SCALE fits u128; the quotient is
    // below the cap and fits u64.
    let threshold_units = (u128::from(window.max_selloff_cap)
        * u128::from(cfg.variable_fee_threshold_pct)
        / u128::from(PERCENT_SCALE)) as u64;
    Ok(Some(
        threshold_units.saturating_sub(window.effective_selloff_before),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coffer::math::surge_fee::calc_surge_fee_amount;

    const START: i64 = 1_000;

    fn pool(cap: u64, threshold: u16) -> CofferPool {
        let mut pool = CofferPool {
            token_count: 2,
            ..Default::default()
        };
        let slot = &mut pool.tokens[0];
        slot.config.max_selloff_pct = 10_000;
        slot.config.max_selloff_period_length = 60;
        slot.config.variable_fee_threshold_pct = threshold;
        slot.config.variable_fee_slope_low_pct = 100;
        slot.config.variable_fee_slope_mid_pct = 500;
        slot.config.variable_fee_slope_high_pct = 3_000;
        slot.dynamics.virtual_balance = cap;
        slot.dynamics.selloff_vb_snapshot = cap;
        slot.dynamics.window_start_timestamp = START;
        pool
    }

    /// The contract's surge charge for a swap moving the window from
    /// `before` to `after`, with one output atom per input atom.
    fn surge(pool: &CofferPool, before: u64, after: u64, cap: u64) -> u64 {
        let cfg = &pool.tokens[0].config;
        calc_surge_fee_amount(
            before,
            after,
            cap,
            cfg.variable_fee_threshold_pct,
            cfg.variable_fee_slope_low_pct,
            cfg.variable_fee_slope_mid_pct,
            cfg.variable_fee_slope_high_pct,
            cfg.variable_fee_kink_pct,
            after - before,
            |u| Ok(u - before),
        )
        .unwrap()
    }

    #[test]
    fn boundary_is_the_last_window_position_the_contract_does_not_tax() {
        for cap in [0, 1, 99, 9_999, 10_000, 10_001, 123_456_789, u64::MAX / 2] {
            for threshold in [0, 1, 1_234, 8_000, 9_999] {
                for spent_pct in [0u64, 10, 50] {
                    let mut pool = pool(cap, threshold);
                    let before = (cap as u128 * spent_pct as u128 / 100) as u64;
                    pool.tokens[0].dynamics.current_selloff = before;
                    let limit = surge_free_headroom(&pool, 0, START).unwrap().unwrap();
                    assert!(before + limit <= cap);
                    let ctx = format!("cap={cap}, threshold={threshold}, before={before}");
                    if limit > 0 {
                        assert_eq!(surge(&pool, before, before + limit, cap), 0, "{ctx}");
                    }
                    // One atom further is taxed (the low rate is non-zero here).
                    if before + limit < cap && cap >= 10_000 {
                        assert!(surge(&pool, before, before + limit + 1, cap) > 0, "{ctx}");
                    }
                }
            }
        }
    }

    #[test]
    fn threshold_is_floored_in_window_units() {
        let mut pool = pool(10_003, 1_234);
        pool.tokens[0].dynamics.current_selloff = 1_000;
        // floor(10_003 * 1_234 / 10_000) = 1_234.
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(234)));
        assert_eq!(surge(&pool, 1_000, 1_234, 10_003), 0);
        assert!(surge(&pool, 1_000, 1_235, 10_003) > 0);
    }

    #[test]
    fn threshold_zero_leaves_no_surge_free_prefix() {
        let pool = pool(1_000_000_000_000, 0);
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(0)));
        assert!(surge(&pool, 0, 1, 1_000_000_000_000) > 0);
    }

    #[test]
    fn spent_or_tightened_window_has_no_surge_free_headroom() {
        let mut pool = pool(10_000, 8_000);
        pool.tokens[0].dynamics.current_selloff = 7_999;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(1)));
        pool.tokens[0].dynamics.current_selloff = 8_000;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(0)));
        pool.tokens[0].dynamics.current_selloff = 8_001;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(0)));
        // Carry-over above a tightened cap: the probe itself is rejected.
        pool.tokens[0].config.max_selloff_pct = 5_000;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(Some(0)));
        // A cap of zero admits nothing.
        let empty = super::tests::pool(0, 8_000);
        assert_eq!(surge_free_headroom(&empty, 0, START), Ok(Some(0)));
    }

    #[test]
    fn live_virtual_balance_and_clock_follow_contract_snapshot_rules() {
        let mut pool = pool(10_000, 8_000);
        let dynamics = &mut pool.tokens[0].dynamics;
        dynamics.virtual_balance = 20_000;
        dynamics.previous_selloff = 1_000;
        dynamics.current_selloff = 2_000;

        // An intra-window balance move does not change the snapshot/cap.
        assert_eq!(surge_free_headroom(&pool, 0, START - 10), Ok(Some(5_000)));
        assert_eq!(surge_free_headroom(&pool, 0, START + 30), Ok(Some(5_500)));
        // At rollover cap doubles, and old current carryover also doubles.
        assert_eq!(surge_free_headroom(&pool, 0, START + 60), Ok(Some(12_000)));
        assert_eq!(surge_free_headroom(&pool, 0, START + 90), Ok(Some(14_000)));
        // After two periods both buckets expire against the current balance.
        assert_eq!(surge_free_headroom(&pool, 0, START + 120), Ok(Some(16_000)));
        // Probing never commits rollover into the cached pool.
        assert_eq!(pool.tokens[0].dynamics.selloff_vb_snapshot, 10_000);
        assert_eq!(pool.tokens[0].dynamics.previous_selloff, 1_000);
        assert_eq!(pool.tokens[0].dynamics.current_selloff, 2_000);
    }

    #[test]
    fn disabled_surge_imposes_no_additional_limit() {
        let mut pool = pool(10_000, 8_000);
        pool.tokens[0].config.variable_fee_slope_high_pct = 0;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(None));
        assert_eq!(surge(&pool, 0, 10_000, 10_000), 0);
        pool.tokens[0].config.variable_fee_slope_high_pct = 3_000;
        pool.tokens[0].config.variable_fee_threshold_pct = 10_000;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(None));
        assert_eq!(surge(&pool, 0, 10_000, 10_000), 0);
        pool.tokens[0].config.variable_fee_threshold_pct = 8_000;
        pool.tokens[0].config.max_selloff_pct = 0;
        assert_eq!(surge_free_headroom(&pool, 0, START), Ok(None));
    }

    #[test]
    fn invalid_window_configuration_is_an_error() {
        let mut pool = pool(10_000, 8_000);
        pool.tokens[0].config.max_selloff_period_length = 0;
        assert_eq!(
            surge_free_headroom(&pool, 0, START),
            Err(ErrorCode::MaxSelloffInvalidConfig)
        );
        pool.tokens[0].config.max_selloff_period_length = 60;
        pool.tokens[0].config.max_selloff_pct = 10_001;
        assert_eq!(
            surge_free_headroom(&pool, 0, START),
            Err(ErrorCode::MaxSelloffInvalidConfig)
        );
        assert_eq!(
            surge_free_headroom(&pool, 2, START),
            Err(ErrorCode::InvalidTokenIndex)
        );
    }
}
