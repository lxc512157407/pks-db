//! GPU SM 面 API（Plan34 S2-1：crypto-gm 门控的 SM2/SM9/SM3 批量计算）。
//!
//! Plan34 S2-2 随 crypto 域迁入 pks-crypto：CPU fallback 依赖域内原语
//! （U256/Sm2Curve/Fp/Sm3Hash 就在本 crate）。GPU 侧实现（Vulkan 管线）
//! 已随域迁入 pks_gpu（sm_gpu.rs/sm3_gpu.rs，不依赖 crypto）；
//! 根包 `crate::storage::gpu::` 门面继续 re-export 本面，全库引用零改动。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]

#[cfg(feature = "gpu")]
use pks_gpu::gpu::with_gpu_lock;
#[cfg(feature = "crypto-gm")]
use pks_gpu::gpu::types::{Sm2MulResult, Sm9MulResult};

// ========================================================================
// SM2 标量乘法
// ========================================================================

/// SM2 批量标量乘法（当前固定走 CPU）
///
/// GPU 路径已禁用。实测结论（2026-06 release build）：
/// GPU 着色器用逐位 mod_mul，有严格串行依赖链，GPU 并行优势无法发挥。
/// 所有 batch 大小下 GPU 均比 CPU 慢 2-50 倍。
/// 瓶颈在 GPU 着色器算法本身（submit 占 99.9%），非调度开销。
///
/// GPU 实现代码保留在 sm_gpu.rs，未来着色器算法改进后
/// （Montgomery/Barrett 约简 + 预计算窗口法）可恢复调用：
///   `with_gpu_lock(|ctx| ctx.batch_sm2_scalar_mul(scalars, base_x, base_y))`
#[cfg(feature = "crypto-gm")]
pub fn batch_sm2_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    batch_sm2_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 回退：SM2 逐个标量乘法
#[cfg(feature = "crypto-gm")]
fn batch_sm2_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    // BugHunt-R2 FIX (BUG-16): SM2 私钥为 256 位 = 8 u32，未对齐时返回零。
    // BATCH4-🟠-12 加固：未对齐输入不再静默，添加 warn 日志便于诊断。
    // 返回类型保持不变（Sm2MulResult），因改 Result 会 break 公共 API。
    if !scalars.len().is_multiple_of(8) {
        tracing::warn!(
            scalar_len = scalars.len(),
            "batch_sm2_scalar_mul_cpu: scalars length not a multiple of 8, returning empty result"
        );
        return Sm2MulResult {
            result_x: vec![],
            result_y: vec![],
            result_inf: vec![],
        };
    }
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];
    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm2Curve;
    use crate::crypto::field::Fp;
    let curve = Sm2Curve::params();
    let gx = U256::from_u32_slice(base_x).unwrap_or(U256::ZERO);
    let gy = U256::from_u32_slice(base_y).unwrap_or(U256::ZERO);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));
    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]).unwrap_or(U256::ZERO);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        let result_point = curve.scalar_mul(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            let _ = result_point.x.v.to_u32_slice(&mut rx);
            let _ = result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }
    Sm2MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

// ========================================================================
// SM9 标量乘法
// ========================================================================

/// SM9 批量标量乘法（当前固定走 CPU）
///
/// 与 SM2 同理，GPU 标量乘法实测无效（逐位 mod_mul 串行依赖）。
/// GPU 实现代码保留在 sm_gpu.rs，算法改进后可恢复调用。
#[cfg(feature = "crypto-gm")]
pub fn batch_sm9_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    batch_sm9_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 回退：SM9 逐个标量乘法
#[cfg(feature = "crypto-gm")]
fn batch_sm9_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];
    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm9Curve;
    use crate::crypto::field::Fp;
    let curve = Sm9Curve::params();
    let gx = U256::from_u32_slice(base_x).unwrap_or(U256::ZERO);
    let gy = U256::from_u32_slice(base_y).unwrap_or(U256::ZERO);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));
    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]).unwrap_or(U256::ZERO);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        let result_point = crate::crypto::sm9::scalar_mul_ec_public(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            let _ = result_point.x.v.to_u32_slice(&mut rx);
            let _ = result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }
    Sm9MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

// ========================================================================
// SM3 哈希
// ========================================================================

/// GPU 批量 SM3 哈希（静态缓存，自动回退 CPU）
#[cfg(feature = "crypto-gm")]
pub fn batch_sm3_hash(messages: &[u32]) -> Vec<u32> {
    #[cfg(feature = "gpu")]
    {
        if let Some(result) = with_gpu_lock(|ctx| ctx.batch_sm3_hash(messages))
            && let Ok(hashes) = result
        {
            return hashes;
        }
    }
    batch_sm3_hash_cpu(messages)
}

/// CPU 回退：逐个 SM3 哈希计算
#[cfg(feature = "crypto-gm")]
fn batch_sm3_hash_cpu(messages: &[u32]) -> Vec<u32> {
    // BugHunt-R2 FIX (BUG-17): SM3 512 位块 = 16 u32，未对齐时返回零
    if !messages.len().is_multiple_of(16) {
        return vec![];
    }
    let count = messages.len() / 16;
    let mut result = vec![0u32; count * 8];
    for i in 0..count {
        let block = &messages[i * 16..(i + 1) * 16];
        let mut bytes = [0u8; 64];
        for j in 0..16 {
            let word = block[j].to_be_bytes();
            bytes[j * 4..(j + 1) * 4].copy_from_slice(&word);
        }
        let hash = crate::crypto::sm3::Sm3Hash::hash(&bytes);
        for j in 0..8 {
            let offset = j * 4;
            result[i * 8 + j] = u32::from_be_bytes([
                hash[offset],
                hash[offset + 1],
                hash[offset + 2],
                hash[offset + 3],
            ]);
        }
    }
    result
}


#[cfg(all(test, feature = "crypto-gm"))]
mod sm_api_cpu_tests {
    use super::*;

    #[test]
    fn batch_sm2_misaligned_returns_empty() {
        // BUG-16：scalars 非 8 对齐 → 空结果
        let r = batch_sm2_scalar_mul(&[1u32, 2, 3], &[], &[]);
        assert!(r.result_x.is_empty() && r.result_y.is_empty());
        assert!(r.result_inf.is_empty());
    }

    #[test]
    fn batch_sm3_misaligned_returns_empty() {
        // BUG-17：messages 非 16 对齐 → 空
        assert!(batch_sm3_hash(&[0u32; 15]).is_empty());
    }

    #[test]
    fn batch_sm3_aligned_returns_word_hashes() {
        // 2 块 512bit → 2×8 word 输出
        let msgs: Vec<u32> = vec![0u32; 32];
        let out = batch_sm3_hash(&msgs);
        assert_eq!(out.len(), 16, "每块 8 word");
        // 全零输入两块哈希相同
        assert_eq!(&out[..8], &out[8..], "确定性");
    }

    #[test]
    fn batch_sm9_zero_scalar_marks_infinity() {
        // 零标量 → inf=1（单位元直通）
        let scalars = vec![0u32; 8];
        let base_x = vec![1u32; 8];
        let base_y = vec![1u32; 8];
        let r = batch_sm9_scalar_mul(&scalars, &base_x, &base_y);
        assert_eq!(r.result_inf.len(), 1);
        assert_eq!(r.result_inf[0], 1, "0×G = 无穷远点");
    }

    #[test]
    fn batch_sm9_misaligned_truncates() {
        // 非 8 对齐：count = len/8 向下取整
        let scalars = vec![0u32; 9];
        let base = vec![0u32; 8];
        let r = batch_sm9_scalar_mul(&scalars, &base, &base);
        assert_eq!(r.result_inf.len(), 1, "9/8=1 批");
    }
}
