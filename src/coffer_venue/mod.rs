//! Coffer venue (program `8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu`,
//! contract release v6.1).
//!
//! A coffer pool is a 2..=10-token weighted AMM with virtual liquidity (Balancer
//! V2 style), a ceil-rounded swap fee split between the protocol, the pool
//! creator and the LPs, a per-token sliding-window sell-off cap and a surge
//! fee that rises as that window fills. All of that math lives in
//! [`crate::coffer`], a port of the contract; this module is the Titan glue:
//! account loading, the trait implementation, the closed-form marginal price
//! and the swap instruction.
//!
//! Pools this venue refuses outright (see [`unsupported_pool`]):
//! - a pool with a **native pool hook** (`hook_program` set at creation,
//!   immutable). The hook is third-party code called around every swap that
//!   can deny it or override the fee; no off-chain quote can reproduce it, and
//!   the swap needs the hook's own account slice. Such a pool is rejected by
//!   `from_account`, by `update_state`, by `quote` and by
//!   `generate_swap_instruction`, and its creation is not reported by
//!   [`parse_pool_creations`]. The protocol admin's `hook_disabled` switch
//!   does not lift the refusal: it can be flipped back at any time;
//! - an account that is not a v6.1 pool (2304 bytes): a pre-v6.1 pool cannot
//!   be swapped until it is migrated.
//!
//! Quote semantics (see [`TradingVenue::quote`] for the contract):
//! - a disabled pool, disabled swaps, a deactivated input token, a frozen
//!   vault on either side, a mint whose live decimals differ from the pool's
//!   pinned value, and a Token-2022 mint that cannot move through a plain
//!   transfer right now (armed transfer hook, paused, see [`MintBlock`])
//!   prevent quoting the affected directions;
//! - `amount == 0` returns zero output and the spot price;
//! - a swap the sell-off window would reject (`MaxSelloffExceeded`) is
//!   reported as a partial fill: `not_enough_liquidity = true`, `amount` = the
//!   largest supported input, `expected_output` = the output at that size;
//! - a swap whose curve output exceeds the LP-owned balance is likewise a
//!   partial fill, sized by a binary search over the exact quote;
//! - the surge-fee domain is limited to the exact zero-fee prefix. The
//!   contract's segmented charge has no pointwise derivative, which is
//!   incompatible with Titan's required marginal price. Such requests are
//!   partial fills, even when the on-chain program would accept the full
//!   amount.
//!
//! Token-2022 transfer fees: `quote` is the POOL's exchange function, in
//! atoms reaching the input vault and atoms leaving the output vault. Mint
//! transfer fees are reported through [`TokenInfo`] (`transfer_fee`,
//! `maximum_fee`) and applied by the router, as the template requires ("do
//! not duplicate transfer-fee handling in quote math"). The program itself
//! takes the gross amount the user sends and nets both legs;
//! [`CofferVenue::quote_onchain`] is that full pipeline, and the fixture suite
//! proves `received == quote(sent - fee_in).expected_output - fee_out` against
//! the production ELF.
//!
//! State freshness: nothing a quote reads survives `update_state`. The pool
//! account (virtual/actual balances, weights, fee rates and owed buckets, kill
//! switches, the sell-off caps and surge curves, the window accumulators and
//! snapshot), the mints, vaults and Clock sysvar are re-read on every refresh
//! and the per-direction curve parameters are rebuilt from them; the only
//! thing fixed at creation is the token set, which the contract cannot change
//! either. The pool's admin and range-manager roles may move virtual balances,
//! weights, caps and curves at any time between two refreshes: see
//! `directions_num` for why the declared directions do not depend on any of
//! that.

mod domain;
pub mod instruction;
pub mod mint;
pub mod price;
mod vault;

use async_trait::async_trait;
use solana_account::Account;
use solana_instruction::Instruction;
use solana_pubkey::Pubkey;
use solana_sysvar::clock::{self, Clock};
use spl_associated_token_account::get_associated_token_address_with_program_id;

use crate::{
    account_caching::AccountsCache,
    coffer::{
        constants::MAX_TOKENS,
        errors::ErrorCode,
        state::{CofferPool, PoolDecodeError},
        swap::{EpochTransferFee, SwapEnv, SwapOutcome, quote_exact_in, selloff_headroom},
    },
    coffer_venue::{
        instruction::{SwapAccounts, parse_initialize_pool, swap_instruction},
        mint::MintBlock,
        price::CurveParams,
    },
    trading_venue::{
        AddressLookupTableTrait, FromAccount, QuoteRequest, QuoteResult, SwapType, TradingVenue,
        error::{ErrorInfo, TradingVenueError},
        protocol::PoolProtocol,
        token_info::TokenInfo,
        venue_creation::{ParsedInstruction, PoolCreation},
    },
};

/// Mainnet program id of the Coffer program.
pub const COFFER_PROGRAM_ID: Pubkey =
    Pubkey::from_str_const("8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu");

/// Why this venue refuses a pool outright, if it does. The single policy
/// gate shared by `from_account`, `update_state`, `quote` and
/// `generate_swap_instruction`.
pub fn unsupported_pool(pool: &CofferPool) -> Option<&'static str> {
    if pool.has_hook() {
        // Regardless of `hook_disabled`: the protocol admin can re-enable the
        // hook between a quote and the swap.
        return Some("coffer pool has a custom pool hook");
    }
    None
}

/// Detect every coffer pool created by a confirmed transaction.
///
/// `initialize_pool` takes the token set from `remaining_accounts` (one mint
/// per token, in slot order) after its seven fixed accounts, followed by the
/// hook account slice when the pool is created with a native hook. The
/// arguments are decoded in full: a creation that names a hook is NOT
/// reported (this venue does not support hooked pools), and one whose data
/// does not parse or whose account list does not match its token count is
/// dropped.
pub fn parse_pool_creations(instructions: &[ParsedInstruction]) -> Vec<PoolCreation> {
    instructions
        .iter()
        .filter(|ix| ix.program_id == COFFER_PROGRAM_ID)
        .filter_map(|ix| {
            let creation = parse_initialize_pool(&ix.data, &ix.accounts)?;
            if creation.has_hook {
                return None;
            }
            Some(PoolCreation {
                protocol: PoolProtocol::Coffer,
                pool: creation.pool,
                mints: creation.mints,
            })
        })
        .collect()
}

/// Per-direction constants precomputed in `update_state` so `quote` only
/// does arithmetic.
#[derive(Debug, Clone, Copy, Default)]
struct DirectionParams {
    curve: Option<CurveParams>,
    /// Largest admitted input within the proven zero-fee threshold prefix,
    /// also limited by the available LP balance. The segmented surge curve
    /// can have downward steps even before its maximum, so that whole regime
    /// is excluded from Titan's differentiable quote interface. `None` means
    /// surge is disabled; `Some(0)` means no positive fill is available.
    fill_limit: Option<u64>,
}

/// Off-chain state of one coffer pool.
///
/// The refresh-sensitive fields (`pool`, `now`, the per-direction
/// parameters derived from them) are private: they are only ever written
/// together by `update_state`, so a quote can never see a pool from one
/// refresh with curve parameters from another.
#[derive(Clone)]
pub struct CofferVenue {
    /// The pool account address.
    pub pool_key: Pubkey,
    /// Decoded pool account (refreshed by `update_state`).
    pool: CofferPool,
    /// `Clock::unix_timestamp` the pool was last refreshed against; feeds the
    /// sell-off window arithmetic exactly as the program's `Clock::get()`.
    now: i64,
    /// Current epoch (for Token-2022 transfer-fee schedules).
    epoch: u64,
    /// One entry per active slot, in slot order (index == on-chain token index).
    token_info: Vec<TokenInfo>,
    /// Live mint decimals per slot (the program requires them to equal the
    /// values pinned on the pool).
    decimals: [u8; MAX_TOKENS],
    /// Token-2022 transfer fee of each mint in the refreshed epoch.
    transfer_fees: [EpochTransferFee; MAX_TOKENS],
    /// Mint-level condition that stops the token from moving, if any.
    mint_block: [Option<MintBlock>; MAX_TOKENS],
    /// Refreshed SPL / Token-2022 vault state, independent of `is_active`.
    vault_frozen: [bool; MAX_TOKENS],
    /// Refreshed vault balances (the payout is bounded by the vault).
    vault_amount: [u64; MAX_TOKENS],
    /// `[in][out]` closed-form price parameters.
    directions: [[DirectionParams; MAX_TOKENS]; MAX_TOKENS],
    /// Accounts `update_state` needs: pool, every mint, every vault, Clock.
    required_state_pubkeys: Vec<Pubkey>,
    initialized: bool,
}

impl CofferVenue {
    /// The decoded pool, as of the last `update_state`.
    pub fn pool(&self) -> &CofferPool {
        &self.pool
    }

    /// `Clock::unix_timestamp` of the last `update_state` — the clock every
    /// quote's window arithmetic runs at.
    pub fn now(&self) -> i64 {
        self.now
    }

    /// Epoch of the last `update_state`.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The quotable domain limit of a direction (see `DirectionParams`):
    /// `None` when the direction is not surge-limited.
    pub fn fill_limit(&self, in_idx: u8, out_idx: u8) -> Option<u64> {
        self.directions[in_idx as usize][out_idx as usize].fill_limit
    }

    /// Slot index of `mint` among the active tokens.
    fn index_of(&self, mint: &Pubkey) -> Option<u8> {
        self.pool
            .active_slots()
            .iter()
            .position(|slot| slot.config.mint == *mint)
            .and_then(|i| u8::try_from(i).ok())
    }

    /// Vault (ATA of the pool PDA) for slot `i`, as the swap handler
    /// resolves it.
    pub fn vault(&self, i: usize) -> Pubkey {
        self.pool.vault_address(&self.pool_key, i)
    }

    /// The mint's Token-2022 transfer fee in the refreshed epoch.
    pub fn transfer_fee(&self, i: usize) -> EpochTransferFee {
        self.transfer_fees[i]
    }

    /// The mint-level condition blocking slot `i`, if any.
    pub fn mint_block(&self, i: usize) -> Option<MintBlock> {
        self.mint_block[i]
    }

    /// The full on-chain swap for `amount_in` atoms SENT by the user: the
    /// program nets the input mint's transfer fee, runs the pool math, and
    /// the output mint withholds its own fee from the payout
    /// (`SwapOutcome::amount_out_received` is what the user's account gains).
    /// No routing-domain restriction is applied: this is what the program
    /// does, including inside the surge zone.
    pub fn quote_onchain(
        &self,
        in_idx: u8,
        out_idx: u8,
        amount_in: u64,
        minimum_amount_out: u64,
    ) -> Result<SwapOutcome, ErrorCode> {
        let mut env = self.env(in_idx, out_idx);
        env.transfer_fee_in = self.transfer_fees[in_idx as usize % MAX_TOKENS];
        env.transfer_fee_out = self.transfer_fees[out_idx as usize % MAX_TOKENS];
        quote_exact_in(
            &self.pool,
            amount_in,
            minimum_amount_out,
            in_idx,
            out_idx,
            &env,
        )
    }

    /// The swap inputs outside the pool account, for the pool's own exchange
    /// function: no mint transfer fee (the router applies those).
    fn env(&self, in_idx: u8, out_idx: u8) -> SwapEnv {
        SwapEnv {
            decimals_in: self.decimals[in_idx as usize % MAX_TOKENS],
            decimals_out: self.decimals[out_idx as usize % MAX_TOKENS],
            transfer_fee_in: EpochTransferFee::NONE,
            transfer_fee_out: EpochTransferFee::NONE,
            vault_out_amount: self.vault_amount[out_idx as usize % MAX_TOKENS],
            now: self.now,
        }
    }

    /// Why direction `in_idx -> out_idx` cannot trade at all right now, from
    /// the state outside the pool math: pool policy, kill switches, frozen
    /// vaults and blocked mints.
    fn direction_block(&self, in_idx: u8, out_idx: u8) -> Option<TradingVenueError> {
        if let Some(reason) = unsupported_pool(&self.pool) {
            return Some(TradingVenueError::UnsupportedVenue(reason.into()));
        }
        if !self.pool.pool_enabled || !self.pool.swaps_enabled {
            return Some(TradingVenueError::InactivePoolError(
                self.pool_key,
                PoolProtocol::Coffer,
            ));
        }
        let (i, j) = (in_idx as usize, out_idx as usize);
        if !self.pool.tokens[i].config.is_active {
            return Some(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(
                ErrorCode::TokenInactive.name(),
            )));
        }
        if self.vault_frozen[i] || self.vault_frozen[j] {
            return Some(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(
                "AccountFrozen",
            )));
        }
        if let Some(block) = self.mint_block[i].or(self.mint_block[j]) {
            return Some(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(
                block.name(),
            )));
        }
        // The program requires the live mint decimals to equal the pinned ones.
        if self.decimals[i] != self.pool.token_decimals[i]
            || self.decimals[j] != self.pool.token_decimals[j]
        {
            return Some(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(
                ErrorCode::PinnedDecimalsMismatch.name(),
            )));
        }
        None
    }

    fn decode_pool(pubkey: &Pubkey, account: &Account) -> Result<CofferPool, TradingVenueError> {
        if account.owner != COFFER_PROGRAM_ID {
            return Err(TradingVenueError::FromAccountError(
                "account is not owned by the Coffer program".into(),
            ));
        }
        let pool = CofferPool::from_account_data(&account.data).map_err(|e| match e {
            // A pre-v6.1 pool that was never migrated: the program refuses
            // every swap on it.
            PoolDecodeError::WrongLength(CofferPool::LEN_V5) => {
                TradingVenueError::UnsupportedVenue(
                    "coffer pool is not migrated to the v6.1 layout".into(),
                )
            }
            e => TradingVenueError::DeserializationFailed(format!("{pubkey}: {e}").into()),
        })?;
        if let Some(reason) = unsupported_pool(&pool) {
            return Err(TradingVenueError::UnsupportedVenue(reason.into()));
        }
        Ok(pool)
    }

    /// Rebuild every per-direction parameter from the freshly decoded pool,
    /// clock and decimals (called last in `update_state`).
    fn rebuild_directions(&mut self) -> Result<(), TradingVenueError> {
        let n = self.pool.token_count as usize;
        for i in 0..n.min(MAX_TOKENS) {
            for j in 0..n.min(MAX_TOKENS) {
                let (ci, cj) = (&self.pool.tokens[i], &self.pool.tokens[j]);
                let curve = (i != j && cj.config.normalized_weight > 0).then(|| {
                    CurveParams::new(
                        ci.dynamics.virtual_balance,
                        ci.config.normalized_weight,
                        cj.dynamics.virtual_balance,
                        cj.config.normalized_weight,
                        self.pool.swap_fee_rate,
                    )
                });
                self.directions[i][j] = DirectionParams {
                    curve,
                    fill_limit: None,
                };
            }
        }
        // Resolve the exact no-surge prefix once per input token from the
        // same Clock/window snapshot used by the contract port.
        if !self.pool.pool_enabled || !self.pool.swaps_enabled {
            return Ok(());
        }
        for i in 0..n.min(MAX_TOKENS) {
            let cfg = &self.pool.tokens[i].config;
            if cfg.max_selloff_pct == 0 || cfg.variable_fee_slope_high_pct == 0 {
                continue;
            }
            let Ok(in_idx) = u8::try_from(i) else {
                continue;
            };
            let headroom = match domain::surge_free_headroom(&self.pool, in_idx, self.now)
                .map_err(map_error)?
            {
                Some(h) => h,
                None => continue,
            };
            for j in 0..n.min(MAX_TOKENS) {
                let Ok(out_idx) = u8::try_from(j) else {
                    continue;
                };
                if i == j
                    || self.directions[i][j].curve.is_none()
                    || self.direction_block(in_idx, out_idx).is_some()
                {
                    continue;
                }
                self.directions[i][j].fill_limit =
                    Some(self.largest_fillable(in_idx, out_idx, headroom));
            }
        }
        Ok(())
    }

    /// Marginal output on the admitted, surge-free domain. For an exhausted
    /// direction the zero-fill result carries the base spot price as a
    /// sentinel; `not_enough_liquidity` and `bounds` mark it unavailable.
    fn marginal_price(
        &self,
        in_idx: u8,
        out_idx: u8,
        amount_in: u64,
    ) -> Result<f64, TradingVenueError> {
        let curve = self.directions[in_idx as usize][out_idx as usize]
            .curve
            .ok_or(TradingVenueError::MathError(
                "direction has no curve".into(),
            ))?;
        let price = curve.marginal_output(amount_in);
        if !price.is_finite() || price <= 0.0 {
            return Err(TradingVenueError::MathError(
                "non-positive or non-finite marginal price".into(),
            ));
        }
        Ok(price)
    }

    fn exact(&self, in_idx: u8, out_idx: u8, amount_in: u64) -> Result<SwapOutcome, ErrorCode> {
        quote_exact_in(
            &self.pool,
            amount_in,
            0,
            in_idx,
            out_idx,
            &self.env(in_idx, out_idx),
        )
    }

    /// Largest `x <= hi` for which the exact quote succeeds (the failure
    /// predicate — curve output over the LP balance, or the window cap — is
    /// monotone in `x`). Returns 0 when nothing fits.
    fn largest_fillable(&self, in_idx: u8, out_idx: u8, hi: u64) -> u64 {
        if hi == 0 || self.exact(in_idx, out_idx, hi).is_ok() {
            return hi;
        }
        let (mut lo, mut hi) = (0u64, hi); // lo always fillable (0 = nothing), hi not
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.exact(in_idx, out_idx, mid).is_ok() {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// The single place a fill is sized: the largest input `<= hi` the program
    /// accepts (window cap, LP balance, overflow), capped by the direction's
    /// surge-free domain. Every partial-fill path — beyond the window, beyond
    /// the LP balance, beyond the surge-free limit — goes through here, so the
    /// reported amount is the same whichever limit the request tripped first.
    fn fillable(&self, in_idx: u8, out_idx: u8, hi: u64) -> u64 {
        let hi = self.directions[in_idx as usize][out_idx as usize]
            .fill_limit
            .map_or(hi, |limit| hi.min(limit));
        self.largest_fillable(in_idx, out_idx, hi)
    }

    /// A partial fill of at most `hi` gross input atoms (see `fillable`).
    fn partial_fill(
        &self,
        request: &QuoteRequest,
        in_idx: u8,
        out_idx: u8,
        hi: u64,
    ) -> Result<QuoteResult, TradingVenueError> {
        let amount = self.fillable(in_idx, out_idx, hi);
        let (expected_output, price) = if amount == 0 {
            (0, self.marginal_price(in_idx, out_idx, 0)?)
        } else {
            let o = self.exact(in_idx, out_idx, amount).map_err(map_error)?;
            (
                o.amount_out_user,
                self.marginal_price(in_idx, out_idx, amount)?,
            )
        };
        Ok(QuoteResult {
            input_mint: request.input_mint,
            output_mint: request.output_mint,
            amount,
            expected_output,
            not_enough_liquidity: true,
            price,
        })
    }
}

/// Map a contract error to the template's error model. Pool-level switches
/// are `InactivePoolError`; everything else keeps the contract's variant
/// name as static context (no allocation).
fn map_error(e: ErrorCode) -> TradingVenueError {
    match e {
        ErrorCode::MathOverflow | ErrorCode::MathUnderflow | ErrorCode::DivisionByZero => {
            TradingVenueError::MathError(ErrorInfo::StaticStr(e.name()))
        }
        other => TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(other.name())),
    }
}

impl FromAccount for CofferVenue {
    fn from_account(pubkey: &Pubkey, account: &Account) -> Result<Self, TradingVenueError> {
        let pool = Self::decode_pool(pubkey, account)?;
        if pool.token_count < 2 || pool.token_count as usize > MAX_TOKENS {
            return Err(TradingVenueError::FromAccountError(
                "coffer pool has an invalid token_count".into(),
            ));
        }
        let mut required_state_pubkeys = Vec::with_capacity(2 * pool.token_count as usize + 2);
        required_state_pubkeys.push(*pubkey);
        required_state_pubkeys.extend(pool.active_slots().iter().map(|s| s.config.mint));
        required_state_pubkeys
            .extend((0..pool.token_count as usize).map(|i| pool.vault_address(pubkey, i)));
        required_state_pubkeys.push(clock::ID);
        Ok(Self {
            pool_key: *pubkey,
            pool,
            now: 0,
            epoch: 0,
            token_info: Vec::new(),
            decimals: [0; MAX_TOKENS],
            transfer_fees: [EpochTransferFee::NONE; MAX_TOKENS],
            mint_block: [None; MAX_TOKENS],
            vault_frozen: [false; MAX_TOKENS],
            vault_amount: [0; MAX_TOKENS],
            directions: [[DirectionParams::default(); MAX_TOKENS]; MAX_TOKENS],
            required_state_pubkeys,
            initialized: false,
        })
    }
}

#[async_trait]
impl TradingVenue for CofferVenue {
    fn initialized(&self) -> bool {
        self.initialized
    }

    fn program_id(&self) -> Pubkey {
        COFFER_PROGRAM_ID
    }

    fn program_dependencies(&self) -> Vec<Pubkey> {
        // The swap CPIs into whichever token program each side uses. (The
        // memo program is only invoked for a destination that requires
        // incoming memos, which needs it in the instruction tail.)
        vec![COFFER_PROGRAM_ID, spl_token::ID, spl_token_2022::ID]
    }

    fn market_id(&self) -> Pubkey {
        self.pool_key
    }

    fn tradable_mints(&self) -> Result<Vec<Pubkey>, TradingVenueError> {
        Ok(self
            .pool
            .active_slots()
            .iter()
            .map(|s| s.config.mint)
            .collect())
    }

    fn get_token_info(&self) -> &[TokenInfo] {
        &self.token_info
    }

    fn protocol(&self) -> PoolProtocol {
        PoolProtocol::Coffer
    }

    /// Every ordered pair of the pool's token slots — a STRUCTURAL
    /// declaration, independent of the pool's mutable state.
    ///
    /// The token set is fixed at creation, so this list never changes for a
    /// given pool. Everything that decides whether a pair can trade RIGHT NOW
    /// is mutable and is answered by `quote` instead:
    /// - a deactivated input token (`set_token_active`, an admin kill switch
    ///   that can be flipped back) makes every sell of it error with
    ///   `TokenInactive`; buying it keeps working;
    /// - a capped input token whose sell-off window has no headroom quotes as
    ///   a partial fill of 0 atoms until the window rotates (minutes);
    /// - a sidelined output token (`actual_balance == 0`, refilled by the next
    ///   `add_liquidity`) makes every quote a partial fill of 0 atoms;
    /// - a disabled pool / disabled swaps error with `InactivePoolError`.
    ///
    /// Titan documents this method as the venue's *declared* directions and
    /// may evaluate it once when the venue is registered rather than after
    /// every `update_state`. Filtering on transient state here would then
    /// silently and permanently drop a direction that happened to be paused
    /// at registration (a full window, a token deactivated for an hour, an
    /// unseeded slot), while declaring a direction that cannot trade at the
    /// moment costs the router nothing: `bounds` reports no quotable range and
    /// `quote` reports zero fillable atoms or the contract's error.
    fn directions_num(&self) -> Vec<(u8, u8)> {
        let n = self.pool.active_slots().len();
        let mut out = Vec::with_capacity(n * n.saturating_sub(1));
        for i in 0..n {
            for j in 0..n {
                if i != j
                    && let (Ok(a), Ok(b)) = (u8::try_from(i), u8::try_from(j))
                {
                    out.push((a, b));
                }
            }
        }
        out
    }

    fn get_required_pubkeys_for_update(&self) -> Result<Vec<Pubkey>, TradingVenueError> {
        Ok(self.required_state_pubkeys.clone())
    }

    async fn update_state(&mut self, cache: &dyn AccountsCache) -> Result<(), TradingVenueError> {
        // A failed refresh must not leave a previously tradable snapshot live.
        self.initialized = false;
        let keys = self.required_state_pubkeys.clone();
        let accounts = cache.get_accounts(&keys).await?;
        if accounts.len() != keys.len() {
            return Err(TradingVenueError::FailedToFetchMultipleAccountData);
        }

        let pool_account = accounts[0]
            .as_ref()
            .ok_or(TradingVenueError::NoAccountFound(self.pool_key.into()))?;
        let pool = Self::decode_pool(&self.pool_key, pool_account)?;
        if pool.token_count != self.pool.token_count
            || pool
                .active_slots()
                .iter()
                .zip(self.pool.active_slots())
                .any(|(a, b)| {
                    a.config.mint != b.config.mint
                        || a.config.token_program != b.config.token_program
                })
        {
            // The token set is fixed at creation; a change means this is not
            // the pool we were built from.
            return Err(TradingVenueError::MissingState(
                "coffer pool token set changed under the venue".into(),
            ));
        }

        let clock_account = accounts[keys.len() - 1]
            .as_ref()
            .ok_or(TradingVenueError::NoAccountFound(clock::ID.into()))?;
        let clock: Clock = bincode::deserialize(&clock_account.data)
            .map_err(|_| TradingVenueError::DeserializationFailed(clock::ID.into()))?;

        let mut token_info = Vec::with_capacity(pool.token_count as usize);
        let mut decimals = [0u8; MAX_TOKENS];
        let mut transfer_fees = [EpochTransferFee::NONE; MAX_TOKENS];
        let mut mint_block = [None; MAX_TOKENS];
        let mut vault_frozen = [false; MAX_TOKENS];
        let mut vault_amount = [0u64; MAX_TOKENS];
        for (i, slot) in pool.active_slots().iter().enumerate() {
            let mint_key = slot.config.mint;
            let mint_account = accounts[1 + i]
                .as_ref()
                .ok_or(TradingVenueError::NoAccountFound(mint_key.into()))?;
            let mint = mint::read(
                &mint_key,
                mint_account,
                &slot.config.token_program,
                clock.epoch,
            )?;
            decimals[i] = mint.decimals;
            transfer_fees[i] = mint.transfer_fee;
            mint_block[i] = mint.block;
            token_info.push(TokenInfo::new(&mint_key, mint_account, clock.epoch)?);
            let vault_index = 1 + pool.token_count as usize + i;
            let vault_key = keys[vault_index];
            let account = accounts[vault_index]
                .as_ref()
                .ok_or(TradingVenueError::NoAccountFound(vault_key.into()))?;
            let vault = vault::read(
                &vault_key,
                account,
                &slot.config.token_program,
                &mint_key,
                &self.pool_key,
            )?;
            vault_frozen[i] = vault.frozen;
            vault_amount[i] = vault.amount;
            if mint_block[i].is_none() && !vault.extensions.satisfies(mint.account_extensions) {
                mint_block[i] = Some(MintBlock::VaultExtensionMissing);
            }
        }

        let mut refreshed = self.clone();
        refreshed.pool = pool;
        refreshed.now = clock.unix_timestamp;
        refreshed.epoch = clock.epoch;
        refreshed.token_info = token_info;
        refreshed.decimals = decimals;
        refreshed.transfer_fees = transfer_fees;
        refreshed.mint_block = mint_block;
        refreshed.vault_frozen = vault_frozen;
        refreshed.vault_amount = vault_amount;
        refreshed.rebuild_directions()?;
        refreshed.initialized = true;
        *self = refreshed;
        Ok(())
    }

    fn quote(&self, request: QuoteRequest) -> Result<QuoteResult, TradingVenueError> {
        if !self.initialized {
            return Err(TradingVenueError::NotInitialized(
                "call update_state before quoting".into(),
            ));
        }
        if request.swap_type != SwapType::ExactIn {
            return Err(TradingVenueError::ExactOutNotSupported);
        }
        let in_idx = self
            .index_of(&request.input_mint)
            .ok_or(TradingVenueError::InvalidMint(request.input_mint.into()))?;
        let out_idx = self
            .index_of(&request.output_mint)
            .ok_or(TradingVenueError::InvalidMint(request.output_mint.into()))?;
        if in_idx == out_idx {
            return Err(TradingVenueError::InvalidMint(request.output_mint.into()));
        }

        // Pool policy, kill switches, frozen vaults and blocked mints.
        if let Some(error) = self.direction_block(in_idx, out_idx) {
            return Err(error);
        }

        if request.amount == 0 {
            // Zero remains a valid sentinel even if no positive amount fits.
            // No surge derivative is advertised for an unavailable direction.
            return Ok(QuoteResult {
                input_mint: request.input_mint,
                output_mint: request.output_mint,
                amount: 0,
                expected_output: 0,
                not_enough_liquidity: false,
                price: self.marginal_price(in_idx, out_idx, 0)?,
            });
        }

        // Restrict every quote path to the same proven surge-free prefix.
        if self.directions[in_idx as usize][out_idx as usize]
            .fill_limit
            .is_some_and(|limit| request.amount > limit)
        {
            return self.partial_fill(&request, in_idx, out_idx, request.amount);
        }

        match self.exact(in_idx, out_idx, request.amount) {
            Ok(o) => Ok(QuoteResult {
                input_mint: request.input_mint,
                output_mint: request.output_mint,
                amount: request.amount,
                expected_output: o.amount_out_user,
                not_enough_liquidity: false,
                price: self.marginal_price(in_idx, out_idx, request.amount)?,
            }),
            Err(ErrorCode::MaxSelloffExceeded) => {
                let headroom = selloff_headroom(&self.pool, in_idx, self.now)
                    .map_err(map_error)?
                    .unwrap_or(0);
                self.partial_fill(&request, in_idx, out_idx, headroom.min(request.amount))
            }
            Err(ErrorCode::AmountOutExceedsBalance) | Err(ErrorCode::InsufficientLiquidity) => {
                self.partial_fill(&request, in_idx, out_idx, request.amount)
            }
            Err(ErrorCode::PoolDisabled) | Err(ErrorCode::SwapsDisabled) => Err(
                TradingVenueError::InactivePoolError(self.pool_key, PoolProtocol::Coffer),
            ),
            Err(e) => Err(map_error(e)),
        }
    }

    fn generate_swap_instruction(
        &self,
        request: QuoteRequest,
        user: Pubkey,
    ) -> Result<Instruction, TradingVenueError> {
        if request.swap_type != SwapType::ExactIn {
            return Err(TradingVenueError::ExactOutNotSupported);
        }
        let in_idx = self
            .index_of(&request.input_mint)
            .ok_or(TradingVenueError::InvalidMint(request.input_mint.into()))?;
        let out_idx = self
            .index_of(&request.output_mint)
            .ok_or(TradingVenueError::InvalidMint(request.output_mint.into()))?;
        if in_idx == out_idx {
            return Err(TradingVenueError::InvalidMint(request.output_mint.into()));
        }
        if let Some(reason) = unsupported_pool(&self.pool) {
            return Err(TradingVenueError::UnsupportedVenue(reason.into()));
        }
        let cfg_in = &self.pool.tokens[in_idx as usize].config;
        let cfg_out = &self.pool.tokens[out_idx as usize].config;

        let accounts = SwapAccounts {
            pool: self.pool_key,
            token_mint_in: cfg_in.mint,
            token_mint_out: cfg_out.mint,
            user_token_account_in: get_associated_token_address_with_program_id(
                &user,
                &cfg_in.mint,
                &cfg_in.token_program,
            ),
            user_token_account_out: get_associated_token_address_with_program_id(
                &user,
                &cfg_out.mint,
                &cfg_out.token_program,
            ),
            vault_in: self.vault(in_idx as usize),
            vault_out: self.vault(out_idx as usize),
            user,
            token_program_in: cfg_in.token_program,
            token_program_out: cfg_out.token_program,
        };
        // `minimum_amount_out = 0`, like the Raydium reference. Production
        // integration must enforce the user's minimum output on the whole
        // route; the local router template does not implement that check.
        Ok(swap_instruction(
            COFFER_PROGRAM_ID,
            &accounts,
            request.amount,
            0,
            in_idx,
            out_idx,
        ))
    }
}

#[async_trait]
impl AddressLookupTableTrait for CofferVenue {
    /// Every static account a swap on this pool touches: the pool, its
    /// vaults, mints and token programs, the program itself, and the pool's
    /// own on-chain ALT (`pool.lookup_table`) when one has been provisioned.
    /// The ALT is created AFTER the pool by `initialize_pool_alt` (once, then
    /// frozen), so its address is read from the pool state of the latest
    /// `update_state` on every call rather than captured at construction.
    async fn get_lookup_table_keys(
        &self,
        _accounts_cache: Option<&dyn AccountsCache>,
    ) -> Result<Vec<Pubkey>, TradingVenueError> {
        let mut keys = vec![self.pool_key, COFFER_PROGRAM_ID];
        for (i, slot) in self.pool.active_slots().iter().enumerate() {
            keys.push(slot.config.mint);
            keys.push(self.vault(i));
            if !keys.contains(&slot.config.token_program) {
                keys.push(slot.config.token_program);
            }
        }
        if self.pool.lookup_table != Pubkey::default() {
            keys.push(self.pool.lookup_table);
        }
        Ok(keys)
    }
}
