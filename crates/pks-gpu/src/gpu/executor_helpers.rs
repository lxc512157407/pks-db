//! GPU 执行器辅助函数 — 列式过滤原语
//!
//! 从 executor.rs 拆分，包含 ColumnFilterInput 的逐列过滤逻辑：
//! - 字符串精确过滤（Eq/Ne/In）：当 str_values 可用时优先使用原始字符串比较
//! - 数值比较过滤（Eq/Ne/Gt/Ge/Lt/Le/Range/In）
//! - FilterValue → f64 转换（用于数值路径）
use super::types::{ColumnFilterInput, FilterOp, FilterValue};

/// GPU8: 字符串精确过滤（当 str_values 可用时使用原始字符串比较，避免编码损失）
pub(super) fn apply_column_filter_str(
    bitmap: &mut [bool],
    col: &ColumnFilterInput,
    row_count: usize,
) {
    let values = match col.str_values.as_ref() {
        Some(v) => v,
        None => return,
    };
    if values.len() != row_count {
        return;
    }
    match &col.op {
        FilterOp::Eq(t) => filter_str_eq(bitmap, values, t),
        FilterOp::Ne(t) => filter_str_ne(bitmap, values, t),
        FilterOp::In(targets) => filter_str_in(bitmap, values, targets),
        _ => {
            // 🟠-18.148: 字符串列的范围操作（Gt/Ge/Lt/Le/Range）使用 `filter_value_to_f64` 的哈希值进行比较。
            // 哈希值无字典序语义，范围比较结果无意义。Eq/Ne/In 在上一分支已做精确字符串比较。
            apply_column_filter(bitmap, col, row_count);
        }
    }
}

fn filter_str_eq(bitmap: &mut [bool], values: &[String], target: &FilterValue) {
    let t = match target {
        FilterValue::Str(s) => s.as_str(),
        _ => return,
    };
    // bitmap 由调用方保证与 values 等长（apply_column_filter_str 已校验 row_count），
    // 此处 zip 迭代天然越界安全
    for (flag, v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v != t {
            *flag = false;
        }
    }
}

fn filter_str_ne(bitmap: &mut [bool], values: &[String], target: &FilterValue) {
    let t = match target {
        FilterValue::Str(s) => s.as_str(),
        _ => return,
    };
    for (flag, v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v == t {
            *flag = false;
        }
    }
}

fn filter_str_in(bitmap: &mut [bool], values: &[String], targets: &[FilterValue]) {
    let tv: Vec<&str> = targets
        .iter()
        .filter_map(|t| match t {
            FilterValue::Str(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    for (flag, v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && !tv.iter().any(|&t| v == t) {
            *flag = false;
        }
    }
}

/// 对单列应用过滤条件（数值路径）
pub(super) fn apply_column_filter(bitmap: &mut [bool], col: &ColumnFilterInput, row_count: usize) {
    let values = &col.values;
    if values.len() != row_count {
        return;
    }
    match &col.op {
        FilterOp::Eq(t) => filter_eq(bitmap, values, t),
        FilterOp::Ne(t) => filter_ne(bitmap, values, t),
        FilterOp::Gt(t) => filter_gt(bitmap, values, t),
        FilterOp::Ge(t) => filter_ge(bitmap, values, t),
        FilterOp::Lt(t) => filter_lt(bitmap, values, t),
        FilterOp::Le(t) => filter_le(bitmap, values, t),
        FilterOp::Range(min, max) => filter_range(bitmap, values, min, max),
        FilterOp::In(targets) => filter_in(bitmap, values, targets),
    }
}

fn filter_eq(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && (v - t).abs() > f64::EPSILON {
            *flag = false;
        }
    }
}

fn filter_ne(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && (v - t).abs() <= f64::EPSILON {
            *flag = false;
        }
    }
}

fn filter_gt(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v <= t {
            *flag = false;
        }
    }
}

fn filter_ge(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v < t {
            *flag = false;
        }
    }
}

fn filter_lt(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v >= t {
            *flag = false;
        }
    }
}

fn filter_le(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && v > t {
            *flag = false;
        }
    }
}

fn filter_range(bitmap: &mut [bool], values: &[f64], min: &FilterValue, max: &FilterValue) {
    let min_v = filter_value_to_f64(min);
    let max_v = filter_value_to_f64(max);
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && (v < min_v || v > max_v) {
            *flag = false;
        }
    }
}

fn filter_in(bitmap: &mut [bool], values: &[f64], targets: &[FilterValue]) {
    let tv: Vec<f64> = targets.iter().map(filter_value_to_f64).collect();
    for (flag, &v) in bitmap.iter_mut().zip(values.iter()) {
        if *flag && !tv.iter().any(|&t| (v - t).abs() <= f64::EPSILON) {
            *flag = false;
        }
    }
}

pub(crate) fn filter_value_to_f64(v: &FilterValue) -> f64 {
    match v {
        FilterValue::Int(i) => *i as f64,
        FilterValue::Float(f) => *f,
        FilterValue::Str(s) => {
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}
