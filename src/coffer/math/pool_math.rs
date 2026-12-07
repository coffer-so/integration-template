// PORTED VERBATIM from the Coffer contract's `src/math/pool_math.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Swap and LP-mint/burn formulas for the weighted AMM. Balances stay in
//! native token units; ratios and exponents are 1e18 fixed point.

use crate::coffer::constants::*;
use crate::coffer::errors::ErrorCode;
use crate::coffer::math::fixed_point::FixedPoint;
use crate::coffer::math::log_exp_math::{mul_div_down, LogExpMath};
use crate::coffer::math::udiv::{udiv, udiv_ceil, urem};
use crate::coffer::prelude::*;

/// Namespace.
pub struct PoolMath;

impl PoolMath {
    /// `aO = bO * (1 - (bI / (bI + aI))^(wI / wO))` on virtual balances, raw
    /// units; weights in bps; `amount_in` is net of fee. Output rounds down.
    /// Reverts with `AmountOutExceedsBalance` above `actual_balance_out`
    /// (no silent cap).
    pub fn calc_out_given_in(
        virtual_balance_in: u64,
        weight_in: u64,
        virtual_balance_out: u64,
        weight_out: u64,
        amount_in: u64,
        actual_balance_out: u64,
    ) -> Result<u64> {
        let weight_in_fp = weight_to_fixed_point(weight_in);
        let weight_out_fp = weight_to_fixed_point(weight_out);

        let balance_in = virtual_balance_in as u128;
        let amt_in = amount_in as u128;
        let denominator = balance_in
            .checked_add(amt_in)
            .ok_or(ErrorCode::MathOverflow)?;

        let base = FixedPoint::div_up(balance_in, denominator)?;
        let exponent = FixedPoint::div_down(weight_in_fp, weight_out_fp)?;
        // Equal weights: base^1 is exactly base, skip ln/exp.
        let power_raw = if weight_in > 0 && weight_in == weight_out {
            base
        } else {
            LogExpMath::pow(base, exponent)?
        };
        // Round the power up so the output never exceeds the exact value:
        // +1 ULP on the exact base; +200 ULP on the ln/exp path. 200 is a margin, not the
        // error: the analytic bound on the path's underestimation is < 199.595 ULP for weights
        // 100..=9900 (y <= 99*ONE), while its truncations mostly cancel and the largest
        // underestimation found by exhaustive two-token weight sweeps is about 1.2 ULP. The
        // margin costs the trader at most `200 * virtual_balance_out / 1e18` raw units.
        let power_rounding = if weight_in > 0 && weight_in == weight_out {
            1
        } else {
            200
        };
        let power = power_raw.saturating_add(power_rounding).min(ONE);
        let complement = FixedPoint::complement(power)?;

        let balance_out = virtual_balance_out as u128;
        let amount_out_calc = FixedPoint::mul_down(balance_out, complement)?;

        let actual_out = actual_balance_out as u128;
        require!(
            amount_out_calc <= actual_out,
            ErrorCode::AmountOutExceedsBalance
        );

        amount_out_calc
            .try_into()
            .map_err(|_| ErrorCode::MathOverflow.into())
    }

    /// Proportional join: `ratio_min = min_i floor(amounts_in[i] * ONE /
    /// actual_balances[i])` over slots with a non-zero balance,
    /// `lp = floor(supply * ratio_min / ONE)`. Returns `(lp, ratio_min)`,
    /// ratio in 1e18 scale. `PoolNotSeeded` if no slot has a balance.
    pub fn calc_lp_out_given_exact_tokens_in(
        actual_balances: &[u64],
        amounts_in: &[u64],
        lp_total_supply: u64,
    ) -> Result<(u64, u128)> {
        require!(
            actual_balances.len() == amounts_in.len(),
            ErrorCode::InvalidArrayLength
        );

        let mut ratio_min: Option<u128> = None;

        for i in 0..actual_balances.len() {
            if actual_balances[i] > 0 {
                let current_ratio =
                    FixedPoint::div_down(amounts_in[i] as u128, actual_balances[i] as u128)?;

                ratio_min = match ratio_min {
                    None => Some(current_ratio),
                    Some(min) => Some(std::cmp::min(min, current_ratio)),
                };
            }
        }

        let ratio = ratio_min.ok_or(ErrorCode::PoolNotSeeded)?;

        let lp_amount_u128 = mul_div_down(lp_total_supply as u128, ratio, ONE)?;
        let lp_amount = lp_amount_u128
            .try_into()
            .map_err(|_| ErrorCode::MathOverflow)?;

        Ok((lp_amount, ratio))
    }

    /// `ceil(actual * ratio_min / ONE)`. Rounds up (pool-favouring): with
    /// `lp = floor(supply * ratio_min / ONE)` it gives
    /// `credit * supply >= actual * lp`, so backing per LP never decreases.
    /// Ceiling bit: `(actual mod ONE) * (ratio mod ONE) mod ONE`, fits `u128`.
    pub fn calc_deposit_credit(actual: u64, ratio_min: u128) -> Result<u64> {
        let floor = mul_div_down(actual as u128, ratio_min, ONE)?;
        let has_remainder = urem(urem(actual as u128, ONE) * urem(ratio_min, ONE), ONE) != 0;
        let credit = floor
            .checked_add(u128::from(has_remainder))
            .ok_or(ErrorCode::MathOverflow)?;
        credit
            .try_into()
            .map_err(|_| ErrorCode::MathOverflow.into())
    }

    /// Rounding-loss bound of one join leg. With `fair = ceil(nav · lp_gross /
    /// supply)`, requires `credit <= fair + 1 + fair /
    /// DEPOSIT_ROUNDING_TOLERANCE_DIVISOR`, else `DepositRoundingLossTooLarge`.
    /// Guards a deposit against a deflated LP supply, where the fraction of
    /// an LP unit dropped by the mint floor is worth a large share of the pool.
    /// Never fails for `nav <= supply` or `lp_gross >= divisor`.
    pub fn check_deposit_rounding(
        nav_balance: u64,
        credit: u64,
        lp_gross: u64,
        lp_supply: u64,
    ) -> Result<()> {
        require!(lp_supply > 0, ErrorCode::InvalidLpAmount);
        let product = (nav_balance as u128) * (lp_gross as u128);
        let supply = lp_supply as u128;
        let quotient = udiv(product, supply);
        let fair = quotient + u128::from(quotient * supply != product);
        let credit = credit as u128;
        if credit <= fair + 1 {
            return Ok(());
        }
        require!(
            credit - fair - 1 <= fair / (DEPOSIT_ROUNDING_TOLERANCE_DIVISOR as u128),
            ErrorCode::DepositRoundingLossTooLarge
        );
        Ok(())
    }

    /// Live leg: `V + ceil(V * c / A)` from the realized credit `c`.
    /// Sidelined leg (`A == 0`): `V + ceil(V * lp_minted / lp_supply)`.
    pub fn virtual_balance_after_deposit(
        virtual_balance: u64,
        actual_balance: u64,
        credited_amount: u64,
        lp_minted: u64,
        lp_supply: u64,
    ) -> Result<u64> {
        require!(virtual_balance > 0, ErrorCode::InvalidVirtualBalances);
        require!(lp_supply > 0, ErrorCode::InvalidLpAmount);
        lp_supply
            .checked_add(lp_minted)
            .ok_or(ErrorCode::MathOverflow)?;
        actual_balance
            .checked_add(credited_amount)
            .ok_or(ErrorCode::MathOverflow)?;
        let (numerator, denominator) = if actual_balance > 0 {
            (credited_amount, actual_balance)
        } else {
            require!(credited_amount == 0, ErrorCode::TokenLivenessMismatch);
            (lp_minted, lp_supply)
        };
        let product = (virtual_balance as u128) * (numerator as u128);
        let denominator = denominator as u128;
        let increase = udiv_ceil(product, denominator);
        let next = (virtual_balance as u128)
            .checked_add(increase)
            .ok_or(ErrorCode::MathOverflow)?;
        next.try_into().map_err(|_| ErrorCode::MathOverflow.into())
    }

    /// Live leg: `max(floor(V * (A-payout)/A), (A-payout) + 1)`.
    /// Sidelined leg: `max(floor(V * (supply-burn)/supply), 1)`.
    /// Floors the result (not the decrease), pairing with the deposit
    /// ceiling so a join/exit round trip cannot grow `V`. The `+ 1` lower
    /// bound keeps `V' > A'` so an exit is never rejected.
    /// A live leg whose payout floors to zero keeps its `V` while the other legs shrink, so
    /// one exit can move a relative price by up to `1 / A_i` of that leg (not `1 / V_i`);
    /// the value that can be taken through it stays below the leg's dust reserve `A_i`.
    pub fn virtual_balance_after_withdrawal(
        virtual_balance: u64,
        actual_balance: u64,
        gross_payout: u64,
        lp_burned: u64,
        lp_supply: u64,
    ) -> Result<u64> {
        require!(virtual_balance > 0, ErrorCode::InvalidVirtualBalances);
        require!(
            lp_supply > 0 && lp_burned <= lp_supply,
            ErrorCode::InvalidLpAmount
        );
        let remaining = actual_balance
            .checked_sub(gross_payout)
            .ok_or(ErrorCode::MathUnderflow)?;
        let (numerator, denominator) = if actual_balance > 0 {
            require!(
                remaining > 0 || lp_burned == lp_supply,
                ErrorCode::InvalidAmounts
            );
            (remaining, actual_balance)
        } else {
            (lp_supply - lp_burned, lp_supply)
        };
        let next = udiv(
            (virtual_balance as u128) * (numerator as u128),
            denominator as u128,
        );
        if actual_balance > 0 {
            // `remaining < A <= u64::MAX`: `remaining + 1` cannot overflow.
            let floor_strict = (remaining as u128) + 1;
            return Ok(next.max(floor_strict) as u64);
        }
        Ok((next as u64).max(1))
    }

    /// Strict concentration rule for one slot: `V > A`. The single
    /// definition shared by every on-chain guard and the host planner.
    pub fn check_concentration_factor(virtual_balance: u64, actual_balance: u64) -> Result<()> {
        require!(
            virtual_balance > actual_balance,
            ErrorCode::VirtualBalanceNotAboveActual
        );
        Ok(())
    }

    /// `min(requested, supply - MIN_LP_SUPPLY)` while `supply > MIN_LP_SUPPLY`,
    /// else `requested`. Rejects zero and `requested > supply`. Does not stop
    /// direct token burns or splitting across accounts.
    pub fn calc_effective_lp_burn(requested: u64, supply: u64) -> Result<u64> {
        require!(
            requested > 0 && requested <= supply,
            ErrorCode::InvalidLpAmount
        );
        if supply <= MIN_LP_SUPPLY {
            return Ok(requested);
        }
        let max_burnable = supply.saturating_sub(MIN_LP_SUPPLY);
        Ok(requested.min(max_burnable))
    }

    /// Proportional exit: `floor(actual_i * floor(lp * ONE / supply) / ONE)`
    /// per token, raw units. Rounds down; a full-supply burn is exact.
    pub fn calc_tokens_out_given_lp_in(
        actual_balances: &[u64],
        lp_amount: u64,
        lp_total_supply: u64,
    ) -> Result<Vec<u64>> {
        require!(lp_total_supply > 0, ErrorCode::InvalidLpAmount);

        let mut amounts_out = Vec::with_capacity(actual_balances.len());

        let ratio = FixedPoint::div_down(lp_amount as u128, lp_total_supply as u128)?;

        for &actual in actual_balances {
            let amount_calc = FixedPoint::mul_down(actual as u128, ratio)?;
            let amount: u64 = amount_calc
                .try_into()
                .map_err(|_| ErrorCode::MathOverflow)?;
            amounts_out.push(amount);
        }

        Ok(amounts_out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calc_out_given_in_same_decimals() {
        let virtual_balance_in = 1_000_000_000;
        let virtual_balance_out = 1_000_000_000;
        let amount_in = 100_000_000;
        let actual_balance_out = 1_000_000_000;
        let weight_in = 5000u64;
        let weight_out = 5000u64;

        let result = PoolMath::calc_out_given_in(
            virtual_balance_in,
            weight_in,
            virtual_balance_out,
            weight_out,
            amount_in,
            actual_balance_out,
        );

        assert!(result.is_ok());
        let amount_out = result.unwrap();
        assert!(amount_out > 0);
        assert!(amount_out < actual_balance_out);
    }

    #[test]
    fn test_calc_out_given_in_different_decimals() {
        let virtual_balance_in = 1_000_000;
        let virtual_balance_out = 1_000_000_000;
        let amount_in = 100_000;
        let actual_balance_out = 1_000_000_000;
        let weight_in = 5000u64;
        let weight_out = 5000u64;

        let result = PoolMath::calc_out_given_in(
            virtual_balance_in,
            weight_in,
            virtual_balance_out,
            weight_out,
            amount_in,
            actual_balance_out,
        );

        assert!(result.is_ok());
        assert!(result.unwrap() > 0);
    }

    #[test]
    fn test_calc_out_given_in_asymmetric_weights() {
        let virtual_balance_in = 1_000_000_000;
        let virtual_balance_out = 1_000_000_000;
        let amount_in = 100_000_000;
        let actual_balance_out = 1_000_000_000;
        let weight_in = 8000u64;
        let weight_out = 2000u64;

        let result = PoolMath::calc_out_given_in(
            virtual_balance_in,
            weight_in,
            virtual_balance_out,
            weight_out,
            amount_in,
            actual_balance_out,
        );

        assert!(result.is_ok());
        assert!(result.unwrap() > 0);
    }
}
