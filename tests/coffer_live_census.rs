//! Live census of the Coffer v6.1 pools on mainnet, settled on the pinned
//! production ELF.
//!
//! Every 2304-byte account of the program is loaded through the venue
//! (`from_account`, then `update_state` from an RPC-backed cache) and
//! classified: refused by policy, failed to refresh, or initialized with some
//! number of quotable directions. For every quotable direction three real
//! swaps (lower bound, geometric middle, upper bound) run on the production
//! binary in LiteSVM against the live snapshot, each checked for exact parity
//! with the venue: the user's payout, both vault deltas, the withheld
//! Token-2022 fees and the post-swap pool bytes.
//!
//! The user's token accounts are clones of the pool vaults with the owner and
//! balance patched, so a mint whose extensions demand matching account
//! extensions trades exactly as it would for a real wallet.
//!
//! Needs a mainnet `SOLANA_RPC_URL`; SKIPs otherwise.
//! `COFFER_TEST_POOL=<pubkey>` restricts the run to one pool.

#![allow(clippy::result_large_err)]

use std::cmp::Ordering;
use std::env;
use std::path::Path;
use std::time::{Duration, Instant};

use litesvm::LiteSVM;
use solana_account::Account;
use solana_client::nonblocking::rpc_client::RpcClient;
use solana_client::rpc_config::{
    RpcAccountInfoConfig, RpcProgramAccountsConfig, UiAccountEncoding,
};
use solana_client::rpc_filter::RpcFilterType;
use solana_compute_budget::compute_budget::ComputeBudget;
use solana_instruction::Instruction;
use solana_program::native_token::LAMPORTS_PER_SOL;
use solana_program_pack::Pack;
use solana_pubkey::Pubkey;
use solana_sdk::{signature::Keypair, signer::Signer};
use solana_sysvar::clock::Clock;
use solana_transaction::Transaction;
use spl_associated_token_account::get_associated_token_address_with_program_id;
use spl_token_2022::{
    extension::{
        BaseStateWithExtensions, BaseStateWithExtensionsMut, StateWithExtensions,
        StateWithExtensionsMut, transfer_fee::TransferFeeAmount,
        transfer_hook::TransferHookAccount,
    },
    state::{Account as Token2022Account, AccountState},
};

use titan_integration_template::{
    account_caching::{AccountsCache, rpc_cache::RpcClientCache},
    coffer::{
        state::CofferPool,
        swap::{EpochTransferFee, apply_swap},
    },
    coffer_venue::{COFFER_PROGRAM_ID, CofferVenue, mint::MintBlock, unsupported_pool},
    trading_venue::{FromAccount, QuoteRequest, SwapType, TradingVenue, error::TradingVenueError},
};

/// The production Coffer bytecode (sha256-pinned by the offline suites).
const PROGRAM_SO: &str = "programs/8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu.so";
/// `getMultipleAccounts` accepts at most this many keys per call.
const MULTIPLE_ACCOUNTS_LIMIT: usize = 100;
/// Pause between account batches (the endpoint is rate-limited).
const BATCH_PAUSE: Duration = Duration::from_millis(250);
/// Gross input of the plain swap that must revert on an armed transfer hook.
const HOOK_PROBE_AMOUNT: u64 = 1_000;

// ---------------------------------------------------------------------------
// Gates and RPC
// ---------------------------------------------------------------------------

fn rpc_url_or_skip() -> Option<String> {
    match env::var("SOLANA_RPC_URL") {
        Ok(url) => Some(url),
        Err(_) => {
            eprintln!("SKIP coffer_live_census: set SOLANA_RPC_URL to run the live census");
            None
        }
    }
}

/// Every 2304-byte account of the program, or only `COFFER_TEST_POOL`.
async fn fetch_pools(rpc: &RpcClient) -> Vec<(Pubkey, Account)> {
    if let Ok(only) = env::var("COFFER_TEST_POOL") {
        let key: Pubkey = only.parse().expect("COFFER_TEST_POOL is not a pubkey");
        let account = rpc.get_account(&key).await.expect("pool account");
        return vec![(key, account)];
    }
    let config = RpcProgramAccountsConfig {
        filters: Some(vec![RpcFilterType::DataSize(CofferPool::LEN as u64)]),
        account_config: RpcAccountInfoConfig {
            encoding: Some(UiAccountEncoding::Base64),
            ..RpcAccountInfoConfig::default()
        },
        ..RpcProgramAccountsConfig::default()
    };
    let mut pools: Vec<(Pubkey, Account)> = rpc
        .get_program_ui_accounts_with_config(&COFFER_PROGRAM_ID, config)
        .await
        .expect("getProgramAccounts")
        .into_iter()
        .map(|(key, ui)| (key, ui.to_account().expect("base64 account data")))
        .collect();
    pools.sort_by_key(|(key, _)| key.to_string());
    pools
}

/// Load every venue's refresh set into the cache in batches that never split a
/// pool, so a pool, its mints, its vaults and the clock come from one call.
async fn warm_cache(cache: &RpcClientCache, venues: &[&CofferVenue]) {
    let mut batch: Vec<Pubkey> = Vec::new();
    let mut batches = 0usize;
    for venue in venues {
        let keys = venue.get_required_pubkeys_for_update().unwrap();
        if batch.len() + keys.len() > MULTIPLE_ACCOUNTS_LIMIT {
            cache
                .get_accounts(&batch)
                .await
                .expect("getMultipleAccounts");
            batches += 1;
            tokio::time::sleep(BATCH_PAUSE).await;
            batch.clear();
        }
        for key in keys {
            if !batch.contains(&key) {
                batch.push(key);
            }
        }
    }
    if !batch.is_empty() {
        cache
            .get_accounts(&batch)
            .await
            .expect("getMultipleAccounts");
        batches += 1;
    }
    eprintln!("accounts loaded in {batches} getMultipleAccounts batch(es)");
}

// ---------------------------------------------------------------------------
// Token accounts
// ---------------------------------------------------------------------------

fn request(input_mint: Pubkey, output_mint: Pubkey, amount: u64) -> QuoteRequest {
    QuoteRequest {
        input_mint,
        output_mint,
        amount,
        swap_type: SwapType::ExactIn,
        toxicity_score: None,
    }
}

/// The user's holding account for a mint: the vault's bytes, which already
/// carry every account extension the mint requires, with the owner, balance
/// and state patched, no delegate, no withheld fee and no native marker.
/// Classic SPL mints get a packed 165-byte account.
fn user_token_account(vault: &Account, mint: Pubkey, user: Pubkey, amount: u64) -> Account {
    let mut account = vault.clone();
    account.lamports = LAMPORTS_PER_SOL;
    if vault.owner == spl_token::ID {
        let mut data = vec![0u8; spl_token::state::Account::LEN];
        spl_token::state::Account {
            mint,
            owner: user,
            amount,
            state: spl_token::state::AccountState::Initialized,
            ..Default::default()
        }
        .pack_into_slice(&mut data);
        account.data = data;
        return account;
    }
    let mut state = StateWithExtensionsMut::<Token2022Account>::unpack(&mut account.data)
        .expect("vault is a Token-2022 account");
    state.base.owner = user;
    state.base.amount = amount;
    state.base.state = AccountState::Initialized;
    state.base.delegate = None.into();
    state.base.delegated_amount = 0;
    state.base.is_native = None.into();
    state.base.close_authority = None.into();
    state.pack_base();
    if let Ok(fee) = state.get_extension_mut::<TransferFeeAmount>() {
        fee.withheld_amount = 0.into();
    }
    if let Ok(hook) = state.get_extension_mut::<TransferHookAccount>() {
        hook.transferring = false.into();
    }
    account
}

/// Balance and withheld transfer fee of a token account under either program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TokenView {
    amount: u64,
    withheld: u64,
}

fn token_view(account: &Account) -> TokenView {
    let state = StateWithExtensions::<Token2022Account>::unpack(&account.data).unwrap();
    TokenView {
        amount: state.base.amount,
        withheld: state
            .get_extension::<TransferFeeAmount>()
            .map(|fee| u64::from(fee.withheld_amount))
            .unwrap_or(0),
    }
}

/// Smallest gross transfer whose net after the mint's transfer fee is exactly
/// `net`. The net amount grows by at most one atom per gross atom, so every
/// net value is reachable and a few corrections around the closed-form
/// estimate settle it.
fn gross_up(fee: EpochTransferFee, net: u64) -> Option<u64> {
    if fee.basis_points == 0 {
        return Some(net);
    }
    let net_of = |sent: u64| sent.checked_sub(fee.fee(sent).ok()?);
    let bps = fee.basis_points as u128;
    let mut sent = if bps >= 10_000 {
        net.checked_add(fee.maximum_fee)?
    } else {
        let raw = (net as u128 * 10_000).div_ceil(10_000 - bps);
        raw.min(net as u128 + fee.maximum_fee as u128) as u64
    };
    for _ in 0..16 {
        match net_of(sent)?.cmp(&net) {
            Ordering::Equal => return Some(sent),
            Ordering::Less => sent = sent.checked_add(1)?,
            Ordering::Greater => sent = sent.checked_sub(1)?,
        }
    }
    None
}

/// Geometric middle of `[lo, hi]`.
fn geometric_middle(lo: u64, hi: u64) -> u64 {
    ((lo as u128 * hi as u128).isqrt() as u64).clamp(lo, hi)
}

// ---------------------------------------------------------------------------
// LiteSVM over one live pool
// ---------------------------------------------------------------------------

/// The production program, the live pool, mints, vaults and Clock, one user.
struct Sim {
    svm: LiteSVM,
    user: Keypair,
    pool_key: Pubkey,
    mints: Vec<Pubkey>,
    vaults: Vec<Pubkey>,
    /// Live bytes of the pool and every vault, restored before each swap.
    live: Vec<(Pubkey, Account)>,
    last_logs: Vec<String>,
}

impl Sim {
    /// `accounts` are the venue's refresh set in `get_required_pubkeys_for_update`
    /// order: pool, mints, vaults, Clock.
    fn new(venue: &CofferVenue, keys: &[Pubkey], accounts: &[Option<Account>]) -> Self {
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

        let clock_account = accounts[keys.len() - 1].as_ref().expect("clock sysvar");
        let clock: Clock = bincode::deserialize(&clock_account.data).unwrap();
        assert_eq!(
            clock.unix_timestamp,
            venue.now(),
            "venue clock vs live clock"
        );
        assert_eq!(clock.epoch, venue.epoch(), "venue epoch vs live epoch");
        svm.set_sysvar::<Clock>(&clock);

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

        let n = venue.pool().token_count as usize;
        let mut live = Vec::with_capacity(1 + n);
        for (key, account) in keys[..keys.len() - 1].iter().zip(accounts) {
            let account = account.clone().expect("refresh set account");
            svm.set_account(*key, account.clone()).unwrap();
            live.push((*key, account));
        }
        // Mints are not touched by a swap and need no restore.
        live.drain(1..1 + n);

        let mints: Vec<Pubkey> = venue
            .pool()
            .active_slots()
            .iter()
            .map(|slot| slot.config.mint)
            .collect();
        let vaults: Vec<Pubkey> = (0..n).map(|i| venue.vault(i)).collect();
        assert_eq!(&keys[1 + n..1 + 2 * n], &vaults[..]);
        Self {
            svm,
            user,
            pool_key: venue.pool_key,
            mints,
            vaults,
            live,
            last_logs: Vec::new(),
        }
    }

    fn user_ata(&self, i: usize) -> Pubkey {
        get_associated_token_address_with_program_id(
            &self.user.pubkey(),
            &self.mints[i],
            &self.live_vault(i).owner,
        )
    }

    fn live_vault(&self, i: usize) -> &Account {
        &self.live[1 + i].1
    }

    /// The live snapshot again, with the user holding `balance_in` atoms of
    /// slot `i` and nothing of slot `j`.
    fn reset(&mut self, i: usize, j: usize, balance_in: u64) {
        for (key, account) in &self.live {
            self.svm.set_account(*key, account.clone()).unwrap();
        }
        for (slot, amount) in [(i, balance_in), (j, 0)] {
            let account = user_token_account(
                self.live_vault(slot),
                self.mints[slot],
                self.user.pubkey(),
                amount,
            );
            self.svm.set_account(self.user_ata(slot), account).unwrap();
        }
    }

    fn view(&self, key: &Pubkey) -> TokenView {
        token_view(&self.svm.get_account(key).unwrap())
    }

    fn pool_bytes(&self) -> Vec<u8> {
        self.svm.get_account(&self.pool_key).unwrap().data
    }

    fn send(&mut self, ix: Instruction) -> Result<(), String> {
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
                Err(format!("{:?}", failed.err))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Census
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Totals {
    pools: usize,
    refused: usize,
    refresh_failed: usize,
    initialized: usize,
    directions_declared: usize,
    directions_quotable: usize,
    directions_blocked: usize,
    swaps: usize,
    hook_reverts: usize,
}

fn program_tag(program: &Pubkey) -> &'static str {
    if *program == spl_token_2022::ID {
        "T22"
    } else if *program == spl_token::ID {
        "SPL"
    } else {
        "???"
    }
}

/// Static facts of a pool for the census line: token count, programs,
/// pinned decimals, kill switches, inactive and sidelined slots, caps, surge.
fn describe_pool(pool: &CofferPool) -> String {
    let slots = pool.active_slots();
    let programs: Vec<&str> = slots
        .iter()
        .map(|s| program_tag(&s.config.token_program))
        .collect();
    let decimals: Vec<String> = (0..slots.len())
        .map(|i| pool.token_decimals[i].to_string())
        .collect();
    let list = |pred: &dyn Fn(usize) -> bool| -> String {
        let hits: Vec<String> = (0..slots.len())
            .filter(|&i| pred(i))
            .map(|i| i.to_string())
            .collect();
        if hits.is_empty() {
            "-".into()
        } else {
            hits.join(",")
        }
    };
    format!(
        "n={} programs=[{}] decimals=[{}] enabled={}/{} inactive=[{}] sidelined=[{}] cap=[{}] surge=[{}] hook={}",
        slots.len(),
        programs.join(","),
        decimals.join(","),
        u8::from(pool.pool_enabled),
        u8::from(pool.swaps_enabled),
        list(&|i| !slots[i].config.is_active),
        list(&|i| slots[i].dynamics.actual_balance == 0),
        list(&|i| slots[i].config.max_selloff_pct > 0),
        list(&|i| slots[i].config.variable_fee_slope_high_pct > 0),
        if pool.has_hook() { "yes" } else { "no" },
    )
}

/// Refreshed mint facts: blocks and transfer fees per slot.
fn describe_mints(venue: &CofferVenue) -> String {
    let n = venue.pool().token_count as usize;
    let blocks: Vec<String> = (0..n)
        .filter_map(|i| venue.mint_block(i).map(|b| format!("{i}:{}", b.name())))
        .collect();
    let fees: Vec<String> = (0..n)
        .filter(|&i| venue.transfer_fee(i) != EpochTransferFee::NONE)
        .map(|i| {
            let fee = venue.transfer_fee(i);
            format!("{i}:{}bps/max {}", fee.basis_points, fee.maximum_fee)
        })
        .collect();
    let or_dash = |v: Vec<String>| {
        if v.is_empty() {
            "-".to_string()
        } else {
            v.join(",")
        }
    };
    format!("mint_block=[{}] fee=[{}]", or_dash(blocks), or_dash(fees))
}

/// Why a declared direction has no quotable range right now.
fn block_reason(
    venue: &CofferVenue,
    i: usize,
    j: usize,
    bounds_error: &TradingVenueError,
) -> String {
    match venue.quote(request(
        venue.pool().tokens[i].config.mint,
        venue.pool().tokens[j].config.mint,
        1,
    )) {
        Err(e) => e.to_string(),
        Ok(q) if q.not_enough_liquidity && q.amount == 0 => "zero fillable".to_string(),
        Ok(_) => format!("bounds: {bounds_error}"),
    }
}

fn has_armed_hook(venue: &CofferVenue, i: usize, j: usize) -> bool {
    venue.mint_block(i) == Some(MintBlock::TransferHook)
        || venue.mint_block(j) == Some(MintBlock::TransferHook)
}

/// One real swap of `net` atoms (as the vault receives them) in direction
/// `i -> j` from the live snapshot, with exact parity on every side. Returns
/// the atoms the user received.
fn check_swap(venue: &CofferVenue, sim: &mut Sim, i: usize, j: usize, net: u64) -> u64 {
    let pool_key = venue.pool_key;
    let (in_idx, out_idx) = (i as u8, j as u8);
    let (mint_in, mint_out) = (sim.mints[i], sim.mints[j]);
    let fee_in = venue.transfer_fee(i);
    let fee_out = venue.transfer_fee(j);
    let sent = gross_up(fee_in, net)
        .unwrap_or_else(|| panic!("{pool_key} {i}->{j} net {net}: no gross amount nets exactly"));
    let ctx = format!("{pool_key} {i}->{j} net {net} sent {sent}");

    let quote = venue
        .quote(request(mint_in, mint_out, net))
        .unwrap_or_else(|e| panic!("{ctx}: quote failed: {e}"));
    assert!(
        !quote.not_enough_liquidity && quote.amount == net,
        "{ctx}: quote inside bounds is not a full fill: {quote:?}"
    );
    let outcome = venue
        .quote_onchain(in_idx, out_idx, sent, 0)
        .unwrap_or_else(|e| panic!("{ctx}: quote_onchain failed: {e:?}"));
    assert_eq!(outcome.amount_in_net, net, "{ctx}: net input");
    assert_eq!(
        outcome.transfer_fee_in,
        sent - net,
        "{ctx}: input transfer fee"
    );
    assert_eq!(
        outcome.amount_out_user, quote.expected_output,
        "{ctx}: pool output"
    );
    let fee_out_atoms = fee_out.fee(quote.expected_output).unwrap();
    assert_eq!(
        outcome.transfer_fee_out, fee_out_atoms,
        "{ctx}: output transfer fee"
    );
    let expected_received = quote.expected_output - fee_out_atoms;
    assert_eq!(
        outcome.amount_out_received, expected_received,
        "{ctx}: received"
    );
    let mut predicted = *venue.pool();
    apply_swap(&mut predicted, in_idx, out_idx, &outcome).unwrap();

    let balance_in = u64::MAX - token_view(sim.live_vault(i)).amount;
    assert!(
        sent <= balance_in,
        "{ctx}: gross input exceeds the user balance"
    );
    sim.reset(i, j, balance_in);
    let keys = [
        sim.user_ata(i),
        sim.user_ata(j),
        sim.vaults[i],
        sim.vaults[j],
    ];
    let before = keys.map(|k| sim.view(&k));
    let ix = venue
        .generate_swap_instruction(request(mint_in, mint_out, sent), sim.user.pubkey())
        .unwrap_or_else(|e| panic!("{ctx}: no swap instruction: {e}"));
    if let Err(e) = sim.send(ix) {
        panic!(
            "{ctx}: program failed with {e}\nexpected received {expected_received}\n{}",
            sim.last_logs.join("\n")
        );
    }
    let after = keys.map(|k| sim.view(&k));
    let received = after[1].amount - before[1].amount;
    assert_eq!(
        received, expected_received,
        "{ctx}: user output delta (quote {}, fee_out {fee_out_atoms})",
        quote.expected_output
    );
    assert_eq!(
        before[0].amount - after[0].amount,
        sent,
        "{ctx}: user input delta"
    );
    assert_eq!(
        after[0].withheld, before[0].withheld,
        "{ctx}: user input withheld"
    );
    assert_eq!(
        after[1].withheld - before[1].withheld,
        fee_out_atoms,
        "{ctx}: user output withheld"
    );
    assert_eq!(
        after[2].amount - before[2].amount,
        net,
        "{ctx}: input vault delta"
    );
    assert_eq!(
        after[2].withheld - before[2].withheld,
        sent - net,
        "{ctx}: input vault withheld"
    );
    assert_eq!(
        before[3].amount - after[3].amount,
        quote.expected_output,
        "{ctx}: output vault delta"
    );
    assert_eq!(
        after[3].withheld, before[3].withheld,
        "{ctx}: output vault withheld"
    );
    let on_chain = sim.pool_bytes();
    if on_chain != predicted.to_account_data() {
        panic!(
            "{ctx}: post-swap pool account differs\n on-chain: {:#?}\n predicted: {predicted:#?}",
            CofferPool::from_account_data(&on_chain)
        );
    }
    received
}

/// The plain ten-account swap on a direction touching an armed transfer hook
/// must revert on the ELF.
fn check_hook_revert(venue: &CofferVenue, sim: &mut Sim, i: usize, j: usize) {
    let ctx = format!("{} {i}->{j} armed hook", venue.pool_key);
    let (mint_in, mint_out) = (sim.mints[i], sim.mints[j]);
    let quote = venue.quote(request(mint_in, mint_out, HOOK_PROBE_AMOUNT));
    assert!(
        matches!(quote, Err(TradingVenueError::AmmMethodError(_))),
        "{ctx}: venue quoted a hooked mint: {quote:?}"
    );
    let ix = venue
        .generate_swap_instruction(
            request(mint_in, mint_out, HOOK_PROBE_AMOUNT),
            sim.user.pubkey(),
        )
        .unwrap();
    let balance_in = u64::MAX - token_view(sim.live_vault(i)).amount;
    sim.reset(i, j, balance_in);
    let result = sim.send(ix);
    assert!(
        result.is_err(),
        "{ctx}: the plain swap succeeded on the ELF\n{}",
        sim.last_logs.join("\n")
    );
}

/// Every declared direction of an initialized venue: classify, execute the
/// three-size parity sweep where quotable, probe the hook revert where armed.
fn census_directions(venue: &CofferVenue, sim: &mut Sim, totals: &mut Totals) -> (usize, usize) {
    let mut quotable = 0usize;
    let mut blocked = 0usize;
    for (in_idx, out_idx) in venue.directions_num() {
        let (i, j) = (in_idx as usize, out_idx as usize);
        if has_armed_hook(venue, i, j) {
            assert!(
                venue.bounds(in_idx, out_idx).is_err(),
                "{} {i}->{j}: a hooked mint has bounds",
                venue.pool_key
            );
            check_hook_revert(venue, sim, i, j);
            totals.hook_reverts += 1;
        }
        match venue.bounds(in_idx, out_idx) {
            Ok((lb, ub)) => {
                quotable += 1;
                // The user holds everything the vault does not, so only a
                // range reaching the u64 ceiling is clipped.
                let top = ub.min(u64::MAX - token_view(sim.live_vault(i)).amount);
                let clipped = if top < ub { " (clipped)" } else { "" };
                let sizes = [lb, geometric_middle(lb, top), top];
                let mut received = Vec::with_capacity(3);
                for net in sizes {
                    received.push(check_swap(venue, sim, i, j, net));
                    totals.swaps += 1;
                }
                let limit = venue
                    .fill_limit(in_idx, out_idx)
                    .map_or(String::new(), |l| format!(" surge_limit={l}"));
                eprintln!(
                    "  {i}->{j} bounds=[{lb}, {ub}]{clipped}{limit} net={sizes:?} received={received:?}"
                );
            }
            Err(e) => {
                blocked += 1;
                eprintln!("  {i}->{j} blocked: {}", block_reason(venue, i, j, &e));
            }
        }
    }
    (quotable, blocked)
}

#[tokio::test]
async fn live_pools_match_the_elf() {
    let Some(url) = rpc_url_or_skip() else {
        return;
    };
    assert!(Path::new(PROGRAM_SO).exists(), "missing {PROGRAM_SO}");
    let started = Instant::now();
    let rpc = RpcClient::new(url);
    let pools = fetch_pools(&rpc).await;
    let cache = RpcClientCache::new(rpc);
    let mut totals = Totals {
        pools: pools.len(),
        ..Totals::default()
    };
    eprintln!(
        "{} pool account(s) of {} bytes",
        pools.len(),
        CofferPool::LEN
    );

    // Construction from the account bytes alone.
    let mut built: Vec<(
        Pubkey,
        Result<CofferVenue, TradingVenueError>,
        Option<CofferPool>,
    )> = Vec::with_capacity(pools.len());
    for (key, account) in &pools {
        let decoded = CofferPool::from_account_data(&account.data).ok();
        let venue = CofferVenue::from_account(key, account);
        if let Some(pool) = &decoded
            && unsupported_pool(pool).is_some()
        {
            assert!(
                matches!(venue, Err(TradingVenueError::UnsupportedVenue(_))),
                "{key}: an unsupported pool was built"
            );
        }
        built.push((*key, venue, decoded));
    }
    let venues: Vec<&CofferVenue> = built
        .iter()
        .filter_map(|(_, v, _)| v.as_ref().ok())
        .collect();
    warm_cache(&cache, &venues).await;

    for (key, venue, decoded) in built.iter_mut() {
        let facts = decoded
            .as_ref()
            .map_or_else(|| "undecodable".to_string(), describe_pool);
        let venue = match venue {
            Ok(venue) => venue,
            Err(TradingVenueError::UnsupportedVenue(reason)) => {
                totals.refused += 1;
                eprintln!("{key} {facts} status=refused(policy): {reason}");
                continue;
            }
            Err(e) => {
                totals.refused += 1;
                eprintln!("{key} {facts} status=refused(decode): {e}");
                continue;
            }
        };
        if let Err(e) = venue.update_state(&cache).await {
            assert!(
                !venue.initialized(),
                "{key}: a failed refresh left the venue live"
            );
            match e {
                TradingVenueError::UnsupportedVenue(reason) => {
                    totals.refused += 1;
                    eprintln!("{key} {facts} status=refused(policy): {reason}");
                }
                e => {
                    totals.refresh_failed += 1;
                    eprintln!("{key} {facts} status=refresh failed: {e}");
                }
            }
            continue;
        }
        assert!(venue.initialized());
        assert!(
            unsupported_pool(venue.pool()).is_none(),
            "{key}: an unsupported pool initialized"
        );
        totals.initialized += 1;
        let facts = describe_pool(venue.pool());
        eprintln!("{key} {facts} {} status=initialized", describe_mints(venue));

        let keys = venue.get_required_pubkeys_for_update().unwrap();
        let accounts = cache.get_accounts(&keys).await.unwrap();
        let mut sim = Sim::new(venue, &keys, &accounts);
        let (quotable, blocked) = census_directions(venue, &mut sim, &mut totals);
        let declared = venue.directions_num().len();
        assert_eq!(quotable + blocked, declared);
        totals.directions_declared += declared;
        totals.directions_quotable += quotable;
        totals.directions_blocked += blocked;
        eprintln!("  quotable {quotable} of {declared} direction(s)");
    }

    eprintln!(
        "summary: pools {} / initialized {} / refused {} / refresh-failed {}; directions declared {} / quotable {} / blocked {}; swaps executed {}; hook reverts {}; {:.1}s",
        totals.pools,
        totals.initialized,
        totals.refused,
        totals.refresh_failed,
        totals.directions_declared,
        totals.directions_quotable,
        totals.directions_blocked,
        totals.swaps,
        totals.hook_reverts,
        started.elapsed().as_secs_f64()
    );
    assert_eq!(
        totals.initialized + totals.refused + totals.refresh_failed,
        totals.pools
    );
}
