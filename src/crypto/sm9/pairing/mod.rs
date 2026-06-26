//! SM9 R-ate 配对实现
//!
//! G1 × G2 → GT（GT ⊂ Fp12*）双线性配对。
//! 使用标准 R-ate Miller loop（循环 T=6s+2，66 位）+ Frobenius 收尾两步
//! + 最终幂指数 SM9 特定分解。
//!
//! 算法忠实于 GM/T 0044.5-2016 标准，参考实现 libsmx/gm-sdk-rs。
//!
//! 模块拆分（Plan 21 Phase 1，铁律 2）：
//! - `g1_scalar.rs`: G1 标量乘法、固定基表预计算
//! - `miller_loop.rs`: 标准 Miller Loop、R-ate Miller Loop、线函数辅助
//! - `precomputed.rs`: Miller Line 预计算、缓存、单配对/Multi-Miller
//! - `final_exp_mont.rs`: 最终幂指数（Montgomery 域版本）
//! - `frobenius.rs`: Frobenius 映射（G2 点的 p/p²/p³ 映像）
//! - `jacobian.rs`: G2 Jacobian 坐标运算
//! - `pairing_helpers.rs`: 线函数求值辅助（add_and_line/double_and_line 等）

pub(crate) mod final_exp_mont;
pub(crate) mod frobenius;
pub(crate) mod g1_scalar;
pub(crate) mod jacobian;
pub(crate) mod miller_loop;
pub(crate) mod pairing_helpers;
pub(crate) mod precomputed;

use crate::crypto::ec::{EcPoint, Sm9Curve};
use crate::crypto::field::Fp12;

use super::g2::EcPoint2;

// ═══════════════════════════════════════════════════════════════
// 公开 API
// ═══════════════════════════════════════════════════════════════

/// 当前构建是否具备标准 SM9 G1×G2 非退化配对能力。
pub fn sm9_pairing_available() -> bool {
    true
}

/// SM9 配对 G1×G1（主要用于调试/内部测试，标准 SM9 操作使用 G1×G2 版本）。
pub fn sm9_pairing_g1(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop::miller_loop(p, q, &curve.n, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

/// SM9 R-ate 配对 e(P, Q)：G1 × G2 → GT
///
/// P ∈ G1（Fp 点），Q ∈ G2（Fp2 点）。
/// 算法：R-ate Miller loop（循环 T=6s+2，66 位）+ Frobenius 收尾两步 + 最终幂指数。
///
/// 成本结构（Finesse, arXiv:2509.10051）：Miller loop ≈ 40%，final exp ≈ 60%。
pub fn sm9_pairing(p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop::miller_loop_r_ate(q, p, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

/// Benchmark 专用：验签真实热路径配对（Montgomery 全链路）。
#[doc(hidden)]
pub fn bench_verify_pairing_mont(
    s: &EcPoint,
    q_id: &EcPoint2,
    h_p1: &EcPoint,
    ppub: &EcPoint2,
    curve: &Sm9Curve,
) -> Fp12 {
    let ppub_lines = precomputed::cached_miller_lines(ppub, curve);
    precomputed::multi_miller_pairing_with_precomputed_second(s, q_id, h_p1, &ppub_lines, curve)
}

// ═══════════════════════════════════════════════════════════════
// re-export 子模块公共 API（保持外部调用不变）
// ═══════════════════════════════════════════════════════════════

pub use g1_scalar::{ec_add, scalar_mul_ec, scalar_mul_ec_public};
pub(crate) use g1_scalar::{g1_generator, scalar_mul_p1_public, scalar_mul_p1_secret_window};
pub(crate) use precomputed::{
    MillerLineTable, cached_miller_lines, multi_miller_pairing_with_precomputed_lines,
    multi_miller_pairing_with_precomputed_second, pairing_with_precomputed_g2,
};
