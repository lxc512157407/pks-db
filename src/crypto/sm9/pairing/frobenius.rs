//! G2 Frobenius 运算（R-ate Miller loop 收尾专用）
//!
//! 在 Miller loop 循环结束后，需要两步 Frobenius 收尾：
//!   T += π₁(Q),  T += -π₂(Q)
//! 其中 π₁ 是 p 次 Frobenius，π₂ 是 p² 次 Frobenius。
//!
//! Frobenius 常量来源：GB/T 38635.1-2020 及参考实现 libsmx/gm-sdk-rs。
//! 这些是 γ = u^k 的预计算值，避免运行时重复求幂。

use std::sync::OnceLock;

use super::super::super::big_int::U256;
use super::super::super::field::{Fp, Fp2};
use super::super::g2::EcPoint2;
use super::super::g2_helpers::u256_from_hex;

// ── Frobenius 常量（SM9 固定标准参数）──────────────────────────────
//
// 为什么用 OnceLock：这些修正因子只依赖 SM9 素数 p 和扩域定义，是全进程唯一常量。
// 原实现每次 Frobenius 收尾都会重新解析 hex 并构造 Fp2；现在首次调用解析一次，
// 后续所有 pairing / line 预计算共享。它不是带 Key 的业务缓存，因此不需要 LRU。

struct G2FrobeniusConsts {
    x1_inv: Fp2,
    y1_inv: Fp2,
    x2_inv: Fp2,
}

static G2_FROBENIUS_CONSTS: OnceLock<G2FrobeniusConsts> = OnceLock::new();

fn g2_frobenius_consts(p: U256) -> &'static G2FrobeniusConsts {
    G2_FROBENIUS_CONSTS.get_or_init(|| G2FrobeniusConsts {
        // π₁ 的 x 修正因子逆 = u^{-(p-1)/3} mod p
        x1_inv: Fp2::new(
            Fp::new(
                u256_from_hex("B640000002A3A6F0E303AB4FF2EB2052A9F02115CAEF75E70F738991676AF24A"),
                p,
            ),
            Fp::zero(p),
        ),
        // π₁ 的 y 修正因子逆 = u^{-(p-1)/2} mod p
        y1_inv: Fp2::new(
            Fp::new(
                u256_from_hex("49DB721A269967C4E0A8DEBC0783182F82555233139E9D63EFBD7B54092C756C"),
                p,
            ),
            Fp::zero(p),
        ),
        // π₂ 的 x 修正因子逆 = u^{-2(p-1)/3} mod p
        x2_inv: Fp2::new(
            Fp::new(
                u256_from_hex("B640000002A3A6F0E303AB4FF2EB2052A9F02115CAEF75E70F738991676AF249"),
                p,
            ),
            Fp::zero(p),
        ),
    })
}

/// G2 点的 p 次 Frobenius：π₁(Q)
///
/// 对仿射点 Q = (x, y) ∈ E'(Fp2)：
///   x₁ = x.conj() · X1_INV   （Fp2 共轭后乘修正因子）
///   y₁ = y.conj() · Y1_INV
///
/// 推导：Frobenius σ_p 作用在 Fp2 上是共轭（u^p = -u），但 twist 坐标系
/// 需要额外乘 γ 因子以保持在 E'(Fp2) 上。
pub fn g2_frobenius_p(q: &EcPoint2, p: U256) -> EcPoint2 {
    let fc = g2_frobenius_consts(p);
    EcPoint2::new(q.x.conj().mul(&fc.x1_inv), q.y.conj().mul(&fc.y1_inv))
}

/// G2 点的 -π₂(Q)（p² 次 Frobenius 取负）
///
/// 对仿射点 Q = (x, y) ∈ E'(Fp2)：
///   x₂ = x · X2_INV           （两次共轭 = 无变化，只乘修正因子）
///   y₂ = y                    （π₂(Q).y = -Q.y，取负后变回 Q.y）
///
/// 推导：π₂ = π₁²，y 修正因子平方 = Y1² = u^{(p-1)} = -1 mod p（因 u²=-2
/// 定义扩张），故 π₂(Q).y = (-Q.y)，-π₂(Q) 的 y 坐标 = Q.y。
pub fn g2_frobenius_p2_neg(q: &EcPoint2, p: U256) -> EcPoint2 {
    let fc = g2_frobenius_consts(p);
    EcPoint2::new(q.x.mul(&fc.x2_inv), q.y)
}
