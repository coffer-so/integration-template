// PORTED VERBATIM from the Coffer contract's `src/math/max_selloff.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Sliding-window cap on how much of a token can be sold into the pool.
//! The cap is a percent of a per-window snapshot of `virtual_balance`, not of
//! the live value, so the base cannot be inflated inside a window.

use crate::coffer::prelude::*;

use crate::coffer::constants::PERCENT_SCALE;
use crate::coffer::errors::ErrorCode;
#[cfg(test)]
use crate::coffer::math::fixed_point::FixedPoint;
use crate::coffer::math::udiv::{udiv, udiv_ceil};
use crate::coffer::state::AssetDynamics;
#[cfg(test)]
use crate::coffer::state::CofferPool;

/// `v * (1 + ratio)` or `v * (1 - ratio)`, `ratio` in 1e18 scale, floored delta.
#[cfg(test)]
fn scale_by_ratio(value: u64, ratio: u128, is_increase: bool) -> Result<u64> {
    if value == 0 {
        return Ok(0);
    }
    let v = value as u128;
    let delta = FixedPoint::mul_down(v, ratio)?;
    let out = if is_increase {
        v.checked_add(delta).ok_or(ErrorCode::MathOverflow)?
    } else {
        v.saturating_sub(delta)
    };
    out.try_into().map_err(|_| ErrorCode::MathOverflow.into())
}

/// Rebase an open window to `new_snapshot`. Both buckets scale by
/// `new / old` rounded up, so no bucket/snapshot fraction decreases.
fn rebase_snapshot(dynamics: &mut AssetDynamics, new_snapshot: u64) -> Result<()> {
    let old_snapshot = dynamics.selloff_vb_snapshot;
    if old_snapshot == 0 || old_snapshot == new_snapshot {
        return Ok(());
    }
    let scale_pressure = |value: u64| -> Result<u64> {
        let product = (value as u128) * (new_snapshot as u128);
        let scaled = udiv_ceil(product, old_snapshot as u128);
        scaled
            .try_into()
            .map_err(|_| ErrorCode::MathOverflow.into())
    };
    // Compute before writing so an overflow does not leave a partial rebase.
    let previous = scale_pressure(dynamics.previous_selloff)?;
    let current = scale_pressure(dynamics.current_selloff)?;
    dynamics.selloff_vb_snapshot = new_snapshot;
    dynamics.previous_selloff = previous;
    dynamics.current_selloff = current;
    Ok(())
}

/// Scale one token's window by `new_vb / old_vb` (snapshot floored, min 1)
/// on a liquidity, manager or buy-side VB change, keeping `sold / cap`.
/// Sell-side VB growth must not call this: sell pressure must never inflate
/// the snapshot. Runs even when the cap is disabled, so re-enabling cannot
/// restore a stale snapshot.
pub fn rescale_window_on_vb_change(
    dynamics: &mut AssetDynamics,
    old_vb: u64,
    new_vb: u64,
) -> Result<()> {
    if old_vb == new_vb || dynamics.selloff_vb_snapshot == 0 {
        return Ok(());
    }
    require!(old_vb > 0 && new_vb > 0, ErrorCode::InvalidVirtualBalances);
    let snapshot = udiv(
        (dynamics.selloff_vb_snapshot as u128) * (new_vb as u128),
        old_vb as u128,
    );
    // Zero is the uninitialised sentinel: keep at least one raw unit.
    let snapshot: u64 = snapshot
        .max(1)
        .try_into()
        .map_err(|_| ErrorCode::MathOverflow)?;
    rebase_snapshot(dynamics, snapshot)
}

/// Test-only ratio-based variant of `rescale_window_on_vb_change` for every
/// token: scales snapshot and both buckets by `1 ± ratio` (1e18 scale).
// Audit: H-04
#[cfg(test)]
pub fn rescale_window_on_liquidity_change(
    pool: &mut CofferPool,
    token_count: usize,
    ratio: u128,
    is_increase: bool,
) -> Result<()> {
    if ratio == 0 {
        return Ok(());
    }
    for i in 0..token_count {
        let d = &mut pool.tokens[i].dynamics;
        let snapshot = scale_by_ratio(d.selloff_vb_snapshot, ratio, is_increase)?;
        rebase_snapshot(d, snapshot.max(u64::from(d.selloff_vb_snapshot > 0)))?;
    }
    Ok(())
}

/// What one check observed.
#[derive(Debug, Clone, Copy)]
pub struct MaxSelloffResult {
    /// `previous * (period - elapsed) / period + current`: window fill before
    /// this swap. The surge fee integrates from here to `effective_selloff`.
    pub effective_selloff_before: u64,
    /// `effective_selloff_before + amount_in`, compared against the cap.
    pub effective_selloff: u64,
    /// `floor(max_selloff_pct * vb_snapshot / PERCENT_SCALE)`.
    pub max_selloff_cap: u64,
    /// Virtual-balance snapshot the cap was resolved against.
    pub vb_snapshot: u64,
    /// Post-update `previous_selloff`.
    pub previous_selloff: u64,
    /// Post-update `current_selloff` (includes `amount_in`).
    pub current_selloff: u64,
    /// Post-update `window_start_timestamp`.
    pub window_start_timestamp: i64,
}

/// Sliding-window check for one token; mutates `dynamics` only on success.
/// `cap = floor(max_selloff_pct * vb_snapshot / PERCENT_SCALE)` (floored,
/// protocol-favouring); requires `previous * (period - elapsed) / period +
/// current + amount_in <= cap`. `max_selloff_pct` in `PERCENT_SCALE` units
/// (10_000 = 100%), 0 = disabled (`Ok(None)`); `period` in seconds, > 0;
/// `amount_in` gross; `virtual_balance` pre-swap.
/// Rotation: `elapsed >= 2 * period` clears both buckets and restarts at
/// `now`; `elapsed >= period` moves `current` to `previous` and advances the
/// start by one period. Both re-snapshot the vb.
pub fn check_and_advance(
    dynamics: &mut AssetDynamics,
    max_selloff_pct: u64,
    period: u32,
    amount_in: u64,
    virtual_balance: u64,
    now: i64,
) -> Result<Option<MaxSelloffResult>> {
    if max_selloff_pct == 0 {
        return Ok(None);
    }
    require!(period > 0, ErrorCode::MaxSelloffInvalidConfig);
    require!(
        max_selloff_pct <= PERCENT_SCALE,
        ErrorCode::MaxSelloffInvalidConfig
    );

    let period_i: i64 = period as i64;

    // `unix_timestamp` is not strictly monotonic: clamp negative elapsed to 0.
    let raw_elapsed = now.saturating_sub(dynamics.window_start_timestamp);
    let mut elapsed = if raw_elapsed < 0 { 0 } else { raw_elapsed };

    // New state goes into locals so a rejection leaves `dynamics` untouched.
    let two_periods = period_i.checked_mul(2).ok_or(ErrorCode::MathOverflow)?;
    let (new_previous, new_current, new_window_start, elapsed_in_window, opened_window) =
        if elapsed >= two_periods {
            (0u64, 0u64, now, 0i64, true)
        } else if elapsed >= period_i {
            // Slide by exactly one period, not to `now`, to keep the
            // interpolation stable.
            let new_ws = dynamics
                .window_start_timestamp
                .checked_add(period_i)
                .ok_or(ErrorCode::MathOverflow)?;
            elapsed = now.saturating_sub(new_ws);
            if elapsed < 0 {
                elapsed = 0;
            }
            (dynamics.current_selloff, 0u64, new_ws, elapsed, true)
        } else {
            (
                dynamics.previous_selloff,
                dynamics.current_selloff,
                dynamics.window_start_timestamp,
                elapsed,
                false,
            )
        };

    // Re-snapshot only when a window opens or the snapshot is uninitialised.
    let vb_snapshot = if opened_window || dynamics.selloff_vb_snapshot == 0 {
        virtual_balance
    } else {
        dynamics.selloff_vb_snapshot
    };

    // Rescale the carryover into the new snapshot's scale (rounded up).
    // Otherwise a vb that shrank across the boundary leaves `previous_selloff`
    // above the new cap and every sell reverts.
    let old_snapshot = dynamics.selloff_vb_snapshot;
    let new_previous = if opened_window && old_snapshot > 0 && vb_snapshot != old_snapshot {
        let product = (new_previous as u128)
            .checked_mul(vb_snapshot as u128)
            .ok_or(ErrorCode::MathOverflow)?;
        let rescaled = udiv_ceil(product, old_snapshot as u128);
        rescaled.try_into().map_err(|_| ErrorCode::MathOverflow)?
    } else {
        new_previous
    };

    // `max_selloff_pct <= PERCENT_SCALE` ⇒ `cap <= vb_snapshot`, fits u64.
    let cap_u128 = udiv(
        (max_selloff_pct as u128)
            .checked_mul(vb_snapshot as u128)
            .ok_or(ErrorCode::MathOverflow)?,
        PERCENT_SCALE as u128,
    );
    let max_selloff_cap: u64 = cap_u128.try_into().map_err(|_| ErrorCode::MathOverflow)?;

    let period_u = period_i as u128;
    // `elapsed_in_window` is in `[0, period)` by the branches above.
    let remaining = period_u
        .checked_sub(elapsed_in_window as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    let weighted_prev = udiv(
        (new_previous as u128)
            .checked_mul(remaining)
            .ok_or(ErrorCode::MathOverflow)?,
        period_u,
    );
    let pre_effective = weighted_prev
        .checked_add(new_current as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    let effective_total = pre_effective
        .checked_add(amount_in as u128)
        .ok_or(ErrorCode::MathOverflow)?;

    require!(
        effective_total <= max_selloff_cap as u128,
        ErrorCode::MaxSelloffExceeded
    );

    let new_current_with_amount = (new_current as u128)
        .checked_add(amount_in as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    require!(
        new_current_with_amount <= u64::MAX as u128,
        ErrorCode::MathOverflow
    );

    dynamics.previous_selloff = new_previous;
    dynamics.current_selloff = new_current_with_amount as u64;
    dynamics.window_start_timestamp = new_window_start;
    dynamics.selloff_vb_snapshot = vb_snapshot;

    Ok(Some(MaxSelloffResult {
        effective_selloff_before: pre_effective as u64,
        effective_selloff: effective_total as u64,
        max_selloff_cap,
        vb_snapshot,
        previous_selloff: new_previous,
        current_selloff: dynamics.current_selloff,
        window_start_timestamp: new_window_start,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(window_start: i64) -> AssetDynamics {
        AssetDynamics {
            virtual_balance: 0,
            actual_balance: 0,
            protocol_fees_owed: 0,
            previous_selloff: 0,
            current_selloff: 0,
            window_start_timestamp: window_start,
            selloff_vb_snapshot: 0,
        }
    }

    const VB: u64 = 10_000;
    const FULL: u64 = PERCENT_SCALE; // 100% → cap == VB

    #[test]
    fn disabled_returns_none() {
        let mut d = fresh(0);
        let r = check_and_advance(&mut d, 0, 0, 1_000, VB, 0).unwrap();
        assert!(r.is_none());
    }

    #[test]
    fn within_first_window_accumulates() {
        let mut d = fresh(0);
        let r = check_and_advance(&mut d, FULL, 60, 300, VB, 10)
            .unwrap()
            .unwrap();
        assert_eq!(r.effective_selloff, 300);
        assert_eq!(r.max_selloff_cap, VB);
        assert_eq!(r.vb_snapshot, VB);
        assert_eq!(d.current_selloff, 300);
        assert_eq!(d.previous_selloff, 0);
        assert_eq!(d.selloff_vb_snapshot, VB);
    }

    #[test]
    fn cap_is_percent_of_snapshot() {
        let mut d = fresh(0);
        let pct = 1_000; // 10%
        let r = check_and_advance(&mut d, pct, 60, 1_000, VB, 0)
            .unwrap()
            .unwrap();
        assert_eq!(r.max_selloff_cap, 1_000);
        let err = check_and_advance(&mut d, pct, 60, 1, VB, 1).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffExceeded"));
    }

    #[test]
    fn cap_floors_down() {
        // 1 * 9_999 / 10_000 = 0
        let mut d = fresh(0);
        let err = check_and_advance(&mut d, 1, 60, 1, 9_999, 0).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffExceeded"));
        assert_eq!(d.current_selloff, 0, "state must not mutate on reject");
    }

    #[test]
    fn snapshot_not_inflated_by_growing_vb_within_window() {
        let mut d = fresh(0);
        let pct = 1_000;
        let r1 = check_and_advance(&mut d, pct, 600, 600, VB, 0)
            .unwrap()
            .unwrap();
        assert_eq!(r1.max_selloff_cap, 1_000);
        let r2 = check_and_advance(&mut d, pct, 600, 400, 1_000_000, 100)
            .unwrap()
            .unwrap();
        assert_eq!(
            r2.max_selloff_cap, 1_000,
            "cap must use the snapshot, not live vb"
        );
        assert_eq!(r2.vb_snapshot, VB);
        // 600 + 400 == cap
        let err = check_and_advance(&mut d, pct, 600, 1, 1_000_000, 200).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffExceeded"));
    }

    #[test]
    fn new_window_rebaselines_snapshot() {
        let mut d = fresh(0);
        let pct = 1_000; // 10%
        check_and_advance(&mut d, pct, 60, 1_000, VB, 0).unwrap();
        assert_eq!(d.selloff_vb_snapshot, VB);
        let r = check_and_advance(&mut d, pct, 60, 100, 20_000, 70)
            .unwrap()
            .unwrap();
        assert_eq!(r.vb_snapshot, 20_000);
        assert_eq!(r.max_selloff_cap, 2_000);
        assert_eq!(d.window_start_timestamp, 60);
    }

    #[test]
    fn single_boundary_rotation() {
        let mut d = fresh(0);
        check_and_advance(&mut d, FULL, 60, 500, VB, 0).unwrap();
        let r = check_and_advance(&mut d, FULL, 60, 100, VB, 70)
            .unwrap()
            .unwrap();
        assert_eq!(d.previous_selloff, 500);
        assert_eq!(d.current_selloff, 100);
        assert_eq!(d.window_start_timestamp, 60);
        // 500 * (60 - 10) / 60 = 416; 416 + 100 = 516
        assert_eq!(r.effective_selloff, 516);
    }

    #[test]
    fn double_boundary_clears() {
        let mut d = fresh(0);
        check_and_advance(&mut d, FULL, 60, 500, VB, 0).unwrap();
        d.previous_selloff = 700;
        let r = check_and_advance(&mut d, FULL, 60, 100, VB, 200)
            .unwrap()
            .unwrap();
        assert_eq!(d.previous_selloff, 0);
        assert_eq!(d.current_selloff, 100);
        assert_eq!(d.window_start_timestamp, 200);
        assert_eq!(r.effective_selloff, 100);
    }

    #[test]
    fn clock_skew_clamps_to_zero() {
        let mut d = fresh(100);
        let r = check_and_advance(&mut d, FULL, 60, 50, VB, 80)
            .unwrap()
            .unwrap();
        assert_eq!(d.window_start_timestamp, 100);
        assert_eq!(d.current_selloff, 50);
        assert_eq!(r.effective_selloff, 50);
    }

    #[test]
    fn invalid_config_period_zero() {
        let mut d = fresh(0);
        let err = check_and_advance(&mut d, FULL, 0, 10, VB, 0).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffInvalidConfig"));
    }

    #[test]
    fn rejects_pct_above_scale() {
        let mut d = fresh(0);
        let err = check_and_advance(&mut d, PERCENT_SCALE + 1, 60, 1, VB, 0).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffInvalidConfig"));
    }

    #[test]
    fn rejects_exact_boundary_overflow() {
        let mut d = fresh(0);
        check_and_advance(&mut d, FULL, 60, VB, VB, 0).unwrap(); // fill to cap
        let err = check_and_advance(&mut d, FULL, 60, 1, VB, 1).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffExceeded"));
        assert_eq!(d.current_selloff, VB, "state must not mutate on reject");
    }

    #[test]
    fn tighten_pct_blocks_existing_accumulator() {
        let mut d = fresh(0);
        check_and_advance(&mut d, FULL, 60, 8_000, VB, 0).unwrap(); // cap 10_000, used 8_000
        let err = check_and_advance(&mut d, 5_000, 60, 1, VB, 10).unwrap_err();
        assert!(format!("{err:?}").contains("MaxSelloffExceeded"));
        assert_eq!(d.current_selloff, 8_000);
    }

    #[test]
    fn period_far_in_future_resets_cleanly() {
        let mut d = fresh(0);
        check_and_advance(&mut d, FULL, 60, 5_000, VB, 0).unwrap();
        d.previous_selloff = u64::MAX / 2;
        d.current_selloff = u64::MAX / 2;
        let r = check_and_advance(&mut d, FULL, 60, 100, VB, i64::MAX / 4)
            .unwrap()
            .unwrap();
        assert_eq!(d.previous_selloff, 0);
        assert_eq!(d.current_selloff, 100);
        assert_eq!(d.window_start_timestamp, i64::MAX / 4);
        assert_eq!(r.effective_selloff, 100);
    }
}
