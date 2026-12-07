use anchor_lang::{prelude::*, solana_program::instruction::Instruction};

/// Coffer program (mainnet, contract release v6.1).
pub const PROGRAM_ID: Pubkey = pubkey!("8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu");

/// `sha256("global:swap")[..8]`.
const SWAP_DISCRIMINATOR: [u8; 8] = [248, 198, 158, 145, 225, 117, 135, 200];

/// `swap(amount_in: u64, minimum_amount_out: u64, token_in_index: u8,
/// token_out_index: u8)`: 26 bytes of instruction data, the two slot indices
/// coming from the `Venue::Coffer` variant.
///
/// Accounts are forwarded exactly as the off-chain builder produced them
/// (`CofferVenue::generate_swap_instruction`), the ten accounts of the
/// program's `Swap` context: pool(w), mint_in, mint_out, TitanPDA's input
/// ATA(w), TitanPDA's output ATA(w), vault_in(w), vault_out(w), TitanPDA
/// (signer via seeds), token_program_in, token_program_out. A pool without a
/// native hook, whose mints have no armed transfer hook, needs no remaining
/// accounts; the venue refuses every other pool. `minimum_amount_out` is 0:
/// this local router template has no route-level minimum-output check, so a
/// production route must provide that protection separately.
pub fn swap(
    token_in_index: u8,
    token_out_index: u8,
    amount_in: u64,
    account_metas: &[AccountMeta],
) -> Result<Vec<Instruction>> {
    let mut data = Vec::with_capacity(26);
    data.extend_from_slice(&SWAP_DISCRIMINATOR);
    data.extend_from_slice(&amount_in.to_le_bytes());
    data.extend_from_slice(&0u64.to_le_bytes());
    data.push(token_in_index);
    data.push(token_out_index);

    Ok(vec![Instruction {
        program_id: PROGRAM_ID,
        accounts: account_metas.to_vec(),
        data,
    }])
}
