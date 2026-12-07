# Titan AMM Integration Template

A reference implementation and test suite for adding AMMs, CLMMs, and proprietary liquidity engines to Titan’s routing layer.

## Overview

Titan aggregates liquidity from heterogeneous venues (AMMs, CLMMs, orderbooks, proprietary pools) under a single unified quoting and routing interface.

This repository provides:

- A compact `TradingVenue` template for describing quote math, token metadata, account loading, and swap instruction shape
- A robust boundary-search engine for computing safe swap-size ranges
- Token metadata utilities, including Token-2022 support
- A caching abstraction for efficient on-chain account loading
- Simulation tests using LiteSVM ensuring off-chain quotes match on-chain execution
- Pricing tests ensuring the reported marginal price is consistent with the quoted output
- A fully worked Raydium example implementation

This template is the starting point for integrating your AMM into Titan.

## On-Chain CPI Template

This repo also includes `program-template/`, an Anchor template for the venue CPI
adapter Titan's router program calls during routed swaps.

Use it to verify your venue's on-chain swap instruction shape against Titan
router account layout and TitanPDA custody.

Required tools:

- rustc 1.97.1 (pinned in `rust-toolchain.toml`)
- anchor-cli 1.2.2 — `make build-program` runs `anchor build --ignore-keys`,
  which older Anchor CLIs don't support

Then build:

```bash
cargo check --manifest-path program-template/Cargo.toml
make build-program
```

The program template includes a real Raydium AMM CPI example plus a minimal
`venues/template.rs` file showing the common venue adapter shape.

## Core Components

- `TradingVenue`: implement account parsing, state refresh, token metadata,
  protocol labeling, exact-in quote math, and swap instruction construction.
- `QuoteRequest` / `QuoteResult`: Titan routes `ExactIn` only. All amounts and
  prices use raw atom units, not UI decimal scaling.
- `QuoteResult::price`: report the marginal derivative
  `d(output_atoms) / d(input_atoms)`. It must be positive, non-increasing, and
  consistent with `expected_output`.
- `bounds`: finds safe input ranges from a zero-input-safe `quote()`.
- `TokenInfo`: covers SPL Token, Token-2022, and transfer fee metadata. Do not
  duplicate transfer-fee handling in quote math.
- `AccountsCache`: loads required on-chain accounts with RPC caching.

## Included Tests

Every venue must pass the same shared suite in `tests/common/mod.rs`, run through
`tests/example.rs` for the Raydium reference and `tests/your_venue.rs` for your
integration.

- Construction and boundaries: deserialization, state loading, token info,
  boundary quotes, and no heap allocation inside `quote()`.
- Simulation: LiteSVM swaps compare on-chain output to off-chain `quote()` at
  boundaries and random samples, while checking accounts, monotonicity, and
  quote speed.
- Pricing: `price` must be positive, non-increasing, and bracket the realized
  average rate: `price(b) <= (f(b) - f(a)) / (b - a) <= price(a)`. The tests
  include atom-rounding slack for truncated integer outputs.

## Implementing Your Own Venue

Fill in the skeleton at **`src/your_venue/mod.rs`**, then wire the matching tests,
route builder, and program template files below. `program-template/...` means
`program-template/programs/titan-v3-venue-template`.

| Layer | File | Function / item | Update required |
| --- | --- | --- | --- |
| Creation parser | `src/your_venue/mod.rs` | `YOUR_PROGRAM_ID` | Replace with your venue's on-chain program id. |
| Creation parser | `src/your_venue/mod.rs` | `parse_pool_creations()` | Detect real pool-creation instructions and return `PoolCreation { protocol, pool, mints }`. |
| Creation parser | `tests/your_venue_creation.rs` | constants + `your_venue_pool_creation()` | Add a no-RPC fixture for one real pool-creation instruction. |
| Quote layer | `src/trading_venue/protocol.rs` | `PoolProtocol::YourPoolProtocol` | Rename or replace with your real protocol variant and display string. |
| Quote layer | `src/your_venue/mod.rs` | `YourVenue` fields | Add the pool state your quote math needs. |
| Quote layer | `src/your_venue/mod.rs` | `FromAccount::from_account()` | Deserialize the pool account and record state accounts to refresh. |
| Quote layer | `src/your_venue/mod.rs` | `protocol()` | Return your real `PoolProtocol` variant. |
| Quote layer | `src/your_venue/mod.rs` | `update_state()` | Fetch accounts through `AccountsCache`, deserialize live state, populate `token_info`, and initialize the venue. |
| Quote layer | `src/your_venue/mod.rs` | `quote()` | Implement exact-in quote math, including raw-atom marginal price. |
| Quote layer | `src/your_venue/mod.rs` | `generate_swap_instruction()` | Build your venue's swap instruction with the same per-leg `AccountMeta` shape the route builder will pass through. |
| Quote layer | `tests/your_venue.rs` | `pool()` + `programs()` | Point the shared off-chain suite at a real pool and required program binaries. |
| Route builder | `src/swap_route/mod.rs` | `Venue` enum | Add your route-builder venue variant in the same position and shape as the program template enum. |
| Route builder | `src/swap_route/mod.rs` | `protocol_to_venue()` | Map your `PoolProtocol` to your route-builder `Venue`; include any CPI parameters the program template must pass to your adapter. |
| Program layer | `program-template/.../src/state.rs` | `Venue` enum | Add the matching program-template venue variant, including any CPI parameters your adapter needs. |
| Program layer | `program-template/.../src/instructions/venues/template.rs` | `swap(<venue fields>, amount_in, account_metas)` | Replace this template with your venue CPI adapter: set program id, discriminator, and exact-in serialization. If renamed, remove the old placeholder so the scorecard no longer sees the default id. |
| Program layer | `program-template/.../src/instructions/venues/mod.rs` | `pub mod <venue>;` | Register your venue CPI adapter. |
| Program layer | `program-template/.../src/instructions/swap_route_v3.rs` | `perform_cpi_swap()` | Dispatch your `Venue` variant to your venue CPI adapter. |
| Program layer | `program-template/.../tests/venue_parity.rs` | parity cases | Add cases proving the route-builder and program-template venue enums serialize identically. |
| Program layer | `program-template/.../tests/your_venue_route.rs` | `pool()` + `venue_programs()` | Point the route simulation at a real pool and CPI program dependencies. |

If your swap CPI touches additional runtime programs, include them in
`program_dependencies()` and in the test program lists above.

### Running the tests

```bash
make build-program   # build the Titan router program template
make check-structure # fast no-RPC sanity checks
make test-example   # the Raydium reference suite — always green
make test-venue     # YOUR venue's suite (red until you implement YourVenue)
make scorecard      # print the integration scorecard only
make dump-programs  # fetch the program binaries the simulation tests load
```

The example and your venue run the *same* shared suite, so both are held to the
same bar. Everything runs cleanly on a fresh clone: the construction, simulation,
and pricing tests need a mainnet RPC endpoint (and, for the simulations, dumped
program binaries), so they **SKIP with an explanation** instead of failing when
those prerequisites are absent. To run them for real:

```bash
export SOLANA_RPC_URL=https://...   # a mainnet RPC endpoint
make build-program                  # rebuild the Titan router program template
make dump-programs                  # one-time: dump the venue programs into programs/
make test-example
make test-venue
```

`make check-structure` runs unit tests, scorecard assertions, and `Venue` enum
parity checks without requiring RPC.

`make scorecard` prints both scorecard sections: the *Example* section is your
always-green baseline (all four layers wired), and the *Your venue* section
tracks which placeholders you've replaced across the creation parser, quote,
program, and route-builder layers.

If your venue passes the suite, your quote() logic is sufficient to be assessed by
our team and go through the next stages of integration.

## Tips for Integrators
1. Always support zero-input quoting
2. Keep your deserialization strictly defensive, never panic
3. Don’t perform I/O, allocate heap memory, or panic inside quote()
4. A quote must average under 1 microsecond (1µs) — see the quoting_speed test
5. Make sure your instruction accounts match the program’s expectations
6. Report a marginal `price` in raw output atoms per raw input atom — positive, non-increasing in size, and consistent with `expected_output`

## Coffer venue

This fork implements the template for **Coffer** (mainnet program
`8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu`, contract release **v6.1**,
tag `v6.1-rc9`): a 2..=10-token weighted AMM with virtual liquidity, a
ceil-rounded swap fee split between the protocol, the pool creator and the
LPs, a per-token sliding-window sell-off cap and a surge fee that rises as
that window fills. Pools may hold SPL Token and Token-2022 mints.

### What is implemented

| Layer | Where |
| --- | --- |
| Contract port | `src/coffer/{constants,math/*}.rs` are byte-for-byte copies of the contract modules (only `use` lines and `crate::` paths differ) and `errors.rs` is generated from the contract's error enum: `python3 scripts/port_coffer_math.py [<coffer-pool crate src>]`. `state.rs` mirrors the 2304-byte pool account field for field; `swap.rs` is the swap handler with the account plumbing, CPIs and events removed. The `coffer` module is `#[rustfmt::skip]`. |
| Quote layer | `src/coffer_venue/mod.rs`: `CofferVenue` (`PoolProtocol::Coffer`), `parse_pool_creations`, `update_state` (pool + mints + vaults + Clock sysvar), `directions_num`, `quote`, `generate_swap_instruction`, `AddressLookupTableTrait`. `price.rs` is the closed-form marginal price, `domain.rs` the surge-free routing domain, `mint.rs` / `vault.rs` the Token-2022 and vault state a swap depends on, `instruction.rs` the `swap` builder and the `initialize_pool` decoder. |
| Route builder | `Venue::Coffer { token_in_index, token_out_index }` in `src/swap_route/mod.rs`. |
| Program layer | `program-template/.../venues/coffer.rs` CPI adapter, dispatch in `swap_route_v3.rs`, parity cases in `tests/venue_parity.rs`, route simulation in `tests/your_venue_route.rs`. |
| Production bytecode | `programs/8iQtGj9mcUfFUGaiCpPy89swC3s8YTC8FhVZWfgeZhwu.so` (sha256 `b6c3af13…5f9cb13`, 1 105 888 bytes, byte-identical to the mainnet program), committed and pinned by the fixture suite so the offline tests run the exact mainnet build. |

### Pools the venue refuses

- **Pools with a native pool hook.** A pool can be created with a
  `hook_program` (immutable): third-party code the pool calls before and
  after every swap, which can deny the swap or override the fee rate, and
  whose account slice must lead the instruction's remaining accounts. No
  off-chain quote can reproduce it, so such a pool is rejected at every entry
  point: `from_account`, `update_state`, `quote`,
  `generate_swap_instruction`; `parse_pool_creations` does not report its
  creation. The protocol admin's `hook_disabled` switch does not lift the
  refusal (it can be flipped back between a quote and the swap). The policy
  lives in one function, `coffer_venue::unsupported_pool`. No mainnet pool has
  a hook today.
- **Accounts that are not v6.1 pools.** A pool account must be exactly 2304
  bytes. A pre-v6.1 pool (1683 bytes) cannot be swapped until it is migrated
  (`LayoutVersionMismatch` on-chain) and is refused here too.

### Quote semantics

A direction cannot trade, and `quote` returns an error, while any of these
holds: the pool or its swaps are disabled; the input token is deactivated
(buying it still works); either vault is frozen; a mint's live decimals differ
from the value pinned on the pool; either mint cannot move through a plain
transfer right now (see Token-2022 below). Each condition is re-read on every
refresh and lifts on the first refresh after it clears.

`amount == 0` returns a zero-output sentinel with the spot price on every
tradable direction. Window, LP-balance, vault-balance and routing limits
produce a **partial fill** (`not_enough_liquidity = true`, `amount` = the
largest supported input, `expected_output` = the exact output at that
amount). The caller must request that returned amount when building the
executed swap; `generate_swap_instruction` preserves its input request, as
Titan requires. `minimum_amount_out` is 0: the route-level minimum output is
the router's responsibility.

**Fees.** The swap fee is `ceil(input * swap_fee_rate / 1e6)`. Its split
(protocol share rounded up, creator share of the remainder rounded down, LPs
keep the rest) changes the pool's balances but never the user's output, and
the port reproduces all three buckets exactly.

**Sell-off window.** Each token can cap how much of it is sold per sliding
window, as a share of its virtual balance snapshotted when the window opens.
The quote runs the contract's own window transition (rotation, snapshot,
carry-over rescale) at the refreshed Clock. Buying a capped token rebases its
open window, so a token's sell limit moves after swaps in either direction.

**Surge (dynamic) fee routing policy.** Past a configurable fill threshold of
that window the contract carves a surge fee out of the output: the taxed span
is cut into four moving segments, each charged at its own average rate. That
charge has no pointwise derivative and, with a curve that reaches 100%, the
net output stops growing, so Titan's pricing contract (monotone output,
positive non-increasing marginal price consistent with the output) cannot be
met there. The venue therefore quotes only the prefix where the contract
charges zero surge. With `cap` and `before` resolved by the contract's window
transition, the additional input limit is

```text
max(0, floor(cap * threshold / 10000) - before)
```

for a non-zero cap and an enabled surge curve with `threshold < 10000`.
Beyond it the venue returns a partial fill; once the window is in the surge
zone, positive requests return zero fill and `bounds` has no tradable range,
while the reverse direction is evaluated independently. The port itself
(`CofferVenue::quote_onchain`, `coffer::swap::quote_exact_in`) computes the
full surge charge and matches the program across the whole window.

**Token-2022.**

- Plain Token-2022 mints, and mints carrying extensions that do not change a
  transfer (metadata, mint close authority, permanent delegate,
  interest-bearing, scaled UI amount, default account state, an *unarmed*
  transfer hook, an *unpaused* pausable config), trade like SPL mints.
- **Transfer fees.** `quote` is the pool's exchange function: input atoms
  reaching the vault to output atoms leaving the vault. It does not apply
  mint transfer fees; they are reported through `TokenInfo`
  (`transfer_fee`, `maximum_fee`, resolved for the refreshed epoch) and
  applied by the router, as the template requires. The program takes the
  gross amount the user sends and nets both legs, so for a user sending `x`:
  `received = f(x - fee_in(x)) - fee_out(f(..))`, where `f` is
  `quote(..).expected_output`. The policy suite proves that identity against
  the production program, and `CofferVenue::quote_onchain` is the same
  pipeline in one call. The sell-off window is consumed by the net input.
- A mint with an **armed transfer hook** (the extension names a program)
  needs the hook's extra accounts in every transfer; a **paused** mint
  rejects every transfer. Both block every direction touching that token and
  nothing else (`MintBlock`), as does a pool vault that lacks the
  token-account extension its mint requires (`InvalidVault` on-chain).

**Refresh.** Every update reloads the pool, mints, vaults and Clock and
rebuilds the limits and curve parameters; nothing a quote reads survives a
refresh. A failed update leaves the venue uninitialized until a complete one
succeeds. The token set is the only thing fixed at construction (the contract
cannot change it), and `update_state` rejects a pool whose mints or token
programs differ from the ones it was built from. `directions_num` is
structural: every ordered pair of slots, independent of mutable state, so a
direction that is merely paused is never dropped; `bounds` and `quote`
answer whether it can trade now.

### Tests

```bash
# no RPC: unit tests (including the contract's own math tests), scorecard, enum parity
make check-structure

# no RPC: source parity, pinned-ELF fixtures, policy suite, creation fixture
COFFER_CONTRACT_SRC=<coffer-pool crate>/src make test-coffer-offline

# RPC-gated: the shared suite and the route program on live pools
export SOLANA_RPC_URL=https://...
make build-program && make dump-programs
make test-example
make test-venue                 # COFFER_TEST_POOL=<pubkey> narrows to one pool
cargo test --release --test coffer_live_census -- --nocapture
```

| Suite | What it proves |
| --- | --- |
| `--lib` | The port's unit tests plus the contract's own unit and property tests of the copied math, the layout offsets, the creation decoder, the routing-domain boundary against the contract's surge function. |
| `tests/coffer_source_parity.rs` | The copied modules are byte-identical to the contract; error variants, messages and frozen codes match; every account struct matches the contract field for field and its documented offsets; the swap handler, hook and transfer-fee sources match pinned digests, so a contract change forces a re-review of `src/coffer/swap.rs`. SKIPs without the contract checkout. |
| `tests/coffer_fixtures.rs` | Synthetic pools with the real layout, PDAs and vaults, executed on the production ELF in LiteSVM. Every swap asserts the user and vault deltas and a **byte-identical post-swap pool account**; every refusal asserts the program's revert code. Covers 50/50, 80/20, 20/80 and 10-token pools (decimals 0 to 18, both token programs) across fee, protocol-share and creator-share configurations; the sell-off window (exact boundary, chunked sells, rotation after one and two periods, disabled, zero and tightened caps, buy-side rebase); eight surge-curve shapes across the whole window and the routing policy at its boundary; kill switches, LP- and vault-balance caps, a broken concentration slot, the u64 ceiling, dust; state rewritten between refreshes (range-manager moves, reconfiguration, liquidity scaling) and a stale clock; Titan's pricing invariants; quote latency (60 to 70 ns) and no allocation in `quote`. |
| `tests/coffer_policy.rs` | Hooked pools refused at every entry point for every flag combination, with the program's `HookAccountsInvalid` / `HookPaused` behaviour and the disabled-hook case where the program accepts a swap the venue still refuses; the Token-2022 matrix (transfer fee on either or both sides, capped, epoch schedules, 0% and 100%, the fee composition identity, armed and unarmed transfer hooks, paused and resumed mints, pinned decimals, other extensions, malformed TLV); vault freeze and thaw on both token programs; layout, owner and discriminator refusals; failed refreshes. |
| `tests/your_venue_creation.rs` | A real mainnet v6.1 `initialize_pool` instruction is decoded to its pool and mints; a creation naming a hook and a pre-v6.1 creation are not reported. |
| `tests/your_venue.rs`, `program-template/.../tests/your_venue_route.rs` | Titan's shared suite and the routed `swap_route_v3` simulation on live pools. |
| `tests/coffer_live_census.rs` | Every live v6.1 pool: classification, and exact parity of real swaps on the production ELF with token accounts that carry the extensions each mint requires. |

Live census on 2026-12-07 (33 v6.1 pools): none has a native hook or a
non-zero transfer fee; 27 initialize and 6 are unseeded (their vaults do not
exist yet); 353 of 400 declared directions are quotable, and 1 059 swaps
executed on the production ELF matched the quote and the predicted pool
account exactly, including the pools holding Token-2022 mints with
`Pausable`, an unarmed `TransferHook`, `DefaultAccountState`,
`ScaledUiAmount` and `PermanentDelegate`. One pool holds a mint with an armed
transfer hook: the venue blocks both of its directions and the plain swap
reverts on-chain.

Live pools used by the shared suite: `5dDez…` (4 tokens, one Token-2022
mint), `CSgrE…` (9 tokens; slot 6 has the only live sell-off cap, 10% per
hour, with an 80% surge threshold), `BN4wp…` (80/20 weights), `AL4yx…` (LP
balance far below the virtual balance). The route simulation uses `5dDez…`
and `BN4wp…`.

### Known limitations

- **`mean_value_theorem` (shared suite) fails on directions that pay many
  output atoms per input atom.** The contract rounds the swap fee UP in input
  atoms, so the exact output curve is a staircase with a flat step every
  `1 / fee_rate` atoms. The shared test allows two output atoms of slack per
  chord; where one input atom is worth more than that (for example WSOL into
  a 6-decimal token at roughly a million atoms per atom) a short chord that
  contains one fee step exceeds it, and no pointwise price can pass (a chord
  with a step followed by one without forces `p(b) <= chord1 < chord2 <=
  p(b)`). It passes on `BN4wp…` and `AL4yx…`, fails on `5dDez…` and
  `CSgrE…`, and passes on zero-fee fixture pools of the same shapes; output
  and price monotonicity hold everywhere. `examples/mvt_diag.rs` reports the
  residual per direction.
- **The surge zone is not routed** (see the routing policy). Routing it needs
  a quote convention that accepts a segmented output charge.
- **The shared harness cannot simulate pools whose mints require token-account
  extensions** (it funds plain 165-byte accounts, which the program rejects
  with `InvalidVault`). `tests/coffer_live_census.rs` covers those pools.
- **Clock staleness.** The window arithmetic uses the Clock captured at
  `update_state`. With no refresh between the quote and the landing block the
  pool state is unchanged and only the window position differs: inside a
  window the carry-over decays and the execution pays at least the quote;
  across a rotation with the token's virtual balance below its previous
  snapshot the new cap is smaller, and the execution can pay less than quoted
  or revert with `MaxSelloffExceeded`. The port evaluated at the block time
  reproduces the execution exactly, so the residual is purely the clock: keep
  the Clock sysvar (already in `get_required_pubkeys_for_update`) refreshed
  with the pool and enforce the route-level minimum output. The template's
  `RpcClientCache` keeps positive entries forever, so reset it or use a fresh
  cache before each refresh.
- **User token accounts are outside a venue snapshot**: a frozen, memo-required
  or CPI-guarded user account fails on-chain regardless of the quote.
- An unseeded pool whose vaults do not exist yet fails `update_state` and
  stays uninitialized until it is seeded.
- A routed swap with the surge fee active needs more than the default
  200 000 compute units (the four-segment charge costs four extra curve
  evaluations); inside the routed domain the surge fee is zero, but budget
  for it if the surge zone is ever routed.
