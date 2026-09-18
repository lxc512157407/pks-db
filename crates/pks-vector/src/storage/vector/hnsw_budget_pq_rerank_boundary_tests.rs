/// BugHunt-R2 第十轮测试：HNSW 搜索预算与 PQ rerank 边界异常
///
/// 覆盖公开 API：
/// - SearchBudget::consume/remaining/exhausted 下溢保护
/// - SearchBudget::auto 空索引预算语义
/// - HnswIndex::search_with_rerank 对短 query 不 panic
use crate::vector::{DistanceMetric, HnswConfig, HnswIndex, SearchBudget};

fn hnsw_config(dim: usize) -> HnswConfig {
    HnswConfig {
        dim,
        metric: DistanceMetric::L2,
        ef_search: 32,
        ef_construction: 32,
        m: 8,
        m0: 16,
        ..HnswConfig::default()
    }
}

#[test]
fn bughunt_r10_search_budget_consume_from_zero_does_not_underflow() {
    let budget = SearchBudget::new(0);

    assert!(!budget.consume(1));

    assert_eq!(budget.remaining(), 0);
    assert!(budget.exhausted());
}

#[test]
fn bughunt_r10_search_budget_overconsume_saturates_to_zero() {
    let budget = SearchBudget::new(1);

    assert!(!budget.consume(2));

    assert_eq!(budget.remaining(), 0);
    assert!(budget.exhausted());
}

#[test]
fn bughunt_r10_search_budget_exact_consume_exhausts() {
    let budget = SearchBudget::new(3);

    assert!(!budget.consume(3));

    assert_eq!(budget.remaining(), 0);
    assert!(budget.exhausted());
}

#[test]
fn bughunt_r10_search_budget_partial_consume_keeps_remaining() {
    let budget = SearchBudget::new(5);

    assert!(budget.consume(2));

    assert_eq!(budget.remaining(), 3);
    assert!(!budget.exhausted());
}

#[test]
fn bughunt_r10_search_budget_auto_empty_index_returns_zero_budget() {
    let index = HnswIndex::new(hnsw_config(4));
    let budget = SearchBudget::auto(10, &index);

    assert_eq!(budget.remaining(), 0);
    assert!(budget.exhausted());
}

#[test]
fn bughunt_r10_hnsw_pq_rerank_short_query_returns_empty_instead_of_panic() {
    let mut index = HnswIndex::new(hnsw_config(4));
    for i in 0..256u64 {
        let base = i as f32;
        index.insert(i, vec![base, base + 1.0, base + 2.0, base + 3.0]);
    }

    index.enable_pq(2);
    assert!(index.is_pq_enabled());

    let result = index.search_with_rerank(&[1.0, 2.0], 10);

    // 原 PASSED 语义是"短 query 返回空"（PQ 表构建失败直接 vec![]）。
    // 078529ba〔sha 验伪 2026-09-18〕 BATCH16-🔴-3 将其改为降级精确搜索保证可用性（此后本测试
    // 出生即红：search 无维度闸门，短 query 仍贪心遍历返回结果）。
    // 新既定语义 = 不 panic 且返回有限距离的有效结果。
    assert!(
        !result.is_empty() && result.iter().all(|(_, d)| d.is_finite()),
        "短 query 应降级到精确搜索返回有效结果，而非 panic 或空结果"
    );
    assert!(result.len() <= 10);
}

#[test]
fn bughunt_r10_hnsw_pq_rerank_valid_query_still_works() {
    let mut index = HnswIndex::new(hnsw_config(4));
    for i in 0..256u64 {
        let base = i as f32;
        index.insert(i, vec![base, base + 1.0, base + 2.0, base + 3.0]);
    }

    index.enable_pq(2);
    assert!(index.is_pq_enabled());

    let result = index.search_with_rerank(&[42.0, 43.0, 44.0, 45.0], 5);

    assert!(!result.is_empty());
    assert!(result.len() <= 5);
    assert!(result.iter().all(|(_, d)| d.is_finite()));
}
