use super::super::types::{ColumnValue, Encoding, TypedColumn};
use super::super::zone_map::ZoneMap;
use std::collections::HashMap;
pub(super) fn pack_null_bitmap_to_bitmask(null_bitmap: &[bool]) -> Vec<u64> {
    let len = null_bitmap.len();
    let words = len.div_ceil(64);
    let mut mask = vec![0u64; words];
    for (i, &is_null) in null_bitmap.iter().enumerate() {
        if is_null {
            mask[i / 64] |= 1u64 << (i % 64);
        }
    }
    mask
}

/// f64 slice 在 null_bitmap 过滤下求和（SIMD 加速）
///
/// 将 null_bitmap 打包为 u64 bitmask 后，用 AVX2 一次跳过 4 个 null 值。
/// 全非 null 时走无分支纯 SIMD 累加快路径。
pub(super) fn sum_f64_with_nullmask(slice: &[f64], null_bitmap: &[bool]) -> f64 {
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    // 快路径：无 null 信息或全非 null → 纯 SIMD 累加
    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_sum_f64(slice);
    }

    // 慢路径：有 null → 打包 bitmask + 选择性累加
    let bitmask = pack_null_bitmap_to_bitmask(&null_bitmap[..len]);
    let mut sum = 0.0f64;
    for (i, &v) in slice.iter().enumerate() {
        if bitmask[i / 64] & (1u64 << (i % 64)) == 0 {
            sum += v;
        }
    }
    sum
}

/// i64 slice 在 null_bitmap 过滤下求和（SIMD 加速，返回 i64 避免精度损失）
pub(super) fn sum_i64_with_nullmask(slice: &[i64], null_bitmap: &[bool]) -> i64 {
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_sum_i64(slice);
    }

    let bitmask = pack_null_bitmap_to_bitmask(&null_bitmap[..len]);
    let mut sum = 0i64;
    for (i, &v) in slice.iter().enumerate() {
        if bitmask[i / 64] & (1u64 << (i % 64)) == 0 {
            sum += v;
        }
    }
    sum
}

/// f64 slice 在 null_bitmap 过滤下取极值（SIMD 加速）
pub(super) fn extrema_f64<F>(slice: &[f64], null_bitmap: &[bool], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        // 无 null → 可向量化，但 min/max 的 reduce 需要 FMA 不适用
        // 用 SIMD 批量求极值后水平归约
        return simd_extrema_f64(slice, less);
    }

    // 有 null → 标量
    let mut best: Option<f64> = None;
    for (i, &v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        match best {
            None => best = Some(v),
            Some(b) if less(v, b) => best = Some(v),
            _ => {}
        }
    }
    best
}

/// i64 slice 在 null_bitmap 过滤下取极值（SIMD 加速）
pub(super) fn extrema_i64<F>(slice: &[i64], null_bitmap: &[bool], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_extrema_i64(slice, less);
    }

    let mut best: Option<i64> = None;
    for (i, &v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        match best {
            None => best = Some(v),
            Some(b) if less(v as f64, b as f64) => best = Some(v),
            _ => {}
        }
    }
    best
}

// ── SIMD 原语（无 null 快路径）─────────────────────────────────────────

/// f64 SIMD 累加（AVX2 一次 4 个 f64）
#[cfg(target_arch = "x86_64")]
pub(super) fn simd_sum_f64(slice: &[f64]) -> f64 {
    if slice.is_empty() {
        return 0.0;
    }
    if !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("avx2") {
        // SAFETY: 仅当运行时 `is_x86_feature_detected!("avx2")` 通过才调用 AVX2 函数；
        // `slice` 是有效借用，被调函数内部以 `i + 4 <= len` 守卫保证不越界。
        unsafe { simd_sum_f64_avx2(slice) }
    } else {
        slice.iter().sum()
    }
}

/// f64 SIMD 累加内核（AVX2）。
///
/// # Safety
/// 调用方必须保证当前 CPU 支持 AVX2（`is_x86_feature_detected!("avx2")`）。
/// `slice` 为有效切片；循环以 `i + 4 <= len` 守卫，`_mm256_loadu_pd` 每次读
/// 4×8=32 字节不越界；水平归约写入固定大小 `[f64; 4]` 的 `buf`，`storeu` 不越界。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn simd_sum_f64_avx2(slice: &[f64]) -> f64 {
    use std::arch::x86_64::*;
    let mut acc = _mm256_setzero_pd();
    let len = slice.len();
    let mut i = 0;
    while i + 4 <= len {
        // SAFETY: `i + 4 <= len` 保证 `slice[i..i+4]` 有效，`loadu` 读 4×8=32 字节不越界；loadu 允许未对齐。
        let vals = unsafe { _mm256_loadu_pd(slice[i..].as_ptr()) };
        acc = _mm256_add_pd(acc, vals);
        i += 4;
    }
    // 水平归约
    let mut buf = [0f64; 4];
    // SAFETY: `buf` 固定为 `[f64; 4]`（32 字节）有效内存，`storeu` 写入 32 字节不越界；loadu/storeu 允许未对齐。
    unsafe { _mm256_storeu_pd(buf.as_mut_ptr(), acc) };
    let mut sum = buf[0] + buf[1] + buf[2] + buf[3];
    // 标量尾部
    while i < len {
        sum += slice[i];
        i += 1;
    }
    sum
}

#[cfg(not(target_arch = "x86_64"))]
pub(super) fn simd_sum_f64(slice: &[f64]) -> f64 {
    slice.iter().sum()
}

/// i64 SIMD 累加（AVX2 一次 4 个 i64）
#[cfg(target_arch = "x86_64")]
pub(super) fn simd_sum_i64(slice: &[i64]) -> i64 {
    if slice.is_empty() {
        return 0;
    }
    if !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("avx2") {
        // SAFETY: 仅当运行时 `is_x86_feature_detected!("avx2")` 通过才调用 AVX2 函数；
        // `slice` 有效，被调函数内部以 `i + 4 <= len` 守卫保证不越界。
        unsafe { simd_sum_i64_avx2(slice) }
    } else {
        slice.iter().sum()
    }
}

/// i64 SIMD 累加内核（AVX2）。
///
/// # Safety
/// 调用方必须保证当前 CPU 支持 AVX2（`is_x86_feature_detected!("avx2")`）。
/// `slice` 为有效切片；循环以 `i + 4 <= len` 守卫，`_mm256_loadu_si256` 每次读
/// 4×8=32 字节不越界；水平归约写入固定大小 `[i64; 4]` 的 `buf`，`storeu` 不越界。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn simd_sum_i64_avx2(slice: &[i64]) -> i64 {
    use std::arch::x86_64::*;
    let mut acc = _mm256_setzero_si256();
    let len = slice.len();
    let mut i = 0;
    while i + 4 <= len {
        // SAFETY: `i + 4 <= len` 保证 `slice[i..i+4]` 有效，`loadu_si256` 读 32 字节不越界；loadu 允许未对齐。
        let vals = unsafe { _mm256_loadu_si256(slice[i..].as_ptr() as *const __m256i) };
        acc = _mm256_add_epi64(acc, vals);
        i += 4;
    }
    // 水平归约
    let mut buf = [0i64; 4];
    // SAFETY: `buf` 固定为 `[i64; 4]`（32 字节）有效内存，`storeu_si256` 写入 32 字节不越界；loadu/storeu 允许未对齐。
    unsafe { _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, acc) };
    let mut sum = buf[0]
        .wrapping_add(buf[1])
        .wrapping_add(buf[2])
        .wrapping_add(buf[3]);
    while i < len {
        sum = sum.wrapping_add(slice[i]);
        i += 1;
    }
    sum
}

#[cfg(not(target_arch = "x86_64"))]
pub(super) fn simd_sum_i64(slice: &[i64]) -> i64 {
    slice.iter().sum()
}

/// f64 SIMD 极值（AVX2 一次 4 个 f64）
#[cfg(target_arch = "x86_64")]
fn simd_extrema_f64<F>(slice: &[f64], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    // min/max 的 reduce 有数据依赖，SIMD 收益在比较而非分支消除
    // 用标量循环让编译器自动向量化比较
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v, best) {
            best = v;
        }
    }
    Some(best)
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_extrema_f64<F>(slice: &[f64], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v, best) {
            best = v;
        }
    }
    Some(best)
}

/// i64 SIMD 极值
#[cfg(target_arch = "x86_64")]
fn simd_extrema_i64<F>(slice: &[i64], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v as f64, best as f64) {
            best = v;
        }
    }
    Some(best)
}

// ========================================================================
// distinct key 计算（替代 format! + HashSet<String>）
// ========================================================================

/// 为 ColumnValue 生成 distinct key（用于 zone_map 的 distinct_count 统计）
///
/// 手动映射到 u64，避免 derive(Hash)（f64/f32 不实现 Hash）。
/// 不同类型的相同值（如 I64(1) 和 F64(1.0)）会得到不同 key（tag 参与）。
pub fn value_distinct_key(v: &ColumnValue) -> u64 {
    match v {
        ColumnValue::I4(x) => *x as u8 as u64,
        ColumnValue::I8(x) => (1u64 << 56) | (*x as u8 as u64),
        ColumnValue::I16(x) => (2u64 << 56) | (*x as u16 as u64),
        ColumnValue::I32(x) => (3u64 << 56) | (*x as u32 as u64),
        ColumnValue::I64(x) => (4u64 << 56) ^ (*x as u64),
        ColumnValue::U8(x) => (5u64 << 56) | (*x as u64),
        ColumnValue::U16(x) => (6u64 << 56) | (*x as u64),
        ColumnValue::U32(x) => (7u64 << 56) | (*x as u64),
        ColumnValue::U64(x) => (8u64 << 56) ^ x,
        ColumnValue::F32(x) => (9u64 << 56) ^ (x.to_bits() as u64),
        ColumnValue::F64(x) => (10u64 << 56) ^ x.to_bits(),
        ColumnValue::Date(x) => (11u64 << 56) | (*x as u64),
        ColumnValue::Time(x) => (12u64 << 56) ^ (*x as u64),
        ColumnValue::Timestamp(x) => (13u64 << 56) ^ (*x as u64),
        ColumnValue::Bool(b) => (14u64 << 56) | (*b as u64),
        ColumnValue::Str(s) => {
            let mut h = 15u64 << 56;
            for b in s.bytes() {
                h = h.wrapping_mul(31).wrapping_add(b as u64);
            }
            h
        }
        ColumnValue::Bytes(b) => {
            let mut h = 16u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Json(b) => {
            let mut h = 17u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Decimal128(x, _) => (18u64 << 56) ^ (*x as u64),
        ColumnValue::Uuid(x) => (19u64 << 56) ^ (*x as u64),
        ColumnValue::IPv4(x) => (20u64 << 56) | (*x as u64),
        ColumnValue::IPv6(x) => (21u64 << 56) ^ (*x as u64),
        ColumnValue::MacAddr(x) => (22u64 << 56) ^ x,
        ColumnValue::Point(x, y) => (23u64 << 56) ^ x.to_bits() ^ y.to_bits().rotate_left(32),
        ColumnValue::Rect(a, b, c, d) => {
            (24u64 << 56)
                ^ a.to_bits()
                ^ b.to_bits().rotate_left(16)
                ^ c.to_bits().rotate_left(32)
                ^ d.to_bits().rotate_left(48)
        }
        // batch-3：向量 distinct key——全元素位模式折叠（FNV-ish；dim 由列
        // schema 定，同列内 distinct 语义 = 整向量相等）
        ColumnValue::Vector(v) => {
            let mut h = 25u64 << 56;
            for (i, f) in v.iter().enumerate() {
                h ^= (f.to_bits() as u64).rotate_left(((i * 13) % 64) as u32);
            }
            h
        }
        // batch-4：嵌套 distinct key——Debug 文本哈希（结构相等 = 文本相等；
        // 嵌套列 distinct 统计本身仅弱参考）
        ColumnValue::List(v) => {
            let mut h = 26u64 << 56;
            for b in format!("{v:?}").bytes() {
                h = (h ^ b as u64).wrapping_mul(0x100000001B3);
            }
            h
        }
        ColumnValue::Struct(v) => {
            let mut h = 27u64 << 56;
            for b in format!("{v:?}").bytes() {
                h = (h ^ b as u64).wrapping_mul(0x100000001B3);
            }
            h
        }
        ColumnValue::Xml(s) => {
            let mut h = 25u64 << 56;
            for b in s.bytes() {
                h = h.wrapping_mul(31).wrapping_add(b as u64);
            }
            h
        }
        ColumnValue::Wkb(b) => {
            let mut h = 26u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Null => u64::MAX,
    }
}

// ========================================================================
// 编码决策辅助（融合通行 try_fused_* + BitPacked 的零成本判断）
// ========================================================================

/// 计算覆盖 [min_val, max_val] 值域所需的最小 bit 宽度（≥1）
///
/// range == 0（单值）时按 1 位计，与 try_fused_i64 / try_bitpacked 原逻辑一致。
pub(super) fn i64_bit_width(min_val: i64, max_val: i64) -> u8 {
    let range = (max_val as u64).wrapping_sub(min_val as u64);
    if range == 0 {
        1
    } else {
        64 - range.leading_zeros() as u8
    }
}

/// 若值域足够窄（bit_width < 56）适合 BitPacked，返回该编码；否则 None
pub(super) fn bitpacked_encoding(min_val: i64, max_val: i64) -> Option<Encoding> {
    let bit_width = i64_bit_width(min_val, max_val);
    (bit_width < 56).then_some(Encoding::BitPacked { bit_width })
}

/// I64 列编码决策：runs 比例低→RLE，否则值域窄→BitPacked，否则 Plain
pub(super) fn choose_i64_encoding(runs: usize, min_val: i64, max_val: i64, row_count: usize) -> Encoding {
    let total = row_count.max(1);
    if (runs as f64 / total as f64) < 0.3 {
        Encoding::RLE { runs }
    } else if let Some(enc) = bitpacked_encoding(min_val, max_val) {
        enc
    } else {
        Encoding::Plain
    }
}

/// Str 列编码决策：采样 distinct < 32 且有非空值→Dictionary，否则 Plain
///
/// 返回 (Encoding, dict_size)；dict_size 同时用于 zone_map 的 distinct_count。
pub(super) fn choose_str_encoding(non_null: usize, sampled_distinct: usize) -> (Encoding, usize) {
    // dict_size 始终用 sampled_distinct（无论是否满足 dict 编码条件，distinct_count 都有意义）
    let dict_size = sampled_distinct;
    let enc = if non_null > 0 && sampled_distinct < 32 {
        Encoding::Dictionary { dict_size }
    } else {
        Encoding::Plain
    };
    (enc, dict_size)
}

/// I64 slice 在 null_bitmap 过滤下的 (min, max, count) 扫描（BitPacked 快路径用）
pub(super) fn scan_i64_minmax_with_nulls(slice: &[i64], null_bitmap: &[bool]) -> (i64, i64, usize) {
    let mut int_min = i64::MAX;
    let mut int_max = i64::MIN;
    let mut int_count = 0usize;

    for (i, v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        int_min = int_min.min(*v);
        int_max = int_max.max(*v);
        int_count += 1;
    }
    (int_min, int_max, int_count)
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_extrema_i64<F>(slice: &[i64], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v as f64, best as f64) {
            best = v;
        }
    }
    Some(best)
}


#[cfg(test)]
mod encoding_select_tests {
    use super::*;

    // ── null mask 聚合 ──

    #[test]
    fn nullmask_sums_skip_null_positions() {
        let vals = [1.5, 2.5, 3.5, 4.5, 5.5];
        let nulls = [false, true, false, false, true];
        assert_eq!(sum_f64_with_nullmask(&vals, &nulls), 1.5 + 3.5 + 4.5);
        // 无 null 走 SIMD 快路径
        let all_valid = [false; 5];
        assert_eq!(sum_f64_with_nullmask(&vals, &all_valid), 17.5);
        // 空 bitmap 等价全有效
        assert_eq!(sum_f64_with_nullmask(&vals, &[]), 17.5);
    }

    #[test]
    fn nullmask_i64_sum_exact() {
        let vals: Vec<i64> = (1..=1000).collect();
        let all = [false; 1000];
        assert_eq!(sum_i64_with_nullmask(&vals, &all), 500_500);
        // 隔位置 null：只加奇数位
        let nulls: Vec<bool> = (0..1000).map(|i| i % 2 == 0).collect();
        let odd_sum: i64 = vals.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, v)| v).sum();
        assert_eq!(sum_i64_with_nullmask(&vals, &nulls), odd_sum);
    }

    #[test]
    fn nullmask_extrema_min_max_with_nulls() {
        let vals = [10.0, -5.0, 99.0, 3.0];
        let nulls = [false, true, false, false]; // -5.0 被跳过
        let min = extrema_f64(&vals, &nulls, &|a, b| a < b).unwrap();
        let max = extrema_f64(&vals, &nulls, &|a, b| a > b).unwrap();
        assert_eq!(min, 3.0, "null 位不参与极值");
        assert_eq!(max, 99.0);
        // 全 null → None
        let all_null = [true; 4];
        assert!(extrema_f64(&vals, &all_null, &|a, b| a < b).is_none());
        // 无 null 快路径
        assert_eq!(extrema_f64(&vals, &[], &|a, b| a < b), Some(-5.0));
    }

    #[test]
    fn nullmask_i64_extrema() {
        let vals = [5i64, -1, 42, 7];
        let nulls = [false, false, true, false]; // 42 跳过
        let max = extrema_i64(&vals, &nulls, &|a, b| a > b).unwrap();
        assert_eq!(max, 7);
        assert_eq!(extrema_i64(&vals, &[], &|a, b| a < b), Some(-1));
    }

    #[test]
    fn scan_i64_minmax_respects_nulls() {
        let vals = [100, -100, 50, 200, 0];
        let nulls = [false, true, false, true, false];
        let (mn, mx, cnt) = scan_i64_minmax_with_nulls(&vals, &nulls);
        assert_eq!((mn, mx, cnt), (0, 100, 3));
    }

    #[test]
    fn simd_sum_matches_scalar_for_various_lengths() {
        // SIMD 4 路分块 + 尾部处理的长度覆盖（0/1/3/4/5/8/17）
        for len in [0usize, 1, 3, 4, 5, 8, 17, 64] {
            let f: Vec<f64> = (0..len).map(|i| i as f64 * 0.5).collect();
            let expect: f64 = f.iter().sum();
            assert!((simd_sum_f64(&f) - expect).abs() < 1e-9, "len={len}");
            let ints: Vec<i64> = (0..len as i64).collect();
            assert_eq!(simd_sum_i64(&ints), ints.iter().sum::<i64>(), "len={len}");
        }
    }

    // ── value_distinct_key ──

    #[test]
    fn distinct_key_separates_types_and_values() {
        use super::super::super::types::ColumnValue as CV;
        // 同值不同类型 → 不同 key（tag 参与哈希）
        assert_ne!(value_distinct_key(&CV::I64(1)), value_distinct_key(&CV::F64(1.0)));
        assert_ne!(value_distinct_key(&CV::I32(1)), value_distinct_key(&CV::I64(1)));
        // 同值同类型 → 稳定
        assert_eq!(value_distinct_key(&CV::I64(42)), value_distinct_key(&CV::I64(42)));
        assert_eq!(value_distinct_key(&CV::Str("a".into())), value_distinct_key(&CV::Str("a".into())));
        // 不同字符串 → 不同 key
        assert_ne!(value_distinct_key(&CV::Str("a".into())), value_distinct_key(&CV::Str("b".into())));
        // Null 哨兵
        assert_eq!(value_distinct_key(&CV::Null), u64::MAX);
    }

    // ── 编码决策 ──

    #[test]
    fn bit_width_computation() {
        assert_eq!(i64_bit_width(0, 0), 1, "单值 1 位");
        assert_eq!(i64_bit_width(0, 1), 1);
        assert_eq!(i64_bit_width(0, 3), 2);
        assert_eq!(i64_bit_width(0, 255), 8);
        assert_eq!(i64_bit_width(0, 256), 9);
        assert_eq!(i64_bit_width(-100, 100), 8);
    }

    #[test]
    fn choose_i64_encoding_three_branches() {
        // runs 比例低 → RLE
        assert!(matches!(
            choose_i64_encoding(3, 0, i64::MAX, 1000),
            Encoding::RLE { .. }
        ));
        // runs 高 + 值域窄 → BitPacked
        assert!(matches!(
            choose_i64_encoding(900, 0, 100, 1000),
            Encoding::BitPacked { .. }
        ));
        // runs 高 + 值域宽 → Plain
        assert_eq!(
            choose_i64_encoding(900, i64::MIN, i64::MAX, 1000),
            Encoding::Plain
        );
    }

    #[test]
    fn choose_str_encoding_dict_threshold() {
        // distinct < 32 → Dictionary
        let (enc, dict) = choose_str_encoding(100, 31);
        assert!(matches!(enc, Encoding::Dictionary { .. }));
        assert_eq!(dict, 31);
        // distinct ≥ 32 → Plain（dict_size 仍返回 distinct 数）
        let (enc, dict) = choose_str_encoding(100, 32);
        assert_eq!(enc, Encoding::Plain);
        assert_eq!(dict, 32, "distinct_count 语义保留");
        // 全 null（non_null=0）→ Plain
        let (enc, _) = choose_str_encoding(0, 5);
        assert_eq!(enc, Encoding::Plain);
    }
}
