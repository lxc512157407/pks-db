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
unsafe fn distance_l2_avx2(a: &[f32], b: &[f32]) -> f32 {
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

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_l2_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;
    let n = a.len();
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
    let mut final_sum = vaddvq_f32(sum);
    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }
    final_sum.sqrt()
}

pub(crate) fn distance_l2_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_l2_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_l2_neon(a, b) }
    }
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
unsafe fn distance_cosine_avx2(a: &[f32], b: &[f32]) -> f32 {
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
    // H41 修复：scalar tail 需累加到平方和，最后统一 sqrt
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

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_cosine_neon(a: &[f32], b: &[f32]) -> f32 {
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

pub(crate) fn distance_cosine_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_cosine_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_cosine_neon(a, b) }
    }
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
unsafe fn distance_ip_avx2(a: &[f32], b: &[f32]) -> f32 {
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
    -final_dot
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_ip_neon(a: &[f32], b: &[f32]) -> f32 {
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

pub(crate) fn distance_ip_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            // SAFETY: 运行时已检测 AVX2+FMA 支持
            unsafe { return distance_ip_avx2(a, b) }
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: aarch64 上 NEON 为标配指令集
        unsafe { return distance_ip_neon(a, b) }
    }
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    -dot
}
