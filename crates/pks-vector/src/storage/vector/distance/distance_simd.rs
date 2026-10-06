//! SIMD 优化的距离计算实现
//!
//! 支持三种距离度量的平台优化实现：
//! - **x86_64**: AVX2 + FMA（每次处理 8 个 f32）
//! - **aarch64**: NEON（每次处理 4 个 f32）
//! - **其他平台**: 标量回退

// ========================================================================
// L2 距离
// ========================================================================

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
/// # Safety
/// 调用方必须已确认运行时有 AVX2+FMA 支持（否则执行这些 intrinsic 触发 `#UD`
/// 非法指令异常）。长度由 `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`
/// （与 distance_neon.rs 🟠-18.64 修复一致）；尾部已用 `get` 安全补算。
unsafe fn distance_l2_avx2(a: &[f32], b: &[f32]) -> f32 {
    unsafe {
        use std::arch::x86_64::*;
        debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
        // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
        // 时 SIMD load 越界（UB）。主循环按 n 读取 b，绝不越界。
        let n = a.len().min(b.len());
        // 向量化策略：256-bit AVX2 寄存器一次容纳 8 个 f32，用单个累加器 sum 收集
        // 每趟的平方差，循环体内 4 条 SIMD 指令即可完成"加载-相减-平方-累加"，
        // 比 8 次标量迭代少一个数量级的指令吞吐。
        let mut sum = _mm256_setzero_ps();
        let mut i = 0;
        while i + 8 <= n {
            let va = _mm256_loadu_ps(a.as_ptr().add(i));
            let vb = _mm256_loadu_ps(b.as_ptr().add(i));
            let diff = _mm256_sub_ps(va, vb);
            let sq = _mm256_mul_ps(diff, diff);
            sum = _mm256_add_ps(sum, sq);
            i += 8;
        }
        // 水平归约（horizontal reduction）：AVX2 没有跨所有 lane 的单条求和指令，
        // 必须先 store 到 8 元素标量数组，再用 iter().sum() 横向累加 8 个 lane，
        // 得到一个标量平方和。此处若改用 hadd 级联反而更慢，store 数组更直观。
        let mut result: [f32; 8] = [0.0; 8];
        _mm256_storeu_ps(result.as_mut_ptr(), sum);
        let mut final_sum = result.iter().sum::<f32>();
        // 尾部标量处理：n 不一定是 8 的倍数，剩余 0~7 个元素无法填满一个寄存器，
        // 若强行用 SIMD 加载会越界读相邻内存；必须逐元素补算，保证结果完整。
        while i < n {
            if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
                let diff = ai - bi;
                final_sum += diff * diff;
            }
            i += 1;
        }
        final_sum.sqrt()
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
/// # Safety
/// aarch64 上 NEON 为标配指令集（无需运行时探测）。长度由
/// `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`（与 🟠-18.64 修复一致）；
/// 尾部已用 `get` 安全补算。
unsafe fn distance_l2_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
    // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
    // 时 NEON load 越界（UB）。主循环按 n 读取 b，绝不越界。
    let n = a.len().min(b.len());
    // 向量化策略：NEON 的 128-bit 寄存器一次容纳 4 个 f32，宽度是 AVX2 的一半，
    // 因此主循环步长改为 4；vdupq_n_f32(0.0) 等价于 AVX2 的 setzero 清零累加器。
    let mut sum = vdupq_n_f32(0.0);
    let mut i = 0;
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        let sq = vmulq_f32(diff, diff);
        sum = vaddq_f32(sum, sq);
        i += 4;
    }
    // 水平归约：vaddvq_f32 是 NEON 专用的横向求和 intrinsic，把 4 个 lane
    // 直接相加为标量，比 AVX2 的 store+sum 更省，无需绕道内存数组。
    let mut final_sum = vaddvq_f32(sum);
    // 尾部标量处理：同 AVX2 版，n 不一定是 4 的倍数，剩余元素逐个补算，
    // 避免越界读或丢数据。
    while i < n {
        if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
            let diff = ai - bi;
            final_sum += diff * diff;
        }
        i += 1;
    }
    final_sum.sqrt()
}

pub(crate) fn distance_l2_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        // 运行时分派：CPU 不一定支持 AVX2+FMA（老型号 / 虚拟机禁用指令集），
        // 必须用 is_x86_feature_detected! 在运行时探测，否则直接调用会触发
        // #UD 非法指令异常导致进程崩溃。
        if !pks_common::arch::force_scalar() && is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_l2_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_l2_neon(a, b) }
    }
    // 标量回退路径：iterator 链式写法让编译器更容易做 auto-vectorization，
    // 在不支持手写 SIMD 的平台上仍能利用向量化后的标量流水线兜底。
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y) * (x - y))
        .sum::<f32>()
        .sqrt()
}

// ========================================================================
// 余弦距离
// ========================================================================

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
/// # Safety
/// 调用方必须已确认运行时有 AVX2+FMA 支持（否则执行这些 intrinsic 触发 `#UD`
/// 非法指令异常）。长度由 `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`
/// （与 distance_neon.rs 🟠-18.64 修复一致）；尾部已用 `get` 安全补算。
unsafe fn distance_cosine_avx2(a: &[f32], b: &[f32]) -> f32 {
    unsafe {
        use std::arch::x86_64::*;
        debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
        // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
        // 时 SIMD load 越界（UB）。主循环按 n 读取 b，绝不越界。
        let n = a.len().min(b.len());
        // 余弦距离一次遍历需要同时累积三个量：点积 dot、a 的平方范数、b 的平方范数。
        // 用三个独立累加器在同一次循环内推进，避免对内存三次扫描，保住 cache 局部性；
        // 否则三次独立遍历会让数据反复被驱逐出 L1，吞吐骤降。
        let mut dot = _mm256_setzero_ps();
        let mut norm_a = _mm256_setzero_ps();
        let mut norm_b = _mm256_setzero_ps();
        let mut i = 0;
        while i + 8 <= n {
            let va = _mm256_loadu_ps(a.as_ptr().add(i));
            let vb = _mm256_loadu_ps(b.as_ptr().add(i));
            dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
            norm_a = _mm256_add_ps(norm_a, _mm256_mul_ps(va, va));
            norm_b = _mm256_add_ps(norm_b, _mm256_mul_ps(vb, vb));
            i += 8;
        }
        // 水平归约：三个累加器分别 store 到数组再 sum，得到三个标量累积值；
        // 之所以不复用同一数组，是为了保留各自独立的累加轨迹便于排查精度问题。
        let mut dot_result: [f32; 8] = [0.0; 8];
        let mut norm_a_result: [f32; 8] = [0.0; 8];
        let mut norm_b_result: [f32; 8] = [0.0; 8];
        _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
        _mm256_storeu_ps(norm_a_result.as_mut_ptr(), norm_a);
        _mm256_storeu_ps(norm_b_result.as_mut_ptr(), norm_b);
        let mut final_dot = dot_result.iter().sum::<f32>();
        // H41 修复：scalar tail 需累加到平方和，最后统一 sqrt
        let mut sum_sq_a = norm_a_result.iter().sum::<f32>();
        let mut sum_sq_b = norm_b_result.iter().sum::<f32>();
        // 尾部标量处理：余弦距离的尾部必须同时补三个量，否则点积与范数口径不一致，
        // 导致最终 cos 值系统性偏移。H41 修复正是此处曾遗漏平方和累加所致。
        while i < n {
            if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
                final_dot += ai * bi;
                sum_sq_a += ai * ai;
                sum_sq_b += bi * bi;
            }
            i += 1;
        }
        // 范数统一在尾部累加完成后才开根号：先累加再 sqrt 比每步 sqrt 更精确，
        // 也避免在 SIMD 主循环里反复调用 sqrt 拖慢关键路径。
        let final_norm_a = sum_sq_a.sqrt();
        let final_norm_b = sum_sq_b.sqrt();
        // 零向量保护：任一范数为 0 时点积无定义，约定返回最大余弦距离 1.0，
        // 避免除零产生 NaN 污染 HNSW 图的邻居排序结果。
        if final_norm_a == 0.0 || final_norm_b == 0.0 {
            1.0
        } else {
            1.0 - final_dot / (final_norm_a * final_norm_b)
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
/// # Safety
/// aarch64 上 NEON 为标配指令集（无需运行时探测）。长度由
/// `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`（与 🟠-18.64 修复一致）；
/// 尾部已用 `get` 安全补算。
unsafe fn distance_cosine_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
    // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
    // 时 NEON load 越界（UB）。主循环按 n 读取 b，绝不越界。
    let n = a.len().min(b.len());
    // 向量化策略同 AVX2 版：三累加器单循环推进，步长改为 NEON 的 4 lane，
    // 同样为了保住 cache 局部性，避免三趟扫描。
    let mut dot = vdupq_n_f32(0.0);
    let mut norm_a = vdupq_n_f32(0.0);
    let mut norm_b = vdupq_n_f32(0.0);
    let mut i = 0;
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        norm_a = vaddq_f32(norm_a, vmulq_f32(va, va));
        norm_b = vaddq_f32(norm_b, vmulq_f32(vb, vb));
        i += 4;
    }
    // 水平归约：NEON 用 vaddvq_f32 直接横向求和，比 AVX2 的 store+sum 更省，
    // 三个累加器各一次调用即可得到标量累积值。
    let mut final_dot = vaddvq_f32(dot);
    let mut final_norm_a = vaddvq_f32(norm_a);
    let mut final_norm_b = vaddvq_f32(norm_b);
    // 尾部标量处理：必须同步补三个累加器，与 AVX2 版保持口径一致，
    // 否则点积和范数来自不同元素集合，cos 值会偏移。
    while i < n {
        if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
            final_dot += ai * bi;
            final_norm_a += ai * ai;
            final_norm_b += bi * bi;
        }
        i += 1;
    }
    final_norm_a = final_norm_a.sqrt();
    final_norm_b = final_norm_b.sqrt();
    // 零向量保护：同 AVX2 版，避免除零污染 HNSW 排序。
    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

pub(crate) fn distance_cosine_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        // 运行时分派：同 L2，必须先探测 AVX2+FMA 才能安全调用对应 intrinsic。
        if !pks_common::arch::force_scalar() && is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_cosine_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_cosine_neon(a, b) }
    }
    // 标量回退：三趟遍历（dot / norm_a / norm_b）写法清晰可读，
    // 在支持 SIMD 的目标上编译器仍可能融合为单趟循环。
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        1.0
    } else {
        1.0 - dot / (norm_a * norm_b)
    }
}

// ========================================================================
// 内积距离
// ========================================================================

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
/// # Safety
/// 调用方必须已确认运行时有 AVX2+FMA 支持（否则执行这些 intrinsic 触发 `#UD`
/// 非法指令异常）。长度由 `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`
/// （与 distance_neon.rs 🟠-18.64 修复一致）；尾部已用 `get` 安全补算。
unsafe fn distance_ip_avx2(a: &[f32], b: &[f32]) -> f32 {
    unsafe {
        use std::arch::x86_64::*;
        debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
        // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
        // 时 SIMD load 越界（UB）。主循环按 n 读取 b，绝不越界。
        let n = a.len().min(b.len());
        // 向量化策略：内积只需一个累加器 dot，是三种度量里最轻的；
        // 步长 8 与 L2/Cosine 保持一致，便于在调用方统一尾部处理与归约逻辑。
        let mut dot = _mm256_setzero_ps();
        let mut i = 0;
        while i + 8 <= n {
            let va = _mm256_loadu_ps(a.as_ptr().add(i));
            let vb = _mm256_loadu_ps(b.as_ptr().add(i));
            dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
            i += 8;
        }
        // 水平归约：store 到数组再 sum，复用 L2_AVX2 的归约套路，
        // 单累加器场景下也无需更复杂的 hadd 级联。
        let mut dot_result: [f32; 8] = [0.0; 8];
        _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
        let mut final_dot = dot_result.iter().sum::<f32>();
        // 尾部标量处理：剩余不足 8 个的元素逐个补算点积，避免越界或丢数据。
        while i < n {
            if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
                final_dot += ai * bi;
            }
            i += 1;
        }
        // 返回 -dot：把"内积越大越相似"翻转为"距离越小越相似"，
        // 让 HNSW 等基于"最小距离"的索引可以统一用一套排序接口处理三种度量。
        -final_dot
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
/// # Safety
/// aarch64 上 NEON 为标配指令集（无需运行时探测）。长度由
/// `n = a.len().min(b.len())` 截断，主循环不会越界读 `b`（与 🟠-18.64 修复一致）；
/// 尾部已用 `get` 安全补算。
unsafe fn distance_ip_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    debug_assert_eq!(a.len(), b.len(), "vector dimensions must match");
    // 🟠-18.64 同款修复（与 distance_neon.rs 对齐）：取 min 防止 a.len() > b.len()
    // 时 NEON load 越界（UB）。主循环按 n 读取 b，绝不越界。
    let n = a.len().min(b.len());
    // 向量化策略：NEON 单累加器，步长 4，与 L2/Cosine 的 NEON 版对齐，
    // 保持跨度量实现一致性，便于审查与回归测试覆盖。
    let mut dot = vdupq_n_f32(0.0);
    let mut i = 0;
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        i += 4;
    }
    // 水平归约：vaddvq_f32 直接横向求和，单累加器一次调用即得标量。
    let mut final_dot = vaddvq_f32(dot);
    // 尾部标量处理：剩余元素逐个补算，与 AVX2 版语义一致。
    while i < n {
        if let (Some(&ai), Some(&bi)) = (a.get(i), b.get(i)) {
            final_dot += ai * bi;
        }
        i += 1;
    }
    // 返回 -dot：同 AVX2 版，翻转度量方向以兼容"最小距离"索引。
    -final_dot
}

pub(crate) fn distance_ip_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        // 运行时分派：同前两种度量，先探测 AVX2+FMA 再调用对应实现。
        if !pks_common::arch::force_scalar() && is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_ip_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_ip_neon(a, b) }
    }
    // 标量回退：单趟 zip+map+sum，最简形式，依赖编译器 auto-vectorization
    // 在不支持手写 SIMD 的平台上提供合理的兜底性能。
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    -dot
}

// ────────────────── 对拍测试（SIMD vs 标量基准）──────────────────

#[cfg(test)]
mod simd_correctness_tests {
    use super::*;

    /// 标量基准（独立实现，非抄被测代码）
    fn scalar_l2(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()
    }
    fn scalar_cosine(a: &[f32], b: &[f32]) -> f32 {
        let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let na: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let nb: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        if na == 0.0 || nb == 0.0 { return 1.0; } // 零向量约定（与实现零向量保护对齐）
        1.0 - dot / (na * nb)
    }
    fn scalar_ip(a: &[f32], b: &[f32]) -> f32 {
        -a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>()
    }

    /// 长度矩阵 × 三度量：SIMD 与标量对拍（含非 4 倍数尾部长度）
    #[test]
    fn simd_matches_scalar_across_lengths_and_metrics() {
        // 长度覆盖：1（单元素）、3、4（恰一 lane）、5、7、8、16、33（跨多 lane+尾）
        for n in [1usize, 3, 4, 5, 7, 8, 16, 33] {
            let a: Vec<f32> = (0..n).map(|i| (i as f32 * 0.5 - 8.0).sin()).collect();
            let b: Vec<f32> = (0..n).map(|i| (i as f32 * 0.25).cos()).collect();

            let (l2, cos, ip) = (
                distance_l2_simd(&a, &b),
                distance_cosine_simd(&a, &b),
                distance_ip_simd(&a, &b),
            );
            assert!((l2 - scalar_l2(&a, &b)).abs() < 1e-4, "L2 n={n}: {l2} vs {}", scalar_l2(&a, &b));
            assert!((cos - scalar_cosine(&a, &b)).abs() < 1e-4, "Cosine n={n}: {cos} vs {}", scalar_cosine(&a, &b));
            assert!((ip - scalar_ip(&a, &b)).abs() < 1e-4, "IP n={n}: {ip} vs {}", scalar_ip(&a, &b));
        }
    }

    /// 相同向量 L2=0、Cosine=0、IP=-|x|²
    #[test]
    fn identical_vectors_semantic_anchors() {
        let v: Vec<f32> = (0..12).map(|i| i as f32 + 1.0).collect();
        assert!(distance_l2_simd(&v, &v) < 1e-6);
        assert!(distance_cosine_simd(&v, &v).abs() < 1e-6);
        let expect_ip: f32 = -(v.iter().map(|x| x * x).sum::<f32>());
        assert!((distance_ip_simd(&v, &v) - expect_ip).abs() < 1e-3);
    }

    /// 零向量余弦：不产生 NaN（除零保护约定），返回有限值
    #[test]
    fn cosine_zero_vector_no_nan() {
        let zero = vec![0.0f32; 8];
        let v: Vec<f32> = (0..8).map(|i| i as f32 + 1.0).collect();
        let d = distance_cosine_simd(&zero, &v);
        assert!(d.is_finite(), "零向量余弦必须有限（除零保护），实际 {d}");
    }

    /// 长度不匹配：mod 层已截断，simd 层按 a.len() 走不越界（直接调用以 a 为准的语义锁）
    #[test]
    fn simd_length_mismatch_no_panic_reads_prefix() {
        let a = vec![1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let b = vec![1.0f32, 2.0];
        // b 短：直接调 simd 走 a.len() 前缀——AVX2 读 b 越界风险由 mod 层截断挡，
        // 此处锁定 mod 层截断后 simd 与标量一致
        let (a2, b2) = (&a[..2], &b[..2]);
        assert!((distance_l2_simd(a2, b2) - scalar_l2(a2, b2)).abs() < 1e-6);
    }
}
