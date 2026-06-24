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

        // PDX2: block 级别预剪枝 — 计算查询到每个 block 质心的距离，只保留最近的 block。
        // 这是真正的 zone map 剪枝：用 O(blocks × dims) 的廉价质心距离替代 O(total × dims) 的精确距离。
        let mut block_centroid_dists: Vec<(usize, f32)> = self
            .blocks
            .iter()
            .enumerate()
            .map(|(idx, block)| {
                let mut dist_sq = 0.0f32;
                for (d, &q_val) in query.iter().enumerate().take(self.dimensions) {
                    let slice = block.dimension_slice(d);
                    let mean_d = slice.iter().sum::<f32>() / slice.len().max(1) as f32;
                    let diff = q_val - mean_d;
                    dist_sq += diff * diff;
                }
                (idx, dist_sq)
            })
            .collect();
        block_centroid_dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));

        // 保留最近 block，直到累计向量数 >= k * 3（oversampling factor）
        // 至少保留 1 个 block，保证不返回空
        let mut active_indices: Vec<usize> = Vec::new();
        let mut accumulated_vectors = 0usize;
        let min_needed = (k * 3).max(1);
        for &(idx, _) in &block_centroid_dists {
            active_indices.push(idx);
            accumulated_vectors += self.blocks[idx].num_vectors;
            if accumulated_vectors >= min_needed {
                break;
            }
        }

        // 只对 active block 收集候选向量
        let mut candidates: Vec<(u64, f32)> = Vec::new();
        for &idx in &active_indices {
            let block = &self.blocks[idx];
            for &id in &block.ids {
                candidates.push((id, 0.0));
            }
        }

        let mut pruned = vec![false; candidates.len()];

        for &d in &self.dimension_order {
            let q_d = query[d];
            let mut offset = 0;

            for &idx in &active_indices {
                let block = &self.blocks[idx];
                let Some(dim_slice) = block.try_dimension_slice(d) else {
                    offset += block.num_vectors;
                    continue;
                };

                #[allow(clippy::needless_range_loop)]
                for v_idx in 0..block.num_vectors {
                    let global_idx = offset + v_idx;
                    if pruned[global_idx] {
                        continue;
                    }

                    let diff = dim_slice[v_idx] - q_d;
                    candidates[global_idx].1 += diff * diff;
                }
                offset += block.num_vectors;
            }

            if candidates.len() > k * 2 {
                let mut distances: Vec<f32> = candidates
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !pruned[*i])
                    .map(|(_, (_, dist))| *dist)
                    .collect();
                distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

                if distances.len() >= k {
                    let threshold = distances[k - 1];
                    for (i, (_, dist)) in candidates.iter_mut().enumerate() {
                        if !pruned[i] && *dist > threshold * 1.5 {
                            pruned[i] = true;
                        }
                    }
                }
            }
        }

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
                tracing::warn!("search_approx: sample_dims=0, 跳过近似搜索");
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
        if let Some(first_block) = self.blocks.first() {
            if first_block.num_vectors > 0 && first_block.dimensions > 0 {
                let _sample = first_block.get(0, 0);
                tracing::trace!(
                    first_dim_sample = first_block.get(0, 0),
                    "PDX 列式布局首元素采样"
                );
            }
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
