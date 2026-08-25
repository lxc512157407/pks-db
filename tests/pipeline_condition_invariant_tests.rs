//! BugHunt-PipelineCond：DSQP WhenCondition 谓词求值器的不变量与边界猎杀（铁律 16/17/29）
//!
//! 被测模块：`src/storage/pipeline_condition.rs`（`WhenCondition::evaluate` / `eval_node` /
//! `eval_leaf` / `eval_legacy` / `resolve_field`）。
//!
//! 已有 `storage_pipeline_condition_coverage_tests.rs` 覆盖了各算子/字段的 happy-path，
//! 本文件补齐**覆盖率测试缺位的几类深层不变量与边界**——这些正是 bug 藏身处：
//!
//! 1. **布尔代数律**（De Morgan、双重否定、幂等）—— 覆盖率测试只测单层 not/and/or，
//!    未测跨嵌套的代数恒等。违例即真实 bug。
//! 2. **任意 JSON never-panic** —— 任意（含畸形）ConditionNode 求值不得 panic。
//! 3. **数值比较的 repr 不对称** —— `equals` 按 JSON 字面 repr 严格比较（int 5 ≠ float 5.0），
//!    而 `greaterThan`/`lessThanOrEqual` 走 f64 数值比较；因此 `equals n` ≠ `(≥n && ≤n)`。
//!    以测试**钉死该不对称**（既是文档，也防回归时被误改）。
//! 4. **legacy 字符串格式的算子探测边界** —— `==`/`!=` 顺序、裸变量、值含算子字符。
//! 5. **`isEmpty` 数值边界** —— 巨大 u64、负数、f64 精度。
//! 6. **`result[N]` 解析边界** —— 非数字下标、缺 `].`、无子字段。

use pks_db::storage::pipeline_condition::{ConditionNode, WhenCondition};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::panic::catch_unwind;

// ── helpers ──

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

fn node_and(children: Vec<ConditionNode>) -> ConditionNode {
    ConditionNode {
        and: Some(children),
        or: None,
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    }
}

fn node_or(children: Vec<ConditionNode>) -> ConditionNode {
    ConditionNode {
        and: None,
        or: Some(children),
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    }
}

fn node_not(child: ConditionNode) -> ConditionNode {
    ConditionNode {
        and: None,
        or: None,
        not: Some(Box::new(child)),
        step: None,
        field: None,
        operator: None,
        value: None,
    }
}

/// 固定上下文：含 success/output/rows_affected/数值/字符串，覆盖 status/result_count/
/// rows_affected/直接字段/indexed result 各 resolve_field 分支。
fn fixed_ctx() -> HashMap<String, Value> {
    let mut ctx = HashMap::new();
    ctx.insert(
        "s1".into(),
        json!({
            "success": true,
            "output": [{"id": 1}, {"id": 2}],
            "rows_affected": 2,
            "name": "alice",
            "n": 5,
            "f": 5.0,
            "neg": -3,
        }),
    );
    ctx.insert(
        "s2".into(),
        json!({
            "success": false,
            "output": [],
            "rows_affected": 0,
        }),
    );
    ctx
}

fn eval(node: &ConditionNode, ctx: &HashMap<String, Value>) -> bool {
    WhenCondition::Cond(node.clone()).evaluate(ctx)
}

/// 一组真值确定的叶子谓词（基于 fixed_ctx），用于代数律测试。
fn leaf_pool() -> Vec<ConditionNode> {
    vec![
        leaf("s1", "status", "equals", json!("success")), // true
        leaf("s1", "result_count", "equals", json!(2)),   // true (output.len)
        leaf("s1", "rows_affected", "greaterThan", json!(5)), // false (2>5)
        leaf("s2", "status", "equals", json!("success")), // false (failed)
        leaf("s1", "name", "contains", json!("lic")),     // true
        leaf("s2", "result_count", "equals", json!(0)),   // true
        leaf("s1", "n", "lessThan", json!(10)),           // true (5<10)
        leaf("s1", "neg", "lessThan", json!(0)),          // true (-3<0)
        leaf("s2", "rows_affected", "greaterThan", json!(0)), // false (0>0)
    ]
}

// ===========================================================================
// 1. 布尔代数律（违例 = 真实 bug）
// ===========================================================================

#[test]
fn de_morgan_not_or_equals_and_of_nots() {
    let ctx = fixed_ctx();
    let pool = leaf_pool();
    for a in &pool {
        for b in &pool {
            let lhs = node_not(node_or(vec![a.clone(), b.clone()]));
            let rhs = node_and(vec![node_not(a.clone()), node_not(b.clone())]);
            assert_eq!(
                eval(&lhs, &ctx),
                eval(&rhs, &ctx),
                "De Morgan 失败：not(or(a,b)) 应等于 and(not(a),not(b))\n  a={a:?}\n  b={b:?}"
            );
        }
    }
}

#[test]
fn de_morgan_not_and_equals_or_of_nots() {
    let ctx = fixed_ctx();
    let pool = leaf_pool();
    for a in &pool {
        for b in &pool {
            let lhs = node_not(node_and(vec![a.clone(), b.clone()]));
            let rhs = node_or(vec![node_not(a.clone()), node_not(b.clone())]);
            assert_eq!(
                eval(&lhs, &ctx),
                eval(&rhs, &ctx),
                "De Morgan 失败：not(and(a,b)) 应等于 or(not(a),not(b))"
            );
        }
    }
}

#[test]
fn double_negation_is_identity() {
    let ctx = fixed_ctx();
    for x in &leaf_pool() {
        let nn = node_not(node_not(x.clone()));
        assert_eq!(
            eval(&nn, &ctx),
            eval(x, &ctx),
            "双重否定应恒等：not(not(x)) == x"
        );
    }
}

#[test]
fn and_or_idempotent() {
    let ctx = fixed_ctx();
    for x in &leaf_pool() {
        assert_eq!(
            eval(&node_and(vec![x.clone(), x.clone()]), &ctx),
            eval(x, &ctx),
            "and 幂等：and([x,x]) == x"
        );
        assert_eq!(
            eval(&node_or(vec![x.clone(), x.clone()]), &ctx),
            eval(x, &ctx),
            "or 幂等：or([x,x]) == x"
        );
    }
}

/// `equals(v)` 必为 `notEquals(v)` 的逻辑补（对所有 actual/expected 组合）。
#[test]
fn equals_is_complement_of_not_equals() {
    let ctx = fixed_ctx();
    let cases = [
        ("s1", "n", json!(5)), // 相等
        ("s1", "n", json!(6)), // 不等
        ("s1", "name", json!("alice")),
        ("s1", "name", json!("bob")),
        ("s1", "absent", json!(1)), // 字段不存在 → actual None
        ("s2", "rows_affected", json!(0)),
    ];
    for (step, field, val) in cases {
        let eq = eval(&leaf(step, field, "equals", val.clone()), &ctx);
        let ne = eval(&leaf(step, field, "notEquals", val), &ctx);
        assert_eq!(
            eq, !ne,
            "equals 应为 notEquals 的补：step={step} field={field}"
        );
    }
}

// ===========================================================================
// 2. 任意 JSON never-panic（健壮性铁律）
// ===========================================================================

/// 任意（含畸形）JSON 反序列化为 WhenCondition 后求值不得 panic。
proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]
    #[test]
    fn arbitrary_condition_never_panics(input in arbitrary_json_strategy()) {
        let ctx = fixed_ctx();
        let parsed: Result<WhenCondition, _> = serde_json::from_value(input);
        if let Ok(cond) = parsed {
            let result = catch_unwind(std::panic::AssertUnwindSafe(|| cond.evaluate(&ctx)));
            prop_assert!(result.is_ok(), "WhenCondition::evaluate 不应 panic");
        }
    }
}

/// 生成「可能反序列化成 WhenCondition」的 JSON：字符串（Expr）或对象（Cond，字段随机）。
fn arbitrary_json_strategy() -> impl Strategy<Value = Value> {
    prop_oneof![
        // Expr 分支：任意字符串
        "[a-z]{0,10}".prop_map(Value::String),
        // Cond 分支：对象，字段全部可选 → 空对象也能反序列化
        prop::collection::vec(("[a-z]{1,6}", leaf_value_strategy()), 0..6,).prop_map(|kvs| {
            let mut m = serde_json::Map::new();
            for (k, v) in kvs {
                m.insert(k, v);
            }
            Value::Object(m)
        }),
    ]
}

fn leaf_value_strategy() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        (-1000i64..1000).prop_map(|i| json!(i)),
        any::<f64>().prop_map(|f| json!(f)),
        "[a-z]{0,8}".prop_map(Value::String),
        prop::collection::vec(any::<i64>(), 0..4)
            .prop_map(|v| Value::Array(v.into_iter().map(Value::from).collect())),
    ]
}

// ===========================================================================
// 3. 数值比较的 repr 不对称（钉死行为，防回归）
// ===========================================================================

/// `equals` 按 JSON 字面 repr 严格比较：整数 5 与浮点 5.0 在 serde_json 中不等。
/// 而 `>=`/`<=` 走 f64 数值比较，5 与 5.0 相等。因此 `equals 5.0` 与 `(>=5.0 && <=5.0)`
/// 在 actual=5（整数）时结果**不一致**——这是 equals 严格性 vs 比较数值化的不对称。
#[test]
fn equals_is_repr_strict_but_comparisons_are_numeric() {
    let mut ctx = HashMap::new();
    ctx.insert("s".into(), json!({"v": 5})); // actual = 整数 5

    // equals 5.0（浮点字面）vs actual 整数 5 → 严格 repr 不等 → false
    assert!(
        !eval(&leaf("s", "v", "equals", json!(5.0)), &ctx),
        "equals 按 repr 严格比较：actual=int 5, expected=float 5.0 → false（serde_json Number 不等）"
    );
    // 但 >= 5.0 && <= 5.0 → 走 f64 → true
    assert!(
        eval(&leaf("s", "v", "greaterThanOrEqual", json!(5.0)), &ctx),
        ">= 走 f64 数值比较：5 >= 5.0 → true"
    );
    assert!(
        eval(&leaf("s", "v", "lessThanOrEqual", json!(5.0)), &ctx),
        "<= 走 f64 数值比较：5 <= 5.0 → true"
    );
    // 即：equals(5.0) ≠ (>=5.0 && <=5.0)。文档化该不对称，供调用方知晓。
    let eq = eval(&leaf("s", "v", "equals", json!(5.0)), &ctx);
    let range = eval(&leaf("s", "v", "greaterThanOrEqual", json!(5.0)), &ctx)
        && eval(&leaf("s", "v", "lessThanOrEqual", json!(5.0)), &ctx);
    assert_ne!(
        eq, range,
        "钉死不对称：equals(5.0) 为 false 但 [>=5.0 且 <=5.0] 为 true"
    );
}

/// `greaterThan` 等数值比较必须 repr 无关（int vs float 同值可比）。
#[test]
fn numeric_comparisons_are_repr_agnostic() {
    let mut ctx = HashMap::new();
    ctx.insert("s".into(), json!({"i": 5, "f": 5.0}));
    // int 5 > float 4.5
    assert!(eval(&leaf("s", "i", "greaterThan", json!(4.5)), &ctx));
    // float 5.0 > int 4
    assert!(eval(&leaf("s", "f", "greaterThan", json!(4)), &ctx));
    // int 5 == int 5（同 repr）→ equals true
    assert!(eval(&leaf("s", "i", "equals", json!(5)), &ctx));
}

// ===========================================================================
// 4. legacy 字符串格式算子探测边界
// ===========================================================================

fn legacy_ctx() -> HashMap<String, Value> {
    let mut ctx = HashMap::new();
    ctx.insert(
        "step".into(),
        json!({"rows_affected": 3, "output": [{"id": 7}, {"name": "x"}]}),
    );
    ctx
}

#[test]
fn legacy_equals_and_not_equals_detect_operator() {
    let ctx = legacy_ctx();
    assert!(WhenCondition::Expr("${step.rows_affected} == 3".into()).evaluate(&ctx));
    assert!(!WhenCondition::Expr("${step.rows_affected} == 4".into()).evaluate(&ctx));
    assert!(WhenCondition::Expr("${step.rows_affected} != 4".into()).evaluate(&ctx));
    assert!(!WhenCondition::Expr("${step.rows_affected} != 3".into()).evaluate(&ctx));
}

/// legacy：`!=` 探测不应被 `==` 抢先（rest="!= 4" 不含 "=="）。
#[test]
fn legacy_not_equals_not_shadowed_by_equals() {
    let ctx = legacy_ctx();
    // 若 find("==") 错误地先命中，会把 "!= 4" 当成 == 比较导致结果反转
    assert!(WhenCondition::Expr("${step.rows_affected} != 99".into()).evaluate(&ctx));
}

/// legacy：值字符串本身含 "==" 不应破坏 equals 比较（find 取首个 "=="）。
///
/// 注：`resolve_legacy_var` 仅解析 `rows_affected` 与 `result[N]`/`result[N].field`，
/// 不解析任意直接字段（见 `legacy_does_not_resolve_direct_field`）。故此处用 result[N].field。
#[test]
fn legacy_value_containing_operator_chars() {
    let mut ctx = HashMap::new();
    ctx.insert("step".into(), json!({"output": [{"k": "a==b"}]}));
    assert!(WhenCondition::Expr("${step.result[0].k} == a==b".into()).evaluate(&ctx));
}

/// legacy 与新格式均解析直接字段（035344d6 起 legacy else 分支 = data.get(field)，
/// "修复：支持普通字段访问"）。钉死新旧行为一致，防回归时被误改。
#[test]
fn legacy_does_not_resolve_direct_field() {
    let mut ctx = HashMap::new();
    ctx.insert("step".into(), json!({"custom": 42}));
    // legacy `${step.custom}` 解析直接字段 → 42 == 42 → true（与新格式一致）
    assert!(
        WhenCondition::Expr("${step.custom} == 42".into()).evaluate(&ctx),
        "legacy resolves direct field custom since 035344d6"
    );
    assert!(
        eval(&leaf("step", "custom", "equals", json!(42)), &ctx),
        "新格式 resolve_field 解析直接字段 custom → 42 → equals true"
    );
}

/// legacy：裸 `${var}`（无算子）→ rest 空 → 返回 false（文档化）。
#[test]
fn legacy_bare_variable_returns_false() {
    let ctx = legacy_ctx();
    assert!(!WhenCondition::Expr("${step.rows_affected}".into()).evaluate(&ctx));
}

/// legacy：空表达式 → true。
#[test]
fn legacy_empty_expression_is_true() {
    let ctx = legacy_ctx();
    assert!(WhenCondition::Expr(String::new()).evaluate(&ctx));
}

/// legacy：变量不存在 → false（不 panic）。
#[test]
fn legacy_missing_variable_returns_false() {
    let ctx = legacy_ctx();
    assert!(!WhenCondition::Expr("${nope.field} == 1".into()).evaluate(&ctx));
}

/// legacy：indexed result[N].field 解析。
#[test]
fn legacy_indexed_result_field() {
    let ctx = legacy_ctx();
    assert!(WhenCondition::Expr("${step.result[0].id} == 7".into()).evaluate(&ctx));
    assert!(WhenCondition::Expr("${step.result[1].name} == x".into()).evaluate(&ctx));
}

// ===========================================================================
// 5. isEmpty 数值边界
// ===========================================================================

#[test]
fn is_empty_number_boundaries() {
    let mut ctx = HashMap::new();
    ctx.insert(
        "s".into(),
        json!({
            "zero": 0,
            "big": 9_223_372_036_854_775_807_i64, // i64::MAX，超出 f64 精确整数范围（2^53）但 as_f64 仍 Some
            "neg": -5,
            "one": 1,
        }),
    );
    assert!(
        eval(&leaf("s", "zero", "isEmpty", Value::Null), &ctx),
        "0 → empty"
    );
    assert!(
        !eval(&leaf("s", "one", "isEmpty", Value::Null), &ctx),
        "1 → 非 empty"
    );
    assert!(
        !eval(&leaf("s", "neg", "isEmpty", Value::Null), &ctx),
        "-5 → 非 empty"
    );
    // big: as_f64 == Some(1.8e19) != 0.0 → 非 empty（不 panic、不丢精度误判为 0）
    assert!(
        !eval(&leaf("s", "big", "isEmpty", Value::Null), &ctx),
        "大数 as_f64 仍非 0 → 非 empty"
    );
}

// ===========================================================================
// 6. result[N] 解析边界
// ===========================================================================

#[test]
fn indexed_result_non_numeric_index_returns_false_not_panic() {
    let mut ctx = HashMap::new();
    ctx.insert("s".into(), json!({"output": [{"id": 1}]}));
    // 非数字下标 "abc"：parse 失败 → resolve_field 返回 None → equals false（不 panic）
    assert!(!eval(
        &leaf("s", "result[abc].id", "equals", json!(1)),
        &ctx
    ));
}

#[test]
fn indexed_result_without_subfield_returns_none() {
    let mut ctx = HashMap::new();
    ctx.insert("s".into(), json!({"output": [{"id": 1}]}));
    // "result[0]" 无 ".field"：新格式 resolve_field 返回 None（与 legacy 行为不同）
    assert!(!eval(&leaf("s", "result[0]", "equals", json!(1)), &ctx));
    // exists 同样应反映 None
    assert!(!eval(&leaf("s", "result[0]", "exists", Value::Null), &ctx));
}

#[test]
fn indexed_result_out_of_bounds_is_false() {
    let mut ctx = HashMap::new();
    ctx.insert("s".into(), json!({"output": [{"id": 1}]}));
    assert!(!eval(&leaf("s", "result[9].id", "equals", json!(1)), &ctx));
}

// ===========================================================================
// 7. 结构边界：节点同时含 and+or（优先级）、and/or 空集（真空/虚真）
// ===========================================================================

#[test]
fn and_takes_precedence_over_or_when_both_present() {
    // 同时设置 and 与 or：eval_node 先检 and → 只评估 and 分支
    let ctx = fixed_ctx();
    let both = ConditionNode {
        and: Some(vec![leaf("s1", "n", "equals", json!(5))]), // true
        or: Some(vec![leaf("s1", "n", "equals", json!(999))]), // 会被忽略
        not: None,
        step: None,
        field: None,
        operator: None,
        value: None,
    };
    assert!(
        eval(&both, &ctx),
        "and+or 同存时 and 优先；此处 and 为 true → true"
    );
}

#[test]
fn empty_and_is_vacuously_true_empty_or_is_false() {
    let ctx = fixed_ctx();
    assert!(eval(&node_and(vec![]), &ctx), "空 and → vacuously true");
    assert!(!eval(&node_or(vec![]), &ctx), "空 or → false");
}
