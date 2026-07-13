//! filter_optimizer::conditions FilterCondition::numeric_range 集成测试（铁律 16/17/29）。
//!
//! 覆盖 numeric_range 的 i64 + f64 双路径 + 4 个边界 helper（lower_exclusive/inclusive、
//! upper_exclusive/inclusive）+ 非有限浮点守卫。既有 filter_optimizer_tests.rs 缺 Lte 全部、
//! Gt/Lt 的 f64 分支、非有限值（agent 交叉验证确认）。
//!
//! public API → tests/ 集成测试（铁律 16）。

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::filter_optimizer::FilterCondition;

// ===== i64 路径 =====

/// Gt{Int64(5)} → (6, MAX)：开下界 +1。
#[test]
fn gt_i64_lower_exclusive_plus_one() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Int64(5),
    };

    assert_eq!(cond.numeric_range(), Some((6, i64::MAX)));
}

/// Gte{Int64(5)} → (5, MAX)：闭下界不偏移。
#[test]
fn gte_i64_lower_inclusive_no_shift() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Int64(5),
    };

    assert_eq!(cond.numeric_range(), Some((5, i64::MAX)));
}

/// Lt{Int64(10)} → (MIN, 9)：开上界 -1。
#[test]
fn lt_i64_upper_exclusive_minus_one() {
    let cond = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Int64(10),
    };

    assert_eq!(cond.numeric_range(), Some((i64::MIN, 9)));
}

/// Lte{Int64(10)} → (MIN, 10)：闭上界不偏移（既有测试遗漏）。
#[test]
fn lte_i64_upper_inclusive_no_shift() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Int64(10),
    };

    assert_eq!(cond.numeric_range(), Some((i64::MIN, 10)));
}

/// Between{Int64(5),Int64(10)} → (5, 10)：两端闭。
#[test]
fn between_i64_inclusive_both_ends() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(5),
        high: ColumnValue::Int64(10),
    };

    assert_eq!(cond.numeric_range(), Some((5, 10)));
}

// ===== f64 路径（既有测试遗漏）=====

/// Gt{Float64(5.5)} → (6, MAX)：floor(5.5)+1 = 6。
#[test]
fn gt_f64_uses_floor_plus_one() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Float64(5.5),
    };

    assert_eq!(cond.numeric_range(), Some((6, i64::MAX)));
}

/// Gte{Float64(5.5)} → (6, MAX)：ceil(5.5) = 6。
#[test]
fn gte_f64_uses_ceil() {
    let cond = FilterCondition::Gte {
        field: "x".into(),
        value: ColumnValue::Float64(5.5),
    };

    assert_eq!(cond.numeric_range(), Some((6, i64::MAX)));
}

/// Lt{Float64(10.5)} → (MIN, 10)：ceil(10.5)-1 = 10。
#[test]
fn lt_f64_uses_ceil_minus_one() {
    let cond = FilterCondition::Lt {
        field: "x".into(),
        value: ColumnValue::Float64(10.5),
    };

    assert_eq!(cond.numeric_range(), Some((i64::MIN, 10)));
}

/// Lte{Float64(10.5)} → (MIN, 10)：floor(10.5) = 10（既有测试遗漏 Lte f64）。
#[test]
fn lte_f64_uses_floor() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Float64(10.5),
    };

    assert_eq!(cond.numeric_range(), Some((i64::MIN, 10)));
}

// ===== 非有限浮点守卫（既有测试遗漏）=====

/// 非有限 f64（INFINITY）返回 None。
#[test]
fn infinity_f64_returns_none() {
    let cond = FilterCondition::Gt {
        field: "x".into(),
        value: ColumnValue::Float64(f64::INFINITY),
    };

    assert_eq!(cond.numeric_range(), None, "INFINITY 应返回 None");
}

/// NaN 返回 None。
#[test]
fn nan_f64_returns_none() {
    let cond = FilterCondition::Lte {
        field: "x".into(),
        value: ColumnValue::Float64(f64::NAN),
    };

    assert_eq!(cond.numeric_range(), None, "NAN 应返回 None");
}

// ===== 非范围条件返回 None =====

/// Eq 不是范围条件，返回 None。
#[test]
fn eq_returns_none() {
    let cond = FilterCondition::Eq {
        field: "x".into(),
        value: ColumnValue::Int64(5),
    };

    assert_eq!(cond.numeric_range(), None);
}

/// Contains 不是范围条件，返回 None。
#[test]
fn contains_returns_none() {
    let cond = FilterCondition::Contains {
        field: "x".into(),
        pattern: "abc".into(),
    };

    assert_eq!(cond.numeric_range(), None);
}

/// Between 的 low > high 时返回 None（range.0 <= range.1 不成立）。
#[test]
fn between_inverted_returns_none() {
    let cond = FilterCondition::Between {
        field: "x".into(),
        low: ColumnValue::Int64(10),
        high: ColumnValue::Int64(5),
    };

    assert_eq!(cond.numeric_range(), None, "low>high 应返回 None");
}
