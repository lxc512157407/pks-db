//! SortedFieldIndex 浮点边界测试（铁律 29 阶段 2 增补）
//!
//! 聚焦 NaN/Infinity 与 collect_equal_from 的 1e-10 容差边界。

use pks_db::storage::bitcask::region::SortedFieldIndex;

/// find_range 对 ±Infinity 边界应保持半开区间语义。
#[test]
fn find_range_with_infinite_bounds_preserves_half_open_semantics() {
    // Arrange
    let idx = SortedFieldIndex::from_entries(vec![
        (f64::NEG_INFINITY, 1),
        (-1.0, 2),
        (0.0, 3),
        (1.0, 4),
        (f64::INFINITY, 5),
    ]);

    // Act
    let all_finite_and_infinite = idx.find_range(f64::NEG_INFINITY, f64::INFINITY);
    let only_positive_infinity = idx.find_range(f64::INFINITY, f64::INFINITY + 1.0);

    // Assert — high 为 +Infinity 时按 [low, high) 排除 +Infinity 本身。
    assert_eq!(all_finite_and_infinite, vec![1, 2, 3, 4]);
    assert!(
        only_positive_infinity.is_empty(),
        "[+inf, +inf) 应为空，且不应 panic"
    );
}

/// find_exact 对 +Infinity 可精确命中，对 NaN 查询应安全返回空。
#[test]
fn find_exact_infinity_hits_and_nan_query_returns_empty() {
    // Arrange
    let mut idx = SortedFieldIndex::from_entries(vec![
        (0.0, 10),
        (1.0, 11),
        (f64::INFINITY, 12),
        (f64::NAN, 13),
    ]);

    // Act
    let inf_hit = idx.find_exact(f64::INFINITY);
    let nan_hit = idx.find_exact(f64::NAN);

    // Assert
    assert_eq!(inf_hit, vec![12]);
    assert!(nan_hit.is_empty(), "NaN != NaN，查询 NaN 应安全返回空");
}

/// find_exact 的相等判定使用 1e-10 严格小于容差。
#[test]
fn find_exact_tolerance_boundary_is_strictly_less_than_one_e_minus_ten() {
    // Arrange
    let base = 10.0;
    let within = base + 0.5e-10;
    let at_boundary = base + 1.0e-10;
    let mut idx = SortedFieldIndex::from_entries(vec![(base, 1), (within, 2), (at_boundary, 3)]);

    // Act
    let near_hit = idx.find_exact(base);
    let boundary_hit = idx.find_exact(at_boundary);

    // Assert
    assert_eq!(
        near_hit,
        vec![1, 2],
        "差值小于 1e-10 的连续项应被视为相等"
    );
    assert_eq!(
        boundary_hit,
        vec![3],
        "差值等于阈值的项不应被前一个查询吞并"
    );
}

/// from_entries 不排序，调用方必须传入有序 entries；本测试固定当前语义避免误判。
#[test]
fn from_entries_preserves_unsorted_input_without_normalizing_order() {
    // Arrange
    let entries = vec![(2.0, 20), (1.0, 10), (3.0, 30)];

    // Act
    let idx = SortedFieldIndex::from_entries(entries);

    // Assert
    assert_eq!(idx.entries, vec![(2.0, 20), (1.0, 10), (3.0, 30)]);
}
