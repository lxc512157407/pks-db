use super::*;
/// SIMD 比较操作类型（与 protocol::FilterOp 的数值分支对齐）
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SimdCmp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}

/// SIMD 向量化 Int64 过滤 — 直接操作 TypedColumn 底层 `&[i64]`
///
/// 快速路径：当列底层为 `TypedColumn::I64` 时，AVX2 一次比较 4 个 i64。
/// 回退路径：非 I64 列逐行解包。
// =============================================================================
// SAFETY 注释
// =============================================================================
// filter SIMD 向量化比较：ymm/q 寄存器使用由调用方保证不冲突，f32 对齐 32 字节，CPU 不支持 AVX2 时回退到纯 Rust 实现
// =============================================================================

pub fn simd_filter_i64(column: &ColumnBlock, target: i64, cmp: SimdCmp) -> Vec<usize> {
    // 快速路径：底层 I64 typed buffer → 真 SIMD
    if let Some(slice) = column.data.as_i64_slice() {
        return simd_filter_i64_slice(slice, target, cmp);
    }
    // 非 I64 列回退：逐行解包
    (0..column.row_count)
        .filter_map(|i| {
            column.get(i).and_then(|v| {
                let v = v.as_i64()?;
                if simd_cmp_i64(v, target, cmp) {
                    Some(i)
                } else {
                    None
                }
            })
        })
        .collect()
}

/// SIMD 向量化 Int64 等值过滤 — 向后兼容包装
pub fn simd_filter_i64_eq(column: &ColumnBlock, target: i64) -> Vec<usize> {
    simd_filter_i64(column, target, SimdCmp::Eq)
}

// ========================================================================
// 第十三批洼地清偿：非 I64 backing 的逐行回退臂 + 标量比较六分支。
// ========================================================================
#[cfg(test)]
mod r24_simd_fallback_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use std::sync::Arc;

    fn i32_col(vals: Vec<i32>) -> ColumnBlock {
        let n = vals.len();
        ColumnBlock {
            data: TypedColumn::I32(Arc::new(vals)),
            pending: Vec::new(),
            null_bitmap: vec![false; n],
            zone_map: None,
            encoding: crate::columnar_store::Encoding::Plain,
            row_count: n,
        }
    }

    /// 非 I64 backing → 逐行解包回退臂（44-57）+ simd_cmp_i64 六比较（67-75）。
    #[test]
    fn r24_fallback_and_cmp_matrix() {
        let col = i32_col(vec![1, -5, 3]);
        assert_eq!(simd_filter_i64(&col, 3, SimdCmp::Eq), vec![2]);
        assert_eq!(simd_filter_i64(&col, 3, SimdCmp::Ne), vec![0, 1]);
        assert_eq!(simd_filter_i64(&col, 0, SimdCmp::Gt), vec![0, 2]);
        assert_eq!(simd_filter_i64(&col, 1, SimdCmp::Gte), vec![0, 2]);
        assert_eq!(simd_filter_i64(&col, 0, SimdCmp::Lt), vec![1]);
        assert_eq!(simd_filter_i64(&col, 1, SimdCmp::Lte), vec![0, 1]);
        // 向后兼容包装器
        assert_eq!(simd_filter_i64_eq(&col, -5), vec![1]);
        // 空 I32 列回退
        assert!(simd_filter_i64(&i32_col(vec![]), 1, SimdCmp::Eq).is_empty());
    }
}

/// 标量比较（供回退路径和测试使用）
#[inline]
pub fn simd_cmp_i64(v: i64, target: i64, cmp: SimdCmp) -> bool {
    match cmp {
        SimdCmp::Eq => v == target,
        SimdCmp::Ne => v != target,
        SimdCmp::Gt => v > target,
        SimdCmp::Gte => v >= target,
        SimdCmp::Lt => v < target,
        SimdCmp::Lte => v <= target,
    }
}

/// x86_64 SIMD 实现：AVX2 优先（一次 4 个 i64），回退 SSE2（一次 2 个）
#[cfg(target_arch = "x86_64")]
pub(crate) fn simd_filter_i64_slice(slice: &[i64], target: i64, cmp: SimdCmp) -> Vec<usize> {
    let _len = slice.len();
    let mut matches = Vec::new();

    // AVX2 快路径
    if !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("avx2") {
        unsafe { simd_filter_i64_avx2(slice, target, cmp, &mut matches) };
    } else {
        unsafe { simd_filter_i64_sse2(slice, target, cmp, &mut matches) };
    }
    matches
}

/// AVX2 实现：一次处理 4 个 i64
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_op_in_unsafe_fn)]
pub(crate) unsafe fn simd_filter_i64_avx2(
    slice: &[i64],
    target: i64,
    cmp: SimdCmp,
    matches: &mut Vec<usize>,
) {
    use std::arch::x86_64::*;

    let len = slice.len();
    let target_vec = _mm256_set1_epi64x(target);
    let mut i = 0;

    while i + 4 <= len {
        let vals = _mm256_loadu_si256(slice[i..].as_ptr() as *const __m256i);
        let mask_bits = simd_cmp_mask_avx2(vals, target_vec, cmp);
        for lane in 0..4 {
            if mask_bits & (1 << lane) != 0 {
                matches.push(i + lane);
            }
        }
        i += 4;
    }

    while i < len {
        if simd_cmp_i64(slice[i], target, cmp) {
            matches.push(i);
        }
        i += 1;
    }
}

/// SSE2 实现：一次处理 2 个 i64
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_op_in_unsafe_fn)]
pub(crate) unsafe fn simd_filter_i64_sse2(
    slice: &[i64],
    target: i64,
    cmp: SimdCmp,
    matches: &mut Vec<usize>,
) {
    use std::arch::x86_64::*;

    let len = slice.len();
    let target_vec = _mm_set1_epi64x(target);
    let mut i = 0;

    while i + 2 <= len {
        let vals = _mm_loadu_si128(slice[i..].as_ptr() as *const __m128i);
        let mask_bits = simd_cmp_mask_sse2(vals, target_vec, cmp);
        if mask_bits & 0x1 != 0 {
            matches.push(i);
        }
        if mask_bits & 0x2 != 0 {
            matches.push(i + 1);
        }
        i += 2;
    }

    // 标量尾部
    while i < len {
        if simd_cmp_i64(slice[i], target, cmp) {
            matches.push(i);
        }
        i += 1;
    }
}

/// AVX2 比较掩码：返回低 4 位为 lane mask（bit i = lane i 命中）
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn simd_cmp_mask_avx2(
    vals: std::arch::x86_64::__m256i,
    target: std::arch::x86_64::__m256i,
    cmp: SimdCmp,
) -> u32 {
    #![allow(unused_unsafe)] // Edition 2024: target_feature fn body 已 unsafe，内部 unsafe 块被编译器视为冗余但 SSE intrinsics 仍需显式 unsafe 上下文
    use std::arch::x86_64::*;
    // _mm256_movemask_epi8 每 lane 8 bit，右移 0/8/16/24 取最高位
    let mask_bytes = unsafe {
        match cmp {
            SimdCmp::Eq => _mm256_movemask_epi8(_mm256_cmpeq_epi64(vals, target)),
            SimdCmp::Gt => _mm256_movemask_epi8(_mm256_cmpgt_epi64(vals, target)),
            SimdCmp::Lt => _mm256_movemask_epi8(_mm256_cmpgt_epi64(target, vals)),
            SimdCmp::Ne => {
                let eq = _mm256_cmpeq_epi64(vals, target);
                // Ne = !Eq，取反后取低 8bit/lane
                let not_eq = _mm256_xor_si256(eq, _mm256_set1_epi64x(-1i64));
                _mm256_movemask_epi8(not_eq)
            }
            SimdCmp::Gte => {
                let gt = _mm256_cmpgt_epi64(vals, target);
                let eq = _mm256_cmpeq_epi64(vals, target);
                _mm256_movemask_epi8(_mm256_or_si256(gt, eq))
            }
            SimdCmp::Lte => {
                let lt = _mm256_cmpgt_epi64(target, vals);
                let eq = _mm256_cmpeq_epi64(vals, target);
                _mm256_movemask_epi8(_mm256_or_si256(lt, eq))
            }
        }
    };
    // 每个 lane 8 byte，最高位在 bit 7。检查每个 lane 是否命中
    let mut bits = 0u32;
    if (mask_bytes as u32) & (1 << 7) != 0 {
        bits |= 1;
    }
    if (mask_bytes as u32) & (1 << 15) != 0 {
        bits |= 2;
    }
    if (mask_bytes as u32) & (1 << 23) != 0 {
        bits |= 4;
    }
    if (mask_bytes as u32) & (1 << 31) != 0 {
        bits |= 8;
    }
    bits
}

/// SSE2 比较掩码：返回低 2 位为 lane mask
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
pub(crate) unsafe fn simd_cmp_mask_sse2(
    vals: std::arch::x86_64::__m128i,
    target: std::arch::x86_64::__m128i,
    cmp: SimdCmp,
) -> u32 {
    #![allow(unused_unsafe)]
    use std::arch::x86_64::*;
    let mask_bytes = unsafe {
        match cmp {
            SimdCmp::Eq => _mm_movemask_epi8(_mm_cmpeq_epi64(vals, target)),
            SimdCmp::Gt => _mm_movemask_epi8(_mm_cmpgt_epi64(vals, target)),
            SimdCmp::Lt => _mm_movemask_epi8(_mm_cmpgt_epi64(target, vals)),
            SimdCmp::Ne => {
                let eq = _mm_cmpeq_epi64(vals, target);
                let not_eq = _mm_xor_si128(eq, _mm_set1_epi64x(-1i64));
                _mm_movemask_epi8(not_eq)
            }
            SimdCmp::Gte => {
                let gt = _mm_cmpgt_epi64(vals, target);
                let eq = _mm_cmpeq_epi64(vals, target);
                _mm_movemask_epi8(_mm_or_si128(gt, eq))
            }
            SimdCmp::Lte => {
                let lt = _mm_cmpgt_epi64(target, vals);
                let eq = _mm_cmpeq_epi64(vals, target);
                _mm_movemask_epi8(_mm_or_si128(lt, eq))
            }
        }
    };
    let mut bits = 0u32;
    if (mask_bytes as u32) & (1 << 7) != 0 {
        bits |= 1;
    }
    if (mask_bytes as u32) & (1 << 15) != 0 {
        bits |= 2;
    }
    bits
}
