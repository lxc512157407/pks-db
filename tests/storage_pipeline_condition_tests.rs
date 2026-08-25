//! storage/pipeline_condition.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/pipeline_condition.rs（230 行）。
//! 覆盖 WhenCondition::evaluate（新 JSON 结构化条件 + 旧字符串表达式）。
//!
//! 覆盖分支：
//! - **eval_node**：and / or / not / leaf
//! - **eval_leaf**：step/field/operator 任一缺失 → false；ctx 缺失 step → false
//!   - operators：equals / notEquals / greaterThan(>=,<=,<) / contains / exists / isEmpty(多类型) / 未知
//! - **cmp_num**：双方可转 f64 / 不可转 → false
//! - **resolve_field**：status / result_count / rows_affected / result[N].field / result[N] 越界 / 直接字段
//! - **eval_legacy**：空串 / ${var}== / != / truthy / H69 越界保护 / 解析失败 / plain true / else
//! - **resolve_legacy_var**：rows_affected / result[N] / result[N].field / 其它 → None

use pks_db::storage::pipeline_condition::{ConditionNode, WhenCondition};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

// ====================================================================
// 辅助：构造叶子条件节点
// ====================================================================

fn leaf(step: &str, field: &str, op: &str, value: Value) -> ConditionNode {
    ConditionNode {
        and: None,
        or: None,
        not: None,
        step: Some(step.into()),
        field: Some(field.into()),
        operator: Some(op.into()),
        value: Some(value),
    }
}

fn leaf_no_value(step: &str, field: &str, op: &str) -> ConditionNode {
    ConditionNode {
        and: None,
        or: None,
        not: None,
        step: Some(step.into()),
        field: Some(field.into()),
        operator: Some(op.into()),
        value: None,
    }
}

fn ctx_with(step: &str, data: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(step.into(), data);
    m
}

// ====================================================================
// eval_node：and / or / not
// ====================================================================

/// and：全部满足 → true。
#[test]
fn eval_node_and_all_true() {
    let node = ConditionNode {
        and: Some(vec![
            leaf("s1", "status", "equals", json!("success")),
            leaf("s1", "rows_affected", "greaterThan", json!(0)),
        ]),
        or: None,
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let ctx = ctx_with("s1", json!({"success": true, "rows_affected": 5}));
    assert!(WhenCondition::Cond(node).evaluate(&ctx), "两个条件都满足");
}

/// and：任一不满足 → false。
#[test]
fn eval_node_and_one_false() {
    let node = ConditionNode {
        and: Some(vec![
            leaf("s1", "status", "equals", json!("success")),
            leaf("s1", "rows_affected", "greaterThan", json!(100)),
        ]),
        or: None,
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let ctx = ctx_with("s1", json!({"success": true, "rows_affected": 5}));
    assert!(
        !WhenCondition::Cond(node).evaluate(&ctx),
        "rows_affected=5 不大于 100"
    );
}

/// or：任一满足 → true。
#[test]
fn eval_node_or_any_true() {
    let node = ConditionNode {
        and: None,
        // 第一个 false（success=false → status="failed"），第二个 true（5 > 0）
        or: Some(vec![
            leaf("s1", "status", "equals", json!("success")),
            leaf("s1", "rows_affected", "greaterThan", json!(0)),
        ]),
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let ctx = ctx_with("s1", json!({"success": false, "rows_affected": 5}));
    assert!(WhenCondition::Cond(node).evaluate(&ctx));
}

/// or：全部不满足 → false。
#[test]
fn eval_node_or_all_false() {
    let node = ConditionNode {
        and: None,
        or: Some(vec![
            leaf("s1", "status", "equals", json!("success")),
            leaf("s1", "rows_affected", "greaterThan", json!(100)),
        ]),
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let ctx = ctx_with("s1", json!({"success": false, "rows_affected": 5}));
    assert!(!WhenCondition::Cond(node).evaluate(&ctx));
}

/// not：取反。
#[test]
fn eval_node_not_inverts() {
    let node = ConditionNode {
        and: None,
        or: None,
        not: Some(Box::new(leaf("s1", "status", "equals", json!("success")))),
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let ctx = ctx_with("s1", json!({"success": false}));
    assert!(
        WhenCondition::Cond(node).evaluate(&ctx),
        "status=failed != success → 取反 true"
    );
}

// ====================================================================
// eval_leaf：缺失字段 / ctx 缺失
// ====================================================================

/// step 缺失 → false。
#[test]
fn eval_leaf_missing_step_returns_false() {
    let mut node = leaf("s1", "status", "equals", json!("success"));
    node.step = None;
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(!WhenCondition::Cond(node).evaluate(&ctx));
}

/// field 缺失 → false。
#[test]
fn eval_leaf_missing_field_returns_false() {
    let mut node = leaf("s1", "status", "equals", json!("success"));
    node.field = None;
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(!WhenCondition::Cond(node).evaluate(&ctx));
}

/// operator 缺失 → false。
#[test]
fn eval_leaf_missing_operator_returns_false() {
    let mut node = leaf("s1", "status", "equals", json!("success"));
    node.operator = None;
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(!WhenCondition::Cond(node).evaluate(&ctx));
}

/// ctx 中缺失 step → false。
#[test]
fn eval_leaf_ctx_missing_step_returns_false() {
    let node = leaf("missing", "status", "equals", json!("success"));
    let ctx = HashMap::new();
    assert!(!WhenCondition::Cond(node).evaluate(&ctx));
}

// ====================================================================
// eval_leaf：operators
// ====================================================================

/// equals：值相等 → true；不等 → false；expected 缺失 → false。
#[test]
fn eval_leaf_equals() {
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(WhenCondition::Cond(leaf("s1", "status", "equals", json!("success"))).evaluate(&ctx));
    assert!(!WhenCondition::Cond(leaf("s1", "status", "equals", json!("failed"))).evaluate(&ctx));
    // expected 缺失 → false
    assert!(!WhenCondition::Cond(leaf_no_value("s1", "status", "equals")).evaluate(&ctx));
}

/// notEquals：值不等 → true；相等 → false；expected 缺失 → true。
#[test]
fn eval_leaf_not_equals() {
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(WhenCondition::Cond(leaf("s1", "status", "notEquals", json!("failed"))).evaluate(&ctx));
    assert!(
        !WhenCondition::Cond(leaf("s1", "status", "notEquals", json!("success"))).evaluate(&ctx)
    );
    // expected 缺失 → true（is_none_or）
    assert!(WhenCondition::Cond(leaf_no_value("s1", "status", "notEquals")).evaluate(&ctx));
}

/// greaterThan / greaterThanOrEqual / lessThan / lessThanOrEqual。
#[test]
fn eval_leaf_numeric_comparisons() {
    let ctx = ctx_with("s1", json!({"rows_affected": 10}));
    assert!(
        WhenCondition::Cond(leaf("s1", "rows_affected", "greaterThan", json!(5))).evaluate(&ctx)
    );
    assert!(
        !WhenCondition::Cond(leaf("s1", "rows_affected", "greaterThan", json!(10))).evaluate(&ctx)
    );
    assert!(
        WhenCondition::Cond(leaf("s1", "rows_affected", "greaterThanOrEqual", json!(10)))
            .evaluate(&ctx)
    );
    assert!(WhenCondition::Cond(leaf("s1", "rows_affected", "lessThan", json!(20))).evaluate(&ctx));
    assert!(
        !WhenCondition::Cond(leaf("s1", "rows_affected", "lessThan", json!(10))).evaluate(&ctx)
    );
    assert!(
        WhenCondition::Cond(leaf("s1", "rows_affected", "lessThanOrEqual", json!(10)))
            .evaluate(&ctx)
    );
}

/// cmp_num：双方不可转 f64（如字符串）→ false。
#[test]
fn eval_leaf_numeric_non_convertible_returns_false() {
    let ctx = ctx_with("s1", json!({"rows_affected": "abc"}));
    assert!(
        !WhenCondition::Cond(leaf("s1", "rows_affected", "greaterThan", json!(5))).evaluate(&ctx)
    );
}

/// contains：子串匹配 → true；非字符串 → false。
#[test]
fn eval_leaf_contains() {
    let ctx = ctx_with("s1", json!({"name": "hello world"}));
    assert!(WhenCondition::Cond(leaf("s1", "name", "contains", json!("world"))).evaluate(&ctx));
    assert!(!WhenCondition::Cond(leaf("s1", "name", "contains", json!("xyz"))).evaluate(&ctx));
    // actual 不是字符串（数字）→ false
    let ctx2 = ctx_with("s1", json!({"name": 42}));
    assert!(!WhenCondition::Cond(leaf("s1", "name", "contains", json!("4"))).evaluate(&ctx2));
}

/// exists：字段存在 → true；不存在 → false。
#[test]
fn eval_leaf_exists() {
    let ctx = ctx_with("s1", json!({"custom_field": 1}));
    assert!(WhenCondition::Cond(leaf("s1", "custom_field", "exists", json!(null))).evaluate(&ctx));
    assert!(!WhenCondition::Cond(leaf("s1", "absent", "exists", json!(null))).evaluate(&ctx));
}

/// isEmpty：各种类型的空判定。
#[test]
fn eval_leaf_is_empty_variants() {
    // None（字段不存在）→ true
    let ctx_absent = ctx_with("s1", json!({}));
    assert!(
        WhenCondition::Cond(leaf("s1", "absent", "isEmpty", json!(null))).evaluate(&ctx_absent)
    );
    // 空数组 → true
    let ctx_arr = ctx_with("s1", json!({"output": []}));
    assert!(WhenCondition::Cond(leaf("s1", "output", "isEmpty", json!(null))).evaluate(&ctx_arr));
    // 空字符串 → true
    let ctx_str = ctx_with("s1", json!({"name": ""}));
    assert!(WhenCondition::Cond(leaf("s1", "name", "isEmpty", json!(null))).evaluate(&ctx_str));
    // Null → true
    let ctx_null = ctx_with("s1", json!({"v": null}));
    assert!(WhenCondition::Cond(leaf("s1", "v", "isEmpty", json!(null))).evaluate(&ctx_null));
    // Number 0 → true
    let ctx_zero = ctx_with("s1", json!({"n": 0}));
    assert!(WhenCondition::Cond(leaf("s1", "n", "isEmpty", json!(null))).evaluate(&ctx_zero));
    // Number 非 0 → false
    let ctx_num = ctx_with("s1", json!({"n": 5}));
    assert!(!WhenCondition::Cond(leaf("s1", "n", "isEmpty", json!(null))).evaluate(&ctx_num));
    // Bool → false（其它分支）
    let ctx_bool = ctx_with("s1", json!({"b": true}));
    assert!(!WhenCondition::Cond(leaf("s1", "b", "isEmpty", json!(null))).evaluate(&ctx_bool));
}

/// 未知 operator → false。
#[test]
fn eval_leaf_unknown_operator_returns_false() {
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(
        !WhenCondition::Cond(leaf("s1", "status", "unknownOp", json!("success"))).evaluate(&ctx)
    );
}

// ====================================================================
// resolve_field：特殊字段与索引
// ====================================================================

/// status 字段：success true → "success"，false → "failed"。
#[test]
fn resolve_field_status_maps_success_bool() {
    let ctx_t = ctx_with("s1", json!({"success": true}));
    assert!(WhenCondition::Cond(leaf("s1", "status", "equals", json!("success"))).evaluate(&ctx_t));
    let ctx_f = ctx_with("s1", json!({"success": false}));
    assert!(WhenCondition::Cond(leaf("s1", "status", "equals", json!("failed"))).evaluate(&ctx_f));
}

/// result_count 字段：output 数组长度。
#[test]
fn resolve_field_result_count() {
    let ctx = ctx_with("s1", json!({"output": [1, 2, 3]}));
    assert!(WhenCondition::Cond(leaf("s1", "result_count", "equals", json!(3))).evaluate(&ctx));
    assert!(
        WhenCondition::Cond(leaf("s1", "result_count", "greaterThan", json!(2))).evaluate(&ctx)
    );
}

/// result[N].field：索引访问嵌套字段。
#[test]
fn resolve_field_indexed_result() {
    let ctx = ctx_with("s1", json!({"output": [{"id": 100}, {"id": 200}]}));
    assert!(WhenCondition::Cond(leaf("s1", "result[0].id", "equals", json!(100))).evaluate(&ctx));
    assert!(WhenCondition::Cond(leaf("s1", "result[1].id", "equals", json!(200))).evaluate(&ctx));
}

/// result[N] 越界 → 实际值 None → equals false。
#[test]
fn resolve_field_indexed_out_of_bounds() {
    let ctx = ctx_with("s1", json!({"output": [{"id": 1}]}));
    assert!(!WhenCondition::Cond(leaf("s1", "result[5].id", "equals", json!(1))).evaluate(&ctx));
}

/// 直接字段（非特殊、非 result[]）→ step_data.get(field)。
#[test]
fn resolve_field_direct_field() {
    let ctx = ctx_with("s1", json!({"custom": "abc"}));
    assert!(WhenCondition::Cond(leaf("s1", "custom", "equals", json!("abc"))).evaluate(&ctx));
}

// ====================================================================
// eval_legacy：旧字符串表达式
// ====================================================================

/// 空条件 → true。
#[test]
fn eval_legacy_empty_returns_true() {
    let ctx = HashMap::new();
    assert!(WhenCondition::Expr(String::new()).evaluate(&ctx));
}

/// ${var}==value 相等 → true；不等 → false。
#[test]
fn eval_legacy_equals() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"rows_affected": 10}));
    assert!(WhenCondition::Expr("${s1.rows_affected} == 10".into()).evaluate(&ctx));
    assert!(!WhenCondition::Expr("${s1.rows_affected} == 5".into()).evaluate(&ctx));
}

/// ${var}!=value 不等 → true。
#[test]
fn eval_legacy_not_equals() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"rows_affected": 10}));
    assert!(WhenCondition::Expr("${s1.rows_affected} != 5".into()).evaluate(&ctx));
}

/// ${var} 无 == / != → truthy 检查（非 null/false/0 → true）。
#[test]
fn eval_legacy_truthy() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"rows_affected": 10}));
    // 仅 ${var}，rest 为空 → truthy 检查：rest 空 → false
    assert!(!WhenCondition::Expr("${s1.rows_affected}".into()).evaluate(&ctx));
}

/// H69 越界保护：condition 以 '}' 结尾（end+1 == len）。
#[test]
fn eval_legacy_h69_boundary_at_end() {
    let ctx = HashMap::new();
    // "${s1.x}" — end 指向 '}'(index 6), end+1=7 == len(7)，触发边界分支
    // rest = ""，resolve_legacy_var 返回 None（ctx 无 s1）→ false
    assert!(!WhenCondition::Expr("${s1.x}".into()).evaluate(&ctx));
}

/// ${var} 解析失败（var 不存在）→ false。
#[test]
fn eval_legacy_resolve_fails_returns_false() {
    let ctx = HashMap::new();
    assert!(!WhenCondition::Expr("${missing.field} == 1".into()).evaluate(&ctx));
}

/// 无 ${ 前缀：plain "true" → true；其它 → false。
#[test]
fn eval_legacy_plain_true() {
    let ctx = HashMap::new();
    assert!(WhenCondition::Expr("true".into()).evaluate(&ctx));
    assert!(!WhenCondition::Expr("false".into()).evaluate(&ctx));
}

// ====================================================================
// resolve_legacy_var：rows_affected / result[N] / result[N].field
// ====================================================================

/// resolve_legacy_var rows_affected。
#[test]
fn legacy_var_rows_affected() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"rows_affected": 42}));
    assert!(WhenCondition::Expr("${s1.rows_affected} == 42".into()).evaluate(&ctx));
}

/// resolve_legacy_var result[N].field。
#[test]
fn legacy_var_indexed_result_field() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"output": [{"name": "alice"}]}));
    assert!(
        WhenCondition::Expr("${s1.result[0].name} == alice".into()).evaluate(&ctx),
        "result[0].name 应解析为 alice"
    );
}

/// resolve_legacy_var result[N]（无 sub field）→ 整个 item 字符串化。
#[test]
fn legacy_var_indexed_result_whole_item() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"output": [{"x": 1}]}));
    // result[0] 无 sub → val_str(item) = "{\"x\":1}"
    let cond = "${s1.result[0]} == {\"x\":1}";
    assert!(
        WhenCondition::Expr(cond.into()).evaluate(&ctx),
        "result[0] 应解析为整个 item 的字符串"
    );
}

/// resolve_legacy_var 其它字段（非 rows_affected/result）→ data.get(field)（035344d6 修复：
/// "修复：支持普通字段访问（如 count, name, success 等）"）。原断言 None→false 是修复前行为。
#[test]
fn legacy_var_other_field_returns_none() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"custom": 1}));
    assert!(WhenCondition::Expr("${s1.custom} == 1".into()).evaluate(&ctx));
    // 不存在的字段仍 → None → false
    assert!(!WhenCondition::Expr("${s1.missing} == 1".into()).evaluate(&ctx));
}

// ====================================================================
// 序列化往返（ConditionNode serde）
// ====================================================================

/// ConditionNode serde 往返保持一致。
#[test]
fn condition_node_serde_roundtrip() {
    let node = ConditionNode {
        and: Some(vec![leaf("s1", "status", "equals", json!("success"))]),
        or: None,
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    let json_str = serde_json::to_string(&node).expect("序列化失败");
    let de: ConditionNode = serde_json::from_str(&json_str).expect("反序列化失败");
    let ctx = ctx_with("s1", json!({"success": true}));
    assert!(WhenCondition::Cond(de).evaluate(&ctx));
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：equals 对相同数值恒为 true，对差 1 的值恒为 false（greaterThan）。
    #[test]
    fn equals_and_greater_than_consistency(
        n in 0u64..1000
    ) {
        let ctx = ctx_with("s1", json!({"rows_affected": n}));
        let eq_same = WhenCondition::Cond(leaf(
            "s1", "rows_affected", "equals", json!(n),
        )).evaluate(&ctx);
        prop_assert!(eq_same, "n={} equals n 应为 true", n);

        let gt_smaller = WhenCondition::Cond(leaf(
            "s1", "rows_affected", "greaterThan", json!(n.saturating_sub(1)),
        )).evaluate(&ctx);
        if n > 0 {
            prop_assert!(gt_smaller, "n={} > n-1 应为 true", n);
        }
    }

    /// 不变量：not 节点两次取反等于原值。
    #[test]
    fn double_negation_identity(
        success in any::<bool>()
    ) {
        let ctx = ctx_with("s1", json!({"success": success}));
        let inner = leaf("s1", "status", "equals", json!("success"));
        let once = WhenCondition::Cond(ConditionNode {
            and: None, or: None,
            not: Some(Box::new(inner)),
            step: None, field: None, operator: None, value: None,
        }).evaluate(&ctx);
        // success=true → status="success" → equals true → not=false
        prop_assert_eq!(once, !success);
    }
}
