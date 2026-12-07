//! Pool-creation parsing for the Coffer venue (contract release v6.1).
//!
//! No-RPC fixture of a REAL mainnet `initialize_pool`: the transaction that
//! created pool `51wBg…` (six Token-2022 xStocks mints) on the v6.1 program,
//! signature `4Pup8zyDuFcuUwrFiDhqFbKGmAGUxXJgtD2XbEhu6koge5rRtoAHqDwctA8tcACjiY2CeHsUgBqK94AykYfXd22c`,
//! slot 474567848. The instruction data (194 bytes) and the 13 account keys
//! are reproduced verbatim, as is the `seed_liquidity` instruction that
//! followed it in the same transaction. The data decodes as
//! `normalized_weights = [1667, 1667, 1667, 1667, 1666, 1666]`,
//! `initial_virtual_balances`, `swap_fee_rate = 20_000`, `pool_id`,
//! `lp_metadata = ("USBigTech", "USBIG", "https://coffer.so/lp/coffer-lp.json")`,
//! `creator_fee_bps = deposit_fee_bps = withdraw_fee_bps = 0`,
//! `hook_config = None`, `lp_transfer_fee_bps = 0`; the fixture re-encodes
//! those arguments and asserts the bytes agree.
//!
//! Also asserted: the same creation with a native pool hook is NOT reported
//! (this venue refuses hooked pools), and a pre-v6.1 creation instruction
//! (its own discriminator and argument list) is not reported.

use solana_pubkey::{Pubkey, pubkey};

use titan_integration_template::coffer::state::hook_flags;
use titan_integration_template::coffer_venue::instruction::{
    INITIALIZE_POOL_DISCRIMINATOR, encode_swap_data,
};
use titan_integration_template::coffer_venue::{COFFER_PROGRAM_ID, parse_pool_creations};
use titan_integration_template::trading_venue::protocol::PoolProtocol;
use titan_integration_template::trading_venue::venue_creation::{ParsedInstruction, PoolCreation};

const CONFIG: Pubkey = pubkey!("23JSwmz7c1JhYACmBQJ4nQvWMpQ4ScLjhNznv7U9dJpx");
const POOL: Pubkey = pubkey!("51wBgQnydFCcy5yhkCSD4DJgKu3VogE141FbgvJPLkGZ");
const LP_MINT: Pubkey = pubkey!("YjhEmNmDGjSLegEg9og2UHS1mKKTzWNSknD1yErq15N");
const PAYER: Pubkey = pubkey!("F7JVJjeHwYndurrd5DBZoaUvqpsDCJnP1yVWMuFjxkoY");
const MINTS: [Pubkey; 6] = [
    pubkey!("Xsc9qvGR1efVDFGLrVsmkzv3qi45LTBjeUKSPmx9qEh"),
    pubkey!("XsCPL9dNWBMvFtTmwcCA5v3xWPSMEBCszbQdiLLq6aN"),
    pubkey!("Xsa62P5mvPszXL1krVUnU5ar38bBSVcWAB6fmPCo5Zu"),
    pubkey!("XspzcW1PRtgf6Wj92HCiZdjzKCyFekVD8P5Ueh3dRMX"),
    pubkey!("XsDoVfqeBukxuZHWhdvWHBhgEHjGNst4MLodqsJHzoB"),
    pubkey!("Xs3eBt7uRfJX8QUs4suhyU8p2M6DoUDrJyWBa8LLZsg"),
];

/// Instruction data of the creation, byte for byte.
const CREATION_DATA_HEX: &str = "5fb40aac54aee828\
06000000830600000000000083060000000000008306000000000000830600000000000082060000000000008206000000000000\
060000007bc6f717010000003743189800000000c64c914500000000798032550000000005a2496f0000000099b188aa00000000\
204e0000\
9b0906015118ea3d\
090000005553426967546563680500000055534249472300000068747470733a2f2f636f666665722e736f2f6c702f636f666665722d6c702e6a736f6e\
000000000000\
00\
0000";

/// The arguments the data above encodes.
const WEIGHTS: [u64; 6] = [1667, 1667, 1667, 1667, 1666, 1666];
const VIRTUAL_BALANCES: [u64; 6] = [
    4_697_081_467,
    2_551_726_903,
    1_167_150_278,
    1_429_373_049,
    1_867_096_581,
    2_861_085_081,
];
const SWAP_FEE_RATE: u32 = 20_000;
const POOL_ID: u64 = 0x3dea_1851_0106_099b;
const LP_METADATA: [&str; 3] = ["USBigTech", "USBIG", "https://coffer.so/lp/coffer-lp.json"];

/// `seed_liquidity` from the same transaction: same program, not a creation.
const SEED_LIQUIDITY_DATA_HEX: &str = "b4395e2349300d0b\
06000000970cdc8300000000ff86ce3a000000000e70c61700000000f518431900000000d6d0d517000000004f27f52f00000000\
00b64787180d0000";
const SEED_LIQUIDITY_ACCOUNTS: [Pubkey; 29] = [
    POOL,
    LP_MINT,
    pubkey!("2obQVaf69qBh1JQbPBBj7AkTMbhZqXvnY4f76FbzbP3F"),
    PAYER,
    spl_token_2022::ID,
    pubkey!("3wmXcNurdJgcwMALnguVzWAg9f8scUdgsHvEbdK3UbtW"),
    pubkey!("6LmMjDHqm69ZbdcTocdUWENsy3vYCLDHq917Ew3dgmMf"),
    pubkey!("3FkRTFxhUwPx3bE5FsANBkg6Meu5Sv86TnJ7mirVA1Sx"),
    pubkey!("AnFJatGDEQeMsd5S4GPuVfS3AXWCpWu48t59V34sHNKU"),
    pubkey!("6k2V1Jq98pfJU2mAXg3uUG1dC9kqAKRZWyD1dUCWz7Ww"),
    pubkey!("22NbkXT9FhNRqBWtRcEx5tEDBAzLh1pwBBuMDZpvvjEQ"),
    pubkey!("BbC51wxkoJiDzjvdqgmYCk1M3kdzgeaRmKP6F4veVs6k"),
    pubkey!("R1UjRygPhfrXJ4HH4gYB6URRsBb2XacngfBThBvBLTz"),
    pubkey!("4U4iz4iSDs5hAyYEgX4Ww3HS76joYdCuNSMULwzfmzML"),
    pubkey!("4V7YVZLYnjpyuJLQnZkSxak6AgPXbkwZ5rMvk3rFx62A"),
    pubkey!("6Vu6SrujNAyxh1BGRjgtbU4rtFCrXJYaWNaP6PmTyP6V"),
    pubkey!("3GwJ6BtKeW8EjaPPfsJJ82fwn961XZMbKwJPyKUNcaJY"),
    MINTS[0],
    MINTS[1],
    MINTS[2],
    MINTS[3],
    MINTS[4],
    MINTS[5],
    spl_token_2022::ID,
    spl_token_2022::ID,
    spl_token_2022::ID,
    spl_token_2022::ID,
    spl_token_2022::ID,
    spl_token_2022::ID,
];

/// Discriminator of the pre-v6.1 pool-creation instruction (a different
/// instruction name; its arguments ended with `banned_extensions_override:
/// Option<u64>` and had no LP metadata, fee or hook fields).
const PRE_V61_INITIALIZE_POOL_DISCRIMINATOR: [u8; 8] = [215, 148, 116, 207, 121, 104, 111, 131];

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn borsh_vec_u64(values: &[u64]) -> Vec<u8> {
    let mut out = (values.len() as u32).to_le_bytes().to_vec();
    for v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn borsh_string(s: &str) -> Vec<u8> {
    let mut out = (s.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(s.as_bytes());
    out
}

/// A native-hook configuration (`Some(HookConfig)`) with `accounts_len` hook
/// accounts: program, flags, fee_min, fee_max, max_cu, accounts_len.
fn hook_config(accounts_len: u8) -> Vec<u8> {
    let mut out = vec![1u8];
    out.extend_from_slice(&[9u8; 32]);
    out.extend_from_slice(&hook_flags::BEFORE_SWAP.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&50_000u32.to_le_bytes());
    out.push(accounts_len);
    out
}

/// The v6.1 `initialize_pool` arguments in their Borsh encoding; `hook` is
/// the encoded `Option<HookConfig>`.
fn encode_initialize_pool(hook: &[u8]) -> Vec<u8> {
    let mut data = INITIALIZE_POOL_DISCRIMINATOR.to_vec();
    data.extend(borsh_vec_u64(&WEIGHTS));
    data.extend(borsh_vec_u64(&VIRTUAL_BALANCES));
    data.extend_from_slice(&SWAP_FEE_RATE.to_le_bytes());
    data.extend_from_slice(&POOL_ID.to_le_bytes());
    for text in LP_METADATA {
        data.extend(borsh_string(text));
    }
    data.extend_from_slice(&0u16.to_le_bytes()); // creator_fee_bps
    data.extend_from_slice(&0u16.to_le_bytes()); // deposit_fee_bps
    data.extend_from_slice(&0u16.to_le_bytes()); // withdraw_fee_bps
    data.extend_from_slice(hook);
    data.extend_from_slice(&0u16.to_le_bytes()); // lp_transfer_fee_bps
    data
}

/// The seven fixed accounts of `initialize_pool`, then the mints.
fn creation_accounts() -> Vec<Pubkey> {
    let mut accounts = vec![
        CONFIG,
        POOL,
        LP_MINT,
        PAYER,
        spl_token_2022::ID,
        spl_associated_token_account::ID,
        solana_sdk_ids::system_program::ID,
    ];
    accounts.extend_from_slice(&MINTS);
    accounts
}

/// The creation exactly as it landed on mainnet.
fn live_creation() -> ParsedInstruction {
    ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts: creation_accounts(),
        data: hex(CREATION_DATA_HEX),
    }
}

fn seed_liquidity() -> ParsedInstruction {
    ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts: SEED_LIQUIDITY_ACCOUNTS.to_vec(),
        data: hex(SEED_LIQUIDITY_DATA_HEX),
    }
}

/// `SetComputeUnitLimit(555_136)`, the transaction's first instruction.
fn compute_budget() -> ParsedInstruction {
    ParsedInstruction {
        program_id: pubkey!("ComputeBudget111111111111111111111111111111"),
        accounts: vec![],
        data: vec![2, 128, 139, 8, 0],
    }
}

/// A `swap` on the pool: same program, not a creation.
fn coffer_swap() -> ParsedInstruction {
    ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts: vec![Pubkey::new_unique(); 10],
        data: encode_swap_data(1_000, 0, 0, 1),
    }
}

#[test]
fn live_creation_data_is_the_documented_encoding() {
    let data = hex(CREATION_DATA_HEX);
    assert_eq!(data.len(), 194);
    assert_eq!(data, encode_initialize_pool(&[0]));
}

#[test]
fn parses_the_live_v61_creation() {
    let transaction = [compute_budget(), live_creation(), seed_liquidity()];
    assert_eq!(
        parse_pool_creations(&transaction),
        vec![PoolCreation {
            protocol: PoolProtocol::Coffer,
            pool: POOL,
            mints: MINTS.to_vec(),
        }],
    );
}

#[test]
fn the_same_creation_with_a_hook_is_not_reported() {
    // Two hook accounts (program + caller PDA) trail the mints.
    let mut hooked = live_creation();
    hooked.data = encode_initialize_pool(&hook_config(2));
    hooked.accounts.push(Pubkey::new_from_array([9u8; 32]));
    hooked.accounts.push(Pubkey::new_unique());
    assert!(parse_pool_creations(&[hooked.clone()]).is_empty());
    // Twelve-account slice, the maximum.
    let mut hooked = live_creation();
    hooked.data = encode_initialize_pool(&hook_config(12));
    hooked
        .accounts
        .extend((0..12).map(|_| Pubkey::new_unique()));
    assert!(parse_pool_creations(&[hooked]).is_empty());
    // A hook config whose slice is missing from the accounts is malformed.
    let mut malformed = live_creation();
    malformed.data = encode_initialize_pool(&hook_config(2));
    assert!(parse_pool_creations(&[malformed]).is_empty());
}

#[test]
fn a_pre_v61_creation_is_not_reported() {
    // `(normalized_weights, initial_virtual_balances, swap_fee_rate, pool_id,
    // banned_extensions_override: Option<u64>)` under the pre-v6.1 name.
    let mut data = PRE_V61_INITIALIZE_POOL_DISCRIMINATOR.to_vec();
    data.extend(borsh_vec_u64(&WEIGHTS));
    data.extend(borsh_vec_u64(&VIRTUAL_BALANCES));
    data.extend_from_slice(&SWAP_FEE_RATE.to_le_bytes());
    data.extend_from_slice(&POOL_ID.to_le_bytes());
    data.push(0);
    let old = ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts: creation_accounts(),
        data: data.clone(),
    };
    assert!(parse_pool_creations(&[old]).is_empty());
    // The pre-v6.1 argument list under the v6.1 discriminator does not parse
    // either: the v6.1 arguments are longer.
    let mut relabelled = data;
    relabelled[..8].copy_from_slice(&INITIALIZE_POOL_DISCRIMINATOR);
    let old = ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts: creation_accounts(),
        data: relabelled,
    };
    assert!(parse_pool_creations(&[old]).is_empty());
}

#[test]
fn parses_a_two_token_creation_next_to_foreign_instructions() {
    let pool = Pubkey::new_unique();
    let mints = [MINTS[0], MINTS[1]];
    let mut data = INITIALIZE_POOL_DISCRIMINATOR.to_vec();
    data.extend(borsh_vec_u64(&[8_000, 2_000]));
    data.extend(borsh_vec_u64(&[1_000_000_000, 1_000_000_000]));
    data.extend_from_slice(&7_500u32.to_le_bytes());
    data.extend_from_slice(&42u64.to_le_bytes());
    for text in LP_METADATA {
        data.extend(borsh_string(text));
    }
    data.extend_from_slice(&[0u8; 6]);
    data.push(0);
    data.extend_from_slice(&0u16.to_le_bytes());
    let mut accounts = creation_accounts();
    accounts[1] = pool;
    accounts.truncate(7);
    accounts.extend_from_slice(&mints);
    let creation = ParsedInstruction {
        program_id: COFFER_PROGRAM_ID,
        accounts,
        data,
    };
    // Same discriminator bytes on another program: not ours.
    let foreign = ParsedInstruction {
        program_id: Pubkey::new_unique(),
        accounts: vec![pool, MINTS[0], MINTS[1]],
        data: INITIALIZE_POOL_DISCRIMINATOR.to_vec(),
    };
    let creations = parse_pool_creations(&[foreign, coffer_swap(), creation]);
    assert_eq!(creations.len(), 1);
    assert_eq!(creations[0].pool, pool);
    assert_eq!(creations[0].mints, mints);
}

#[test]
fn rejects_malformed_creations() {
    // Weight count disagrees with the trailing mint accounts.
    let mut ix = live_creation();
    ix.accounts.push(Pubkey::new_unique());
    assert!(parse_pool_creations(&[ix]).is_empty());
    let mut ix = live_creation();
    ix.accounts.pop();
    assert!(parse_pool_creations(&[ix]).is_empty());
    // Too few accounts to hold even the fixed prefix.
    let mut ix = live_creation();
    ix.accounts.truncate(3);
    assert!(parse_pool_creations(&[ix]).is_empty());
    // Truncated or extended data.
    let mut ix = live_creation();
    ix.data.pop();
    assert!(parse_pool_creations(&[ix]).is_empty());
    let mut ix = live_creation();
    ix.data.push(0);
    assert!(parse_pool_creations(&[ix]).is_empty());
}

#[test]
fn ignores_transactions_without_a_creation() {
    let creations = parse_pool_creations(&[compute_budget(), seed_liquidity(), coffer_swap()]);
    assert!(
        creations.is_empty(),
        "a transaction without a pool creation creates no pools, got {creations:?}"
    );
}
