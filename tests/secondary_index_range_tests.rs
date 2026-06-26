//! secondary_index::range 覆盖率驱动集成测试
//!
//! 覆盖目标：RangeIndex（BTreeMap 范围索引）+ OrderedFloat（NaN 安全排序包装）。
//! 维度：正常路径 / 边界值 / 错误路径（空索引、不存在字段）/ 删除清理 / NaN 语义 / proptest 不变量。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + 命名规范）。

use pks_db::storage::secondary_index::RecordPtr;
use pks_db::storage::secondary_index::{OrderedFloat, RangeIndex};
use proptest::prelude::*;

/// 构造 region_id(高16位) + offset(低48位) 的记录指针
fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

// ════════════════════════════════════════════════════════════════
// OrderedFloat — NaN 安全排序语义
// ════════════════════════════════════════════════════════════════

/// NaN 与 NaN 相等（自反性），区别于 IEEE 754 原生语义
#[test]
fn ordered_float_nan_equals_nan_reflexive() {
    let a = OrderedFloat(f64::NAN);
    let b = OrderedFloat(f64::NAN);

    assert_eq!(a, b, "NaN == NaN 必须为 true（OrderedFloat 自反性）");
}

/// NaN 不等于任何正常值
#[test]
fn ordered_float_nan_not_equal_normal() {
    let nan = OrderedFloat(f64::NAN);
    let normal = OrderedFloat(3.14);

    assert_ne!(nan, normal, "NaN != 正常值");
    assert_ne!(normal, nan, "正常值 != NaN（对称性）");
}

/// 两个相同正常值相等
#[test]
fn ordered_float_normal_values_equal() {
    assert_eq!(OrderedFloat(2.0), OrderedFloat(2.0));
    assert_ne!(OrderedFloat(2.0), OrderedFloat(3.0));
}

/// NaN 排在所有正常值之前（Ord 实现：NaN → Less）
#[test]
fn ordered_float_nan_sorts_smallest() {
    let nan = OrderedFloat(f64::NAN);
    let small = OrderedFloat(f64::MIN);
    let big = OrderedFloat(f64::MAX);

    assert!(nan < small, "NaN < f64::MIN");
    assert!(nan < big, "NaN < f64::MAX");
    assert!(small > nan, "f64::MIN > NaN");
}

/// Ord::cmp 对 NaN vs NaN 返回 Equal
#[test]
fn ordered_float_nan_cmp_nan_is_equal() {
    use std::cmp::Ordering;
    let a = OrderedFloat(f64::NAN);
    let b = OrderedFloat(f64::NAN);

    assert_eq!(a.cmp(&b), Ordering::Equal, "NaN cmp NaN = Equal");
}

/// 正常值的 Ord 排序与 f64 一致
#[test]
fn ordered_float_normal_cmp_matches_f64() {
    use std::cmp::Ordering;
    assert_eq!(OrderedFloat(1.0).cmp(&OrderedFloat(2.0)), Ordering::Less);
    assert_eq!(OrderedFloat(5.0).cmp(&OrderedFloat(5.0)), Ordering::Equal);
    assert_eq!(
        OrderedFloat(10.0).cmp(&OrderedFloat(3.0)),
        Ordering::Greater
    );
}

/// partial_cmp 委托给 cmp，始终返回 Some
#[test]
fn ordered_float_partial_cmp_always_some() {
    assert_eq!(
        OrderedFloat(1.0).partial_cmp(&OrderedFloat(2.0)),
        Some(std::cmp::Ordering::Less)
    );
    // 即使是 NaN，partial_cmp 也返回 Some（委托给 Ord::cmp）
    assert_eq!(
        OrderedFloat(f64::NAN).partial_cmp(&OrderedFloat(1.0)),
        Some(std::cmp::Ordering::Less)
    );
}

/// 负无穷与正无穷排序正确
#[test]
fn ordered_float_infinities_order_correctly() {
    let neg = OrderedFloat(f64::NEG_INFINITY);
    let pos = OrderedFloat(f64::INFINITY);
    let mid = OrderedFloat(0.0);

    assert!(neg < mid);
    assert!(mid < pos);
    assert!(neg < pos);
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — 构造与基础
// ════════════════════════════════════════════════════════════════

/// new() 产生空索引，任何查询返回空
#[test]
fn range_index_new_is_empty() {
    let idx = RangeIndex::new();

    assert!(idx.lookup_range("x", 0.0, 100.0).is_empty());
}

/// default() 等价于 new()
#[test]
fn range_index_default_equals_new() {
    let a = RangeIndex::new();
    let b = RangeIndex::default();

    assert_eq!(a.total_entries(), b.total_entries());
    assert_eq!(a.total_entries(), 0, "default 后应为 0 条目");
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — lookup_range（闭区间 [low, high]）
// ════════════════════════════════════════════════════════════════

/// 闭区间边界：恰好等于 low/high 的记录也被返回
#[test]
fn range_index_lookup_range_inclusive_boundaries() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 18.0, make_ptr(0, 10));
    idx.insert("age", 25.0, make_ptr(0, 20));
    idx.insert("age", 65.0, make_ptr(0, 30));

    // 查 [18, 65] 应包含边界值 18 和 65
    let result = idx.lookup_range("age", 18.0, 65.0);

    assert_eq!(result.len(), 3, "闭区间 [18,65] 应返回 3 条（含边界）");
    assert!(result.contains(&make_ptr(0, 10)), "应包含 age=18");
    assert!(result.contains(&make_ptr(0, 20)), "应包含 age=25");
    assert!(result.contains(&make_ptr(0, 30)), "应包含 age=65");
}

/// 不存在的字段查询返回空 vec（提前返回分支）
#[test]
fn range_index_lookup_range_nonexistent_field_empty() {
    let idx = RangeIndex::new();

    let result = idx.lookup_range("ghost", f64::MIN, f64::MAX);
    assert!(result.is_empty(), "不存在字段应返回空");
}

/// 范围内无匹配记录时返回空
#[test]
fn range_index_lookup_range_no_match_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 50.0, make_ptr(0, 1));

    let result = idx.lookup_range("age", 100.0, 200.0);
    assert!(result.is_empty(), "[100,200] 无匹配应返回空");
}

/// 结果按 sort_key 升序返回（BTreeMap 遍历顺序）
#[test]
fn range_index_lookup_range_returns_sorted_order() {
    let mut idx = RangeIndex::new();
    // 乱序插入
    idx.insert("v", 30.0, make_ptr(0, 30));
    idx.insert("v", 10.0, make_ptr(0, 10));
    idx.insert("v", 20.0, make_ptr(0, 20));

    let result = idx.lookup_range("v", 0.0, 100.0);
    assert_eq!(result.len(), 3);
    // BTreeMap 按键升序遍历 → offset 也应升序
    assert_eq!(result[0], make_ptr(0, 10));
    assert_eq!(result[1], make_ptr(0, 20));
    assert_eq!(result[2], make_ptr(0, 30));
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — lookup_gt / lookup_gte（> / >=）
// ════════════════════════════════════════════════════════════════

/// lookup_gt 排除恰好等于 value 的记录（严格大于）
#[test]
fn range_index_lookup_gt_excludes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 80.0, make_ptr(0, 1));
    idx.insert("score", 90.0, make_ptr(0, 2));
    idx.insert("score", 90.0, make_ptr(0, 3));

    // gt(90) 不应包含任何 == 90 的记录
    let result = idx.lookup_gt("score", 90.0);
    assert!(result.is_empty(), "gt(90) 应排除所有 ==90 的记录");
}

/// lookup_gt 正常返回大于 value 的记录
#[test]
fn range_index_lookup_gt_returns_greater() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 70.0, make_ptr(0, 1));
    idx.insert("score", 85.0, make_ptr(0, 2));
    idx.insert("score", 95.0, make_ptr(0, 3));

    let result = idx.lookup_gt("score", 80.0);
    assert_eq!(result.len(), 2, "gt(80) 应返回 85 和 95");
    assert!(result.contains(&make_ptr(0, 2)));
    assert!(result.contains(&make_ptr(0, 3)));
}

/// lookup_gt 不存在字段返回空
#[test]
fn range_index_lookup_gt_nonexistent_field_empty() {
    let idx = RangeIndex::new();
    assert!(idx.lookup_gt("missing", 0.0).is_empty());
}

/// lookup_gte 包含恰好等于 value 的记录
#[test]
fn range_index_lookup_gte_includes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 80.0, make_ptr(0, 1));
    idx.insert("score", 90.0, make_ptr(0, 2));
    idx.insert("score", 100.0, make_ptr(0, 3));

    let result = idx.lookup_gte("score", 90.0);
    assert_eq!(result.len(), 2, "gte(90) 应返回 90 和 100");
    assert!(result.contains(&make_ptr(0, 2)));
    assert!(result.contains(&make_ptr(0, 3)));
}

/// lookup_gte 不存在字段返回空
#[test]
fn range_index_lookup_gte_nonexistent_field_empty() {
    let idx = RangeIndex::new();
    assert!(idx.lookup_gte("missing", 0.0).is_empty());
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — lookup_lt / lookup_lte（< / <=）
// ════════════════════════════════════════════════════════════════

/// lookup_lt 排除恰好等于 value 的记录（严格小于）
#[test]
fn range_index_lookup_lt_excludes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("price", 10.0, make_ptr(0, 1));
    idx.insert("price", 20.0, make_ptr(0, 2));

    let result = idx.lookup_lt("price", 20.0);
    assert_eq!(result.len(), 1, "lt(20) 应排除 ==20");
    assert_eq!(result[0], make_ptr(0, 1));
}

/// lookup_lt 正常返回小于 value 的记录
#[test]
fn range_index_lookup_lt_returns_less() {
    let mut idx = RangeIndex::new();
    idx.insert("price", 5.0, make_ptr(0, 1));
    idx.insert("price", 15.0, make_ptr(0, 2));
    idx.insert("price", 25.0, make_ptr(0, 3));

    let result = idx.lookup_lt("price", 20.0);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&make_ptr(0, 1)));
    assert!(result.contains(&make_ptr(0, 2)));
}

/// lookup_lt 不存在字段返回空
#[test]
fn range_index_lookup_lt_nonexistent_field_empty() {
    let idx = RangeIndex::new();
    assert!(idx.lookup_lt("missing", 100.0).is_empty());
}

/// lookup_lte 包含恰好等于 value 的记录
#[test]
fn range_index_lookup_lte_includes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("price", 10.0, make_ptr(0, 1));
    idx.insert("price", 20.0, make_ptr(0, 2));
    idx.insert("price", 30.0, make_ptr(0, 3));

    let result = idx.lookup_lte("price", 20.0);
    assert_eq!(result.len(), 2, "lte(20) 应包含 ==20");
    assert!(result.contains(&make_ptr(0, 1)));
    assert!(result.contains(&make_ptr(0, 2)));
}

/// lookup_lte 不存在字段返回空
#[test]
fn range_index_lookup_lte_nonexistent_field_empty() {
    let idx = RangeIndex::new();
    assert!(idx.lookup_lte("missing", 100.0).is_empty());
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — 重复键与多字段
// ════════════════════════════════════════════════════════════════

/// 相同 sort_key 的多个 record_ptr 累积到同一 Vec
#[test]
fn range_index_duplicate_key_accumulates_ptrs() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(0, 2));
    idx.insert("age", 30.0, make_ptr(1, 5));

    let result = idx.lookup_range("age", 30.0, 30.0);
    assert_eq!(result.len(), 3, "同一 sort_key 下应累积 3 个 ptr");
    assert!(result.contains(&make_ptr(0, 1)));
    assert!(result.contains(&make_ptr(0, 2)));
    assert!(result.contains(&make_ptr(1, 5)));
}

/// 多个字段互相独立
#[test]
fn range_index_multiple_fields_independent() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));
    idx.insert("score", 90.0, make_ptr(0, 2));

    assert_eq!(idx.lookup_range("age", 0.0, 100.0).len(), 1);
    assert_eq!(idx.lookup_range("score", 0.0, 100.0).len(), 1);
    assert_eq!(idx.total_entries(), 2);
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — remove_ptr（精确删除 + 空键/空字段清理）
// ════════════════════════════════════════════════════════════════

/// remove_ptr 删除指定记录指针，其余保留
#[test]
fn range_index_remove_ptr_deletes_specific_record() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(0, 2));
    idx.insert("age", 40.0, make_ptr(0, 3));

    idx.remove_ptr(make_ptr(0, 2));

    let result = idx.lookup_range("age", 0.0, 100.0);
    assert_eq!(result.len(), 2, "删除 1 条后应剩 2 条");
    assert!(!result.contains(&make_ptr(0, 2)), "被删 ptr 不应出现");
    assert!(result.contains(&make_ptr(0, 1)));
    assert!(result.contains(&make_ptr(0, 3)));
}

/// remove_ptr 在重复键中只删匹配的那一个 ptr
#[test]
fn range_index_remove_ptr_from_duplicate_key() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(0, 2));
    idx.insert("age", 30.0, make_ptr(0, 3));

    idx.remove_ptr(make_ptr(0, 2));

    let result = idx.lookup_range("age", 30.0, 30.0);
    assert_eq!(result.len(), 2, "重复键中删 1 个应剩 2 个");
    assert!(!result.contains(&make_ptr(0, 2)));
}

/// remove_ptr 删除某 sort_key 下全部 ptr 后，该键被清理（不再占位）
#[test]
fn range_index_remove_ptr_cleans_empty_sort_key() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(0, 2));

    idx.remove_ptr(make_ptr(0, 1));

    // age=20 的键应被清理，只剩 age=30
    let result = idx.lookup_range("age", 20.0, 20.0);
    assert!(result.is_empty(), "age=20 键清空后应无结果");
    assert_eq!(idx.lookup_range("age", 0.0, 100.0).len(), 1);
}

/// remove_ptr 删除某字段全部记录后，该字段被清理（total_entries 归零）
#[test]
fn range_index_remove_ptr_cleans_empty_field() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, make_ptr(0, 1));
    idx.insert("score", 90.0, make_ptr(0, 2));

    idx.remove_ptr(make_ptr(0, 1));

    assert_eq!(idx.total_entries(), 1, "删除后剩 1 条");
    assert!(
        idx.lookup_range("age", 0.0, 100.0).is_empty(),
        "age 字段应被清理"
    );
    assert_eq!(idx.lookup_range("score", 0.0, 100.0).len(), 1, "score 保留");
}

/// remove_ptr 删除不存在的 ptr 是 no-op
#[test]
fn range_index_remove_ptr_absent_is_noop() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));

    idx.remove_ptr(make_ptr(9, 999));

    assert_eq!(
        idx.lookup_range("age", 0.0, 100.0).len(),
        1,
        "删除不存在的 ptr 不影响数据"
    );
}

/// remove_ptr 跨字段删除（一个 ptr 只可能在唯一字段，但函数遍历所有字段）
#[test]
fn range_index_remove_ptr_across_fields() {
    let mut idx = RangeIndex::new();
    idx.insert("a", 1.0, make_ptr(0, 1));
    idx.insert("b", 2.0, make_ptr(0, 2));
    idx.insert("c", 3.0, make_ptr(0, 3));

    idx.remove_ptr(make_ptr(0, 2));

    assert_eq!(idx.total_entries(), 2);
    assert_eq!(
        idx.lookup_range("b", 0.0, 100.0).len(),
        0,
        "b 字段 ptr 已删"
    );
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — remove_region（按 region 批量删除）
// ════════════════════════════════════════════════════════════════

/// remove_region 删除指定 region 的所有 ptr，保留其他 region
#[test]
fn range_index_remove_region_keeps_other_regions() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, make_ptr(0, 100));
    idx.insert("age", 30.0, make_ptr(1, 50));
    idx.insert("age", 35.0, make_ptr(0, 200));

    idx.remove_region(0);

    let result = idx.lookup_range("age", 0.0, 100.0);
    assert_eq!(result.len(), 1, "region 0 删除后只剩 region 1");
    assert_eq!(result[0], make_ptr(1, 50));
}

/// remove_region 在重复键中只删匹配 region 的 ptr
#[test]
fn range_index_remove_region_from_duplicate_key() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(1, 2));
    idx.insert("age", 30.0, make_ptr(0, 3));

    idx.remove_region(0);

    let result = idx.lookup_range("age", 30.0, 30.0);
    assert_eq!(result.len(), 1, "重复键中删 region 0 后应剩 1 个");
    assert_eq!(result[0], make_ptr(1, 2));
}

/// remove_region 删除不存在的 region 是 no-op
#[test]
fn range_index_remove_region_absent_is_noop() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 30.0, make_ptr(0, 1));

    idx.remove_region(5);

    assert_eq!(
        idx.lookup_range("age", 0.0, 100.0).len(),
        1,
        "不存在的 region 删除无影响"
    );
}

/// remove_region 清空某字段后应与 remove_ptr 一致地移除空字段（self.index.retain）。
///
/// 回归点：原 remove_region 漏掉 `self.index.retain`，导致空字段残留、has_field 返回
/// 过期 true，与 remove_ptr 行为不一致（同一缺陷亦存在于 EqualityIndex::remove_region）。
#[test]
fn range_index_remove_region_cleans_emptied_field_like_remove_ptr() {
    // Arrange — "age" 仅含 region 0 的记录
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, make_ptr(0, 1));
    idx.insert("age", 30.0, make_ptr(0, 2));

    // Act — 删除唯一存在的 region 0，"age" 被完全清空
    idx.remove_region(0);

    // Assert — 空字段应被移除，与 remove_ptr 一致
    assert!(!idx.has_field("age"), "清空后的字段不应再被 has_field 报告");
    assert!(idx.fields().is_empty());
    assert_eq!(idx.total_entries(), 0);
    assert!(idx.lookup_range("age", 0.0, 100.0).is_empty());
}

// ════════════════════════════════════════════════════════════════
// RangeIndex — NaN 插入语义
// ════════════════════════════════════════════════════════════════

/// NaN 排序为绝对最小（低于 NEG_INFINITY），故被 [NEG_INFINITY, INFINITY] 排除。
///
/// OrderedFloat(NaN).cmp(NEG_INFINITY) = Less → NaN 落在闭区间下界之外。
/// 这是源码一致行为：NaN 是全序中的最小元，任何以有限值/负无穷为下界的闭区间都不含 NaN。
#[test]
fn range_index_nan_excluded_when_lower_bound_is_neg_infinity() {
    let mut idx = RangeIndex::new();
    idx.insert("v", 100.0, make_ptr(0, 100));
    idx.insert("v", f64::NAN, make_ptr(0, 0));
    idx.insert("v", -100.0, make_ptr(0, 200));

    // [NEG_INFINITY, INFINITY] 不含 NaN（NaN < NEG_INFINITY）
    let result = idx.lookup_range("v", f64::NEG_INFINITY, f64::INFINITY);
    assert_eq!(result.len(), 2, "NaN 排在 NEG_INFINITY 之下，被排除");
    assert!(!result.contains(&make_ptr(0, 0)), "NaN 不应出现");
    // 非 NaN 值按升序：-100, 100
    assert_eq!(result[0], make_ptr(0, 200));
    assert_eq!(result[1], make_ptr(0, 100));
}

/// NaN 仅能通过「下界无界」的查询到达（lookup_lt / 以 NaN 为下界）。
#[test]
fn range_index_nan_reachable_via_unbounded_below_query() {
    let mut idx = RangeIndex::new();
    idx.insert("v", 100.0, make_ptr(0, 100));
    idx.insert("v", f64::NAN, make_ptr(0, 0));
    idx.insert("v", -100.0, make_ptr(0, 200));

    // lookup_lt(INFINITY) → range(..INF)，下界无界，包含所有 < INF 的键（含 NaN）
    let result = idx.lookup_lt("v", f64::INFINITY);
    assert_eq!(result.len(), 3, "下界无界时 NaN 可达");
    // 升序：NaN, -100, 100
    assert_eq!(result[0], make_ptr(0, 0), "NaN 排第一");
    assert_eq!(result[1], make_ptr(0, 200));
    assert_eq!(result[2], make_ptr(0, 100));

    // 以 NaN 为下界的闭区间也包含 NaN（NaN >= NaN 成立）
    let result2 = idx.lookup_range("v", f64::NAN, f64::INFINITY);
    assert_eq!(result2.len(), 3, "[NaN, INFINITY] 含 NaN 自身");
}

/// lookup_lt 以 NaN 为下界时包含 NaN 记录（NaN 是最小值，lt(INF) 包含它）
#[test]
fn range_index_nan_included_in_lt_positive() {
    let mut idx = RangeIndex::new();
    idx.insert("v", f64::NAN, make_ptr(0, 0));
    idx.insert("v", 50.0, make_ptr(0, 1));

    // NaN < 100，所以 lt(100) 包含 NaN
    let result = idx.lookup_lt("v", 100.0);
    assert_eq!(result.len(), 2, "NaN 和 50 都 < 100");
}

// ════════════════════════════════════════════════════════════════
// proptest — 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：lookup_range(low, high) 恰好返回所有 sort_key ∈ [low, high] 的记录
#[test]
fn proptest_range_query_exact_inclusive() {
    proptest!(|(vals in proptest::collection::vec(-1000.0f64..1000.0, 0..200))| {
        let mut idx = RangeIndex::new();
        for (i, v) in vals.iter().enumerate() {
            idx.insert("f", *v, make_ptr(0, i as u64));
        }

        let low = 200.0;
        let high = 800.0;
        let result = idx.lookup_range("f", low, high);

        // 精确不变量：返回数 == vals 中落在 [low, high] 的数量
        let expected = vals.iter().filter(|v| **v >= low && **v <= high).count();
        prop_assert_eq!(result.len(), expected);

        // 每个返回的 ptr 对应的 sort_key 必须在 [low, high] 内
        for &ptr in &result {
            let i = (ptr & 0xFFFF_FFFF_FFFF) as usize;
            prop_assert!(vals[i] >= low && vals[i] <= high, "越界值");
        }
    });
}

/// 不变量：lookup_gt(x) 恰好返回所有 sort_key > x 的记录
#[test]
fn proptest_gt_query_exact_strict() {
    proptest!(|(vals in proptest::collection::vec(-500.0f64..500.0, 0..150))| {
        let mut idx = RangeIndex::new();
        for (i, v) in vals.iter().enumerate() {
            idx.insert("f", *v, make_ptr(0, i as u64));
        }

        let threshold = 100.0;
        let result = idx.lookup_gt("f", threshold);

        let expected = vals.iter().filter(|v| **v > threshold).count();
        prop_assert_eq!(result.len(), expected);
    });
}

/// 不变量：lookup_gte(x) = lookup_gt(x) + 等于 x 的记录数
#[test]
fn proptest_gte_equals_gt_plus_equal() {
    proptest!(|(vals in proptest::collection::vec(0.0f64..100.0, 0..150), pivot in 0.0f64..100.0)| {
        let mut idx = RangeIndex::new();
        for (i, v) in vals.iter().enumerate() {
            idx.insert("f", *v, make_ptr(0, i as u64));
        }

        let gte = idx.lookup_gte("f", pivot).len();
        let gt = idx.lookup_gt("f", pivot).len();
        let eq_count = vals.iter().filter(|v| **v == pivot).count();

        // gte = gt + 等于 pivot 的数量
        prop_assert_eq!(gte, gt + eq_count);
    });
}

/// 不变量：lookup_lte(x) = lookup_lt(x) + 等于 x 的记录数
#[test]
fn proptest_lte_equals_lt_plus_equal() {
    proptest!(|(vals in proptest::collection::vec(0.0f64..100.0, 0..150), pivot in 0.0f64..100.0)| {
        let mut idx = RangeIndex::new();
        for (i, v) in vals.iter().enumerate() {
            idx.insert("f", *v, make_ptr(0, i as u64));
        }

        let lte = idx.lookup_lte("f", pivot).len();
        let lt = idx.lookup_lt("f", pivot).len();
        let eq_count = vals.iter().filter(|v| **v == pivot).count();

        prop_assert_eq!(lte, lt + eq_count);
    });
}

/// 不变量：remove_ptr 后查询结果恰好减少 1（若该 ptr 存在）
#[test]
fn proptest_remove_ptr_decrements_count() {
    proptest!(|(vals in proptest::collection::vec(0.0f64..100.0, 1..100), victim_idx in 0usize..100)| {
        let mut idx = RangeIndex::new();
        for (i, v) in vals.iter().enumerate() {
            idx.insert("f", *v, make_ptr(0, i as u64));
        }

        let before = idx.lookup_range("f", 0.0, 100.0).len();
        let victim = make_ptr(0, (victim_idx % vals.len()) as u64);

        idx.remove_ptr(victim);

        let after = idx.lookup_range("f", 0.0, 100.0).len();
        // 恰好减少 1（victim 一定存在，因为 idx ∈ vals 范围）
        prop_assert_eq!(after, before - 1);
        prop_assert!(!idx.lookup_range("f", 0.0, 100.0).contains(&victim));
    });
}

/// 不变量：remove_region 后只保留非该 region 的记录
#[test]
fn proptest_remove_region_keeps_others() {
    proptest!(|(entries in proptest::collection::vec((0u16..4, 0.0f64..100.0), 1..150), target_region in 0u16..4)| {
        let mut idx = RangeIndex::new();
        for (i, (rid, v)) in entries.iter().enumerate() {
            idx.insert("f", *v, make_ptr(*rid, i as u64));
        }

        idx.remove_region(target_region);

        let result = idx.lookup_range("f", 0.0, 100.0);
        // 不变量：结果中不含任何 target_region 的 ptr
        for &ptr in &result {
            prop_assert_ne!((ptr >> 48) as u16, target_region, "残留目标 region 记录");
        }
        // 数量 == 非 target_region 的原始条目数
        let expected = entries.iter().filter(|(r, _)| *r != target_region).count();
        prop_assert_eq!(result.len(), expected);
    });
}
