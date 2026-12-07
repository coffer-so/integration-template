//! Per-refresh mint state: decimals, the Token-2022 transfer fee of the
//! current epoch, and the mint-level conditions under which the token program
//! (or the pool program) refuses a plain `transfer_checked` of the token.
//!
//! The pool program admits every Token-2022 extension except
//! `NonTransferable`, and issuer powers stay live after admission: a transfer
//! hook program can be armed, a pausable mint paused, a fee schedule changed.
//! All of that is mutable mint state, so it is re-read on every refresh.

use solana_account::Account;
use solana_program_pack::Pack;
use solana_pubkey::Pubkey;
use spl_token_2022::extension::{
    BaseStateWithExtensions, ExtensionType, StateWithExtensions,
    pausable::PausableConfig,
    transfer_fee::{MAX_FEE_BASIS_POINTS, TransferFeeConfig},
    transfer_hook::TransferHook,
};

use crate::{coffer::swap::EpochTransferFee, trading_venue::error::TradingVenueError};

/// Why a token cannot move through a swap built from the ten fixed accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MintBlock {
    /// The mint has an armed Token-2022 transfer hook. Every transfer then
    /// needs the hook's extra accounts in the instruction tail, which a
    /// venue snapshot cannot resolve.
    TransferHook,
    /// The mint is a paused `Pausable` mint: the token program rejects every
    /// transfer until the issuer resumes it.
    Paused,
    /// The mint is `NonTransferable`; the pool program refuses it.
    NonTransferable,
    /// A transfer-fee schedule above 100%, which the pool program refuses.
    InvalidTransferFee,
    /// The pool vault lacks a token-account extension the mint requires
    /// (the pool program refuses the transfer with `InvalidVault`).
    VaultExtensionMissing,
}

impl MintBlock {
    /// Static context for the quote error (no allocation).
    pub fn name(self) -> &'static str {
        match self {
            MintBlock::TransferHook => "TransferHookMintUnsupported",
            MintBlock::Paused => "MintPaused",
            MintBlock::NonTransferable => "NonTransferableMint",
            MintBlock::InvalidTransferFee => "InvalidMintTransferFee",
            MintBlock::VaultExtensionMissing => "VaultExtensionMissing",
        }
    }
}

/// What a quote needs from one mint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MintState {
    pub decimals: u8,
    pub transfer_fee: EpochTransferFee,
    pub block: Option<MintBlock>,
    /// Token-account extensions the pool program requires on both ends of a
    /// transfer of this mint.
    pub account_extensions: AccountExtensions,
}

/// The token-account extensions paired with a mint's `TransferFeeConfig`,
/// `TransferHook` and `PausableConfig`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AccountExtensions {
    pub transfer_fee_amount: bool,
    pub transfer_hook_account: bool,
    pub pausable_account: bool,
}

impl AccountExtensions {
    /// The extensions present in a token account's TLV list.
    pub fn of(extensions: &[ExtensionType]) -> Self {
        Self {
            transfer_fee_amount: extensions.contains(&ExtensionType::TransferFeeAmount),
            transfer_hook_account: extensions.contains(&ExtensionType::TransferHookAccount),
            pausable_account: extensions.contains(&ExtensionType::PausableAccount),
        }
    }

    /// `true` when an account with `self` satisfies a mint requiring `required`.
    pub fn satisfies(self, required: Self) -> bool {
        (self.transfer_fee_amount || !required.transfer_fee_amount)
            && (self.transfer_hook_account || !required.transfer_hook_account)
            && (self.pausable_account || !required.pausable_account)
    }
}

/// Decode a mint owned by `token_program` at `epoch`.
pub(super) fn read(
    mint_key: &Pubkey,
    account: &Account,
    token_program: &Pubkey,
    epoch: u64,
) -> Result<MintState, TradingVenueError> {
    if account.owner != *token_program {
        return Err(TradingVenueError::InvalidMint(mint_key.into()));
    }
    if *token_program == spl_token::ID {
        let mint = spl_token::state::Mint::unpack(&account.data)
            .map_err(|_| TradingVenueError::DeserializationFailed(mint_key.into()))?;
        return Ok(MintState {
            decimals: mint.decimals,
            transfer_fee: EpochTransferFee::NONE,
            block: None,
            account_extensions: AccountExtensions::default(),
        });
    }
    if *token_program != spl_token_2022::ID {
        return Err(TradingVenueError::UnsupportedVenue(
            "coffer mint uses an unsupported token program".into(),
        ));
    }
    let mint = StateWithExtensions::<spl_token_2022::state::Mint>::unpack(&account.data)
        .map_err(|_| TradingVenueError::DeserializationFailed(mint_key.into()))?;
    // Walk the whole TLV buffer: a malformed or unknown entry fails the
    // refresh instead of being read as "no extension".
    let extensions = mint
        .get_extension_types()
        .map_err(|_| TradingVenueError::DeserializationFailed(mint_key.into()))?;

    let mut block = None;
    let mut transfer_fee = EpochTransferFee::NONE;
    if let Ok(config) = mint.get_extension::<TransferFeeConfig>() {
        if u16::from(config.older_transfer_fee.transfer_fee_basis_points) > MAX_FEE_BASIS_POINTS
            || u16::from(config.newer_transfer_fee.transfer_fee_basis_points) > MAX_FEE_BASIS_POINTS
        {
            block = Some(MintBlock::InvalidTransferFee);
        }
        let fee = config.get_epoch_fee(epoch);
        transfer_fee = EpochTransferFee {
            basis_points: fee.transfer_fee_basis_points.into(),
            maximum_fee: fee.maximum_fee.into(),
        };
    }
    if extensions.contains(&ExtensionType::NonTransferable) {
        block = Some(MintBlock::NonTransferable);
    }
    if let Ok(pausable) = mint.get_extension::<PausableConfig>()
        && bool::from(pausable.paused)
    {
        block = Some(MintBlock::Paused);
    }
    if let Ok(hook) = mint.get_extension::<TransferHook>()
        && Option::<Pubkey>::from(hook.program_id).is_some()
    {
        block = Some(MintBlock::TransferHook);
    }
    Ok(MintState {
        decimals: mint.base.decimals,
        transfer_fee,
        block,
        account_extensions: AccountExtensions {
            transfer_fee_amount: extensions.contains(&ExtensionType::TransferFeeConfig),
            transfer_hook_account: extensions.contains(&ExtensionType::TransferHook),
            pausable_account: extensions.contains(&ExtensionType::Pausable),
        },
    })
}
