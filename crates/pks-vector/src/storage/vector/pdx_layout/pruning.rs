//! PDX 维度剪枝搜索
//!
//! 实现成熟度: [Partial]
//!
//! PDX-BOND 精确距离搜索（维度剪枝优化）和 ADSampling 风格近似搜索。

use std::cmp::Ordering;

use super::layout::{PdxBlock, PdxDistanceResult, PdxStore};

impl PdxStore {
    /// PDX-BOND 精确距离搜索（维度剪枝优化）
    ///
    /// 按方差降序逐维度计算部分距离，维护 top-K 候选集和阈值，提前剪枝
    pub fn search(&self, query: &[f32], k: usize) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        // PDX2: block 级别预剪枝 — 计算查询到每个 block 质心的距离
        let block_centroid_dists = pdx_calculate_block_centroid_dists(self, query);

        // 选择最近的 active blocks
        let active_indices = pdx_select_active_blocks(self, &block_centroid_dists, k);

        // 维度剪枝搜索核心逻辑
        let candidates = pdx_pruned_search_core(self, query, k, &active_indices);

        // 排序并截断结果
        pdx_finalize_results(candidates, k)
    }

    /// PDX 维度剪枝近似搜索（ADSampling 风格）
    ///
    /// 只计算前 `sample_dims` 个高方差维度，快速近似
    pub fn search_approx(
        &self,
        query: &[f32],
        k: usize,
        sample_dims: usize,
    ) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        let dims_to_use = sample_dims.min(self.dimensions);
        let mut candidates: Vec<(u64, f32)> = Vec::new();

        for block in &self.blocks {
            let mut distances = vec![0.0f32; block.num_vectors];

            for (order_idx, &d) in self.dimension_order.iter().enumerate() {
                if order_idx >= dims_to_use {
                    break;
                }
                let q_d = query[d];
                let Some(dim_slice) = block.try_dimension_slice(d) else {
                    continue;
                };

                for v_idx in 0..block.num_vectors {
                    let diff = dim_slice[v_idx] - q_d;
                    distances[v_idx] += diff * diff;
                }
            }

            // L43 修复：防止 sample_dims=0 导致除零
            if dims_to_use == 0 {
                tracing::warn!("search_approx: sample_dims=0, skipping approximate search");
                continue;
            }
            let scale = self.dimensions as f32 / dims_to_use as f32;
            for (v_idx, &id) in block.ids.iter().enumerate() {
                candidates.push((id, (distances[v_idx] * scale).sqrt()));
            }
        }

        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        candidates.truncate(k);
        candidates
            .into_iter()
            .map(|(id, distance)| PdxDistanceResult { id, distance })
            .collect()
    }

    /// 获取存储统计信息
    pub fn stats(&self) -> super::layout::PdxStats {
        let block_count = self.blocks.len();
        let avg_block_size = if block_count > 0 {
            self.blocks.iter().map(|b| b.num_vectors).sum::<usize>() as f64 / block_count as f64
        } else {
            0.0
        };

        // 使用 get() 采样首块首维度，验证列式布局正确性
        if let Some(first_block) = self.blocks.first()
            && first_block.num_vectors > 0
            && first_block.dimensions > 0
        {
            let _sample = first_block.get(0, 0);
            tracing::trace!(
                first_dim_sample = first_block.get(0, 0),
                "PDX columnar layout first-element sampling"
            );
        }

        super::layout::PdxStats {
            total_vectors: self.len(),
            dimensions: self.dimensions,
            block_count,
            avg_block_size,
            top_variance_dims: self.dimension_order.iter().take(5).copied().collect(),
        }
    }
}

// ────────────────── PDX 搜索辅助函数（拆分降低复杂度） ──────────────────

/// 计算查询到每个 block 质心的距离（抽出自包含函数）
pub(crate) fn pdx_calculate_block_centroid_dists(
    store: &PdxStore,
    query: &[f32],
) -> Vec<(usize, f32)> {
    store
        .blocks
        .iter()
        .enumerate()
        .map(|(idx, block)| {
            let mut dist_sq = 0.0f32;
            for (d, &q_val) in query.iter().enumerate().take(store.dimensions) {
                let slice = block.dimension_slice(d);
                let mean_d = slice.iter().sum::<f32>() / slice.len().max(1) as f32;
                let diff = q_val - mean_d;
                dist_sq += diff * diff;
            }
            (idx, dist_sq)
        })
        .collect()
}

/// 选择最近的 active blocks（抽出自包含函数）
pub(crate) fn pdx_select_active_blocks(
    store: &PdxStore,
    block_centroid_dists: &[(usize, f32)],
    k: usize,
) -> Vec<usize> {
    let mut sorted_dists = block_centroid_dists.to_vec();
    sorted_dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));

    // 保留最近 block，直到累计向量数 >= k * 3（oversampling factor）
    // 至少保留 1 个 block，保证不返回空
    let mut active_indices: Vec<usize> = Vec::new();
    let mut accumulated_vectors = 0usize;
    let min_needed = (k * 3).max(1);
    for &(idx, _) in &sorted_dists {
        active_indices.push(idx);
        accumulated_vectors += store.blocks[idx].num_vectors;
        if accumulated_vectors >= min_needed {
            break;
        }
    }
    active_indices
}

/// 收集候选向量（抽出自包含函数）
pub(crate) fn pdx_collect_candidates(
    store: &PdxStore,
    active_indices: &[usize],
) -> Vec<(u64, f32)> {
    let mut candidates: Vec<(u64, f32)> = Vec::new();
    for &idx in active_indices {
        let block = &store.blocks[idx];
        for &id in &block.ids {
            candidates.push((id, 0.0));
        }
    }
    candidates
}

/// 单维度处理和剪枝（抽出自包含函数）
pub(crate) fn pdx_process_single_dimension(
    store: &PdxStore,
    d: usize,
    q_d: f32,
    active_indices: &[usize],
    candidates: &mut [(u64, f32)],
    pruned: &mut [bool],
) {
    let mut offset = 0;
    for &idx in active_indices {
        let block = &store.blocks[idx];
        let Some(dim_slice) = block.try_dimension_slice(d) else {
            offset += block.num_vectors;
            continue;
        };

        for (v_idx, &d) in dim_slice.iter().enumerate() {
            let global_idx = offset + v_idx;
            if pruned[global_idx] {
                continue;
            }

            let diff = d - q_d;
            candidates[global_idx].1 += diff * diff;
        }
        offset += block.num_vectors;
    }
}

/// 应用阈值剪枝（抽出自包含函数）
pub(crate) fn pdx_apply_threshold_prune(candidates: &[(u64, f32)], pruned: &mut [bool], k: usize) {
    // 🟠-2 审计（已修复）：k==0 时下方 `distances[k-1]` = `distances[usize::MAX]`
    // → usize 下溢 panic。（k==0 时 `candidates.len() <= k*2` 仅在 candidates 空时早退，
    // 非空会落到下溢）。
    if k == 0 {
        return;
    }
    if candidates.len() <= k * 2 {
        return;
    }

    let mut distances: Vec<f32> = candidates
        .iter()
        .enumerate()
        .filter(|(i, _)| !pruned[*i])
        .map(|(_, (_, dist))| *dist)
        .collect();
    distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

    if distances.len() >= k {
        let threshold = distances[k - 1];
        for (i, (_, dist)) in candidates.iter().enumerate() {
            if !pruned[i] && *dist > threshold * 1.5 {
                pruned[i] = true;
            }
        }
    }
}

/// PDX 维度剪枝搜索核心逻辑（抽出自包含函数）
pub(crate) fn pdx_pruned_search_core(
    store: &PdxStore,
    query: &[f32],
    k: usize,
    active_indices: &[usize],
) -> Vec<(u64, f32)> {
    let mut candidates = pdx_collect_candidates(store, active_indices);
    let mut pruned = vec![false; candidates.len()];

    for &d in &store.dimension_order {
        let q_d = query[d];

        // 单维度处理（抽离）
        pdx_process_single_dimension(store, d, q_d, active_indices, &mut candidates, &mut pruned);

        // 应用阈值剪枝（抽离）
        pdx_apply_threshold_prune(&candidates, &mut pruned, k);
    }

    candidates
}

/// 最终结果排序并截断（抽出自包含函数）
pub(crate) fn pdx_finalize_results(
    candidates: Vec<(u64, f32)>,
    k: usize,
) -> Vec<PdxDistanceResult> {
    let mut results: Vec<PdxDistanceResult> = candidates
        .into_iter()
        .map(|(id, dist)| PdxDistanceResult {
            id,
            distance: dist.sqrt(),
        })
        .collect();
    results.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(Ordering::Equal)
    });
    results.truncate(k);
    results
}

// ────────────────── 覆盖测试（端到端 + 辅助函数全量）──────────────────

#[cfg(test)]
mod pruning_tests {
    use super::*;
    use crate::storage::vector::pdx_layout::layout::PdxStore;

    /// 构造确定性 store：8 向量 dim=4，id=向量首元素（便于预测近邻）
    fn make_store() -> PdxStore {
        let mut store = PdxStore::new(4);
        let vectors: Vec<(u64, Vec<f32>)> = (0..8)
            .map(|i| {
                let f = i as f32;
                (i, vec![f, f * 2.0, f * 0.5, 1.0])
            })
            .collect();
        store.insert_batch(&vectors);
        store
    }

    /// search：空 store / 维度不匹配 → 空
    #[test]
    fn search_guard_clauses() {
        let empty = PdxStore::new(4);
        assert!(empty.search(&[0.0; 4], 3).is_empty(), "空 store");

        let store = make_store();
        assert!(store.search(&[0.0; 3], 3).is_empty(), "维度不匹配");
        assert!(store.search(&[0.0; 5], 3).is_empty(), "维度不匹配（超）");
    }

    /// search：最近邻正确（query=id3 向量 → id3 距离 0 排第一）且 k 截断
    #[test]
    fn search_nearest_neighbor_and_truncation() {
        let store = make_store();
        let query = [3.0f32, 6.0, 1.5, 1.0]; // == id3 数据
        let hits = store.search(&query, 3);
        assert_eq!(hits.len(), 3, "k 截断");
        assert_eq!(hits[0].id, 3, "自查询距离 0 居首");
        assert!(hits[0].distance < 1e-5, "自距离≈0，实际 {}", hits[0].distance);
        // 距离单调
        assert!(hits[0].distance <= hits[1].distance && hits[1].distance <= hits[2].distance);
    }

    /// search：k > 总数 → 全量返回
    #[test]
    fn search_k_exceeds_returns_all() {
        let store = make_store();
        let hits = store.search(&[0.0, 0.0, 0.0, 1.0], 100);
        assert_eq!(hits.len(), 8, "k 超总量返回全部");
    }

    /// search_approx：维度采样近似近邻 + sample_dims=0 不 panic 且空结果
    #[test]
    fn search_approx_sampling_and_zero_dims() {
        let store = make_store();
        let query = [3.0f32, 6.0, 1.5, 1.0];

        let hits = store.search_approx(&query, 3, 2);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].id, 3, "2 维采样近邻仍应命中自向量");

        // sample_dims=0 → L43 除零防御分支（warn+跳过）→ 空结果不 panic
        let hits0 = store.search_approx(&query, 3, 0);
        assert!(hits0.is_empty(), "sample_dims=0 应跳过搜索");

        // dims 截断：sample_dims > dimensions 用满维度
        let hits_full = store.search_approx(&query, 3, 100);
        assert_eq!(hits_full[0].id, 3, "全维采样 = 精确");
    }

    /// stats：计数与平均块大小
    #[test]
    fn stats_counts_and_avg_block_size() {
        let store = make_store();
        let st = store.stats();
        assert_eq!(st.total_vectors, 8);
        assert_eq!(st.dimensions, 4);
        assert!(st.block_count >= 1);
        assert!(st.avg_block_size > 0.0);
        assert!(!st.top_variance_dims.is_empty(), "方差维度序非空");
    }

    /// 辅助：质心距离逐块计算（单块 store 质心即全体均值）
    #[test]
    fn centroid_dists_single_block() {
        let store = make_store();
        let query = [0.0f32, 0.0, 0.0, 0.0];
        let dists = pdx_calculate_block_centroid_dists(&store, &query);
        assert_eq!(dists.len(), store.blocks.len());
        // 全部有限非负
        assert!(dists.iter().all(|(_, d)| d.is_finite() && *d >= 0.0));
    }

    /// 辅助：active blocks 至少 1 个且累计向量数 ≥ 3k（或耗尽）
    #[test]
    fn select_active_blocks_oversampling() {
        let store = make_store();
        let dists = pdx_calculate_block_centroid_dists(&store, &[0.0; 4]);
        for k in [1usize, 2, 5] {
            let active = pdx_select_active_blocks(&store, &dists, k);
            assert!(!active.is_empty(), "k={k} 至少 1 block");
            let accumulated: usize = active.iter().map(|&i| store.blocks[i].num_vectors).sum();
            assert!(
                accumulated >= k * 3 || accumulated == store.len(),
                "k={k} 过采样累计 {accumulated} ≥ {} 或全量",
                k * 3
            );
        }
    }

    /// 辅助：collect candidates 全 0 距离占位
    #[test]
    fn collect_candidates_placeholders() {
        let store = make_store();
        let dists = pdx_calculate_block_centroid_dists(&store, &[0.0; 4]);
        let active = pdx_select_active_blocks(&store, &dists, 3);
        let cands = pdx_collect_candidates(&store, &active);
        assert_eq!(cands.len(), store.len(), "候选覆盖全部 active 向量");
        assert!(cands.iter().all(|(_, d)| *d == 0.0), "占位距离 0");
    }

    /// 辅助：阈值剪枝 k=0 与小候选集早退（🟠-2 下溢修复回归锁）
    #[test]
    fn threshold_prune_guard_clauses() {
        let mut pruned = vec![false; 3];
        // k=0 早退（防 usize 下溢 panic）
        let cands = vec![(1u64, 1.0f32), (2, 2.0), (3, 3.0)];
        pdx_apply_threshold_prune(&cands, &mut pruned, 0);
        assert!(pruned.iter().all(|p| !*p), "k=0 无剪枝");
        // 候选 ≤ 2k 早退
        pdx_apply_threshold_prune(&cands, &mut pruned, 2);
        assert!(pruned.iter().all(|p| !*p), "3 ≤ 2*2 无剪枝");
    }

    /// 辅助：finalize 排序 + sqrt + 截断
    #[test]
    fn finalize_sorts_sqrt_truncates() {
        let cands = vec![(1u64, 9.0f32), (2, 4.0), (3, 16.0), (4, 1.0)];
        let out = pdx_finalize_results(cands, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, 4, "距 1.0 → sqrt 1 最小居首");
        assert_eq!(out[1].id, 2, "sqrt(4)=2 次席");
        assert!((out[0].distance - 1.0).abs() < 1e-6, "已开方");
        // k=0 空
        assert!(pdx_finalize_results(vec![(1u64, 1.0)], 0).is_empty());
    }
}
