//! Round 83 Filter Optimizer 一致性测试（变异攻击 / 契约不一致检测）
//!
//! 靶子：evaluate_condition 的 Eq 用严格类型变体比较（ColumnValue PartialEq），
//! 而 Gt/Gte/Lt/Lte 用 as_f64() 跨类型数值比较 —— 两套语义不一致。
//!
//! 暴露的 bug：Int64(5) 与 Float64(5.0) 同值，
//! Eq 返回 false（不同变体），Gte/Lte 返回 true（数值相等）。
//! 即 WHERE x = 5 漏行，但 WHERE x >= 5 命中 —— 查询正确性 bug。
//!
//! 铁律 17：精确断言；铁律 29 阶段 3：变异攻击/契约一致性。

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::FilterCondition;
use pks_db::storage::filter_optimizer::evaluate_condition;

fn eq(field: &str, v: ColumnValue) -> FilterCondition {
    FilterCondition::Eq {
        field: field.to_string(),
        value: v,
    }
}
fn gte(field: &str, v: ColumnValue) -> FilterCondition {
    FilterCondition::Gte {
        field: field.to_string(),
        value: v,
    }
}
fn lte(field: &str, v: ColumnValue) -> FilterCondition {
    FilterCondition::Lte {
        field: field.to_string(),
        value: v,
    }
}
fn gt(field: &str, v: ColumnValue) -> FilterCondition {
    FilterCondition::Gt {
        field: field.to_string(),
        value: v,
    }
}

// ==================== 同型数值比较基线（本就正确）====================

#[test]
fn eq_same_type_int_matches() {
    assert!(evaluate_condition(
        &ColumnValue::Int64(5),
        &eq("x", ColumnValue::Int64(5))
    ));
    assert!(!evaluate_condition(
        &ColumnValue::Int64(5),
        &eq("x", ColumnValue::Int64(6))
    ));
}

#[test]
fn eq_same_type_float_matches() {
    assert!(evaluate_condition(
        &ColumnValue::Float64(5.0),
        &eq("x", ColumnValue::Float64(5.0))
    ));
}

// ==================== 跨类型数值不一致（核心 bug）====================

#[test]
fn eq_cross_type_int_vs_float_same_value_should_match() {
    // 列 Int64(5)，过滤 Float64(5.0)：数值相同，Eq 应为 true
    // 修复前：ColumnValue PartialEq 因变体不同返回 false
    let row = ColumnValue::Int64(5);
    let cond = eq("x", ColumnValue::Float64(5.0));
    assert!(
        evaluate_condition(&row, &cond),
        "Eq 跨类型数值: Int64(5) 应等于 Float64(5.0)"
    );
}

#[test]
fn eq_gte_lte_consistency_for_zero() {
    // 同一数值 0，三种条件必须语义自洽：==0、>=0、<=0 同时 true
    let row = ColumnValue::Int64(0);
    let target = ColumnValue::Float64(0.0);
    let is_eq = evaluate_condition(&row, &eq("x", target.clone()));
    let is_gte = evaluate_condition(&row, &gte("x", target.clone()));
    let is_lte = evaluate_condition(&row, &lte("x", target));
    // 0 == 0.0 && 0 >= 0.0 && 0 <= 0.0 都必须为 true
    assert!(is_eq, "Eq 不一致：Int64(0) vs Float64(0.0)");
    assert!(is_gte, "Gte 一致（基线）");
    assert!(is_lte, "Lte 一致（基线）");
}

#[test]
fn eq_never_stronger_than_gte_for_same_value() {
    // 不变量：若 a >= b 且 a <= b（即 a == b 数值上），则 Eq 必须为 true。
    // 这是 Eq/Gte/Lte 语义自洽的必要条件。修复前被违反。
    for v in [0.0_f64, 1.0, -1.0, 42.5, 100.0, -100.5] {
        let row = ColumnValue::Float64(v);
        let target = ColumnValue::Int64(v as i64);
        let gte_ok = evaluate_condition(&row, &gte("x", target.clone()));
        let lte_ok = evaluate_condition(&row, &lte("x", target.clone()));
        let eq_ok = evaluate_condition(&row, &eq("x", target));
        if gte_ok && lte_ok {
            assert!(eq_ok, "语义不自洽：v={} Gte&Lte 均成立但 Eq 不成立", v);
        }
    }
}

#[test]
fn eq_cross_type_negative_int_vs_float() {
    // 负数同值跨类型
    let row = ColumnValue::Int64(-42);
    let cond = eq("x", ColumnValue::Float64(-42.0));
    assert!(
        evaluate_condition(&row, &cond),
        "Int64(-42) 应等于 Float64(-42.0)"
    );
}

// ==================== 非数值类型 Eq 不受影响（严格相等保留）====================

#[test]
fn eq_string_strict_match_preserved() {
    assert!(evaluate_condition(
        &ColumnValue::String("abc".into()),
        &eq("x", ColumnValue::String("abc".into()))
    ));
    assert!(!evaluate_condition(
        &ColumnValue::String("abc".into()),
        &eq("x", ColumnValue::String("abd".into()))
    ));
}

#[test]
fn eq_bool_strict_match_preserved() {
    assert!(evaluate_condition(
        &ColumnValue::Bool(true),
        &eq("x", ColumnValue::Bool(true))
    ));
    assert!(!evaluate_condition(
        &ColumnValue::Bool(true),
        &eq("x", ColumnValue::Bool(false))
    ));
}

#[test]
fn eq_null_strict_match_preserved() {
    assert!(evaluate_condition(
        &ColumnValue::Null,
        &eq("x", ColumnValue::Null)
    ));
    assert!(!evaluate_condition(
        &ColumnValue::Null,
        &eq("x", ColumnValue::Int64(0))
    ));
}

// ==================== 跨类型不能误匹配（防过度宽松）====================

#[test]
fn eq_cross_type_different_values_must_not_match() {
    // Int64(5) 不应等于 Float64(6.0)
    assert!(!evaluate_condition(
        &ColumnValue::Int64(5),
        &eq("x", ColumnValue::Float64(6.0))
    ));
}

#[test]
fn eq_int_vs_string_must_not_match() {
    // 跨类别（数值 vs 字符串）不能因 as_f64 失败而误判：严格不等
    assert!(!evaluate_condition(
        &ColumnValue::Int64(5),
        &eq("x", ColumnValue::String("5".into()))
    ));
}

#[test]
fn gt_cross_type_works_as_baseline() {
    // Gt 跨类型本就走 as_f64，作为对照基线
    assert!(evaluate_condition(
        &ColumnValue::Int64(10),
        &gt("x", ColumnValue::Float64(5.0))
    ));
    assert!(!evaluate_condition(
        &ColumnValue::Int64(5),
        &gt("x", ColumnValue::Float64(5.0))
    ));
}
