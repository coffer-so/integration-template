//! Pure math primitives of the pool that the swap path uses.
//!
//! Each submodule is a VERBATIM copy of the contract module of the same name
//! (see `scripts/port_coffer_math.py`). The contract's `math` module also
//! carries liquidity-only helpers (`liquidity_fee`, `lp_transfer_fee`,
//! `surge_bucket`, `weights`); a swap never calls them, so they are not ported.

pub mod fee_split;
pub mod fixed_point;
pub mod log_exp_math;
pub mod max_selloff;
pub mod pool_math;
pub mod surge_fee;
pub mod udiv;

pub use fee_split::*;
pub use fixed_point::*;
pub use log_exp_math::*;
pub use pool_math::*;
