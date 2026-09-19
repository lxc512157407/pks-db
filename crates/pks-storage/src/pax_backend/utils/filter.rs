//! 过滤工具：SIMD 向量化、key 范围提取、过滤条件解析、行级过滤、原子操作
//!
//! 论文支撑: Abadi, D. et al. (2013). "The Design and Implementation of Modern
//! Column-Oriented Database Systems". 以及 Zukowski, M. et al. (2005).
//! "Super-Scalar RAM-CPU Cache Compression". 列存向量化过滤思想。

use crate::columnar_store::{ColumnBlock, ColumnValue};
use pks_gpu::gpu::{FilterOp, FilterValue};
use pks_common::error::{ PksResult};
use pks_common::value::Row;
use serde_json::Value;
use std::collections::HashMap;

use super::type_convert::json_to_column_value;

// ── SIMD 向量化过滤 ────────────────────────────────────────────────────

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
fn simd_filter_i64_slice(slice: &[i64], target: i64, cmp: SimdCmp) -> Vec<usize> {
    let _len = slice.len();
    let mut matches = Vec::new();

    // AVX2 快路径
    if std::is_x86_feature_detected!("avx2") {
        unsafe { simd_filter_i64_avx2(slice, target, cmp, &mut matches) };
    } else {
        unsafe { simd_filter_i64_sse2(slice, target, cmp, &mut matches) };
    }
    matches
}

/// AVX2 实现：一次处理 4 个 i64
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn simd_filter_i64_avx2(slice: &[i64], target: i64, cmp: SimdCmp, matches: &mut Vec<usize>) {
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
unsafe fn simd_filter_i64_sse2(slice: &[i64], target: i64, cmp: SimdCmp, matches: &mut Vec<usize>) {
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
unsafe fn simd_cmp_mask_sse2(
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

/// 从 filters 中提取 key 范围条件 ($gt, $gte, $lt, $lte)
pub fn extract_key_range(filters: &HashMap<String, Value>) -> (Option<i64>, Option<i64>) {
    let mut low: Option<i64> = None;
    let mut high: Option<i64> = None;

    for (name, val) in filters {
        if name == "_id" || name == "id" || name == "key" {
            match val {
                Value::Number(n) => {
                    if let Some(v) = n.as_i64() {
                        low = Some(v);
                        high = Some(v);
                    }
                }
                Value::Object(obj) => {
                    for (op, v) in obj {
                        if let Some(n) = v.as_i64() {
                            match op.as_str() {
                                "$gt" => low = Some(low.map_or(n + 1, |l| l.max(n + 1))),
                                "$gte" => low = Some(low.map_or(n, |l| l.max(n))),
                                "$lt" => high = Some(high.map_or(n - 1, |h| h.min(n - 1))),
                                "$lte" => high = Some(high.map_or(n, |h| h.min(n))),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    (low, high)
}

/// ColumnValue → f64（用于 GPU 扫描过滤）
pub fn column_value_to_f64(cv: &ColumnValue) -> f64 {
    match cv {
        ColumnValue::Null => 0.0,
        ColumnValue::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        ColumnValue::I64(i) => *i as f64,
        ColumnValue::F64(f) => *f,
        ColumnValue::Str(s) => {
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
        _ => cv.as_f64().unwrap_or(0.0),
    }
}

/// 解析 JSON 过滤条件为 FilterOp
pub fn parse_filter_op(val: &Value) -> Option<FilterOp> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterOp::Eq(FilterValue::Int(i)))
            } else {
                n.as_f64().map(|f| FilterOp::Eq(FilterValue::Float(f)))
            }
        }
        Value::String(s) => Some(FilterOp::Eq(FilterValue::Str(s.clone()))),
        Value::Object(obj) => parse_filter_object(obj),
        _ => None,
    }
}

/// 解析对象形式的过滤条件
fn parse_filter_object(obj: &serde_json::Map<String, Value>) -> Option<FilterOp> {
    if let Some(v) = obj.get("$gt") {
        number_to_filter_value(v).map(FilterOp::Gt)
    } else if let Some(v) = obj.get("$gte") {
        number_to_filter_value(v).map(FilterOp::Ge)
    } else if let Some(v) = obj.get("$lt") {
        number_to_filter_value(v).map(FilterOp::Lt)
    } else if let Some(v) = obj.get("$lte") {
        number_to_filter_value(v).map(FilterOp::Le)
    } else if let Some(v) = obj.get("$ne") {
        number_to_filter_value(v).map(FilterOp::Ne)
    } else if let Some(Value::Array(arr)) = obj.get("$in") {
        let values: Vec<FilterValue> = arr.iter().filter_map(number_to_filter_value).collect();
        if values.is_empty() {
            None
        } else {
            Some(FilterOp::In(values))
        }
    } else {
        None
    }
}

fn number_to_filter_value(v: &Value) -> Option<FilterValue> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterValue::Int(i))
            } else {
                n.as_f64().map(FilterValue::Float)
            }
        }
        Value::String(s) => Some(FilterValue::Str(s.clone())),
        _ => None,
    }
}

/// 行级过滤（等值 + 范围 + 逻辑算子 $or/$and/$nor/$not）。
/// 经 `protocol::parse_filter` + `eval_filter_op` 求值，
/// 支持 `{col: v}` 等值与 `{col: {"$gte": n}}` 等范围算子。
/// 逻辑算子（$or/$and/$nor/$not）的 key 是逻辑关键字而非字段名，
/// 必须走 `eval_filter_op_logical` 前置分支求值（否则 row.get 返回 None → 跳过 → 全表放行）。
pub fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        let op = pks_common::protocol_types::parse_filter(field_name, filter_value);
        // 组合操作符（$or/$and/$nor/$not）：filter key 是逻辑关键字，
        // 不对应 row 内字段，row.get(key) 必然 None。
        // 必须前置分支直接求值，否则会落入 None 分支被误判为不匹配。
        if matches!(
            &op,
            pks_common::protocol_types::FilterOp::Or(_)
                | pks_common::protocol_types::FilterOp::And(_)
                | pks_common::protocol_types::FilterOp::Nor(_)
                | pks_common::protocol_types::FilterOp::Not(_)
        ) {
            if !pks_common::backend_utils::eval_filter_op_logical(row, &op) {
                return false;
            }
            continue;
        }
        if let Some(cv) = row.get(field_name) {
            if !pks_common::backend_utils::eval_filter_op(cv, &op) {
                return false;
            }
        }
    }
    true
}

/// 原子操作（如 increment）
///
/// op 两种形态（executor update_atomic 路径传的是算子对象）：
/// - 算子对象 `{"$inc": 5}` / `{"$set": v}` / `{"$mul": 3}` …：先经
///   `parse_update_operation` 解析为 UpdateOperation，委托权威实现
///   `pks_common::backend_utils::apply_update_operation_to_value` 求值
///   （div-zero / 非数值字段 / 结果为负 → ValidationError）；
/// - 裸数值：保持旧语义（数值字段上加法）。
///
/// 修复史：2026-08-25 前旧路径只匹配裸 `Value::Number`，算子对象落入
/// catch-all 被序列化成字符串写入字段（数值字段静默写坏为 `{"$div":0}`
/// 字面值）。且 Plan34 拆分时 PAX 路径丢失了旧巨石 utils/update.rs 的
/// 校验语义（该实现现居 pks-common backend_utils，bitcask 路径一直在用），
/// 本次委托恢复统一语义。
pub fn apply_atomic_op(current: &ColumnValue, op: &Value) -> PksResult<ColumnValue> {
    use pks_common::backend_utils::apply_update_operation_to_value;

    // 算子对象形态：解析后委托权威实现（含校验）
    if op.is_object()
        && let Some(parsed) = pks_common::protocol_types::parse_update_operation(op)
    {
        let mut cv = super::type_convert::column_value_to_compact(current);
        apply_update_operation_to_value(&mut cv, &parsed)?;
        return Ok(super::type_convert::json_to_column_value(&cv.to_json_value()));
    }

    // 裸数值：旧语义（数值字段加法），类型不匹配降级为字面值写入
    match (current, op) {
        (ColumnValue::I64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                Ok(ColumnValue::I64(cur + delta))
            } else {
                Ok(json_to_column_value(op))
            }
        }
        (ColumnValue::F64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                Ok(ColumnValue::F64(cur + delta))
            } else {
                Ok(json_to_column_value(op))
            }
        }
        _ => Ok(json_to_column_value(op)),
    }
}

/// 非 x86_64 标量回退
#[cfg(not(target_arch = "x86_64"))]
fn simd_filter_i64_slice(slice: &[i64], target: i64, cmp: SimdCmp) -> Vec<usize> {
    slice
        .iter()
        .enumerate()
        .filter(|(_, v)| simd_cmp_i64(**v, target, cmp))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_slice() -> Vec<i64> {
        vec![-100, -1, 0, 1, 42, 42, 100, 200, i64::MAX, i64::MIN, -42, 7]
    }

    #[test]
    fn test_eq() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 42, SimdCmp::Eq);
        assert_eq!(m, vec![4, 5]);
    }

    #[test]
    fn test_ne() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 42, SimdCmp::Ne);
        assert_eq!(m, vec![0, 1, 2, 3, 6, 7, 8, 9, 10, 11]);
    }

    #[test]
    fn test_gt() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 42, SimdCmp::Gt);
        assert_eq!(m, vec![6, 7, 8]); // 100, 200, MAX
    }

    #[test]
    fn test_gte() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 42, SimdCmp::Gte);
        assert_eq!(m, vec![4, 5, 6, 7, 8]); // 42, 42, 100, 200, MAX
    }

    #[test]
    fn test_lt() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 0, SimdCmp::Lt);
        assert_eq!(m, vec![0, 1, 9, 10]); // -100, -1, MIN, -42
    }

    #[test]
    fn test_lte() {
        let s = make_slice();
        let m = simd_filter_i64_slice(&s, 0, SimdCmp::Lte);
        assert_eq!(m, vec![0, 1, 2, 9, 10]); // -100, -1, 0, MIN, -42
    }

    #[test]
    fn test_tail_handling() {
        // 5 elements → AVX2 处理前 4，标量尾部 1
        let s = vec![1i64, 2, 3, 4, 5];
        let m = simd_filter_i64_slice(&s, 3, SimdCmp::Gte);
        assert_eq!(m, vec![2, 3, 4]);
    }

    #[test]
    fn test_empty() {
        let s: Vec<i64> = vec![];
        let m = simd_filter_i64_slice(&s, 42, SimdCmp::Eq);
        assert!(m.is_empty());
    }
}

// ========================================================================
// 第十四批 Wave-B：过滤条件解析矩阵（extract_key_range / parse_filter_op /
// column_value_to_f64 直调）。
// ========================================================================
#[cfg(test)]
mod r26_filter_parse_tests {
    use super::*;

    #[test]
    fn r26_extract_key_range_arms() {
        // 等值：双界同值
        let (lo, hi) = extract_key_range(&HashMap::from([("id".to_string(), serde_json::json!(5))]));
        assert_eq!((lo, hi), (Some(5), Some(5)));
        // $gt/$lte：开区间收拢（+1/-1）
        let (lo, hi) = extract_key_range(&HashMap::from([(
            "id".to_string(),
            serde_json::json!({"$gt": 3, "$lte": 9}),
        )]));
        assert_eq!((lo, hi), (Some(4), Some(9)));
        // $gte/$lt（key 字段名别名）
        let (lo, hi) = extract_key_range(&HashMap::from([(
            "key".to_string(),
            serde_json::json!({"$gte": 2, "$lt": 8}),
        )]));
        assert_eq!((lo, hi), (Some(2), Some(7)));
        // 未知操作符跳过
        let (lo, hi) = extract_key_range(&HashMap::from([(
            "id".to_string(),
            serde_json::json!({"$ne": 1}),
        )]));
        assert_eq!((lo, hi), (None, None));
        // 非 key 字段跳过
        let (lo, hi) = extract_key_range(&HashMap::from([(
            "name".to_string(),
            serde_json::json!(1),
        )]));
        assert_eq!((lo, hi), (None, None));
        // 非数值值跳过
        let (lo, hi) = extract_key_range(&HashMap::from([("id".to_string(), serde_json::json!("x"))]));
        assert_eq!((lo, hi), (None, None));
    }

    #[test]
    fn r26_column_value_to_f64_matrix() {
        assert_eq!(column_value_to_f64(&ColumnValue::Null), 0.0);
        assert_eq!(column_value_to_f64(&ColumnValue::Bool(true)), 1.0);
        assert_eq!(column_value_to_f64(&ColumnValue::Bool(false)), 0.0);
        assert_eq!(column_value_to_f64(&ColumnValue::I64(-7)), -7.0);
        assert_eq!(column_value_to_f64(&ColumnValue::F64(2.5)), 2.5);
        // Str → 31 进制滚动哈希："ab" = 97*31 + 98 = 3105
        assert_eq!(column_value_to_f64(&ColumnValue::Str("ab".into())), 3105.0);
    }

    #[test]
    fn r26_parse_filter_op_matrix() {
        // FilterOp/FilterValue 属 pks_gpu（经 super::* 继承作用域）
        assert!(matches!(
            parse_filter_op(&serde_json::json!(5)),
            Some(FilterOp::Eq(FilterValue::Int(5)))
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!(1.5)),
            Some(FilterOp::Eq(FilterValue::Float(f))) if f == 1.5
        ));
        // 字符串 / 布尔（None）
        assert!(matches!(
            parse_filter_op(&serde_json::json!("s")),
            Some(FilterOp::Eq(FilterValue::Str(_)))
        ));
        assert!(parse_filter_op(&serde_json::json!(true)).is_none());
        // 对象操作符七臂
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$gt": 3})),
            Some(FilterOp::Gt(FilterValue::Int(3)))
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$gte": 2})),
            Some(FilterOp::Ge(FilterValue::Int(2)))
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$lt": 1.5})),
            Some(FilterOp::Lt(FilterValue::Float(f))) if f == 1.5
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$lte": 9})),
            Some(FilterOp::Le(FilterValue::Int(9)))
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$ne": 7})),
            Some(FilterOp::Ne(FilterValue::Int(7)))
        ));
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$in": [1, 2, 3]})),
            Some(FilterOp::In(_))
        ));
        // $in 空数组 → None；混合类型可用；未知操作符 → None；$gt 布尔 → None
        assert!(parse_filter_op(&serde_json::json!({"$in": []})).is_none());
        assert!(matches!(
            parse_filter_op(&serde_json::json!({"$in": [1, "a"]})),
            Some(FilterOp::In(_))
        ));
        assert!(parse_filter_op(&serde_json::json!({"$bogus": 1})).is_none());
        assert!(parse_filter_op(&serde_json::json!({"$gt": true})).is_none());
    }
}

// ========================================================================
// 第十四批 Wave-B 五波：SSE2 内核直调（kernel 是模块私有 unsafe fn，
// 测试可绕过 is_x86_feature_detected 分发器直调——SSE2 是 x86-64 基线
// 指令集，直调零风险。业界通行：kernel 直调×标量/向量参照一致性，
// 分发器只测选路。本机 AVX2 恒走快道不构成不可测理由）。
// ========================================================================
#[cfg(test)]
#[cfg(target_arch = "x86_64")]
mod r30_sse2_kernel_direct_tests {
    use super::*;

    /// 1..=9 与奇偶混合数据：SSE2 内核 vs AVX2 内核逐算子一致（等价测试 oracle）。
    #[test]
    fn r30_sse2_kernel_matches_avx2_all_ops() {
        let data: Vec<i64> = vec![-9, -3, 0, 1, 2, 2, 7, 8, 15, 42, -1, 3];
        let target = 2i64;
        for cmp in [
            SimdCmp::Eq,
            SimdCmp::Ne,
            SimdCmp::Gt,
            SimdCmp::Gte,
            SimdCmp::Lt,
            SimdCmp::Lte,
        ] {
            let mut sse2_hits = Vec::new();
            let mut avx2_hits = Vec::new();
            unsafe {
                simd_filter_i64_sse2(&data, target, cmp, &mut sse2_hits);
                simd_filter_i64_avx2(&data, target, cmp, &mut avx2_hits);
            }
            assert_eq!(sse2_hits, avx2_hits, "SSE2/AVX2 内核不一致");
            // 标量参照（第三重 oracle）
            let scalar: Vec<usize> = data
                .iter()
                .enumerate()
                .filter(|(_, v)| simd_cmp_i64(**v, target, cmp))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(sse2_hits, scalar, "SSE2 内核与标量参照不一致");
        }
    }

    /// 边界尺寸：奇数长（SSE2 尾部标量处理 1 个）/空/恰好偶数。
    #[test]
    fn r30_sse2_kernel_tail_and_edges() {
        let cases: Vec<Vec<i64>> = vec![
            vec![],                 // 空
            vec![5],                // 单元素（纯尾部）
            vec![5, 5],             // 恰好 1 批
            vec![5, 5, 5],          // 1 批 + 1 尾
            (0..7).map(|i| i - 3).collect(), // 奇数长混合
        ];
        for data in cases {
            let target = 2i64;
            for cmp in [SimdCmp::Eq, SimdCmp::Gt, SimdCmp::Lte] {
                let mut sse2_hits = Vec::new();
                let mut avx2_hits = Vec::new();
                unsafe {
                    simd_filter_i64_sse2(&data, target, cmp, &mut sse2_hits);
                    simd_filter_i64_avx2(&data, target, cmp, &mut avx2_hits);
                }
                assert_eq!(sse2_hits, avx2_hits, "边界尺寸不一致");
            }
        }
    }

    /// 极值：i64::MIN/MAX 与目标相等/比较不越界。
    #[test]
    fn r30_sse2_kernel_extremes() {
        let data: Vec<i64> = vec![i64::MIN, i64::MAX, 0, -1, 1];
        let mut sse2_hits = Vec::new();
        let mut avx2_hits = Vec::new();
        unsafe {
            simd_filter_i64_sse2(&data, i64::MIN, SimdCmp::Eq, &mut sse2_hits);
            simd_filter_i64_avx2(&data, i64::MIN, SimdCmp::Eq, &mut avx2_hits);
        }
        assert_eq!(sse2_hits, vec![0usize]);
        assert_eq!(sse2_hits, avx2_hits);
        let mut sse2_hits = Vec::new();
        let mut avx2_hits = Vec::new();
        unsafe {
            simd_filter_i64_sse2(&data, i64::MAX, SimdCmp::Gt, &mut sse2_hits);
            simd_filter_i64_avx2(&data, i64::MAX, SimdCmp::Gt, &mut avx2_hits);
        }
        assert!(sse2_hits.is_empty(), "无值可大于 MAX");
        assert_eq!(sse2_hits, avx2_hits);
    }

    /// simd_cmp_mask_sse2 掩码位提取（低 2 位 lane mask）。
    #[test]
    fn r30_sse2_mask_bits() {
        use std::arch::x86_64::*;
        unsafe {
            let a = _mm_set_epi64x(5, 3);
            let b = _mm_set1_epi64x(3);
            // lane0=3 == 3 → bit0；lane1=5 > 3 → bit1
            let eq = simd_cmp_mask_sse2(a, b, SimdCmp::Eq);
            assert_eq!(eq, 0b01, "Eq 只 lane0");
            let gt = simd_cmp_mask_sse2(a, b, SimdCmp::Gt);
            assert_eq!(gt, 0b10, "Gt 只 lane1");
            let gte = simd_cmp_mask_sse2(a, b, SimdCmp::Gte);
            assert_eq!(gte, 0b11, "Gte 双 lane");
            let ne = simd_cmp_mask_sse2(a, b, SimdCmp::Ne);
            assert_eq!(ne, 0b10, "Ne 只 lane1");
        }
    }
}
