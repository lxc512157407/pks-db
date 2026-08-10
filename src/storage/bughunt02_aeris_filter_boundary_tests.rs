//! AerisFilter 边界/异常驱动测试 — ROUND-BugHunt-02
//!
//! 目标：验证 AerisFilter 在边界值、反转输入、极端值下的正确性。
//! 重点验证已修复的 BugHunt-02 bug（反转范围、降序块 key_start/key_end）。

use crate::storage::aeris_filter::AerisFilter;

// ────────────────────── 空 filter ──────────────────────

/// 空 filter 的 query_range 应返回空
#[test]
fn empty_filter_range_query_returns_empty() {
    let f = AerisFilter::new();
    assert!(f.query_range(0, 100).is_empty(), "空 filter 查询应返回空");
    assert_eq!(f.num_blocks(), 0);
}

/// 空 filter 的 query_point 应返回空
#[test]
fn empty_filter_point_query_returns_empty() {
    let f = AerisFilter::new();
    assert!(f.query_point(42).is_empty());
}

// ────────────────────── 反转范围（BugHunt-02 修复验证） ──────────────────────

/// 反转范围 (low > high) 应返回空，而非错误返回块
/// 这是 BugHunt-02 发现并修复的源码 bug
#[test]
fn reversed_range_returns_empty() {
    let f = AerisFilter::build(vec![100, 300, 500], vec![200, 400, 600]);
    // 正常查询 [150, 250] 应命中块 0 和 1
    assert!(!f.query_range(150, 250).is_empty(), "正常范围应命中");
    // 反转查询 [250, 150] 应返回空
    let result = f.query_range(250, 150);
    assert!(
        result.is_empty(),
        "反转范围 (low>high) 应返回空，实际返回 {:?}",
        result
    );
}

/// 反转范围——极端差值
#[test]
fn reversed_range_extreme_difference() {
    let f = AerisFilter::build(vec![0], vec![1000]);
    assert!(f.query_range(1000, 0).is_empty(), "反转范围应返回空");
    assert!(f.query_range(i64::MAX, i64::MIN).is_empty());
}

/// 反转范围——相同 low/high 边界
#[test]
fn reversed_range_equal_values() {
    // low == high 不算反转，应正常查询
    let f = AerisFilter::build(vec![50], vec![100]);
    let result = f.query_point(75);
    assert_eq!(result, vec![0], "point query 在块内应命中");
}

// ────────────────────── 单块 ──────────────────────

/// 单块 filter 精确命中
#[test]
fn single_block_hit() {
    let f = AerisFilter::build(vec![100], vec![200]);
    assert_eq!(f.query_range(150, 150), vec![0]);
    assert_eq!(f.query_range(100, 200), vec![0]);
}

/// 单块 filter 未命中——低于 min
#[test]
fn single_block_miss_below_min() {
    let f = AerisFilter::build(vec![100], vec![200]);
    assert!(f.query_range(50, 99).is_empty(), "低于 min 不应命中");
}

/// 单块 filter 未命中——高于 max
#[test]
fn single_block_miss_above_max() {
    let f = AerisFilter::build(vec![100], vec![200]);
    assert!(f.query_range(201, 300).is_empty(), "高于 max 不应命中");
}

/// 单块 filter 精确边界值
#[test]
fn single_block_boundary_values() {
    let f = AerisFilter::build(vec![100], vec![200]);
    assert_eq!(f.query_point(100), vec![0], "min 边界应命中");
    assert_eq!(f.query_point(200), vec![0], "max 边界应命中");
}

// ────────────────────── 降序块（BugHunt-02 修复验证） ──────────────────────

/// 降序排列的块：key_start/key_end 应正确取段内 min/max
/// 这是 BugHunt-02 发现并修复的源码 bug
#[test]
fn descending_blocks_correct_key_range() {
    // 块按降序排列：块0=[500,600], 块1=[300,400], 块2=[100,200]
    let f = AerisFilter::build(vec![500, 300, 100], vec![600, 400, 200]);

    // 查询 [150, 250] 应命中块 2（[100,200]）
    let result = f.query_range(150, 250);
    assert!(
        result.contains(&2),
        "降序块查询 [150,250] 应命中块2，实际 {:?}",
        result
    );

    // 查询 [550, 650] 应命中块 0（[500,600]）
    let result = f.query_range(550, 650);
    assert!(
        result.contains(&0),
        "降序块查询 [550,650] 应命中块0，实际 {:?}",
        result
    );
}

/// 降序块——全范围查询应返回所有块
#[test]
fn descending_blocks_full_range() {
    let f = AerisFilter::build(vec![500, 300, 100], vec![600, 400, 200]);
    let result = f.query_range(100, 600);
    assert_eq!(
        result.len(),
        3,
        "全范围查询应命中所有3个块，实际 {:?}",
        result
    );
}

// ────────────────────── 多块升序 ──────────────────────

/// 多块升序——范围命中多个块
#[test]
fn ascending_blocks_range_query() {
    let f = AerisFilter::build(vec![0, 100, 200, 300], vec![99, 199, 299, 399]);
    // 查询 [150, 350] 应命中块 1, 2, 3
    let result = f.query_range(150, 350);
    assert!(result.contains(&1), "应命中块1");
    assert!(result.contains(&2), "应命中块2");
    assert!(result.contains(&3), "应命中块3");
    assert!(!result.contains(&0), "不应命中块0");
}

/// 多块升序——间隙查询
#[test]
fn ascending_blocks_gap_query() {
    // 块之间有间隙：块0=[0,99], 块1=[200,299]
    let f = AerisFilter::build(vec![0, 200], vec![99, 299]);
    // 查询间隙 [100, 199] 不应命中任何块
    assert!(f.query_range(100, 199).is_empty(), "间隙查询不应命中");
}

/// 多块升序——块间不重叠但范围连续
#[test]
fn contiguous_blocks_boundary() {
    let f = AerisFilter::build(vec![0, 100], vec![99, 199]);
    // 查询恰好 99-100 的边界
    let result = f.query_range(99, 100);
    assert_eq!(result.len(), 2, "99-100 应同时命中两个块");
}

// ────────────────────── 重叠块 ──────────────────────

/// 重叠块范围查询
#[test]
fn overlapping_blocks_query() {
    // 块0=[0,200], 块1=[100,300] 有重叠区域 [100,200]
    let f = AerisFilter::build(vec![0, 100], vec![200, 300]);
    // 查询重叠区域
    let result = f.query_range(150, 160);
    assert_eq!(
        result.len(),
        2,
        "重叠区域查询应命中两个块，实际 {:?}",
        result
    );
    // 查询非重叠区域
    let result = f.query_range(250, 280);
    assert_eq!(result, vec![1], "非重叠区域只命中块1");
}

// ────────────────────── 极端值 ──────────────────────

/// i64::MIN 和 i64::MAX 作为 key
#[test]
fn extreme_i64_values() {
    let f = AerisFilter::build(
        vec![i64::MIN, 0, i64::MAX - 1],
        vec![i64::MIN + 1, 1, i64::MAX],
    );
    // 不应 panic
    let result = f.query_range(i64::MIN, i64::MAX);
    assert_eq!(result.len(), 3, "全范围查询应命中所有块");

    let result = f.query_point(0);
    assert!(result.contains(&1), "查询0应命中块1");
}

/// 全范围查询 i64::MIN 到 i64::MAX 不 panic
#[test]
fn full_i64_range_no_panic() {
    let f = AerisFilter::build(vec![-1000, 0, 1000], vec![-500, 500, 2000]);
    let _ = f.query_range(i64::MIN, i64::MAX);
}

// ────────────────────── add_block 增量更新 ──────────────────────

/// add_block 后 num_blocks 递增
#[test]
fn add_block_increments_count() {
    let mut f = AerisFilter::new();
    assert_eq!(f.num_blocks(), 0);
    f.add_block(0, 100);
    assert_eq!(f.num_blocks(), 1);
    f.add_block(200, 300);
    assert_eq!(f.num_blocks(), 2);
}

/// add_block 后新块可被查询
#[test]
fn add_block_queryable_after_add() {
    let mut f = AerisFilter::new();
    f.add_block(0, 100);
    f.add_block(200, 300);

    assert_eq!(f.query_point(50), vec![0]);
    assert_eq!(f.query_point(250), vec![1]);
    assert!(f.query_point(150).is_empty(), "间隙不应命中");
}

/// add_block 反转 min > max — 数据完整性边界
#[test]
fn add_block_reversed_min_max() {
    let mut f = AerisFilter::new();
    // min=200, max=100 (反转)
    f.add_block(200, 100);
    // 不应 panic；查询中点 150 时，block_maxs[0]=100 >= 150 false → 不命中
    // 这是安全的（不会假阳性），但查询 [100, 200] 会命中
    let result = f.query_range(100, 200);
    // block_maxs[0]=100 >= 100 && block_mins[0]=200 <= 200 → true
    assert_eq!(result, vec![0], "反转 min/max 的块在范围查询中可能被命中");
}

// ────────────────────── build 校验 ──────────────────────

/// build 长度不一致应截断到较短长度
#[test]
fn build_truncates_on_mismatched_lengths() {
    let f = AerisFilter::build(vec![1, 2, 3], vec![10, 20]);
    assert_eq!(f.num_blocks(), 2);
}

/// build 空向量创建空 filter
#[test]
fn build_empty_creates_empty_filter() {
    let f = AerisFilter::build(vec![], vec![]);
    assert_eq!(f.num_blocks(), 0);
    assert!(f.query_range(0, 100).is_empty());
}

// ────────────────────── 查询完整性 ──────────────────────

/// 查询结果无假阴性：所有实际包含查询范围的块都必须返回
#[test]
fn no_false_negatives_in_range_query() {
    let mins = vec![0, 100, 200, 300, 400];
    let maxs = vec![50, 150, 250, 350, 450];
    let f = AerisFilter::build(mins.clone(), maxs.clone());

    for (query_low, query_high) in [
        (0i64, 450i64),
        (25, 75),
        (125, 275),
        (0, 0),
        (450, 450),
        (499, 500),
    ] {
        let result = f.query_range(query_low, query_high);
        for (i, (&mn, &mx)) in mins.iter().zip(maxs.iter()).enumerate() {
            let should_hit = mx >= query_low && mn <= query_high;
            let did_hit = result.contains(&i);
            assert_eq!(
                should_hit, did_hit,
                "查询 [{}, {}]: 块{} [{}, {}] 应命中={} 实际={}",
                query_low, query_high, i, mn, mx, should_hit, did_hit
            );
        }
    }
}

/// 查询结果无重复
#[test]
fn no_duplicates_in_result() {
    let f = AerisFilter::build(vec![0, 50, 100], vec![60, 110, 200]);
    let result = f.query_range(0, 200);
    let mut sorted = result.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(result.len(), sorted.len(), "结果中不应有重复块索引");
}

/// 大量块训练和查询
#[test]
fn many_blocks_train_and_query() {
    let n = 100;
    let mins: Vec<i64> = (0..n).map(|i| i as i64 * 10).collect();
    let maxs: Vec<i64> = (0..n).map(|i| i as i64 * 10 + 9).collect();
    let f = AerisFilter::build(mins, maxs);

    // 查询块 50 的范围 [500, 509]
    let result = f.query_range(500, 509);
    assert!(result.contains(&50), "应命中块50");

    // 查询间隙 [510, 519] 不应命中
    let result = f.query_range(510, 519);
    // 块50=[500,509], 块51=[510,519]
    // 实际 510-519 应命中块51
    assert!(result.contains(&51), "应命中块51");
}
