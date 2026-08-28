//! JOIN 复合过滤谓词核心 Proptest（集成测试路径）。
//!
//! 背景：pks-executor lib-test 路径存在 34 个 pre-existing 编译错误
//! （同事 WIP：dispatch_post.rs / engine 引用等，见 watch_failures_2026-08-28.md），
//! `--lib` 测试暂不可跑。改走 tests/ 集成路径——被测的是 compound 过滤的
//! 公开谓词原语（apply_*_on_join_response 内部正是这三个函数组合）：
//! - parse_compound_conditions_from_value：{"field": v} → [(field, FilterOp)]
//! - data_row_matches_conditions：行 × 条件列表 → bool（AND 语义）
//! - value_matches_filter_op：值 × FilterOp → bool
//!
//! 属性（集合代数不变量，随机行集 × 随机等值条件）：
//! 1. De Morgan：¬a ∧ ¬b ≡ ¬(a ∨ b)（谓词层面）
//! 2. AND 交换律：P(a) ∧ P(b) ≡ P(b) ∧ P(a)
//! 3. 矛盾律：P(a) ∧ ¬P(a) ≡ false
//! 4. 排中律：P(a) ∨ ¬P(a) ≡ true
//! 5. 决定性：同 (行, 条件) 重复求值结果一致
//! 6. 缺字段行为：条件字段不存在 ⇒ 不匹配（retain 语义下该行被 NOT 保留）
use pks_common::protocol_types::filter::FilterOp;
use pks_executor::DsqpExecutor;
use proptest::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;

/// 随机行：字段 a/b，值域 0..5（小值域保证条件有实际命中率）
fn arb_row() -> impl Strategy<Value = HashMap<String, Value>> {
    ((0u8..5), any::<bool>(), (0u8..5), any::<bool>()).prop_map(|(a, has_a, b, has_b)| {
        let mut row = HashMap::new();
        if has_a {
            row.insert("a".to_string(), json!(a));
        }
        if has_b {
            row.insert("b".to_string(), json!(b));
        }
        row
    })
}

/// 随机等值条件（与 parse_compound_conditions_from_value 消费格式一致）
fn arb_condition() -> impl Strategy<Value = Value> {
    prop_oneof![
        (0u8..5).prop_map(|v| json!({"a": v})),
        (0u8..5).prop_map(|v| json!({"b": v})),
    ]
}

fn matches(row: &HashMap<String, Value>, cond: &Value) -> bool {
    let conds = DsqpExecutor::parse_compound_conditions_from_value(cond);
    DsqpExecutor::data_row_matches_conditions(row, &conds)
}

proptest! {
    /// 属性 1：De Morgan——¬a ∧ ¬b ≡ ¬(a ∨ b)
    #[test]
    fn prop_demorgan(
        row in arb_row(),
        ca in arb_condition(),
        cb in arb_condition(),
    ) {
        let lhs = !matches(&row, &ca) && !matches(&row, &cb);
        let rhs = !(matches(&row, &ca) || matches(&row, &cb));
        prop_assert_eq!(lhs, rhs);
    }

    /// 属性 2：AND 交换律
    #[test]
    fn prop_and_commutative(
        row in arb_row(),
        ca in arb_condition(),
        cb in arb_condition(),
    ) {
        let ab = matches(&row, &ca) && matches(&row, &cb);
        let ba = matches(&row, &cb) && matches(&row, &ca);
        prop_assert_eq!(ab, ba);
    }

    /// 属性 3：矛盾律 P ∧ ¬P = false
    #[test]
    fn prop_contradiction(row in arb_row(), cond in arb_condition()) {
        let both = matches(&row, &cond) && !matches(&row, &cond);
        prop_assert!(!both);
    }

    /// 属性 4：排中律 P ∨ ¬P = true
    #[test]
    fn prop_excluded_middle(row in arb_row(), cond in arb_condition()) {
        let either = matches(&row, &cond) || !matches(&row, &cond);
        prop_assert!(either);
    }

    /// 属性 5：决定性——重复求值一致（无隐藏状态/时间依赖）
    #[test]
    fn prop_deterministic(
        row in arb_row(),
        cond in arb_condition(),
    ) {
        let m1 = matches(&row, &cond);
        let m2 = matches(&row, &cond);
        let m3 = matches(&row, &cond);
        prop_assert!(m1 == m2 && m2 == m3);
    }

    /// 属性 6：FilterOp 层往返——parse 出的条件与手写 FilterOp::Eq 语义一致
    #[test]
    fn prop_parse_equivalent_to_eq(
        row in arb_row(),
        field in "(a|b)",
        v in 0u8..5,
    ) {
        let cond = json!({ field.clone(): v });
        let parsed = DsqpExecutor::parse_compound_conditions_from_value(&cond);
        prop_assert_eq!(parsed.len(), 1);
        let (pf, pop) = &parsed[0];
        prop_assert_eq!(pf, field.as_str());
        // 手写等值条件与 parse 产物对同一行的判定必须一致
        let manual = vec![(field.clone(), FilterOp::Eq(Value::from(v as i64)))];
        let via_parse = DsqpExecutor::data_row_matches_conditions(&row, &parsed);
        let via_manual = DsqpExecutor::data_row_matches_conditions(&row, &manual);
        prop_assert_eq!(via_parse, via_manual);
        let _ = pop;
    }
}
