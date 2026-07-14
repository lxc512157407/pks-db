//! storage::region::zone_map ZoneMapCondition 测试（铁律 16/17/29）。
//!
//! 覆盖 `ZoneMapCondition::might_match` 的全部 6 变体（Gt/Gte/Lt/Lte/Between/Eq）
//! + compare_values 的字符串比较分支 + 不兼容类型保守行为。
//!
//! 背景：既有 storage_region_storage_tests.rs 仅断言 Eq/Between 分支，Gte/Lt/Lte
//! 与字符串比较分支零覆盖（覆盖率 0% 部分假象）。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：区间端点/不兼容类型）。

use pks_db::storage::region::ZoneMapCondition;
use serde_json::json;

// ===== Gt / Gte =====

/// Gt(v)：仅当 max > v 时区间内才可能有值大于 v（可匹配）。
#[test]
fn gt_matches_when_max_above_value() {
    // Arrange — 区间 [0,10]，条件 > 5
    let cond = ZoneMapCondition::Gt(json!(5));

    // Act / Assert
    assert!(
        cond.might_match(&json!(0), &json!(10)),
        "max=10 > 5 应可能匹配"
    );
    assert!(
        !cond.might_match(&json!(0), &json!(5)),
        "max=5 不大于 5 应排除"
    );
    assert!(!cond.might_match(&json!(0), &json!(3)), "max=3 < 5 应排除");
}

/// Gte(v)：max >= v 即可匹配（闭区间下界）。
#[test]
fn gte_inclusive_at_boundary() {
    // Arrange
    let cond = ZoneMapCondition::Gte(json!(5));

    // Act / Assert
    assert!(
        cond.might_match(&json!(0), &json!(5)),
        "max=5 >= 5 应匹配（边界）"
    );
    assert!(
        cond.might_match(&json!(0), &json!(10)),
        "max=10 >= 5 应匹配"
    );
    assert!(!cond.might_match(&json!(0), &json!(4)), "max=4 < 5 应排除");
}

// ===== Lt / Lte =====

/// Lt(v)：仅当 min < v 时区间内才可能有值小于 v。
#[test]
fn lt_matches_when_min_below_value() {
    // Arrange — 区间 [0,10]，条件 < 5
    let cond = ZoneMapCondition::Lt(json!(5));

    // Act / Assert
    assert!(
        cond.might_match(&json!(0), &json!(10)),
        "min=0 < 5 应可能匹配"
    );
    assert!(
        !cond.might_match(&json!(5), &json!(10)),
        "min=5 不小于 5 应排除"
    );
    assert!(!cond.might_match(&json!(6), &json!(10)), "min=6 > 5 应排除");
}

/// Lte(v)：min <= v 即可匹配（闭区间上界）。
#[test]
fn lte_inclusive_at_boundary() {
    // Arrange
    let cond = ZoneMapCondition::Lte(json!(5));

    // Act / Assert
    assert!(
        cond.might_match(&json!(5), &json!(10)),
        "min=5 <= 5 应匹配（边界）"
    );
    assert!(cond.might_match(&json!(0), &json!(10)), "min=0 <= 5 应匹配");
    assert!(!cond.might_match(&json!(6), &json!(10)), "min=6 > 5 应排除");
}

// ===== Between =====

/// Between(lo,hi)：区间 [min,max] 与 [lo,hi] 重叠即可能匹配。
#[test]
fn between_matches_overlapping_ranges() {
    // Arrange — 数据 [0,10]，查询 [5,15]（重叠）
    let cond = ZoneMapCondition::Between(json!(5), json!(15));

    // Act / Assert
    assert!(cond.might_match(&json!(0), &json!(10)), "重叠区间应匹配");
    assert!(cond.might_match(&json!(5), &json!(10)), "端点接触应匹配");
}

/// Between 对不相交区间返回 false。
#[test]
fn between_excludes_disjoint_ranges() {
    // Arrange — 数据 [0,3]，查询 [5,10]（不相交）
    let cond = ZoneMapCondition::Between(json!(5), json!(10));

    // Act / Assert
    assert!(!cond.might_match(&json!(0), &json!(3)), "不相交区间应排除");
}

// ===== Eq =====

/// Eq(v)：v 落在 [min,max] 内即可能匹配。
#[test]
fn eq_matches_when_value_in_range() {
    // Arrange
    let cond = ZoneMapCondition::Eq(json!(5));

    // Act / Assert
    assert!(
        cond.might_match(&json!(0), &json!(10)),
        "5 在 [0,10] 内应匹配"
    );
    assert!(
        cond.might_match(&json!(5), &json!(5)),
        "5 在 [5,5] 内应匹配"
    );
}

/// Eq 对区间外的值返回 false。
#[test]
fn eq_excludes_when_value_out_of_range() {
    // Arrange
    let cond = ZoneMapCondition::Eq(json!(50));

    // Act / Assert
    assert!(
        !cond.might_match(&json!(0), &json!(10)),
        "50 不在 [0,10] 应排除"
    );
}

// ===== 字符串比较分支（compare_values 的 String 分支，此前零覆盖）=====

/// 字符串 Eq：值落在字典序区间内即匹配。
#[test]
fn string_eq_matches_within_lexicographic_range() {
    // Arrange — 数据 ["apple","zebra"]，查询 "mango"
    let cond = ZoneMapCondition::Eq(json!("mango"));

    // Act / Assert
    assert!(
        cond.might_match(&json!("apple"), &json!("zebra")),
        "mango 在 [apple,zebra] 字典序内应匹配"
    );
    assert!(
        !cond.might_match(&json!("apple"), &json!("banana")),
        "mango 不在 [apple,banana] 内应排除"
    );
}

/// 字符串 Gt：max 字典序大于 v 即可能匹配。
#[test]
fn string_gt_uses_lexicographic_order() {
    // Arrange
    let cond = ZoneMapCondition::Gt(json!("mango"));

    // Act / Assert
    assert!(
        cond.might_match(&json!("apple"), &json!("zebra")),
        "zebra > mango（字典序）应匹配"
    );
    assert!(
        !cond.might_match(&json!("apple"), &json!("banana")),
        "banana < mango 应排除"
    );
}

// ===== 不兼容类型（compare_values 返回 Equal，保守不裁剪）=====

/// 区间为数字、条件为字符串：compare 返回 Equal，Eq/Between 保守认为可能匹配。
#[test]
fn incompatible_types_eq_returns_true_cannot_prune() {
    // Arrange — 数字区间 [0,10]，字符串条件 "x"
    let cond = ZoneMapCondition::Eq(json!("x"));

    // Act / Assert — Number vs String 不可比较，Equal 同时满足 !=Greater 与 !=Less → 保守 true
    assert!(
        cond.might_match(&json!(0), &json!(10)),
        "不兼容类型应保守不裁剪（返回 true）"
    );
}
