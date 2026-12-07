//! Pool vault validation: the SPL Token / Token-2022 freeze flag and the
//! vault balance.
//!
//! A mint's freeze authority only says who *can* freeze token accounts. The
//! current restriction lives on each token account, so both pool vaults of a
//! quoted direction must be refreshed independently of the mint and pool. The
//! balance is read because the swap handler never pays out more than the
//! vault holds beyond the pool's owed fee buckets.

use solana_account::Account;
use solana_program_pack::Pack;
use solana_pubkey::Pubkey;
use spl_token_2022::extension::{BaseStateWithExtensions, StateWithExtensions};

use crate::{coffer_venue::mint::AccountExtensions, trading_venue::error::TradingVenueError};

/// What a quote needs from one vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct VaultState {
    pub frozen: bool,
    pub amount: u64,
    /// The mint-paired extensions this account carries.
    pub extensions: AccountExtensions,
}

/// Read a vault after validating its program, mint and authority. Frozen
/// accounts are valid refresh state; the caller disables only directions
/// touching that vault until a later refresh observes it thawed.
pub(super) fn read(
    vault_key: &Pubkey,
    account: &Account,
    token_program: &Pubkey,
    mint: &Pubkey,
    authority: &Pubkey,
) -> Result<VaultState, TradingVenueError> {
    if account.owner != *token_program {
        return Err(TradingVenueError::DeserializationFailed(vault_key.into()));
    }
    let (vault_mint, vault_authority, frozen, amount, extensions) = if *token_program
        == spl_token::ID
    {
        let vault = spl_token::state::Account::unpack(&account.data)
            .map_err(|_| TradingVenueError::DeserializationFailed(vault_key.into()))?;
        (
            vault.mint,
            vault.owner,
            vault.state == spl_token::state::AccountState::Frozen,
            vault.amount,
            AccountExtensions::default(),
        )
    } else if *token_program == spl_token_2022::ID {
        let vault = StateWithExtensions::<spl_token_2022::state::Account>::unpack(&account.data)
            .map_err(|_| TradingVenueError::DeserializationFailed(vault_key.into()))?;
        // Unpacking the base alone does not walk the extension TLV buffer.
        // Reject malformed/truncated entries instead of treating them as a
        // valid, transferable account. ImmutableOwner ATAs remain supported.
        let extensions = vault
            .get_extension_types()
            .map_err(|_| TradingVenueError::DeserializationFailed(vault_key.into()))?;
        (
            vault.base.mint,
            vault.base.owner,
            vault.base.state == spl_token_2022::state::AccountState::Frozen,
            vault.base.amount,
            AccountExtensions::of(&extensions),
        )
    } else {
        return Err(TradingVenueError::UnsupportedVenue(
            "coffer vault uses an unsupported token program".into(),
        ));
    };
    if vault_mint != *mint || vault_authority != *authority {
        return Err(TradingVenueError::DeserializationFailed(vault_key.into()));
    }
    Ok(VaultState {
        frozen,
        amount,
        extensions,
    })
}
