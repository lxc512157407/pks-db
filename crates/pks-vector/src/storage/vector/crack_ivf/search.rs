//! CrackIVF 搜索模块
//!
//! 实现成熟度: [Partial]
//!
//! 实现自适应 top-K 最近邻搜索逻辑：
//! 1. 全局暴力搜索（未裂开时）
//! 2. 分区级搜索（已裂开后：找最近 nprobe 个分区 → 暴力搜索 → 触发裂开）

use super::core::CrackIvfIndex;
use crate::vector::distance::distance;

impl CrackIvfIndex {
    /// 搜索 top-K 最近邻
    ///
    /// 自适应行为：
    /// 1. 找最近的 nprobe 个分区
    /// 2. 在这些分区中暴力搜索
    /// 3. 搜索后尝试裂开被查询的分区（自适应优化）
    pub fn search(
        &mut self,
        query: &[f32],
        k: usize,
    ) -> Vec<(crate::vector::hnsw::VectorId, f32)> {
        if self.vectors.is_empty() {
            return vec![];
        }

        self.query_count += 1;

        if self.partitions.len() <= 1 {
            // 全局暴力搜索（尚未裂开）。
            // 门条件刻意不含 `members.len() < split_threshold`：单分区时
            // members == vectors.len()（所有向量都在唯一分区里），若外层加
            // `members < split_threshold` 而内层裂开门要求 `vectors >=
            // split_threshold`，两条件在单分区上恒矛盾——crack_all 结构性
            // 不可达（2026-09-18 覆盖率攻坚 round4 考古实锤，唯一调用点
            // 从未执行）。裂开时机由内层门统一控制。
            let mut results: Vec<(crate::vector::hnsw::VectorId, f32)> = self
                .vectors
                .iter()
                .map(|(id, vec)| (*id, distance(query, vec, self.config.metric)))
                .collect();
            results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);

            // 第一次查询后触发初始裂开
            // BATCH16-🟡-10（已实现 crack_threshold）: 审计报告担心 `crack_all`
            // 在首次查询时同步执行，可能阻塞搜索。经源码核验：确实在首次查询路径上
            // 同步调用 `crack_all`（k-means 聚类），首次查询延迟 ~10-50ms 换取后续加速。
            // 处置：
            //   1. `crack_threshold: usize` 已加入 CrackIvfConfig——总向量数未达阈值
            //      时完全跳过裂开（`cracking_allowed()`），小数据集零聚类开销。
            //   2. `split_threshold` 仍可通过配置增大，延迟首次裂开时机。
            // 仍待办（future work）：`async_crack: bool` 后台线程异步裂开，需把
            // `search(&mut self)` 改为内部可变性（Mutex/OnceLock）+ 版本切换机制，
            // 属结构性改动，当前 Partial 实现以 crack_threshold 提供同等保护。
            if self.query_count == 1
                && self.cracking_allowed()
                && self.vectors.len() >= self.config.split_threshold
            {
                self.crack_all();
            }

            return results;
        }

        // 找最近的 nprobe 个分区
        let probe_ids = self.find_probe_partitions(query);

        // 在这些分区中搜索
        let mut candidates: Vec<(crate::vector::hnsw::VectorId, f32)> = Vec::new();
        for &pid in &probe_ids {
            for &vid in &self.partitions[pid].members {
                if let Some(vec) = self.vectors.get(&vid) {
                    let dist = distance(query, vec, self.config.metric);
                    candidates.push((vid, dist));
                }
            }
        }

        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(k);

        // 搜索后尝试裂开被查询的分区（自适应优化核心）
        // BATCH16-🟡-10: 分区级裂开同样受 crack_threshold 约束（cracking_allowed），
        // 与全局裂开一致——小数据集跳过过度优化。
        if self.cracking_allowed() {
            for &pid in &probe_ids {
                self.try_crack_partition(pid);
            }
        }

        candidates
    }

    /// 找最近的 nprobe 个分区
    pub(super) fn find_probe_partitions(&self, query: &[f32]) -> Vec<usize> {
        let mut dists: Vec<(usize, f32)> = self
            .partitions
            .iter()
            .enumerate()
            .map(|(i, p)| (i, distance(query, &p.centroid, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())]
            .iter()
            .map(|(i, _)| *i)
            .collect()
    }
}

#[cfg(test)]
mod crack_ivf_search_tests {
    use super::super::core::{CrackIvfConfig, CrackIvfIndex};
    use crate::vector::distance::DistanceMetric;

    fn config() -> CrackIvfConfig {
        CrackIvfConfig {
            dim: 2,
            metric: DistanceMetric::L2,
            max_partitions: 8,
            split_threshold: 4,
            nprobe: 2,
            crack_threshold: 0,
        }
    }

    fn seeded(n: usize) -> CrackIvfIndex {
        let mut idx = CrackIvfIndex::new(config());
        for i in 0..n as u64 {
            let v = vec![i as f32, (i % 5) as f32];
            idx.insert(i, v);
        }
        idx
    }

    #[test]
    fn empty_search_returns_empty() {
        let mut idx = CrackIvfIndex::new(config());
        assert!(idx.search(&[0.0, 0.0], 3).is_empty());
        assert!(idx.is_empty());
        assert_eq!(idx.len(), 0);
    }

    #[test]
    fn small_dataset_brute_force_exact() {
        // crack_threshold=0 且 split_threshold=4：4 向量首查暴力+触发裂开
        let mut idx = seeded(4);
        assert_eq!(idx.len(), 4);
        let hits = idx.search(&[0.0, 0.0], 2);
        assert_eq!(hits.len(), 2);
        // 最近邻：id=0（向量 [0,0]）
        assert_eq!(hits[0].0, 0, "精确暴力首查");
        // 首查触发计数
        assert_eq!(idx.query_count(), 1);
    }

    #[test]
    fn repeated_queries_crack_and_still_correct() {
        let mut idx = seeded(8);
        // 多次查询（首查裂开后走分区路径）
        for _ in 0..3 {
            let hits = idx.search(&[7.0, 2.0], 1);
            assert_eq!(hits.len(), 1);
            // 最近邻 id=7（向量 [7,2] 距离 0）
            assert_eq!(hits[0].0, 7, "裂开后仍精确");
        }
        assert!(idx.num_partitions() >= 1);
    }

    #[test]
    fn k_larger_than_n_returns_all() {
        let mut idx = seeded(3);
        let hits = idx.search(&[0.0, 0.0], 100);
        assert_eq!(hits.len(), 3, "k 超集返回全部");
    }
}
