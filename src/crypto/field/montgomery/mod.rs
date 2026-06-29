//! Fp 快速模乘 — 平台宽乘 + 已验证 512-bit 约简
//!
//! 策略:
//!   - x86_64 + BMI2: MULX 指令加速 256×256→512 宽乘
//!   - 默认约简复用 `U512::mod_reduce`，避免 Barrett 估商偏大时产生负余数截断

use super::super::big_int::{U256, U512};

mod cios;
mod types;
mod wide;

#[cfg(feature = "manual-bench")]
pub use cios::montgomery_mul_cios_asm_experiment;
pub use cios::{
    from_montgomery, montgomery_mul_cios, montgomery_mul_cios_asm_experiment,
    montgomery_mul_cios_blocked_experiment, montgomery_sqr_cios, to_montgomery,
};
pub use types::{Fp2Mont, Fp6Mont, Fp12Mont, FpMont, LineEvalMont};
pub use wide::mul_wide_fast;

/// 快速模乘：(a · b) mod p
///
/// x86_64 + BMI2/MSVC fallback 仍复用快速 256×256 宽乘；约简阶段使用
/// 已验证的 `U512::mod_reduce`，避免 Barrett 估商偏大时产生负余数截断。
pub fn mul_mod_fast(a: &U256, b: &U256, p: &U256) -> U256 {
    let wide = mul_wide_fast(a, b);
    U512 { words: wide }.mod_reduce(p)
}

/// 快速模平方：(a²) mod p
pub fn sqr_mod_fast(a: &U256, p: &U256) -> U256 {
    mul_mod_fast(a, a, p)
}
