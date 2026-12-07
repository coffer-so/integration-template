//! Borsh mirror of the on-chain v6.1 `CofferPool` account
//! (`coffer-pool/src/state/coffer_pool.rs`, `v6.1-rc9`).
//!
//! The contract serialises the account as an 8-byte discriminator followed by
//! Borsh of the struct, and rejects every account whose length is not exactly
//! [`CofferPool::LEN`] (2304). The structs below restate the SAME fields in
//! the SAME order with plain `borsh` derives, so the byte layout is identical.
//! `tests/coffer_source_parity.rs` compares the field lists against the
//! contract source so a layout change upstream fails loudly here.
//!
//! A pre-v6.1 pool (1683 bytes) cannot be swapped on the v6.1 program until
//! `migrate_pool_layout_v61` runs; it is refused by length here as well.

use borsh::{BorshDeserialize, BorshSerialize};
use solana_pubkey::Pubkey;

use crate::coffer::constants::MAX_TOKENS;
use crate::coffer::errors::ErrorCode;
use crate::coffer::prelude::{Result, require};

/// The pool account discriminator (a frozen 8-byte constant of the program).
pub const COFFER_POOL_DISCRIMINATOR: [u8; 8] = [137, 210, 42, 22, 209, 156, 43, 78];

/// Native pool-hook flag bits (`coffer_hook_interface::flags`).
pub mod hook_flags {
    /// The hook is called before every swap and may deny it.
    pub const BEFORE_SWAP: u16 = 1 << 4;
    /// The hook is called after every swap and may deny it.
    pub const AFTER_SWAP: u16 = 1 << 5;
    /// The before-swap hook may override the swap fee rate.
    pub const DYNAMIC_FEE: u16 = 1 << 6;
    /// A disabled hook pauses swaps and deposits instead of being skipped.
    pub const PAUSE_WHEN_DISABLED: u16 = 1 << 7;
}

/// Admin-controlled per-token configuration (88 bytes).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetConfig {
    pub mint: Pubkey,
    pub token_program: Pubkey,
    pub normalized_weight: u64,
    pub max_selloff_pct: u16,
    pub max_selloff_period_length: u32,
    pub variable_fee_threshold_pct: u16,
    pub variable_fee_slope_low_pct: u16,
    pub variable_fee_slope_high_pct: u16,
    pub is_active: bool,
    pub variable_fee_slope_mid_pct: u16,
    pub variable_fee_kink_pct: u8,
}

impl Default for AssetConfig {
    fn default() -> Self {
        Self {
            mint: Pubkey::default(),
            token_program: Pubkey::default(),
            normalized_weight: 0,
            max_selloff_pct: 0,
            max_selloff_period_length: 0,
            variable_fee_threshold_pct: 0,
            variable_fee_slope_low_pct: 0,
            variable_fee_slope_high_pct: 0,
            is_active: true,
            variable_fee_slope_mid_pct: 0,
            variable_fee_kink_pct: 0,
        }
    }
}

impl AssetConfig {
    pub const LEN: usize = 32 + 32 + 8 + 2 + 4 + 2 + 2 + 2 + 1 + 3;
}

/// Swap/liquidity-updated per-token state (56 bytes).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssetDynamics {
    pub virtual_balance: u64,
    pub actual_balance: u64,
    pub protocol_fees_owed: u64,
    pub previous_selloff: u64,
    pub current_selloff: u64,
    pub window_start_timestamp: i64,
    pub selloff_vb_snapshot: u64,
}

impl AssetDynamics {
    pub const LEN: usize = 8 * 6 + 8;
}

/// One token slot (144 bytes).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenSlot {
    pub config: AssetConfig,
    pub dynamics: AssetDynamics,
}

impl TokenSlot {
    pub const LEN: usize = AssetConfig::LEN + AssetDynamics::LEN;
}

/// Cooldown slot for `SetDelay` (kind 1).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetDelay {
    pub eta: i64,
    pub secs: u32,
}

/// Cooldown slot for `SetSwapFeeRate` (kind 2).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetSwapFeeRate {
    pub eta: i64,
    pub rate: u32,
}

/// Cooldown slot for `SetCreatorFeeBps` (kind 3).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetCreatorFeeBps {
    pub eta: i64,
    pub bps: u16,
}

/// Cooldown slot for `SetLiquidityFees` (kind 4).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetLiquidityFees {
    pub eta: i64,
    pub deposit_fee_bps: u16,
    pub withdraw_fee_bps: u16,
}

/// Payload-less cooldown slot (kinds 5 and 6).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingLock {
    pub eta: i64,
}

/// Cooldown slot for `SetRangeManager` (kind 7).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetRangeManager {
    pub eta: i64,
    pub manager: Pubkey,
    pub enabled: bool,
}

/// Cooldown slot for `SetRangeManagerConfig` (kind 8).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetRangeManagerConfig {
    pub eta: i64,
    pub max_vb_change_pct: u16,
    pub max_weight_change_pct: u16,
    pub min_update_interval_secs: u32,
    pub max_concentration_factor_bps: u32,
    pub min_concentration_factor_bps: u32,
}

/// Cooldown slot for `SetLpTransferFee` (kind 11).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetLpTransferFee {
    pub eta: i64,
    pub bps: u16,
}

/// Cooldown slot for `SetMaxSelloff` (kind 9).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetMaxSelloff {
    pub eta: i64,
    pub params_hash: [u8; 32],
}

/// Cooldown slot for `SetTokenActive` (kind 10).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PendingSetTokenActive {
    pub eta: i64,
    pub token_index: u8,
}

/// Bytes left in `CofferPool::reserved_v61`.
pub const RESERVED_V61_LEN: usize = 125;

/// The pool account body (everything after the discriminator).
#[derive(BorshSerialize, BorshDeserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct CofferPool {
    pub config: Pubkey,
    pub bump: u8,
    pub token_count: u8,
    pub pool_id: u64,
    pub swap_fee_rate: u32,
    pub protocol_fee_rate: u16,
    pub created_at: i64,
    pub pool_enabled: bool,
    pub swaps_enabled: bool,
    pub pool_admin: Pubkey,
    pub pending_pool_admin: Pubkey,
    pub range_manager: Pubkey,
    pub range_manager_enabled: bool,
    pub range_manager_max_vb_change_pct: u16,
    pub range_manager_max_weight_change_pct: u16,
    pub range_manager_min_update_interval_secs: u32,
    pub range_manager_last_updated: i64,
    pub tokens: [TokenSlot; MAX_TOKENS],
    pub lookup_table: Pubkey,
    pub _deprecated_banned_extensions: u64,
    pub range_manager_max_concentration_factor_bps: u32,
    pub range_manager_min_concentration_factor_bps: u32,
    pub reserved: [u8; 16],
    pub layout_version: u8,
    pub token_decimals: [u8; MAX_TOKENS],
    pub creator_fee_bps: u16,
    pub creator_fees_owed: [u64; MAX_TOKENS],
    pub surge_fees_owed: [u64; MAX_TOKENS],
    pub deposit_fee_bps: u16,
    pub withdraw_fee_bps: u16,
    pub liquidity_fee_lock: u8,
    pub range_manager_locked: bool,
    pub pool_admin_delay_secs: u32,
    pub pool_admin_epoch: u32,
    pub pending_pool_admin_eta: i64,
    pub pending_set_delay: PendingSetDelay,
    pub pending_set_swap_fee_rate: PendingSetSwapFeeRate,
    pub pending_set_creator_fee_bps: PendingSetCreatorFeeBps,
    pub pending_set_liquidity_fees: PendingSetLiquidityFees,
    pub pending_lock_liquidity_fees: PendingLock,
    pub pending_lock_range_manager: PendingLock,
    pub pending_set_range_manager: PendingSetRangeManager,
    pub pending_set_range_manager_config: PendingSetRangeManagerConfig,
    pub pending_set_max_selloff: PendingSetMaxSelloff,
    pub pending_set_token_active: PendingSetTokenActive,
    pub hook_program: Pubkey,
    pub hook_flags: u16,
    pub hook_disabled: u8,
    pub hook_fee_min: u32,
    pub hook_fee_max: u32,
    pub hook_max_cu: u32,
    pub hook_accounts_len: u8,
    pub safety_flags: u16,
    pub range_manager_weight_anchors: [u16; MAX_TOKENS],
    pub lp_transfer_fee_protocol_share_bps: u16,
    pub lp_transfer_fees_owed_protocol: u64,
    pub lp_transfer_fees_pending_burn: u64,
    pub lp_transfer_fee_burn_last_ts: i64,
    pub pending_set_lp_transfer_fee: PendingSetLpTransferFee,
    pub lp_transfer_fee_burn_end_ts: i64,
    pub vault_bump_cache: [u8; MAX_TOKENS],
    pub hook_caller_bump: u8,
    pub reserved_v61: [u8; RESERVED_V61_LEN],
}

impl Default for CofferPool {
    fn default() -> Self {
        Self {
            config: Pubkey::default(),
            bump: 0,
            token_count: 0,
            pool_id: 0,
            swap_fee_rate: 0,
            protocol_fee_rate: 0,
            created_at: 0,
            pool_enabled: true,
            swaps_enabled: true,
            pool_admin: Pubkey::default(),
            pending_pool_admin: Pubkey::default(),
            range_manager: Pubkey::default(),
            range_manager_enabled: false,
            range_manager_max_vb_change_pct: 0,
            range_manager_max_weight_change_pct: 0,
            range_manager_min_update_interval_secs: 0,
            range_manager_last_updated: 0,
            tokens: [TokenSlot::default(); MAX_TOKENS],
            lookup_table: Pubkey::default(),
            _deprecated_banned_extensions: 0,
            range_manager_max_concentration_factor_bps: 0,
            range_manager_min_concentration_factor_bps: 0,
            reserved: [0u8; 16],
            layout_version: Self::LAYOUT_VERSION_V61,
            token_decimals: [0u8; MAX_TOKENS],
            creator_fee_bps: 0,
            creator_fees_owed: [0u64; MAX_TOKENS],
            surge_fees_owed: [0u64; MAX_TOKENS],
            deposit_fee_bps: 0,
            withdraw_fee_bps: 0,
            liquidity_fee_lock: 0,
            range_manager_locked: false,
            pool_admin_delay_secs: 0,
            pool_admin_epoch: 0,
            pending_pool_admin_eta: 0,
            pending_set_delay: PendingSetDelay::default(),
            pending_set_swap_fee_rate: PendingSetSwapFeeRate::default(),
            pending_set_creator_fee_bps: PendingSetCreatorFeeBps::default(),
            pending_set_liquidity_fees: PendingSetLiquidityFees::default(),
            pending_lock_liquidity_fees: PendingLock::default(),
            pending_lock_range_manager: PendingLock::default(),
            pending_set_range_manager: PendingSetRangeManager::default(),
            pending_set_range_manager_config: PendingSetRangeManagerConfig::default(),
            pending_set_max_selloff: PendingSetMaxSelloff::default(),
            pending_set_token_active: PendingSetTokenActive::default(),
            hook_program: Pubkey::default(),
            hook_flags: 0,
            hook_disabled: 0,
            hook_fee_min: 0,
            hook_fee_max: 0,
            hook_max_cu: 0,
            hook_accounts_len: 0,
            safety_flags: 0,
            range_manager_weight_anchors: [0; MAX_TOKENS],
            lp_transfer_fee_protocol_share_bps: 0,
            lp_transfer_fees_owed_protocol: 0,
            lp_transfer_fees_pending_burn: 0,
            lp_transfer_fee_burn_last_ts: 0,
            pending_set_lp_transfer_fee: PendingSetLpTransferFee::default(),
            lp_transfer_fee_burn_end_ts: 0,
            vault_bump_cache: [0u8; MAX_TOKENS],
            hook_caller_bump: 0,
            reserved_v61: [0u8; RESERVED_V61_LEN],
        }
    }
}

/// Failure modes of [`CofferPool::from_account_data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolDecodeError {
    /// `data.len() != CofferPool::LEN`: a pre-v6.1 pool that was never
    /// migrated (the program refuses it with `LayoutVersionMismatch`), or not
    /// a pool at all.
    WrongLength(usize),
    /// The first eight bytes are not the `CofferPool` discriminator.
    WrongDiscriminator,
    /// Borsh rejected the body (e.g. a `bool` byte that is neither 0 nor 1).
    Borsh,
}

impl core::fmt::Display for PoolDecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            PoolDecodeError::WrongLength(n) => write!(
                f,
                "coffer pool account has {n} bytes, expected {}",
                CofferPool::LEN
            ),
            PoolDecodeError::WrongDiscriminator => write!(f, "not a CofferPool account"),
            PoolDecodeError::Borsh => write!(f, "coffer pool body failed to deserialize"),
        }
    }
}

impl CofferPool {
    /// Body size without the discriminator (2296).
    pub const INIT_SPACE: usize = Self::LEN - 8;

    /// Total on-chain size including the 8-byte discriminator.
    pub const LEN: usize = 2304;

    /// Size of a pre-v6.1 pool account; the v6.1 program cannot swap on it.
    pub const LEN_V5: usize = 1683;

    /// `layout_version` value of the current layout.
    pub const LAYOUT_VERSION_V61: u8 = 1;

    /// Strictly decode a raw account: exact length, discriminator, then Borsh.
    pub fn from_account_data(data: &[u8]) -> core::result::Result<Self, PoolDecodeError> {
        if data.len() != Self::LEN {
            return Err(PoolDecodeError::WrongLength(data.len()));
        }
        if data[..8] != COFFER_POOL_DISCRIMINATOR {
            return Err(PoolDecodeError::WrongDiscriminator);
        }
        let mut body = &data[8..];
        let pool = CofferPool::deserialize(&mut body).map_err(|_| PoolDecodeError::Borsh)?;
        if !body.is_empty() {
            return Err(PoolDecodeError::Borsh);
        }
        Ok(pool)
    }

    /// Serialize back into the on-chain wire format (discriminator + body).
    /// Used by the fixture tests to build synthetic pool accounts.
    pub fn to_account_data(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.extend_from_slice(&COFFER_POOL_DISCRIMINATOR);
        self.serialize(&mut out)
            .expect("serializing into a Vec is infallible");
        debug_assert_eq!(out.len(), Self::LEN);
        out
    }

    /// Vault = ATA(pool, mint, token_program), exactly as the contract's
    /// `derive_vault`.
    pub fn derive_vault(pool_key: &Pubkey, mint: &Pubkey, token_program: &Pubkey) -> Pubkey {
        Self::derive_vault_with_bump(pool_key, mint, token_program).0
    }

    /// `derive_vault` plus the canonical bump.
    pub fn derive_vault_with_bump(
        pool_key: &Pubkey,
        mint: &Pubkey,
        token_program: &Pubkey,
    ) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[pool_key.as_ref(), token_program.as_ref(), mint.as_ref()],
            &spl_associated_token_account::ID,
        )
    }

    /// Vault address from an explicit bump: `None` if the bump gives no valid PDA.
    pub fn vault_at_bump(
        pool_key: &Pubkey,
        mint: &Pubkey,
        token_program: &Pubkey,
        bump: u8,
    ) -> Option<Pubkey> {
        Pubkey::create_program_address(
            &[
                pool_key.as_ref(),
                token_program.as_ref(),
                mint.as_ref(),
                &[bump],
            ],
            &spl_associated_token_account::ID,
        )
        .ok()
    }

    /// Cached canonical vault bump of `slot`, if any (`vault_bump_cache` stores `bump + 1`).
    pub fn cached_vault_bump(&self, slot: usize) -> Option<u8> {
        self.vault_bump_cache
            .get(slot)
            .and_then(|s| s.checked_sub(1))
    }

    /// Fill the bump cache for every populated slot, as `initialize_pool` does.
    pub fn cache_vault_bumps(&mut self, pool_key: &Pubkey) {
        self.vault_bump_cache = [0u8; MAX_TOKENS];
        for slot in 0..(self.token_count as usize).min(MAX_TOKENS) {
            let cfg = &self.tokens[slot].config;
            let (_, bump) = Self::derive_vault_with_bump(pool_key, &cfg.mint, &cfg.token_program);
            self.vault_bump_cache[slot] = bump.wrapping_add(1);
        }
    }

    /// The vault address the swap handler requires for `slot`: the cached
    /// bump when it yields a PDA, else the canonical derivation. Mirrors the
    /// contract's `vault_address`, including its trust in the cached byte.
    pub fn vault_address(&self, pool_key: &Pubkey, slot: usize) -> Pubkey {
        let cfg = &self.tokens[slot].config;
        if let Some(bump) = self.cached_vault_bump(slot)
            && let Some(addr) = Self::vault_at_bump(pool_key, &cfg.mint, &cfg.token_program, bump)
        {
            return addr;
        }
        Self::derive_vault(pool_key, &cfg.mint, &cfg.token_program)
    }

    /// The pool PDA for `(config, pool_id)` under `program_id`.
    pub fn derive_pool_address(config: &Pubkey, pool_id: u64, program_id: &Pubkey) -> (Pubkey, u8) {
        Pubkey::find_program_address(
            &[
                crate::coffer::constants::POOL_SEED,
                config.as_ref(),
                &pool_id.to_le_bytes(),
            ],
            program_id,
        )
    }

    /// `true` iff the pool names a native hook program (immutable per pool).
    pub fn has_hook(&self) -> bool {
        self.hook_program != Pubkey::default()
    }

    /// `true` iff a hook is configured and not disabled.
    pub fn hook_active(&self) -> bool {
        self.has_hook() && self.hook_disabled == 0
    }

    /// `true` iff the flag bit is set in `hook_flags`.
    pub fn hook_flag(&self, flag: u16) -> bool {
        self.hook_flags & flag != 0
    }

    /// Live mint decimals must equal the value pinned on the pool.
    pub fn pinned_decimals(&self, index: usize, live: u8) -> Result<u8> {
        require!(
            index < self.token_count as usize,
            ErrorCode::InvalidTokenIndex
        );
        require!(
            self.token_decimals[index] == live,
            ErrorCode::PinnedDecimalsMismatch
        );
        Ok(live)
    }

    /// Protocol + creator + surge buckets of one slot: vault atoms that are
    /// not LP-owned.
    pub fn fees_owed_total(&self, index: usize) -> Result<u64> {
        require!(
            index < self.token_count as usize,
            ErrorCode::InvalidTokenIndex
        );
        self.tokens[index]
            .dynamics
            .protocol_fees_owed
            .checked_add(self.creator_fees_owed[index])
            .and_then(|s| s.checked_add(self.surge_fees_owed[index]))
            .ok_or(ErrorCode::MathOverflow)
    }

    /// Accumulate protocol fees for one token.
    pub fn add_protocol_fees(&mut self, token_index: usize, amount: u64) -> Result<()> {
        require!(
            token_index < self.token_count as usize,
            ErrorCode::InvalidTokenIndex,
        );
        let d = &mut self.tokens[token_index].dynamics;
        d.protocol_fees_owed = d
            .protocol_fees_owed
            .checked_add(amount)
            .ok_or(ErrorCode::MathOverflow)?;
        Ok(())
    }

    /// Accumulate the pool creator's fee share for one token.
    pub fn add_creator_fees(&mut self, token_index: usize, amount: u64) -> Result<()> {
        require!(
            token_index < self.token_count as usize,
            ErrorCode::InvalidTokenIndex,
        );
        self.creator_fees_owed[token_index] = self.creator_fees_owed[token_index]
            .checked_add(amount)
            .ok_or(ErrorCode::MathOverflow)?;
        Ok(())
    }

    /// Accumulate the LPs' share of a surge fee for one token.
    pub fn add_surge_fees(&mut self, token_index: usize, amount: u64) -> Result<()> {
        require!(
            token_index < self.token_count as usize,
            ErrorCode::InvalidTokenIndex,
        );
        self.surge_fees_owed[token_index] = self.surge_fees_owed[token_index]
            .checked_add(amount)
            .ok_or(ErrorCode::SurgeBucketOverflow)?;
        Ok(())
    }

    /// `virtual_balance > actual_balance` on every active slot.
    pub fn assert_concentration_factor_invariant(&self) -> Result<()> {
        for i in 0..self.token_count as usize {
            let d = &self.tokens[i].dynamics;
            crate::coffer::math::pool_math::PoolMath::check_concentration_factor(
                d.virtual_balance,
                d.actual_balance,
            )?;
        }
        Ok(())
    }

    /// Active slots (`0..token_count`).
    pub fn active_slots(&self) -> &[TokenSlot] {
        &self.tokens[..(self.token_count as usize).min(MAX_TOKENS)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_the_contract() {
        assert_eq!(AssetConfig::LEN, 88);
        assert_eq!(AssetDynamics::LEN, 56);
        assert_eq!(TokenSlot::LEN, 144);
        assert_eq!(CofferPool::INIT_SPACE, 2296);
        assert_eq!(CofferPool::default().to_account_data().len(), 2304);
    }

    #[test]
    fn round_trips_through_the_wire_format() {
        let mut pool = CofferPool {
            token_count: 3,
            swap_fee_rate: 3_000,
            ..Default::default()
        };
        pool.tokens[2].config.variable_fee_kink_pct = 77;
        pool.tokens[2].dynamics.selloff_vb_snapshot = 42;
        pool.surge_fees_owed[9] = 7;
        pool.pending_set_range_manager.enabled = true;
        pool.hook_caller_bump = 254;
        pool.reserved_v61[124] = 1;
        let bytes = pool.to_account_data();
        assert_eq!(bytes.len(), CofferPool::LEN);
        let back = CofferPool::from_account_data(&bytes).unwrap();
        assert_eq!(back, pool);
    }

    /// Offsets documented on the contract struct (`@NNNN`, discriminator
    /// included): write a distinctive value, read the bytes back.
    #[test]
    fn field_offsets_match_the_documented_layout() {
        let mut pool = CofferPool {
            token_count: 7,
            swap_fee_rate: 0x0102_0304,
            protocol_fee_rate: 0x0a0b,
            pool_enabled: false,
            layout_version: 0x5a,
            creator_fee_bps: 0x1357,
            deposit_fee_bps: 0x2468,
            range_manager_locked: true,
            pool_admin_delay_secs: 0x0bad_cafe,
            hook_program: Pubkey::new_from_array([0xab; 32]),
            hook_flags: 0x00f0,
            hook_disabled: 1,
            hook_fee_min: 0x1111_2222,
            hook_fee_max: 0x3333_4444,
            hook_max_cu: 0x5555_6666,
            hook_accounts_len: 12,
            safety_flags: 0x0801,
            lp_transfer_fee_protocol_share_bps: 0x7788,
            lp_transfer_fee_burn_end_ts: 0x0102_0304_0506_0708,
            hook_caller_bump: 0xfe,
            ..Default::default()
        };
        pool.tokens[0].config.normalized_weight = 0x1111;
        pool.tokens[0].config.is_active = false;
        pool.tokens[0].config.variable_fee_kink_pct = 0x33;
        pool.tokens[0].dynamics.actual_balance = 0x4444;
        pool.tokens[0].dynamics.selloff_vb_snapshot = 0x5555;
        pool.tokens[1].config.mint = Pubkey::new_from_array([9u8; 32]);
        pool.lookup_table = Pubkey::new_from_array([7u8; 32]);
        pool.token_decimals[9] = 18;
        pool.creator_fees_owed[0] = 0x6666;
        pool.surge_fees_owed[0] = 0x7777;
        pool.pending_set_token_active.token_index = 9;
        pool.range_manager_weight_anchors[0] = 0x9999;
        pool.vault_bump_cache = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        pool.reserved_v61 = [0xee; RESERVED_V61_LEN];
        let b = pool.to_account_data();
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());

        assert_eq!(b[41], 7);
        assert_eq!(u32_at(50), 0x0102_0304);
        assert_eq!(u16_at(54), 0x0a0b);
        assert_eq!(b[64], 0);
        assert_eq!(b[65], 1);
        const TOKENS: usize = 179;
        assert_eq!(u64_at(TOKENS + 64), 0x1111);
        assert_eq!(b[TOKENS + 84], 0);
        assert_eq!(b[TOKENS + 87], 0x33);
        assert_eq!(u64_at(TOKENS + 96), 0x4444);
        assert_eq!(u64_at(TOKENS + 136), 0x5555);
        assert_eq!(&b[TOKENS + 144..TOKENS + 176], &[9u8; 32]);
        assert_eq!(&b[1619..1651], &[7u8; 32]);
        assert_eq!(b[1683], 0x5a);
        assert_eq!(b[1684 + 9], 18);
        assert_eq!(u16_at(1694), 0x1357);
        assert_eq!(u64_at(1696), 0x6666);
        assert_eq!(u64_at(1776), 0x7777);
        assert_eq!(u16_at(1856), 0x2468);
        assert_eq!(b[1861], 1);
        assert_eq!(u32_at(1862), 0x0bad_cafe);
        assert_eq!(b[2045 + 8], 9);
        assert_eq!(&b[2054..2086], &[0xab; 32]);
        assert_eq!(u16_at(2086), 0x00f0);
        assert_eq!(b[2088], 1);
        assert_eq!(u32_at(2089), 0x1111_2222);
        assert_eq!(u32_at(2093), 0x3333_4444);
        assert_eq!(u32_at(2097), 0x5555_6666);
        assert_eq!(b[2101], 12);
        assert_eq!(u16_at(2102), 0x0801);
        assert_eq!(u16_at(2104), 0x9999);
        assert_eq!(u16_at(2124), 0x7788);
        assert_eq!(u64_at(2160), 0x0102_0304_0506_0708);
        assert_eq!(&b[2168..2178], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        assert_eq!(b[2178], 0xfe);
        assert_eq!(&b[2179..2304], &[0xee; RESERVED_V61_LEN]);
    }

    #[test]
    fn rejects_wrong_length_and_discriminator() {
        assert_eq!(
            CofferPool::from_account_data(&[0u8; CofferPool::LEN_V5]),
            Err(PoolDecodeError::WrongLength(1683))
        );
        let mut bytes = CofferPool::default().to_account_data();
        bytes.push(0);
        assert_eq!(
            CofferPool::from_account_data(&bytes),
            Err(PoolDecodeError::WrongLength(2305))
        );
        let mut bytes = CofferPool::default().to_account_data();
        bytes[0] ^= 1;
        assert_eq!(
            CofferPool::from_account_data(&bytes),
            Err(PoolDecodeError::WrongDiscriminator)
        );
        let mut bytes = CofferPool::default().to_account_data();
        bytes[64] = 2; // pool_enabled must be 0 or 1
        assert_eq!(
            CofferPool::from_account_data(&bytes),
            Err(PoolDecodeError::Borsh)
        );
    }

    #[test]
    fn hook_predicates_follow_the_contract() {
        let mut pool = CofferPool::default();
        assert!(!pool.has_hook() && !pool.hook_active());
        pool.hook_program = Pubkey::new_from_array([3u8; 32]);
        pool.hook_flags = hook_flags::BEFORE_SWAP | hook_flags::DYNAMIC_FEE;
        assert!(pool.has_hook() && pool.hook_active());
        assert!(pool.hook_flag(hook_flags::DYNAMIC_FEE));
        assert!(!pool.hook_flag(hook_flags::PAUSE_WHEN_DISABLED));
        pool.hook_disabled = 1;
        assert!(pool.has_hook() && !pool.hook_active());
    }

    #[test]
    fn vault_address_uses_the_cached_bump_or_the_canonical_derivation() {
        let pool_key = Pubkey::new_from_array([5u8; 32]);
        let mut pool = CofferPool {
            token_count: 2,
            ..Default::default()
        };
        pool.tokens[0].config.mint = Pubkey::new_from_array([1u8; 32]);
        pool.tokens[0].config.token_program = spl_token::ID;
        pool.tokens[1].config.mint = Pubkey::new_from_array([2u8; 32]);
        pool.tokens[1].config.token_program = spl_token_2022::ID;
        let canonical: Vec<Pubkey> = (0..2)
            .map(|i| {
                let c = &pool.tokens[i].config;
                CofferPool::derive_vault(&pool_key, &c.mint, &c.token_program)
            })
            .collect();
        // Empty cache: canonical search.
        assert_eq!(pool.vault_address(&pool_key, 0), canonical[0]);
        assert_eq!(pool.cached_vault_bump(0), None);
        pool.cache_vault_bumps(&pool_key);
        for (i, expected) in canonical.iter().enumerate() {
            assert_eq!(pool.vault_address(&pool_key, i), *expected);
        }
        assert_eq!(pool.vault_bump_cache[2], 0);
    }

    #[test]
    fn fee_buckets_and_guards() {
        let mut pool = CofferPool {
            token_count: 2,
            ..Default::default()
        };
        pool.add_protocol_fees(0, 5).unwrap();
        pool.add_creator_fees(0, 6).unwrap();
        pool.add_surge_fees(0, 7).unwrap();
        assert_eq!(pool.fees_owed_total(0), Ok(18));
        assert_eq!(pool.fees_owed_total(2), Err(ErrorCode::InvalidTokenIndex));
        assert_eq!(
            pool.add_protocol_fees(2, 1),
            Err(ErrorCode::InvalidTokenIndex)
        );
        assert_eq!(
            pool.add_creator_fees(2, 1),
            Err(ErrorCode::InvalidTokenIndex)
        );
        assert_eq!(pool.add_surge_fees(2, 1), Err(ErrorCode::InvalidTokenIndex));
        assert_eq!(
            pool.add_protocol_fees(0, u64::MAX),
            Err(ErrorCode::MathOverflow)
        );
        assert_eq!(
            pool.add_creator_fees(0, u64::MAX),
            Err(ErrorCode::MathOverflow)
        );
        assert_eq!(
            pool.add_surge_fees(0, u64::MAX),
            Err(ErrorCode::SurgeBucketOverflow)
        );
        pool.surge_fees_owed[1] = u64::MAX;
        pool.creator_fees_owed[1] = 1;
        assert_eq!(pool.fees_owed_total(1), Err(ErrorCode::MathOverflow));

        pool.token_decimals[1] = 6;
        assert_eq!(pool.pinned_decimals(1, 6), Ok(6));
        assert_eq!(
            pool.pinned_decimals(1, 9),
            Err(ErrorCode::PinnedDecimalsMismatch)
        );
        assert_eq!(
            pool.pinned_decimals(2, 0),
            Err(ErrorCode::InvalidTokenIndex)
        );

        pool.tokens[0].dynamics.virtual_balance = 10;
        pool.tokens[0].dynamics.actual_balance = 9;
        pool.tokens[1].dynamics.virtual_balance = 10;
        pool.tokens[1].dynamics.actual_balance = 10;
        assert_eq!(
            pool.assert_concentration_factor_invariant(),
            Err(ErrorCode::VirtualBalanceNotAboveActual)
        );
        pool.tokens[1].dynamics.actual_balance = 0;
        assert_eq!(pool.assert_concentration_factor_invariant(), Ok(()));
    }
}
