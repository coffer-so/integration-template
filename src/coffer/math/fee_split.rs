// PORTED VERBATIM from the Coffer contract's `src/math/fee_split.rs` (v6.1-rc9) by
// scripts/port_coffer_math.py. Only the `use` lines and `crate::` paths
// differ from the original; every other line is byte-identical and
// `tests/coffer_source_parity.rs` fails if the two ever drift. Do NOT edit
// or rustfmt the body: regenerate it instead.
//! Fee cascade: the one place a charged fee is split between the protocol,
//! the pool creator and the LPs. Shared by the swap-fee and surge-fee paths.
// Audit: H-01

use crate::coffer::constants::{CREATOR_FEE_PRECISION, PROTOCOL_FEE_PRECISION};
use crate::coffer::errors::ErrorCode;
use crate::coffer::math::udiv::{udiv, udiv_ceil};
use crate::coffer::prelude::*;

/// One fee, split three ways. `protocol + creator + lp == fee` always.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeeSplit {
    /// Protocol's share (rounded up). Booked to `protocol_fees_owed`.
    pub protocol: u64,
    /// Creator's share (rounded down). Booked to `creator_fees_owed`.
    pub creator: u64,
    /// LPs' share: the remainder. Stays in the trading reserves.
    pub lp: u64,
}

impl FeeSplit {
    /// The fee this split was computed from.
    #[cfg(test)]
    pub fn total(&self) -> u64 {
        // Parts sum to the original `u64` fee: no overflow.
        self.protocol + self.creator + self.lp
    }

    /// `protocol + creator`: what leaves the LP reserves.
    pub fn non_lp(&self) -> u64 {
        self.protocol + self.creator
    }
}

/// `ceil(amount · rate / precision)` in `u128`, checked.
fn share_ceil(amount: u64, rate: u16, precision: u64) -> Result<u64> {
    let num = (amount as u128)
        .checked_mul(rate as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    let scale = precision as u128;
    let share = udiv_ceil(num, scale);
    share.try_into().map_err(|_| ErrorCode::MathOverflow.into())
}

/// `floor(amount · rate / precision)` in `u128`, checked.
fn share_floor(amount: u64, rate: u16, precision: u64) -> Result<u64> {
    let num = (amount as u128)
        .checked_mul(rate as u128)
        .ok_or(ErrorCode::MathOverflow)?;
    udiv(num, precision as u128)
        .try_into()
        .map_err(|_| ErrorCode::MathOverflow.into())
}

/// `protocol = ceil(fee · protocol_fee_rate / PROTOCOL_FEE_PRECISION)`,
/// `creator = floor((fee − protocol) · creator_fee_rate / CREATOR_FEE_PRECISION)`,
/// `lp = fee − protocol − creator`. Rates in bps, each ≤ 100% (else error).
/// Protocol rounds up (dust-grinding cannot zero it), creator down, LPs absorb the dust.
pub fn split_fee(fee: u64, protocol_fee_rate: u16, creator_fee_rate: u16) -> Result<FeeSplit> {
    require!(
        protocol_fee_rate as u64 <= PROTOCOL_FEE_PRECISION,
        ErrorCode::ProtocolFeeRateMaxExceeded
    );
    require!(
        creator_fee_rate as u64 <= CREATOR_FEE_PRECISION,
        ErrorCode::CreatorFeeBpsMaxExceeded
    );
    let protocol = share_ceil(fee, protocol_fee_rate, PROTOCOL_FEE_PRECISION)?;
    let lp_pool = fee.checked_sub(protocol).ok_or(ErrorCode::MathUnderflow)?;
    let creator = share_floor(lp_pool, creator_fee_rate, CREATOR_FEE_PRECISION)?;
    let lp = lp_pool
        .checked_sub(creator)
        .ok_or(ErrorCode::MathUnderflow)?;
    Ok(FeeSplit {
        protocol,
        creator,
        lp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coffer::constants::{MAX_PROTOCOL_FEE_RATE, NO_CREATOR_FEE};

    #[test]
    fn protocol_rounds_up_creator_rounds_down_lp_takes_remainder() {
        // 10% of 7 = 0.7 → 1; creator 50% of 6 = 3; lp 3.
        let s = split_fee(7, 1_000, 5_000).unwrap();
        assert_eq!(
            s,
            FeeSplit {
                protocol: 1,
                creator: 3,
                lp: 3
            }
        );
        // 10% of 5 = 0.5 → 1; creator 33.33% of 4 = 1.33 → 1; lp 3.
        let s = split_fee(5, 1_000, 3_333).unwrap();
        assert_eq!(
            s,
            FeeSplit {
                protocol: 1,
                creator: 1,
                lp: 3
            }
        );
    }

    #[test]
    fn parts_always_sum_to_fee() {
        for fee in [0u64, 1, 2, 3, 9, 10, 99, 10_000, 123_456_789, u64::MAX] {
            for pr in [
                0u16,
                1,
                999,
                1_000,
                2_000,
                5_000,
                9_999,
                MAX_PROTOCOL_FEE_RATE,
            ] {
                for cr in [0u16, 1, 5_000, 9_999, 10_000] {
                    let s = split_fee(fee, pr, cr).unwrap();
                    assert_eq!(s.total(), fee, "fee={fee} pr={pr} cr={cr}");
                    assert!(s.protocol <= fee && s.creator <= fee - s.protocol);
                }
            }
        }
    }

    #[test]
    fn rate_100_percent_gives_everything_to_protocol() {
        for fee in [0u64, 1, 7, u64::MAX] {
            let s = split_fee(fee, MAX_PROTOCOL_FEE_RATE, 10_000).unwrap();
            assert_eq!(
                s,
                FeeSplit {
                    protocol: fee,
                    creator: 0,
                    lp: 0
                }
            );
        }
    }

    #[test]
    fn rate_zero_gives_nothing_to_protocol() {
        for fee in [0u64, 1, 7, u64::MAX] {
            let s = split_fee(fee, 0, NO_CREATOR_FEE).unwrap();
            assert_eq!(
                s,
                FeeSplit {
                    protocol: 0,
                    creator: 0,
                    lp: fee
                }
            );
        }
    }

    #[test]
    fn corrupt_rate_above_precision_is_rejected_not_misbooked() {
        assert!(split_fee(10, 10_001, NO_CREATOR_FEE).is_err());
        assert!(split_fee(10, 1_000, 10_001).is_err());
        assert!(split_fee(10, 10_000, 10_000).is_ok());
    }

    use proptest::prelude::*;

    fn exact_floor(lp_pool: u64, cr: u16) -> u64 {
        ((lp_pool as u128) * (cr as u128) / CREATOR_FEE_PRECISION as u128) as u64
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_000))]

        #[test]
        fn t14_prop_conservation(fee in any::<u64>(), pr in 0u16..=10_000, cr in 0u16..=10_000) {
            let s = split_fee(fee, pr, cr).unwrap();
            prop_assert_eq!(s.protocol + s.creator + s.lp, fee);
            prop_assert_eq!(s.total(), fee);
            prop_assert_eq!(s.non_lp(), s.protocol + s.creator);
            prop_assert!(s.protocol <= fee);
            prop_assert!(s.creator <= fee - s.protocol);
            prop_assert!(s.lp <= fee - s.protocol);
        }

        /// Also: the protocol share does not depend on the creator rate.
        #[test]
        fn t14_prop_creator_is_floor_of_lp_remainder(fee in any::<u64>(), pr in 0u16..=10_000, cr in 0u16..=10_000) {
            let s = split_fee(fee, pr, cr).unwrap();
            let base = split_fee(fee, pr, 0).unwrap();
            prop_assert_eq!(s.protocol, base.protocol);
            let lp_pool = fee - s.protocol;
            prop_assert_eq!(s.creator, exact_floor(lp_pool, cr));
            prop_assert!(s.creator <= exact_floor(fee, cr));
        }

        #[test]
        fn t14_prop_monotone_in_creator_bps(fee in any::<u64>(), pr in 0u16..=10_000, a in 0u16..=10_000, b in 0u16..=10_000) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let s_lo = split_fee(fee, pr, lo).unwrap();
            let s_hi = split_fee(fee, pr, hi).unwrap();
            prop_assert!(s_hi.creator >= s_lo.creator);
            prop_assert!(s_hi.lp <= s_lo.lp);
            prop_assert_eq!(s_hi.protocol, s_lo.protocol);
        }

        /// 100% creator share takes the whole LP remainder; 0% leaves it to the LPs.
        #[test]
        fn t14_prop_corner_shares(fee in any::<u64>(), pr in 0u16..=10_000) {
            let full = split_fee(fee, pr, 10_000).unwrap();
            prop_assert_eq!(full.lp, 0);
            prop_assert_eq!(full.creator, fee - full.protocol);
            let none = split_fee(fee, pr, 0).unwrap();
            prop_assert_eq!(none.creator, 0);
            prop_assert_eq!(none.lp, fee - none.protocol);
        }

        /// Splitting a fee into `k` pieces pays the creator at most `k − 1`
        /// units more in total; `protocol + creator <= piece` on every piece.
        #[test]
        fn t14_prop_split_trade_never_overpays_creator(fee in 0u64..1_000_000_000, k in 2u64..=6, pr in 0u16..=10_000, cr in 0u16..=10_000) {
            let whole = split_fee(fee, pr, cr).unwrap();
            let part = fee / k;
            let rem = fee - part * (k - 1);
            let mut creator_sum = 0u64;
            for piece in std::iter::repeat_n(part, (k - 1) as usize).chain(std::iter::once(rem)) {
                let s = split_fee(piece, pr, cr).unwrap();
                prop_assert!(s.protocol + s.creator <= piece);
                creator_sum += s.creator;
            }
            prop_assert!(creator_sum <= whole.creator + (k - 1), "sum {creator_sum} whole {}", whole.creator);
        }
    }
}
