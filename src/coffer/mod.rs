//! Off-chain port of the `coffer-pool` swap path (Coffer contracts, `v6.1-rc9`,
//! the build live on mainnet).
//!
//! Layout:
//! - `constants`, `math::*` — VERBATIM copies of the contract modules (only
//!   `use` lines and `crate::` paths changed). `tests/coffer_source_parity.rs`
//!   diffs them against the contract source (`COFFER_CONTRACT_SRC`, default
//!   the sibling checkout) so any upstream change is caught.
//! - `errors` — generated mirror of the Anchor `#[error_code]` enum.
//! - `state`, `prelude` — hand-written mirrors of the Anchor-only pieces (the
//!   2304-byte pool account, the prelude) with the same names and layout.
//! - `swap` — the quote path: `instructions/user/swap.rs::execute` with the
//!   account plumbing, CPIs and events removed. The pinned-ELF fixture suite
//!   proves it against the production program: exact payout and a
//!   byte-identical post-swap pool account.

pub mod constants;
pub mod errors;
pub mod math;
pub mod prelude;
pub mod state;
pub mod swap;

/// Lets the verbatim `constants.rs` resolve `anchor_lang::prelude::Pubkey`.
pub mod anchor_lang {
    pub mod prelude {
        pub use solana_pubkey::Pubkey;
    }
}
