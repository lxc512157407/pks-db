//! 过滤工具：SIMD 向量化、key 范围提取、过滤条件解析、行级过滤、原子操作
//!
//! 论文支撑: Abadi, D. et al. (2013). "The Design and Implementation of Modern
//! Column-Oriented Database Systems". 以及 Zukowski, M. et al. (2005).
//! "Super-Scalar RAM-CPU Cache Compression". 列存向量化过滤思想。

use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::gpu::{FilterOp, FilterValue};
use crate::storage::pks_backend::Row;
use serde_json::Value;
use std::collections::HashMap;

use super::type_convert::json_to_column_value;

// ── SIMD 向量化过滤 ────────────────────────────────────────────────────

/// SIMD 向量化 Int64 等值过滤 — 直接操作 TypedColumn 底层 `&[i64]`
///
/// 快速路径：当列底层为 `TypedColumn::I64` 时，直接 `_mm_loadu_si128`
/// 一次比较 2 个 i64（真零拷贝 SIMD）。
/// 回退路径：非 I64 列逐行解包。
pub fn simd_filter_i64_eq(column: &ColumnBlock, target: i64) -> Vec<usize> {
    // 快速路径：底层 I64 typed buffer → 真 SIMD
    if let Some(slice) = column.data.as_i64_slice() {
        return simd_filter_i64_slice(slice, target);
    }
    // 非 I64 列回退：逐行解包
    (0..column.row_count)
        .filter_map(|i| {
            column.get(i).and_then(|v| {
                if v.as_i64() == Some(target) {
                    Some(i)
                } else {
                    None
                }
            })
        })
        .collect()
}

/// x86_64 SIMD 实现：一次比较 2 个 i64
#[cfg(target_arch = "x86_64")]
fn simd_filter_i64_slice(slice: &[i64], target: i64) -> Vec<usize> {
    use std::arch::x86_64::*;

    let len = slice.len();
    let mut matches = Vec::new();
    let target_vec = unsafe { _mm_set1_epi64x(target) };
    let mut i = 0;

    unsafe {
        while i + 2 <= len {
            let vals = _mm_loadu_si128(slice[i..].as_ptr() as *const __m128i);
            let cmp = _mm_cmpeq_epi64(vals, target_vec);
            let mask = _mm_movemask_epi8(cmp) as u32;
            if mask & 0xFF != 0 {
                matches.push(i);
            }
            if mask & 0xFF00 != 0 {
                matches.push(i + 1);
            }
            i += 2;
        }
    }

    // 标量尾部
    while i < len {
        if slice[i] == target {
            matches.push(i);
        }
        i += 1;
    }
    matches
}

/// 非 x86_64 标量回退
#[cfg(not(target_arch = "x86_64"))]
fn simd_filter_i64_slice(slice: &[i64], target: i64) -> Vec<usize> {
    slice
        .iter()
        .enumerate()
        .filter(|(_, v)| **v == target)
        .map(|(i, _)| i)
        .collect()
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

/// 行级过滤（等值 + 范围）。经 `protocol::parse_filter` + `eval_filter_op` 求值，
/// 支持 `{col: v}` 等值与 `{col: {"$gte": n}}` 等范围算子（此前用 `eq_json` 只支持等值，
/// 范围对象被当整体比较恒不命中→错误过滤）。
pub fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(cv) = row.get(field_name) {
            let op = crate::protocol::parse_filter(field_name, filter_value);
            if !crate::storage::pks_backend::utils::eval_filter_op(cv, &op) {
                return false;
            }
        }
    }
    true
}

/// 原子操作（如 increment）
pub fn apply_atomic_op(current: &ColumnValue, op: &Value) -> ColumnValue {
    match (current, op) {
        (ColumnValue::I64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                ColumnValue::I64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        (ColumnValue::F64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                ColumnValue::F64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        _ => json_to_column_value(op),
    }
}
