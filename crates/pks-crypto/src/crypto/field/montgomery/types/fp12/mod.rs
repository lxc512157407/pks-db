//! Montgomery 域 Fp12 试验类型。

use super::fp2::Fp2Mont;
use super::fp6::Fp6Mont;
use crate::crypto::big_int::U256;

/// Phase 3B 试验类型：Montgomery 域 Fp12，元素为 a + b·w，w² = v。
///
/// 踩坑记录：Fp12 的二次扩张不是 `w²=-1`，而是 `w²=v`。
/// 因此 `bd·w²` / `b²·w²` 需要在 Fp6 中执行 `·v`，槽位变换为
/// `(x,y,z)·v = (z·u, x, y)`。这条链路同时依赖 Fp2 的 `u²=-2` 和
/// Fp6 的 `v³=u`，是配对/Frobenius/final exponentiation 的核心风险点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fp12Mont {
    pub a: Fp6Mont,
    pub b: Fp6Mont,
    p: U256,
}

mod arith;
mod frob;

pub use arith::*;
pub use frob::*;

#[cfg(test)]
mod coverage_tests;
