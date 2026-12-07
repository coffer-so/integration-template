//! Policy suite for the Coffer venue against the production v6.1 ELF.
//!
//! Three policies are proven here:
//! 1. a pool with a native pool hook (`hook_program` set at creation) is
//!    excluded from routing entirely, whether or not the protocol admin has
//!    disabled the hook;
//! 2. Token-2022 is supported: plain mints and transfer-fee mints trade with
//!    exact ELF parity (`TradingVenue::quote` is the pool's exchange function
//!    in vault atoms; `CofferVenue::quote_onchain` is the full program
//!    pipeline), while an armed transfer hook, a paused mint or a frozen vault
//!    block exactly the directions touching that token until a later refresh
//!    sees the condition cleared;
//! 3. an account that is not a 2304-byte v6.1 pool owned by the program is
//!    refused.
//!
//! Every pool is written as a raw account (real PDA and bump, pinned
//! decimals, cached vault bumps, real ATA vaults holding the LP balance plus
//! the owed buckets) and every executable claim is settled by running the
//! real `swap` instruction on the committed program binary in LiteSVM, with
//! the Clock sysvar (epoch included) set explicitly.

#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use litesvm::LiteSVM;
use solana_account::Account;
use solana_compute_budget::compute_budget::ComputeBudget;
use solana_instruction::{Instruction, error::InstructionError};
use solana_program::native_token::LAMPORTS_PER_SOL;
use solana_program_pack::Pack;
use solana_pubkey::Pubkey;
use solana_sdk::{signature::Keypair, signer::Signer, transaction::TransactionError};
use solana_sysvar::clock::{self, Clock};
use solana_transaction::Transaction;
use spl_token_2022::{
    error::TokenError,
    extension::{
        BaseStateWithExtensions, BaseStateWithExtensionsMut, ExtensionType, StateWithExtensions,
        StateWithExtensionsMut,
        default_account_state::DefaultAccountState,
        immutable_owner::ImmutableOwner,
        interest_bearing_mint::InterestBearingConfig,
        metadata_pointer::MetadataPointer,
        mint_close_authority::MintCloseAuthority,
        non_transferable::NonTransferable,
        pausable::{PausableAccount, PausableConfig},
        permanent_delegate::PermanentDelegate,
        transfer_fee::{TransferFee, TransferFeeAmount, TransferFeeConfig},
        transfer_hook::{TransferHook, TransferHookAccount},
    },
    state::{Account as Token2022Account, AccountState, Mint as Token2022Mint},
};

use titan_integration_template::{
    account_caching::{AccountCacheError, AccountsCache},
    coffer::{
        errors::ErrorCode,
        state::{CofferPool, hook_flags},
        swap::{EpochTransferFee, SwapEnv, SwapOutcome, apply_swap, quote_exact_in},
    },
    coffer_venue::{
        COFFER_PROGRAM_ID, CofferVenue,
        instruction::{INITIALIZE_POOL_DISCRIMINATOR, SwapAccounts, swap_instruction},
        mint::MintBlock,
        parse_pool_creations,
    },
    trading_venue::{
        FromAccount, QuoteRequest, QuoteResult, SwapType, TradingVenue,
        error::{ErrorInfo, TradingVenueError},
        protocol::PoolProtocol,
        token_info::TokenInfo,
        venue_creation::{ParsedInstruction, PoolCreation},
    },
};

/// The production Coffer bytecode (byte-identical to mainnet).
const PROGRAM_SO: &str = "programs/8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu.so";
const PROGRAM_SHA256: &str = "b6c3af1338bf80a6b3a58d7fdfb81654b8e17d16344edc88bbac2f94c5f9cb13";

const NOW: i64 = 1_800_000_000;
const EPOCH: u64 = 700;
const PERIOD: u32 = 3_600;
const POOL_ID: u64 = 7;
/// First seed of the hook caller PDA (`coffer_hook_interface::HOOK_CALLER_SEED`).
const HOOK_CALLER_SEED: &[u8] = b"coffer_hook_caller";

/// Error the runtime reports when a Token-2022 transfer hook CPI names a
/// program that is not among the transaction's accounts.
const ARMED_HOOK_REVERT: InstructionError = InstructionError::MissingAccount;

// ---------------------------------------------------------------------------
// Account cache over a snapshot of LiteSVM accounts
// ---------------------------------------------------------------------------

struct Snapshot(HashMap<Pubkey, Account>);

#[async_trait]
impl AccountsCache for Snapshot {
    async fn get_account(&self, key: &Pubkey) -> Result<Option<Account>, AccountCacheError> {
        Ok(self.0.get(key).cloned())
    }

    async fn get_accounts(
        &self,
        keys: &[Pubkey],
    ) -> Result<Vec<Option<Account>>, AccountCacheError> {
        Ok(keys.iter().map(|key| self.0.get(key).cloned()).collect())
    }
}

/// A cache whose batch answer is shorter than the request.
struct ShortCache;

#[async_trait]
impl AccountsCache for ShortCache {
    async fn get_account(&self, _key: &Pubkey) -> Result<Option<Account>, AccountCacheError> {
        Ok(None)
    }

    async fn get_accounts(
        &self,
        keys: &[Pubkey],
    ) -> Result<Vec<Option<Account>>, AccountCacheError> {
        Ok(vec![None; keys.len().saturating_sub(1)])
    }
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

// ---------------------------------------------------------------------------
// Specs
// ---------------------------------------------------------------------------

/// One entry of a Token-2022 transfer-fee schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FeeTier {
    epoch: u64,
    bps: u16,
    maximum_fee: u64,
}

impl FeeTier {
    fn pod(self) -> TransferFee {
        TransferFee {
            epoch: self.epoch.into(),
            maximum_fee: self.maximum_fee.into(),
            transfer_fee_basis_points: self.bps.into(),
        }
    }
}

/// The mint of one pool slot.
#[derive(Clone, Copy, Debug, Default)]
struct MintSpec {
    token_2022: bool,
    /// Live decimals of the mint account.
    decimals: u8,
    /// The fixture user is the freeze authority.
    freezable: bool,
    /// `(older, newer)` schedule of a `TransferFeeConfig` extension.
    transfer_fee: Option<(FeeTier, FeeTier)>,
    /// `Some(None)`: extension present, no program (unarmed).
    transfer_hook: Option<Option<Pubkey>>,
    /// `Some(paused)`.
    pausable: Option<bool>,
    non_transferable: bool,
    close_authority: bool,
    permanent_delegate: bool,
    /// `MetadataPointer` plus an inline `TokenMetadata` entry.
    metadata: bool,
    interest_bearing: bool,
    /// `DefaultAccountState = Initialized`.
    default_state: bool,
    /// Token-2022 holding accounts without `ImmutableOwner`.
    bare_accounts: bool,
}

impl MintSpec {
    fn extensions(&self) -> Vec<ExtensionType> {
        let mut out = Vec::new();
        if self.transfer_fee.is_some() {
            out.push(ExtensionType::TransferFeeConfig);
        }
        if self.transfer_hook.is_some() {
            out.push(ExtensionType::TransferHook);
        }
        if self.pausable.is_some() {
            out.push(ExtensionType::Pausable);
        }
        if self.non_transferable {
            out.push(ExtensionType::NonTransferable);
        }
        if self.close_authority {
            out.push(ExtensionType::MintCloseAuthority);
        }
        if self.permanent_delegate {
            out.push(ExtensionType::PermanentDelegate);
        }
        if self.metadata {
            out.push(ExtensionType::MetadataPointer);
        }
        if self.interest_bearing {
            out.push(ExtensionType::InterestBearingConfig);
        }
        if self.default_state {
            out.push(ExtensionType::DefaultAccountState);
        }
        out
    }

    /// Extensions a holding account of this mint needs for `transfer_checked`.
    fn account_extensions(&self) -> Vec<ExtensionType> {
        let mut out = Vec::new();
        if !self.bare_accounts {
            out.push(ExtensionType::ImmutableOwner);
        }
        if self.transfer_fee.is_some() {
            out.push(ExtensionType::TransferFeeAmount);
        }
        if self.transfer_hook.is_some() {
            out.push(ExtensionType::TransferHookAccount);
        }
        if self.pausable.is_some() {
            out.push(ExtensionType::PausableAccount);
        }
        out
    }
}

/// One pool slot: mint, pinned decimals, curve row and fee buckets.
#[derive(Clone, Copy, Debug)]
struct TokenSpec {
    mint: MintSpec,
    /// `token_decimals[i]`; defaults to the live decimals.
    pinned_decimals: Option<u8>,
    weight: u64,
    virtual_balance: u64,
    actual_balance: u64,
    /// `(protocol, creator, surge)` owed buckets held in the vault.
    owed: (u64, u64, u64),
    max_selloff_pct: u16,
    /// A paired account extension the pool VAULT is built without.
    vault_omits: Option<ExtensionType>,
}

impl TokenSpec {
    fn spl(decimals: u8, weight: u64, virtual_balance: u64, actual_balance: u64) -> Self {
        Self {
            mint: MintSpec {
                decimals,
                ..MintSpec::default()
            },
            pinned_decimals: None,
            weight,
            virtual_balance,
            actual_balance,
            owed: (0, 0, 0),
            max_selloff_pct: 0,
            vault_omits: None,
        }
    }

    fn t22(decimals: u8, weight: u64, virtual_balance: u64, actual_balance: u64) -> Self {
        let mut spec = Self::spl(decimals, weight, virtual_balance, actual_balance);
        spec.mint.token_2022 = true;
        spec
    }

    /// A flat fee in every epoch.
    fn fee(mut self, bps: u16, maximum_fee: u64) -> Self {
        let tier = FeeTier {
            epoch: 0,
            bps,
            maximum_fee,
        };
        self.mint.transfer_fee = Some((tier, tier));
        self
    }

    fn fee_schedule(mut self, older: FeeTier, newer: FeeTier) -> Self {
        self.mint.transfer_fee = Some((older, newer));
        self
    }

    fn hook(mut self, program: Option<Pubkey>) -> Self {
        self.mint.transfer_hook = Some(program);
        self
    }

    fn pausable(mut self, paused: bool) -> Self {
        self.mint.pausable = Some(paused);
        self
    }

    fn non_transferable(mut self) -> Self {
        self.mint.non_transferable = true;
        self
    }

    fn close_authority(mut self) -> Self {
        self.mint.close_authority = true;
        self
    }

    fn permanent_delegate(mut self) -> Self {
        self.mint.permanent_delegate = true;
        self
    }

    fn metadata(mut self) -> Self {
        self.mint.metadata = true;
        self
    }

    fn interest_bearing(mut self) -> Self {
        self.mint.interest_bearing = true;
        self
    }

    fn default_state(mut self) -> Self {
        self.mint.default_state = true;
        self
    }

    fn bare_accounts(mut self) -> Self {
        self.mint.bare_accounts = true;
        self
    }

    fn freezable(mut self) -> Self {
        self.mint.freezable = true;
        self
    }

    fn pinned(mut self, decimals: u8) -> Self {
        self.pinned_decimals = Some(decimals);
        self
    }

    fn cap(mut self, pct: u16) -> Self {
        self.max_selloff_pct = pct;
        self
    }

    fn vault_without(mut self, extension: ExtensionType) -> Self {
        self.vault_omits = Some(extension);
        self
    }

    fn owed(mut self, protocol: u64, creator: u64, surge: u64) -> Self {
        self.owed = (protocol, creator, surge);
        self
    }

    fn program(&self) -> Pubkey {
        if self.mint.token_2022 {
            spl_token_2022::ID
        } else {
            spl_token::ID
        }
    }
}

/// Native pool hook configuration written onto a pool.
#[derive(Clone, Copy, Debug)]
struct HookSpec {
    flags: u16,
    disabled: bool,
    fee_min: u32,
    fee_max: u32,
    accounts_len: u8,
}

impl HookSpec {
    fn new(flags: u16) -> Self {
        let dynamic = flags & hook_flags::DYNAMIC_FEE != 0;
        Self {
            flags,
            disabled: false,
            fee_min: if dynamic { 1_000 } else { 0 },
            fee_max: if dynamic { 50_000 } else { 0 },
            accounts_len: 3,
        }
    }

    fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    fn apply(&self, pool: &mut CofferPool, program: Pubkey) {
        pool.hook_program = program;
        pool.hook_flags = self.flags;
        pool.hook_disabled = u8::from(self.disabled);
        pool.hook_fee_min = self.fee_min;
        pool.hook_fee_max = self.fee_max;
        pool.hook_max_cu = 50_000;
        pool.hook_accounts_len = self.accounts_len;
        pool.hook_caller_bump =
            Pubkey::find_program_address(&[HOOK_CALLER_SEED, program.as_ref()], &COFFER_PROGRAM_ID)
                .1;
    }
}

// ---------------------------------------------------------------------------
// Raw account builders
// ---------------------------------------------------------------------------

fn some_key() -> Pubkey {
    Pubkey::new_unique()
}

fn mint_account(spec: &MintSpec, mint_key: &Pubkey, freeze_authority: Option<Pubkey>) -> Account {
    if !spec.token_2022 {
        let mut account = Account::new(
            LAMPORTS_PER_SOL,
            spl_token::state::Mint::LEN,
            &spl_token::ID,
        );
        spl_token::state::Mint {
            mint_authority: Some(some_key()).into(),
            supply: u64::MAX / 2,
            decimals: spec.decimals,
            is_initialized: true,
            freeze_authority: freeze_authority.into(),
        }
        .pack_into_slice(&mut account.data);
        return account;
    }
    let base = Token2022Mint {
        mint_authority: Some(some_key()).into(),
        supply: u64::MAX / 2,
        decimals: spec.decimals,
        is_initialized: true,
        freeze_authority: freeze_authority.into(),
    };
    let types = spec.extensions();
    let mut data = if types.is_empty() {
        let mut data = vec![0u8; Token2022Mint::LEN];
        base.pack_into_slice(&mut data);
        data
    } else {
        let len = ExtensionType::try_calculate_account_len::<Token2022Mint>(&types).unwrap();
        let mut data = vec![0u8; len];
        let mut state =
            StateWithExtensionsMut::<Token2022Mint>::unpack_uninitialized(&mut data).unwrap();
        if let Some((older, newer)) = spec.transfer_fee {
            let config = state.init_extension::<TransferFeeConfig>(true).unwrap();
            config.transfer_fee_config_authority = Some(some_key()).try_into().unwrap();
            config.withdraw_withheld_authority = Some(some_key()).try_into().unwrap();
            config.withheld_amount = 0.into();
            config.older_transfer_fee = older.pod();
            config.newer_transfer_fee = newer.pod();
        }
        if let Some(program_id) = spec.transfer_hook {
            let hook = state.init_extension::<TransferHook>(true).unwrap();
            hook.authority = Some(some_key()).try_into().unwrap();
            hook.program_id = program_id.try_into().unwrap();
        }
        if let Some(paused) = spec.pausable {
            let pausable = state.init_extension::<PausableConfig>(true).unwrap();
            pausable.authority = Some(some_key()).try_into().unwrap();
            pausable.paused = paused.into();
        }
        if spec.non_transferable {
            state.init_extension::<NonTransferable>(true).unwrap();
        }
        if spec.close_authority {
            state
                .init_extension::<MintCloseAuthority>(true)
                .unwrap()
                .close_authority = Some(some_key()).try_into().unwrap();
        }
        if spec.permanent_delegate {
            state
                .init_extension::<PermanentDelegate>(true)
                .unwrap()
                .delegate = Some(some_key()).try_into().unwrap();
        }
        if spec.metadata {
            let pointer = state.init_extension::<MetadataPointer>(true).unwrap();
            pointer.authority = Some(some_key()).try_into().unwrap();
            pointer.metadata_address = Some(*mint_key).try_into().unwrap();
        }
        if spec.interest_bearing {
            let config = state.init_extension::<InterestBearingConfig>(true).unwrap();
            config.rate_authority = Some(some_key()).try_into().unwrap();
            config.initialization_timestamp = (NOW - 10_000).into();
            config.pre_update_average_rate = 500i16.into();
            config.last_update_timestamp = (NOW - 5_000).into();
            config.current_rate = 700i16.into();
        }
        if spec.default_state {
            state
                .init_extension::<DefaultAccountState>(true)
                .unwrap()
                .state = AccountState::Initialized as u8;
        }
        state.base = base;
        state.pack_base();
        state.init_account_type().unwrap();
        data
    };
    if spec.metadata {
        append_token_metadata(&mut data, mint_key);
    }
    Account {
        lamports: LAMPORTS_PER_SOL,
        data,
        owner: spl_token_2022::ID,
        executable: false,
        rent_epoch: 0,
    }
}

/// Append a `TokenMetadata` TLV entry: update authority, mint, three Borsh
/// strings and an empty additional-metadata vector.
fn append_token_metadata(data: &mut Vec<u8>, mint_key: &Pubkey) {
    let mut body = Vec::new();
    body.extend_from_slice(some_key().as_ref());
    body.extend_from_slice(mint_key.as_ref());
    for text in ["Policy Token", "POL", "https://example.org/pol.json"] {
        body.extend_from_slice(&(text.len() as u32).to_le_bytes());
        body.extend_from_slice(text.as_bytes());
    }
    body.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&u16::from(ExtensionType::TokenMetadata).to_le_bytes());
    data.extend_from_slice(&(body.len() as u16).to_le_bytes());
    data.extend_from_slice(&body);
}

fn token_account(
    spec: &MintSpec,
    mint: Pubkey,
    owner: Pubkey,
    amount: u64,
    omit: Option<ExtensionType>,
) -> Account {
    if !spec.token_2022 {
        let mut account = Account::new(
            LAMPORTS_PER_SOL,
            spl_token::state::Account::LEN,
            &spl_token::ID,
        );
        spl_token::state::Account {
            mint,
            owner,
            amount,
            state: spl_token::state::AccountState::Initialized,
            ..Default::default()
        }
        .pack_into_slice(&mut account.data);
        return account;
    }
    let base = Token2022Account {
        mint,
        owner,
        amount,
        state: AccountState::Initialized,
        ..Default::default()
    };
    let mut types = spec.account_extensions();
    types.retain(|t| Some(*t) != omit);
    let data = if types.is_empty() {
        let mut data = vec![0u8; Token2022Account::LEN];
        base.pack_into_slice(&mut data);
        data
    } else {
        let len = ExtensionType::try_calculate_account_len::<Token2022Account>(&types).unwrap();
        let mut data = vec![0u8; len];
        let mut state =
            StateWithExtensionsMut::<Token2022Account>::unpack_uninitialized(&mut data).unwrap();
        for extension in &types {
            match extension {
                ExtensionType::ImmutableOwner => {
                    state.init_extension::<ImmutableOwner>(true).unwrap();
                }
                ExtensionType::TransferFeeAmount => {
                    state
                        .init_extension::<TransferFeeAmount>(true)
                        .unwrap()
                        .withheld_amount = 0.into();
                }
                ExtensionType::TransferHookAccount => {
                    state
                        .init_extension::<TransferHookAccount>(true)
                        .unwrap()
                        .transferring = false.into();
                }
                ExtensionType::PausableAccount => {
                    state.init_extension::<PausableAccount>(true).unwrap();
                }
                other => unreachable!("{other:?}"),
            }
        }
        state.base = base;
        state.pack_base();
        state.init_account_type().unwrap();
        data
    };
    Account {
        lamports: LAMPORTS_PER_SOL,
        data,
        owner: spl_token_2022::ID,
        executable: false,
        rent_epoch: 0,
    }
}

/// Amount, withheld transfer fee and freeze flag of a token account under
/// either program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TokenView {
    amount: u64,
    withheld: u64,
    frozen: bool,
}

fn token_view(account: &Account) -> TokenView {
    let state = StateWithExtensions::<Token2022Account>::unpack(&account.data).unwrap();
    TokenView {
        amount: state.base.amount,
        withheld: state
            .get_extension::<TransferFeeAmount>()
            .map(|fee| u64::from(fee.withheld_amount))
            .unwrap_or(0),
        frozen: state.base.state == AccountState::Frozen,
    }
}

/// The fee SPL withholds from `amount` for a mint described by `info`.
fn router_fee(info: &TokenInfo, amount: u64) -> u64 {
    TransferFee {
        epoch: 0.into(),
        maximum_fee: info.maximum_fee.unwrap_or(0).into(),
        transfer_fee_basis_points: info.transfer_fee.unwrap_or(0).into(),
    }
    .calculate_fee(amount)
    .unwrap()
}

/// `QuoteResult` projected onto comparable fields (the price bit-exactly).
fn quote_key(q: &QuoteResult) -> (Pubkey, Pubkey, u64, u64, bool, u64) {
    (
        q.input_mint,
        q.output_mint,
        q.amount,
        q.expected_output,
        q.not_enough_liquidity,
        q.price.to_bits(),
    )
}

macro_rules! assert_same_quote {
    ($a:expr, $b:expr $(, $arg:tt)*) => {
        assert_eq!(quote_key(&$a), quote_key(&$b) $(, $arg)*)
    };
}

fn custom(code: u32) -> TransactionError {
    TransactionError::InstructionError(0, InstructionError::Custom(code))
}

fn program_error(code: ErrorCode) -> TransactionError {
    custom(code.code())
}

fn is_amm_error(result: &Result<QuoteResult, TradingVenueError>, name: &str) -> bool {
    matches!(
        result,
        Err(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(s))) if *s == name
    )
}

/// Log-spaced sizes in `[lo, hi]` plus both ends.
fn grid(lo: u64, hi: u64, n: usize) -> Vec<u64> {
    let mut out: Vec<u64> = (0..n)
        .map(|k| {
            let t = k as f64 / (n - 1) as f64;
            ((lo as f64).ln() + t * ((hi as f64).ln() - (lo as f64).ln())).exp() as u64
        })
        .map(|x| x.clamp(lo, hi))
        .collect();
    out.push(lo);
    out.push(hi);
    out.sort_unstable();
    out.dedup();
    out
}

fn sha256_hex(path: &str) -> String {
    let bytes = std::fs::read(path).unwrap();
    solana_program::hash::hash(&bytes)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

struct Fixture {
    svm: LiteSVM,
    user: Keypair,
    pool_key: Pubkey,
    specs: Vec<TokenSpec>,
    mints: Vec<Pubkey>,
    venue: CofferVenue,
    /// Logs of the last failed transaction, for diagnostics.
    last_logs: Vec<String>,
}

impl Fixture {
    /// A hook-free pool with the given slots, written to a fresh LiteSVM and
    /// refreshed into a venue.
    fn new(swap_fee_rate: u32, specs: &[TokenSpec]) -> Self {
        let mut fx = Self::build(swap_fee_rate, specs);
        fx.refreshed();
        fx
    }

    fn build(swap_fee_rate: u32, specs: &[TokenSpec]) -> Self {
        assert!(Path::new(PROGRAM_SO).exists(), "missing {PROGRAM_SO}");
        let mut svm = LiteSVM::new()
            .with_compute_budget(ComputeBudget {
                compute_unit_limit: 1_400_000,
                ..ComputeBudget::new_with_defaults(true)
            })
            .with_blockhash_check(false)
            .with_sigverify(false)
            .with_transaction_history(0);
        svm.add_program_from_file(COFFER_PROGRAM_ID, PROGRAM_SO)
            .unwrap();
        let user = Keypair::new();
        svm.set_account(
            user.pubkey(),
            Account {
                lamports: 10_000 * LAMPORTS_PER_SOL,
                data: vec![],
                owner: solana_sdk_ids::system_program::id(),
                executable: false,
                rent_epoch: 0,
            },
        )
        .unwrap();

        let config = some_key();
        let (pool_key, bump) =
            CofferPool::derive_pool_address(&config, POOL_ID, &COFFER_PROGRAM_ID);
        let mut pool = CofferPool {
            config,
            bump,
            token_count: specs.len() as u8,
            pool_id: POOL_ID,
            swap_fee_rate,
            protocol_fee_rate: 2_000,
            created_at: NOW - 1_000,
            pool_admin: some_key(),
            creator_fee_bps: 1_000,
            ..Default::default()
        };
        let mut mints = Vec::new();
        for (i, spec) in specs.iter().enumerate() {
            let mint = some_key();
            let slot = &mut pool.tokens[i];
            slot.config.mint = mint;
            slot.config.token_program = spec.program();
            slot.config.normalized_weight = spec.weight;
            slot.config.max_selloff_pct = spec.max_selloff_pct;
            slot.config.max_selloff_period_length =
                if spec.max_selloff_pct > 0 { PERIOD } else { 0 };
            slot.dynamics.virtual_balance = spec.virtual_balance;
            slot.dynamics.actual_balance = spec.actual_balance;
            slot.dynamics.protocol_fees_owed = spec.owed.0;
            slot.dynamics.window_start_timestamp = NOW - 1_000;
            pool.creator_fees_owed[i] = spec.owed.1;
            pool.surge_fees_owed[i] = spec.owed.2;
            pool.token_decimals[i] = spec.pinned_decimals.unwrap_or(spec.mint.decimals);
            mints.push(mint);
        }
        pool.cache_vault_bumps(&pool_key);

        for (i, spec) in specs.iter().enumerate() {
            let freeze_authority = spec.mint.freezable.then(|| user.pubkey());
            svm.set_account(
                mints[i],
                mint_account(&spec.mint, &mints[i], freeze_authority),
            )
            .unwrap();
            let vault = CofferPool::derive_vault(&pool_key, &mints[i], &spec.program());
            let held = spec.actual_balance + spec.owed.0 + spec.owed.1 + spec.owed.2;
            svm.set_account(
                vault,
                token_account(&spec.mint, mints[i], pool_key, held, spec.vault_omits),
            )
            .unwrap();
            let user_ata = CofferPool::derive_vault(&user.pubkey(), &mints[i], &spec.program());
            svm.set_account(
                user_ata,
                token_account(&spec.mint, mints[i], user.pubkey(), u64::MAX / 4, None),
            )
            .unwrap();
        }
        let mut pool_account = Account::new(LAMPORTS_PER_SOL, CofferPool::LEN, &COFFER_PROGRAM_ID);
        pool_account.data = pool.to_account_data();
        svm.set_account(pool_key, pool_account.clone()).unwrap();

        let venue = CofferVenue::from_account(&pool_key, &pool_account).unwrap();
        let mut fx = Self {
            svm,
            user,
            pool_key,
            specs: specs.to_vec(),
            mints,
            venue,
            last_logs: Vec::new(),
        };
        fx.set_clock(NOW, EPOCH);
        fx
    }

    fn set_clock(&mut self, unix_timestamp: i64, epoch: u64) {
        self.svm.set_sysvar::<Clock>(&Clock {
            slot: 1_000_000 + epoch * 432_000,
            epoch_start_timestamp: unix_timestamp - 100,
            epoch,
            leader_schedule_epoch: epoch + 1,
            unix_timestamp,
        });
    }

    fn now(&self) -> i64 {
        self.svm.get_sysvar::<Clock>().unix_timestamp
    }

    fn snapshot(&self) -> Snapshot {
        let keys = self.venue.get_required_pubkeys_for_update().unwrap();
        Snapshot(
            keys.iter()
                .filter_map(|key| self.svm.get_account(key).map(|account| (*key, account)))
                .collect(),
        )
    }

    fn refresh_with(&mut self, cache: &dyn AccountsCache) -> Result<(), TradingVenueError> {
        block_on(self.venue.update_state(cache))
    }

    fn refresh(&mut self) -> Result<(), TradingVenueError> {
        let cache = self.snapshot();
        self.refresh_with(&cache)
    }

    fn refreshed(&mut self) {
        self.refresh().unwrap();
        assert!(self.venue.initialized());
        assert_eq!(self.venue.now(), self.now());
        assert_eq!(self.venue.epoch(), self.svm.get_sysvar::<Clock>().epoch);
    }

    fn pool_account(&self) -> Account {
        self.svm.get_account(&self.pool_key).unwrap()
    }

    fn pool(&self) -> CofferPool {
        CofferPool::from_account_data(&self.pool_account().data).unwrap()
    }

    /// Rewrite the on-chain pool account (no refresh).
    fn patch_pool(&mut self, patch: impl FnOnce(&mut CofferPool)) {
        let mut pool = self.pool();
        patch(&mut pool);
        let mut account = self.pool_account();
        account.data = pool.to_account_data();
        self.svm.set_account(self.pool_key, account).unwrap();
    }

    /// Edit the raw data of mint `i` (no refresh).
    fn patch_mint(&mut self, i: usize, patch: impl FnOnce(&mut Vec<u8>)) {
        let mut account = self.svm.get_account(&self.mints[i]).unwrap();
        patch(&mut account.data);
        self.svm.set_account(self.mints[i], account).unwrap();
    }

    fn vault(&self, i: usize) -> Pubkey {
        CofferPool::derive_vault(&self.pool_key, &self.mints[i], &self.specs[i].program())
    }

    fn user_ata(&self, i: usize) -> Pubkey {
        CofferPool::derive_vault(
            &self.user.pubkey(),
            &self.mints[i],
            &self.specs[i].program(),
        )
    }

    fn view(&self, key: &Pubkey) -> TokenView {
        token_view(&self.svm.get_account(key).unwrap())
    }

    fn request(&self, i: usize, j: usize, amount: u64) -> QuoteRequest {
        QuoteRequest {
            input_mint: self.mints[i],
            output_mint: self.mints[j],
            amount,
            swap_type: SwapType::ExactIn,
            toxicity_score: None,
        }
    }

    fn quote(&self, i: usize, j: usize, amount: u64) -> Result<QuoteResult, TradingVenueError> {
        self.venue.quote(self.request(i, j, amount))
    }

    /// The `swap` instruction from the ten fixed accounts, built without the
    /// venue (so it exists for pools the venue refuses).
    fn swap_ix(&self, i: usize, j: usize, amount: u64) -> Instruction {
        swap_instruction(
            COFFER_PROGRAM_ID,
            &SwapAccounts {
                pool: self.pool_key,
                token_mint_in: self.mints[i],
                token_mint_out: self.mints[j],
                user_token_account_in: self.user_ata(i),
                user_token_account_out: self.user_ata(j),
                vault_in: self.vault(i),
                vault_out: self.vault(j),
                user: self.user.pubkey(),
                token_program_in: self.specs[i].program(),
                token_program_out: self.specs[j].program(),
            },
            amount,
            0,
            i as u8,
            j as u8,
        )
    }

    fn send(&mut self, ix: Instruction) -> Result<(), TransactionError> {
        let tx = Transaction::new_signed_with_payer(
            &[ix],
            Some(&self.user.pubkey()),
            &[&self.user],
            self.svm.latest_blockhash(),
        );
        match self.svm.send_transaction(tx) {
            Ok(_) => Ok(()),
            Err(failed) => {
                self.last_logs = failed.meta.logs;
                Err(failed.err)
            }
        }
    }

    /// Execute `ix` and return what the user's output account gained.
    fn execute(&mut self, ix: Instruction, j: usize) -> Result<u64, TransactionError> {
        let before = self.view(&self.user_ata(j)).amount;
        self.send(ix)?;
        Ok(self.view(&self.user_ata(j)).amount - before)
    }

    /// Swap through the hand-built instruction.
    fn swap(&mut self, i: usize, j: usize, amount: u64) -> Result<u64, TransactionError> {
        let ix = self.swap_ix(i, j, amount);
        self.execute(ix, j)
    }

    /// Swap through the venue's instruction, which must equal the hand-built one.
    fn swap_via_venue(&mut self, i: usize, j: usize, amount: u64) -> Result<u64, TransactionError> {
        let ix = self
            .venue
            .generate_swap_instruction(self.request(i, j, amount), self.user.pubkey())
            .unwrap();
        assert_eq!(ix, self.swap_ix(i, j, amount));
        self.execute(ix, j)
    }

    fn assert_pool_unchanged(&self, before: &[u8]) {
        assert_eq!(
            self.pool_account().data,
            before,
            "a failed swap must not commit pool state"
        );
    }

    /// Full parity for one swap of `sent` atoms from the user's account:
    /// payout, withheld fees, every touched token account, the post-swap pool
    /// bytes, and the router-side composition identity
    /// `received == quote(sent - fee_in).expected_output - fee_out(..)`.
    fn check_swap(&mut self, i: usize, j: usize, sent: u64) -> SwapOutcome {
        let pool_before = self.pool();
        let outcome = self
            .venue
            .quote_onchain(i as u8, j as u8, sent, 0)
            .unwrap_or_else(|e| panic!("{i}->{j} {sent}: quote_onchain failed with {e}"));

        let info_in = self.venue.get_token_info()[i];
        let info_out = self.venue.get_token_info()[j];
        let fee_in = router_fee(&info_in, sent);
        assert_eq!(fee_in, outcome.transfer_fee_in);
        let pool_quote = self.quote(i, j, sent - fee_in).unwrap();
        assert!(
            !pool_quote.not_enough_liquidity,
            "{i}->{j} {sent}: unexpected partial fill {pool_quote:?}"
        );
        assert_eq!(pool_quote.amount, outcome.amount_in_net);
        assert_eq!(pool_quote.expected_output, outcome.amount_out_user);
        let fee_out = router_fee(&info_out, pool_quote.expected_output);
        assert_eq!(fee_out, outcome.transfer_fee_out);
        assert_eq!(
            outcome.amount_out_received,
            pool_quote.expected_output - fee_out
        );

        let mut predicted = pool_before;
        apply_swap(&mut predicted, i as u8, j as u8, &outcome).unwrap();
        let (user_in, user_out, vault_in, vault_out) = (
            self.user_ata(i),
            self.user_ata(j),
            self.vault(i),
            self.vault(j),
        );
        let before = [user_in, user_out, vault_in, vault_out].map(|k| self.view(&k));

        let received = self.swap_via_venue(i, j, sent).unwrap_or_else(|e| {
            panic!(
                "{i}->{j} {sent}: program failed with {e:?}\n{}",
                self.last_logs.join("\n")
            )
        });
        assert_eq!(received, outcome.amount_out_received, "{i}->{j} {sent}");
        assert_eq!(self.pool(), predicted, "{i}->{j} {sent}: post-swap pool");
        let after = [user_in, user_out, vault_in, vault_out].map(|k| self.view(&k));
        assert_eq!(after[0].amount, before[0].amount - sent);
        assert_eq!(after[0].withheld, before[0].withheld);
        assert_eq!(after[1].amount, before[1].amount + received);
        assert_eq!(
            after[1].withheld,
            before[1].withheld + outcome.transfer_fee_out
        );
        assert_eq!(after[2].amount, before[2].amount + outcome.amount_in_net);
        assert_eq!(
            after[2].withheld,
            before[2].withheld + outcome.transfer_fee_in
        );
        assert_eq!(after[3].amount, before[3].amount - outcome.amount_out_user);
        assert_eq!(after[3].withheld, before[3].withheld);
        self.refreshed();
        outcome
    }

    /// Both directions of a pair trade with exact parity on a size grid.
    fn check_pair(&mut self, i: usize, j: usize, lo: u64, hi: u64, n: usize) {
        for amount in grid(lo, hi, n) {
            self.check_swap(i, j, amount);
            self.check_swap(j, i, amount);
        }
    }

    /// Every quote of `i -> j` fails with the given static error context.
    fn assert_blocked(&self, i: usize, j: usize, name: &str) {
        for amount in [0, 1_000_000, u64::MAX] {
            let quote = self.quote(i, j, amount);
            assert!(is_amm_error(&quote, name), "{i}->{j} {amount}: {quote:?}");
        }
        assert!(self.venue.bounds(i as u8, j as u8).is_err());
    }

    /// `SwapEnv` of a direction from the live accounts, for the raw port when
    /// the venue itself refuses the pool.
    fn env(&self, i: usize, j: usize) -> SwapEnv {
        let fee = |k: usize| match self.specs[k].mint.transfer_fee {
            Some((older, newer)) => {
                let epoch = self.svm.get_sysvar::<Clock>().epoch;
                let tier = if epoch >= newer.epoch { newer } else { older };
                EpochTransferFee {
                    basis_points: tier.bps,
                    maximum_fee: tier.maximum_fee,
                }
            }
            None => EpochTransferFee::NONE,
        };
        SwapEnv {
            decimals_in: self.specs[i].mint.decimals,
            decimals_out: self.specs[j].mint.decimals,
            transfer_fee_in: fee(i),
            transfer_fee_out: fee(j),
            vault_out_amount: self.view(&self.vault(j)).amount,
            now: self.now(),
        }
    }

    fn raw_quote(&self, i: usize, j: usize, amount: u64) -> Result<SwapOutcome, ErrorCode> {
        quote_exact_in(&self.pool(), amount, 0, i as u8, j as u8, &self.env(i, j))
    }

    fn set_vault_frozen(&mut self, i: usize, frozen: bool) {
        let key = self.vault(i);
        let mut account = self.svm.get_account(&key).unwrap();
        let mut state =
            StateWithExtensionsMut::<Token2022Account>::unpack(&mut account.data).unwrap();
        state.base.state = if frozen {
            AccountState::Frozen
        } else {
            AccountState::Initialized
        };
        state.pack_base();
        self.svm.set_account(key, account).unwrap();
    }
}

fn two_plain_tokens() -> [TokenSpec; 2] {
    [
        TokenSpec::spl(6, 5_000, 10_000_000_000_000, 5_000_000_000_000),
        TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
    ]
}

// ---------------------------------------------------------------------------
// Pin
// ---------------------------------------------------------------------------

#[test]
fn program_binary_is_the_pinned_production_build() {
    assert_eq!(sha256_hex(PROGRAM_SO), PROGRAM_SHA256);
}

// ---------------------------------------------------------------------------
// A. Native pool hooks
// ---------------------------------------------------------------------------

const HOOK_COMBINATIONS: [u16; 5] = [
    hook_flags::BEFORE_SWAP,
    hook_flags::AFTER_SWAP,
    hook_flags::BEFORE_SWAP | hook_flags::DYNAMIC_FEE,
    hook_flags::BEFORE_SWAP | hook_flags::AFTER_SWAP | hook_flags::PAUSE_WHEN_DISABLED,
    hook_flags::BEFORE_SWAP
        | hook_flags::AFTER_SWAP
        | hook_flags::DYNAMIC_FEE
        | hook_flags::PAUSE_WHEN_DISABLED,
];

/// An active hook: the venue refuses the pool at every entry point, and a
/// swap built from the ten fixed accounts reverts with `HookAccountsInvalid`,
/// the code the port returns for the same pool.
#[test]
fn active_hook_excludes_the_pool_and_reverts_without_the_slice() {
    for flags in HOOK_COMBINATIONS {
        let mut fx = Fixture::new(3_000, &two_plain_tokens());
        let spot = fx.quote(0, 1, 1_000_000).unwrap();
        let hook_program = some_key();
        fx.patch_pool(|pool| HookSpec::new(flags).apply(pool, hook_program));
        let pool = fx.pool();
        assert!(pool.has_hook() && pool.hook_active());

        // from_account
        let built = CofferVenue::from_account(&fx.pool_key, &fx.pool_account());
        assert!(
            matches!(built, Err(TradingVenueError::UnsupportedVenue(_))),
            "flags {flags:#06x}: {:?}",
            built.err()
        );
        // update_state on a venue built from the hook-free account
        let refreshed = fx.refresh();
        assert!(
            matches!(refreshed, Err(TradingVenueError::UnsupportedVenue(_))),
            "flags {flags:#06x}: {refreshed:?}"
        );
        assert!(!fx.venue.initialized());
        // quote
        assert!(matches!(
            fx.quote(0, 1, 1_000_000),
            Err(TradingVenueError::NotInitialized(_))
        ));

        // on-chain: the plain swap reverts exactly as the port predicts
        let before = fx.pool_account().data;
        let raw = fx.raw_quote(0, 1, 1_000_000).unwrap_err();
        assert_eq!(raw, ErrorCode::HookAccountsInvalid);
        let result = fx.swap(0, 1, 1_000_000);
        assert_eq!(
            result,
            Err(program_error(raw)),
            "flags {flags:#06x}\n{}",
            fx.last_logs.join("\n")
        );
        fx.assert_pool_unchanged(&before);

        // the hook-free twin is unaffected once the hook is gone again
        fx.patch_pool(|pool| {
            pool.hook_program = Pubkey::default();
            pool.hook_flags = 0;
            pool.hook_disabled = 0;
            pool.hook_fee_min = 0;
            pool.hook_fee_max = 0;
            pool.hook_max_cu = 0;
            pool.hook_accounts_len = 0;
            pool.hook_caller_bump = 0;
        });
        fx.refreshed();
        assert_same_quote!(fx.quote(0, 1, 1_000_000).unwrap(), spot);
    }
}

/// A configured but disabled hook: without `PAUSE_WHEN_DISABLED` the plain
/// swap SUCCEEDS on-chain and matches the port exactly, yet the venue keeps
/// refusing the pool; with `PAUSE_WHEN_DISABLED` the program reverts with
/// `HookPaused`, as does the port.
#[test]
fn disabled_hook_trades_onchain_but_stays_excluded() {
    for flags in HOOK_COMBINATIONS {
        let mut fx = Fixture::new(3_000, &two_plain_tokens());
        let hook_program = some_key();
        fx.patch_pool(|pool| HookSpec::new(flags).disabled().apply(pool, hook_program));
        let pool = fx.pool();
        assert!(pool.has_hook() && !pool.hook_active());

        assert!(matches!(
            CofferVenue::from_account(&fx.pool_key, &fx.pool_account()),
            Err(TradingVenueError::UnsupportedVenue(_))
        ));
        assert!(matches!(
            fx.refresh(),
            Err(TradingVenueError::UnsupportedVenue(_))
        ));
        assert!(!fx.venue.initialized());

        let amount = 1_234_567_890u64;
        let before = fx.pool();
        let raw = fx.raw_quote(0, 1, amount);
        if flags & hook_flags::PAUSE_WHEN_DISABLED != 0 {
            assert_eq!(raw.unwrap_err(), ErrorCode::HookPaused);
            assert_eq!(
                fx.swap(0, 1, amount),
                Err(program_error(ErrorCode::HookPaused)),
                "flags {flags:#06x}\n{}",
                fx.last_logs.join("\n")
            );
            fx.assert_pool_unchanged(&before.to_account_data());
        } else {
            let outcome = raw.unwrap();
            let mut predicted = before;
            apply_swap(&mut predicted, 0, 1, &outcome).unwrap();
            let received = fx.swap(0, 1, amount).unwrap_or_else(|e| {
                panic!("flags {flags:#06x}: {e:?}\n{}", fx.last_logs.join("\n"))
            });
            assert_eq!(received, outcome.amount_out_user);
            assert_eq!(fx.pool_account().data, predicted.to_account_data());
        }
    }
}

/// A venue built from a hook-free pool whose account later shows a hook: the
/// refresh fails closed (whatever `hook_disabled` says) until the account is
/// hook-free again.
#[test]
fn hook_appearing_under_a_live_venue_fails_the_refresh_closed() {
    let mut fx = Fixture::new(3_000, &two_plain_tokens());
    let original = fx.quote(0, 1, 5_000_000).unwrap();
    let declared = fx.venue.directions_num();
    let clean = fx.pool();
    for disabled in [false, true] {
        let hook_program = some_key();
        fx.patch_pool(|pool| {
            let mut spec = HookSpec::new(hook_flags::BEFORE_SWAP | hook_flags::AFTER_SWAP);
            spec.disabled = disabled;
            spec.apply(pool, hook_program);
        });
        assert!(matches!(
            fx.refresh(),
            Err(TradingVenueError::UnsupportedVenue(_))
        ));
        assert!(!fx.venue.initialized());
        assert_eq!(
            *fx.venue.pool(),
            clean,
            "a failed refresh publishes nothing"
        );
        assert!(matches!(
            fx.quote(0, 1, 5_000_000),
            Err(TradingVenueError::NotInitialized(_))
        ));
        assert!(matches!(
            fx.quote(0, 1, 0),
            Err(TradingVenueError::NotInitialized(_))
        ));
        assert_eq!(fx.venue.directions_num(), declared);
        fx.patch_pool(|pool| *pool = clean);
        fx.refreshed();
        assert_same_quote!(fx.quote(0, 1, 5_000_000).unwrap(), original);
    }
}

/// `initialize_pool` data for `n` tokens, optionally naming a hook with a
/// slice of `hook_accounts` accounts.
fn initialize_pool_data(n: usize, hook_accounts: Option<u8>) -> Vec<u8> {
    let mut data = INITIALIZE_POOL_DISCRIMINATOR.to_vec();
    for _ in 0..2 {
        data.extend_from_slice(&(n as u32).to_le_bytes());
        for i in 0..n {
            data.extend_from_slice(&(10_000u64 / n as u64 + i as u64).to_le_bytes());
        }
    }
    data.extend_from_slice(&3_000u32.to_le_bytes());
    data.extend_from_slice(&POOL_ID.to_le_bytes());
    for text in ["Coffer LP", "CLP", "https://example.org/lp.json"] {
        data.extend_from_slice(&(text.len() as u32).to_le_bytes());
        data.extend_from_slice(text.as_bytes());
    }
    data.extend_from_slice(&[0u8; 6]);
    match hook_accounts {
        None => data.push(0),
        Some(len) => {
            data.push(1);
            data.extend_from_slice(some_key().as_ref());
            data.extend_from_slice(
                &(hook_flags::BEFORE_SWAP | hook_flags::AFTER_SWAP).to_le_bytes(),
            );
            data.extend_from_slice(&0u32.to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes());
            data.extend_from_slice(&50_000u32.to_le_bytes());
            data.push(len);
        }
    }
    data.extend_from_slice(&0u16.to_le_bytes());
    data
}

fn creation_ix(program_id: Pubkey, data: Vec<u8>, accounts: usize) -> ParsedInstruction {
    ParsedInstruction {
        program_id,
        accounts: (0..accounts).map(|_| some_key()).collect(),
        data,
    }
}

/// Only hook-free creations of the Coffer program are reported, with the pool
/// and its mints in slot order.
#[test]
fn parse_pool_creations_reports_only_hook_free_coffer_pools() {
    let mut instructions = Vec::new();
    let mut expected = Vec::new();
    for n in [2usize, 3, 10] {
        let ix = creation_ix(COFFER_PROGRAM_ID, initialize_pool_data(n, None), 7 + n);
        expected.push(PoolCreation {
            protocol: PoolProtocol::Coffer,
            pool: ix.accounts[1],
            mints: ix.accounts[7..].to_vec(),
        });
        instructions.push(ix);
        for hook_len in [2u8, 12] {
            instructions.push(creation_ix(
                COFFER_PROGRAM_ID,
                initialize_pool_data(n, Some(hook_len)),
                7 + n + hook_len as usize,
            ));
        }
        // Malformed: truncated data, trailing byte, account list off by one.
        let good = initialize_pool_data(n, None);
        instructions.push(creation_ix(
            COFFER_PROGRAM_ID,
            good[..good.len() - 1].to_vec(),
            7 + n,
        ));
        let mut long = good.clone();
        long.push(0);
        instructions.push(creation_ix(COFFER_PROGRAM_ID, long, 7 + n));
        instructions.push(creation_ix(COFFER_PROGRAM_ID, good.clone(), 7 + n + 1));
        // Same bytes under another program.
        instructions.push(creation_ix(some_key(), good, 7 + n));
        instructions.push(creation_ix(spl_token::ID, vec![3, 0, 0, 0], 2));
    }
    assert_eq!(parse_pool_creations(&instructions), expected);
    assert_eq!(parse_pool_creations(&[]), Vec::<PoolCreation>::new());
}

// ---------------------------------------------------------------------------
// B. Token-2022
// ---------------------------------------------------------------------------

/// Plain Token-2022 mints on the input, the output and both sides.
#[test]
fn plain_token_2022_mints_match_the_elf() {
    for (a, b) in [(true, false), (false, true), (true, true)] {
        let make = |t22: bool, decimals, weight, vb, ab| {
            if t22 {
                TokenSpec::t22(decimals, weight, vb, ab)
            } else {
                TokenSpec::spl(decimals, weight, vb, ab)
            }
        };
        let mut fx = Fixture::new(
            3_000,
            &[
                make(a, 6, 4_000, 10_000_000_000_000, 5_000_000_000_000).owed(12_345, 678, 9),
                make(b, 9, 6_000, 25_000_000_000_000, 20_000_000_000_000),
            ],
        );
        let info = fx.venue.get_token_info();
        assert_eq!(info[0].is_token_2022, a);
        assert_eq!(info[1].is_token_2022, b);
        assert_eq!((info[0].decimals, info[1].decimals), (6, 9));
        assert!(
            info.iter()
                .all(|t| t.transfer_fee.is_none() && t.maximum_fee.is_none())
        );
        fx.check_pair(0, 1, 1_000, 200_000_000_000, 5);
    }
}

/// Transfer-fee mints on the input, the output and both sides, with and
/// without the `maximum_fee` cap binding, and with a zero-bps schedule.
#[test]
fn transfer_fee_mints_match_the_elf() {
    struct Case {
        name: &'static str,
        fee_in: Option<(u16, u64)>,
        fee_out: Option<(u16, u64)>,
        /// Index of a sample whose fee must hit the cap, if any.
        capped: Option<(usize, usize)>,
    }
    let cases = [
        Case {
            name: "fee on input",
            fee_in: Some((100, u64::MAX)),
            fee_out: None,
            capped: None,
        },
        Case {
            name: "fee on output, cap binding",
            fee_in: None,
            fee_out: Some((250, 1_000)),
            capped: Some((1, 0)),
        },
        Case {
            name: "fee on both",
            fee_in: Some((500, u64::MAX)),
            fee_out: Some((75, u64::MAX)),
            capped: None,
        },
        Case {
            name: "fee on both, input cap binding",
            fee_in: Some((1_000, 50_000)),
            fee_out: Some((30, 5)),
            capped: Some((0, 0)),
        },
        Case {
            name: "zero bps on both",
            fee_in: Some((0, 0)),
            fee_out: Some((0, u64::MAX)),
            capped: None,
        },
    ];
    for case in cases {
        let mut t0 = TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000);
        if let Some((bps, max)) = case.fee_in {
            t0 = t0.fee(bps, max);
        }
        let mut t1 = TokenSpec::t22(9, 5_000, 50_000_000_000_000, 25_000_000_000_000);
        if let Some((bps, max)) = case.fee_out {
            t1 = t1.fee(bps, max);
        }
        let mut fx = Fixture::new(3_000, &[t0, t1]);
        let info = fx.venue.get_token_info();
        for (i, fee) in [case.fee_in, case.fee_out].into_iter().enumerate() {
            assert!(info[i].is_token_2022, "{}", case.name);
            assert_eq!(info[i].transfer_fee, fee.map(|f| f.0), "{}", case.name);
            assert_eq!(info[i].maximum_fee, fee.map(|f| f.1), "{}", case.name);
            let epoch_fee = fx.venue.transfer_fee(i);
            assert_eq!(epoch_fee.basis_points, fee.map_or(0, |f| f.0));
            assert_eq!(epoch_fee.maximum_fee, fee.map_or(0, |f| f.1));
        }
        let mut hit_cap = false;
        for amount in grid(10_000, 100_000_000_000, 6) {
            let out = fx.check_swap(0, 1, amount);
            let back = fx.check_swap(1, 0, amount * 5);
            if let Some((slot, _)) = case.capped {
                let (fee, max) = if slot == 0 {
                    (out.transfer_fee_in, case.fee_in.unwrap().1)
                } else {
                    (out.transfer_fee_out, case.fee_out.unwrap().1)
                };
                hit_cap |= fee == max && max > 0;
            }
            if case.fee_in.is_some_and(|f| f.0 > 0) {
                assert!(
                    out.transfer_fee_in > 0 && back.transfer_fee_out > 0,
                    "{}",
                    case.name
                );
            } else {
                assert_eq!((out.transfer_fee_in, back.transfer_fee_out), (0, 0));
            }
        }
        assert!(
            case.capped.is_none() || hit_cap,
            "{}: no sample reached the maximum_fee cap",
            case.name
        );
    }
}

/// The epoch of the Clock sysvar selects the schedule entry on each side,
/// for the venue's `TokenInfo`, its epoch fee and the executed swap alike.
#[test]
fn transfer_fee_schedule_follows_the_clock_epoch() {
    let older = FeeTier {
        epoch: 0,
        bps: 100,
        maximum_fee: u64::MAX,
    };
    let newer = FeeTier {
        epoch: EPOCH + 5,
        bps: 500,
        maximum_fee: 2_000_000,
    };
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000)
                .fee_schedule(older, newer),
            TokenSpec::t22(9, 5_000, 50_000_000_000_000, 25_000_000_000_000)
                .fee_schedule(newer, older),
        ],
    );
    // Slot 1 lists its tiers in reverse: SPL still selects by epoch.
    for (epoch, tier0, tier1) in [
        (EPOCH, older, older),
        (EPOCH + 4, older, older),
        (EPOCH + 5, newer, older),
        (EPOCH + 50, newer, older),
    ] {
        fx.set_clock(NOW, epoch);
        fx.refreshed();
        let info = fx.venue.get_token_info();
        assert_eq!(info[0].transfer_fee, Some(tier0.bps), "epoch {epoch}");
        assert_eq!(info[0].maximum_fee, Some(tier0.maximum_fee));
        assert_eq!(info[1].transfer_fee, Some(tier1.bps), "epoch {epoch}");
        assert_eq!(info[1].maximum_fee, Some(tier1.maximum_fee));
        assert_eq!(fx.venue.transfer_fee(0).basis_points, tier0.bps);
        assert_eq!(fx.venue.transfer_fee(1).basis_points, tier1.bps);
        let out = fx.check_swap(0, 1, 3_000_000_000);
        assert_eq!(
            out.transfer_fee_in,
            tier0.pod().calculate_fee(3_000_000_000).unwrap()
        );
        fx.check_swap(1, 0, 7_000_000_000);
    }
}

/// A 100% input fee leaves nothing to swap: `AmountFullyConsumedByTransferFee`
/// on-chain and in the port; a cap that leaves a remainder trades it.
#[test]
fn full_transfer_fee_consumes_the_input() {
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).fee(10_000, u64::MAX),
            TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
        ],
    );
    assert_eq!(fx.venue.mint_block(0), None);
    // The pool's exchange function is unaffected: the router nets the fee.
    assert!(fx.quote(0, 1, 10_000_000).unwrap().expected_output > 0);
    let port = fx.venue.quote_onchain(0, 1, 10_000_000, 0).unwrap_err();
    assert_eq!(port, ErrorCode::AmountFullyConsumedByTransferFee);
    let before = fx.pool_account().data;
    assert_eq!(
        fx.swap_via_venue(0, 1, 10_000_000),
        Err(program_error(port))
    );
    fx.assert_pool_unchanged(&before);
    // Buying the fee mint pays the whole payout as fee: received 0, exact.
    let out = fx.check_swap(1, 0, 5_000_000_000);
    assert_eq!(out.amount_out_received, 0);
    assert_eq!(out.transfer_fee_out, out.amount_out_user);

    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).fee(10_000, 9_999_999),
            TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
        ],
    );
    let out = fx.check_swap(0, 1, 10_000_000);
    assert_eq!(out.amount_in_net, 1);
    let out = fx.check_swap(0, 1, 50_000_000);
    assert_eq!(out.amount_in_net, 40_000_001);
}

/// The sell-off window is consumed by the NET input of a fee mint: the
/// largest gross input that nets to the headroom succeeds, the next gross
/// input that nets one atom more reverts with `MaxSelloffExceeded`.
#[test]
fn selloff_window_is_consumed_by_the_net_input() {
    let vb = 10_000_000_000_000u64;
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(9, 5_000, vb, vb / 2)
                .fee(1_000, u64::MAX)
                .cap(1_000),
            TokenSpec::spl(6, 5_000, 20_000_000_000, 10_000_000_000),
        ],
    );
    let headroom = vb / 10;
    // The venue's partial fill is sized in vault (net) atoms.
    let partial = fx.quote(0, 1, u64::MAX / 8).unwrap();
    assert!(partial.not_enough_liquidity);
    assert_eq!(partial.amount, headroom);
    let net = |gross: u64| {
        fx.venue
            .quote_onchain(0, 1, gross, 0)
            .map(|o| o.amount_in_net)
    };
    // Largest gross whose net input is exactly the headroom.
    let (mut lo, mut hi) = (headroom, headroom * 2);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if net(mid).is_ok_and(|n| n <= headroom) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    assert_eq!(net(lo), Ok(headroom));
    assert_eq!(net(hi), Err(ErrorCode::MaxSelloffExceeded));
    let before = fx.pool_account().data;
    assert_eq!(
        fx.swap_via_venue(0, 1, hi),
        Err(program_error(ErrorCode::MaxSelloffExceeded))
    );
    fx.assert_pool_unchanged(&before);
    fx.refreshed();
    let out = fx.check_swap(0, 1, lo);
    assert_eq!(out.amount_in_net, headroom);
    assert_eq!(fx.pool().tokens[0].dynamics.current_selloff, headroom);
    assert_eq!(fx.quote(0, 1, 1).unwrap().amount, 0);
}

/// An armed transfer hook on one mint blocks exactly the directions touching
/// it (the plain swap reverts on-chain); the other pair keeps trading. Once
/// the hook is disarmed the next refresh trades the token exactly.
#[test]
fn armed_transfer_hook_blocks_only_its_token() {
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 3_000, 10_000_000_000_000, 5_000_000_000_000).hook(Some(some_key())),
            TokenSpec::spl(9, 3_000, 50_000_000_000_000, 25_000_000_000_000),
            TokenSpec::t22(6, 4_000, 10_000_000_000_000, 5_000_000_000_000),
        ],
    );
    assert_eq!(fx.venue.mint_block(0), Some(MintBlock::TransferHook));
    assert_eq!(fx.venue.mint_block(1), None);
    assert_eq!(fx.venue.mint_block(2), None);
    assert_eq!(fx.venue.directions_num().len(), 6);
    for (i, j) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
        fx.assert_blocked(i, j, MintBlock::TransferHook.name());
    }
    fx.check_pair(1, 2, 1_000, 100_000_000_000, 3);

    let before = fx.pool_account().data;
    let result = fx.swap_via_venue(1, 0, 1_000_000_000);
    assert_eq!(
        result,
        Err(TransactionError::InstructionError(0, ARMED_HOOK_REVERT)),
        "{}",
        fx.last_logs.join("\n")
    );
    fx.assert_pool_unchanged(&before);

    // Disarm: the extension stays, the program id is cleared.
    fx.patch_mint(0, |data| {
        let mut state = StateWithExtensionsMut::<Token2022Mint>::unpack(data).unwrap();
        state
            .get_extension_mut::<TransferHook>()
            .unwrap()
            .program_id = None.try_into().unwrap();
    });
    fx.refreshed();
    assert_eq!(fx.venue.mint_block(0), None);
    fx.check_pair(0, 1, 1_000, 100_000_000_000, 3);
    fx.check_pair(0, 2, 1_000, 100_000_000_000, 3);
}

/// A paused mint blocks both directions and the program reverts with the
/// token program's `MintPaused`; once resumed, the next refresh trades exactly.
#[test]
fn paused_mint_blocks_until_resumed() {
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).pausable(true),
            TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
        ],
    );
    assert_eq!(fx.venue.mint_block(0), Some(MintBlock::Paused));
    fx.assert_blocked(0, 1, MintBlock::Paused.name());
    fx.assert_blocked(1, 0, MintBlock::Paused.name());
    let before = fx.pool_account().data;
    for (i, j) in [(0, 1), (1, 0)] {
        assert_eq!(
            fx.swap_via_venue(i, j, 1_000_000_000),
            Err(custom(TokenError::MintPaused as u32)),
            "{}",
            fx.last_logs.join("\n")
        );
        fx.assert_pool_unchanged(&before);
    }
    fx.patch_mint(0, |data| {
        let mut state = StateWithExtensionsMut::<Token2022Mint>::unpack(data).unwrap();
        state.get_extension_mut::<PausableConfig>().unwrap().paused = false.into();
    });
    fx.refreshed();
    assert_eq!(fx.venue.mint_block(0), None);
    fx.check_pair(0, 1, 1_000, 100_000_000_000, 4);
}

/// Live mint decimals that differ from the pool's pinned value: the venue
/// refuses both directions and the program reverts with
/// `PinnedDecimalsMismatch`, the port's code.
#[test]
fn pinned_decimals_mismatch_refuses_the_token() {
    for t22 in [false, true] {
        let make = |decimals, weight, vb, ab| {
            if t22 {
                TokenSpec::t22(decimals, weight, vb, ab)
            } else {
                TokenSpec::spl(decimals, weight, vb, ab)
            }
        };
        let mut fx = Fixture::new(
            3_000,
            &[
                make(6, 3_000, 10_000_000_000_000, 5_000_000_000_000).pinned(9),
                TokenSpec::spl(9, 3_000, 50_000_000_000_000, 25_000_000_000_000),
                make(6, 4_000, 10_000_000_000_000, 5_000_000_000_000),
            ],
        );
        assert_eq!(fx.venue.get_token_info()[0].decimals, 6);
        assert_eq!(fx.pool().token_decimals[0], 9);
        for (i, j) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
            for amount in [0, 1_000_000, u64::MAX / 8] {
                let quote = fx.quote(i, j, amount);
                assert!(
                    is_amm_error(&quote, ErrorCode::PinnedDecimalsMismatch.name()),
                    "{i}->{j}: {quote:?}"
                );
            }
            assert!(fx.venue.bounds(i as u8, j as u8).is_err());
            let port = fx
                .venue
                .quote_onchain(i as u8, j as u8, 1_000_000, 0)
                .unwrap_err();
            assert_eq!(port, ErrorCode::PinnedDecimalsMismatch);
            let before = fx.pool_account().data;
            assert_eq!(
                fx.swap_via_venue(i, j, 1_000_000),
                Err(program_error(port)),
                "{}",
                fx.last_logs.join("\n")
            );
            fx.assert_pool_unchanged(&before);
        }
        fx.check_pair(1, 2, 1_000, 100_000_000_000, 3);
    }
}

/// Admitted mint extensions that carry no transfer semantics leave quoting
/// and execution unchanged.
#[test]
fn admitted_extensions_do_not_disturb_quoting() {
    let base = || TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000);
    let cases: [(&str, TokenSpec); 8] = [
        ("MintCloseAuthority", base().close_authority()),
        ("PermanentDelegate", base().permanent_delegate()),
        ("MetadataPointer + TokenMetadata", base().metadata()),
        ("InterestBearingConfig", base().interest_bearing()),
        ("DefaultAccountState initialized", base().default_state()),
        ("TransferHook without a program", base().hook(None)),
        ("Pausable, not paused", base().pausable(false)),
        (
            "all of the above",
            base()
                .close_authority()
                .permanent_delegate()
                .metadata()
                .interest_bearing()
                .default_state()
                .hook(None)
                .pausable(false),
        ),
    ];
    for (name, spec) in cases {
        let mut fx = Fixture::new(
            3_000,
            &[
                spec,
                TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
            ],
        );
        assert_eq!(fx.venue.mint_block(0), None, "{name}");
        let info = &fx.venue.get_token_info()[0];
        assert!(info.is_token_2022 && info.transfer_fee.is_none(), "{name}");
        assert_eq!(info.decimals, 6);
        fx.check_pair(0, 1, 1_000, 100_000_000_000, 4);
    }
}

/// Mint-level conditions the pool program itself refuses: the venue blocks
/// the token with the matching name and the program reverts.
#[test]
fn mints_the_program_refuses_are_blocked_with_the_matching_reason() {
    for (spec, block, code) in [
        (
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).non_transferable(),
            MintBlock::NonTransferable,
            ErrorCode::UnsupportedExtension,
        ),
        (
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).fee(10_001, u64::MAX),
            MintBlock::InvalidTransferFee,
            ErrorCode::InvalidMint,
        ),
    ] {
        let mut fx = Fixture::new(
            3_000,
            &[
                spec,
                TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
                TokenSpec::spl(6, 5_000, 10_000_000_000_000, 5_000_000_000_000),
            ],
        );
        assert_eq!(fx.venue.mint_block(0), Some(block));
        for (i, j) in [(0, 1), (1, 0)] {
            fx.assert_blocked(i, j, block.name());
            let before = fx.pool_account().data;
            assert_eq!(
                fx.swap_via_venue(i, j, 1_000_000_000),
                Err(program_error(code)),
                "{block:?} {i}->{j}\n{}",
                fx.last_logs.join("\n")
            );
            fx.assert_pool_unchanged(&before);
        }
        fx.check_pair(1, 2, 1_000, 100_000_000_000, 3);
    }
}

/// A pool vault that lacks the account extension its mint requires
/// (`TransferFeeAmount`, `TransferHookAccount`, `PausableAccount`): the venue
/// blocks exactly the directions touching that token, the program refuses the
/// transfer with `InvalidVault`, and the same pool with a complete vault
/// trades exactly.
#[test]
fn vault_missing_the_paired_extension_blocks_only_its_token() {
    let base = || TokenSpec::t22(6, 3_000, 10_000_000_000_000, 5_000_000_000_000);
    let others = [
        TokenSpec::spl(9, 3_000, 50_000_000_000_000, 25_000_000_000_000),
        TokenSpec::spl(6, 4_000, 10_000_000_000_000, 5_000_000_000_000),
    ];
    let cases = [
        (
            "TransferFeeConfig without TransferFeeAmount",
            base().fee(100, u64::MAX),
            ExtensionType::TransferFeeAmount,
        ),
        (
            "TransferHook without TransferHookAccount",
            base().hook(None),
            ExtensionType::TransferHookAccount,
        ),
        (
            "Pausable without PausableAccount",
            base().pausable(false),
            ExtensionType::PausableAccount,
        ),
    ];
    for (name, spec, missing) in cases {
        let mut fx = Fixture::new(3_000, &[spec.vault_without(missing), others[0], others[1]]);
        assert_eq!(
            fx.venue.mint_block(0),
            Some(MintBlock::VaultExtensionMissing),
            "{name}"
        );
        assert_eq!(fx.venue.mint_block(1), None);
        assert_eq!(fx.venue.mint_block(2), None);
        for (i, j) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
            fx.assert_blocked(i, j, MintBlock::VaultExtensionMissing.name());
            let before = fx.pool_account().data;
            assert_eq!(
                fx.swap_via_venue(i, j, 1_000_000_000),
                Err(program_error(ErrorCode::InvalidVault)),
                "{name} {i}->{j}\n{}",
                fx.last_logs.join("\n")
            );
            fx.assert_pool_unchanged(&before);
        }
        fx.check_pair(1, 2, 1_000, 100_000_000_000, 3);

        let mut fx = Fixture::new(3_000, &[spec, others[0], others[1]]);
        assert_eq!(fx.venue.mint_block(0), None, "{name}");
        fx.check_pair(0, 1, 1_000, 100_000_000_000, 3);
        fx.check_pair(0, 2, 1_000, 100_000_000_000, 3);
    }
}

/// A mint whose TLV buffer is malformed or names an unknown extension fails
/// the refresh; the venue stays uninitialized until the mint reads cleanly.
#[test]
fn malformed_mint_tlv_fails_the_refresh() {
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::t22(6, 5_000, 10_000_000_000_000, 5_000_000_000_000).fee(100, u64::MAX),
            TokenSpec::spl(9, 5_000, 50_000_000_000_000, 25_000_000_000_000),
        ],
    );
    let original = fx.quote(0, 1, 5_000_000).unwrap();
    let clean = fx.svm.get_account(&fx.mints[0]).unwrap();
    // TLV starts at 166: type (2), length (2), body.
    type Corruption = fn(&mut Vec<u8>);
    let corruptions: [(&str, Corruption); 4] = [
        ("unknown extension type", |d| {
            d[166..168].copy_from_slice(&0xfffeu16.to_le_bytes())
        }),
        ("length beyond the buffer", |d| {
            d[168..170].copy_from_slice(&u16::MAX.to_le_bytes())
        }),
        ("truncated body", |d| d.truncate(180)),
        ("wrong account type byte", |d| d[165] = 2),
    ];
    for (name, corrupt) in corruptions {
        fx.patch_mint(0, corrupt);
        let refreshed = fx.refresh();
        assert!(
            matches!(refreshed, Err(TradingVenueError::DeserializationFailed(_))),
            "{name}: {refreshed:?}"
        );
        assert!(!fx.venue.initialized(), "{name}");
        assert!(matches!(
            fx.quote(0, 1, 5_000_000),
            Err(TradingVenueError::NotInitialized(_))
        ));
        fx.svm.set_account(fx.mints[0], clean.clone()).unwrap();
        fx.refreshed();
        assert_same_quote!(fx.quote(0, 1, 5_000_000).unwrap(), original, "{name}");
    }
    // A mint owned by the other token program is not this slot's mint.
    let mut wrong_owner = clean.clone();
    wrong_owner.owner = spl_token::ID;
    fx.svm.set_account(fx.mints[0], wrong_owner).unwrap();
    assert!(matches!(
        fx.refresh(),
        Err(TradingVenueError::InvalidMint(_))
    ));
    assert!(!fx.venue.initialized());
    fx.svm.set_account(fx.mints[0], clean).unwrap();
    fx.refreshed();
    fx.check_swap(0, 1, 5_000_000);
}

// ---------------------------------------------------------------------------
// C. Vaults, refresh, layout
// ---------------------------------------------------------------------------

/// `freeze_account` / `thaw_account` builder of either token program.
type TokenToggle = fn(
    &Pubkey,
    &Pubkey,
    &Pubkey,
    &Pubkey,
    &[&Pubkey],
) -> Result<Instruction, solana_program::program_error::ProgramError>;

fn vault_variants() -> [(&'static str, [TokenSpec; 3]); 3] {
    let spl = |w| TokenSpec::spl(9, w, 2_000_000_000_000, 1_000_000_000_000).freezable();
    let t22 = |w| TokenSpec::t22(9, w, 2_000_000_000_000, 1_000_000_000_000).freezable();
    [
        ("SPL Token", [spl(3_333), spl(3_333), spl(3_334)]),
        (
            "Token-2022, bare vaults",
            [
                t22(3_333).bare_accounts(),
                t22(3_333).bare_accounts(),
                t22(3_334).bare_accounts(),
            ],
        ),
        (
            "Token-2022, ImmutableOwner vaults",
            [t22(3_333), t22(3_333), t22(3_334)],
        ),
    ]
}

/// A frozen vault blocks both directions touching its token (and only those)
/// until a later refresh observes it thawed; the venue object is reused.
#[test]
fn frozen_vault_blocks_both_sides_and_thaw_restores_same_venue() {
    for (name, specs) in vault_variants() {
        let mut fx = Fixture::new(3_000, &specs);
        let before = fx.quote(0, 1, 1_000_000).unwrap();
        let declared = fx.venue.directions_num();
        let keys = fx.venue.get_required_pubkeys_for_update().unwrap();
        assert_eq!(
            keys.len(),
            8,
            "{name}: pool, three mints, three vaults, Clock"
        );
        assert!((0..3).all(|i| keys.contains(&fx.vault(i))));
        for frozen_slot in [0, 1] {
            fx.set_vault_frozen(frozen_slot, true);
            fx.refreshed();
            assert_eq!(fx.venue.directions_num(), declared);
            for (i, j) in [(0, 1), (1, 0), (frozen_slot, 2), (2, frozen_slot)] {
                fx.assert_blocked(i, j, "AccountFrozen");
            }
            let other = 1 - frozen_slot;
            assert!(fx.quote(other, 2, 1_000_000).unwrap().expected_output > 0);
            assert!(fx.quote(2, other, 1_000_000).unwrap().expected_output > 0);
            fx.set_vault_frozen(frozen_slot, false);
            fx.refreshed();
            assert_same_quote!(fx.quote(0, 1, 1_000_000).unwrap(), before, "{name}");
        }
    }
}

/// A vault that cannot be read (missing, wrong program, wrong mint, wrong
/// authority, uninitialized, truncated, malformed extension length) fails the
/// refresh; the venue stays uninitialized until the vault reads cleanly.
#[test]
fn failed_vault_refresh_invalidates_old_quotes_and_recovers() {
    for (name, specs) in vault_variants() {
        let mut fx = Fixture::new(3_000, &specs);
        let original = fx.quote(0, 1, 1_000_000).unwrap();
        let vault = fx.vault(0);
        let clean = fx.svm.get_account(&vault).unwrap();
        let extended = clean.data.len() > Token2022Account::LEN;
        let cases: &[(&str, bool)] = &[
            ("missing", true),
            ("wrong program", true),
            ("wrong mint", true),
            ("wrong authority", true),
            ("uninitialized", true),
            ("truncated", true),
            ("malformed extension length", extended),
        ];
        for (case, applicable) in cases {
            if !applicable {
                continue;
            }
            let mut cache = fx.snapshot();
            let mut bad = clean.clone();
            let mut rewrite_base = |edit: &dyn Fn(&mut Token2022Account)| {
                let mut base =
                    Token2022Account::unpack_from_slice(&bad.data[..Token2022Account::LEN])
                        .unwrap();
                edit(&mut base);
                base.pack_into_slice(&mut bad.data[..Token2022Account::LEN]);
            };
            match *case {
                "missing" => {}
                "wrong program" => bad.owner = some_key(),
                "wrong mint" => rewrite_base(&|a| a.mint = some_key()),
                "wrong authority" => rewrite_base(&|a| a.owner = some_key()),
                "uninitialized" => rewrite_base(&|a| a.state = AccountState::Uninitialized),
                "truncated" => bad.data.truncate(100),
                "malformed extension length" => {
                    bad.data[168..170].copy_from_slice(&u16::MAX.to_le_bytes())
                }
                other => unreachable!("{other}"),
            }
            if *case == "missing" {
                cache.0.remove(&vault);
            } else {
                cache.0.insert(vault, bad);
            }
            let refreshed = fx.refresh_with(&cache);
            assert!(refreshed.is_err(), "{name}/{case}: {refreshed:?}");
            assert!(!fx.venue.initialized(), "{name}/{case}");
            assert!(matches!(
                fx.quote(0, 1, 1_000_000),
                Err(TradingVenueError::NotInitialized(_))
            ));
            fx.refreshed();
            assert_same_quote!(
                fx.quote(0, 1, 1_000_000).unwrap(),
                original,
                "{name}/{case}"
            );
        }
    }
}

/// A slot whose token program changes is not the pool the venue was built
/// from: the refresh fails with `MissingState`.
#[test]
fn changed_token_program_cannot_reuse_old_vault_subscription() {
    let mut fx = Fixture::new(3_000, &two_plain_tokens());
    fx.patch_pool(|pool| pool.tokens[0].config.token_program = spl_token_2022::ID);
    let mut mint = fx.svm.get_account(&fx.mints[0]).unwrap();
    mint.owner = spl_token_2022::ID;
    fx.svm.set_account(fx.mints[0], mint).unwrap();
    assert!(matches!(
        fx.refresh(),
        Err(TradingVenueError::MissingState(_))
    ));
    assert!(!fx.venue.initialized());
}

/// A refresh that fails after decoding (missing Clock, missing mint, a window
/// configuration the direction rebuild rejects) publishes nothing.
#[test]
fn failed_refresh_does_not_publish_a_partially_rebuilt_snapshot() {
    let mut fx = Fixture::new(3_000, &two_plain_tokens());
    let clean_pool = fx.pool();
    let original = fx.quote(0, 1, 1_000_000).unwrap();
    for case in 0..3 {
        let mut cache = fx.snapshot();
        match case {
            0 => {
                cache.0.remove(&clock::ID);
            }
            1 => {
                cache.0.remove(&fx.mints[0]);
            }
            _ => {
                let mut invalid = clean_pool;
                invalid.tokens[0].config.max_selloff_pct = 5_000;
                invalid.tokens[0].config.variable_fee_slope_high_pct = 2_500;
                invalid.tokens[0].config.max_selloff_period_length = 0;
                cache.0.get_mut(&fx.pool_key).unwrap().data = invalid.to_account_data();
            }
        }
        let refreshed = fx.refresh_with(&cache);
        assert!(refreshed.is_err(), "case {case}: {refreshed:?}");
        assert!(!fx.venue.initialized());
        assert_eq!(*fx.venue.pool(), clean_pool);
        assert!(matches!(
            fx.quote(0, 1, 1_000_000),
            Err(TradingVenueError::NotInitialized(_))
        ));
        fx.refreshed();
        assert_same_quote!(fx.quote(0, 1, 1_000_000).unwrap(), original);
    }
}

/// Freeze and thaw through the real token instructions: a frozen vault swap
/// reverts with the pool program's own `InvalidVault` (the handler validates
/// both token accounts before the transfer CPI) and commits nothing; the
/// thawed swap pays exactly the quote and leaves the predicted pool bytes.
#[test]
fn freeze_and_thaw_match_the_pinned_elf() {
    for (name, specs) in vault_variants() {
        let program = specs[0].program();
        for frozen_slot in [0usize, 1] {
            let mut fx = Fixture::new(3_000, &specs);
            let toggles: [(bool, TokenToggle); 2] = if program == spl_token::ID {
                [
                    (true, spl_token::instruction::freeze_account),
                    (false, spl_token::instruction::thaw_account),
                ]
            } else {
                [
                    (true, spl_token_2022::instruction::freeze_account),
                    (false, spl_token_2022::instruction::thaw_account),
                ]
            };
            for (frozen, toggle) in toggles {
                let ix = toggle(
                    &program,
                    &fx.vault(frozen_slot),
                    &fx.mints[frozen_slot],
                    &fx.user.pubkey(),
                    &[],
                )
                .unwrap();
                fx.send(ix).unwrap_or_else(|e| {
                    panic!("{name}: toggle failed {e:?}\n{}", fx.last_logs.join("\n"))
                });
                assert_eq!(fx.view(&fx.vault(frozen_slot)).frozen, frozen);
                fx.refreshed();
                if frozen {
                    fx.assert_blocked(0, 1, "AccountFrozen");
                    let before = fx.pool_account().data;
                    assert_eq!(
                        fx.swap_via_venue(0, 1, 1_000_000),
                        Err(program_error(ErrorCode::InvalidVault)),
                        "{name}\n{}",
                        fx.last_logs.join("\n")
                    );
                    fx.assert_pool_unchanged(&before);
                } else {
                    fx.check_pair(0, 1, 1_000, 10_000_000_000, 3);
                }
            }
        }
    }
}

/// Accounts that are not a v6.1 pool owned by the program are refused by
/// `from_account` with the matching variant; on-chain, a pre-v6.1 account
/// reverts with `LayoutVersionMismatch`.
#[test]
fn layout_and_ownership_refusals() {
    let mut fx = Fixture::new(3_000, &two_plain_tokens());
    let good = fx.pool_account();
    assert!(CofferVenue::from_account(&fx.pool_key, &good).is_ok());

    let with_data = |data: Vec<u8>| Account {
        data,
        ..good.clone()
    };
    let with_pool = |patch: fn(&mut CofferPool)| {
        let mut pool = fx.pool();
        patch(&mut pool);
        with_data(pool.to_account_data())
    };
    let mut pre_v61 = good.data.clone();
    pre_v61.truncate(CofferPool::LEN_V5);
    assert!(matches!(
        CofferVenue::from_account(&fx.pool_key, &with_data(pre_v61.clone())),
        Err(TradingVenueError::UnsupportedVenue(_))
    ));
    for len in [CofferPool::LEN - 1, CofferPool::LEN + 1, 0, 8] {
        let mut data = good.data.clone();
        data.resize(len, 0);
        assert!(
            matches!(
                CofferVenue::from_account(&fx.pool_key, &with_data(data)),
                Err(TradingVenueError::DeserializationFailed(_))
            ),
            "length {len}"
        );
    }
    let mut wrong_disc = good.data.clone();
    wrong_disc[0] ^= 1;
    assert!(matches!(
        CofferVenue::from_account(&fx.pool_key, &with_data(wrong_disc)),
        Err(TradingVenueError::DeserializationFailed(_))
    ));
    let mut not_bool = good.data.clone();
    not_bool[64] = 2; // `pool_enabled` outside {0, 1}
    assert!(matches!(
        CofferVenue::from_account(&fx.pool_key, &with_data(not_bool)),
        Err(TradingVenueError::DeserializationFailed(_))
    ));
    let wrong_owner = Account {
        owner: some_key(),
        ..good.clone()
    };
    assert!(matches!(
        CofferVenue::from_account(&fx.pool_key, &wrong_owner),
        Err(TradingVenueError::FromAccountError(_))
    ));
    let token_owner = Account {
        owner: spl_token::ID,
        ..good.clone()
    };
    assert!(matches!(
        CofferVenue::from_account(&fx.pool_key, &token_owner),
        Err(TradingVenueError::FromAccountError(_))
    ));
    for (count, patch) in [
        (
            0u8,
            (|p: &mut CofferPool| p.token_count = 0) as fn(&mut CofferPool),
        ),
        (1, |p| p.token_count = 1),
        (11, |p| p.token_count = 11),
        (255, |p| p.token_count = 255),
    ] {
        assert!(
            matches!(
                CofferVenue::from_account(&fx.pool_key, &with_pool(patch)),
                Err(TradingVenueError::FromAccountError(_))
            ),
            "token_count {count}"
        );
    }

    // On-chain: the program refuses the pre-v6.1 layout before any math.
    let mut account = good.clone();
    account.data = pre_v61;
    fx.svm.set_account(fx.pool_key, account).unwrap();
    assert_eq!(
        fx.swap(0, 1, 1_000_000),
        Err(program_error(ErrorCode::LayoutVersionMismatch)),
        "{}",
        fx.last_logs.join("\n")
    );
    assert_eq!(fx.pool_account().data.len(), CofferPool::LEN_V5);
}

/// Missing accounts, a short batch answer and a token set that changed under
/// the venue all fail the refresh; the venue is uninitialized until a full
/// refresh succeeds, after which quotes are exact again.
#[test]
fn missing_accounts_and_token_set_changes_fail_the_refresh() {
    let mut fx = Fixture::new(
        3_000,
        &[
            TokenSpec::spl(6, 3_000, 10_000_000_000_000, 5_000_000_000_000),
            TokenSpec::t22(9, 3_000, 50_000_000_000_000, 25_000_000_000_000).fee(50, 1_000_000),
            TokenSpec::spl(6, 4_000, 10_000_000_000_000, 5_000_000_000_000),
        ],
    );
    let originals: Vec<QuoteResult> = fx
        .venue
        .directions_num()
        .iter()
        .map(|&(i, j)| fx.quote(i as usize, j as usize, 3_000_000).unwrap())
        .collect();
    let pool_key = fx.pool_key;
    let mints = fx.mints.clone();
    let vault1 = fx.vault(1);
    type Edit = Box<dyn Fn(&mut Snapshot)>;
    let edits: Vec<(&str, Edit)> = vec![
        (
            "missing pool",
            Box::new(move |c| {
                c.0.remove(&pool_key);
            }),
        ),
        (
            "missing mint",
            Box::new(move |c| {
                c.0.remove(&mints[1]);
            }),
        ),
        (
            "missing vault",
            Box::new(move |c| {
                c.0.remove(&vault1);
            }),
        ),
        (
            "missing clock",
            Box::new(|c| {
                c.0.remove(&clock::ID);
            }),
        ),
        (
            "garbled clock",
            Box::new(|c| c.0.get_mut(&clock::ID).unwrap().data.truncate(3)),
        ),
        (
            "mint replaced in a slot",
            Box::new(move |c| {
                let account = c.0.get_mut(&pool_key).unwrap();
                let mut pool = CofferPool::from_account_data(&account.data).unwrap();
                pool.tokens[1].config.mint = some_key();
                account.data = pool.to_account_data();
            }),
        ),
        (
            "token count changed",
            Box::new(move |c| {
                let account = c.0.get_mut(&pool_key).unwrap();
                let mut pool = CofferPool::from_account_data(&account.data).unwrap();
                pool.token_count = 2;
                account.data = pool.to_account_data();
            }),
        ),
    ];
    let check_failed = |fx: &mut Fixture, name: &str, result: Result<(), TradingVenueError>| {
        assert!(result.is_err(), "{name}: {result:?}");
        assert!(!fx.venue.initialized(), "{name}");
        for &(i, j) in &fx.venue.directions_num() {
            assert!(matches!(
                fx.quote(i as usize, j as usize, 3_000_000),
                Err(TradingVenueError::NotInitialized(_))
            ));
        }
        fx.refreshed();
        for (k, &(i, j)) in fx.venue.directions_num().iter().enumerate() {
            assert_same_quote!(
                fx.quote(i as usize, j as usize, 3_000_000).unwrap(),
                originals[k],
                "{name}"
            );
        }
    };
    for (name, edit) in &edits {
        let mut cache = fx.snapshot();
        edit(&mut cache);
        let result = fx.refresh_with(&cache);
        match *name {
            "missing pool" | "missing mint" | "missing vault" | "missing clock" => assert!(
                matches!(result, Err(TradingVenueError::NoAccountFound(_))),
                "{name}: {result:?}"
            ),
            "garbled clock" => assert!(
                matches!(result, Err(TradingVenueError::DeserializationFailed(_))),
                "{name}: {result:?}"
            ),
            _ => assert!(
                matches!(result, Err(TradingVenueError::MissingState(_))),
                "{name}: {result:?}"
            ),
        }
        check_failed(&mut fx, name, result);
    }
    let result = fx.refresh_with(&ShortCache);
    assert!(matches!(
        result,
        Err(TradingVenueError::FailedToFetchMultipleAccountData)
    ));
    check_failed(&mut fx, "short account list", result);
    fx.check_swap(0, 1, 3_000_000);
    fx.check_swap(1, 2, 3_000_000);
}
