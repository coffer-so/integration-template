//! Exact-in quote that reproduces the contract's
//! `instructions/user/swap.rs::execute` (`v6.1-rc9`).
//!
//! [`quote_exact_in`] is the handler with the account plumbing, CPIs and
//! events removed. Every guard, the Token-2022 transfer-fee netting, the
//! sell-off window, the fee cascade (protocol / creator / LP), the curve call,
//! the segmented surge fee, the payout checks and the state update run in the
//! handler's order with the handler's arithmetic (the math itself is the
//! verbatim port in [`crate::coffer::math`]). The handler's source digest is
//! pinned by `tests/coffer_source_parity.rs`, and `tests/coffer_fixtures.rs`
//! proves this file against the production ELF: exact payouts, exact revert
//! codes and a byte-identical post-swap pool account.
//!
//! Deliberate differences from the handler:
//! - The handler mutates the pool in place; a quote must not, so the two
//!   touched rows are updated on stack copies and returned in
//!   [`SwapOutcome`]. [`apply_swap`] commits them.
//! - The native pool hook is never invoked. A pool whose hook is active needs
//!   the hook account slice and the hook's own verdict and fee override, which
//!   no off-chain quote can know; this function fails with the code the
//!   program returns for a swap sent without the slice
//!   (`HookAccountsInvalid`). A hook that is configured but disabled leaves
//!   the swap path unchanged on-chain, and so here.
//! - Account-shape checks (mint, token program and vault addresses) are
//!   structural: the instruction builder derives those accounts from the same
//!   pool state.

use crate::coffer::errors::ErrorCode;
use crate::coffer::math::PoolMath;
use crate::coffer::math::max_selloff::MaxSelloffResult;
use crate::coffer::math::udiv::{udiv, udiv_ceil};
use crate::coffer::prelude::*;
use crate::coffer::state::{AssetDynamics, CofferPool, hook_flags};

/// A Token-2022 mint's transfer fee in the current epoch (the schedule entry
/// `TransferFeeConfig::get_epoch_fee(epoch)` selects). `NONE` for classic SPL
/// mints and Token-2022 mints without the extension.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpochTransferFee {
    /// Fee in basis points of the transferred amount.
    pub basis_points: u16,
    /// Cap of the fee per transfer, raw units.
    pub maximum_fee: u64,
}

impl EpochTransferFee {
    /// No transfer fee.
    pub const NONE: Self = Self {
        basis_points: 0,
        maximum_fee: 0,
    };

    /// Fee withheld from a transfer of `pre_fee_amount`: the token program's
    /// own `TransferFee::calculate_fee`, as the contract's `get_transfer_fee`.
    pub fn fee(&self, pre_fee_amount: u64) -> Result<u64> {
        spl_token_2022::extension::transfer_fee::TransferFee {
            epoch: 0.into(),
            maximum_fee: self.maximum_fee.into(),
            transfer_fee_basis_points: self.basis_points.into(),
        }
        .calculate_fee(pre_fee_amount)
        .ok_or(ErrorCode::MathOverflow)
    }
}

/// Everything a swap reads outside the pool account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapEnv {
    /// Live decimals of the input mint (must equal the pool's pinned value).
    pub decimals_in: u8,
    /// Live decimals of the output mint.
    pub decimals_out: u8,
    /// Transfer fee of the input mint in the current epoch.
    pub transfer_fee_in: EpochTransferFee,
    /// Transfer fee of the output mint in the current epoch.
    pub transfer_fee_out: EpochTransferFee,
    /// `amount` of the output vault token account.
    pub vault_out_amount: u64,
    /// `Clock::unix_timestamp`.
    pub now: i64,
}

/// Everything `swap::execute` computes, and the rows it writes.
#[derive(Debug, Clone, Copy)]
pub struct SwapOutcome {
    /// Token-2022 fee withheld from the user's input transfer.
    pub transfer_fee_in: u64,
    /// `amount_in - transfer_fee_in`: what reaches the vault.
    pub amount_in_net: u64,
    /// The swap fee rate applied, hundredths of a basis point.
    pub effective_fee_rate: u32,
    /// Swap fee, ceil-rounded, in input atoms.
    pub fee_amount: u64,
    /// Protocol share of `fee_amount`.
    pub protocol_fee_amount: u64,
    /// Pool creator's share of `fee_amount`.
    pub creator_fee_amount: u64,
    /// `amount_in_net - fee_amount`: what the curve is fed.
    pub amount_in_after_fee: u64,
    /// `amount_in_net - protocol - creator`: what the pool's balances gain.
    pub amount_in_after_protocol_fees: u64,
    /// Gross curve output (what leaves the trading reserves).
    pub amount_out: u64,
    /// Surge fee carved out of `amount_out`.
    pub surge_fee_amount: u64,
    /// Protocol share of the surge fee.
    pub surge_protocol_fee_amount: u64,
    /// Pool creator's share of the surge fee.
    pub surge_creator_fee_amount: u64,
    /// LPs' share of the surge fee (the output slot's surge bucket).
    pub surge_fee_lp_amount: u64,
    /// `amount_out - surge_fee_amount`: what the vault transfers out.
    pub amount_out_user: u64,
    /// Token-2022 fee withheld from the payout transfer.
    pub transfer_fee_out: u64,
    /// `amount_out_user - transfer_fee_out`: what the user's account gains.
    pub amount_out_received: u64,
    /// The sliding-window result when the input token has a cap configured.
    pub max_selloff_result: Option<MaxSelloffResult>,
    /// The input slot's dynamics row after the swap.
    pub dynamics_in: AssetDynamics,
    /// The output slot's dynamics row after the swap.
    pub dynamics_out: AssetDynamics,
    /// `creator_fees_owed[token_in]` after the swap.
    pub creator_fees_owed_in: u64,
    /// `creator_fees_owed[token_out]` after the swap.
    pub creator_fees_owed_out: u64,
    /// `surge_fees_owed[token_out]` after the swap.
    pub surge_fees_owed_out: u64,
}

/// The quote: `swap::execute` up to (not including) the token transfers.
/// `amount_in` is what the user's account sends (gross of a Token-2022
/// transfer fee); `minimum_amount_out` bounds what the user receives.
///
/// # Errors
/// The handler's, in the handler's order: `PoolDisabled`, `SwapsDisabled`,
/// `HookPaused`, `HookAccountsInvalid` (active hook), `ZeroAmount`,
/// `InvalidTokenIndex`, `TokenInactive`, `AmountFullyConsumedByTransferFee`,
/// `MaxSelloffInvalidConfig`, `MaxSelloffExceeded`, `PinnedDecimalsMismatch`,
/// `InsufficientLiquidity`, `AmountOutExceedsBalance`, `SlippageExceeded`,
/// `VirtualBalanceNotAboveActual`, `SurgeBucketOverflow`, `MathOverflow` /
/// `MathUnderflow`, and the fee-rate range errors of `split_fee`.
pub fn quote_exact_in(
    pool: &CofferPool,
    amount_in: u64,
    minimum_amount_out: u64,
    token_in_index: u8,
    token_out_index: u8,
    env: &SwapEnv,
) -> Result<SwapOutcome> {
    require!(pool.pool_enabled, ErrorCode::PoolDisabled);
    require!(pool.swaps_enabled, ErrorCode::SwapsDisabled);
    // A disabled hook on a fail-closed pool pauses swaps.
    require!(
        !(pool.has_hook()
            && pool.hook_disabled != 0
            && pool.hook_flag(hook_flags::PAUSE_WHEN_DISABLED)),
        ErrorCode::HookPaused
    );
    // An active hook needs its account slice at the front of the tail.
    require!(!pool.hook_active(), ErrorCode::HookAccountsInvalid);
    require!(amount_in > 0, ErrorCode::ZeroAmount);

    require!(
        (token_in_index as usize) < pool.token_count as usize,
        ErrorCode::InvalidTokenIndex
    );
    require!(
        (token_out_index as usize) < pool.token_count as usize,
        ErrorCode::InvalidTokenIndex
    );
    require!(
        token_in_index != token_out_index,
        ErrorCode::InvalidTokenIndex
    );

    let token_in_idx = token_in_index as usize;
    let token_out_idx = token_out_index as usize;

    // Per-token kill switch: an inactive token cannot be sold in, only bought.
    require!(
        pool.tokens[token_in_idx].config.is_active,
        ErrorCode::TokenInactive
    );

    // Token-2022 transfer fee on the input leg is withheld for the issuer, not pool liquidity.
    // All fee, curve and balance math runs on the net amount.
    let transfer_fee_in = env.transfer_fee_in.fee(amount_in)?;
    let amount_in_net = amount_in
        .checked_sub(transfer_fee_in)
        .ok_or(ErrorCode::MathUnderflow)?;
    require!(
        amount_in_net > 0,
        ErrorCode::AmountFullyConsumedByTransferFee
    );

    // Sell-off rate limit on the net input, against the pre-swap virtual balance.
    let virtual_balance_in = pool.tokens[token_in_idx].dynamics.virtual_balance;
    let max_selloff_pct = pool.tokens[token_in_idx].config.max_selloff_pct as u64;
    let max_selloff_period = pool.tokens[token_in_idx].config.max_selloff_period_length;
    let mut dynamics_in = pool.tokens[token_in_idx].dynamics;
    let max_selloff_result = crate::coffer::math::max_selloff::check_and_advance(
        &mut dynamics_in,
        max_selloff_pct,
        max_selloff_period,
        amount_in_net,
        virtual_balance_in,
        env.now,
    )?;

    // Live mint decimals must equal the values pinned on the pool.
    pool.pinned_decimals(token_in_idx, env.decimals_in)?;
    pool.pinned_decimals(token_out_idx, env.decimals_out)?;

    let virtual_balance_out = pool.tokens[token_out_idx].dynamics.virtual_balance;
    let actual_balance_out = pool.tokens[token_out_idx].dynamics.actual_balance;
    // A sidelined output has nothing to pay out. A sidelined input is allowed:
    // that is how an empty leg is revived.
    check_output_side_live(actual_balance_out)?;
    let weight_in = pool.tokens[token_in_idx].config.normalized_weight;
    let weight_out = pool.tokens[token_out_idx].config.normalized_weight;

    // No hook runs, so there is no fee override.
    let effective_fee_rate = pool.swap_fee_rate;

    // Rounded up: a non-zero rate on the non-zero net input charges at least one unit.
    let fee_amount = calculate_swap_fee(amount_in_net, effective_fee_rate)?;
    let amount_in_after_fee = amount_in_net
        .checked_sub(fee_amount)
        .ok_or(ErrorCode::MathUnderflow)?;

    // Only `swap_split.lp` stays in the reserves; protocol and creator shares go to owed buckets.
    let swap_split = crate::coffer::math::split_fee(
        fee_amount,
        pool.protocol_fee_rate,
        pool.creator_fee_bps,
    )?;
    let protocol_fee_amount = swap_split.protocol;
    let creator_fee_amount = swap_split.creator;
    let amount_in_after_protocol_fees = amount_in_net
        .checked_sub(swap_split.non_lp())
        .ok_or(ErrorCode::MathUnderflow)?;

    let amount_out = PoolMath::calc_out_given_in(
        virtual_balance_in,
        weight_in,
        virtual_balance_out,
        weight_out,
        amount_in_after_fee,
        actual_balance_out,
    )?;

    // Surge fee on the output, active when the sell-off window and a curve are configured.
    // Same split as the base fee; the LP share goes to `surge_fees_owed[token_out]`,
    // outside the curve.
    let surge_fee_amount: u64 = if let Some(ref r) = max_selloff_result {
        let cfg = &pool.tokens[token_in_idx].config;
        crate::coffer::math::surge_fee::calc_surge_fee_amount(
            r.effective_selloff_before,
            r.effective_selloff,
            r.max_selloff_cap,
            cfg.variable_fee_threshold_pct,
            cfg.variable_fee_slope_low_pct,
            cfg.variable_fee_slope_mid_pct,
            cfg.variable_fee_slope_high_pct,
            cfg.variable_fee_kink_pct,
            amount_out,
            |u| {
                let span = r.effective_selloff - r.effective_selloff_before;
                let x = udiv(
                    (amount_in_after_fee as u128)
                        .checked_mul((u - r.effective_selloff_before) as u128)
                        .ok_or(ErrorCode::MathOverflow)?,
                    span as u128,
                );
                PoolMath::calc_out_given_in(
                    virtual_balance_in,
                    weight_in,
                    virtual_balance_out,
                    weight_out,
                    x as u64,
                    actual_balance_out,
                )
            },
        )?
    } else {
        0
    };

    let amount_out_user = amount_out
        .checked_sub(surge_fee_amount)
        .ok_or(ErrorCode::MathUnderflow)?;
    let surge_split = crate::coffer::math::split_fee(
        surge_fee_amount,
        pool.protocol_fee_rate,
        pool.creator_fee_bps,
    )?;
    let surge_protocol_fee_amount = surge_split.protocol;
    let surge_creator_fee_amount = surge_split.creator;
    let surge_fee_lp_amount = surge_split.lp;

    // Slippage is checked on what the user receives: after surge and Token-2022 transfer fee.
    let transfer_fee_out = env.transfer_fee_out.fee(amount_out_user)?;
    let amount_out_received = amount_out_user
        .checked_sub(transfer_fee_out)
        .ok_or(ErrorCode::MathUnderflow)?;
    require!(
        amount_out_received >= minimum_amount_out,
        ErrorCode::SlippageExceeded
    );
    // Redundant with `calc_out_given_in`. `actual_balance` excludes all owed fee buckets.
    require!(
        amount_out <= actual_balance_out,
        ErrorCode::InsufficientLiquidity
    );
    // Never pay out more than the vault holds minus the owed fee buckets (guards drift).
    let vault_out_lp_owned = env
        .vault_out_amount
        .checked_sub(pool.fees_owed_total(token_out_idx)?)
        .ok_or(ErrorCode::InsufficientLiquidity)?;
    require!(
        amount_out <= vault_out_lp_owned,
        ErrorCode::InsufficientLiquidity
    );

    // The state update, on copies of the two rows the handler writes.
    dynamics_in.virtual_balance = virtual_balance_in
        .checked_add(amount_in_after_protocol_fees)
        .ok_or(ErrorCode::MathOverflow)?;

    // Reserves move by the gross curve output; surge shares go to their buckets, so
    // vault = actual + protocol_owed + creator_owed + surge_owed still holds.
    let mut dynamics_out = pool.tokens[token_out_idx].dynamics;
    let new_virtual_balance_out = virtual_balance_out
        .checked_sub(amount_out)
        .ok_or(ErrorCode::MathUnderflow)?;
    crate::coffer::math::max_selloff::rescale_window_on_vb_change(
        &mut dynamics_out,
        virtual_balance_out,
        new_virtual_balance_out,
    )?;
    dynamics_out.virtual_balance = new_virtual_balance_out;

    dynamics_in.actual_balance = dynamics_in
        .actual_balance
        .checked_add(amount_in_after_protocol_fees)
        .ok_or(ErrorCode::MathOverflow)?;

    dynamics_out.actual_balance = dynamics_out
        .actual_balance
        .checked_sub(amount_out)
        .ok_or(ErrorCode::MathUnderflow)?;

    dynamics_in.protocol_fees_owed = dynamics_in
        .protocol_fees_owed
        .checked_add(protocol_fee_amount)
        .ok_or(ErrorCode::MathOverflow)?;
    dynamics_out.protocol_fees_owed = dynamics_out
        .protocol_fees_owed
        .checked_add(surge_protocol_fee_amount)
        .ok_or(ErrorCode::MathOverflow)?;
    let creator_fees_owed_in = pool.creator_fees_owed[token_in_idx]
        .checked_add(creator_fee_amount)
        .ok_or(ErrorCode::MathOverflow)?;
    let creator_fees_owed_out = pool.creator_fees_owed[token_out_idx]
        .checked_add(surge_creator_fee_amount)
        .ok_or(ErrorCode::MathOverflow)?;
    let surge_fees_owed_out = pool.surge_fees_owed[token_out_idx]
        .checked_add(surge_fee_lp_amount)
        .ok_or(ErrorCode::SurgeBucketOverflow)?;

    // A swap preserves V - A on both legs, so this fails only on an already-broken pool.
    for i in 0..pool.token_count as usize {
        let d = if i == token_in_idx {
            &dynamics_in
        } else if i == token_out_idx {
            &dynamics_out
        } else {
            &pool.tokens[i].dynamics
        };
        PoolMath::check_concentration_factor(d.virtual_balance, d.actual_balance)?;
    }

    Ok(SwapOutcome {
        transfer_fee_in,
        amount_in_net,
        effective_fee_rate,
        fee_amount,
        protocol_fee_amount,
        creator_fee_amount,
        amount_in_after_fee,
        amount_in_after_protocol_fees,
        amount_out,
        surge_fee_amount,
        surge_protocol_fee_amount,
        surge_creator_fee_amount,
        surge_fee_lp_amount,
        amount_out_user,
        transfer_fee_out,
        amount_out_received,
        max_selloff_result,
        dynamics_in,
        dynamics_out,
        creator_fees_owed_in,
        creator_fees_owed_out,
        surge_fees_owed_out,
    })
}

/// Commit a [`SwapOutcome`] to `pool`: the rows `swap::execute` writes. Lets a
/// caller predict the post-swap account byte for byte.
pub fn apply_swap(
    pool: &mut CofferPool,
    token_in_index: u8,
    token_out_index: u8,
    outcome: &SwapOutcome,
) -> Result<()> {
    let token_in_idx = token_in_index as usize;
    let token_out_idx = token_out_index as usize;
    require!(
        token_in_idx < pool.token_count as usize,
        ErrorCode::InvalidTokenIndex
    );
    require!(
        token_out_idx < pool.token_count as usize,
        ErrorCode::InvalidTokenIndex
    );
    require!(token_in_idx != token_out_idx, ErrorCode::InvalidTokenIndex);

    pool.tokens[token_in_idx].dynamics = outcome.dynamics_in;
    pool.tokens[token_out_idx].dynamics = outcome.dynamics_out;
    pool.creator_fees_owed[token_in_idx] = outcome.creator_fees_owed_in;
    pool.creator_fees_owed[token_out_idx] = outcome.creator_fees_owed_out;
    pool.surge_fees_owed[token_out_idx] = outcome.surge_fees_owed_out;
    Ok(())
}

/// Swap output gate: a token with `actual_balance == 0` (sidelined) cannot be the output.
pub fn check_output_side_live(actual_balance_out: u64) -> Result<()> {
    require!(actual_balance_out > 0, ErrorCode::InsufficientLiquidity);
    Ok(())
}

/// `ceil(amount * fee_rate / SWAP_FEE_PRECISION)`; `fee_rate` in hundredths of bps.
pub fn calculate_swap_fee(amount: u64, fee_rate: u32) -> Result<u64> {
    // Rounds up, in favour of the pool: flooring let split trades underpay.
    let scale = crate::coffer::constants::SWAP_FEE_PRECISION as u128;
    let num = (amount as u128)
        .checked_mul(fee_rate as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    let fee = udiv_ceil(num, scale);

    fee.try_into().map_err(|_| ErrorCode::MathOverflow.into())
}

/// Largest NET input the input token's sell-off window still admits at `now`,
/// or `None` when the token has no cap. Runs the contract's own window
/// transition (rotation, snapshot, carry-over rescale) on a copy:
/// `cap - effective_before`, floored at zero.
///
/// The window advances by the net input, so this is exactly the boundary: a
/// swap whose net input is `headroom` passes the cap check and
/// `headroom + 1` fails it with `MaxSelloffExceeded`.
pub fn selloff_headroom(pool: &CofferPool, token_in_index: u8, now: i64) -> Result<Option<u64>> {
    let idx = token_in_index as usize;
    require!(
        idx < pool.token_count as usize,
        ErrorCode::InvalidTokenIndex
    );
    let cfg = &pool.tokens[idx].config;
    if cfg.max_selloff_pct == 0 {
        return Ok(None);
    }
    // A zero-amount probe runs the full window arithmetic and reports the
    // fill BEFORE any amount is added. It can still fail with
    // `MaxSelloffExceeded` when the carry-over alone already exceeds the cap
    // (a cap tightened mid-window), in which case the headroom is zero.
    let mut dynamics = pool.tokens[idx].dynamics;
    let virtual_balance = dynamics.virtual_balance;
    let probe = crate::coffer::math::max_selloff::check_and_advance(
        &mut dynamics,
        cfg.max_selloff_pct as u64,
        cfg.max_selloff_period_length,
        0,
        virtual_balance,
        now,
    );
    match probe {
        Ok(Some(r)) => Ok(Some(
            r.max_selloff_cap.saturating_sub(r.effective_selloff_before),
        )),
        Ok(None) => Ok(None),
        Err(ErrorCode::MaxSelloffExceeded) => Ok(Some(0)),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coffer::constants::PERCENT_SCALE;
    use solana_pubkey::Pubkey;

    const NOW: i64 = 1_000;

    fn two_token_pool(fee_rate: u32, vb: u64, ab: u64) -> CofferPool {
        let mut pool = CofferPool {
            token_count: 2,
            swap_fee_rate: fee_rate,
            protocol_fee_rate: 2_000,
            ..Default::default()
        };
        for (i, slot) in pool.tokens.iter_mut().take(2).enumerate() {
            slot.config.mint = Pubkey::new_from_array([i as u8 + 1; 32]);
            slot.config.normalized_weight = 5_000;
            slot.dynamics.virtual_balance = vb;
            slot.dynamics.actual_balance = ab;
            slot.dynamics.window_start_timestamp = NOW;
        }
        pool.token_decimals[0] = 9;
        pool.token_decimals[1] = 9;
        pool
    }

    fn env() -> SwapEnv {
        SwapEnv {
            decimals_in: 9,
            decimals_out: 9,
            transfer_fee_in: EpochTransferFee::NONE,
            transfer_fee_out: EpochTransferFee::NONE,
            vault_out_amount: u64::MAX,
            now: NOW,
        }
    }

    fn quote(pool: &CofferPool, amount: u64) -> Result<SwapOutcome> {
        quote_exact_in(pool, amount, 0, 0, 1, &env())
    }

    #[test]
    fn matches_the_contracts_own_fee_tests() {
        assert_eq!(calculate_swap_fee(3_998, 1_000).unwrap(), 4);
        assert_eq!(calculate_swap_fee(1_000_000, 1_000).unwrap(), 1_000);
        assert_eq!(calculate_swap_fee(1, 1).unwrap(), 1);
        assert_eq!(calculate_swap_fee(u64::MAX, 0).unwrap(), 0);
        assert_eq!(
            calculate_swap_fee(u64::MAX, u32::MAX),
            Err(ErrorCode::MathOverflow)
        );
    }

    #[test]
    fn plain_quote_is_fee_then_split_then_curve() {
        let mut pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        pool.creator_fee_bps = 2_500;
        let q = quote(&pool, 100_000_000).unwrap();
        assert_eq!(q.transfer_fee_in, 0);
        assert_eq!(q.amount_in_net, 100_000_000);
        assert_eq!(q.effective_fee_rate, 3_000);
        assert_eq!(q.fee_amount, 300_000);
        assert_eq!(q.protocol_fee_amount, 60_000);
        // 25% of the 240_000 left after the protocol cut.
        assert_eq!(q.creator_fee_amount, 60_000);
        assert_eq!(q.amount_in_after_fee, 99_700_000);
        assert_eq!(q.amount_in_after_protocol_fees, 99_880_000);
        // Equal weights: out = vb_out * (1 - vb_in / (vb_in + x)), rounded down.
        let exact = 2_000_000_000u128 * 99_700_000 / (2_000_000_000 + 99_700_000);
        assert!(q.amount_out as u128 <= exact && exact - q.amount_out as u128 <= 2);
        assert_eq!(q.surge_fee_amount, 0);
        assert_eq!(q.amount_out_user, q.amount_out);
        assert_eq!(q.amount_out_received, q.amount_out);
        assert!(q.max_selloff_result.is_none());
        assert_eq!(q.dynamics_in.virtual_balance, 2_099_880_000);
        assert_eq!(q.dynamics_in.actual_balance, 1_099_880_000);
        assert_eq!(q.dynamics_in.protocol_fees_owed, 60_000);
        assert_eq!(
            q.dynamics_out.virtual_balance,
            2_000_000_000 - q.amount_out
        );
        assert_eq!(q.dynamics_out.actual_balance, 1_000_000_000 - q.amount_out);
        assert_eq!(q.creator_fees_owed_in, 60_000);
        assert_eq!(q.creator_fees_owed_out, 0);
        assert_eq!(q.surge_fees_owed_out, 0);

        let mut after = pool;
        apply_swap(&mut after, 0, 1, &q).unwrap();
        assert_eq!(after.tokens[0].dynamics, q.dynamics_in);
        assert_eq!(after.tokens[1].dynamics, q.dynamics_out);
        assert_eq!(after.creator_fees_owed[0], 60_000);
        assert_eq!(after.assert_concentration_factor_invariant(), Ok(()));
    }

    #[test]
    fn guards_fire_in_the_handlers_order() {
        let base = two_token_pool(3_000, 2_000_000, 1_000_000);

        let mut pool = base;
        pool.pool_enabled = false;
        pool.swaps_enabled = false;
        assert_eq!(quote(&pool, 0).unwrap_err(), ErrorCode::PoolDisabled);
        pool.pool_enabled = true;
        assert_eq!(quote(&pool, 0).unwrap_err(), ErrorCode::SwapsDisabled);

        assert_eq!(quote(&base, 0).unwrap_err(), ErrorCode::ZeroAmount);
        for (i, o) in [(2u8, 1u8), (0, 2), (1, 1)] {
            assert_eq!(
                quote_exact_in(&base, 1_000, 0, i, o, &env()).unwrap_err(),
                ErrorCode::InvalidTokenIndex
            );
        }

        let mut pool = base;
        pool.tokens[0].config.is_active = false;
        assert_eq!(quote(&pool, 1_000).unwrap_err(), ErrorCode::TokenInactive);
        // The kill switch is input-side only.
        assert!(quote_exact_in(&pool, 1_000, 0, 1, 0, &env()).is_ok());

        let mut wrong = env();
        wrong.decimals_in = 6;
        assert_eq!(
            quote_exact_in(&base, 1_000, 0, 0, 1, &wrong).unwrap_err(),
            ErrorCode::PinnedDecimalsMismatch
        );
        let mut wrong = env();
        wrong.decimals_out = 6;
        assert_eq!(
            quote_exact_in(&base, 1_000, 0, 0, 1, &wrong).unwrap_err(),
            ErrorCode::PinnedDecimalsMismatch
        );

        let mut pool = base;
        pool.tokens[1].dynamics.actual_balance = 0;
        assert_eq!(
            quote(&pool, 1_000).unwrap_err(),
            ErrorCode::InsufficientLiquidity
        );

        assert_eq!(
            quote_exact_in(&base, 1_000, u64::MAX, 0, 1, &env()).unwrap_err(),
            ErrorCode::SlippageExceeded
        );
    }

    #[test]
    fn hooked_pools_fail_like_a_swap_sent_without_the_hook_slice() {
        let mut pool = two_token_pool(3_000, 2_000_000, 1_000_000);
        pool.hook_program = Pubkey::new_from_array([7u8; 32]);
        pool.hook_flags = hook_flags::BEFORE_SWAP | hook_flags::DYNAMIC_FEE;
        pool.hook_accounts_len = 2;
        assert_eq!(
            quote(&pool, 1_000).unwrap_err(),
            ErrorCode::HookAccountsInvalid
        );
        // Disabled, not fail-closed: the handler skips the hook entirely.
        pool.hook_disabled = 1;
        assert!(quote(&pool, 1_000).is_ok());
        // Disabled and fail-closed: swaps are paused.
        pool.hook_flags |= hook_flags::PAUSE_WHEN_DISABLED;
        assert_eq!(quote(&pool, 1_000).unwrap_err(), ErrorCode::HookPaused);
        // Enabled again: the pause flag alone does nothing.
        pool.hook_disabled = 0;
        assert_eq!(
            quote(&pool, 1_000).unwrap_err(),
            ErrorCode::HookAccountsInvalid
        );
    }

    #[test]
    fn transfer_fees_net_the_input_and_the_payout() {
        let pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        let mut e = env();
        e.transfer_fee_in = EpochTransferFee {
            basis_points: 100,
            maximum_fee: u64::MAX,
        };
        e.transfer_fee_out = EpochTransferFee {
            basis_points: 250,
            maximum_fee: 1_000,
        };
        let q = quote_exact_in(&pool, 10_000_000, 0, 0, 1, &e).unwrap();
        assert_eq!(q.transfer_fee_in, 100_000);
        assert_eq!(q.amount_in_net, 9_900_000);
        // The pool math sees only the net input.
        let plain = quote(&pool, 9_900_000).unwrap();
        assert_eq!(q.amount_out, plain.amount_out);
        assert_eq!(q.dynamics_in, plain.dynamics_in);
        // 2.5% of the payout would exceed the 1_000 cap.
        assert_eq!(q.transfer_fee_out, 1_000);
        assert_eq!(q.amount_out_received, q.amount_out_user - 1_000);
        // Slippage is checked on what the user receives.
        assert!(quote_exact_in(&pool, 10_000_000, q.amount_out_received, 0, 1, &e).is_ok());
        assert_eq!(
            quote_exact_in(&pool, 10_000_000, q.amount_out_received + 1, 0, 1, &e).unwrap_err(),
            ErrorCode::SlippageExceeded
        );

        // A 100% fee leaves nothing to swap.
        e.transfer_fee_in = EpochTransferFee {
            basis_points: 10_000,
            maximum_fee: u64::MAX,
        };
        assert_eq!(
            quote_exact_in(&pool, 10_000_000, 0, 0, 1, &e).unwrap_err(),
            ErrorCode::AmountFullyConsumedByTransferFee
        );
        // ... unless the cap leaves a remainder.
        e.transfer_fee_in.maximum_fee = 9_999_999;
        let q = quote_exact_in(&pool, 10_000_000, 0, 0, 1, &e).unwrap();
        assert_eq!(q.amount_in_net, 1);
    }

    #[test]
    fn epoch_transfer_fee_matches_the_token_program() {
        let fee = EpochTransferFee {
            basis_points: 1,
            maximum_fee: 5,
        };
        assert_eq!(fee.fee(0), Ok(0));
        assert_eq!(fee.fee(1), Ok(1)); // ceil
        assert_eq!(fee.fee(10_000), Ok(1));
        assert_eq!(fee.fee(10_001), Ok(2));
        assert_eq!(fee.fee(u64::MAX), Ok(5)); // capped
        assert_eq!(EpochTransferFee::NONE.fee(u64::MAX), Ok(0));
    }

    #[test]
    fn payout_is_bounded_by_the_lp_owned_part_of_the_vault() {
        let mut pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        pool.tokens[1].dynamics.protocol_fees_owed = 10;
        pool.creator_fees_owed[1] = 20;
        pool.surge_fees_owed[1] = 30;
        let q = quote(&pool, 1_000_000).unwrap();
        let mut e = env();
        e.vault_out_amount = q.amount_out + 60;
        assert!(quote_exact_in(&pool, 1_000_000, 0, 0, 1, &e).is_ok());
        e.vault_out_amount = q.amount_out + 59;
        assert_eq!(
            quote_exact_in(&pool, 1_000_000, 0, 0, 1, &e).unwrap_err(),
            ErrorCode::InsufficientLiquidity
        );
        // A vault below its owed buckets underflows to the same error.
        e.vault_out_amount = 59;
        assert_eq!(
            quote_exact_in(&pool, 1_000_000, 0, 0, 1, &e).unwrap_err(),
            ErrorCode::InsufficientLiquidity
        );
        // The curve's own bound on the LP balance.
        let mut pool = two_token_pool(0, 2_000_000_000, 1_000);
        pool.tokens[0].dynamics.actual_balance = 1_000_000_000;
        assert_eq!(
            quote(&pool, 1_000_000_000).unwrap_err(),
            ErrorCode::AmountOutExceedsBalance
        );
    }

    #[test]
    fn concentration_invariant_is_checked_on_every_slot() {
        // A third, already-broken slot (V == A) fails the swap on-chain.
        let mut pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        pool.token_count = 3;
        pool.tokens[2].dynamics.virtual_balance = 5;
        pool.tokens[2].dynamics.actual_balance = 5;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::VirtualBalanceNotAboveActual
        );
        pool.tokens[2].dynamics.virtual_balance = 6;
        assert!(quote(&pool, 1_000_000).is_ok());
    }

    #[test]
    fn bucket_and_balance_overflows_fail_closed() {
        let base = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);

        let mut pool = base;
        pool.tokens[0].dynamics.virtual_balance = u64::MAX;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::MathOverflow
        );

        let mut pool = base;
        pool.tokens[0].dynamics.protocol_fees_owed = u64::MAX;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::MathOverflow
        );

        let mut pool = base;
        pool.creator_fee_bps = 5_000;
        pool.creator_fees_owed[0] = u64::MAX;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::MathOverflow
        );

        let mut pool = base;
        pool.protocol_fee_rate = 10_001;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::ProtocolFeeRateMaxExceeded
        );
        let mut pool = base;
        pool.creator_fee_bps = 10_001;
        assert_eq!(
            quote(&pool, 1_000_000).unwrap_err(),
            ErrorCode::CreatorFeeBpsMaxExceeded
        );
    }

    fn capped_pool() -> CofferPool {
        let mut pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        pool.creator_fee_bps = 1_000;
        let cfg = &mut pool.tokens[0].config;
        cfg.max_selloff_pct = 1_000; // 10% of the snapshot = 200_000_000
        cfg.max_selloff_period_length = 3_600;
        cfg.variable_fee_threshold_pct = 5_000;
        cfg.variable_fee_slope_low_pct = 0;
        cfg.variable_fee_slope_mid_pct = 1_000;
        cfg.variable_fee_slope_high_pct = 5_000;
        cfg.variable_fee_kink_pct = 80;
        pool.tokens[0].dynamics.selloff_vb_snapshot = 2_000_000_000;
        pool
    }

    #[test]
    fn window_boundary_is_the_headroom() {
        let pool = capped_pool();
        assert_eq!(selloff_headroom(&pool, 0, NOW), Ok(Some(200_000_000)));
        assert_eq!(selloff_headroom(&pool, 1, NOW), Ok(None));
        assert_eq!(
            selloff_headroom(&pool, 2, NOW),
            Err(ErrorCode::InvalidTokenIndex)
        );
        let q = quote(&pool, 200_000_000).unwrap();
        let r = q.max_selloff_result.unwrap();
        assert_eq!(r.max_selloff_cap, 200_000_000);
        assert_eq!(r.effective_selloff, 200_000_000);
        assert_eq!(q.dynamics_in.current_selloff, 200_000_000);
        assert_eq!(
            quote(&pool, 200_000_001).unwrap_err(),
            ErrorCode::MaxSelloffExceeded
        );
        // A carry-over above a tightened cap leaves no headroom.
        let mut tight = pool;
        tight.tokens[0].dynamics.current_selloff = 150_000_000;
        tight.tokens[0].config.max_selloff_pct = 500;
        assert_eq!(selloff_headroom(&tight, 0, NOW), Ok(Some(0)));
        // An invalid window configuration is an error, not a limit.
        let mut bad = pool;
        bad.tokens[0].config.max_selloff_period_length = 0;
        assert_eq!(
            selloff_headroom(&bad, 0, NOW),
            Err(ErrorCode::MaxSelloffInvalidConfig)
        );
        assert_eq!(
            quote(&bad, 1_000).unwrap_err(),
            ErrorCode::MaxSelloffInvalidConfig
        );
    }

    #[test]
    fn window_limits_the_net_input_of_a_fee_mint() {
        let pool = capped_pool();
        let mut e = env();
        e.transfer_fee_in = EpochTransferFee {
            basis_points: 1_000,
            maximum_fee: u64::MAX,
        };
        // 222_222_222 gross nets to exactly the 200_000_000 headroom.
        let q = quote_exact_in(&pool, 222_222_222, 0, 0, 1, &e).unwrap();
        assert_eq!(q.amount_in_net, 199_999_999);
        let q = quote_exact_in(&pool, 222_222_223, 0, 0, 1, &e).unwrap();
        assert_eq!(q.amount_in_net, 200_000_000);
        assert_eq!(
            quote_exact_in(&pool, 222_222_224, 0, 0, 1, &e).unwrap_err(),
            ErrorCode::MaxSelloffExceeded
        );
    }

    #[test]
    fn surge_fee_is_split_into_the_output_buckets() {
        let pool = capped_pool();
        // Below the 50% threshold: no surge.
        let q = quote(&pool, 100_000_000).unwrap();
        assert_eq!(q.surge_fee_amount, 0);
        assert_eq!(q.surge_fees_owed_out, 0);
        // Across the threshold and the kink.
        let q = quote(&pool, 190_000_000).unwrap();
        assert!(q.surge_fee_amount > 0);
        assert_eq!(q.amount_out_user, q.amount_out - q.surge_fee_amount);
        assert_eq!(
            q.surge_protocol_fee_amount + q.surge_creator_fee_amount + q.surge_fee_lp_amount,
            q.surge_fee_amount
        );
        // 20% protocol (ceil), then 10% of the rest to the creator (floor).
        let protocol = (q.surge_fee_amount as u128 * 2_000).div_ceil(10_000) as u64;
        assert_eq!(q.surge_protocol_fee_amount, protocol);
        assert_eq!(
            q.surge_creator_fee_amount,
            (q.surge_fee_amount - protocol) / 10
        );
        assert_eq!(q.dynamics_out.protocol_fees_owed, protocol);
        assert_eq!(q.creator_fees_owed_out, q.surge_creator_fee_amount);
        assert_eq!(q.surge_fees_owed_out, q.surge_fee_lp_amount);
        // The reserves move by the gross curve output.
        assert_eq!(
            q.dynamics_out.actual_balance,
            1_000_000_000 - q.amount_out
        );
        // The payout bound is checked before the buckets are credited: an
        // output bucket near u64::MAX means the vault cannot cover the payout,
        // so the bucket additions themselves can never overflow.
        for bucket in 0..3 {
            let mut full = pool;
            match bucket {
                0 => full.surge_fees_owed[1] = u64::MAX,
                1 => full.tokens[1].dynamics.protocol_fees_owed = u64::MAX,
                _ => full.creator_fees_owed[1] = u64::MAX,
            }
            assert_eq!(
                quote(&full, 190_000_000).unwrap_err(),
                ErrorCode::InsufficientLiquidity
            );
        }
        // Buckets whose sum overflows fail in `fees_owed_total`.
        let mut full = pool;
        full.surge_fees_owed[1] = u64::MAX;
        full.creator_fees_owed[1] = 1;
        assert_eq!(
            quote(&full, 190_000_000).unwrap_err(),
            ErrorCode::MathOverflow
        );
    }

    #[test]
    fn buying_a_capped_token_rescales_its_window() {
        // Token 1 is bought: its vb falls, so its open window is rebased.
        let mut pool = capped_pool();
        pool.tokens[1].config = pool.tokens[0].config;
        pool.tokens[1].config.mint = Pubkey::new_from_array([2u8; 32]);
        pool.tokens[1].dynamics.selloff_vb_snapshot = 2_000_000_000;
        pool.tokens[1].dynamics.current_selloff = 100_000_000;
        let q = quote(&pool, 50_000_000).unwrap();
        let expected_snapshot =
            (2_000_000_000u128 * (2_000_000_000 - q.amount_out) as u128 / 2_000_000_000) as u64;
        assert_eq!(q.dynamics_out.selloff_vb_snapshot, expected_snapshot);
        assert!(q.dynamics_out.current_selloff < 100_000_000);
        assert_eq!(
            q.dynamics_out.current_selloff,
            (100_000_000u128 * expected_snapshot as u128).div_ceil(2_000_000_000) as u64
        );
        assert_eq!(PERCENT_SCALE, 10_000);
    }

    #[test]
    fn apply_swap_rejects_bad_indices() {
        let pool = two_token_pool(3_000, 2_000_000_000, 1_000_000_000);
        let q = quote(&pool, 1_000_000).unwrap();
        let mut after = pool;
        for (i, o) in [(2u8, 1u8), (0, 2), (1, 1)] {
            assert_eq!(
                apply_swap(&mut after, i, o, &q),
                Err(ErrorCode::InvalidTokenIndex)
            );
        }
        assert_eq!(after, pool);
    }
}
