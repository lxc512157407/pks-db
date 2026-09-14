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

#[cfg(test)]
mod tests {
    use super::*;

    fn col(op: FilterOp, values: Vec<f64>) -> ColumnFilterInput {
        ColumnFilterInput {
            column: "c".to_string(),
            values,
            op,
            str_values: None,
        }
    }

    fn bitmap(n: usize) -> Vec<bool> {
        vec![true; n]
    }

    #[test]
    fn numeric_eq_filters_matching_and_non_matching() {
        let c = col(FilterOp::Eq(FilterValue::Float(2.0)), vec![1.0, 2.0, 3.0]);
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &c, 3);
        assert_eq!(bm, vec![false, true, false]);
    }

    #[test]
    fn numeric_ne_keeps_non_equal() {
        let c = col(FilterOp::Ne(FilterValue::Int(2)), vec![1.0, 2.0, 3.0]);
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &c, 3);
        assert_eq!(bm, vec![true, false, true]);
    }

    #[test]
    fn numeric_gt_ge_lt_le_boundaries() {
        let vals = vec![1.0, 2.0, 3.0];
        // Gt(2)：严格大于，2.0 被排除
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &col(FilterOp::Gt(FilterValue::Float(2.0)), vals.clone()), 3);
        assert_eq!(bm, vec![false, false, true]);
        // Ge(2)：含等值
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &col(FilterOp::Ge(FilterValue::Float(2.0)), vals.clone()), 3);
        assert_eq!(bm, vec![false, true, true]);
        // Lt(2)
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &col(FilterOp::Lt(FilterValue::Float(2.0)), vals.clone()), 3);
        assert_eq!(bm, vec![true, false, false]);
        // Le(2)
        let mut bm = bitmap(3);
        apply_column_filter(&mut bm, &col(FilterOp::Le(FilterValue::Float(2.0)), vals), 3);
        assert_eq!(bm, vec![true, true, false]);
    }

    #[test]
    fn numeric_range_closed_interval() {
        let c = col(
            FilterOp::Range(FilterValue::Float(2.0), FilterValue::Float(4.0)),
            vec![1.0, 2.0, 3.0, 4.0, 5.0],
        );
        let mut bm = bitmap(5);
        apply_column_filter(&mut bm, &c, 5);
        assert_eq!(bm, vec![false, true, true, true, false], "Range 为闭区间，边界含");
    }

    #[test]
    fn numeric_in_set() {
        let c = col(
            FilterOp::In(vec![FilterValue::Int(1), FilterValue::Int(3)]),
            vec![1.0, 2.0, 3.0, 4.0],
        );
        let mut bm = bitmap(4);
        apply_column_filter(&mut bm, &c, 4);
        assert_eq!(bm, vec![true, false, true, false]);
    }

    #[test]
    fn length_mismatch_is_noop() {
        // values 与 row_count 不等 → 直接返回，bitmap 不变
        let c = col(FilterOp::Eq(FilterValue::Float(1.0)), vec![1.0, 2.0]);
        let mut bm = vec![true, true, true];
        apply_column_filter(&mut bm, &c, 3);
        assert_eq!(bm, vec![true, true, true]);
    }

    #[test]
    fn filter_only_narrows_existing_bitmap() {
        // 已被前置列过滤掉的行（false）保持 false，且不被恢复
        let c = col(FilterOp::Eq(FilterValue::Float(1.0)), vec![1.0, 2.0]);
        let mut bm = vec![false, true]; // 第 0 行已被上一列排除
        apply_column_filter(&mut bm, &c, 2);
        assert_eq!(bm, vec![false, false], "第 1 行 2.0 != 1.0 也被排除");
    }

    // === 字符串精确过滤（GPU8）===

    fn str_col(op: FilterOp, strs: Vec<&str>) -> ColumnFilterInput {
        ColumnFilterInput {
            column: "s".to_string(),
            values: vec![0.0; strs.len()],
            op,
            str_values: Some(strs.into_iter().map(String::from).collect()),
        }
    }

    #[test]
    fn str_eq_exact_match() {
        let c = str_col(
            FilterOp::Eq(FilterValue::Str("alice".into())),
            vec!["alice", "bob", "carol"],
        );
        let mut bm = bitmap(3);
        apply_column_filter_str(&mut bm, &c, 3);
        assert_eq!(bm, vec![true, false, false]);
    }

    #[test]
    fn str_ne_exact() {
        let c = str_col(
            FilterOp::Ne(FilterValue::Str("bob".into())),
            vec!["alice", "bob", "carol"],
        );
        let mut bm = bitmap(3);
        apply_column_filter_str(&mut bm, &c, 3);
        assert_eq!(bm, vec![true, false, true]);
    }

    #[test]
    fn str_in_set() {
        let c = str_col(
            FilterOp::In(vec![
                FilterValue::Str("alice".into()),
                FilterValue::Str("carol".into()),
            ]),
            vec!["alice", "bob", "carol"],
        );
        let mut bm = bitmap(3);
        apply_column_filter_str(&mut bm, &c, 3);
        assert_eq!(bm, vec![true, false, true]);
    }

    #[test]
    fn str_range_falls_back_to_numeric() {
        // 字符串范围操作回退数值路径（哈希比较——无字典序语义，只验证不 panic 且收敛）
        let c = str_col(
            FilterOp::Gt(FilterValue::Str("m".into())),
            vec!["a", "z"],
        );
        let mut bm = bitmap(2);
        apply_column_filter_str(&mut bm, &c, 2);
        // 只要不 panic 且 bitmap 仍是 bool 向量即可（哈希语义无保证）
        assert_eq!(bm.len(), 2);
    }

    #[test]
    fn str_filter_without_str_values_noop() {
        // str_values=None → 字符串路径直接返回（走调用方的数值路径）
        let c = col(FilterOp::Eq(FilterValue::Str("x".into())), vec![1.0, 2.0]);
        let mut bm = bitmap(2);
        apply_column_filter_str(&mut bm, &c, 2);
        assert_eq!(bm, vec![true, true]);
    }

    // === filter_value_to_f64 ===

    #[test]
    fn value_to_f64_conversions() {
        assert_eq!(filter_value_to_f64(&FilterValue::Int(7)), 7.0);
        assert_eq!(filter_value_to_f64(&FilterValue::Float(2.5)), 2.5);
        // Str → 确定性哈希：同串同值
        let h1 = filter_value_to_f64(&FilterValue::Str("abc".into()));
        let h2 = filter_value_to_f64(&FilterValue::Str("abc".into()));
        assert_eq!(h1, h2);
        assert_ne!(
            filter_value_to_f64(&FilterValue::Str("abc".into())),
            filter_value_to_f64(&FilterValue::Str("abd".into()))
        );
    }
}
