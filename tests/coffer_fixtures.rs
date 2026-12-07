//! Offline LiteSVM fixture suite for the Coffer venue (contract release v6.1).
//!
//! Synthetic pools are written straight into LiteSVM as account data: the
//! real 2304-byte layout, the real pool PDA and bump, decimals pinned to the
//! mints, the vault bump cache, real ATA vaults holding the LP balance plus
//! every owed fee bucket, and an explicit Clock sysvar. The PRODUCTION
//! program binary (`programs/8iQt….so`, sha256-pinned below) then executes
//! real `swap` transactions built by `CofferVenue::generate_swap_instruction`.
//!
//! Every executed swap is checked on all sides: the user's output and input
//! ATA deltas, both vault deltas, and the post-swap pool ACCOUNT BYTES
//! against the port's `apply_swap` prediction (protocol, creator and surge
//! buckets, window rows). Reverts are matched by custom error code against the
//! port's `ErrorCode`. Venue quotes are checked inside the routing domain;
//! `quote_onchain` is checked everywhere the program accepts a swap.
//!
//! Needs no RPC: only the committed program binary.

#![allow(clippy::result_large_err)] // `TradingVenueError` is large (crate-wide allow in the lib too)

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use assert_no_alloc::assert_no_alloc;
use async_trait::async_trait;
use litesvm::LiteSVM;
use solana_account::{Account, WritableAccount};
use solana_compute_budget::compute_budget::ComputeBudget;
use solana_instruction::{Instruction, error::InstructionError};
use solana_program::native_token::LAMPORTS_PER_SOL;
use solana_program_pack::Pack;
use solana_pubkey::Pubkey;
use solana_sdk::signature::Keypair;
use solana_sdk::signer::Signer;
use solana_sdk::transaction::TransactionError;
use solana_sysvar::clock::{self, Clock};
use solana_transaction::Transaction;
use spl_token::state::{Account as TokenAccount, AccountState, Mint};

use titan_integration_template::account_caching::{AccountCacheError, AccountsCache};
use titan_integration_template::coffer::constants::PERCENT_SCALE;
use titan_integration_template::coffer::errors::ErrorCode;
use titan_integration_template::coffer::math::max_selloff::check_and_advance;
use titan_integration_template::coffer::state::{AssetConfig, CofferPool};
use titan_integration_template::coffer::swap::{
    EpochTransferFee, SwapEnv, SwapOutcome, apply_swap, quote_exact_in, selloff_headroom,
};
use titan_integration_template::coffer_venue::instruction::{SwapAccounts, swap_instruction};
use titan_integration_template::coffer_venue::{COFFER_PROGRAM_ID, CofferVenue};
use titan_integration_template::trading_venue::error::{ErrorInfo, TradingVenueError};
use titan_integration_template::trading_venue::{
    AddressLookupTableTrait, FromAccount, QuoteRequest, QuoteResult, SwapType, TradingVenue,
};

// Installs the allocation guard behind `assert_no_alloc`. Active under
// `--profile release-debug` (debug assertions on); plain `--release` runs the
// same tests without the guard so the latency figures are unaffected.
#[cfg(debug_assertions)]
#[global_allocator]
static A: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// The production Coffer bytecode (byte-identical to mainnet).
const PROGRAM_SO: &str = "programs/8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu.so";
const PROGRAM_SHA256: &str = "b6c3af1338bf80a6b3a58d7fdfb81654b8e17d16344edc88bbac2f94c5f9cb13";
const PROGRAM_LEN: usize = 1_105_888;

/// Block time every fixture starts at.
const NOW: i64 = 1_800_000_000;
/// Sell-off window length of every capped token.
const PERIOD: u32 = 3_600;
/// Every window row starts out opened 1000 s before `NOW`.
const WINDOW_OPENED: i64 = NOW - 1_000;
/// Default protocol share of the fee (`DEFAULT_PROTOCOL_FEE_RATE`, 10%).
const DEFAULT_PROTOCOL_FEE_RATE: u16 = 1_000;

// ---------------------------------------------------------------------------
// In-memory account cache: a snapshot of LiteSVM accounts.
// ---------------------------------------------------------------------------

struct SvmCache(HashMap<Pubkey, Account>);

impl SvmCache {
    fn snapshot(svm: &LiteSVM, keys: &[Pubkey]) -> Self {
        Self(
            keys.iter()
                .filter_map(|k| svm.get_account(k).map(|a| (*k, a)))
                .collect(),
        )
    }
}

#[async_trait]
impl AccountsCache for SvmCache {
    async fn get_account(&self, pubkey: &Pubkey) -> Result<Option<Account>, AccountCacheError> {
        Ok(self.0.get(pubkey).cloned())
    }
    async fn get_accounts(
        &self,
        pubkeys: &[Pubkey],
    ) -> Result<Vec<Option<Account>>, AccountCacheError> {
        Ok(pubkeys.iter().map(|k| self.0.get(k).cloned()).collect())
    }
}

// ---------------------------------------------------------------------------
// Fixture specification
// ---------------------------------------------------------------------------

/// One token slot of a synthetic pool.
#[derive(Clone, Copy)]
struct TokenSpec {
    decimals: u8,
    weight: u64,
    virtual_balance: u64,
    actual_balance: u64,
    protocol_fees_owed: u64,
    creator_fees_owed: u64,
    surge_fees_owed: u64,
    /// Atoms the vault is short of `actual + owed buckets` (balance drift).
    vault_shortfall: u64,
    token_2022: bool,
    previous_selloff: u64,
    current_selloff: u64,
    selloff_vb_snapshot: u64,
    config: AssetConfig,
}

impl TokenSpec {
    fn new(decimals: u8, weight: u64, virtual_balance: u64, actual_balance: u64) -> Self {
        Self {
            decimals,
            weight,
            virtual_balance,
            actual_balance,
            protocol_fees_owed: 0,
            creator_fees_owed: 0,
            surge_fees_owed: 0,
            vault_shortfall: 0,
            token_2022: false,
            previous_selloff: 0,
            current_selloff: 0,
            selloff_vb_snapshot: 0,
            config: AssetConfig::default(),
        }
    }
    fn t22(mut self) -> Self {
        self.token_2022 = true;
        self
    }
    fn cap(mut self, max_selloff_pct: u16) -> Self {
        self.config.max_selloff_pct = max_selloff_pct;
        self.config.max_selloff_period_length = PERIOD;
        self
    }
    fn surge(mut self, threshold: u16, low: u16, mid: u16, high: u16, kink: u8) -> Self {
        self.config.variable_fee_threshold_pct = threshold;
        self.config.variable_fee_slope_low_pct = low;
        self.config.variable_fee_slope_mid_pct = mid;
        self.config.variable_fee_slope_high_pct = high;
        self.config.variable_fee_kink_pct = kink;
        self
    }
    fn inactive(mut self) -> Self {
        self.config.is_active = false;
        self
    }
    fn owed(mut self, protocol: u64, creator: u64, surge: u64) -> Self {
        self.protocol_fees_owed = protocol;
        self.creator_fees_owed = creator;
        self.surge_fees_owed = surge;
        self
    }
    fn shortfall(mut self, atoms: u64) -> Self {
        self.vault_shortfall = atoms;
        self
    }
    /// An already-open sell-off window: carry-over, current fill and snapshot.
    fn window(mut self, previous: u64, current: u64, snapshot: u64) -> Self {
        self.previous_selloff = previous;
        self.current_selloff = current;
        self.selloff_vb_snapshot = snapshot;
        self
    }
    fn owed_total(&self) -> u64 {
        self.protocol_fees_owed + self.creator_fees_owed + self.surge_fees_owed
    }
}

/// A whole synthetic pool.
#[derive(Clone)]
struct PoolSpec {
    swap_fee_rate: u32,
    protocol_fee_rate: u16,
    creator_fee_bps: u16,
    tokens: Vec<TokenSpec>,
}

impl PoolSpec {
    fn new(swap_fee_rate: u32, tokens: &[TokenSpec]) -> Self {
        Self {
            swap_fee_rate,
            protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
            creator_fee_bps: 0,
            tokens: tokens.to_vec(),
        }
    }
    fn fees(mut self, protocol_fee_rate: u16, creator_fee_bps: u16) -> Self {
        self.protocol_fee_rate = protocol_fee_rate;
        self.creator_fee_bps = creator_fee_bps;
        self
    }
}

/// A fixed, collision-free key for a fixture account.
fn fixture_key(tag: &str, n: usize) -> Pubkey {
    let digest = solana_program::hash::hash(format!("coffer-fixture:{tag}:{n}").as_bytes());
    Pubkey::new_from_array(digest.to_bytes())
}

fn token_program(t22: bool) -> Pubkey {
    if t22 {
        spl_token_2022::ID
    } else {
        spl_token::ID
    }
}

fn mint_account(decimals: u8, owner: Pubkey) -> Account {
    let mut account = Account::new(LAMPORTS_PER_SOL, Mint::LEN, &owner);
    Mint {
        mint_authority: None.into(),
        supply: u64::MAX / 2,
        decimals,
        is_initialized: true,
        freeze_authority: None.into(),
    }
    .pack_into_slice(account.data_as_mut_slice());
    account
}

fn token_account(mint: Pubkey, owner: Pubkey, amount: u64, program: Pubkey) -> Account {
    let mut account = Account::new(LAMPORTS_PER_SOL, TokenAccount::LEN, &program);
    TokenAccount {
        mint,
        owner,
        amount,
        state: AccountState::Initialized,
        ..Default::default()
    }
    .pack_into_slice(account.data_as_mut_slice());
    account
}

fn ata(owner: &Pubkey, mint: &Pubkey, program: &Pubkey) -> Pubkey {
    spl_associated_token_account::get_associated_token_address_with_program_id(owner, mint, program)
}

/// The pool account for `spec`: real PDA and bump, pinned decimals, vault
/// bump cache, window rows and owed buckets.
fn build_pool(spec: &PoolSpec) -> (Pubkey, CofferPool) {
    let config = fixture_key("config", 0);
    let pool_id = 7;
    let (pool_key, bump) = CofferPool::derive_pool_address(&config, pool_id, &COFFER_PROGRAM_ID);
    let mut pool = CofferPool {
        config,
        bump,
        token_count: spec.tokens.len() as u8,
        pool_id,
        swap_fee_rate: spec.swap_fee_rate,
        protocol_fee_rate: spec.protocol_fee_rate,
        creator_fee_bps: spec.creator_fee_bps,
        created_at: WINDOW_OPENED,
        pool_admin: fixture_key("admin", 0),
        ..Default::default()
    };
    for (i, t) in spec.tokens.iter().enumerate() {
        let slot = &mut pool.tokens[i];
        slot.config = t.config;
        slot.config.mint = fixture_key("mint", i);
        slot.config.token_program = token_program(t.token_2022);
        slot.config.normalized_weight = t.weight;
        slot.dynamics.virtual_balance = t.virtual_balance;
        slot.dynamics.actual_balance = t.actual_balance;
        slot.dynamics.protocol_fees_owed = t.protocol_fees_owed;
        slot.dynamics.previous_selloff = t.previous_selloff;
        slot.dynamics.current_selloff = t.current_selloff;
        slot.dynamics.selloff_vb_snapshot = t.selloff_vb_snapshot;
        slot.dynamics.window_start_timestamp = WINDOW_OPENED;
        pool.token_decimals[i] = t.decimals;
        pool.creator_fees_owed[i] = t.creator_fees_owed;
        pool.surge_fees_owed[i] = t.surge_fees_owed;
    }
    pool.cache_vault_bumps(&pool_key);
    (pool_key, pool)
}

// ---------------------------------------------------------------------------
// Fixture: one LiteSVM with the production program, one pool, one user
// ---------------------------------------------------------------------------

struct Fixture {
    svm: LiteSVM,
    user: Keypair,
    pool_key: Pubkey,
    mints: Vec<Pubkey>,
    programs: Vec<Pubkey>,
    venue: CofferVenue,
}

/// Account bytes of the pool, its vaults and the user's ATAs at one moment.
struct Snapshot(Vec<(Pubkey, Account)>);

impl Fixture {
    fn new(spec: &PoolSpec) -> Self {
        Self::with_pool(spec, |_| {})
    }

    /// Build the fixture, letting `patch` edit the pool before its bytes are
    /// written (kill switches, broken slots, lookup table).
    fn with_pool(spec: &PoolSpec, patch: impl FnOnce(&mut CofferPool)) -> Self {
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

        let user = Keypair::new_from_array([0x5a; 32]);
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

        let (pool_key, mut pool) = build_pool(spec);
        patch(&mut pool);

        let mut mints = Vec::new();
        let mut programs = Vec::new();
        for (i, t) in spec.tokens.iter().enumerate() {
            let cfg = pool.tokens[i].config;
            let program = cfg.token_program;
            svm.set_account(cfg.mint, mint_account(t.decimals, program))
                .unwrap();
            // vault = LP balance + every owed bucket (minus any drift).
            let vault_amount = t.actual_balance + t.owed_total() - t.vault_shortfall;
            svm.set_account(
                ata(&pool_key, &cfg.mint, &program),
                token_account(cfg.mint, pool_key, vault_amount, program),
            )
            .unwrap();
            // The user holds the rest of the u64 range, so the vault can never
            // overflow on the way in and the pool's own u64 ceiling (not the
            // user's balance) is what binds a direction.
            svm.set_account(
                ata(&user.pubkey(), &cfg.mint, &program),
                token_account(cfg.mint, user.pubkey(), u64::MAX - vault_amount, program),
            )
            .unwrap();
            mints.push(cfg.mint);
            programs.push(program);
        }

        let mut pool_account = Account::new(LAMPORTS_PER_SOL, CofferPool::LEN, &COFFER_PROGRAM_ID);
        pool_account.data = pool.to_account_data();
        svm.set_account(pool_key, pool_account).unwrap();

        let venue =
            CofferVenue::from_account(&pool_key, &svm.get_account(&pool_key).unwrap()).unwrap();
        let mut fx = Self {
            svm,
            user,
            pool_key,
            mints,
            programs,
            venue,
        };
        fx.set_clock(NOW);
        fx.refresh();
        fx
    }

    fn set_clock(&mut self, unix_timestamp: i64) {
        self.svm.set_sysvar::<Clock>(&Clock {
            unix_timestamp,
            ..Default::default()
        });
    }

    fn now(&self) -> i64 {
        self.svm.get_sysvar::<Clock>().unix_timestamp
    }

    /// Re-read the pool, mints, vaults and clock from the SVM into the venue.
    fn refresh(&mut self) {
        let keys = self.venue.get_required_pubkeys_for_update().unwrap();
        let cache = SvmCache::snapshot(&self.svm, &keys);
        block_on(self.venue.update_state(&cache)).unwrap();
        assert!(self.venue.initialized());
        assert_eq!(self.venue.now(), self.now());
    }

    fn pool_bytes(&self) -> Vec<u8> {
        self.svm.get_account(&self.pool_key).unwrap().data
    }

    fn pool(&self) -> CofferPool {
        CofferPool::from_account_data(&self.pool_bytes()).unwrap()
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

    fn user_ata(&self, i: usize) -> Pubkey {
        ata(&self.user.pubkey(), &self.mints[i], &self.programs[i])
    }

    fn vault(&self, i: usize) -> Pubkey {
        ata(&self.pool_key, &self.mints[i], &self.programs[i])
    }

    fn balance(&self, key: &Pubkey) -> u64 {
        TokenAccount::unpack_from_slice(&self.svm.get_account(key).unwrap().data)
            .unwrap()
            .amount
    }

    fn user_balance(&self, i: usize) -> u64 {
        self.balance(&self.user_ata(i))
    }

    fn vault_balance(&self, i: usize) -> u64 {
        self.balance(&self.vault(i))
    }

    /// Overwrite the vault balance of slot `i` (liquidity moved outside a swap).
    fn set_vault_balance(&mut self, i: usize, amount: u64) {
        let key = self.vault(i);
        let mut account = self.svm.get_account(&key).unwrap();
        let mut token = TokenAccount::unpack_from_slice(&account.data).unwrap();
        token.amount = amount;
        token.pack_into_slice(account.data_as_mut_slice());
        self.svm.set_account(key, account).unwrap();
    }

    /// The swap instruction the venue builds for this request.
    fn instruction(&self, i: usize, j: usize, amount: u64) -> Instruction {
        self.venue
            .generate_swap_instruction(self.request(i, j, amount), self.user.pubkey())
            .unwrap()
    }

    /// Send one instruction signed by the user. `Err` carries the program's
    /// custom error code; any other failure is a harness bug.
    fn send(&mut self, ix: Instruction) -> Result<(), u32> {
        let tx = Transaction::new_signed_with_payer(
            &[ix],
            Some(&self.user.pubkey()),
            &[&self.user],
            self.svm.latest_blockhash(),
        );
        match self.svm.send_transaction(tx) {
            Ok(_) => Ok(()),
            Err(failed) => match failed.err {
                TransactionError::InstructionError(_, InstructionError::Custom(code)) => Err(code),
                other => panic!(
                    "unexpected transaction failure: {other:?}\n{}",
                    failed.meta.logs.join("\n")
                ),
            },
        }
    }

    /// Execute a swap through the venue's instruction. Returns the user's
    /// received output atoms, or the program's custom error code.
    fn swap(&mut self, i: usize, j: usize, amount: u64) -> Result<u64, u32> {
        let ix = self.instruction(i, j, amount);
        let before = self.user_balance(j);
        self.send(ix)?;
        Ok(self.user_balance(j) - before)
    }

    /// Full parity for one swap the program must accept: predict with the
    /// venue's `quote_onchain` + `apply_swap`, execute, compare every balance
    /// delta and the whole pool account, then refresh.
    fn execute(&mut self, i: usize, j: usize, amount: u64) -> SwapOutcome {
        let before = self.pool();
        assert_eq!(*self.venue.pool(), before, "venue state is stale");
        let outcome = self
            .venue
            .quote_onchain(i as u8, j as u8, amount, 0)
            .unwrap_or_else(|e| panic!("{i}->{j} amount {amount}: port refused with {e:?}"));
        let mut predicted = before;
        apply_swap(&mut predicted, i as u8, j as u8, &outcome).unwrap();

        let (user_in, user_out) = (self.user_balance(i), self.user_balance(j));
        let (vault_in, vault_out) = (self.vault_balance(i), self.vault_balance(j));
        self.swap(i, j, amount)
            .unwrap_or_else(|code| panic!("{i}->{j} amount {amount}: program failed with {code}"));

        assert_eq!(
            user_in - self.user_balance(i),
            amount,
            "{i}->{j} {amount}: user input delta"
        );
        assert_eq!(
            self.user_balance(j) - user_out,
            outcome.amount_out_received,
            "{i}->{j} {amount}: user output delta"
        );
        assert_eq!(
            self.vault_balance(i) - vault_in,
            outcome.amount_in_net,
            "{i}->{j} {amount}: input vault delta"
        );
        assert_eq!(
            vault_out - self.vault_balance(j),
            outcome.amount_out_user,
            "{i}->{j} {amount}: output vault delta"
        );
        let after = self.pool_bytes();
        if after != predicted.to_account_data() {
            panic!(
                "{i}->{j} amount {amount}: post-swap pool account differs\n on-chain: {:#?}\n predicted: {predicted:#?}",
                CofferPool::from_account_data(&after)
            );
        }
        self.refresh();
        outcome
    }

    /// `execute` for a swap inside the routing domain: the venue quote must
    /// be a full fill whose `expected_output` is exactly what the user gets.
    fn check_swap(&mut self, i: usize, j: usize, amount: u64) -> (QuoteResult, SwapOutcome) {
        let quote = self.quote(i, j, amount).unwrap();
        assert!(
            !quote.not_enough_liquidity,
            "{i}->{j} {amount}: unexpected partial fill {quote:?}"
        );
        assert_eq!(quote.amount, amount);
        let outcome = self.execute(i, j, amount);
        assert_eq!(outcome.amount_out_user, outcome.amount_out_received);
        assert_eq!(
            quote.expected_output, outcome.amount_out_received,
            "{i}->{j} {amount}: venue quote != on-chain payout"
        );
        (quote, outcome)
    }

    /// The program reverts with `err`, the port predicts the same error, and
    /// nothing changes.
    fn expect_revert(&mut self, i: usize, j: usize, amount: u64, err: ErrorCode) {
        let pool = self.pool_bytes();
        let balances: Vec<u64> = (0..self.mints.len())
            .flat_map(|k| [self.user_balance(k), self.vault_balance(k)])
            .collect();
        assert_eq!(
            self.venue
                .quote_onchain(i as u8, j as u8, amount, 0)
                .unwrap_err(),
            err,
            "{i}->{j} {amount}: port error"
        );
        assert_eq!(
            self.swap(i, j, amount),
            Err(err.code()),
            "{i}->{j} {amount}: program error"
        );
        assert_eq!(self.pool_bytes(), pool, "a revert must not touch the pool");
        let after: Vec<u64> = (0..self.mints.len())
            .flat_map(|k| [self.user_balance(k), self.vault_balance(k)])
            .collect();
        assert_eq!(after, balances, "a revert must not move tokens");
    }

    /// Rewrite the pool bytes (an admin / range-manager write) and refresh.
    fn update_pool(&mut self, patch: impl FnOnce(&mut CofferPool)) {
        let mut pool = self.pool();
        patch(&mut pool);
        let mut account = self.svm.get_account(&self.pool_key).unwrap();
        account.data = pool.to_account_data();
        self.svm.set_account(self.pool_key, account).unwrap();
        self.refresh();
    }

    fn snapshot(&self) -> Snapshot {
        let mut keys = vec![self.pool_key];
        for i in 0..self.mints.len() {
            keys.push(self.vault(i));
            keys.push(self.user_ata(i));
        }
        Snapshot(
            keys.into_iter()
                .map(|k| (k, self.svm.get_account(&k).unwrap()))
                .collect(),
        )
    }

    fn restore(&mut self, snapshot: &Snapshot) {
        for (key, account) in &snapshot.0 {
            self.svm.set_account(*key, account.clone()).unwrap();
        }
        self.refresh();
    }

    /// `n` geometrically spaced sizes across the CURRENT valid range of a
    /// direction, each executed with full parity (the range moves with the
    /// pool state, so it is recomputed before every sample).
    fn sweep(&mut self, i: usize, j: usize, n: usize) {
        for k in 0..n {
            let (lb, ub) = self
                .venue
                .bounds(i as u8, j as u8)
                .unwrap_or_else(|e| panic!("{i}->{j} sample {k}: no bounds: {e:?}"));
            let ub = ub.min(self.user_balance(i));
            assert!(lb <= ub, "{i}->{j}: empty range");
            let sizes = grid(lb, ub, n);
            let amount = sizes[k.min(sizes.len() - 1)];
            self.check_swap(i, j, amount);
        }
    }
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

/// `n` log-spaced sizes in `[lo, hi]` plus both ends, sorted, deduplicated.
fn grid(lo: u64, hi: u64, n: usize) -> Vec<u64> {
    assert!(lo >= 1 && lo <= hi && n >= 2);
    let (ln_lo, ln_hi) = ((lo as f64).ln(), (hi as f64).ln());
    let mut out: Vec<u64> = (0..n)
        .map(|k| {
            let t = k as f64 / (n - 1) as f64;
            ((ln_lo + t * (ln_hi - ln_lo)).exp() as u64).clamp(lo, hi)
        })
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

/// The venue's documented surge-free limit: `floor(cap * threshold /
/// PERCENT_SCALE) - before` (saturating), with `cap` and `before` taken from
/// the contract's own window transition at `now`.
fn surge_free_limit(pool: &CofferPool, i: usize, now: i64) -> u64 {
    let cfg = pool.tokens[i].config;
    let mut dynamics = pool.tokens[i].dynamics;
    let vb = dynamics.virtual_balance;
    let window = check_and_advance(
        &mut dynamics,
        cfg.max_selloff_pct as u64,
        cfg.max_selloff_period_length,
        0,
        vb,
        now,
    )
    .unwrap()
    .unwrap();
    let threshold_units = (window.max_selloff_cap as u128 * cfg.variable_fee_threshold_pct as u128
        / PERCENT_SCALE as u128) as u64;
    threshold_units.saturating_sub(window.effective_selloff_before)
}

fn is_amm_error(result: &Result<QuoteResult, TradingVenueError>, name: &str) -> bool {
    matches!(result, Err(TradingVenueError::AmmMethodError(ErrorInfo::StaticStr(s))) if *s == name)
}

/// Partial fill of exactly `amount` atoms.
fn assert_partial(quote: &QuoteResult, amount: u64) {
    assert!(
        quote.not_enough_liquidity,
        "expected a partial fill: {quote:?}"
    );
    assert_eq!(quote.amount, amount, "partial fill amount: {quote:?}");
    if amount == 0 {
        assert_eq!(quote.expected_output, 0);
    }
    assert!(quote.price.is_finite() && quote.price > 0.0);
}

// ---------------------------------------------------------------------------
// Shared pool shapes
// ---------------------------------------------------------------------------

/// 50/50, 6 and 9 decimals, LP balance at 80% of the virtual balance.
fn fifty_fifty() -> Vec<TokenSpec> {
    vec![
        TokenSpec::new(6, 5_000, 5_000_000_000_000, 4_000_000_000_000),
        TokenSpec::new(9, 5_000, 25_000_000_000_000, 20_000_000_000_000),
    ]
}

/// Weights 80/20 (direction 0 -> 1 sells the heavy token).
fn eighty_twenty() -> Vec<TokenSpec> {
    vec![
        TokenSpec::new(9, 8_000, 10_000_000_000_000, 8_000_000_000_000),
        TokenSpec::new(6, 2_000, 10_000_000_000, 8_000_000_000),
    ]
}

/// Weights 20/80 (direction 0 -> 1 sells the light token).
fn twenty_eighty() -> Vec<TokenSpec> {
    vec![
        TokenSpec::new(6, 2_000, 10_000_000_000, 8_000_000_000),
        TokenSpec::new(9, 8_000, 10_000_000_000_000, 8_000_000_000_000),
    ]
}

/// A 10-token pool: decimals 0, 6, 9 and 18, both token programs, weights
/// from 25% down to 5%.
fn ten_tokens() -> Vec<TokenSpec> {
    let specs = vec![
        TokenSpec::new(9, 2_500, 30_000_000_000_000, 24_000_000_000_000),
        TokenSpec::new(6, 1_500, 5_000_000_000_000, 4_000_000_000_000).t22(),
        TokenSpec::new(0, 1_000, 1_000_000, 800_000),
        TokenSpec::new(
            18,
            1_000,
            5_000_000_000_000_000_000,
            4_000_000_000_000_000_000,
        )
        .t22(),
        TokenSpec::new(6, 800, 7_000_000_000_000, 5_000_000_000_000),
        TokenSpec::new(9, 800, 900_000_000_000_000, 700_000_000_000_000).t22(),
        TokenSpec::new(0, 700, 50_000_000, 40_000_000).t22(),
        TokenSpec::new(
            18,
            700,
            9_000_000_000_000_000_000,
            7_000_000_000_000_000_000,
        ),
        TokenSpec::new(6, 500, 3_000_000_000_000, 2_000_000_000_000),
        TokenSpec::new(9, 500, 10_000_000_000_000, 8_000_000_000_000).t22(),
    ];
    assert_eq!(specs.iter().map(|s| s.weight).sum::<u64>(), 10_000);
    specs
}

/// A capped token (50% of the snapshot per window) selling into a deep
/// 9-decimal leg: about 4000 output atoms per input atom, so one more input
/// atom always moves the output.
fn capped_pair(w_in: u64, w_out: u64) -> Vec<TokenSpec> {
    vec![
        TokenSpec::new(6, w_in, 2_000_000_000_000, 1_600_000_000_000).cap(5_000),
        TokenSpec::new(9, w_out, 8_000_000_000_000_000, 7_200_000_000_000_000),
    ]
}

/// A surge curve on the input token of `capped_pair`.
#[derive(Clone, Copy)]
struct SurgeShape {
    name: &'static str,
    threshold: u16,
    low: u16,
    mid: u16,
    high: u16,
    kink: u8,
    w_in: u64,
    w_out: u64,
    protocol_fee_rate: u16,
    creator_fee_bps: u16,
}

impl SurgeShape {
    fn spec(&self, swap_fee_rate: u32) -> PoolSpec {
        let mut tokens = capped_pair(self.w_in, self.w_out);
        tokens[0] = tokens[0].surge(self.threshold, self.low, self.mid, self.high, self.kink);
        PoolSpec::new(swap_fee_rate, &tokens).fees(self.protocol_fee_rate, self.creator_fee_bps)
    }
}

const SURGE_SHAPES: [SurgeShape; 8] = [
    SurgeShape {
        name: "kinked",
        threshold: 8_000,
        low: 100,
        mid: 1_000,
        high: 3_000,
        kink: 90,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "no kink",
        threshold: 6_000,
        low: 0,
        mid: 0,
        high: 2_000,
        kink: 0,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "threshold 0",
        threshold: 0,
        low: 0,
        mid: 50,
        high: 5_000,
        kink: 50,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "threshold 99.9%",
        threshold: 9_990,
        low: 500,
        mid: 500,
        high: 10_000,
        kink: 0,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "high 100%",
        threshold: 5_000,
        low: 0,
        mid: 2_000,
        high: 10_000,
        kink: 75,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "low > 0 at the threshold",
        threshold: 5_000,
        low: 500,
        mid: 1_500,
        high: 4_000,
        kink: 80,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "80/20 weights",
        threshold: 7_500,
        low: 10,
        mid: 800,
        high: 4_000,
        kink: 95,
        w_in: 8_000,
        w_out: 2_000,
        protocol_fee_rate: DEFAULT_PROTOCOL_FEE_RATE,
        creator_fee_bps: 0,
    },
    SurgeShape {
        name: "protocol + creator shares",
        threshold: 6_000,
        low: 200,
        mid: 1_500,
        high: 4_000,
        kink: 80,
        w_in: 5_000,
        w_out: 5_000,
        protocol_fee_rate: 2_000,
        creator_fee_bps: 2_500,
    },
];

// ---------------------------------------------------------------------------
// 0. The program binary
// ---------------------------------------------------------------------------

#[test]
fn program_binary_is_the_pinned_production_build() {
    assert_eq!(
        std::fs::metadata(PROGRAM_SO).unwrap().len() as usize,
        PROGRAM_LEN,
        "{PROGRAM_SO} has the wrong size"
    );
    assert_eq!(
        sha256_hex(PROGRAM_SO),
        PROGRAM_SHA256,
        "{PROGRAM_SO} is not the pinned mainnet build"
    );
}

// ---------------------------------------------------------------------------
// 1. Exact parity on size grids
// ---------------------------------------------------------------------------

/// Two-token shapes (50/50, 80/20, 20/80) under every fee configuration:
/// zero and non-zero swap fee; protocol share 0 / default / 100%; creator
/// share 0 / mid / 100%. Both directions, a log grid of sizes each. Every
/// swap: exact payout, exact balance deltas, byte-identical pool account.
#[test]
fn two_token_shapes_match_the_program_on_size_grids() {
    const FEES: [(u32, u16, u16); 9] = [
        (0, 0, 0),
        (0, DEFAULT_PROTOCOL_FEE_RATE, 2_500),
        (3_000, 0, 0),
        (3_000, DEFAULT_PROTOCOL_FEE_RATE, 0),
        (3_000, DEFAULT_PROTOCOL_FEE_RATE, 2_500),
        (3_000, 10_000, 5_000),
        (3_000, 2_000, 10_000),
        (10_000, 0, 10_000),
        (10_000, 10_000, 0),
    ];
    let shapes: [(&str, Vec<TokenSpec>); 3] = [
        ("50/50", fifty_fifty()),
        ("80/20", eighty_twenty()),
        ("20/80", twenty_eighty()),
    ];
    for (name, tokens) in &shapes {
        for (fee, protocol, creator) in FEES {
            let mut fx = Fixture::new(&PoolSpec::new(fee, tokens).fees(protocol, creator));
            for (i, j) in [(0usize, 1usize), (1, 0)] {
                fx.sweep(i, j, 8);
            }
            let pool = fx.pool();
            let buckets: Vec<(u64, u64)> = (0..2)
                .map(|k| {
                    (
                        pool.tokens[k].dynamics.protocol_fees_owed,
                        pool.creator_fees_owed[k],
                    )
                })
                .collect();
            // Both legs were sold, so both input-side buckets filled when the
            // corresponding share is non-zero.
            for (protocol_owed, creator_owed) in buckets {
                assert_eq!(
                    protocol_owed > 0,
                    fee > 0 && protocol > 0,
                    "{name}: protocol bucket"
                );
                assert_eq!(
                    creator_owed > 0,
                    fee > 0 && protocol < 10_000 && creator > 0,
                    "{name}: creator bucket"
                );
            }
            assert_eq!(
                pool.surge_fees_owed, [0; 10],
                "{name}: no surge without a cap"
            );
        }
    }
}

/// The maximum token count with mixed decimals (0, 6, 9, 18) and both token
/// programs: a dozen directions, each on a size grid.
#[test]
fn ten_token_pool_matches_the_program_on_many_directions() {
    let mut fx = Fixture::new(&PoolSpec::new(4_000, &ten_tokens()).fees(2_000, 1_000));
    assert_eq!(fx.venue.get_token_info().len(), 10);
    assert_eq!(fx.venue.directions_num().len(), 90);
    for (k, info) in fx.venue.get_token_info().iter().enumerate() {
        assert_eq!(info.is_token_2022, fx.programs[k] == spl_token_2022::ID);
        assert_eq!(info.decimals as u8, fx.pool().token_decimals[k]);
    }
    let directions = [
        (0usize, 1usize),
        (1, 0),
        (2, 3),
        (3, 2),
        (4, 5),
        (5, 4),
        (6, 7),
        (7, 6),
        (8, 9),
        (9, 8),
        (0, 7),
        (3, 6),
    ];
    // Each sweep ends at the top of its range, which can leave the output
    // leg's LP balance at zero; every direction starts from the same state.
    let fresh = fx.snapshot();
    for (i, j) in directions {
        fx.sweep(i, j, 5);
        fx.restore(&fresh);
    }
}

// ---------------------------------------------------------------------------
// 2. Sell-off window
// ---------------------------------------------------------------------------

fn capped_plain(cap_pct: u16) -> PoolSpec {
    PoolSpec::new(
        3_000,
        &[
            TokenSpec::new(9, 5_000, 10_000_000_000_000, 8_000_000_000_000).cap(cap_pct),
            TokenSpec::new(6, 5_000, 10_000_000_000, 8_000_000_000),
        ],
    )
}

/// The largest passing input is exactly the reported partial-fill amount;
/// one more atom reverts with `MaxSelloffExceeded` (6049) on-chain and in
/// the port. A full window is a zero fill until it rotates.
#[test]
fn selloff_boundary_is_exact() {
    let mut fx = Fixture::new(&capped_plain(1_000));
    let cap = 10_000_000_000_000 / 10;
    assert_eq!(ErrorCode::MaxSelloffExceeded.code(), 6049);
    assert_eq!(selloff_headroom(&fx.pool(), 0, fx.now()), Ok(Some(cap)));
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        None,
        "no surge curve: no routing limit"
    );

    let probe = fx.quote(0, 1, u64::MAX / 8).unwrap();
    assert_partial(&probe, cap);
    assert!(probe.expected_output > 0);
    let (_, ub) = fx.venue.bounds(0, 1).unwrap();
    assert!(
        ub <= cap && cap - ub <= 100,
        "upper bound {ub} vs headroom {cap}"
    );

    fx.expect_revert(0, 1, cap + 1, ErrorCode::MaxSelloffExceeded);
    let (quote, outcome) = fx.check_swap(0, 1, cap);
    assert_eq!(quote.expected_output, probe.expected_output);
    let window = outcome.max_selloff_result.unwrap();
    assert_eq!(window.max_selloff_cap, cap);
    assert_eq!(window.effective_selloff, cap);
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!(d.current_selloff, cap);
    assert_eq!(d.selloff_vb_snapshot, 10_000_000_000_000);
    assert_eq!(d.window_start_timestamp, WINDOW_OPENED);

    // Window full: zero fill, no bounds, direction still declared.
    assert_eq!(selloff_headroom(&fx.pool(), 0, fx.now()), Ok(Some(0)));
    assert_partial(&fx.quote(0, 1, 1).unwrap(), 0);
    assert!(fx.venue.bounds(0, 1).is_err());
    assert!(fx.venue.directions_num().contains(&(0, 1)));
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
    // The uncapped direction is unaffected.
    fx.check_swap(1, 0, 1_000_000);
}

/// Sequential sells with a venue refresh between legs: each leg matches the
/// program, the window accumulates the NET inputs, the remainder executes
/// exactly, then the window is full.
#[test]
fn chunked_sells_track_the_window_between_refreshes() {
    let mut fx = Fixture::new(&capped_plain(2_000));
    let cap = 10_000_000_000_000 / 5;
    let parts = [cap / 4, cap / 3, cap / 7, 12_345_678_901];
    let mut sold = 0;
    for part in parts {
        let outcome = fx.execute(0, 1, part);
        sold += part;
        assert_eq!(outcome.max_selloff_result.unwrap().effective_selloff, sold);
        assert_eq!(fx.pool().tokens[0].dynamics.current_selloff, sold);
        assert_eq!(
            selloff_headroom(&fx.pool(), 0, fx.now()),
            Ok(Some(cap - sold))
        );
        assert_partial(&fx.quote(0, 1, cap).unwrap(), cap - sold);
    }
    fx.expect_revert(0, 1, cap - sold + 1, ErrorCode::MaxSelloffExceeded);
    fx.check_swap(0, 1, cap - sold);
    assert_eq!(fx.pool().tokens[0].dynamics.current_selloff, cap);
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
}

/// Clock moved past one and two periods: the window rotates, the carry-over
/// is weighted by the remaining fraction AND rescaled to the new snapshot
/// (the sells raised the virtual balance), then everything clears.
#[test]
fn window_rotation_rescales_the_carry_over() {
    let mut fx = Fixture::new(&PoolSpec::new(
        1_000,
        &[
            TokenSpec::new(9, 5_000, 1_000_000_000_000, 800_000_000_000).cap(3_000),
            TokenSpec::new(9, 5_000, 1_000_000_000_000, 800_000_000_000),
        ],
    ));
    let vb0 = 1_000_000_000_000u64;
    let cap0 = vb0 * 3 / 10;
    let sold0 = cap0 * 6 / 10;
    fx.check_swap(0, 1, sold0);
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!((d.selloff_vb_snapshot, d.current_selloff), (vb0, sold0));
    let vb1 = d.virtual_balance;
    assert!(vb1 > vb0);

    // One period + 10 s after the window opened: single rotation.
    fx.set_clock(WINDOW_OPENED + PERIOD as i64 + 10);
    fx.refresh();
    let rescaled = (sold0 as u128 * vb1 as u128).div_ceil(vb0 as u128);
    let weighted = rescaled * (PERIOD as u128 - 10) / PERIOD as u128;
    let cap1 = (vb1 as u128 * 3 / 10) as u64;
    let headroom = (cap1 as u128 - weighted) as u64;
    assert_eq!(
        selloff_headroom(&fx.pool(), 0, fx.now()),
        Ok(Some(headroom))
    );
    assert_partial(&fx.quote(0, 1, u64::MAX / 8).unwrap(), headroom);
    fx.expect_revert(0, 1, headroom + 1, ErrorCode::MaxSelloffExceeded);
    let (_, outcome) = fx.check_swap(0, 1, headroom / 2);
    let window = outcome.max_selloff_result.unwrap();
    assert_eq!(window.max_selloff_cap, cap1);
    assert_eq!(window.effective_selloff_before as u128, weighted);
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!(d.window_start_timestamp, WINDOW_OPENED + PERIOD as i64);
    assert_eq!(d.previous_selloff as u128, rescaled);
    assert_eq!(d.current_selloff, headroom / 2);
    assert_eq!(d.selloff_vb_snapshot, vb1);

    // Two periods later: both buckets cleared, fresh snapshot, full cap.
    let vb2 = d.virtual_balance;
    let later = WINDOW_OPENED + 3 * PERIOD as i64 + 5;
    fx.set_clock(later);
    fx.refresh();
    let cap2 = (vb2 as u128 * 3 / 10) as u64;
    assert_partial(&fx.quote(0, 1, u64::MAX / 8).unwrap(), cap2);
    fx.check_swap(0, 1, 123_456_789);
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!(d.previous_selloff, 0);
    assert_eq!(d.current_selloff, 123_456_789);
    assert_eq!(d.window_start_timestamp, later);
    assert_eq!(d.selloff_vb_snapshot, vb2);
}

/// `max_selloff_pct == 0`: no cap, no window bookkeeping, no routing limit.
#[test]
fn cap_disabled_leaves_the_window_untouched() {
    let mut tokens = capped_pair(5_000, 5_000);
    tokens[0] = tokens[0].surge(5_000, 100, 1_000, 3_000, 75);
    tokens[0].config.max_selloff_pct = 0;
    let mut fx = Fixture::new(&PoolSpec::new(3_000, &tokens));
    assert_eq!(fx.venue.fill_limit(0, 1), None);
    assert_eq!(selloff_headroom(&fx.pool(), 0, fx.now()), Ok(None));
    let before = fx.pool().tokens[0].dynamics;
    // Far beyond any cap a 50% window would allow.
    let (_, outcome) = fx.check_swap(0, 1, 1_500_000_000_000);
    assert!(outcome.max_selloff_result.is_none());
    assert_eq!(outcome.surge_fee_amount, 0);
    let after = fx.pool().tokens[0].dynamics;
    assert_eq!(after.current_selloff, before.current_selloff);
    assert_eq!(after.previous_selloff, before.previous_selloff);
    assert_eq!(after.selloff_vb_snapshot, before.selloff_vb_snapshot);
    assert_eq!(after.window_start_timestamp, before.window_start_timestamp);
}

/// `floor(1 * 9_999 / 10_000) == 0`: a cap that resolves to zero admits no
/// sell at all; the reverse direction still trades.
#[test]
fn cap_resolving_to_zero_blocks_every_sell() {
    let mut fx = Fixture::new(&PoolSpec::new(
        3_000,
        &[
            TokenSpec::new(6, 5_000, 9_999, 5_000).cap(1),
            TokenSpec::new(6, 5_000, 1_000_000_000, 800_000_000),
        ],
    ));
    assert_eq!(selloff_headroom(&fx.pool(), 0, fx.now()), Ok(Some(0)));
    assert_partial(&fx.quote(0, 1, 1).unwrap(), 0);
    assert_partial(&fx.quote(0, 1, 5_000).unwrap(), 0);
    assert!(fx.venue.bounds(0, 1).is_err());
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
    fx.check_swap(1, 0, 1_000_000);
}

/// An admin tightening the cap below the window's fill blocks every sell
/// until enough of the carry-over has decayed; the exact moment and size
/// follow the contract's weighted, rescaled carry-over.
#[test]
fn cap_tightened_below_the_carry_over() {
    let mut fx = Fixture::new(&capped_plain(1_000));
    let vb0 = 10_000_000_000_000u64;
    let sold = vb0 / 10 * 8 / 10;
    fx.check_swap(0, 1, sold);

    fx.update_pool(|p| p.tokens[0].config.max_selloff_pct = 500);
    assert_eq!(selloff_headroom(&fx.pool(), 0, fx.now()), Ok(Some(0)));
    assert_partial(&fx.quote(0, 1, 1).unwrap(), 0);
    assert!(fx.venue.bounds(0, 1).is_err());
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
    // The reverse direction trades, and buying token 0 rebases its window.
    fx.check_swap(1, 0, 1_000_000);
    let d = fx.pool().tokens[0].dynamics;
    assert!(d.selloff_vb_snapshot < vb0 && d.current_selloff < sold);

    // At the rotation the whole carry-over counts (rescaled from the window
    // snapshot to the live virtual balance): still above the new cap.
    fx.set_clock(WINDOW_OPENED + PERIOD as i64);
    fx.refresh();
    let vb1 = d.virtual_balance;
    let carry = (d.current_selloff as u128 * vb1 as u128).div_ceil(d.selloff_vb_snapshot as u128);
    let cap = vb1 as u128 * 500 / 10_000;
    assert!(carry > cap);
    assert_partial(&fx.quote(0, 1, 1).unwrap(), 0);
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);

    // Half a period later the weighted carry-over fits under the cap.
    fx.set_clock(WINDOW_OPENED + PERIOD as i64 + PERIOD as i64 / 2);
    fx.refresh();
    let weighted = carry * (PERIOD as u128 / 2) / PERIOD as u128;
    let headroom = (cap - weighted) as u64;
    assert!(headroom > 0);
    assert_eq!(
        selloff_headroom(&fx.pool(), 0, fx.now()),
        Ok(Some(headroom))
    );
    assert_partial(&fx.quote(0, 1, u64::MAX / 8).unwrap(), headroom);
    fx.expect_revert(0, 1, headroom + 1, ErrorCode::MaxSelloffExceeded);
    let (_, outcome) = fx.check_swap(0, 1, headroom);
    assert_eq!(
        outcome.max_selloff_result.unwrap().effective_selloff as u128,
        cap
    );
    assert_eq!(fx.pool().tokens[0].dynamics.previous_selloff as u128, carry);
}

/// Buying a capped token lowers its virtual balance, so its OPEN window is
/// rebased: snapshot floored, both buckets ceil-scaled, exact post-state.
#[test]
fn buying_a_capped_token_rescales_its_open_window() {
    let vb1 = 8_000_000_000_000_000u64;
    let (previous, current) = (50_000_000_000_000u64, 100_000_000_000_000u64);
    let mut fx = Fixture::new(&PoolSpec::new(
        3_000,
        &[
            TokenSpec::new(6, 5_000, 2_000_000_000_000, 1_600_000_000_000),
            TokenSpec::new(9, 5_000, vb1, 7_200_000_000_000_000)
                .cap(2_000)
                .surge(5_000, 100, 1_000, 3_000, 75)
                .window(previous, current, vb1),
        ],
    ));
    let (_, outcome) = fx.check_swap(0, 1, 50_000_000_000);
    let new_vb1 = vb1 - outcome.amount_out;
    let snapshot = (vb1 as u128 * new_vb1 as u128 / vb1 as u128) as u64;
    let d = fx.pool().tokens[1].dynamics;
    assert_eq!(d.virtual_balance, new_vb1);
    assert_eq!(d.selloff_vb_snapshot, snapshot);
    assert!(snapshot < vb1);
    assert_eq!(
        d.previous_selloff as u128,
        (previous as u128 * snapshot as u128).div_ceil(vb1 as u128)
    );
    assert_eq!(
        d.current_selloff as u128,
        (current as u128 * snapshot as u128).div_ceil(vb1 as u128)
    );
    assert_eq!(d.window_start_timestamp, WINDOW_OPENED);
    // The rescaled window then governs sells of that token exactly.
    let limit = surge_free_limit(&fx.pool(), 1, fx.now());
    assert_eq!(fx.venue.fill_limit(1, 0), Some(limit));
    fx.check_swap(1, 0, limit);
    fx.check_swap(0, 1, 70_000_000_000);
}

// ---------------------------------------------------------------------------
// 3. Surge fee
// ---------------------------------------------------------------------------

/// Every curve shape, across the whole window: sells in chunks from a fresh
/// window to the cap (refresh between legs) and single sells of every size
/// from one atom to the cap. Exact payout and exact post-state, including
/// the surge, creator and protocol buckets on the OUTPUT slot.
#[test]
fn surge_shapes_match_the_program_across_the_window() {
    for shape in SURGE_SHAPES {
        let mut fx = Fixture::new(&shape.spec(2_500));
        let cap = 2_000_000_000_000 / 2;
        let fresh = fx.snapshot();

        // Chunked across the window (threshold and kink crossed inside legs).
        let mut surged = 0;
        let mut sold = 0;
        let (mut lp, mut protocol, mut creator) = (0u64, 0u64, 0u64);
        for k in 1..=10u64 {
            let amount = cap * k / 10 - sold;
            let outcome = fx.execute(0, 1, amount);
            sold += amount;
            lp += outcome.surge_fee_lp_amount;
            protocol += outcome.surge_protocol_fee_amount;
            creator += outcome.surge_creator_fee_amount;
            if outcome.surge_fee_amount > 0 {
                surged += 1;
                assert_eq!(
                    outcome.amount_out_user,
                    outcome.amount_out - outcome.surge_fee_amount
                );
                assert_eq!(
                    outcome.surge_fee_amount,
                    outcome.surge_fee_lp_amount
                        + outcome.surge_protocol_fee_amount
                        + outcome.surge_creator_fee_amount
                );
            }
            let pool = fx.pool();
            assert_eq!(pool.surge_fees_owed[1], lp, "{}", shape.name);
            assert_eq!(
                pool.tokens[1].dynamics.protocol_fees_owed, protocol,
                "{}",
                shape.name
            );
            assert_eq!(pool.creator_fees_owed[1], creator, "{}", shape.name);
            assert_eq!(pool.tokens[0].dynamics.current_selloff, sold);
        }
        assert!(
            surged > 0,
            "{}: no leg crossed into the surge zone",
            shape.name
        );
        assert!(lp > 0, "{}: no LP surge share", shape.name);
        assert_eq!(protocol > 0, shape.protocol_fee_rate > 0, "{}", shape.name);
        assert_eq!(creator > 0, shape.creator_fee_bps > 0, "{}", shape.name);
        fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
        // The output token's vault still backs its LP balance and buckets.
        let pool = fx.pool();
        assert_eq!(
            fx.vault_balance(1),
            pool.tokens[1].dynamics.actual_balance + pool.fees_owed_total(1).unwrap()
        );

        // Single sells of every size from a fresh window.
        let mut surged = 0;
        for amount in grid(1, cap, 10) {
            fx.restore(&fresh);
            let outcome = fx.execute(0, 1, amount);
            if outcome.surge_fee_amount > 0 {
                surged += 1;
            }
        }
        assert!(
            surged > 0,
            "{}: no single sell crossed the threshold",
            shape.name
        );
    }
}

/// The routing policy on every shape: the venue's limit is
/// `floor(cap * threshold / 10_000) - before`; the program charges no surge
/// at the limit and a positive surge one atom past it when the low rate is
/// non-zero (the surge is `ceil` of the taxed OUTPUT times the rate, so one
/// extra input atom is only taxable when it moves the output by at least one
/// atom; these pools pay thousands of output atoms per input atom); every
/// request beyond the limit is a partial fill of exactly the limit; a window
/// already in the surge zone gives a zero fill while the reverse direction
/// keeps quoting.
#[test]
fn surge_routing_policy_admits_only_the_zero_surge_prefix() {
    for shape in SURGE_SHAPES {
        let mut fx = Fixture::new(&shape.spec(2_500));
        let cap = 2_000_000_000_000 / 2;
        let limit = (cap as u128 * shape.threshold as u128 / 10_000) as u64;
        assert_eq!(
            surge_free_limit(&fx.pool(), 0, fx.now()),
            limit,
            "{}",
            shape.name
        );
        assert_eq!(fx.venue.fill_limit(0, 1), Some(limit), "{}", shape.name);
        let fresh = fx.snapshot();

        if limit > 0 {
            let at_limit = fx.quote(0, 1, limit).unwrap();
            assert!(!at_limit.not_enough_liquidity, "{}", shape.name);
            let (_, ub) = fx.venue.bounds(0, 1).unwrap();
            assert!(ub <= limit && limit - ub <= 100, "{}: ub {ub}", shape.name);
            for requested in [limit + 1, cap, cap + 1, u64::MAX / 8] {
                let q = fx.quote(0, 1, requested).unwrap();
                assert_partial(&q, limit);
                assert_eq!(
                    q.expected_output, at_limit.expected_output,
                    "{}",
                    shape.name
                );
                assert_eq!(q.price, at_limit.price, "{}", shape.name);
            }
            let (_, outcome) = fx.check_swap(0, 1, limit);
            assert_eq!(outcome.surge_fee_amount, 0, "{}", shape.name);
            fx.restore(&fresh);
        }
        let past = fx.execute(0, 1, limit + 1);
        if shape.low > 0 {
            assert!(
                past.surge_fee_amount > 0,
                "{}: no surge one atom past the limit",
                shape.name
            );
            assert!(past.amount_out_user < past.amount_out);
            assert_eq!(fx.pool().surge_fees_owed[1], past.surge_fee_lp_amount);
        }
        // Now in the surge zone: zero fill one way, exact quotes the other.
        assert_eq!(fx.venue.fill_limit(0, 1), Some(0), "{}", shape.name);
        assert_partial(&fx.quote(0, 1, 1).unwrap(), 0);
        assert!(fx.venue.bounds(0, 1).is_err());
        assert!(fx.venue.directions_num().contains(&(0, 1)));
        let spot = fx.quote(0, 1, 0).unwrap();
        assert_eq!((spot.amount, spot.expected_output), (0, 0));
        assert!(spot.price > 0.0);
        fx.check_swap(1, 0, 1_000_000_000_000);
        fx.restore(&fresh);
    }
}

// ---------------------------------------------------------------------------
// 4. Kill switches and limits
// ---------------------------------------------------------------------------

/// Pool disabled / swaps disabled: `InactivePoolError` from the venue (also
/// at zero size), the matching custom error from the program.
#[test]
fn pool_and_swap_kill_switches() {
    type Case = (&'static str, fn(&mut CofferPool), ErrorCode);
    let cases: [Case; 2] = [
        (
            "pool disabled",
            |p| p.pool_enabled = false,
            ErrorCode::PoolDisabled,
        ),
        (
            "swaps disabled",
            |p| p.swaps_enabled = false,
            ErrorCode::SwapsDisabled,
        ),
    ];
    for (name, patch, code) in cases {
        let mut fx = Fixture::with_pool(&PoolSpec::new(3_000, &fifty_fifty()), patch);
        for amount in [0, 1_000, u64::MAX] {
            assert!(
                matches!(
                    fx.quote(0, 1, amount),
                    Err(TradingVenueError::InactivePoolError(..))
                ),
                "{name}"
            );
        }
        assert!(fx.venue.bounds(0, 1).is_err(), "{name}");
        assert_eq!(fx.venue.directions_num(), vec![(0, 1), (1, 0)]);
        fx.expect_revert(0, 1, 1_000, code);
        fx.expect_revert(1, 0, 1_000, code);
    }
}

/// A deactivated token cannot be sold; buying it stays exact.
#[test]
fn inactive_input_token() {
    let mut tokens = fifty_fifty();
    tokens[0] = tokens[0].inactive();
    let mut fx = Fixture::new(&PoolSpec::new(3_000, &tokens));
    assert!(is_amm_error(&fx.quote(0, 1, 1_000), "TokenInactive"));
    assert!(
        fx.quote(0, 1, 0).is_err(),
        "no spot price for a paused input"
    );
    assert!(fx.venue.bounds(0, 1).is_err());
    fx.expect_revert(0, 1, 1_000, ErrorCode::TokenInactive);
    fx.sweep(1, 0, 5);
}

/// A sidelined output (`actual_balance == 0`) has nothing to pay: zero fill
/// from the venue, `InsufficientLiquidity` from the program; selling it is
/// allowed (that is how an empty leg is revived).
#[test]
fn sidelined_output_token() {
    let mut fx = Fixture::new(&PoolSpec::new(
        3_000,
        &[
            TokenSpec::new(6, 5_000, 1_000_000_000_000, 800_000_000_000),
            TokenSpec::new(6, 5_000, 500_000_000_000, 0),
        ],
    ));
    assert_eq!(fx.vault_balance(1), 0);
    for amount in [1, 1_000, 1_000_000_000_000] {
        assert_partial(&fx.quote(0, 1, amount).unwrap(), 0);
    }
    assert!(fx.venue.bounds(0, 1).is_err());
    fx.expect_revert(0, 1, 1_000, ErrorCode::InsufficientLiquidity);
    // Reviving the leg: the sold atoms become its LP balance.
    let (_, outcome) = fx.check_swap(1, 0, 1_000_000);
    assert_eq!(
        fx.pool().tokens[1].dynamics.actual_balance,
        outcome.amount_in_after_protocol_fees
    );
    assert!(!fx.quote(0, 1, 1_000).unwrap().not_enough_liquidity);
    fx.check_swap(0, 1, 1_000);
}

/// Curve output above the LP-owned balance: the partial-fill amount is the
/// largest input the program accepts, one more atom reverts with
/// `AmountOutExceedsBalance`, and the boundary swap is exact. Owed buckets in
/// the vault are not available to swaps.
#[test]
fn output_capped_by_the_lp_balance() {
    let mut fx = Fixture::new(&PoolSpec::new(
        2_000,
        &[
            TokenSpec::new(9, 5_000, 1_000_000_000_000, 800_000_000_000),
            TokenSpec::new(6, 5_000, 1_000_000_000_000, 2_000_000).owed(50_000_000, 7_000, 3_000),
        ],
    ));
    assert_eq!(fx.vault_balance(1), 2_000_000 + 50_000_000 + 7_000 + 3_000);
    let q = fx.quote(0, 1, 1_000_000_000_000).unwrap();
    assert!(q.not_enough_liquidity);
    let max_in = q.amount;
    assert!(max_in > 0 && q.expected_output <= 2_000_000);
    let (_, ub) = fx.venue.bounds(0, 1).unwrap();
    assert!(ub <= max_in && max_in - ub <= 100);
    fx.expect_revert(0, 1, max_in + 1, ErrorCode::AmountOutExceedsBalance);
    let (quote, outcome) = fx.check_swap(0, 1, max_in);
    assert_eq!(quote.expected_output, q.expected_output);
    assert!(outcome.amount_out <= 2_000_000);
    let pool = fx.pool();
    assert_eq!(
        pool.tokens[1].dynamics.actual_balance,
        2_000_000 - outcome.amount_out
    );
    assert_eq!(pool.tokens[1].dynamics.protocol_fees_owed, 50_000_000);
    assert_eq!(pool.creator_fees_owed[1], 7_000);
    assert_eq!(pool.surge_fees_owed[1], 3_000);
}

/// The vault holds less than `actual + owed buckets` (drift): the payout is
/// bounded by `vault - owed` with `InsufficientLiquidity`, before the LP
/// balance itself would bind.
#[test]
fn output_capped_by_the_vault_minus_owed_buckets() {
    let shortfall = 300_000u64;
    let mut fx = Fixture::new(&PoolSpec::new(
        2_000,
        &[
            TokenSpec::new(9, 5_000, 1_000_000_000_000, 800_000_000_000),
            TokenSpec::new(6, 5_000, 1_000_000_000_000, 2_000_000)
                .owed(40_000, 20_000, 10_000)
                .shortfall(shortfall),
        ],
    ));
    let lp_owned = 2_000_000 - shortfall;
    assert_eq!(fx.vault_balance(1), lp_owned + 70_000);
    let q = fx.quote(0, 1, 1_000_000_000_000).unwrap();
    assert!(q.not_enough_liquidity);
    let max_in = q.amount;
    assert!(q.expected_output <= lp_owned);
    // One atom more: the curve output still fits the LP balance but not the
    // vault, so the vault check fires.
    assert_eq!(
        fx.venue.quote_onchain(0, 1, max_in + 1, 0).unwrap_err(),
        ErrorCode::InsufficientLiquidity
    );
    fx.expect_revert(0, 1, max_in + 1, ErrorCode::InsufficientLiquidity);
    let (_, outcome) = fx.check_swap(0, 1, max_in);
    assert!(outcome.amount_out <= lp_owned);
    assert_eq!(fx.vault_balance(1), lp_owned + 70_000 - outcome.amount_out);
}

/// A slot whose virtual balance does not exceed its LP balance fails every
/// swap on the pool with `VirtualBalanceNotAboveActual`, whichever pair.
#[test]
fn broken_concentration_slot_blocks_every_swap() {
    let mut fx = Fixture::new(&PoolSpec::new(
        3_000,
        &[
            TokenSpec::new(6, 4_000, 1_000_000_000_000, 800_000_000_000),
            TokenSpec::new(6, 4_000, 1_000_000_000_000, 800_000_000_000),
            TokenSpec::new(6, 2_000, 5_000_000, 5_000_000),
        ],
    ));
    for (i, j) in [(0usize, 1usize), (1, 0), (0, 2), (2, 1)] {
        assert!(is_amm_error(
            &fx.quote(i, j, 1_000_000),
            "VirtualBalanceNotAboveActual"
        ));
        assert!(fx.venue.bounds(i as u8, j as u8).is_err());
        fx.expect_revert(i, j, 1_000_000, ErrorCode::VirtualBalanceNotAboveActual);
    }
    // One atom of virtual headroom restores the pool.
    fx.update_pool(|p| p.tokens[2].dynamics.virtual_balance = 5_000_001);
    fx.check_swap(0, 1, 1_000_000);
}

/// The top of a direction's range is the pool's u64 balance ceiling: the
/// checked `virtual_balance` update overflows one atom past it, on-chain and
/// in the port, at exactly the same input.
#[test]
fn u64_balance_ceiling_is_exact() {
    let room = 1_000_000u64;
    let mut fx = Fixture::new(&PoolSpec::new(
        0,
        &[
            TokenSpec::new(6, 5_000, u64::MAX - room, 10_000_000),
            // Comparable depth on the other side so `room` atoms still
            // produce output: the ceiling, not rounding, binds.
            TokenSpec::new(6, 5_000, u64::MAX / 2, 1_000_000_000_000),
        ],
    ));
    assert!(!fx.quote(0, 1, room).unwrap().not_enough_liquidity);
    assert!(matches!(
        fx.quote(0, 1, room + 1),
        Err(TradingVenueError::MathError(_))
    ));
    let (_, ub) = fx.venue.bounds(0, 1).unwrap();
    assert!(ub <= room && room - ub <= 100, "ub {ub} vs ceiling {room}");
    fx.expect_revert(0, 1, room + 1, ErrorCode::MathOverflow);
    fx.check_swap(0, 1, room);
    assert_eq!(fx.pool().tokens[0].dynamics.virtual_balance, u64::MAX);
    assert!(fx.venue.bounds(0, 1).is_err());
}

/// Dust: on a fee pool the ceil-rounded fee eats a one-atom input whole
/// (output 0, the atom lands in the fee buckets); on a zero-fee pool every
/// atom reaches the curve. The boundary search skips zero-output sizes.
#[test]
fn dust_inputs_and_fee_rounding() {
    let deep = [
        TokenSpec::new(6, 5_000, 1_000_000_000_000, 800_000_000_000),
        TokenSpec::new(9, 5_000, 1_000_000_000_000_000, 800_000_000_000_000),
    ];
    for (protocol, creator) in [(0u16, 0u16), (DEFAULT_PROTOCOL_FEE_RATE, 0), (2_000, 5_000)] {
        let mut fx = Fixture::new(&PoolSpec::new(3_000, &deep).fees(protocol, creator));
        let q = fx.quote(0, 1, 1).unwrap();
        assert_eq!(
            (q.amount, q.expected_output, q.not_enough_liquidity),
            (1, 0, false)
        );
        let outcome = fx.execute(0, 1, 1);
        assert_eq!(outcome.fee_amount, 1);
        assert_eq!(
            (outcome.amount_in_after_fee, outcome.amount_out_received),
            (0, 0)
        );
        let pool = fx.pool();
        let protocol_cut = u64::from(protocol > 0);
        assert_eq!(pool.tokens[0].dynamics.protocol_fees_owed, protocol_cut);
        assert_eq!(
            pool.creator_fees_owed[0], 0,
            "floor of a sub-atom creator share"
        );
        // The LP share of the fee (if any) stays in the reserves.
        assert_eq!(
            pool.tokens[0].dynamics.virtual_balance,
            1_000_000_000_000 + 1 - protocol_cut
        );
        for amount in [2u64, 3, 7, 333, 334, 335, 667, 1_000, 1_001] {
            fx.check_swap(0, 1, amount);
        }
        let (lb, _) = fx.venue.bounds(0, 1).unwrap();
        assert!(lb >= 2, "lb {lb}");
    }

    let mut fx = Fixture::new(&PoolSpec::new(0, &deep).fees(2_000, 5_000));
    for amount in [1u64, 2, 3, 1_000, 999_999_999] {
        let (q, outcome) = fx.check_swap(0, 1, amount);
        assert_eq!(outcome.fee_amount, 0);
        assert!(q.expected_output > 0);
    }
    assert_eq!(fx.pool().tokens[0].dynamics.protocol_fees_owed, 0);
    assert_eq!(fx.venue.bounds(0, 1).unwrap().0, 1);
}

/// Zero amount (venue: zero quote with a positive spot price; program:
/// `ZeroAmount`), `ExactOut`, an unknown mint, the same mint on both sides
/// (program: `InvalidTokenIndex`), and the slippage floor.
#[test]
fn zero_amount_exact_out_bad_mints_and_slippage() {
    let mut fx = Fixture::new(&PoolSpec::new(3_000, &fifty_fifty()));
    let zero = fx.quote(0, 1, 0).unwrap();
    assert_eq!(
        (zero.amount, zero.expected_output, zero.not_enough_liquidity),
        (0, 0, false)
    );
    assert!(zero.price > 0.0 && zero.price.is_finite());
    fx.expect_revert(0, 1, 0, ErrorCode::ZeroAmount);

    let exact_out = QuoteRequest {
        swap_type: SwapType::ExactOut,
        ..fx.request(0, 1, 1_000)
    };
    assert!(matches!(
        fx.venue.quote(exact_out.clone()),
        Err(TradingVenueError::ExactOutNotSupported)
    ));
    assert!(matches!(
        fx.venue
            .generate_swap_instruction(exact_out, fx.user.pubkey()),
        Err(TradingVenueError::ExactOutNotSupported)
    ));

    let stranger = fixture_key("stranger", 0);
    for request in [
        QuoteRequest {
            input_mint: stranger,
            ..fx.request(0, 1, 1_000)
        },
        QuoteRequest {
            output_mint: stranger,
            ..fx.request(0, 1, 1_000)
        },
        fx.request(0, 0, 1_000),
    ] {
        assert!(matches!(
            fx.venue.quote(request.clone()),
            Err(TradingVenueError::InvalidMint(_))
        ));
        assert!(matches!(
            fx.venue
                .generate_swap_instruction(request, fx.user.pubkey()),
            Err(TradingVenueError::InvalidMint(_))
        ));
    }
    // The program's own answer to the same index on both sides.
    assert_eq!(
        fx.venue.quote_onchain(0, 0, 1_000, 0).unwrap_err(),
        ErrorCode::InvalidTokenIndex
    );
    let accounts = SwapAccounts {
        pool: fx.pool_key,
        token_mint_in: fx.mints[0],
        token_mint_out: fx.mints[0],
        user_token_account_in: fx.user_ata(0),
        user_token_account_out: fx.user_ata(0),
        vault_in: fx.vault(0),
        vault_out: fx.vault(0),
        user: fx.user.pubkey(),
        token_program_in: fx.programs[0],
        token_program_out: fx.programs[0],
    };
    let same = swap_instruction(COFFER_PROGRAM_ID, &accounts, 1_000, 0, 0, 0);
    assert_eq!(fx.send(same), Err(ErrorCode::InvalidTokenIndex.code()));

    // Slippage: the floor is checked on what the user receives.
    let received = fx
        .venue
        .quote_onchain(0, 1, 1_000_000, 0)
        .unwrap()
        .amount_out_received;
    assert!(fx.venue.quote_onchain(0, 1, 1_000_000, received).is_ok());
    assert_eq!(
        fx.venue
            .quote_onchain(0, 1, 1_000_000, received + 1)
            .unwrap_err(),
        ErrorCode::SlippageExceeded
    );
    let mut tight = fx.instruction(0, 1, 1_000_000);
    tight.data[16..24].copy_from_slice(&(received + 1).to_le_bytes());
    assert_eq!(fx.send(tight), Err(ErrorCode::SlippageExceeded.code()));
    let mut floor = fx.instruction(0, 1, 1_000_000);
    floor.data[16..24].copy_from_slice(&received.to_le_bytes());
    let before = fx.user_balance(1);
    fx.send(floor).unwrap();
    assert_eq!(fx.user_balance(1) - before, received);
}

// ---------------------------------------------------------------------------
// 5. State moving under the venue
// ---------------------------------------------------------------------------

/// Pool bytes rewritten between refreshes (range-manager and admin writes):
/// every cached curve and policy parameter follows the new state and the
/// next swap is exact.
#[test]
fn state_moving_under_the_venue() {
    let mut tokens = capped_pair(5_000, 5_000);
    tokens[0] = tokens[0].surge(5_000, 100, 1_000, 3_000, 75);
    let mut fx = Fixture::new(&PoolSpec::new(3_000, &tokens));
    let cap = 2_000_000_000_000 / 2;
    assert_eq!(fx.venue.fill_limit(0, 1), Some(cap / 2));
    fx.check_swap(0, 1, 100_000_000_000);
    let limit = fx.venue.fill_limit(0, 1);
    assert_eq!(limit, Some(cap / 2 - 100_000_000_000));
    let price = fx.quote(0, 1, 1_000_000).unwrap().price;

    // Range manager: virtual balances and weights move. The open window
    // keeps its snapshot, so the routing limit does not move with them.
    fx.update_pool(|p| {
        p.range_manager_enabled = true;
        p.tokens[0].dynamics.virtual_balance *= 2;
        p.tokens[1].dynamics.virtual_balance *= 2;
        p.tokens[0].config.normalized_weight = 6_000;
        p.tokens[1].config.normalized_weight = 4_000;
    });
    assert_eq!(fx.venue.fill_limit(0, 1), limit);
    assert_ne!(fx.quote(0, 1, 1_000_000).unwrap().price, price);
    fx.check_swap(0, 1, 1_000_000);
    fx.check_swap(1, 0, 1_000_000_000_000);

    // Surge reconfiguration: the limit follows the new threshold at once.
    fx.update_pool(|p| p.tokens[0].config.variable_fee_threshold_pct = 2_000);
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        Some(surge_free_limit(&fx.pool(), 0, fx.now()))
    );
    // Spelled out: the buy of token 0 above rebased its open window, so the
    // cap and the fill come from the rescaled row, not the initial balance.
    let d = fx.pool().tokens[0].dynamics;
    assert!(d.selloff_vb_snapshot < 2_000_000_000_000);
    let cap_now = d.selloff_vb_snapshot / 2;
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        Some(cap_now / 5 - d.current_selloff)
    );
    fx.check_swap(0, 1, 50_000_000_000);

    // Token deactivated, then reactivated.
    fx.update_pool(|p| p.tokens[0].config.is_active = false);
    assert!(is_amm_error(&fx.quote(0, 1, 1_000), "TokenInactive"));
    fx.expect_revert(0, 1, 1_000, ErrorCode::TokenInactive);
    fx.check_swap(1, 0, 1_000_000_000_000);
    fx.update_pool(|p| p.tokens[0].config.is_active = true);
    fx.check_swap(0, 1, 1_000_000);

    // Fee rate, protocol share and creator share changed.
    fx.update_pool(|p| {
        p.swap_fee_rate = 10_000;
        p.protocol_fee_rate = 5_000;
        p.creator_fee_bps = 3_000;
    });
    let (_, outcome) = fx.check_swap(0, 1, 1_000_000);
    assert_eq!(outcome.fee_amount, 10_000);
    assert_eq!(outcome.protocol_fee_amount, 5_000);
    assert_eq!(outcome.creator_fee_amount, 1_500);

    // Surge curve switched off: no routing limit, the cap alone binds.
    fx.update_pool(|p| p.tokens[0].config.variable_fee_slope_high_pct = 0);
    assert_eq!(fx.venue.fill_limit(0, 1), None);
    let headroom = selloff_headroom(&fx.pool(), 0, fx.now()).unwrap().unwrap();
    assert!(!fx.quote(0, 1, headroom).unwrap().not_enough_liquidity);
    assert_partial(&fx.quote(0, 1, headroom + 1).unwrap(), headroom);
    let (_, outcome) = fx.check_swap(0, 1, headroom / 2);
    assert_eq!(outcome.surge_fee_amount, 0);

    // Cap switched off: no window bookkeeping at all; then back on.
    fx.update_pool(|p| {
        p.tokens[0].config.variable_fee_slope_high_pct = 3_000;
        p.tokens[0].config.max_selloff_pct = 0;
    });
    assert_eq!(fx.venue.fill_limit(0, 1), None);
    let (_, outcome) = fx.check_swap(0, 1, 100_000_000_000);
    assert!(outcome.max_selloff_result.is_none());
    fx.update_pool(|p| p.tokens[0].config.max_selloff_pct = 5_000);
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        Some(surge_free_limit(&fx.pool(), 0, fx.now()))
    );

    // The sells above pushed the window into the surge zone.
    assert_eq!(fx.venue.fill_limit(0, 1), Some(0));

    // A fresh window after two periods adopts the moved virtual balance.
    let vb = fx.pool().tokens[0].dynamics.virtual_balance;
    fx.set_clock(NOW + 2 * PERIOD as i64);
    fx.refresh();
    let expected = (vb as u128 / 2 * 2_000 / 10_000) as u64;
    assert_eq!(fx.venue.fill_limit(0, 1), Some(expected));
    fx.check_swap(0, 1, expected / 2);
    assert_eq!(fx.venue.fill_limit(0, 1), Some(expected - expected / 2));

    // Liquidity scaled (as `add_liquidity` does: reserves, snapshot and
    // window buckets together), vault included: the prefix scales with it.
    let scaled_vault = fx.vault_balance(0) * 2;
    fx.update_pool(|p| {
        for slot in p.tokens.iter_mut().take(2) {
            slot.dynamics.virtual_balance *= 2;
            slot.dynamics.actual_balance *= 2;
            slot.dynamics.selloff_vb_snapshot *= 2;
            slot.dynamics.previous_selloff *= 2;
            slot.dynamics.current_selloff *= 2;
        }
    });
    fx.set_vault_balance(0, scaled_vault);
    let scaled_vault = fx.vault_balance(1) * 2;
    fx.set_vault_balance(1, scaled_vault);
    fx.refresh();
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        Some(surge_free_limit(&fx.pool(), 0, fx.now()))
    );
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!(d.selloff_vb_snapshot, 2 * vb);
    assert_eq!(d.current_selloff, 2 * (expected / 2));
    assert_eq!(
        fx.venue.fill_limit(0, 1),
        Some(d.selloff_vb_snapshot / 2 / 5 - d.current_selloff)
    );
    fx.check_swap(0, 1, 10_000_000_000);
    fx.check_swap(1, 0, 10_000_000_000_000);
    fx.check_swap(0, 1, fx.venue.fill_limit(0, 1).unwrap());
    assert_eq!(fx.venue.fill_limit(0, 1), Some(0));
}

/// The venue is only as fresh as its last `update_state`: a swap landing
/// after the window rotated executes against the block clock. The port
/// evaluated at the block time reproduces that execution exactly, while the
/// stale venue (still at its refresh clock) under-reports the fillable size.
#[test]
fn stale_clock_port_at_block_time_reproduces_execution() {
    let mut fx = Fixture::new(&capped_plain(1_000));
    let vb0 = 10_000_000_000_000u64;
    let cap0 = vb0 / 10;
    fx.check_swap(0, 1, cap0 * 9 / 10);
    let stale_headroom = cap0 / 10;
    assert_eq!(
        selloff_headroom(fx.venue.pool(), 0, fx.venue.now()),
        Ok(Some(stale_headroom))
    );

    // The chain moves one period on; the venue is not refreshed.
    let block_time = WINDOW_OPENED + PERIOD as i64 + 10;
    fx.set_clock(block_time);
    assert_eq!(fx.venue.now(), NOW);
    let pool = fx.pool();
    let headroom = selloff_headroom(&pool, 0, block_time).unwrap().unwrap();
    assert!(headroom > stale_headroom);

    let stale = fx.quote(0, 1, headroom).unwrap();
    assert_partial(&stale, stale_headroom);

    let env = SwapEnv {
        decimals_in: 9,
        decimals_out: 6,
        transfer_fee_in: EpochTransferFee::NONE,
        transfer_fee_out: EpochTransferFee::NONE,
        vault_out_amount: fx.vault_balance(1),
        now: block_time,
    };
    let outcome = quote_exact_in(&pool, headroom, 0, 0, 1, &env).unwrap();
    let mut predicted = pool;
    apply_swap(&mut predicted, 0, 1, &outcome).unwrap();
    assert_eq!(fx.swap(0, 1, headroom), Ok(outcome.amount_out_received));
    assert_eq!(fx.pool_bytes(), predicted.to_account_data());
    let d = fx.pool().tokens[0].dynamics;
    assert_eq!(d.window_start_timestamp, WINDOW_OPENED + PERIOD as i64);
    assert_eq!(d.current_selloff, headroom);
    // Refreshed, the venue agrees with the chain again.
    fx.refresh();
    assert_eq!(
        selloff_headroom(fx.venue.pool(), 0, fx.venue.now()),
        Ok(Some(0))
    );
    fx.expect_revert(0, 1, 1, ErrorCode::MaxSelloffExceeded);
}

// ---------------------------------------------------------------------------
// 6. Titan interface invariants
// ---------------------------------------------------------------------------

/// The shared suite's pricing checks (`tests/common/mod.rs`) on one
/// direction: bounds, monotone output, positive non-increasing price and,
/// when `mvt` is set, the mean-value bracket with the shared tolerance.
fn assert_pricing_invariants(fx: &Fixture, i: u8, j: u8, mvt: bool, name: &str) {
    const PRICE_REL_TOL: f64 = 1e-3;
    const REL_TOL: f64 = 1e-5;
    const OUT_QUANTUM: f64 = 2.0;
    let (lb, ub) = fx.venue.bounds(i, j).unwrap();
    assert!(lb < ub, "{name} {i}->{j}: bounds {lb} {ub}");
    let points = grid(lb, ub, 64);
    let quotes: Vec<QuoteResult> = points
        .iter()
        .map(|&x| {
            let q = fx.quote(i as usize, j as usize, x).unwrap();
            assert!(!q.not_enough_liquidity, "{name} {i}->{j}: partial at {x}");
            assert!(q.expected_output > 0 && q.price > 0.0 && q.price.is_finite());
            q
        })
        .collect();
    for pair in quotes.windows(2) {
        let (qa, qb) = (&pair[0], &pair[1]);
        let (a, b) = (qa.amount, qb.amount);
        assert!(
            qb.expected_output >= qa.expected_output,
            "{name} {i}->{j}: output fell on [{a}, {b}]"
        );
        assert!(
            qb.price <= qa.price * (1.0 + PRICE_REL_TOL),
            "{name} {i}->{j}: price rose on [{a}, {b}]"
        );
        if !mvt || qb.expected_output == qa.expected_output {
            continue;
        }
        let chord = (qb.expected_output - qa.expected_output) as f64 / (b - a) as f64;
        let atol = OUT_QUANTUM / (b - a) as f64;
        assert!(
            qb.price <= qa.price * (1.0 + REL_TOL),
            "{name} {i}->{j}: f'({a})={} < f'({b})={}",
            qa.price,
            qb.price
        );
        assert!(
            chord <= qa.price * (1.0 + REL_TOL) + atol,
            "{name} {i}->{j}: chord {chord} above left price {} on [{a}, {b}]",
            qa.price
        );
        assert!(
            chord >= qb.price * (1.0 - REL_TOL) - atol,
            "{name} {i}->{j}: chord {chord} below right price {} on [{a}, {b}]",
            qb.price
        );
    }
}

/// Monotone output, positive non-increasing price and the mean-value bracket
/// on the admitted domain of several pools.
///
/// The mean-value check tolerates two output atoms per interval. With a
/// non-zero swap fee the input fee is CEIL-rounded, so between two sizes the
/// effective curve input can move by one atom less than the sizes did; that
/// shifts the realised output by up to one marginal input atom's worth,
/// i.e. about `price` output atoms. Directions whose marginal price is at
/// most one output atom per input atom therefore pass with the fee on, while
/// directions paying thousands of output atoms per input atom (6 -> 9
/// decimals) can breach the two-atom slack by fee rounding alone. Those are
/// checked on a zero-fee pool, which isolates the policy from the rounding.
#[test]
fn titan_pricing_invariants_hold_on_the_admitted_domain() {
    // Fee pools priced near one output atom per input atom in BOTH
    // directions (the 80/20 pool holds a quarter of the heavy token's depth
    // on the light side, so both spot prices are one).
    let balanced_fee_pools: [(&str, PoolSpec); 2] = [
        (
            "50/50 fee",
            PoolSpec::new(
                3_000,
                &[
                    TokenSpec::new(9, 5_000, 4_000_000_000_000, 3_000_000_000_000),
                    TokenSpec::new(9, 5_000, 4_000_000_000_000, 3_000_000_000_000),
                ],
            )
            .fees(2_000, 2_500),
        ),
        (
            "80/20 fee",
            PoolSpec::new(
                3_000,
                &[
                    TokenSpec::new(9, 8_000, 4_000_000_000_000, 3_000_000_000_000),
                    TokenSpec::new(9, 2_000, 1_000_000_000_000, 800_000_000_000),
                ],
            ),
        ),
    ];
    for (name, spec) in &balanced_fee_pools {
        let fx = Fixture::new(spec);
        for (i, j) in fx.venue.directions_num() {
            assert_pricing_invariants(&fx, i, j, true, name);
        }
    }
    // Skewed prices (about 4000 output atoms per input atom one way) on
    // zero-fee pools, including the zero-surge prefix of capped tokens.
    for (name, w_in, w_out, threshold) in [
        ("50/50 zero fee", 5_000, 5_000, 10_000),
        ("50/50 zero fee, surge 80%", 5_000, 5_000, 8_000),
        ("80/20 zero fee, surge 60%", 8_000, 2_000, 6_000),
        ("20/80 zero fee, surge 30%", 2_000, 8_000, 3_000),
    ] {
        let mut tokens = capped_pair(w_in, w_out);
        tokens[0] = tokens[0].surge(threshold, 0, 1_000, 10_000, 1);
        let fx = Fixture::new(&PoolSpec::new(0, &tokens));
        for (i, j) in [(0u8, 1u8), (1, 0)] {
            assert_pricing_invariants(&fx, i, j, true, name);
        }
        // Every admitted size is surge-free on-chain.
        let (lb, ub) = fx.venue.bounds(0, 1).unwrap();
        for x in grid(lb, ub, 32) {
            let outcome = fx.venue.quote_onchain(0, 1, x, 0).unwrap();
            assert_eq!(outcome.surge_fee_amount, 0, "{name}: input {x}");
            assert_eq!(
                fx.quote(0, 1, x).unwrap().expected_output,
                outcome.amount_out_user
            );
        }
    }
    // Skewed prices WITH a fee: output and price monotonicity still hold;
    // the mean-value bracket is the rounding case documented above.
    for (name, tokens) in [
        ("50/50 fee, skewed", fifty_fifty()),
        ("80/20 fee, skewed", eighty_twenty()),
        ("10 tokens", ten_tokens()),
    ] {
        let fx = Fixture::new(&PoolSpec::new(3_000, &tokens).fees(2_000, 2_500));
        for (i, j) in fx.venue.directions_num() {
            assert_pricing_invariants(&fx, i, j, false, name);
        }
    }
}

/// `bounds` errors on every direction that cannot trade right now, while the
/// declaration (`directions_num`) is untouched by state.
#[test]
fn untradable_directions_have_no_bounds() {
    let mut tokens = capped_pair(5_000, 5_000);
    tokens[0] = tokens[0].surge(0, 100, 1_000, 3_000, 75); // zero-surge prefix empty
    tokens.push(TokenSpec::new(6, 2_000, 1_000_000_000_000, 800_000_000_000).inactive());
    tokens.push(TokenSpec::new(6, 1_000, 1_000_000_000_000, 0)); // sidelined
    tokens[0].weight = 4_000;
    tokens[1].weight = 3_000;
    let fx = Fixture::new(&PoolSpec::new(3_000, &tokens));
    let mut declared = Vec::new();
    for i in 0..4u8 {
        for j in 0..4u8 {
            if i != j {
                declared.push((i, j));
            }
        }
    }
    assert_eq!(fx.venue.directions_num(), declared);
    for (i, j) in declared {
        let tradable = i != 0 && i != 2 && j != 3;
        assert_eq!(fx.venue.bounds(i, j).is_ok(), tradable, "{i}->{j}");
    }
}

/// Structural declarations: every ordered pair, the mint list, the refresh
/// set (pool, mints, vaults, Clock) and the lookup-table keys.
#[test]
fn venue_declarations() {
    let lookup_table = fixture_key("alt", 0);
    let mut fx = Fixture::with_pool(&PoolSpec::new(4_000, &ten_tokens()), |p| {
        p.lookup_table = lookup_table;
        p.tokens[3].config.is_active = false;
        p.tokens[5].dynamics.actual_balance = 0;
    });
    fx.set_vault_balance(5, 0);
    fx.refresh();

    assert_eq!(fx.venue.tradable_mints().unwrap(), fx.mints);
    assert_eq!(fx.venue.market_id(), fx.pool_key);
    assert_eq!(fx.venue.program_id(), COFFER_PROGRAM_ID);
    let directions = fx.venue.directions_num();
    assert_eq!(directions.len(), 90);
    for i in 0..10u8 {
        for j in 0..10u8 {
            assert_eq!(directions.contains(&(i, j)), i != j);
        }
    }

    let mut expected = vec![fx.pool_key];
    expected.extend(fx.mints.iter().copied());
    expected.extend((0..10).map(|i| fx.vault(i)));
    expected.push(clock::ID);
    assert_eq!(
        fx.venue.get_required_pubkeys_for_update().unwrap(),
        expected
    );

    let keys = block_on(fx.venue.get_lookup_table_keys(None)).unwrap();
    assert_eq!(keys[..2], [fx.pool_key, COFFER_PROGRAM_ID]);
    for i in 0..10 {
        assert!(keys.contains(&fx.mints[i]));
        assert!(keys.contains(&fx.vault(i)));
    }
    assert!(keys.contains(&spl_token::ID) && keys.contains(&spl_token_2022::ID));
    assert_eq!(keys.last(), Some(&lookup_table));
    assert_eq!(keys.len(), 2 + 20 + 2 + 1);
    let mut unique = keys.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), keys.len());
}

// ---------------------------------------------------------------------------
// 7. Quote latency and allocation
// ---------------------------------------------------------------------------

fn latency_pools() -> [(&'static str, PoolSpec); 3] {
    let mut capped = capped_pair(5_000, 5_000);
    capped[0].config.variable_fee_slope_high_pct = 0;
    let mut surge = capped_pair(5_000, 5_000);
    surge[0] = surge[0].surge(1, 100, 1_000, 3_000, 50);
    [
        ("plain", PoolSpec::new(3_000, &fifty_fifty())),
        ("capped", PoolSpec::new(3_000, &capped)),
        ("surge", PoolSpec::new(3_000, &surge)),
    ]
}

/// Average quote well under one microsecond in `--release` on plain, capped
/// and surge-configured pools (figures printed).
#[test]
fn quote_latency() {
    const SAMPLES: usize = 20_000;
    for (name, spec) in latency_pools() {
        let fx = Fixture::new(&spec);
        let (lb, ub) = fx.venue.bounds(0, 1).unwrap();
        let amounts = grid(lb, ub, SAMPLES);
        let start = Instant::now();
        let mut acc = 0u64;
        for &x in &amounts {
            acc = acc.wrapping_add(fx.quote(0, 1, x).unwrap().expected_output);
        }
        let avg = start.elapsed().as_secs_f64() / amounts.len() as f64;
        eprintln!(
            "quote latency {name}: {:.0} ns average over {} sizes (checksum {acc})",
            avg * 1e9,
            amounts.len()
        );
        if !cfg!(debug_assertions) {
            assert!(avg < 1e-6, "{name}: {avg}s per quote");
        }
    }
}

/// `quote` and `bounds` do not allocate: full fills, the zero sentinel and
/// partial fills (window, LP balance, surge prefix). The guard is live under
/// `--profile release-debug`.
#[test]
fn quote_does_not_allocate() {
    for (name, spec) in latency_pools() {
        let fx = Fixture::new(&spec);
        let (lb, ub) = assert_no_alloc(|| fx.venue.bounds(0, 1)).unwrap();
        for amount in [0, lb, (lb + ub) / 2, ub, ub + 1, u64::MAX / 8, u64::MAX] {
            let q = assert_no_alloc(|| fx.quote(0, 1, amount)).unwrap();
            assert!(q.price > 0.0, "{name}: {amount}");
        }
        let q = assert_no_alloc(|| fx.quote(1, 0, 1_000_000_000)).unwrap();
        assert!(q.expected_output > 0, "{name}");
    }
}
