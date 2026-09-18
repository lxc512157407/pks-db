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

#[cfg(test)]
mod engine_helpers_tests {
    use super::super::engine::SVFusionEngine;
    use super::super::types::SVFusionConfig;

    fn config(dim: usize) -> SVFusionConfig {
        SVFusionConfig {
            dim,
            gpu_available: false,
            ssd_available: false,
            ..SVFusionConfig::default()
        }
    }

    fn populated(dim: usize, n: u64) -> SVFusionEngine {
        let mut e = SVFusionEngine::new(config(dim));
        for i in 0..n {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        e
    }

    #[test]
    fn batch_search_cpu_small_candidates() {
        let mut e = populated(4, 20);
        let queries = vec![vec![0.0, 0.0, 0.0, 1.0], vec![19.0, 0.0, 0.0, 1.0]];
        let results = e.batch_search(&queries, 3, 20);
        assert_eq!(results.len(), 2);
        // 每查询取 ≤3 且距离升序；id=0/19 分别精确最近
        assert_eq!(results[0][0].0, 0u64, "{:?}", results[0]);
        assert_eq!(results[1][0].0, 19u64, "{:?}", results[1]);
        let s = e.stats();
        assert_eq!(s.cpu_distance_count, 40, "20 候选 × 2 查询");
        assert_eq!(s.total_queries, 2);
    }

    #[test]
    fn batch_search_huge_candidates_ssd_disk_branch() {
        let mut cfg = config(4);
        cfg.ssd_available = true;
        let mut e = SVFusionEngine::new(cfg);
        for i in 0..2200u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        let queries = vec![vec![0.0, 0.0, 0.0, 1.0]];
        let results = e.batch_search(&queries, 2, 2200);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].len(), 2);
        assert_eq!(results[0][0].0, 0u64);
        assert!(e.stats().disk_prefetch_count >= 2200);
    }

    #[test]
    fn batch_search_gpu_flag_huge_candidates_gpu_branch() {
        // gpu_available=true 且总候选量 > gpu_batch_size/4 → batch_search_gpu 路径
        // （无 gpu feature 时 gpu_distance 标量公式与 CPU 数值等价）
        let mut cfg = config(4);
        cfg.gpu_available = true;
        let mut e = SVFusionEngine::new(cfg);
        for i in 0..300u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        let queries = vec![vec![0.0, 0.0, 0.0, 1.0]];
        let results = e.batch_search(&queries, 2, 300);
        assert_eq!(results[0][0].0, 0u64, "{:?}", results[0]);
        assert!(results[0].windows(2).all(|w| w[0].1 <= w[1].1));
    }

    #[test]
    fn batch_search_empty_queries_zero_cost() {
        let mut e = populated(4, 5);
        let results = e.batch_search(&[], 3, 5);
        assert!(results.is_empty());
        // BUG-8 契约：n=0 跳过统计更新，avg 不被 Inf 污染
        let s = e.stats();
        assert_eq!(s.total_queries, 0);
        assert!(s.avg_latency_us.is_finite());
    }

    #[test]
    fn batch_search_nan_query_neutralized() {
        let mut e = populated(4, 5);
        let queries = vec![vec![f32::NAN, 0.0, 0.0, 1.0]];
        let results = e.batch_search(&queries, 2, 5);
        assert_eq!(results.len(), 1);
        assert!(results[0].iter().all(|(_, d)| d.is_finite()), "NaN 查询归零防毒");
    }

    #[test]
    fn batch_search_k_exceeds_candidates_returns_all() {
        let mut e = populated(4, 3);
        let queries = vec![vec![0.0, 0.0, 0.0, 1.0]];
        let results = e.batch_search(&queries, 10, 5);
        assert_eq!(results[0].len(), 3, "k > 候选数时返回全部");
    }

    #[test]
    fn pipeline_utilization_zero_ops_is_zero() {
        let mut e = SVFusionEngine::new(config(4));
        e.batch_search(&[], 1, 0);
        // 无任何距离操作时 utilization 必须为 0（不是 NaN）
        let s = e.stats();
        assert!((s.pipeline_utilization - 0.0).abs() < 1e-9);
    }
}
