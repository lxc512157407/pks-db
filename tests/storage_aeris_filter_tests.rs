//! AerisFilter 集成测试（铁律 16：public API 测试必须在 tests/）
//!
//! 原测试位于 src/storage/aeris_filter.rs 内嵌 #[cfg(test)]，
//! 因 AerisFilter 是 pub struct 且测试使用 test_ 前缀，违反铁律 16 和 17。

use pks_db::storage::aeris_filter::AerisFilter;

/// 空 filter 查询任意范围应返回空结果
#[test]
fn empty_filter_returns_no_candidates() {
    // Arrange - 构造空的 AerisFilter
    let f = AerisFilter::new();

    // Act - 查询任意范围
    let result = f.query_range(0, 100);

    // Assert - 空过滤器应返回空结果
    assert!(result.is_empty(), "空过滤器查询应返回空结果");
}

/// 单块点查：命中范围内返回块 ID，范围外返回空
#[test]
fn single_block_point_query_hits_expected_block() {
    // Arrange - 构造单块过滤器
    let f = AerisFilter::build(vec![0], vec![100]);

    // Act - 点查命中和未命中的key
    let hit_result = f.query_point(50);
    let miss_result = f.query_point(200);

    // Assert - 验证点查结果
    assert_eq!(hit_result, vec![0], "点查命中范围内应返回块0");
    assert!(miss_result.is_empty(), "点查范围外应返回空结果");
}

/// 十块范围查询：[250, 350] 应只返回块 2 和 3
#[test]
fn ten_blocks_range_query_filters_correctly() {
    // Arrange - 构造十块过滤器，每块范围 [i*100, i*100+99]
    let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询跨越块2和块3的范围
    let candidates = f.query_range(250, 350);

    // Assert - 验证只返回相关的块
    assert!(candidates.contains(&2), "应包含块2");
    assert!(candidates.contains(&3), "应包含块3");
    assert!(!candidates.contains(&0), "不应包含块0");
    assert!(!candidates.contains(&9), "不应包含块9");
    assert_eq!(candidates.len(), 2, "应恰好返回2个候选块");
}

/// 增量 add_block 后范围查询应正确返回
#[test]
fn incremental_add_block_then_query() {
    // Arrange - 增量构建过滤器
    let mut f = AerisFilter::new();
    for i in 0..10 {
        f.add_block(i * 100, i * 100 + 99);
    }

    // Act - 查询跨越块2和块3的范围
    let candidates = f.query_range(250, 350);

    // Assert - 验证增量构建后的查询正确性
    assert!(candidates.contains(&2), "增量构建后应包含块2");
    assert!(candidates.contains(&3), "增量构建后应包含块3");
}

/// build() 应在 block_mins 和 block_maxs 长度不一致时 panic (B119)
#[test]
#[should_panic(expected = "B119: block_mins.len()")]
fn build_panics_on_mismatched_lengths() {
    // Arrange - 构造长度不匹配的输入
    let mins = vec![0, 100, 200];
    let maxs = vec![99, 199]; // 少一个元素

    // Act - 尝试构建应触发 B119 panic
    AerisFilter::build(mins, maxs);
}

/// 单块过滤器应创建特殊段 (行97-106)
#[test]
fn single_block_creates_special_segment() {
    // Arrange - 构造单块过滤器
    let f = AerisFilter::build(vec![50], vec![150]);

    // Act - 查询范围内的点
    let candidates = f.query_point(100);

    // Assert - 单块应正确处理
    assert_eq!(candidates, vec![0], "单块过滤器应返回块0");
    assert_eq!(f.num_blocks(), 1, "块数应为1");
}

/// 空块构建应创建不包含任何段的过滤器
#[test]
fn empty_block_build_creates_empty_filter() {
    // Arrange - 构造空块过滤器
    let f = AerisFilter::build(vec![], vec![]);

    // Act - 查询任意范围
    let candidates = f.query_range(0, 1000);

    // Assert - 空块过滤器应返回空结果
    assert!(candidates.is_empty(), "空块过滤器应返回空结果");
    assert_eq!(f.num_blocks(), 0, "块数应为0");
}

/// 负数 key 的范围查询应正确工作
#[test]
fn negative_key_range_query_works_correctly() {
    // Arrange - 构造包含负数的过滤器
    let mins = vec![-200, -100, 0, 100];
    let maxs = vec![-101, -1, 99, 199];
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询负数范围
    let candidates = f.query_range(-150, -50);

    // Assert - 验证负数查询正确性
    assert!(candidates.contains(&0), "应包含块0 [-200,-101]");
    assert!(candidates.contains(&1), "应包含块1 [-100,-1]");
    assert!(!candidates.contains(&2), "不应包含块2 [0,99]");
}

/// 大数值范围查询应正确处理
#[test]
fn large_value_range_query_works_correctly() {
    // Arrange - 构造包含大数值的过滤器
    let mins: Vec<i64> = (0..5).map(|i| i64::MAX - 500 + i * 100).collect();
    let maxs: Vec<i64> = (0..5).map(|i| i64::MAX - 401 + i * 100).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询大数值范围
    let candidates = f.query_range(i64::MAX - 450, i64::MAX - 350);

    // Assert - 验证大数值查询正确性
    assert!(!candidates.is_empty(), "大数值查询应返回结果");
}

/// 查询范围完全在某个块内应只返回该块
#[test]
fn query_inside_single_block_returns_only_that_block() {
    // Arrange - 构造多块过滤器
    let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询完全在块5内的范围
    let candidates = f.query_range(520, 530);

    // Assert - 应只返回块5
    assert_eq!(candidates, vec![5], "查询单块内应只返回该块");
}

/// 查询范围跨越多个块应返回所有相关块
#[test]
fn query_spanning_multiple_blocks_returns_all_relevant() {
    // Arrange - 构造多块过滤器
    let mins: Vec<i64> = (0..20).map(|i| i * 50).collect();
    let maxs: Vec<i64> = (0..20).map(|i| i * 50 + 49).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询跨越多个块的范围
    let candidates = f.query_range(250, 450);

    // Assert - 应返回块5到块9
    assert_eq!(candidates.len(), 5, "应返回5个块");
    assert!(candidates.contains(&5), "应包含块5");
    assert!(candidates.contains(&9), "应包含块9");
}

/// 查询范围完全在所有块之外应返回空结果
#[test]
fn query_outside_all_blocks_returns_empty() {
    // Arrange - 构造过滤器
    let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询完全在所有块之外的范围
    let candidates_below = f.query_range(-1000, -100);
    let candidates_above = f.query_range(2000, 3000);

    // Assert - 两种情况都应返回空结果
    assert!(candidates_below.is_empty(), "查询所有块下方应返回空");
    assert!(candidates_above.is_empty(), "查询所有块上方应返回空");
}

/// 查询点正好在块边界上应正确处理
#[test]
fn query_point_on_block_boundary_works_correctly() {
    // Arrange - 构造块边界连续的过滤器
    let mins = vec![0, 100, 200, 300];
    let maxs = vec![99, 199, 299, 399];
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询边界上的点
    let candidates_at_boundary = f.query_point(100);
    let candidates_just_below = f.query_point(99);
    let candidates_just_above = f.query_point(101);

    // Assert - 验证边界查询正确性
    assert!(candidates_at_boundary.contains(&1), "边界点100应在块1内");
    assert!(candidates_just_below.contains(&0), "边界点99应在块0内");
    assert!(candidates_just_above.contains(&1), "边界点101应在块1内");
}

/// 增量添加块后模型应正确重建
#[test]
fn incremental_add_block_rebuilds_model_correctly() {
    // Arrange - 初始构建3个块
    let mut f = AerisFilter::new();
    f.add_block(0, 99);
    f.add_block(100, 199);
    f.add_block(200, 299);

    // Act - 增量添加更多块
    f.add_block(300, 399);
    f.add_block(400, 499);

    // Assert - 验证重建后的查询正确性
    assert_eq!(f.num_blocks(), 5, "块数应为5");
    let candidates = f.query_range(250, 350);
    assert!(candidates.contains(&2), "应包含块2");
    assert!(candidates.contains(&3), "应包含块3");
}

/// num_blocks() 应返回正确的块数量
#[test]
fn num_blocks_returns_correct_count() {
    // Arrange - 构造不同数量的块
    let f_empty = AerisFilter::new();
    let f_single = AerisFilter::build(vec![0], vec![100]);
    let f_multiple = AerisFilter::build(vec![0, 100, 200], vec![99, 199, 299]);

    // Act & Assert - 验证块数计数
    assert_eq!(f_empty.num_blocks(), 0, "空过滤器块数应为0");
    assert_eq!(f_single.num_blocks(), 1, "单块过滤器块数应为1");
    assert_eq!(f_multiple.num_blocks(), 3, "多块过滤器块数应为3");
}

/// Default trait 实现应与 new() 相同
#[test]
fn default_impl_same_as_new() {
    // Arrange - 使用 Default 和 new() 创建两个实例
    let f_default: AerisFilter = AerisFilter::default();
    let f_new = AerisFilter::new();

    // Act - 查询两个实例
    let result_default = f_default.query_range(0, 100);
    let result_new = f_new.query_range(0, 100);

    // Assert - 两者行为应相同
    assert_eq!(result_default, result_new, "Default 和 new() 行为应相同");
    assert_eq!(f_default.num_blocks(), f_new.num_blocks(), "块数应相同");
}

/// 不均匀分布的块应正确分段
#[test]
fn unevenly_distributed_blocks_segment_correctly() {
    // Arrange - 构造不均匀分布的块（模拟真实数据偏斜）
    let mins = vec![0, 10, 20, 1000, 1010, 1020, 10000, 10010, 10020];
    let maxs = vec![9, 19, 29, 1009, 1019, 1029, 10009, 10019, 10029];
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询不同簇的范围
    let first_cluster = f.query_range(5, 25);
    let second_cluster = f.query_range(1005, 1025);
    let third_cluster = f.query_range(10005, 10025);

    // Assert - 每个簇应返回正确的块
    assert_eq!(first_cluster.len(), 3, "第一簇应返回3个块");
    assert_eq!(second_cluster.len(), 3, "第二簇应返回3个块");
    assert_eq!(third_cluster.len(), 3, "第三簇应返回3个块");
}

/// 重叠块的查询应正确处理
#[test]
fn overlapping_blocks_query_handles_correctly() {
    // Arrange - 构造有重叠的块（边界情况）
    let mins = vec![0, 90, 200];
    let maxs = vec![100, 190, 300];
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询重叠区域
    let overlap_query = f.query_range(95, 105);

    // Assert - 重叠区域应返回相关块
    assert!(overlap_query.contains(&0), "应包含块0 [0,100]");
    assert!(overlap_query.contains(&1), "应包含块1 [90,190]");
}

/// 极小范围的查询应正确处理
#[test]
fn tiny_range_query_handles_correctly() {
    // Arrange - 构造常规块
    let mins: Vec<i64> = (0..10).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..10).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询极小范围（单点）
    let single_point = f.query_range(250, 250);

    // Assert - 单点查询应返回正确结果
    assert_eq!(single_point, vec![2], "单点查询250应返回块2");
}

/// 查询结果应去重（同一块不应重复返回）
#[test]
fn query_results_should_be_deduplicated() {
    // Arrange - 构造过滤器
    let mins: Vec<i64> = (0..5).map(|i| i * 100).collect();
    let maxs: Vec<i64> = (0..5).map(|i| i * 100 + 99).collect();
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询可能触发多个段的范围
    let candidates = f.query_range(150, 350);

    // Assert - 结果不应有重复
    let unique_candidates: std::collections::HashSet<_> = candidates.iter().collect();
    assert_eq!(
        candidates.len(),
        unique_candidates.len(),
        "查询结果应无重复"
    );
}

/// 增量添加保持数据一致性
#[test]
fn incremental_add_maintains_data_consistency() {
    // Arrange - 初始空过滤器
    let mut f = AerisFilter::new();

    // Act - 增量添加多个块
    for i in 0..100 {
        f.add_block(i * 10, i * 10 + 9);
    }

    // Assert - 验证数据一致性
    assert_eq!(f.num_blocks(), 100, "应正确记录100个块");
    let candidates = f.query_range(250, 350);
    assert!(!candidates.is_empty(), "应能正确查询");
}

/// 非单调块分布应能正确处理（模拟真实数据分布不均）
#[test]
fn non_monotonic_block_distribution_handles_correctly() {
    // Arrange - 构造非均匀间隔的块（模拟真实数据分布不均）
    let mins = vec![0, 150, 180, 500, 550, 600, 1000, 1050, 1100];
    let maxs = vec![100, 170, 250, 520, 580, 700, 1020, 1080, 1200];
    let f = AerisFilter::build(mins, maxs);

    // Act - 查询不同分布的区域
    let sparse_region = f.query_range(50, 120);
    let dense_region = f.query_range(520, 580);
    let gap_region = f.query_range(300, 400);

    // Assert - 验证非单调分布的正确处理
    assert!(!sparse_region.is_empty(), "稀疏区域应能查询");
    assert!(!dense_region.is_empty(), "密集区域应能查询");
    assert!(gap_region.is_empty(), "间隙区域应返回空");
    assert_eq!(f.num_blocks(), 9, "块数应为9");
}
