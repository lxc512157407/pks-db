//! 🐛 ROUND-BugHunt-21: executor/hybrid_search.rs 深度边界测试
//!
//! **测试目标**: 发现混合搜索操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - HybridSearchParams 默认值验证
//! - fuse_rrf 的各种边界情况
//! - oversample_count 的溢出保护
//! - 空 sparse/dense 列表
//! - 重复 ID 处理
//! - 分数边界（NaN, Inf, 负数）
//! - top_k 边界
//! - rrf_k 边界
//! - oversample 边界

use pks_db::executor::hybrid_search::{HybridSearchParams, HybridSearchResult, fuse_rrf, oversample_count};

#[test]
fn bug_21_2801_hybrid_search_params_default() {
    /// BUG-21-2801: HybridSearchParams 默认值验证
    /// 测试目标：验证默认值符合预期
    let params = HybridSearchParams::default();

    assert_eq!(params.top_k, 10);
    assert_eq!(params.rrf_k, 60);
    assert_eq!(params.oversample, 3);
}

#[test]
fn bug_21_2802_fuse_rrf_with_empty_sparse() {
    /// BUG-21-2802: 空 sparse 列表的 fuse_rrf
    /// 测试目标：验证系统对空 sparse 列表的处理能力
    let sparse: &[(u64, f32)] = &[];
    let dense = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 空 sparse 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2803_fuse_rrf_with_empty_dense() {
    /// BUG-21-2803: 空 dense 列表的 fuse_rrf
    /// 测试目标：验证系统对空 dense 列表的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense: &[(u64, f32)] = &[];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 空 dense 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2804_fuse_rrf_with_both_empty() {
    /// BUG-21-2804: 两个空列表的 fuse_rrf
    /// 测试目标：验证系统对两个空列表的处理能力
    let sparse: &[(u64, f32)] = &[];
    let dense: &[(u64, f32)] = &[];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 两个空列表应该返回空结果
    assert!(result.is_empty());
}

#[test]
fn bug_21_2805_fuse_rrf_with_single_sparse() {
    /// BUG-21-2805: 单元素 sparse 列表的 fuse_rrf
    /// 测试目标：验证系统对单元素列表的处理能力
    let sparse = &[(1u64, 0.9f32)];
    let dense = &[(1u64, 0.8f32), (2u64, 0.7f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 单元素不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2806_fuse_rrf_with_single_dense() {
    /// BUG-21-2806: 单元素 dense 列表的 fuse_rrf
    /// 测试目标：验证系统对单元素列表的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 单元素不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2807_fuse_rrf_with_duplicate_ids() {
    /// BUG-21-2807: 重复 ID 的 fuse_rrf
    /// 测试目标：验证系统对重复 ID 的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 重复 ID 应该被正确融合
    assert!(!result.is_empty());
    // 结果中不应该有重复 ID
    let ids: Vec<_> = result.iter().map(|r| r.id).collect();
    let unique_ids: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(ids.len(), unique_ids.len());
}

#[test]
fn bug_21_2808_fuse_rrf_with_nan_score() {
    /// BUG-21-2808: NaN 分数的 fuse_rrf
    /// 测试目标：验证系统对 NaN 分数的处理能力
    let sparse = &[(1u64, f32::NAN), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // NaN 分数不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2809_fuse_rrf_with_inf_score() {
    /// BUG-21-2809: 无穷大分数的 fuse_rrf
    /// 测试目标：验证系统对无穷大分数的处理能力
    let sparse = &[(1u64, f32::INFINITY), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // Inf 分数不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2810_fuse_rrf_with_negative_score() {
    /// BUG-21-2810: 负数分数的 fuse_rrf
    /// 测试目标：验证系统对负数分数的处理能力
    let sparse = &[(1u64, -0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, -0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 负数分数不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2811_fuse_rrf_with_zero_top_k() {
    /// BUG-21-2811: top_k=0 的 fuse_rrf
    /// 测试目标：验证系统对零 top_k 的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams {
        top_k: 0,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // top_k=0 应该返回空结果
    assert!(result.is_empty());
}

#[test]
fn bug_21_2812_fuse_rrf_with_very_large_top_k() {
    /// BUG-21-2812: 超大 top_k 的 fuse_rrf
    /// 测试目标：验证系统对超大 top_k 的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams {
        top_k: usize::MAX,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // 超大 top_k 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2813_fuse_rrf_with_zero_rrf_k() {
    /// BUG-21-2813: rrf_k=0 的 fuse_rrf
    /// 测试目标：验证系统对零 rrf_k 的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams {
        rrf_k: 0,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // rrf_k=0 不应该 panic（虽然有除零风险，但应该被保护）
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2814_fuse_rrf_with_very_large_rrf_k() {
    /// BUG-21-2814: 超大 rrf_k 的 fuse_rrf
    /// 测试目标：验证系统对超大 rrf_k 的处理能力
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams {
        rrf_k: u32::MAX,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // 超大 rrf_k 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2815_oversample_count_with_zero_k() {
    /// BUG-21-2815: k=0 的 oversample_count
    /// 测试目标：验证系统对零 k 的处理能力
    let result = oversample_count(0, 3);

    // k=0 应该返回 0
    assert_eq!(result, 0);
}

#[test]
fn bug_21_2816_oversample_count_with_zero_oversample() {
    /// BUG-21-2816: oversample=0 的 oversample_count
    /// 测试目标：验证系统对零 oversample 的处理能力
    let result = oversample_count(10, 0);

    // oversample=0 应该返回 0
    assert_eq!(result, 0);
}

#[test]
fn bug_21_2817_oversample_count_with_both_max() {
    /// BUG-21-2817: 两个最大值的 oversample_count
    /// 测试目标：验证系统的溢出保护
    let result = oversample_count(usize::MAX, usize::MAX);

    // 应该使用 saturating_mul 保护，不会 panic
    // 结果应该是 usize::MAX
    assert_eq!(result, usize::MAX);
}

#[test]
fn bug_21_2818_oversample_count_with_large_values() {
    /// BUG-21-2818: 大数值的 oversample_count
    /// 测试目标：验证系统对大数值的处理能力
    let result = oversample_count(10000, 10000);

    // 大数值不应该 panic
    assert!(result >= 10000);
}

#[test]
fn bug_21_2819_oversample_count_basic() {
    /// BUG-21-2819: oversample_count 基本功能验证
    /// 测试目标：验证基本计算正确性
    let result = oversample_count(10, 3);

    assert_eq!(result, 30);
}

#[test]
fn bug_21_2820_fuse_rrf_result_sorting() {
    /// BUG-21-2820: fuse_rrf 结果排序验证
    /// 测试目标：验证结果按分数降序排列
    let sparse = &[(3u64, 0.9f32), (2u64, 0.8f32), (1u64, 0.7f32)];
    let dense = &[(1u64, 0.95f32), (2u64, 0.85f32), (3u64, 0.75f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 验证结果按分数降序排列
    for i in 1..result.len() {
        assert!(result[i-1].score >= result[i].score);
    }
}

#[test]
fn bug_21_2821_fuse_rrf_with_max_f32_score() {
    /// BUG-21-2821: 最大 f32 分数的 fuse_rrf
    /// 测试目标：验证系统对最大 f32 分数的处理能力
    let sparse = &[(1u64, f32::MAX), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // MAX f32 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2822_fuse_rrf_with_min_f32_score() {
    /// BUG-21-2822: 最小 f32 分数的 fuse_rrf
    /// 测试目标：验证系统对最小 f32 分数的处理能力
    let sparse = &[(1u64, f32::MIN), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // MIN f32 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2823_fuse_rrf_with_zero_id() {
    /// BUG-21-2823: 零 ID 的 fuse_rrf
    /// 测试目标：验证系统对零 ID 的处理能力
    let sparse = &[(0u64, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(0u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 零 ID 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2824_fuse_rrf_with_max_id() {
    /// BUG-21-2824: 最大 ID 的 fuse_rrf
    /// 测试目标：验证系统对最大 ID 的处理能力
    let sparse = &[(u64::MAX, 0.9f32), (2u64, 0.8f32)];
    let dense = &[(u64::MAX, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 最大 ID 不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2825_fuse_rrf_with_many_results() {
    /// BUG-21-2825: 大量结果的 fuse_rrf
    /// 测试目标：验证系统对大量结果的处理能力
    let mut sparse = Vec::new();
    let mut dense = Vec::new();

    for i in 0..1000 {
        sparse.push((i as u64, 0.9f32));
        dense.push((i as u64, 0.8f32));
    }

    let params = HybridSearchParams::default();
    let result = fuse_rrf(&sparse, &dense, &params);

    // 大量结果不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2826_fuse_rrf_with_oversample_greater_than_results() {
    /// BUG-21-2826: oversample 大于结果数的 fuse_rrf
    /// 测试目标：验证系统对 oversample 大于结果数的处理能力
    let sparse = &[(1u64, 0.9f32)];
    let dense = &[(2u64, 0.8f32)];
    let params = HybridSearchParams {
        top_k: 10,
        oversample: 100,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // oversample 大于结果数不应该 panic
    assert!(!result.is_empty());
    // 结果数不应超过实际结果
    assert!(result.len() <= 2);
}

#[test]
fn bug_21_2827_hybrid_search_result_equality() {
    /// BUG-21-2827: HybridSearchResult 相等性验证
    /// 测试目标：验证结果项的相等性比较
    let result1 = HybridSearchResult {
        id: 1,
        score: 0.9,
    };
    let result2 = HybridSearchResult {
        id: 1,
        score: 0.9,
    };
    let result3 = HybridSearchResult {
        id: 1,
        score: 0.8,
    };

    // 相同 ID 和分数应该相等
    assert_eq!(result1, result2);
    // 不同分数应该不相等
    assert_ne!(result1, result3);
}

#[test]
fn bug_21_2828_fuse_rrf_with_negative_inf() {
    /// BUG-21-2828: 负无穷大分数的 fuse_rrf
    /// 测试目标：验证系统对负无穷大分数的处理能力
    let sparse = &[(1u64, f32::NEG_INFINITY), (2u64, 0.8f32)];
    let dense = &[(1u64, 0.7f32), (2u64, 0.6f32)];
    let params = HybridSearchParams::default();

    let result = fuse_rrf(sparse, dense, &params);

    // 负无穷大不应该 panic
    assert!(!result.is_empty());
}

#[test]
fn bug_21_2829_oversample_count_saturation() {
    /// BUG-21-2829: oversample_count 饱和行为验证
    /// 测试目标：验证 saturating_mul 的饱和行为
    let k = usize::MAX / 2 + 1;
    let oversample = 2;

    let result = oversample_count(k, oversample);

    // 应该饱和到 usize::MAX
    assert_eq!(result, usize::MAX);
}

#[test]
fn bug_21_2830_fuse_rrf_top_k_truncation() {
    /// BUG-21-2830: fuse_rrf top_k 截断验证
    /// 测试目标：验证 top_k 截断的正确性
    let sparse = &[(1u64, 0.9f32), (2u64, 0.8f32), (3u64, 0.7f32)];
    let dense = &[(4u64, 0.95f32), (5u64, 0.85f32), (6u64, 0.75f32)];
    let params = HybridSearchParams {
        top_k: 2,
        ..Default::default()
    };

    let result = fuse_rrf(sparse, dense, &params);

    // 结果数应该不超过 top_k
    assert!(result.len() <= 2);
}
