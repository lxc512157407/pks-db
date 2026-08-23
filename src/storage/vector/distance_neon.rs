/// OPT-3: ARM NEON 向量距离计算模块
///
/// 设计决策：
/// - 独立模块，不污染原始 distance.rs 的 x86_64 代码路径
/// - 仅在 `target_arch = "aarch64"` 时编译 NEON 内联函数
/// - 非 aarch64 平台提供 fallback（委托给现有 distance 模块）
/// - 每次处理 4 个 f32（128-bit NEON 寄存器），剩余标量处理
/// - aarch64 上 NEON 为标配，无需运行时检测
///
/// 适用场景：嵌入式 ARM 平台（树莓派、Jetson、M1/M2 等）的向量检索加速
use super::distance::DistanceMetric;

// ========================================================================
// NEON 优化实现（仅 aarch64）
// ========================================================================

/// ARM NEON 加速的余弦距离计算
///
/// 使用 128-bit NEON 寄存器每次处理 4 个 f32，
/// 同时计算点积和两个向量的模平方，减少遍历次数。
///
/// # 安全性
/// 标记为 `unsafe` 是 `#[target_feature]` 的 Rust 要求。
/// aarch64 上 NEON 为标配指令集，调用方可在不检查 CPU 能力的情况下使用。
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub unsafe fn cosine_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");

    // 🟠-18.64 修复：取 min length 防止 a.len() > b.len() 时 NEON load 越界（UB）。
    let n = a.len().min(b.len());
    let mut dot = vdupq_n_f32(0.0);
    let mut norm_a = vdupq_n_f32(0.0);
    let mut norm_b = vdupq_n_f32(0.0);
    let mut i = 0;

    // NEON 批量处理：每次 4 个 f32
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        norm_a = vaddq_f32(norm_a, vmulq_f32(va, va));
        norm_b = vaddq_f32(norm_b, vmulq_f32(vb, vb));
        i += 4;
    }

    // NEON 横向求和
    let mut final_dot = vaddvq_f32(dot);
    let mut final_norm_a = vaddvq_f32(norm_a);
    let mut final_norm_b = vaddvq_f32(norm_b);

    // 标量处理剩余元素
    while i < n {
        final_dot += a[i] * b[i];
        final_norm_a += a[i] * a[i];
        final_norm_b += b[i] * b[i];
        i += 1;
    }

    // 余弦距离 = 1 - cos(a,b)
    final_norm_a = final_norm_a.sqrt();
    final_norm_b = final_norm_b.sqrt();
    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

/// ARM NEON 加速的 L2 欧几里得距离计算
///
/// 使用 128-bit NEON 寄存器每次处理 4 个 f32，
/// 计算差值平方和后取平方根。
///
/// # 安全性
/// 同 `cosine_distance_neon`。
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
pub unsafe fn l2_distance_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");

    // 🟠-18.64 修复：取 min length 防止 a.len() > b.len() 时 NEON load 越界（UB）。
    let n = a.len().min(b.len());
    let mut sum = vdupq_n_f32(0.0);
    let mut i = 0;

    // NEON 批量处理：每次 4 个 f32
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        let sq = vmulq_f32(diff, diff);
        sum = vaddq_f32(sum, sq);
        i += 4;
    }

    // NEON 横向求和
    let mut final_sum = vaddvq_f32(sum);

    // 标量处理剩余元素
    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }

    final_sum.sqrt()
}

// ========================================================================
// 统一入口：自动选择最优实现
// ========================================================================
//
// BATCH10-🟠-6 空向量距离语义文档
//
// distance_neon 公开函数不强制要求 a.len() == b.len()，遵循与
// distance() (distance/mod.rs:28-39) 一致的截断约定：
//   有效比较长度 = min(a.len(), b.len())
//   超出部分被忽略，不 panic。
//
// 空向量语义（与 distance_simd 标量回退完全对齐）：
//   - L2：空向量对距离 = 0.0（sum([]) = 0.0, sqrt = 0.0）
//   - Cosine：空向量视为零向量，norm=0.0 触发保护分支返回 1.0（最大距离）
//   - InnerProduct：空向量对距离 = 0.0
//
// NEON 内层路径通过"累加器初始为 0.0 + 零向量 norm 分支"隐式覆盖空向量；
// 此处统一入口加显式 early-return，避免不必要的 NEON 调用开销，同时
// 让语义对所有调用方一目了然。
//
// 注意：上层 distance() 已做 n = a.len().min(b.len()) 截断，
// 因此此处 a/b 长度不一致通常是调用方绕过 distance() 直调 distance_neon，
// 语义与 distance() 保持一致（静默截断）。

/// NEON 优化的向量距离计算（aarch64）/ 标量回退（其他平台）
///
/// 内部根据距离度量类型自动分派：
/// - Cosine → `cosine_distance_neon`
/// - L2 → `l2_distance_neon`
/// - InnerProduct → 委托给标准 distance 模块（NEON 无额外收益）
pub fn distance_neon(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    // 空向量 early-return：与 distance_simd 标量回退语义对齐
    if a.is_empty() || b.is_empty() {
        return match metric {
            DistanceMetric::Cosine => 1.0, // 零向量 cosine 距离定义为最大距离
            DistanceMetric::L2 => 0.0,     // 空集 L2 距离为 0
            DistanceMetric::InnerProduct => 0.0, // 空集内积为 0
        };
    }

    match metric {
        DistanceMetric::Cosine => {
            #[cfg(target_arch = "aarch64")]
            // SAFETY: aarch64 上 NEON 为标配指令集
            {
                unsafe { cosine_distance_neon(a, b) }
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                super::distance::distance(a, b, DistanceMetric::Cosine)
            }
        }
        DistanceMetric::L2 => {
            #[cfg(target_arch = "aarch64")]
            // SAFETY: aarch64 上 NEON 为标配指令集
            {
                unsafe { l2_distance_neon(a, b) }
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                super::distance::distance(a, b, DistanceMetric::L2)
            }
        }
        // 内积距离不使用 NEON 优化（收益不明显），委托标准实现
        DistanceMetric::InnerProduct => {
            super::distance::distance(a, b, DistanceMetric::InnerProduct)
        }
    }
}
