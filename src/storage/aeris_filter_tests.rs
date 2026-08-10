//! AerisFilter 覆盖率驱动测试
//!
//! 覆盖 src/storage/aeris_filter.rs 全部公开 API 和关键分支：
//! - new / default / build / query_range / query_point / add_block / num_blocks
//! - B119 长度校验 panic / B120 内部一致性防御
//! - train 分支：0块/1块/>=2块/含空段（ks==ke）
//! - query_range 分支：空段/快速排除/边界计算
//!
//! 每个测试遵循 AAA 模式 + 精确断言。

use crate::storage::aeris_filter::AerisFilter;

// =========================================================================
// 构造测试
// =========================================================================

#[test]
fn new_creates_empty_filter() {
    // Arrange & Act
    let f = AerisFilter::new();

    // Assert
    assert_eq!(f.num_blocks(), 0);
}

#[test]
fn default_equals_new() {
    // Arrange & Act
    let f = AerisFilter::default();

    // Assert
    assert_eq!(f.num_blocks(), 0);
}

// =========================================================================
// build 测试
// =========================================================================

#[test]
fn build_empty_blocks_creates_empty_filter() {
    // Arrange
    let mins: Vec<i64> = vec![];
    let maxs: Vec<i64> = vec![];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 0);
}

#[test]
fn build_single_block_creates_filter() {
    // Arrange
    let mins = vec![10];
    let maxs = vec![20];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 1);
}

#[test]
fn build_two_blocks_creates_segments() {
    // Arrange
    let mins = vec![0, 100];
    let maxs = vec![50, 150];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 2);
}

#[test]
fn build_many_blocks_with_narrow_gaps() {
    // Arrange: 10 个连续块
    let mins: Vec<i64> = (0..10).map(|i| i * 10).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 10 + 9).collect();

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 10);
}

#[test]
fn build_mismatched_lengths_truncates() {
    // Arrange
    let mins = vec![1, 2];
    let maxs = vec![10];

    // Act: 长度不一致 → 截断到较短长度（不再 panic）
    let f = AerisFilter::build(mins, maxs);

    // Assert: 截断到 1 块
    assert_eq!(f.num_blocks(), 1);
}

#[test]
fn build_ascending_keys() {
    // Arrange
    let mins = vec![0, 100, 200];
    let maxs = vec![50, 150, 250];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 3);
}

#[test]
fn build_non_monotonic_keys() {
    // Arrange: 非单调分布
    let mins = vec![100, 0, 50];
    let maxs = vec![150, 30, 80];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert
    assert_eq!(f.num_blocks(), 3);
}

// =========================================================================
// query_range 测试
// =========================================================================

#[test]
fn query_range_empty_filter_returns_empty() {
    // Arrange
    let f = AerisFilter::new();

    // Act
    let result = f.query_range(0, 100);

    // Assert
    assert!(result.is_empty());
}

#[test]
fn query_range_single_block_exact_hit() {
    // Arrange
    let f = AerisFilter::build(vec![0], vec![100]);

    // Act: 查询完全落入块范围
    let result = f.query_range(10, 20);

    // Assert
    assert_eq!(result, vec![0]);
}

#[test]
fn query_range_single_block_below_range() {
    // Arrange
    let f = AerisFilter::build(vec![50], vec![100]);

    // Act: 查询完全在块之下
    let result = f.query_range(0, 20);

    // Assert
    assert!(result.is_empty());
}

#[test]
fn query_range_single_block_above_range() {
    // Arrange
    let f = AerisFilter::build(vec![0], vec![50]);

    // Act: 查询完全在块之上
    let result = f.query_range(100, 150);

    // Assert
    assert!(result.is_empty());
}

#[test]
fn query_range_single_block_partial_overlap_low() {
    // Arrange
    let f = AerisFilter::build(vec![50], vec![100]);

    // Act: low 在块内，high 在块外
    let result = f.query_range(80, 150);

    // Assert: 块与查询有交集
    assert_eq!(result, vec![0]);
}

#[test]
fn query_range_single_block_partial_overlap_high() {
    // Arrange
    let f = AerisFilter::build(vec![50], vec![100]);

    // Act: low 在块外，high 在块内
    let result = f.query_range(0, 60);

    // Assert
    assert_eq!(result, vec![0]);
}

#[test]
fn query_range_multi_block_returns_correct_candidates() {
    // Arrange: 3 个不重叠块
    let f = AerisFilter::build(vec![0, 100, 200], vec![50, 150, 250]);

    // Act: 查询跨越块 0 和块 1
    let result = f.query_range(40, 120);

    // Assert: 块 0 (0-50) 和块 1 (100-150) 都是候选
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn query_range_wide_query_covers_all_blocks() {
    // Arrange
    let f = AerisFilter::build(vec![0, 100, 200], vec![50, 150, 250]);

    // Act: 查询覆盖所有块
    let result = f.query_range(0, 300);

    // Assert
    assert_eq!(result.len(), 3);
    assert!(result.contains(&0));
    assert!(result.contains(&1));
    assert!(result.contains(&2));
}

#[test]
fn query_range_negative_keys() {
    // Arrange
    let f = AerisFilter::build(vec![-100, -50], vec![-20, -10]);

    // Act
    let result = f.query_range(-60, -30);

    // Assert
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn query_range_negative_positive_mixed() {
    // Arrange
    let f = AerisFilter::build(vec![-50, 0, 50], vec![-10, 40, 100]);

    // Act: 查询跨越正负
    let result = f.query_range(-30, 30);

    // Assert: 块 0 (-50..-10) 和块 1 (0..40)
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn query_range_large_value_blocks() {
    // Arrange
    let f = AerisFilter::build(
        vec![i64::MIN, 0, i64::MAX / 2],
        vec![i64::MIN / 2, 100, i64::MAX],
    );

    // Act
    let result = f.query_range(0, 200);

    // Assert: 块 1 (0..100) 在范围内
    assert!(result.contains(&1));
}

// =========================================================================
// query_point 测试
// =========================================================================

#[test]
fn query_point_exact_match() {
    // Arrange
    let f = AerisFilter::build(vec![0, 100], vec![50, 150]);

    // Act: 单点查询落入块 0
    let result = f.query_point(25);

    // Assert
    assert_eq!(result, vec![0]);
}

#[test]
fn query_point_on_boundary() {
    // Arrange
    let f = AerisFilter::build(vec![0, 100], vec![50, 150]);

    // Act: 单点查询正好在块边界
    let result = f.query_point(100);

    // Assert: 块 0 的 max=50, 块 1 的 min=100 → 只有块 1
    assert!(result.contains(&1));
}

#[test]
fn query_point_miss() {
    // Arrange
    let f = AerisFilter::build(vec![0, 100], vec![50, 150]);

    // Act: 查询不存在的 key
    let result = f.query_point(75);

    // Assert: 75 不在任何块范围内
    assert!(result.is_empty());
}

#[test]
fn query_point_negative_key() {
    // Arrange
    let f = AerisFilter::build(vec![-100, 0], vec![-50, 50]);

    // Act
    let result = f.query_point(-75);

    // Assert
    assert_eq!(result, vec![0]);
}

// =========================================================================
// add_block 测试
// =========================================================================

#[test]
fn add_block_increments_count() {
    // Arrange
    let mut f = AerisFilter::new();

    // Act
    f.add_block(0, 100);

    // Assert
    assert_eq!(f.num_blocks(), 1);
}

#[test]
fn add_block_multiple_blocks() {
    // Arrange
    let mut f = AerisFilter::new();

    // Act
    f.add_block(0, 50);
    f.add_block(100, 150);
    f.add_block(200, 250);

    // Assert
    assert_eq!(f.num_blocks(), 3);
}

#[test]
fn add_block_then_query() {
    // Arrange
    let mut f = AerisFilter::new();

    // Act: 增量添加后查询
    f.add_block(0, 50);
    f.add_block(100, 150);

    // Assert
    let result = f.query_range(0, 60);
    assert!(result.contains(&0));
    let result2 = f.query_range(120, 130);
    assert!(result2.contains(&1));
}

#[test]
fn add_block_retrains_model() {
    // Arrange
    let mut f = AerisFilter::new();
    f.add_block(0, 10);
    let before = f.num_blocks();

    // Act: 添加新块触发重训练
    f.add_block(20, 30);

    // Assert: 块数增加，且查询仍然正确
    assert_eq!(f.num_blocks(), before + 1);
    let result = f.query_range(5, 5);
    assert!(result.contains(&0));
    let result2 = f.query_range(25, 25);
    assert!(result2.contains(&1));
}

// =========================================================================
// num_blocks 测试
// =========================================================================

#[test]
fn num_blocks_zero_for_empty() {
    // Arrange
    let f = AerisFilter::new();

    // Act & Assert
    assert_eq!(f.num_blocks(), 0);
}

#[test]
fn num_blocks_after_build() {
    // Arrange & Act
    let f = AerisFilter::build(vec![1, 2, 3, 4, 5], vec![10, 20, 30, 40, 50]);

    // Assert
    assert_eq!(f.num_blocks(), 5);
}

// =========================================================================
// 边界条件：相邻块 / 重叠块 / 单点块
// =========================================================================

#[test]
fn query_range_adjacent_blocks() {
    // Arrange: 相邻块 (10,20) 和 (20,30)
    let f = AerisFilter::build(vec![10, 20], vec![20, 30]);

    // Act: 查询正好在边界
    let result = f.query_range(20, 20);

    // Assert: 20 在两个块内
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn query_range_overlapping_blocks() {
    // Arrange: 重叠块
    let f = AerisFilter::build(vec![0, 10], vec![30, 40]);

    // Act: 查询中间区域
    let result = f.query_range(15, 25);

    // Assert: 两个块都有交集
    assert!(result.contains(&0));
    assert!(result.contains(&1));
}

#[test]
fn query_range_same_min_max_block() {
    // Arrange: 单点块
    let f = AerisFilter::build(vec![42], vec![42]);

    // Act: 精确查询
    let result = f.query_range(42, 42);

    // Assert
    assert_eq!(result, vec![0]);
}

#[test]
fn query_range_same_min_max_block_miss() {
    // Arrange: 单点块 42
    let f = AerisFilter::build(vec![42], vec![42]);

    // Act: 查询 41
    let result = f.query_range(41, 41);

    // Assert
    assert!(result.is_empty());
}

// =========================================================================
// 多块复杂场景
// =========================================================================

#[test]
fn query_range_many_blocks_linear() {
    // Arrange: 100 个等距块
    let mins: Vec<i64> = (0..100).map(|i| i * 10).collect();
    let maxs: Vec<i64> = (0..100).map(|i| i * 10 + 5).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act: 查询中间范围
    let result = f.query_range(250, 350);

    // Assert: 块 25-35 应该被覆盖
    assert!(result.contains(&25));
    assert!(result.contains(&35));
}

#[test]
fn query_range_many_blocks_prediction_accuracy() {
    // Arrange: 100 个递增块
    let mins: Vec<i64> = (0..100).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..100).map(|i| i * 100 + 50).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act: 查询一个窄范围
    let result = f.query_range(5000, 5100);

    // Assert: 至少有块 50 被包含
    assert!(result.contains(&50));
}

#[test]
fn query_range_duplicate_blocks_not_returned() {
    // Arrange: 重叠块可能被重复返回
    let f = AerisFilter::build(vec![0, 0], vec![100, 100]);

    // Act
    let result = f.query_range(50, 50);

    // Assert: 去重（seen 数组）
    let mut sorted = result.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), result.len());
}

// =========================================================================
// 极端值测试
// =========================================================================

#[test]
fn query_range_i64_extremes() {
    // Arrange
    let f = AerisFilter::build(vec![i64::MIN], vec![i64::MAX]);

    // Act: 查询极小值
    let result = f.query_range(i64::MIN, i64::MIN + 1);

    // Assert: 唯一块覆盖整个范围
    assert_eq!(result, vec![0]);
}

#[test]
fn build_with_zero_blocks_and_query() {
    // Arrange
    let f = AerisFilter::build(vec![], vec![]);

    // Act
    let result = f.query_range(0, 100);

    // Assert
    assert!(result.is_empty());
}

#[test]
fn query_range_low_greater_than_high() {
    // Arrange
    let f = AerisFilter::build(vec![0], vec![100]);

    // Act: low > high（反转范围）
    let result = f.query_range(100, 0);

    // Assert: BugHunt-02 修复后，反转范围 (low > high) 语义上是空区间，
    // 应返回空结果而非匹配块。原断言 result.contains(&0) 已过时。
    assert!(
        result.is_empty(),
        "反转范围 [100, 0] 应返回空结果（low > high 是空区间）"
    );
}

// =========================================================================
// 非单调 / 乱序数据
// =========================================================================

#[test]
fn build_descending_keys() {
    // Arrange: 降序 keys
    let mins = vec![100, 50, 0];
    let maxs = vec![150, 80, 30];

    // Act
    let f = AerisFilter::build(mins, maxs);

    // Assert: 不 panic
    assert_eq!(f.num_blocks(), 3);
}

#[test]
fn add_block_descending_then_query() {
    // Arrange: 添加非顺序块，但查询应通过模型预测找到
    let mut f = AerisFilter::new();
    f.add_block(0, 50);
    f.add_block(100, 200);

    // Act
    let result = f.query_range(25, 25);

    // Assert: 块 0 覆盖 0-50
    assert!(result.contains(&0));
}

// =========================================================================
// 模型预测边界测试
// =========================================================================

#[test]
fn query_range_prediction_near_zero() {
    // Arrange: 块 min 接近 0
    let f = AerisFilter::build(vec![0, 10, 20], vec![5, 15, 25]);

    // Act: 查询在第一个块
    let result = f.query_range(0, 3);

    // Assert
    assert!(result.contains(&0));
}

#[test]
fn query_range_prediction_negative_slope() {
    // Arrange: 逆序数据（模拟负斜率）
    let mins = vec![100, 50, 0];
    let maxs = vec![150, 80, 30];
    let f = AerisFilter::build(mins, maxs);

    // Act: 查询不应 panic，模型可能因非单调数据产生假阴性
    let result = f.query_range(0, 150);

    // Assert: 不 panic 即为通过
    assert!(!result.is_empty());
}

// ==================== 从 aeris_filter_coverage_tests.rs 合并的测试 ====================

/// new() 创建空过滤器
#[test]
fn aeris_filter_new_is_empty() {
    let f = AerisFilter::new();
    assert_eq!(f.num_blocks(), 0);
    assert_eq!(f.query_range(0, 100).len(), 0);
}

/// Default 等价于 new()
#[test]
fn aeris_filter_default_equals_new() {
    let f1 = AerisFilter::new();
    let f2 = AerisFilter::default();
    assert_eq!(f1.num_blocks(), 0);
    assert_eq!(f2.num_blocks(), 0);
}

/// build 空块 → 无段，查询返回所有块
#[test]
fn build_empty_blocks() {
    let f = AerisFilter::build(vec![], vec![]);
    assert_eq!(f.num_blocks(), 0);
    assert!(f.query_range(0, 100).is_empty());
}

/// build 单块 → 查询命中返回该块
#[test]
fn build_single_block() {
    let f = AerisFilter::build(vec![10], vec![20]);
    assert_eq!(f.num_blocks(), 1);
    let blocks = f.query_range(15, 15);
    assert_eq!(blocks, vec![0]);
}

/// build 单块 → 查询不命中返回空
#[test]
fn build_single_block_query_miss() {
    let f = AerisFilter::build(vec![10], vec![20]);
    // 查询超出块范围
    let blocks = f.query_range(25, 30);
    assert!(blocks.is_empty());
}

/// build 两个不相交块
#[test]
fn build_two_blocks() {
    let f = AerisFilter::build(vec![10, 30], vec![20, 40]);
    assert_eq!(f.num_blocks(), 2);

    // 命中 block 0
    assert_eq!(f.query_range(10, 15), vec![0]);
    // 命中 block 1
    assert_eq!(f.query_range(35, 40), vec![1]);
    // 跨块范围查询命中两块
    let mut result = f.query_range(15, 35);
    result.sort();
    assert_eq!(result, vec![0, 1]);
}

/// build 三个块
#[test]
fn build_three_blocks() {
    let f = AerisFilter::build(vec![10, 30, 50], vec![20, 40, 60]);
    assert_eq!(f.num_blocks(), 3);

    let mut result = f.query_range(15, 55);
    result.sort();
    assert_eq!(result, vec![0, 1, 2]);
}

/// 空过滤器 → 空结果
#[test]
fn query_range_empty_filter() {
    let f = AerisFilter::new();
    assert!(f.query_range(0, 1000).is_empty());
}

/// low > high 仍可执行（不会 panic）
#[test]
fn query_range_inverted_bounds() {
    let f = AerisFilter::build(vec![10], vec![20]);
    let blocks = f.query_range(30, 5);
    assert!(blocks.is_empty());
}

/// 相邻块边界：key 跨块
#[test]
fn query_range_cross_block_boundary() {
    let f = AerisFilter::build(vec![0, 100], vec![50, 150]);
    // 查询 [48, 102] 跨两块的边界
    let mut result = f.query_range(48, 102);
    result.sort();
    assert_eq!(result, vec![0, 1]);
}

/// 范围完全在一个块内
#[test]
fn query_range_fully_within_block() {
    let f = AerisFilter::build(vec![100, 200, 300], vec![150, 250, 350]);
    let result = f.query_range(210, 240);
    assert_eq!(result, vec![1]);
}

/// 大量块 → query_range 正确剪枝
#[test]
fn query_range_large_filter() {
    let mins: Vec<i64> = (0..50).map(|i| i * 10).collect();
    let maxs: Vec<i64> = (0..50).map(|i| i * 10 + 5).collect();
    let f = AerisFilter::build(mins, maxs);
    assert_eq!(f.num_blocks(), 50);

    // 查询中间一块
    let result = f.query_range(200, 205);
    assert_eq!(result, vec![20]);
}

/// query_point 等价于 query_range(key, key)
#[test]
fn query_point_returns_correct_block() {
    let f = AerisFilter::build(vec![10, 30], vec![20, 40]);
    assert_eq!(f.query_point(15), vec![0]);
    assert_eq!(f.query_point(35), vec![1]);
    assert_eq!(f.query_point(25).len(), 0);
}

/// 增量 add_block 后 num_blocks 递增
#[test]
fn add_block_increases_count() {
    let mut f = AerisFilter::new();
    assert_eq!(f.num_blocks(), 0);

    f.add_block(10, 20);
    assert_eq!(f.num_blocks(), 1);

    f.add_block(30, 40);
    assert_eq!(f.num_blocks(), 2);
}

/// add_block 后旧块查询不受影响
#[test]
fn add_block_preserves_previous_blocks() {
    let mut f = AerisFilter::new();
    f.add_block(100, 200);
    f.add_block(300, 400);
    f.add_block(500, 600);

    // 中间块仍命中
    assert_eq!(f.query_point(350), vec![1]);
}

/// Clone 独立副本
#[test]
fn aeris_filter_clone_independent() {
    let mut original = AerisFilter::build(vec![10], vec![20]);
    let cloned = original.clone();

    assert_eq!(cloned.num_blocks(), 1);
    assert_eq!(cloned.query_point(15), vec![0]);

    // 修改原对象不影响 clone
    original.add_block(30, 40);
    assert_eq!(cloned.num_blocks(), 1, "clone 不受原对象变更影响");
}

/// Debug 不 panic
#[test]
fn aeris_filter_debug_does_not_panic() {
    let f = AerisFilter::build(vec![10, 30], vec![20, 40]);
    let s = format!("{:?}", f);
    assert!(
        s.contains("AerisFilter"),
        "debug output should contain type name"
    );
}
