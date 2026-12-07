//! Coffer swap-route test — the same end-to-end suite the example passes,
//! run against `CofferVenue` through `swap_route_v3` in LiteSVM on live
//! mainnet v6.1 pools. Runs every declared direction of each pool below;
//! SKIPs cleanly without SOLANA_RPC_URL / a fresh `make build-program`.

mod common;

use common::{run_swap_route, RouteConfig};
use solana_pubkey::{pubkey, Pubkey};
use titan_integration_template::coffer_venue::{CofferVenue, COFFER_PROGRAM_ID};

/// `5dDez…`: 4 tokens with a Token-2022 mint; `BN4wp…`: 2 tokens, 80/20.
/// The pools created on the v6.1 program hold Token-2022 mints whose
/// extensions require matching token-account extensions; the shared route
/// harness funds plain 165-byte token accounts, which the program rejects
/// with `InvalidVault`, so they are not listed here.
const POOLS: [Pubkey; 2] = [
    pubkey!("5dDezuaofYZUBdab8gSWY3ys86VbMrTxsRuf3ayqe8GJ"),
    pubkey!("BN4wpuvb4TyNbNigMW9cWYYrBfCH2NcquGp4AKxe8Lxm"),
];

fn venue_programs() -> Vec<Pubkey> {
    vec![COFFER_PROGRAM_ID]
}

#[tokio::test]
async fn swap_route_all_directions() {
    for pool in POOLS {
        eprintln!("--- pool {pool}");
        run_swap_route::<CofferVenue>(RouteConfig {
            pool,
            venue_programs: venue_programs(),
        })
        .await;
    }
}
