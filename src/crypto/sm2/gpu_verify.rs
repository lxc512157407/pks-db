//! SM2 批量验签（rayon 多核并行 + GPU 路由预留）
//!
//! ## 架构
//!
//! - `should_use_gpu(n)`：GPU 可用 && n >= 阈值 → 路由到本模块做批量并行验签
//! - 本模块用 **CPU 标量乘 + rayon 并行** 保证正确性
//! - GPU compute shader (`sm2_scalar_mul.comp`) 的 `mod_mul` 有已知 bug
//!   （512-bit 约简缺失 `2^256 mod p` 权重因子，导致结果错误），
//!   待修复后可切换到 GPU 批量标量乘路径
//!
//! ## 验签方程（GB/T 32918.2）
//!
//! 对每个 i，验证 `r_i == e_i + x_i (mod n)`，
//! 其中 `(x_i, y_i) = s_i·G + t_i·P`，`e_i = SM3(ZA || M_i)`，
//! `t_i = (r_i + s_i) mod n`。
//!
//! ## 标量乘优化
//!
//! - sG：8-bit comb 固定基表（`scalar_mul_g_8bit_ct_linear`，全局预计算）
//! - tP：Jacobian 坐标标量乘（`scalar_mul_pub`，公开标量无需常量时间）

use super::sign::Sm2Signature;
use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm2Curve};
use crate::crypto::sm3::Sm3Hash;

/// 判断是否应使用批量并行验签路径
///
/// 动态检测：GPU 可用 && 批量数 >= 阈值。
/// 阈值由 `GPU_SM2_VERIFY_THRESHOLD` 全局原子控制（默认 64），
/// 可通过 `set_crypto_gpu_thresholds()` 运行时调整（CAMAL/RL 驱动）。
/// 小批量走 CPU 逐条路径更快（并行调度开销 > 计算收益）。
#[inline]
pub fn should_use_gpu(n: usize) -> bool {
    use std::sync::atomic::Ordering;
    crate::storage::gpu::thresholds::is_gpu_available()
        && n >= crate::storage::gpu::thresholds::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed)
}

/// 批量并行验签（同公钥场景）
///
/// 预检 + sG + tP + 点加 + SM3 + 比较，全部在 rayon 并行中逐条独立完成。
/// 每个签名独立验证（避免批量合并的数学错误），仅共享 ZA 常量。
///
/// 内部使用 CPU 标量乘（8-bit comb + Jacobian），待 GPU kernel 修复后
/// 可切换到 `batch_sm2_scalar_mul` 批量 GPU 路径。
pub fn batch_verify_same_pubkey_gpu(
    public_key: &EcPoint,
    za: &[u8; 32],
    messages: &[&[u8]],
    sigs: &[Sm2Signature],
) -> Vec<bool> {
    use rayon::prelude::*;

    let curve = Sm2Curve::params();

    // 每个签名独立并行验证（rayon 自动分发到所有核心）
    (0..sigs.len())
        .into_par_iter()
        .map(|i| verify_single(public_key, za, messages[i], &sigs[i], &curve))
        .collect()
}

/// 验证单个签名（预检 → sG + tP → 点加 → SM3 → 比较）
fn verify_single(
    public_key: &EcPoint,
    za: &[u8; 32],
    message: &[u8],
    sig: &Sm2Signature,
    curve: &Sm2Curve,
) -> bool {
    // 预检：r, s ∈ [1, n-1]
    if sig.r.is_zero() || sig.s.is_zero() || !sig.r.lt(&curve.n) || !sig.s.lt(&curve.n) {
        return false;
    }

    // t = (r + s) mod n，须非零（t=0 时 sG+tP=O，无法验证）
    let t = sig.r.add_mod(&sig.s, &curve.n);
    if t.is_zero() {
        return false;
    }

    // (x1, y1) = sG + tP
    // sG: 8-bit comb 固定基表（全局预计算 G 表，最快）
    // tP: Jacobian 坐标标量乘（公开标量，无需常量时间）
    let sg = curve.scalar_mul_g_8bit_ct_linear(&sig.s);
    let tp = curve.scalar_mul_pub(&t, public_key);
    let point = curve.add(&sg, &tp);
    if point.is_infinity() {
        return false;
    }

    // e = SM3(ZA || M)
    let mut hasher = Sm3Hash::new();
    hasher.update(za);
    hasher.update(message);
    let e = match U256::from_bytes_be(&hasher.finalize()) {
        Ok(e) => e,
        Err(_) => return false,
    };

    // 验证 r == (e + x1) mod n
    let expected_r = e.add_mod(&point.x.v, &curve.n);
    sig.r.to_bytes_be() == expected_r.to_bytes_be()
}
