//! 向量搜索辅助方法（从 search.rs 拆分）
//!
//! 将 query_features_fingerprint 工具函数和 batch_search 方法独立存放。

use super::SearchResult;
use super::core::VectorStore;

/// 将查询特征向量转为字节指纹（用于 Region QF 索引）
pub(super) fn query_features_fingerprint(features: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(features.len() * 4);
    for f in features {
        bytes.extend_from_slice(&f.to_le_bytes());
    }
    bytes
}

impl VectorStore {
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<SearchResult>> {
        let tuning = self.self_learning.recommend_params(
            &super::super::self_learning::workload::WorkloadProfile {
                avg_dim: if queries.is_empty() {
                    0
                } else {
                    queries[0].len()
                },
                avg_k: k,
                filter_ratio: self.recent_filter_ratio(),
                qps: self.estimated_qps(),
                total_vectors: self.len(),
                read_ratio: 0.8,
            },
        );
        let start = std::time::Instant::now();
        // A5: 消费 tuning.ef_search — 有推荐值时逐查询应用 ef 覆盖，否则走批量路径
        let all_results = if tuning.ef_search > 0 {
            let ef = Some(tuning.ef_search);
            queries
                .iter()
                .map(|q| self.router.search_with_ef(q, k, ef))
                .collect()
        } else {
            self.router.batch_search(queries, k)
        };
        let latency_us = start.elapsed().as_micros() as u64;
        let per_query_latency = latency_us / queries.len().max(1) as u64;
        self.record_query_latency(per_query_latency);
        let total_vectors = self.len();
        let mut final_results = Vec::with_capacity(queries.len());
        for (i, raw) in all_results.into_iter().enumerate() {
            let result_count = raw.len();
            let accuracy = if result_count >= k {
                0.95
            } else {
                result_count as f32 / k.max(1) as f32
            };
            self.self_learning.feedback_query(
                crate::storage::vector::self_learning::QueryOutcome {
                    dim: queries[i].len(),
                    k,
                    has_filter: false,
                    filter_count: 0,
                    strategy: "batch_search",
                    latency_us: per_query_latency,
                    result_count,
                    accuracy,
                    total_vectors,
                },
            );
            final_results.push(
                raw.into_iter()
                    .map(|(id, score)| SearchResult { id, score })
                    .collect(),
            );
        }
        final_results
    }
}
