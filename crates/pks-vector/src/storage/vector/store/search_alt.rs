//! 替代搜索引擎接入
//!
//! 提供 LEANN 低存储搜索和 SHG 层级快捷导航搜索的 store 层封装。
//! 这些搜索变体通过 EngineRouter 转发到 HNSW 底层实现。

use super::SearchResult;
use super::core::VectorStore;

impl VectorStore {
    /// LEANN 低存储搜索（MLSys 2026）
    ///
    /// 轻量级 ANN 搜索，存储开销极低，适合嵌入式场景。
    /// 搜索后自动反馈延迟数据到 SelfLearning 引擎。
    pub fn search_leann(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let start = std::time::Instant::now();
        let raw = self.router.search_leann(query, k);
        let latency_us = start.elapsed().as_micros() as u64;

        self.self_learning
            .feedback_query(crate::vector::self_learning::QueryOutcome {
                dim: query.len(),
                k,
                has_filter: false,
                filter_count: 0,
                strategy: "search_leann",
                latency_us,
                result_count: raw.len(),
                accuracy: 1.0,
                total_vectors: self.len(),
            });
        raw.into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// SHG 层级快捷导航搜索（VLDB 2025）
    ///
    /// Shortcut-Hierarchy Graph，通过预建快捷路径加速图导航。
    /// 搜索后自动反馈延迟数据到 SelfLearning 引擎。
    pub fn search_shg(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let start = std::time::Instant::now();
        let raw = self.router.search_shg(query, k);
        let latency_us = start.elapsed().as_micros() as u64;

        self.self_learning
            .feedback_query(crate::vector::self_learning::QueryOutcome {
                dim: query.len(),
                k,
                has_filter: false,
                filter_count: 0,
                strategy: "search_shg",
                latency_us,
                result_count: raw.len(),
                accuracy: 1.0,
                total_vectors: self.len(),
            });
        raw.into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// CrackIVF 冷启动裂变搜索（VLDB 2025）
    ///
    /// 查询驱动的自适应分区搜索，零索引初始化时间。
    /// 每次搜索后自动"裂开"空间，逐步优化分区。
    /// 适合冷启动场景：数据刚导入、HNSW 图还未充分构建时。
    pub fn search_crack_ivf(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        let start = std::time::Instant::now();
        let raw = self.router.search_crack_ivf(query, k);
        let latency_us = start.elapsed().as_micros() as u64;

        self.self_learning
            .feedback_query(crate::vector::self_learning::QueryOutcome {
                dim: query.len(),
                k,
                has_filter: false,
                filter_count: 0,
                strategy: "search_crack_ivf",
                latency_us,
                result_count: raw.len(),
                accuracy: 1.0,
                total_vectors: self.len(),
            });
        raw.into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }
}

#[cfg(test)]
mod search_alt_tests {
    use super::super::core::VectorStore;

    fn populated_store() -> VectorStore {
        let mut s = VectorStore::new(4);
        s.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
        s.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);
        s.insert(3, vec![0.9, 0.1, 0.0, 0.0], None);
        s
    }

    #[test]
    fn search_leann_returns_ranked_results() {
        let mut s = populated_store();
        let hits = s.search_leann(&[1.0, 0.0, 0.0, 0.0], 2);
        assert!(!hits.is_empty() && hits.len() <= 2, "{hits:?}");
        // 与查询向量平行的 id=1 必须排第一
        assert_eq!(hits[0].id, 1, "{hits:?}");
        assert!(hits[0].score.is_finite());
    }

    #[test]
    fn search_leann_empty_store_no_panic() {
        let mut s = VectorStore::new(4);
        assert!(s.search_leann(&[1.0, 0.0, 0.0, 0.0], 3).is_empty());
    }

    #[test]
    fn search_shg_returns_ranked_results() {
        let mut s = populated_store();
        let hits = s.search_shg(&[0.0, 1.0, 0.0, 0.0], 2);
        assert!(!hits.is_empty() && hits.len() <= 2, "{hits:?}");
        assert_eq!(hits[0].id, 2, "{hits:?}");
    }

    #[test]
    fn search_shg_empty_store_no_panic() {
        let mut s = VectorStore::new(4);
        assert!(s.search_shg(&[0.0, 1.0, 0.0, 0.0], 3).is_empty());
    }

    #[test]
    fn search_crack_ivf_returns_results_cold_start() {
        // 冷启动语义：零索引初始化、查询驱动裂变——首查即须有结果不 panic
        let mut s = populated_store();
        let hits = s.search_crack_ivf(&[0.9, 0.1, 0.0, 0.0], 3);
        assert!(!hits.is_empty() && hits.len() <= 3, "{hits:?}");
        assert!(hits.iter().all(|h| h.score.is_finite()));
    }

    #[test]
    fn search_crack_ivf_empty_store_no_panic() {
        let mut s = VectorStore::new(4);
        assert!(s.search_crack_ivf(&[1.0, 0.0, 0.0, 0.0], 2).is_empty());
    }
}
