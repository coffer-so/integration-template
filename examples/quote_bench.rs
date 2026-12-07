//! Quote-latency micro-benchmark of the contract port: the bare curve call,
//! the full `quote_exact_in` without a sell-off window, and the same with a
//! cap and surge curve configured.
//!
//! ```bash
//! cargo run --release --example quote_bench
//! ```
use std::time::Instant;
use titan_integration_template::coffer::math::PoolMath;
use titan_integration_template::coffer::state::CofferPool;
use titan_integration_template::coffer::swap::{EpochTransferFee, SwapEnv, quote_exact_in};

fn main() {
    let mut pool = CofferPool {
        token_count: 2,
        swap_fee_rate: 3_000,
        protocol_fee_rate: 2_000,
        ..Default::default()
    };
    for (i, w) in [(0usize, 8_000u64), (1, 2_000)] {
        pool.tokens[i].config.normalized_weight = w;
        pool.tokens[i].dynamics.virtual_balance = 5_000_000_000_000;
        pool.tokens[i].dynamics.actual_balance = 2_500_000_000_000;
        pool.token_decimals[i] = 9;
    }
    let env = SwapEnv {
        decimals_in: 9,
        decimals_out: 9,
        transfer_fee_in: EpochTransferFee::NONE,
        transfer_fee_out: EpochTransferFee::NONE,
        vault_out_amount: u64::MAX,
        now: 0,
    };
    let n = 200_000u64;
    // log-uniform amounts from 1 to 1e12
    let amounts: Vec<u64> = (0..n)
        .map(|i| (10f64.powf(12.0 * (i as f64) / (n as f64))) as u64 + 1)
        .collect();
    let mut acc = 0u64;
    let t = Instant::now();
    for &a in &amounts {
        acc = acc.wrapping_add(
            PoolMath::calc_out_given_in(
                5_000_000_000_000,
                8_000,
                5_000_000_000_000,
                2_000,
                a,
                2_500_000_000_000,
            )
            .unwrap(),
        );
    }
    println!(
        "calc_out_given_in avg: {:.1} ns  ({acc})",
        t.elapsed().as_nanos() as f64 / n as f64
    );
    let t = Instant::now();
    for &a in &amounts {
        acc = acc.wrapping_add(
            quote_exact_in(&pool, a, 0, 0, 1, &env)
                .unwrap()
                .amount_out_user,
        );
    }
    println!(
        "quote_exact_in (no surge) avg: {:.1} ns ({acc})",
        t.elapsed().as_nanos() as f64 / n as f64
    );
    // Cap and surge curve on the input token; the window opens at `now`.
    let cfg = &mut pool.tokens[0].config;
    cfg.max_selloff_pct = 10_000;
    cfg.max_selloff_period_length = 3600;
    cfg.variable_fee_threshold_pct = 10;
    cfg.variable_fee_slope_low_pct = 100;
    cfg.variable_fee_slope_mid_pct = 1000;
    cfg.variable_fee_slope_high_pct = 3000;
    cfg.variable_fee_kink_pct = 50;
    pool.tokens[0].dynamics.selloff_vb_snapshot = 5_000_000_000_000;
    let t = Instant::now();
    let mut ok = 0;
    for &a in &amounts {
        if let Ok(q) = quote_exact_in(&pool, a, 0, 0, 1, &env) {
            acc = acc.wrapping_add(q.amount_out_user);
            ok += 1;
        }
    }
    println!(
        "quote_exact_in (surge, {ok} ok) avg: {:.1} ns ({acc})",
        t.elapsed().as_nanos() as f64 / n as f64
    );
    let t = Instant::now();
    for &a in &amounts {
        acc = acc.wrapping_add(((a as f64 / 5e12).powf(4.0) * 1e9) as u64);
    }
    println!(
        "f64 powf avg: {:.1} ns ({acc})",
        t.elapsed().as_nanos() as f64 / n as f64
    );
}
