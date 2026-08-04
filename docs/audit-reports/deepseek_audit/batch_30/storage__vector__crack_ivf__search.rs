//! CrackIVF 搜索模块
//!
//! 实现成熟度: [Partial]
//!
//! 实现自适应 top-K 最近邻搜索逻辑：
//! 1. 全局暴力搜索（未裂开时）
//! 2. 分区级搜索（已裂开后：找最近 nprobe 个分区 → 暴力搜索 → 触发裂开）

use super::core::CrackIvfIndex;
use crate::storage::vector::distance::distance;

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
    ) -> Vec<(crate::storage::vector::hnsw::VectorId, f32)> {
        if self.vectors.is_empty() {
            return vec![];
        }

        self.query_count += 1;

        if self.partitions.len() <= 1
            && self
                .partitions
                .first()
                .is_none_or(|p| p.members.len() < self.config.split_threshold)
        {
            // 全局暴力搜索（尚未裂开）
            let mut results: Vec<(crate::storage::vector::hnsw::VectorId, f32)> = self
                .vectors
                .iter()
                .map(|(id, vec)| (*id, distance(query, vec, self.config.metric)))
                .collect();
            results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);

            // 第一次查询后触发初始裂开
            if self.query_count == 1 && self.vectors.len() >= self.config.split_threshold {
                self.crack_all();
            }

            return results;
        }

        // 找最近的 nprobe 个分区
        let probe_ids = self.find_probe_partitions(query);

        // 在这些分区中搜索
        let mut candidates: Vec<(crate::storage::vector::hnsw::VectorId, f32)> = Vec::new();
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
        for &pid in &probe_ids {
            self.try_crack_partition(pid);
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
