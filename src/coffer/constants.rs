// PORTED VERBATIM from the Coffer contract's `src/constants.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Compile-time constants shared across coffer-pool.

use crate::coffer::anchor_lang;

/// 1e18 fixed-point scale used by `LogExpMath` and `FixedPoint`.
pub const FIXED_POINT_PRECISION: u128 = 1_000_000_000_000_000_000;

/// Alias for `FIXED_POINT_PRECISION`.
pub const ONE: u128 = FIXED_POINT_PRECISION;

/// Sum that pool weights must equal (10_000 = 100%).
pub const WEIGHT_SCALE: u64 = 10_000;

/// Percent scale of `max_selloff_pct` and the range-manager limits: 10_000 = 100%, `0` disables.
pub const PERCENT_SCALE: u64 = 10_000;

/// Minimum per-token weight (1%); keeps the swap exponent inside `LogExpMath::pow`'s range.
pub const MIN_WEIGHT: u64 = 100;

/// Maximum per-token weight (99%).
pub const MAX_WEIGHT: u64 = 9_900;

/// Denominator for `swap_fee_rate` (1_000_000 = 100%, hundredths of bps).
pub const SWAP_FEE_PRECISION: u64 = 1_000_000;

/// Upper bound on `swap_fee_rate` (100%); at 100% the swap outputs zero.
pub const MAX_SWAP_FEE_RATE: u32 = SWAP_FEE_PRECISION as u32; // 100%

/// Denominator for `protocol_fee_rate` (10_000 = 100%, basis points).
pub const PROTOCOL_FEE_PRECISION: u64 = 10_000;

/// Upper bound on `protocol_fee_rate` (100% of the swap fee).
pub const MAX_PROTOCOL_FEE_RATE: u16 = PROTOCOL_FEE_PRECISION as u16; // 100%

/// `protocol_fee_rate` written onto every new pool (10%); `config.default_protocol_fee_rate`
/// is not read.
pub const DEFAULT_PROTOCOL_FEE_RATE: u16 = 1_000;

/// Denominator of `creator_fee_bps` (bps of the fee left after the protocol share).
pub const CREATOR_FEE_PRECISION: u64 = 10_000;

/// Upper bound on `creator_fee_bps`: 100% of the LP share.
pub const MAX_CREATOR_FEE_BPS: u16 = CREATOR_FEE_PRECISION as u16; // 100%

/// Default `creator_fee_bps`: off.
pub const DEFAULT_CREATOR_FEE_BPS: u16 = 0;

/// Zero creator share, for callers that need only the protocol term of the fee split.
#[cfg(test)]
pub const NO_CREATOR_FEE: u16 = 0;

/// Denominator of `deposit_fee_bps` / `withdraw_fee_bps` (10_000 = 100%).
pub const LIQUIDITY_FEE_PRECISION: u64 = 10_000;

/// Upper bound on each liquidity fee (100%); at 100% the operation is rejected.
pub const MAX_LIQUIDITY_FEE_BPS: u16 = LIQUIDITY_FEE_PRECISION as u16; // 100%

/// Largest `withdraw_fee_bps` that a lock or an admin renounce may make irreversible.
/// Audit: S-06
pub const MAX_LOCKABLE_WITHDRAW_FEE_BPS: u16 = 1_000; // 10%

/// `liquidity_fee_lock` bit: `set_liquidity_fees` rejected for ever; never cleared.
pub const LIQUIDITY_FEE_LOCK_FROZEN: u8 = 0b0000_0001;

/// Smallest accepted `hook_max_cu`. The value is stored, not enforced.
pub const HOOK_MIN_CU: u32 = 5_000;

/// Largest accepted `hook_max_cu`.
pub const HOOK_MAX_CU_CAP: u32 = 200_000;

/// Smallest hook slice: `[hook_program, hook_caller]`.
pub const HOOK_MIN_ACCOUNTS: u8 = 2;

/// Largest hook slice (program + caller + 10 hook-chosen extras).
pub const HOOK_MAX_ACCOUNTS: u8 = 12;

/// Lowest `hook_fee_min` a pool may be created with (hundredths of bps).
pub const HOOK_FEE_FLOOR: u32 = 0;

/// Hook wire format version (`coffer_hook_interface::INTERFACE_VERSION`).
pub const HOOK_INTERFACE_VERSION: u8 = 1;

/// Minimum token count per pool.
pub const MIN_TOKENS: usize = 2;

/// Maximum token count per pool; bounded by transaction account lists and `CofferPool` space.
pub const MAX_TOKENS: usize = 10;

/// LP mint decimals (1 LP = 1_000_000_000 raw).
pub const LP_DECIMALS: u8 = 9;

/// Cap on a pool token's mint decimals, enforced at `initialize_pool`.
pub const MAX_TOKEN_DECIMALS: u8 = 18;

/// Pool PDA seeds: `[POOL_SEED, config, pool_id_le]`. Legacy bytes of deployed PDAs; never change.
pub const POOL_SEED: &[u8] = &[99u8, 117, 98, 105, 99, 95, 112, 111, 111, 108];

/// Program ID of the `protocol-admin` program; its Treasury PDA is derived at runtime.
pub const PROTOCOL_ADMIN_PROGRAM_ID: anchor_lang::prelude::Pubkey =
    anchor_lang::prelude::Pubkey::from_str_const("3jiojHZbjJQ7QLMGSTjFwxVEmx4NtuRy34nLAmsJME81");

/// Treasury PDA seed in protocol-admin; kept here to avoid a circular crate dependency.
pub const PROTOCOL_ADMIN_TREASURY_SEED: &[u8] = b"treasury";

/// LP mint PDA seeds: `[LP_MINT_SEED, pool]`. Legacy bytes of deployed PDAs; never change.
pub const LP_MINT_SEED: &[u8] = b"bpt_mint";

/// Basis-point weight to 1e18 fixed-point: `weight_bps * ONE / WEIGHT_SCALE`.
pub fn weight_to_fixed_point(weight_bps: u64) -> u128 {
    (weight_bps as u128) * ONE / (WEIGHT_SCALE as u128)
}

/// LP supply floor (1_000 raw = 0.000001 LP): redemption above it leaves this much; at or
/// below it the whole source LP account balance must be burned.
pub const MIN_LP_SUPPLY: u64 = 1_000;

/// Smallest initial LP supply in `seed_liquidity`: 1.0 LP.
pub const MIN_INITIAL_LP_SUPPLY: u64 = 1_000_000_000;

/// Join rounding bound (`PoolMath::check_deposit_rounding`): a leg's credit may exceed the
/// pre-join NAV value of the gross LP minted by at most 1/divisor of it plus one raw unit.
pub const DEPOSIT_ROUNDING_TOLERANCE_DIVISOR: u64 = MIN_LP_SUPPLY;

/// Absolute floor (raw units) where a `virtual_balance` is chosen; the effective floor is
/// `max(10^decimals, MIN_VIRTUAL_BALANCE_ABS)`. Bounds the price skew one dust deposit can buy
/// (`<= 1 / V_raw`). An exit is bounded by `1 / A_raw` of a live leg instead; see
/// `PoolMath::virtual_balance_after_withdrawal`.
pub const MIN_VIRTUAL_BALANCE_ABS: u64 = 1_000;

/// `max(10^decimals, MIN_VIRTUAL_BALANCE_ABS)`; fits `u64` for decimals <= 18.
pub const fn min_virtual_balance(decimals: u8) -> u64 {
    let d = if decimals > MAX_TOKEN_DECIMALS {
        MAX_TOKEN_DECIMALS
    } else {
        decimals
    };
    let one_token = 10u64.pow(d as u32);
    if one_token > MIN_VIRTUAL_BALANCE_ABS {
        one_token
    } else {
        MIN_VIRTUAL_BALANCE_ABS
    }
}

/// Smallest `rescale_virtual_balances` multiplier.
pub const MIN_VIRTUAL_RESCALE_MULTIPLIER: u64 = 2;

/// Largest `rescale_virtual_balances` multiplier (1e12).
pub const MAX_VIRTUAL_RESCALE_MULTIPLIER: u64 = 1_000_000_000_000;

/// Largest initial LP supply in `seed_liquidity`: 1e16 raw = 10_000_000 LP; leaves about
/// 1_844x of supply growth inside `u64`.
pub const MAX_INITIAL_LP_SUPPLY: u64 = 10_000_000_000_000_000;

/// Pieces the surge fee's taxed span is split into; each is charged on its real output at its
/// own rate. 4 is the most that fits the default 200_000 CU budget. The residual error can
/// over-collect, never under-collect. Audit: M-05
pub const SURGE_FEE_SEGMENTS: u8 = 4;

/// `LpMetadataArgs::name`: 1..=32 bytes of printable UTF-8.
pub const LP_NAME_MAX_LEN: usize = 32;
/// `LpMetadataArgs::symbol`: 1..=10 bytes, `[A-Za-z0-9._-]` only.
pub const LP_SYMBOL_MAX_LEN: usize = 10;
/// `LpMetadataArgs::uri`: 1..=200 bytes, `https://` / `ipfs://` / `ar://`.
pub const LP_URI_MAX_LEN: usize = 200;
/// Key of the `additional_metadata` pair written into the LP mint: `("pool", <pool pubkey>)`.
pub const LP_METADATA_POOL_KEY: &str = "pool";

/// Denominator of the LP transfer fee and of its protocol share (10_000 = 100%).
pub const LP_TRANSFER_FEE_PRECISION: u64 = 10_000;

/// Cap on the LP transfer fee (10%).
pub const MAX_LP_TRANSFER_FEE_BPS: u16 = 1_000;

/// `maximum_fee` of the `TransferFeeConfig`: no absolute cap.
pub const LP_TRANSFER_FEE_MAXIMUM: u64 = u64::MAX;

/// Upper bound on `CofferPool::lp_transfer_fee_protocol_share_bps` (100%).
pub const MAX_LP_TRANSFER_FEE_PROTOCOL_SHARE_BPS: u16 = LP_TRANSFER_FEE_PRECISION as u16;

/// Protocol share of collected LP transfer fees on every new pool (10%).
pub const DEFAULT_LP_TRANSFER_FEE_PROTOCOL_SHARE_BPS: u16 = DEFAULT_PROTOCOL_FEE_RATE;

/// Window over which the burn part of collected LP vests linearly (24 h). Nothing is burnable
/// at zero elapsed, so add, collect, remove in one transaction cannot sandwich the burn.
pub const LP_TRANSFER_FEE_BURN_WINDOW_SECS: i64 = 86_400;
