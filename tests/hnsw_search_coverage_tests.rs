//! hnsw/search.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/vector/hnsw/search.rs（~260 行）。
//! 覆盖 search / search_with_ef / search_filtered（高选择率 overfetch + 低选择率 dabs_filtered）+
//! compute_ada_ef 的全部分支。

use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

/// 构造小规模 HnswConfig
fn cfg(dim: usize) -> HnswConfig {
    let mut c = HnswConfig::default();
    c.dim = dim;
    c.m = 4;
    c.m0 = 4;
    c.ef_construction = 16;
    c.ef_search = 16;
    c.metric = DistanceMetric::L2;
    c
}

/// 填充索引：dim=4 正交单位向量
fn make_index(n: usize) -> HnswIndex {
    let mut idx = HnswIndex::new(cfg(4));
    for i in 0..n {
        let v = vec![
            if i & 1 != 0 { 10.0 } else { 0.0 },
            if i & 2 != 0 { 10.0 } else { 0.0 },
            if i & 4 != 0 { 10.0 } else { 0.0 },
            if i & 8 != 0 { 10.0 } else { 0.0 },
        ];
        idx.insert(i as u64, v);
    }
    idx
}

// ========================================================================
// search — 空索引 / 单元素 / 多元素
// ========================================================================

/// 空索引 search 返回空。
#[test]
fn search_empty_index_returns_empty() {
    let idx = HnswIndex::new(cfg(4));
    let result = idx.search(&[1.0, 0.0, 0.0, 0.0], 5);
    assert!(result.is_empty());
}

/// 单元素索引 search 返回该元素。
#[test]
fn search_single_element_returns_it() {
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(42, vec![1.0, 0.0, 0.0, 0.0]);
    let result = idx.search(&[1.0, 0.0, 0.0, 0.0], 1);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 42);
}

/// 多元素索引 search 返回 k 个最近邻。
#[test]
fn search_multiple_returns_k_results() {
    let idx = make_index(10);
    let result = idx.search(&[10.0, 0.0, 0.0, 0.0], 3);
    assert_eq!(result.len(), 3);
}

/// k > 节点数时返回全部节点。
#[test]
fn search_k_exceeds_nodes_returns_all() {
    let idx = make_index(5);
    let result = idx.search(&[0.0, 0.0, 0.0, 0.0], 100);
    assert_eq!(result.len(), 5);
}

// ========================================================================
// search_with_ef — 固定 ef 搜索
// ========================================================================

/// search_with_ef 在空索引上返回空。
#[test]
fn search_with_ef_empty_returns_empty() {
    let idx = HnswIndex::new(cfg(4));
    let result = idx.search_with_ef(&[1.0, 0.0, 0.0, 0.0], 5, 32);
    assert!(result.is_empty());
}

/// search_with_ef 在多元素索引上返回结果。
#[test]
fn search_with_ef_multiple_returns_results() {
    let idx = make_index(8);
    let result = idx.search_with_ef(&[10.0, 0.0, 0.0, 0.0], 3, 32);
    assert_eq!(result.len(), 3);
}

/// search_with_ef 与 search 结果一致性（小索引上）。
#[test]
fn search_with_ef_consistent_with_search() {
    let idx = make_index(8);
    let r1 = idx.search(&[0.0, 0.0, 0.0, 0.0], 3);
    let r2 = idx.search_with_ef(&[0.0, 0.0, 0.0, 0.0], 3, 64);
    // 两者结果数应相同
    assert_eq!(r1.len(), r2.len());
}

// ========================================================================
// search_filtered — 高选择率（>30%）overfetch 路径
// ========================================================================

/// 过滤匹配全部 → 高选择率 → overfetch 路径。
#[test]
fn search_filtered_high_selectivity_all_match() {
    let idx = make_index(10);
    let result = idx.search_filtered(&[0.0, 0.0, 0.0, 0.0], 3, |_| true);
    assert_eq!(result.len(), 3);
}

/// 过滤匹配大部分 → overfetch 路径。
#[test]
fn search_filtered_high_selectivity_most_match() {
    let idx = make_index(10);
    // 匹配 8/10 = 80% → overfetch
    let result = idx.search_filtered(&[0.0, 0.0, 0.0, 0.0], 3, |id| id < 8);
    assert!(!result.is_empty());
}

// ========================================================================
// search_filtered — 低选择率（≤30%）dabs_filtered 路径
// ========================================================================

/// 过滤匹配少数 → 低选择率 → dabs_filtered 路径。
#[test]
fn search_filtered_low_selectivity_few_match() {
    let idx = make_index(10);
    // 匹配 2/10 = 20% → dabs_filtered
    let result = idx.search_filtered(&[0.0, 0.0, 0.0, 0.0], 1, |id| id < 2);
    assert!(!result.is_empty());
}

/// 过滤无匹配 → 0% 选择率 → dabs_filtered。
#[test]
fn search_filtered_zero_selectivity() {
    let idx = make_index(10);
    let result = idx.search_filtered(&[0.0, 0.0, 0.0, 0.0], 3, |_| false);
    assert!(result.is_empty());
}

/// 空索引 search_filtered 返回空。
#[test]
fn search_filtered_empty_index() {
    let idx = HnswIndex::new(cfg(4));
    let result = idx.search_filtered(&[1.0, 0.0, 0.0, 0.0], 3, |_| true);
    assert!(result.is_empty());
}

// ========================================================================
// compute_ada_ef 分支（通过 search 间接）
// ========================================================================

/// 大量数据 + 查询触发 ada_ef 计算。
#[test]
fn search_triggers_ada_ef_computation() {
    let idx = make_index(50);
    let result = idx.search(&[10.0, 10.0, 10.0, 10.0], 5);
    assert!(!result.is_empty());
}

/// ada_ef 在 0 节点时返回 base_ef。
#[test]
fn search_zero_nodes_uses_base_ef() {
    let idx = HnswIndex::new(cfg(4));
    // 空索引 → compute_ada_ef 返回 base_ef → search_impl 返回空
    let result = idx.search(&[1.0, 0.0, 0.0, 0.0], 5);
    assert!(result.is_empty());
}

// ========================================================================
// 不变量（proptest）
// ========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：search 结果数 ≤ k 且 ≤ 节点数。
    #[test]
    fn search_result_never_exceeds_k_or_n(
        n in 1usize..30,
        k in 1usize..20,
    ) {
        let idx = make_index(n);
        let result = idx.search(&[5.0, 5.0, 5.0, 5.0], k);
        let max = n.min(k);
        prop_assert!(result.len() <= max, "结果数 {} 应 ≤ {}", result.len(), max);
    }

    /// 不变量：search_with_ef 结果数 ≤ k 且 ≤ 节点数。
    #[test]
    fn search_with_ef_result_bounded(
        n in 1usize..30,
        k in 1usize..15,
        ef in 1usize..64,
    ) {
        let idx = make_index(n);
        let result = idx.search_with_ef(&[5.0, 5.0, 5.0, 5.0], k, ef);
        let max = n.min(k);
        prop_assert!(result.len() <= max);
    }
}
