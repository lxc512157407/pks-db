/// 向量距离计算模块
///
/// 支持三种距离度量：
/// - Cosine: 余弦距离 = 1 - cos(a,b)
/// - L2: 欧几里得距离
/// - InnerProduct: 内积距离 = -dot(a,b)（负内积，越小越相似）
///
/// 性能优化：
/// - x86_64 平台自动使用 AVX2+FMA SIMD 指令
/// - aarch64 平台自动使用 NEON SIMD 指令（OPT-3，嵌入式 ARM 优化）
/// - 其他平台回退到标量实现
use std::cmp::Ordering;

/// 距离度量类型
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
    /// 内积距离 = -dot(a,b)，适用于已归一化的最大内积搜索
    InnerProduct,
}

/// 计算两个向量之间的距离（SIMD 优化）
pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    match metric {
        DistanceMetric::Cosine => distance_cosine_simd(a, b),
        DistanceMetric::L2 => distance_l2_simd(a, b),
        DistanceMetric::InnerProduct => distance_ip_simd(a, b),
    }
}

/// 归一化向量到单位长度
pub fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vec.iter_mut() {
            *v /= norm;
        }
    }
}

// ========================================================================
// SIMD 优化的 L2 距离
// ========================================================================

/// AVX2 加速的 L2 距离计算（内部 unsafe 实现）
///
/// # 安全性说明
/// 此函数使用 `#[target_feature(enable = "avx2,fma")]`，Rust 要求此类函数
/// 必须标记为 `unsafe`。调用方（`distance_l2_simd`）已在调用前通过
/// `is_x86_feature_detected!("avx2")` 运行时检测确保 CPU 支持 AVX2+FMA，
/// 因此实际调用是安全的。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_l2_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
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

    let mut result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(result.as_mut_ptr(), sum);
    let mut final_sum = result.iter().sum::<f32>();

    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }

    final_sum.sqrt()
}

/// OPT-3: ARM NEON 加速的 L2 距离计算（aarch64 嵌入式优化）
///
/// 每次处理 4 个 f32（128-bit NEON 寄存器），预期提升 30-50%。
/// NEON 在 aarch64 上是标配，无需运行时检测。
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_l2_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
    let mut sum = vdupq_n_f32(0.0);
    let mut i = 0;

    // 每次处理 4 个 f32
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        let sq = vmulq_f32(diff, diff);
        sum = vaddq_f32(sum, sq);
        i += 4;
    }

    // NEON 横向相加
    let mut final_sum = vaddvq_f32(sum);

    // 剩余标量处理
    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }

    final_sum.sqrt()
}

fn distance_l2_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_l2_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 加速（嵌入式 ARM 平台）
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_l2_simd_neon(a, b);
        }
    }

    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y) * (x - y))
        .sum::<f32>()
        .sqrt()
}

// ========================================================================
// SIMD 优化的余弦距离
// ========================================================================

/// AVX2 加速的余弦距离计算（内部 unsafe 实现）
///
/// # 安全性说明
/// 同 `distance_l2_simd_avx2`，由 `distance_cosine_simd` 通过运行时
/// CPU 特性检测保证安全调用。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_cosine_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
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

    let mut dot_result: [f32; 8] = [0.0; 8];
    let mut norm_a_result: [f32; 8] = [0.0; 8];
    let mut norm_b_result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
    _mm256_storeu_ps(norm_a_result.as_mut_ptr(), norm_a);
    _mm256_storeu_ps(norm_b_result.as_mut_ptr(), norm_b);

    let mut final_dot = dot_result.iter().sum::<f32>();
    // H41 修复：scalar tail 需累加到"平方和"而非已 sqrt 的值。
    // 先合并平方和，最后统一 sqrt，否则非 8 对齐维度 norm 错误。
    let mut sum_sq_a = norm_a_result.iter().sum::<f32>();
    let mut sum_sq_b = norm_b_result.iter().sum::<f32>();

    while i < n {
        final_dot += a[i] * b[i];
        sum_sq_a += a[i] * a[i];
        sum_sq_b += b[i] * b[i];
        i += 1;
    }

    let final_norm_a = sum_sq_a.sqrt();
    let final_norm_b = sum_sq_b.sqrt();

    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

fn distance_cosine_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_cosine_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 加速（嵌入式 ARM 平台）
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_cosine_simd_neon(a, b);
        }
    }

    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 1.0;
    }
    1.0 - dot / (norm_a * norm_b)
}

/// OPT-3: ARM NEON 加速的余弦距离计算（aarch64 嵌入式优化）
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_cosine_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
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

    let mut final_dot = vaddvq_f32(dot);
    let mut final_norm_a = vaddvq_f32(norm_a);
    let mut final_norm_b = vaddvq_f32(norm_b);

    while i < n {
        final_dot += a[i] * b[i];
        final_norm_a += a[i] * a[i];
        final_norm_b += b[i] * b[i];
        i += 1;
    }

    final_norm_a = final_norm_a.sqrt();
    final_norm_b = final_norm_b.sqrt();

    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

// ========================================================================
// SIMD 优化的内积距离
// ========================================================================

/// AVX2 加速的内积距离计算（内部 unsafe 实现）
///
/// # 安全性说明
/// 同 `distance_l2_simd_avx2`，由 `distance_ip_simd` 通过运行时
/// CPU 特性检测保证安全调用。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_ip_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
    let mut dot = _mm256_setzero_ps();
    let mut i = 0;

    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
        i += 8;
    }

    let mut dot_result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
    let mut final_dot = dot_result.iter().sum::<f32>();

    while i < n {
        final_dot += a[i] * b[i];
        i += 1;
    }

    // 内积距离 = -dot，越小越相似
    -final_dot
}

/// 内积距离（标量回退 + SIMD 加速）
fn distance_ip_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_ip_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 加速（嵌入式 ARM 平台）
    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_ip_simd_neon(a, b);
        }
    }

    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    -dot
}

/// OPT-3: ARM NEON 加速的内积距离计算（aarch64 嵌入式优化）
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_ip_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
    let mut dot = vdupq_n_f32(0.0);
    let mut i = 0;

    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        i += 4;
    }

    let mut final_dot = vaddvq_f32(dot);

    while i < n {
        final_dot += a[i] * b[i];
        i += 1;
    }

    -final_dot
}

// ========================================================================
// 优先队列辅助类型（HNSW 内部使用）
// ========================================================================

/// 最大堆节点（距离最大在顶），用于 result 集合，保留最近的 ef 个
#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNode {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}

impl PartialEq for DistNode {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNode {}
impl PartialOrd for DistNode {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNode {
    fn cmp(&self, o: &Self) -> Ordering {
        // 正序：大距离 → 大 Ord → 堆顶。pop 返回最远距离。
        self.dist
            .partial_cmp(&o.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
    }
}

/// 最小堆节点（距离最小在顶），用于候选集合，优先探索最近邻
#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNodeMin {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}

impl PartialEq for DistNodeMin {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNodeMin {}
impl PartialOrd for DistNodeMin {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNodeMin {
    fn cmp(&self, o: &Self) -> Ordering {
        // 反序：小距离 → 大 Ord → 堆顶。pop 返回最近距离。
        o.dist
            .partial_cmp(&self.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}
