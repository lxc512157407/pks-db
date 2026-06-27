//! storage/aeris_filter.rs 覆盖率驱动测试
//!
//! 测试目标：AerisFilter — 自适应范围过滤器（分段线性模型）
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::aeris_filter::AerisFilter;

// ========================================================================
// new / Default
// ========================================================================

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

// ========================================================================
// build
// ========================================================================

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

/// build 长度不一致 → panic（文档标明 assert）
#[test]
#[should_panic(expected = "B119")]
fn build_mismatched_lengths_panics() {
    AerisFilter::build(vec![1, 2], vec![3]);
}

// ========================================================================
// query_range
// ========================================================================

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

// ========================================================================
// query_point
// ========================================================================

/// query_point 等价于 query_range(key, key)
#[test]
fn query_point_returns_correct_block() {
    let f = AerisFilter::build(vec![10, 30], vec![20, 40]);
    assert_eq!(f.query_point(15), vec![0]);
    assert_eq!(f.query_point(35), vec![1]);
    assert_eq!(f.query_point(25).len(), 0);
}

// ========================================================================
// add_block
// ========================================================================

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

/// add_block 后查询命中
#[test]
fn add_block_then_query() {
    let mut f = AerisFilter::new();
    f.add_block(10, 20);
    f.add_block(30, 40);

    assert_eq!(f.query_point(15), vec![0]);
    assert_eq!(f.query_point(35), vec![1]);

    let mut range = f.query_range(15, 35);
    range.sort();
    assert_eq!(range, vec![0, 1]);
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

// ========================================================================
// num_blocks
// ========================================================================

/// num_blocks 与 build 一致
#[test]
fn num_blocks_after_build() {
    let f = AerisFilter::build(vec![0, 10, 20], vec![5, 15, 25]);
    assert_eq!(f.num_blocks(), 3);
}

// ========================================================================
// Clone
// ========================================================================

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

// ========================================================================
// Debug
// ========================================================================

/// Debug 不 panic
#[test]
fn aeris_filter_debug_does_not_panic() {
    let f = AerisFilter::build(vec![10, 30], vec![20, 40]);
    let s = format!("{:?}", f);
    assert!(!s.is_empty());
}
