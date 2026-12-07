// GENERATED from the Coffer contract's `src/errors.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py; `tests/coffer_source_parity.rs` checks the
// variant list against the contract. Do NOT edit: regenerate it instead.
//! Local mirror of `coffer-pool/src/errors.rs`.
//!
//! The contract declares these through Anchor's `#[error_code]`, which numbers
//! variants positionally from 6000. The enum is restated here with the SAME
//! variants in the SAME order, so [`ErrorCode::code`] reproduces the on-chain
//! custom error code exactly; the fixture tests use that to match a LiteSVM
//! revert against the quote's predicted failure.

/// Anchor's `#[error_code]` base offset.
pub const ANCHOR_ERROR_OFFSET: u32 = 6000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ErrorCode {
    /// "Invalid token count. Must be between 2 and 10"
    InvalidTokenCount,
    /// "Invalid token index"
    InvalidTokenIndex,
    /// "Invalid weights. Must sum to 10000 (WEIGHT_SCALE)"
    InvalidWeights,
    /// "Invalid virtual balances. Must be greater than zero"
    InvalidVirtualBalances,
    /// "Insufficient liquidity in the pool"
    InsufficientLiquidity,
    /// "Slippage tolerance exceeded"
    SlippageExceeded,
    /// "Invalid amounts provided"
    InvalidAmounts,
    /// "Insufficient LP minted"
    InsufficientLpOut,
    /// "Insufficient tokens received"
    InsufficientTokensOut,
    /// "Fee rate exceeds maximum"
    FeeRateMaxExceeded,
    /// "Protocol fee rate exceeds maximum"
    ProtocolFeeRateMaxExceeded,
    /// "Math overflow"
    MathOverflow,
    /// "Math underflow"
    MathUnderflow,
    /// "Division by zero"
    DivisionByZero,
    /// "Token mint mismatch"
    TokenMintMismatch,
    /// "Invalid token decimals"
    InvalidTokenDecimals,
    /// "Amount out exceeds available balance"
    AmountOutExceedsBalance,
    /// "Invalid LP amount"
    InvalidLpAmount,
    /// "Unauthorized"
    Unauthorized,
    /// "Invalid mint account"
    InvalidMint,
    /// "Pool is disabled. No operations allowed."
    PoolDisabled,
    /// "Swaps are disabled for this pool."
    SwapsDisabled,
    /// "Pool must be disabled before debug operations."
    PoolMustBeDisabled,
    /// "Amount must be greater than zero"
    ZeroAmount,
    /// "Swap amount is too small: fee rounds to zero"
    ZeroFeeAmount,
    /// "Token mint has a banned Token-2022 extension (deprecated, never raised)"
    BannedExtension,
    /// "Token program does not match pool's token program"
    TokenProgramMismatch,
    /// "User token account owner mismatch"
    UserTokenAccountOwnerMismatch,
    /// "Initial LP supply below MIN_INITIAL_LP_SUPPLY"
    InitialLiquidityTooSmall,
    /// "Invalid token program - must be SPL Token or Token-2022"
    InvalidTokenProgram,
    /// "Invalid vault account"
    InvalidVault,
    /// "Source account must be owned by this program"
    InvalidSourceOwner,
    /// "Withdrawal would break rent exemption"
    WouldBreakRentExempt,
    /// "Pool admin is disabled"
    PoolAdminDisabled,
    /// "Protocol admin is unset"
    ProtocolAdminUnset,
    /// "No pending admin transfer"
    NoPendingAdmin,
    /// "Signer is not the pending admin"
    NotPendingAdmin,
    /// "Pending admin cannot be the zero pubkey"
    InvalidPendingAdmin,
    /// "Deprecated: config admin is now pinned by account constraints, not this check"
    ProtocolAdminNotTreasury,
    /// "Range manager is not enabled for this pool"
    RangeManagerDisabled,
    /// "Signer is not the configured range manager"
    RangeManagerUnauthorized,
    /// "Range manager update too frequent — minimum interval not yet elapsed"
    RangeManagerUpdateTooFrequent,
    /// "Range manager virtual balance change exceeds configured percent cap"
    RangeManagerVbChangeTooLarge,
    /// "Range manager weight change exceeds configured percent cap"
    RangeManagerWeightChangeTooLarge,
    /// "Range manager update must change at least one virtual balance or weight"
    RangeManagerEmptyUpdate,
    /// "Range manager percent parameter exceeds 10000"
    RangeManagerInvalidPct,
    /// "Resulting weights do not sum to WEIGHT_SCALE after range manager update"
    RangeManagerWeightSumInvalid,
    /// "Duplicate token index in range manager update"
    RangeManagerDuplicateIndex,
    /// "max_selloff_period_length must be > 0 when max_selloff > 0"
    MaxSelloffInvalidConfig,
    /// "Token max-selloff threshold exceeded for current window"
    MaxSelloffExceeded,
    /// "Pool already has an Address Lookup Table initialised"
    AltAlreadyInitialized,
    /// "ALT address mismatch — re-derived from recent_slot doesn't match passed account"
    AltAddressMismatch,
    /// "Invalid Address Lookup Table program id"
    InvalidAltProgram,
    /// "Invalid surge fee curve config"
    InvalidSurgeFeeConfig,
    /// "Token is deactivated for swaps on the input side"
    TokenInactive,
    /// "Mint has an unsupported Token-2022 extension"
    UnsupportedExtension,
    /// "Destination requires a memo; pass the SPL Memo program account"
    MemoProgramMissing,
    /// "Transfer fee round-trip verification failed"
    TransferFeeCalculationMismatch,
    /// "Deposit amount is fully consumed by the token transfer fee"
    AmountFullyConsumedByTransferFee,
    /// "Only the pool admin may make the pool's first (seed) deposit"
    SeedDepositNotPoolAdmin,
    /// "Deprecated: see single-token-liquidity's own TokenExtensionsUnsupported"
    StldTokenExtensionsUnsupported,
    /// "Range manager update is stale — expected_current does not match stored value"
    RangeManagerStaleValue,
    /// "Range manager update exceeds the configured concentration_factor band"
    RangeManagerConcentrationFactorBandExceeded,
    /// "Protocol-admin range-manager override may only suspend, or release its own restriction"
    RangeManagerOverrideMustDisable,
    /// "Array length does not match the pool's token count"
    InvalidArrayLength,
    /// "First deposit must fund at least one token"
    FirstDepositRequiresNonzero,
    /// "Deposit would change a token's live/sidelined state"
    TokenLivenessMismatch,
    /// "Deposit is too small to mint any LP"
    DepositTooSmall,
    /// "Pool is not seeded: call seed_liquidity first (LP supply or every actual_balance is zero)"
    PoolNotSeeded,
    /// "Legacy migration requires verified zero V4 policy bytes and inactive legacy tokens"
    UnsafeLegacyMigration,
    /// "Pool account layout is outdated: run migrate_pool_layout_v61 first"
    LayoutVersionMismatch,
    /// "Pool layout is already migrated to v6.1"
    AlreadyMigrated,
    /// "Mint decimals differ from the value pinned on the pool"
    PinnedDecimalsMismatch,
    /// "Pool already seeded: LP supply, seeded flag or booked reserves are non-zero"
    PoolAlreadySeeded,
    /// "Initial LP supply above MAX_INITIAL_LP_SUPPLY"
    InitialLpSupplyTooLarge,
    /// "Token slot is not sidelined: actual_balance > 0"
    TokenNotSidelined,
    /// "LP token name invalid: 1..=32 bytes, printable, no surrounding whitespace"
    LpNameInvalid,
    /// "LP token symbol invalid: 1..=10 bytes of [A-Za-z0-9._-]"
    LpSymbolInvalid,
    /// "LP token URI invalid: 1..=200 bytes, https:// | ipfs:// | ar://, no whitespace"
    LpUriInvalid,
    /// "Creator fee share above MAX_CREATOR_FEE_BPS (100% of the LP share)"
    CreatorFeeBpsMaxExceeded,
    /// "Unclaimed creator fees: call claim_creator_fees before disable_pool_admin"
    CreatorFeesUnclaimed,
    /// "Range manager permanently locked on this pool"
    RangeManagerLocked,
    /// "Range manager must be unset (default pubkey, disabled) before locking"
    RangeManagerMustBeUnset,
    /// "Liquidity fee above MAX_LIQUIDITY_FEE_BPS (10000 = 100%)"
    LiquidityFeeMaxExceeded,
    /// "Liquidity fees are locked: set_liquidity_fees is rejected for ever"
    LiquidityFeesLocked,
    /// "Liquidity fees are already locked"
    LiquidityFeesAlreadyLocked,
    /// "Deposit fee consumes the whole LP mint: nothing would be minted"
    DepositFeeConsumesAll,
    /// "Withdraw fee consumes the whole payout: nothing would be paid"
    WithdrawFeeConsumesAll,
    /// "Surge fee bucket overflow"
    SurgeBucketOverflow,
    /// "Cooldown in force: propose the action and execute it after the delay"
    CooldownRequired,
    /// "Cooldown not elapsed: the action's eta is in the future"
    CooldownNotElapsed,
    /// "No pending action of this kind"
    NoPendingAction,
    /// "Pending action expired: more than the grace period after its eta"
    ActionExpired,
    /// "Delay above MAX_DELAY_SECS (30 days)"
    DelayTooLarge,
    /// "Execute payload does not match the pending proposal"
    PendingPayloadMismatch,
    /// "Hook denied the operation"
    HookDenied,
    /// "Hook returned an invalid response"
    HookInvalidResponse,
    /// "Hook exceeded its compute-unit budget"
    HookCuExceeded,
    /// "Hook configuration invalid"
    HookInvalidConfig,
    /// "Hook account slice invalid"
    HookAccountsInvalid,
    /// "Hook program invalid"
    HookProgramInvalid,
    /// "Hook disabled: swaps and deposits are paused on this pool"
    HookPaused,
    /// "Hook rejected the pool at registration"
    HookRegisterRejected,
    /// "Hook declared flags differ from the requested flags"
    HookFlagsMismatch,
    /// "virtual_balance must stay strictly above actual_balance"
    VirtualBalanceNotAboveActual,
    /// "virtual_balance below the per-slot minimum (one whole token)"
    VirtualBalanceBelowFloor,
    /// "Invalid virtual rescale multiplier (must be within 2..=1e12)"
    InvalidVirtualRescale,
    /// "Withdraw fee above the lockable maximum: lower it before locking or renouncing"
    WithdrawFeeNotLockable,
    /// "Enabling the range manager requires a non-default manager key"
    RangeManagerKeyRequired,
    /// "LP supply at or below the floor: redeem the whole LP balance in one exit"
    FullExitRequiredBelowFloor,
    /// "Deposit rounding loss too large: size the deposit to whole LP units or increase it"
    DepositRoundingLossTooLarge,
    /// "LP transfer fee above the maximum (10%)"
    LpTransferFeeMaxExceeded,
    /// "LP mint has no transfer fee extension"
    LpTransferFeeUnsupported,
    /// "LP transfer fee protocol share above 100%"
    LpTransferFeeProtocolShareMaxExceeded,
    /// "No LP transfer fees owed to the protocol"
    NoLpTransferFeesOwed,
    /// "LP fee account holds less than the protocol's owed LP"
    LpFeeAccountUnderfunded,
    /// "LP amount is too small to withdraw anything"
    ExitPaysNothing,
    /// "Route allocations length must equal the pool token count"
    RouteAllocationsLength,
    /// "Route has no swap leg"
    RouteNoLegs,
    /// "Not enough compute units left for the next route leg"
    RouteComputeBudgetInsufficient,
    /// "Recipient must not be the pool vault"
    RecipientIsVault,
    /// "Max-selloff percentage is too small for this token's virtual balance"
    MaxSelloffCapZero,
}

/// Every variant, in on-chain order (`ALL[i].code() == 6000 + i`).
pub const ALL: [ErrorCode; 122] = [
    ErrorCode::InvalidTokenCount,
    ErrorCode::InvalidTokenIndex,
    ErrorCode::InvalidWeights,
    ErrorCode::InvalidVirtualBalances,
    ErrorCode::InsufficientLiquidity,
    ErrorCode::SlippageExceeded,
    ErrorCode::InvalidAmounts,
    ErrorCode::InsufficientLpOut,
    ErrorCode::InsufficientTokensOut,
    ErrorCode::FeeRateMaxExceeded,
    ErrorCode::ProtocolFeeRateMaxExceeded,
    ErrorCode::MathOverflow,
    ErrorCode::MathUnderflow,
    ErrorCode::DivisionByZero,
    ErrorCode::TokenMintMismatch,
    ErrorCode::InvalidTokenDecimals,
    ErrorCode::AmountOutExceedsBalance,
    ErrorCode::InvalidLpAmount,
    ErrorCode::Unauthorized,
    ErrorCode::InvalidMint,
    ErrorCode::PoolDisabled,
    ErrorCode::SwapsDisabled,
    ErrorCode::PoolMustBeDisabled,
    ErrorCode::ZeroAmount,
    ErrorCode::ZeroFeeAmount,
    ErrorCode::BannedExtension,
    ErrorCode::TokenProgramMismatch,
    ErrorCode::UserTokenAccountOwnerMismatch,
    ErrorCode::InitialLiquidityTooSmall,
    ErrorCode::InvalidTokenProgram,
    ErrorCode::InvalidVault,
    ErrorCode::InvalidSourceOwner,
    ErrorCode::WouldBreakRentExempt,
    ErrorCode::PoolAdminDisabled,
    ErrorCode::ProtocolAdminUnset,
    ErrorCode::NoPendingAdmin,
    ErrorCode::NotPendingAdmin,
    ErrorCode::InvalidPendingAdmin,
    ErrorCode::ProtocolAdminNotTreasury,
    ErrorCode::RangeManagerDisabled,
    ErrorCode::RangeManagerUnauthorized,
    ErrorCode::RangeManagerUpdateTooFrequent,
    ErrorCode::RangeManagerVbChangeTooLarge,
    ErrorCode::RangeManagerWeightChangeTooLarge,
    ErrorCode::RangeManagerEmptyUpdate,
    ErrorCode::RangeManagerInvalidPct,
    ErrorCode::RangeManagerWeightSumInvalid,
    ErrorCode::RangeManagerDuplicateIndex,
    ErrorCode::MaxSelloffInvalidConfig,
    ErrorCode::MaxSelloffExceeded,
    ErrorCode::AltAlreadyInitialized,
    ErrorCode::AltAddressMismatch,
    ErrorCode::InvalidAltProgram,
    ErrorCode::InvalidSurgeFeeConfig,
    ErrorCode::TokenInactive,
    ErrorCode::UnsupportedExtension,
    ErrorCode::MemoProgramMissing,
    ErrorCode::TransferFeeCalculationMismatch,
    ErrorCode::AmountFullyConsumedByTransferFee,
    ErrorCode::SeedDepositNotPoolAdmin,
    ErrorCode::StldTokenExtensionsUnsupported,
    ErrorCode::RangeManagerStaleValue,
    ErrorCode::RangeManagerConcentrationFactorBandExceeded,
    ErrorCode::RangeManagerOverrideMustDisable,
    ErrorCode::InvalidArrayLength,
    ErrorCode::FirstDepositRequiresNonzero,
    ErrorCode::TokenLivenessMismatch,
    ErrorCode::DepositTooSmall,
    ErrorCode::PoolNotSeeded,
    ErrorCode::UnsafeLegacyMigration,
    ErrorCode::LayoutVersionMismatch,
    ErrorCode::AlreadyMigrated,
    ErrorCode::PinnedDecimalsMismatch,
    ErrorCode::PoolAlreadySeeded,
    ErrorCode::InitialLpSupplyTooLarge,
    ErrorCode::TokenNotSidelined,
    ErrorCode::LpNameInvalid,
    ErrorCode::LpSymbolInvalid,
    ErrorCode::LpUriInvalid,
    ErrorCode::CreatorFeeBpsMaxExceeded,
    ErrorCode::CreatorFeesUnclaimed,
    ErrorCode::RangeManagerLocked,
    ErrorCode::RangeManagerMustBeUnset,
    ErrorCode::LiquidityFeeMaxExceeded,
    ErrorCode::LiquidityFeesLocked,
    ErrorCode::LiquidityFeesAlreadyLocked,
    ErrorCode::DepositFeeConsumesAll,
    ErrorCode::WithdrawFeeConsumesAll,
    ErrorCode::SurgeBucketOverflow,
    ErrorCode::CooldownRequired,
    ErrorCode::CooldownNotElapsed,
    ErrorCode::NoPendingAction,
    ErrorCode::ActionExpired,
    ErrorCode::DelayTooLarge,
    ErrorCode::PendingPayloadMismatch,
    ErrorCode::HookDenied,
    ErrorCode::HookInvalidResponse,
    ErrorCode::HookCuExceeded,
    ErrorCode::HookInvalidConfig,
    ErrorCode::HookAccountsInvalid,
    ErrorCode::HookProgramInvalid,
    ErrorCode::HookPaused,
    ErrorCode::HookRegisterRejected,
    ErrorCode::HookFlagsMismatch,
    ErrorCode::VirtualBalanceNotAboveActual,
    ErrorCode::VirtualBalanceBelowFloor,
    ErrorCode::InvalidVirtualRescale,
    ErrorCode::WithdrawFeeNotLockable,
    ErrorCode::RangeManagerKeyRequired,
    ErrorCode::FullExitRequiredBelowFloor,
    ErrorCode::DepositRoundingLossTooLarge,
    ErrorCode::LpTransferFeeMaxExceeded,
    ErrorCode::LpTransferFeeUnsupported,
    ErrorCode::LpTransferFeeProtocolShareMaxExceeded,
    ErrorCode::NoLpTransferFeesOwed,
    ErrorCode::LpFeeAccountUnderfunded,
    ErrorCode::ExitPaysNothing,
    ErrorCode::RouteAllocationsLength,
    ErrorCode::RouteNoLegs,
    ErrorCode::RouteComputeBudgetInsufficient,
    ErrorCode::RecipientIsVault,
    ErrorCode::MaxSelloffCapZero,
];

impl ErrorCode {
    /// The on-chain custom error code (`6000 + variant index`).
    pub fn code(self) -> u32 {
        ANCHOR_ERROR_OFFSET + self as u32
    }

    /// The variant for an on-chain custom error code, if it is one of ours.
    pub fn from_code(code: u32) -> Option<Self> {
        ALL.get(code.checked_sub(ANCHOR_ERROR_OFFSET)? as usize).copied()
    }

    /// Stable variant name, for `'static` error context without allocating.
    pub fn name(self) -> &'static str {
        match self {
            ErrorCode::InvalidTokenCount => "InvalidTokenCount",
            ErrorCode::InvalidTokenIndex => "InvalidTokenIndex",
            ErrorCode::InvalidWeights => "InvalidWeights",
            ErrorCode::InvalidVirtualBalances => "InvalidVirtualBalances",
            ErrorCode::InsufficientLiquidity => "InsufficientLiquidity",
            ErrorCode::SlippageExceeded => "SlippageExceeded",
            ErrorCode::InvalidAmounts => "InvalidAmounts",
            ErrorCode::InsufficientLpOut => "InsufficientLpOut",
            ErrorCode::InsufficientTokensOut => "InsufficientTokensOut",
            ErrorCode::FeeRateMaxExceeded => "FeeRateMaxExceeded",
            ErrorCode::ProtocolFeeRateMaxExceeded => "ProtocolFeeRateMaxExceeded",
            ErrorCode::MathOverflow => "MathOverflow",
            ErrorCode::MathUnderflow => "MathUnderflow",
            ErrorCode::DivisionByZero => "DivisionByZero",
            ErrorCode::TokenMintMismatch => "TokenMintMismatch",
            ErrorCode::InvalidTokenDecimals => "InvalidTokenDecimals",
            ErrorCode::AmountOutExceedsBalance => "AmountOutExceedsBalance",
            ErrorCode::InvalidLpAmount => "InvalidLpAmount",
            ErrorCode::Unauthorized => "Unauthorized",
            ErrorCode::InvalidMint => "InvalidMint",
            ErrorCode::PoolDisabled => "PoolDisabled",
            ErrorCode::SwapsDisabled => "SwapsDisabled",
            ErrorCode::PoolMustBeDisabled => "PoolMustBeDisabled",
            ErrorCode::ZeroAmount => "ZeroAmount",
            ErrorCode::ZeroFeeAmount => "ZeroFeeAmount",
            ErrorCode::BannedExtension => "BannedExtension",
            ErrorCode::TokenProgramMismatch => "TokenProgramMismatch",
            ErrorCode::UserTokenAccountOwnerMismatch => "UserTokenAccountOwnerMismatch",
            ErrorCode::InitialLiquidityTooSmall => "InitialLiquidityTooSmall",
            ErrorCode::InvalidTokenProgram => "InvalidTokenProgram",
            ErrorCode::InvalidVault => "InvalidVault",
            ErrorCode::InvalidSourceOwner => "InvalidSourceOwner",
            ErrorCode::WouldBreakRentExempt => "WouldBreakRentExempt",
            ErrorCode::PoolAdminDisabled => "PoolAdminDisabled",
            ErrorCode::ProtocolAdminUnset => "ProtocolAdminUnset",
            ErrorCode::NoPendingAdmin => "NoPendingAdmin",
            ErrorCode::NotPendingAdmin => "NotPendingAdmin",
            ErrorCode::InvalidPendingAdmin => "InvalidPendingAdmin",
            ErrorCode::ProtocolAdminNotTreasury => "ProtocolAdminNotTreasury",
            ErrorCode::RangeManagerDisabled => "RangeManagerDisabled",
            ErrorCode::RangeManagerUnauthorized => "RangeManagerUnauthorized",
            ErrorCode::RangeManagerUpdateTooFrequent => "RangeManagerUpdateTooFrequent",
            ErrorCode::RangeManagerVbChangeTooLarge => "RangeManagerVbChangeTooLarge",
            ErrorCode::RangeManagerWeightChangeTooLarge => "RangeManagerWeightChangeTooLarge",
            ErrorCode::RangeManagerEmptyUpdate => "RangeManagerEmptyUpdate",
            ErrorCode::RangeManagerInvalidPct => "RangeManagerInvalidPct",
            ErrorCode::RangeManagerWeightSumInvalid => "RangeManagerWeightSumInvalid",
            ErrorCode::RangeManagerDuplicateIndex => "RangeManagerDuplicateIndex",
            ErrorCode::MaxSelloffInvalidConfig => "MaxSelloffInvalidConfig",
            ErrorCode::MaxSelloffExceeded => "MaxSelloffExceeded",
            ErrorCode::AltAlreadyInitialized => "AltAlreadyInitialized",
            ErrorCode::AltAddressMismatch => "AltAddressMismatch",
            ErrorCode::InvalidAltProgram => "InvalidAltProgram",
            ErrorCode::InvalidSurgeFeeConfig => "InvalidSurgeFeeConfig",
            ErrorCode::TokenInactive => "TokenInactive",
            ErrorCode::UnsupportedExtension => "UnsupportedExtension",
            ErrorCode::MemoProgramMissing => "MemoProgramMissing",
            ErrorCode::TransferFeeCalculationMismatch => "TransferFeeCalculationMismatch",
            ErrorCode::AmountFullyConsumedByTransferFee => "AmountFullyConsumedByTransferFee",
            ErrorCode::SeedDepositNotPoolAdmin => "SeedDepositNotPoolAdmin",
            ErrorCode::StldTokenExtensionsUnsupported => "StldTokenExtensionsUnsupported",
            ErrorCode::RangeManagerStaleValue => "RangeManagerStaleValue",
            ErrorCode::RangeManagerConcentrationFactorBandExceeded => "RangeManagerConcentrationFactorBandExceeded",
            ErrorCode::RangeManagerOverrideMustDisable => "RangeManagerOverrideMustDisable",
            ErrorCode::InvalidArrayLength => "InvalidArrayLength",
            ErrorCode::FirstDepositRequiresNonzero => "FirstDepositRequiresNonzero",
            ErrorCode::TokenLivenessMismatch => "TokenLivenessMismatch",
            ErrorCode::DepositTooSmall => "DepositTooSmall",
            ErrorCode::PoolNotSeeded => "PoolNotSeeded",
            ErrorCode::UnsafeLegacyMigration => "UnsafeLegacyMigration",
            ErrorCode::LayoutVersionMismatch => "LayoutVersionMismatch",
            ErrorCode::AlreadyMigrated => "AlreadyMigrated",
            ErrorCode::PinnedDecimalsMismatch => "PinnedDecimalsMismatch",
            ErrorCode::PoolAlreadySeeded => "PoolAlreadySeeded",
            ErrorCode::InitialLpSupplyTooLarge => "InitialLpSupplyTooLarge",
            ErrorCode::TokenNotSidelined => "TokenNotSidelined",
            ErrorCode::LpNameInvalid => "LpNameInvalid",
            ErrorCode::LpSymbolInvalid => "LpSymbolInvalid",
            ErrorCode::LpUriInvalid => "LpUriInvalid",
            ErrorCode::CreatorFeeBpsMaxExceeded => "CreatorFeeBpsMaxExceeded",
            ErrorCode::CreatorFeesUnclaimed => "CreatorFeesUnclaimed",
            ErrorCode::RangeManagerLocked => "RangeManagerLocked",
            ErrorCode::RangeManagerMustBeUnset => "RangeManagerMustBeUnset",
            ErrorCode::LiquidityFeeMaxExceeded => "LiquidityFeeMaxExceeded",
            ErrorCode::LiquidityFeesLocked => "LiquidityFeesLocked",
            ErrorCode::LiquidityFeesAlreadyLocked => "LiquidityFeesAlreadyLocked",
            ErrorCode::DepositFeeConsumesAll => "DepositFeeConsumesAll",
            ErrorCode::WithdrawFeeConsumesAll => "WithdrawFeeConsumesAll",
            ErrorCode::SurgeBucketOverflow => "SurgeBucketOverflow",
            ErrorCode::CooldownRequired => "CooldownRequired",
            ErrorCode::CooldownNotElapsed => "CooldownNotElapsed",
            ErrorCode::NoPendingAction => "NoPendingAction",
            ErrorCode::ActionExpired => "ActionExpired",
            ErrorCode::DelayTooLarge => "DelayTooLarge",
            ErrorCode::PendingPayloadMismatch => "PendingPayloadMismatch",
            ErrorCode::HookDenied => "HookDenied",
            ErrorCode::HookInvalidResponse => "HookInvalidResponse",
            ErrorCode::HookCuExceeded => "HookCuExceeded",
            ErrorCode::HookInvalidConfig => "HookInvalidConfig",
            ErrorCode::HookAccountsInvalid => "HookAccountsInvalid",
            ErrorCode::HookProgramInvalid => "HookProgramInvalid",
            ErrorCode::HookPaused => "HookPaused",
            ErrorCode::HookRegisterRejected => "HookRegisterRejected",
            ErrorCode::HookFlagsMismatch => "HookFlagsMismatch",
            ErrorCode::VirtualBalanceNotAboveActual => "VirtualBalanceNotAboveActual",
            ErrorCode::VirtualBalanceBelowFloor => "VirtualBalanceBelowFloor",
            ErrorCode::InvalidVirtualRescale => "InvalidVirtualRescale",
            ErrorCode::WithdrawFeeNotLockable => "WithdrawFeeNotLockable",
            ErrorCode::RangeManagerKeyRequired => "RangeManagerKeyRequired",
            ErrorCode::FullExitRequiredBelowFloor => "FullExitRequiredBelowFloor",
            ErrorCode::DepositRoundingLossTooLarge => "DepositRoundingLossTooLarge",
            ErrorCode::LpTransferFeeMaxExceeded => "LpTransferFeeMaxExceeded",
            ErrorCode::LpTransferFeeUnsupported => "LpTransferFeeUnsupported",
            ErrorCode::LpTransferFeeProtocolShareMaxExceeded => "LpTransferFeeProtocolShareMaxExceeded",
            ErrorCode::NoLpTransferFeesOwed => "NoLpTransferFeesOwed",
            ErrorCode::LpFeeAccountUnderfunded => "LpFeeAccountUnderfunded",
            ErrorCode::ExitPaysNothing => "ExitPaysNothing",
            ErrorCode::RouteAllocationsLength => "RouteAllocationsLength",
            ErrorCode::RouteNoLegs => "RouteNoLegs",
            ErrorCode::RouteComputeBudgetInsufficient => "RouteComputeBudgetInsufficient",
            ErrorCode::RecipientIsVault => "RecipientIsVault",
            ErrorCode::MaxSelloffCapZero => "MaxSelloffCapZero",
        }
    }

    /// The contract's `#[msg]` text.
    pub fn msg(self) -> &'static str {
        match self {
            ErrorCode::InvalidTokenCount => "Invalid token count. Must be between 2 and 10",
            ErrorCode::InvalidTokenIndex => "Invalid token index",
            ErrorCode::InvalidWeights => "Invalid weights. Must sum to 10000 (WEIGHT_SCALE)",
            ErrorCode::InvalidVirtualBalances => "Invalid virtual balances. Must be greater than zero",
            ErrorCode::InsufficientLiquidity => "Insufficient liquidity in the pool",
            ErrorCode::SlippageExceeded => "Slippage tolerance exceeded",
            ErrorCode::InvalidAmounts => "Invalid amounts provided",
            ErrorCode::InsufficientLpOut => "Insufficient LP minted",
            ErrorCode::InsufficientTokensOut => "Insufficient tokens received",
            ErrorCode::FeeRateMaxExceeded => "Fee rate exceeds maximum",
            ErrorCode::ProtocolFeeRateMaxExceeded => "Protocol fee rate exceeds maximum",
            ErrorCode::MathOverflow => "Math overflow",
            ErrorCode::MathUnderflow => "Math underflow",
            ErrorCode::DivisionByZero => "Division by zero",
            ErrorCode::TokenMintMismatch => "Token mint mismatch",
            ErrorCode::InvalidTokenDecimals => "Invalid token decimals",
            ErrorCode::AmountOutExceedsBalance => "Amount out exceeds available balance",
            ErrorCode::InvalidLpAmount => "Invalid LP amount",
            ErrorCode::Unauthorized => "Unauthorized",
            ErrorCode::InvalidMint => "Invalid mint account",
            ErrorCode::PoolDisabled => "Pool is disabled. No operations allowed.",
            ErrorCode::SwapsDisabled => "Swaps are disabled for this pool.",
            ErrorCode::PoolMustBeDisabled => "Pool must be disabled before debug operations.",
            ErrorCode::ZeroAmount => "Amount must be greater than zero",
            ErrorCode::ZeroFeeAmount => "Swap amount is too small: fee rounds to zero",
            ErrorCode::BannedExtension => "Token mint has a banned Token-2022 extension (deprecated, never raised)",
            ErrorCode::TokenProgramMismatch => "Token program does not match pool's token program",
            ErrorCode::UserTokenAccountOwnerMismatch => "User token account owner mismatch",
            ErrorCode::InitialLiquidityTooSmall => "Initial LP supply below MIN_INITIAL_LP_SUPPLY",
            ErrorCode::InvalidTokenProgram => "Invalid token program - must be SPL Token or Token-2022",
            ErrorCode::InvalidVault => "Invalid vault account",
            ErrorCode::InvalidSourceOwner => "Source account must be owned by this program",
            ErrorCode::WouldBreakRentExempt => "Withdrawal would break rent exemption",
            ErrorCode::PoolAdminDisabled => "Pool admin is disabled",
            ErrorCode::ProtocolAdminUnset => "Protocol admin is unset",
            ErrorCode::NoPendingAdmin => "No pending admin transfer",
            ErrorCode::NotPendingAdmin => "Signer is not the pending admin",
            ErrorCode::InvalidPendingAdmin => "Pending admin cannot be the zero pubkey",
            ErrorCode::ProtocolAdminNotTreasury => "Deprecated: config admin is now pinned by account constraints, not this check",
            ErrorCode::RangeManagerDisabled => "Range manager is not enabled for this pool",
            ErrorCode::RangeManagerUnauthorized => "Signer is not the configured range manager",
            ErrorCode::RangeManagerUpdateTooFrequent => "Range manager update too frequent — minimum interval not yet elapsed",
            ErrorCode::RangeManagerVbChangeTooLarge => "Range manager virtual balance change exceeds configured percent cap",
            ErrorCode::RangeManagerWeightChangeTooLarge => "Range manager weight change exceeds configured percent cap",
            ErrorCode::RangeManagerEmptyUpdate => "Range manager update must change at least one virtual balance or weight",
            ErrorCode::RangeManagerInvalidPct => "Range manager percent parameter exceeds 10000",
            ErrorCode::RangeManagerWeightSumInvalid => "Resulting weights do not sum to WEIGHT_SCALE after range manager update",
            ErrorCode::RangeManagerDuplicateIndex => "Duplicate token index in range manager update",
            ErrorCode::MaxSelloffInvalidConfig => "max_selloff_period_length must be > 0 when max_selloff > 0",
            ErrorCode::MaxSelloffExceeded => "Token max-selloff threshold exceeded for current window",
            ErrorCode::AltAlreadyInitialized => "Pool already has an Address Lookup Table initialised",
            ErrorCode::AltAddressMismatch => "ALT address mismatch — re-derived from recent_slot doesn't match passed account",
            ErrorCode::InvalidAltProgram => "Invalid Address Lookup Table program id",
            ErrorCode::InvalidSurgeFeeConfig => "Invalid surge fee curve config",
            ErrorCode::TokenInactive => "Token is deactivated for swaps on the input side",
            ErrorCode::UnsupportedExtension => "Mint has an unsupported Token-2022 extension",
            ErrorCode::MemoProgramMissing => "Destination requires a memo; pass the SPL Memo program account",
            ErrorCode::TransferFeeCalculationMismatch => "Transfer fee round-trip verification failed",
            ErrorCode::AmountFullyConsumedByTransferFee => "Deposit amount is fully consumed by the token transfer fee",
            ErrorCode::SeedDepositNotPoolAdmin => "Only the pool admin may make the pool's first (seed) deposit",
            ErrorCode::StldTokenExtensionsUnsupported => "Deprecated: see single-token-liquidity's own TokenExtensionsUnsupported",
            ErrorCode::RangeManagerStaleValue => "Range manager update is stale — expected_current does not match stored value",
            ErrorCode::RangeManagerConcentrationFactorBandExceeded => "Range manager update exceeds the configured concentration_factor band",
            ErrorCode::RangeManagerOverrideMustDisable => "Protocol-admin range-manager override may only suspend, or release its own restriction",
            ErrorCode::InvalidArrayLength => "Array length does not match the pool's token count",
            ErrorCode::FirstDepositRequiresNonzero => "First deposit must fund at least one token",
            ErrorCode::TokenLivenessMismatch => "Deposit would change a token's live/sidelined state",
            ErrorCode::DepositTooSmall => "Deposit is too small to mint any LP",
            ErrorCode::PoolNotSeeded => "Pool is not seeded: call seed_liquidity first (LP supply or every actual_balance is zero)",
            ErrorCode::UnsafeLegacyMigration => "Legacy migration requires verified zero V4 policy bytes and inactive legacy tokens",
            ErrorCode::LayoutVersionMismatch => "Pool account layout is outdated: run migrate_pool_layout_v61 first",
            ErrorCode::AlreadyMigrated => "Pool layout is already migrated to v6.1",
            ErrorCode::PinnedDecimalsMismatch => "Mint decimals differ from the value pinned on the pool",
            ErrorCode::PoolAlreadySeeded => "Pool already seeded: LP supply, seeded flag or booked reserves are non-zero",
            ErrorCode::InitialLpSupplyTooLarge => "Initial LP supply above MAX_INITIAL_LP_SUPPLY",
            ErrorCode::TokenNotSidelined => "Token slot is not sidelined: actual_balance > 0",
            ErrorCode::LpNameInvalid => "LP token name invalid: 1..=32 bytes, printable, no surrounding whitespace",
            ErrorCode::LpSymbolInvalid => "LP token symbol invalid: 1..=10 bytes of [A-Za-z0-9._-]",
            ErrorCode::LpUriInvalid => "LP token URI invalid: 1..=200 bytes, https:// | ipfs:// | ar://, no whitespace",
            ErrorCode::CreatorFeeBpsMaxExceeded => "Creator fee share above MAX_CREATOR_FEE_BPS (100% of the LP share)",
            ErrorCode::CreatorFeesUnclaimed => "Unclaimed creator fees: call claim_creator_fees before disable_pool_admin",
            ErrorCode::RangeManagerLocked => "Range manager permanently locked on this pool",
            ErrorCode::RangeManagerMustBeUnset => "Range manager must be unset (default pubkey, disabled) before locking",
            ErrorCode::LiquidityFeeMaxExceeded => "Liquidity fee above MAX_LIQUIDITY_FEE_BPS (10000 = 100%)",
            ErrorCode::LiquidityFeesLocked => "Liquidity fees are locked: set_liquidity_fees is rejected for ever",
            ErrorCode::LiquidityFeesAlreadyLocked => "Liquidity fees are already locked",
            ErrorCode::DepositFeeConsumesAll => "Deposit fee consumes the whole LP mint: nothing would be minted",
            ErrorCode::WithdrawFeeConsumesAll => "Withdraw fee consumes the whole payout: nothing would be paid",
            ErrorCode::SurgeBucketOverflow => "Surge fee bucket overflow",
            ErrorCode::CooldownRequired => "Cooldown in force: propose the action and execute it after the delay",
            ErrorCode::CooldownNotElapsed => "Cooldown not elapsed: the action's eta is in the future",
            ErrorCode::NoPendingAction => "No pending action of this kind",
            ErrorCode::ActionExpired => "Pending action expired: more than the grace period after its eta",
            ErrorCode::DelayTooLarge => "Delay above MAX_DELAY_SECS (30 days)",
            ErrorCode::PendingPayloadMismatch => "Execute payload does not match the pending proposal",
            ErrorCode::HookDenied => "Hook denied the operation",
            ErrorCode::HookInvalidResponse => "Hook returned an invalid response",
            ErrorCode::HookCuExceeded => "Hook exceeded its compute-unit budget",
            ErrorCode::HookInvalidConfig => "Hook configuration invalid",
            ErrorCode::HookAccountsInvalid => "Hook account slice invalid",
            ErrorCode::HookProgramInvalid => "Hook program invalid",
            ErrorCode::HookPaused => "Hook disabled: swaps and deposits are paused on this pool",
            ErrorCode::HookRegisterRejected => "Hook rejected the pool at registration",
            ErrorCode::HookFlagsMismatch => "Hook declared flags differ from the requested flags",
            ErrorCode::VirtualBalanceNotAboveActual => "virtual_balance must stay strictly above actual_balance",
            ErrorCode::VirtualBalanceBelowFloor => "virtual_balance below the per-slot minimum (one whole token)",
            ErrorCode::InvalidVirtualRescale => "Invalid virtual rescale multiplier (must be within 2..=1e12)",
            ErrorCode::WithdrawFeeNotLockable => "Withdraw fee above the lockable maximum: lower it before locking or renouncing",
            ErrorCode::RangeManagerKeyRequired => "Enabling the range manager requires a non-default manager key",
            ErrorCode::FullExitRequiredBelowFloor => "LP supply at or below the floor: redeem the whole LP balance in one exit",
            ErrorCode::DepositRoundingLossTooLarge => "Deposit rounding loss too large: size the deposit to whole LP units or increase it",
            ErrorCode::LpTransferFeeMaxExceeded => "LP transfer fee above the maximum (10%)",
            ErrorCode::LpTransferFeeUnsupported => "LP mint has no transfer fee extension",
            ErrorCode::LpTransferFeeProtocolShareMaxExceeded => "LP transfer fee protocol share above 100%",
            ErrorCode::NoLpTransferFeesOwed => "No LP transfer fees owed to the protocol",
            ErrorCode::LpFeeAccountUnderfunded => "LP fee account holds less than the protocol's owed LP",
            ErrorCode::ExitPaysNothing => "LP amount is too small to withdraw anything",
            ErrorCode::RouteAllocationsLength => "Route allocations length must equal the pool token count",
            ErrorCode::RouteNoLegs => "Route has no swap leg",
            ErrorCode::RouteComputeBudgetInsufficient => "Not enough compute units left for the next route leg",
            ErrorCode::RecipientIsVault => "Recipient must not be the pool vault",
            ErrorCode::MaxSelloffCapZero => "Max-selloff percentage is too small for this token's virtual balance",
        }
    }
}

impl core::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({}): {}", self.name(), self.code(), self.msg())
    }
}

impl std::error::Error for ErrorCode {}
