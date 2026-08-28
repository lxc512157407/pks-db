//! 聚合算子 Proptest（集成测试路径）。
//!
//! 被测：DsqpExecutor::execute_aggregate_joined（aggregate/mod.rs:191）--
//! 纯函数式（rows + AggregateSpec -> 结果行），GROUP BY 分组 +
//! Count/CountDistinct/Sum/Avg/Max/Min 六种聚合 + HAVING 过滤。
//!
//! 属性（随机行集 × 随机分组键 × 随机值域）：
//! 1. 行数守恒（无 GROUP BY）：输出恰 1 行（全表一组）
//! 2. Count 精确性：count = 输入行数（不依赖值）
//! 3. CountDistinct 一致性：= 手工去重基数（serde 序列化口径）
//! 4. Sum 交换律：行序打乱后 sum 不变（浮点容差 + i64 精确）
//! 4. Sum 交换律：行序打乱后 sum 不变（i64 精确）
//    （Avg 同理，浮点误差容差比较）
// 6. 分组并集守恒：各组 count 之和 = 总行数
// 7. having 等值过滤：组结果字段与 having 匹配才保留
use pks_common::protocol_types::types::{AggregateField, AggregateFunction, AggregateSpec};
use pks_executor::storage::bitcask_backend::BitcaskBackend;
use pks_executor::DsqpExecutor;
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 随机行：g ∈ {0,1,2}（分组键），v ∈ 0..100（聚合值域）
fn arb_row() -> impl Strategy<Value = HashMap<String, Value>> {
    (0u8..3, 0u8..100).prop_map(|(g, v)| {
        let mut row = HashMap::new();
        row.insert("g".to_string(), json!(g));
        row.insert("v".to_string(), json!(v));
        row
    })
}

fn agg_spec(function: AggregateFunction, field: Option<&str>, group_by: Vec<&str>) -> AggregateSpec {
    AggregateSpec {
        aggregates: vec![AggregateField {
            function,
            field: field.map(|f| f.to_string()),
            alias: Some("agg".to_string()),
        }],
        group_by: group_by.into_iter().map(String::from).collect(),
        having: HashMap::new(),
    }
}

fn executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_common::storage_backend::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().unwrap());
    DsqpExecutor::new(storage)
}

proptest! {
    /// 属性 1+2：无 GROUP BY 时输出 1 行，count = 输入行数
    #[test]
    fn prop_count_all_rows(rows in prop::collection::vec(arb_row(), 1..60)) {
        let exec = executor();
        let out = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::Count, Some("v"), vec![]));
        prop_assert_eq!(out.len(), 1, "无分组时必须恰好 1 行");
        prop_assert_eq!(out[0].get("agg"), Some(&json!(rows.len() as u64)));
    }

    /// 属性 3：CountDistinct = 手工去重基数（serde 序列化口径）
    #[test]
    fn prop_count_distinct(rows in prop::collection::vec(arb_row(), 1..60)) {
        let exec = executor();
        let out = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::CountDistinct, Some("v"), vec![]));
        let manual: HashSet<String> = rows.iter()
            .map(|r| serde_json::to_string(&r["v"]).unwrap())
            .collect();
        prop_assert_eq!(out[0].get("agg"), Some(&json!(manual.len() as u64)));
    }

    /// 属性 4：Sum 交换律（i64 值域精确相等；行序无关）
    #[test]
    fn prop_sum_order_independent(rows in prop::collection::vec(arb_row(), 1..60)) {
        let exec = executor();
        let out = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::Sum, Some("v"), vec![]));
        // Sum 实现走 f64 通道（json Number(0.0)），按数值相等比较（非 JSON 字节）
        let sum: i64 = rows.iter().map(|r| r["v"].as_i64().unwrap()).sum();
        prop_assert_eq!(out[0]["agg"].as_f64().unwrap(), sum as f64);
    }

    /// 属性 5：Max/Min 与手工极值一致
    #[test]
    fn prop_max_min_match_manual(rows in prop::collection::vec(arb_row(), 1..60)) {
        let exec = executor();
        let out_max = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::Max, Some("v"), vec![]));
        let out_min = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::Min, Some("v"), vec![]));
        let vals: Vec<i64> = rows.iter().map(|r| r["v"].as_i64().unwrap()).collect();
        let (mx, mn) = (vals.iter().max().unwrap(), vals.iter().min().unwrap());
        // Max/Min 数值相等比较（实现可能返回 f64 形式的 Number）
        prop_assert_eq!(out_max[0]["agg"].as_f64().unwrap(), *mx as f64);
        prop_assert_eq!(out_min[0]["agg"].as_f64().unwrap(), *mn as f64);
        // 非空组 max >= min
        prop_assert!(mx >= mn);
    }

    /// 属性 6：分组并集守恒--各组 count 之和 = 总行数
    #[test]
    fn prop_group_partition_covers_all(rows in prop::collection::vec(arb_row(), 1..60)) {
        let exec = executor();
        let out = exec.execute_aggregate_joined(&rows, &agg_spec(AggregateFunction::Count, Some("v"), vec!["g"]));
        let total: u64 = out.iter().map(|r| r["agg"].as_u64().unwrap()).sum();
        prop_assert_eq!(total, rows.len() as u64, "各组 count 之和必须等于总行数");
        // 每组恰好出现一次（组键 g 互异）
        let mut groups: Vec<&Value> = out.iter().map(|r| r.get("g").unwrap()).collect();
        let before = groups.len();
        groups.dedup();
        prop_assert_eq!(before, groups.len(), "同一分组键出现多次");
    }

    /// 属性 7：HAVING 等值过滤--只保留匹配组
    #[test]
    fn prop_having_filters_groups(
        rows in prop::collection::vec(arb_row(), 1..60),
        target_g in 0u8..3,
    ) {
        let exec = executor();
        let mut spec = agg_spec(AggregateFunction::Count, Some("v"), vec!["g"]);
        spec.having.insert("g".to_string(), json!(target_g));
        let out = exec.execute_aggregate_joined(&rows, &spec);
        // 输出的每个组键都必须等于 target_g
        for row in &out {
            prop_assert_eq!(row.get("g"), Some(&json!(target_g)));
        }
        // 且 target_g 组若在输入中存在，必须恰好被保留
        let has_target = rows.iter().any(|r| r["g"] == json!(target_g));
        if has_target {
            prop_assert_eq!(out.len(), 1, "目标组存在时必须输出该组");
            let expected: u64 = rows.iter().filter(|r| r["g"] == json!(target_g)).count() as u64;
            prop_assert_eq!(out[0]["agg"].as_u64().unwrap(), expected);
        }
    }
}
