//! Coffer `swap` instruction builder and `initialize_pool` decoder.
//!
//! Mirrors the contract's `instructions/user/swap.rs` (v6.1): the `Swap`
//! account context (10 accounts, in declaration order) and the Anchor argument
//! encoding `disc || amount_in || minimum_amount_out || token_in_index ||
//! token_out_index`. A pool without a native hook, whose mints have no armed
//! transfer hook, needs no remaining accounts.

use solana_instruction::{AccountMeta, Instruction};
use solana_pubkey::Pubkey;

use crate::coffer::constants::{HOOK_MAX_ACCOUNTS, HOOK_MIN_ACCOUNTS, MAX_TOKENS, MIN_TOKENS};

/// Anchor discriminators of the Coffer program, as fixed byte constants.
/// They are NEVER derived at runtime; `tests::discriminators_are_pinned`
/// pins each one to the sha256 digest of its Anchor wire name.
pub const SWAP_DISCRIMINATOR: [u8; 8] = [248, 198, 158, 145, 225, 117, 135, 200];
/// The pool-creation instruction.
pub const INITIALIZE_POOL_DISCRIMINATOR: [u8; 8] = [95, 180, 10, 172, 84, 174, 232, 40];

/// Fixed accounts of `initialize_pool` before the per-token mints: config,
/// pool, lp_mint, payer, lp_token_program, associated_token_program,
/// system_program. The mints follow as `remaining_accounts`, then the hook
/// account slice when the pool is created with a hook.
pub const INIT_POOL_FIXED_ACCOUNTS: usize = 7;
/// Position of the new pool PDA among the fixed accounts.
pub const INIT_POOL_ACCOUNT_INDEX: usize = 1;

/// A decoded `initialize_pool` instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolCreationArgs {
    /// The new pool PDA.
    pub pool: Pubkey,
    /// The pool's mints, in slot order.
    pub mints: Vec<Pubkey>,
    /// `true` when the pool is created with a native pool hook.
    pub has_hook: bool,
}

/// Minimal Borsh reader over instruction data; every read is bounds-checked.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// A Borsh `Vec<u64>`; returns its length.
    fn vec_u64(&mut self) -> Option<usize> {
        let n = self.u32()? as usize;
        self.take(n.checked_mul(8)?)?;
        Some(n)
    }

    /// A Borsh `String`.
    fn string(&mut self) -> Option<()> {
        let n = self.u32()? as usize;
        self.take(n).map(|_| ())
    }
}

/// Decode `initialize_pool(normalized_weights, initial_virtual_balances,
/// swap_fee_rate, pool_id, lp_metadata, creator_fee_bps, deposit_fee_bps,
/// withdraw_fee_bps, hook_config, lp_transfer_fee_bps)` together with its
/// account list. `None` unless the data is exactly that instruction and the
/// accounts are exactly the fixed seven, one mint per weight, and (only with a
/// hook) the hook slice of the declared length.
pub fn parse_initialize_pool(data: &[u8], accounts: &[Pubkey]) -> Option<PoolCreationArgs> {
    let mut r = Reader(data);
    if r.take(8)? != INITIALIZE_POOL_DISCRIMINATOR {
        return None;
    }
    let token_count = r.vec_u64()?;
    if !(MIN_TOKENS..=MAX_TOKENS).contains(&token_count) || r.vec_u64()? != token_count {
        return None;
    }
    r.take(4 + 8)?; // swap_fee_rate, pool_id
    r.string()?; // lp_metadata.name
    r.string()?; // lp_metadata.symbol
    r.string()?; // lp_metadata.uri
    r.take(2 + 2 + 2)?; // creator_fee_bps, deposit_fee_bps, withdraw_fee_bps
    let hook_accounts = match r.u8()? {
        0 => 0,
        1 => {
            // HookConfig: program, flags, fee_min, fee_max, max_cu, accounts_len.
            r.take(32 + 2 + 4 + 4 + 4)?;
            let n = r.u8()?;
            if !(HOOK_MIN_ACCOUNTS..=HOOK_MAX_ACCOUNTS).contains(&n) {
                return None;
            }
            n as usize
        }
        _ => return None,
    };
    r.take(2)?; // lp_transfer_fee_bps
    if !r.0.is_empty() {
        return None;
    }
    if accounts.len() != INIT_POOL_FIXED_ACCOUNTS + token_count + hook_accounts {
        return None;
    }
    Some(PoolCreationArgs {
        pool: accounts[INIT_POOL_ACCOUNT_INDEX],
        mints: accounts[INIT_POOL_FIXED_ACCOUNTS..INIT_POOL_FIXED_ACCOUNTS + token_count].to_vec(),
        has_hook: hook_accounts != 0,
    })
}

/// Instruction data length: 8 + 8 + 8 + 1 + 1.
pub const SWAP_DATA_LEN: usize = 26;

/// Encode the `swap` arguments.
pub fn encode_swap_data(
    amount_in: u64,
    minimum_amount_out: u64,
    token_in_index: u8,
    token_out_index: u8,
) -> Vec<u8> {
    let mut data = Vec::with_capacity(SWAP_DATA_LEN);
    data.extend_from_slice(&SWAP_DISCRIMINATOR);
    data.extend_from_slice(&amount_in.to_le_bytes());
    data.extend_from_slice(&minimum_amount_out.to_le_bytes());
    data.push(token_in_index);
    data.push(token_out_index);
    data
}

/// The `Swap` account context, in on-chain order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapAccounts {
    pub pool: Pubkey,
    pub token_mint_in: Pubkey,
    pub token_mint_out: Pubkey,
    pub user_token_account_in: Pubkey,
    pub user_token_account_out: Pubkey,
    pub vault_in: Pubkey,
    pub vault_out: Pubkey,
    pub user: Pubkey,
    pub token_program_in: Pubkey,
    pub token_program_out: Pubkey,
}

impl SwapAccounts {
    /// Account metas exactly as the program's `#[derive(Accounts)]` expects:
    /// pool(w), mint_in, mint_out, user_in(w), user_out(w), vault_in(w),
    /// vault_out(w), user(signer), token_program_in, token_program_out.
    pub fn to_metas(&self) -> Vec<AccountMeta> {
        vec![
            AccountMeta::new(self.pool, false),
            AccountMeta::new_readonly(self.token_mint_in, false),
            AccountMeta::new_readonly(self.token_mint_out, false),
            AccountMeta::new(self.user_token_account_in, false),
            AccountMeta::new(self.user_token_account_out, false),
            AccountMeta::new(self.vault_in, false),
            AccountMeta::new(self.vault_out, false),
            AccountMeta::new_readonly(self.user, true),
            AccountMeta::new_readonly(self.token_program_in, false),
            AccountMeta::new_readonly(self.token_program_out, false),
        ]
    }
}

/// Build the full `swap` instruction.
pub fn swap_instruction(
    program_id: Pubkey,
    accounts: &SwapAccounts,
    amount_in: u64,
    minimum_amount_out: u64,
    token_in_index: u8,
    token_out_index: u8,
) -> Instruction {
    Instruction {
        program_id,
        accounts: accounts.to_metas(),
        data: encode_swap_data(
            amount_in,
            minimum_amount_out,
            token_in_index,
            token_out_index,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solana_program::hash::hash;

    /// Each constant is the first 8 bytes of the sha256 digest of its Anchor
    /// wire name (`global:<instruction>`, `account:<Account>`,
    /// `event:<Event>`). The digests are pinned as hex so the on-chain
    /// internal names do not appear in this tree.
    #[test]
    fn discriminators_are_pinned() {
        fn prefix(hex: &str) -> [u8; 8] {
            let mut out = [0u8; 8];
            for (i, b) in out.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
            }
            out
        }
        let pins: [([u8; 8], &str); 3] = [
            (
                SWAP_DISCRIMINATOR,
                "f8c69e91e17587c865d4b6c9797e9bd686812d717055b6117a16f83991b4e8a7",
            ),
            (
                INITIALIZE_POOL_DISCRIMINATOR,
                "5fb40aac54aee828ce5e4f51e17f347e60439bcafb55a71c32ebb2341b0c9ed8",
            ),
            (
                crate::coffer::state::COFFER_POOL_DISCRIMINATOR,
                "89d22a16d19c2b4e6514491c50503c2a9b8ac075f340757951011df91f0485f5",
            ),
        ];
        for (constant, digest) in pins {
            assert_eq!(constant, prefix(digest), "digest {digest}");
        }
        // The public, brand-neutral wire names.
        assert_eq!(&hash(b"global:swap").to_bytes()[..8], &SWAP_DISCRIMINATOR);
        assert_eq!(
            &hash(b"global:initialize_pool").to_bytes()[..8],
            &INITIALIZE_POOL_DISCRIMINATOR
        );
    }

    #[test]
    fn swap_data_layout() {
        let data = encode_swap_data(1_000_000_000, 990_000_000, 3, 1);
        assert_eq!(data.len(), SWAP_DATA_LEN);
        assert_eq!(&data[..8], &SWAP_DISCRIMINATOR);
        assert_eq!(
            u64::from_le_bytes(data[8..16].try_into().unwrap()),
            1_000_000_000
        );
        assert_eq!(
            u64::from_le_bytes(data[16..24].try_into().unwrap()),
            990_000_000
        );
        assert_eq!(data[24], 3);
        assert_eq!(data[25], 1);
    }

    /// `initialize_pool` data for `n` tokens, optionally with a hook slice of
    /// `hook_accounts` accounts.
    fn init_data(n: usize, hook_accounts: Option<u8>) -> Vec<u8> {
        let mut data = INITIALIZE_POOL_DISCRIMINATOR.to_vec();
        for _ in 0..2 {
            data.extend_from_slice(&(n as u32).to_le_bytes());
            for i in 0..n {
                data.extend_from_slice(&(1_000u64 + i as u64).to_le_bytes());
            }
        }
        data.extend_from_slice(&3_000u32.to_le_bytes());
        data.extend_from_slice(&42u64.to_le_bytes());
        for text in ["Coffer LP", "CLP", "https://example.org/lp.json"] {
            data.extend_from_slice(&(text.len() as u32).to_le_bytes());
            data.extend_from_slice(text.as_bytes());
        }
        data.extend_from_slice(&[0u8; 6]);
        match hook_accounts {
            None => data.push(0),
            Some(len) => {
                data.push(1);
                data.extend_from_slice(&[9u8; 32]);
                data.extend_from_slice(&0x0010u16.to_le_bytes());
                data.extend_from_slice(&[0u8; 12]);
                data.push(len);
            }
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        data
    }

    fn keys(n: usize) -> Vec<Pubkey> {
        (0..n)
            .map(|i| Pubkey::new_from_array([i as u8 + 1; 32]))
            .collect()
    }

    #[test]
    fn initialize_pool_is_decoded_with_and_without_a_hook() {
        for n in [2usize, 3, 10] {
            let accounts = keys(INIT_POOL_FIXED_ACCOUNTS + n);
            let parsed = parse_initialize_pool(&init_data(n, None), &accounts).unwrap();
            assert_eq!(parsed.pool, accounts[1]);
            assert_eq!(parsed.mints, accounts[7..]);
            assert!(!parsed.has_hook);

            // With a hook the slice trails the mints and is not a mint.
            for hook_len in [2u8, 12] {
                let accounts = keys(INIT_POOL_FIXED_ACCOUNTS + n + hook_len as usize);
                let parsed =
                    parse_initialize_pool(&init_data(n, Some(hook_len)), &accounts).unwrap();
                assert_eq!(parsed.mints, accounts[7..7 + n]);
                assert!(parsed.has_hook);
            }
        }
    }

    #[test]
    fn malformed_initialize_pool_is_rejected() {
        let accounts = keys(INIT_POOL_FIXED_ACCOUNTS + 2);
        let good = init_data(2, None);
        assert!(parse_initialize_pool(&good, &accounts).is_some());

        // Wrong discriminator, every truncation, trailing bytes.
        let mut bad = good.clone();
        bad[0] ^= 1;
        assert_eq!(parse_initialize_pool(&bad, &accounts), None);
        for cut in 0..good.len() {
            assert_eq!(parse_initialize_pool(&good[..cut], &accounts), None);
        }
        let mut bad = good.clone();
        bad.push(0);
        assert_eq!(parse_initialize_pool(&bad, &accounts), None);

        // Account list not matching the token count.
        assert_eq!(parse_initialize_pool(&good, &keys(8)), None);
        assert_eq!(parse_initialize_pool(&good, &keys(10)), None);
        // A hook-less creation with extra accounts (they could be a slice).
        assert_eq!(parse_initialize_pool(&good, &keys(11)), None);

        // Token counts outside 2..=10, mismatched vector lengths.
        assert_eq!(parse_initialize_pool(&init_data(1, None), &keys(8)), None);
        assert_eq!(parse_initialize_pool(&init_data(11, None), &keys(18)), None);
        let mut bad = good.clone();
        bad[8 + 4 + 16] = 3; // second vector claims three entries
        assert_eq!(parse_initialize_pool(&bad, &accounts), None);
        // A vector length whose byte size overflows.
        let mut bad = good.clone();
        bad[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_initialize_pool(&bad, &accounts), None);

        // Option tag other than 0/1; hook slice length out of range or not
        // matched by the accounts.
        let tag = good.len() - 3;
        let mut bad = good.clone();
        bad[tag] = 2;
        assert_eq!(parse_initialize_pool(&bad, &accounts), None);
        for len in [0u8, 1, 13] {
            let data = init_data(2, Some(len));
            assert_eq!(parse_initialize_pool(&data, &keys(9 + len as usize)), None);
        }
        assert_eq!(
            parse_initialize_pool(&init_data(2, Some(2)), &keys(9)),
            None
        );
        assert_eq!(
            parse_initialize_pool(&init_data(2, Some(2)), &keys(10)),
            None
        );
    }
}
