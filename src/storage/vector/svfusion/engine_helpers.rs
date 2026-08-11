//! SVFusion 批量搜索辅助实现。

use super::super::distance::distance;
use super::super::hnsw::VectorId;
use super::engine::SVFusionEngine;
use super::types::Device;

impl SVFusionEngine {
    /// 流水线批量搜索
    pub fn batch_search(
        &mut self,
        queries: &[Vec<f32>],
        k: usize,
        max_candidates: usize,
    ) -> Vec<Vec<(VectorId, f32)>> {
        let start = std::time::Instant::now();
        let n = queries.len();
        // 🟠-18.59 修复：移除 preprocess 中的 L2 归一化——非对称归一化（查询归一/存储不归一）
        // 破坏 L2 和 InnerProduct。Cosine 本身在 distance() 中已尺度无关。仅做 NaN/Inf 防护。
        let processed: Vec<Vec<f32>> = queries
            .iter()
            .map(|q| {
                if q.iter().any(|x| !x.is_finite()) {
                    vec![0.0f32; q.len()]
                } else {
                    q.clone()
                }
            })
            .collect();
        let all_candidates: Vec<VectorId> = self
            .data
            .vectors
            .keys()
            .take(max_candidates)
            .copied()
            .collect();
        let device = self.select_device(all_candidates.len() * n);
        let all_results = match device {
            Device::Gpu => self.batch_search_gpu(&processed, k, &all_candidates),
            Device::Cpu => self.batch_search_cpu(&processed, k, &all_candidates),
            Device::Disk => self.batch_search_disk(&processed, k, &all_candidates),
        };
        self.update_batch_stats(start, n);
        all_results
    }

    fn batch_search_gpu(
        &mut self,
        processed: &[Vec<f32>],
        k: usize,
        candidates: &[VectorId],
    ) -> Vec<Vec<(VectorId, f32)>> {
        self.data.stats.gpu_distance_count += candidates.len() * processed.len();
        processed
            .iter()
            .map(|query| {
                let q_norm_sq: f32 = query.iter().map(|x| x * x).sum();
                let mut results: Vec<(VectorId, f32)> = candidates
                    .iter()
                    .filter_map(|&id| {
                        self.data
                            .vectors
                            .get(&id)
                            .map(|v| (id, gpu_distance(query, v, q_norm_sq)))
                    })
                    .collect();
                take_sorted(&mut results, k)
            })
            .collect()
    }

    fn batch_search_cpu(
        &mut self,
        processed: &[Vec<f32>],
        k: usize,
        candidates: &[VectorId],
    ) -> Vec<Vec<(VectorId, f32)>> {
        self.data.stats.cpu_distance_count += candidates.len() * processed.len();
        let metric = self.data.config.metric;
        processed
            .iter()
            .map(|query| {
                let mut results: Vec<(VectorId, f32)> = candidates
                    .chunks(16)
                    .flat_map(|chunk| {
                        chunk.iter().filter_map(|&id| {
                            self.data
                                .vectors
                                .get(&id)
                                .map(|v| (id, distance(query, v, metric)))
                        })
                    })
                    .collect();
                take_sorted(&mut results, k)
            })
            .collect()
    }

    fn batch_search_disk(
        &mut self,
        processed: &[Vec<f32>],
        k: usize,
        candidates: &[VectorId],
    ) -> Vec<Vec<(VectorId, f32)>> {
        self.data.stats.disk_prefetch_count += candidates.len() * processed.len();
        // 🟠-18.59 修复：原实现调用 disk_distance() 硬编码 L2，忽略配置的 metric。
        let metric = self.data.config.metric;
        processed
            .iter()
            .map(|query| {
                let mut results: Vec<(VectorId, f32)> = candidates
                    .chunks(4)
                    .flat_map(|chunk| {
                        chunk.iter().filter_map(|&id| {
                            self.data
                                .vectors
                                .get(&id)
                                .map(|v| (id, distance(query, v, metric)))
                        })
                    })
                    .collect();
                take_sorted(&mut results, k)
            })
            .collect()
    }

    fn update_batch_stats(&mut self, start: std::time::Instant, n: usize) {
        let elapsed = start.elapsed().as_micros() as f32;
        // BUG-8 修复：n=0 时 elapsed/0.0 = Inf 污染 avg_latency_us，直接跳过统计更新
        if n == 0 {
            return;
        }
        self.data.stats.total_queries += n;
        self.data.stats.avg_latency_us = if self.data.stats.total_queries <= n {
            elapsed / n as f32
        } else {
            self.data.stats.avg_latency_us * 0.9 + (elapsed / n as f32) * 0.1
        };
        let total_ops = self.data.stats.cpu_distance_count + self.data.stats.gpu_distance_count;
        self.data.stats.pipeline_utilization = if total_ops > 0 {
            self.data.stats.gpu_distance_count as f32 / total_ops as f32
        } else {
            0.0
        };
    }
}

fn gpu_distance(query: &[f32], vector: &[f32], q_norm_sq: f32) -> f32 {
    let dot: f32 = query.iter().zip(vector.iter()).map(|(a, b)| a * b).sum();
    let v_norm_sq: f32 = vector.iter().map(|x| x * x).sum();
    (q_norm_sq + v_norm_sq - 2.0 * dot).max(0.0).sqrt()
}

fn take_sorted(results: &mut [(VectorId, f32)], k: usize) -> Vec<(VectorId, f32)> {
    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    results.iter().copied().take(k).collect()
}
