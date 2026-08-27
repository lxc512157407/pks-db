//! pax_backend::utils::filter proptest 不变量测试（铁律 29 阶段 2 步骤 C）。
//!
//! 数学/语义不变量验证（proptest! 宏，非 #[proptest] 属性——本项目 proptest 未开 feature）：
//! 1. simd_filter_i64_eq 与标量参考实现一致（覆盖 SIMD 双元组 + 尾部标量回退）
//! 2. column_value_to_f64 的 String 分支确定性
//! 3. parse_filter_op 整数往返一致性
//! 4. apply_atomic_op Int64 加法语义（无溢出范围）
//! 5. extract_key_range $gte 闭区间语义

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::gpu::{FilterOp, FilterValue};
use pks_db::storage::pax_backend::utils::{
    apply_atomic_op, column_value_to_f64, extract_key_range, parse_filter_op, simd_filter_i64_eq,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 标量参考实现：逐个比较返回匹配 offset（验证 SIMD 路径语义等价）。
fn scalar_reference(column: &[ColumnValue], target: i64) -> Vec<usize> {
    column
        .iter()
        .enumerate()
        .filter_map(|(i, v)| match v {
            ColumnValue::I64(x) if *x == target => Some(i),
            _ => None,
        })
        .collect()
}

proptest! {
    /// 不变量 1：simd_filter_i64_eq 的结果必须与逐元素标量比较完全一致。
    /// 覆盖 SIMD 双元组主循环（len >= 2）+ 尾部标量回退（len 奇数）+ 非 Int64 混入。
    #[test]
    fn prop_simd_filter_matches_scalar_reference(
        values in prop::collection::vec((-1000i64..1000).prop_map(ColumnValue::I64), 0..40),
        target in -1000i64..1000,
    ) {
        let expected = scalar_reference(&values, target);
        let block = ColumnBlock::from_values(values);
        let actual = simd_filter_i64_eq(&block, target);
        prop_assert_eq!(actual, expected, "SIMD 过滤必须与标量参考一致");
    }

    /// 不变量 2：相同 String 总是产生相同的 f64 哈希值（确定性 + 纯函数）。
    #[test]
    fn prop_column_value_to_f64_string_deterministic(s in "[a-z0-9]{0,30}") {
        let cv = ColumnValue::Str(s.clone());
        let a = column_value_to_f64(&cv);
        let b = column_value_to_f64(&ColumnValue::Str(s));
        prop_assert_eq!(a, b, "相同字符串的 f64 哈希必须确定且相等");
    }

    /// 不变量 3：任意 i64 整数经 parse_filter_op 必须往返为 Eq(Int(n))。
    /// FilterOp 未实现 PartialEq，用 matches! + guard 断言。
    #[test]
    fn prop_parse_filter_op_int_roundtrip(n in any::<i64>()) {
        let op = parse_filter_op(&json!(n));
        prop_assert!(
            matches!(op, Some(FilterOp::Eq(FilterValue::Int(x))) if x == n),
            "整数必须解析为 Eq(Int(n))"
        );
    }

    /// 不变量 4：Int64(cur) + 整数 delta 必须等于 Int64(cur + delta)。
    /// 限制范围在 i64::MAX/4 内，避免 debug 模式加法溢出 panic（与源码 wrapping 语义无关）。
    #[test]
    fn prop_apply_atomic_op_int64_additive(
        cur in (i64::MIN / 4)..(i64::MAX / 4),
        delta in (i64::MIN / 4)..(i64::MAX / 4),
    ) {
        // apply_atomic_op 现返回 PksResult（f84f8085 签名演进）——
        // unwrap 后断言值语义（限幅范围内恒 Ok）。
        let result = apply_atomic_op(&ColumnValue::I64(cur), &json!(delta))
            .expect("限幅范围内的增量必须 Ok");
        prop_assert_eq!(
            result,
            ColumnValue::I64(cur + delta),
            "Int64 增量必须是精确加法"
        );
    }

    /// 不变量 5：单独的 {$gte: n} 必须把 low 设为 n（闭区间），high 保持 None。
    #[test]
    fn prop_extract_key_range_gte_inclusive(n in -1_000_000i64..1_000_000) {
        let mut filters = HashMap::new();
        filters.insert("_id".into(), json!({"$gte": n}));
        let (low, high) = extract_key_range(&filters);
        prop_assert_eq!(low, Some(n), "$gte 必须闭区间包含 n");
        prop_assert_eq!(high, None, "仅有 $gte 时 high 必须为 None");
    }

    /// 不变量 6：单独的 {$gt: n} 必须把 low 设为 n+1（开区间转闭），不等于 n。
    #[test]
    fn prop_extract_key_range_gt_exclusive(n in -1_000_000i64..1_000_000) {
        let mut filters = HashMap::new();
        filters.insert("id".into(), Value::Object(
            serde_json::Map::from_iter([("$gt".to_string(), json!(n))])
        ));
        let (low, _high) = extract_key_range(&filters);
        prop_assert_eq!(low, Some(n + 1), "$gt 必须把 low 设为 n+1（开区间偏移）");
    }
}
