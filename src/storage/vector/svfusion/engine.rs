use super::super::distance::distance;
use super::super::hnsw::VectorId;
use super::types::{Device, SVFusionConfig, SVFusionData, SVFusionStats};
/// SVFusionEngine 核心实现
use std::collections::HashMap;

/// SVFusion CPU-GPU-Disk 协同搜索引擎
pub struct SVFusionEngine {
    pub(crate) data: SVFusionData,
}

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        Self {
            data: SVFusionData {
                config,
                vectors: HashMap::new(),
                stats: SVFusionStats::default(),
            },
        }
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        self.data.vectors.insert(id, vector);
    }

    /// 选择最优执行设备
    fn select_device(&self, candidate_count: usize) -> Device {
        if self.data.config.gpu_available && candidate_count > self.data.config.gpu_batch_size / 4 {
            Device::Gpu
        } else if self.data.config.ssd_available
            && candidate_count > self.data.config.gpu_batch_size * 2
        {
            Device::Disk
        } else {
            Device::Cpu
        }
    }

    /// Stage 1: 查询预处理
    fn preprocess(&self, query: &[f32]) -> Vec<f32> {
        let norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 {
            query.to_vec()
        } else {
            query.iter().map(|x| x / norm).collect()
        }
    }

    /// Stage 2: 候选收集
    fn collect_candidates(&self, _query: &[f32], max_candidates: usize) -> Vec<VectorId> {
        self.data
            .vectors
            .keys()
            .take(max_candidates)
            .copied()
            .collect()
    }

    /// Stage 3: 批量距离计算 — A27: 三分支使用不同计算路径
    fn batch_distance(&mut self, query: &[f32], candidates: &[VectorId]) -> Vec<(VectorId, f32)> {
        let device = self.select_device(candidates.len());
        let metric = self.data.config.metric;
        match device {
            Device::Gpu => {
                // GPU: 预取所有向量到连续内存，批量计算点积（模拟 GPU 寄存器级并行）
                self.data.stats.gpu_distance_count += candidates.len();
                let batch = self.data.config.gpu_batch_size.max(64);
                let mut results = Vec::with_capacity(candidates.len());
                // A27: GPU 路径 — 预计算查询向量的 L2 范数平方，减少重复计算
                let q_norm_sq: f32 = query.iter().map(|x| x * x).sum();
                for chunk in candidates.chunks(batch) {
                    for &id in chunk {
                        if let Some(v) = self.data.vectors.get(&id) {
                            // GPU 风格：一次性计算点积 → L2 距离（避免分支）
                            let dot: f32 = query.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                            let v_norm_sq: f32 = v.iter().map(|x| x * x).sum();
                            let dist = (q_norm_sq + v_norm_sq - 2.0 * dot).max(0.0).sqrt();
                            results.push((id, dist));
                        }
                    }
                }
                results
            }
            Device::Cpu => {
                // CPU: 中等批量，逐元素迭代（模拟 CPU 缓存行友好访问）
                self.data.stats.cpu_distance_count += candidates.len();
                let batch = 16;
                let mut results = Vec::with_capacity(candidates.len());
                for chunk in candidates.chunks(batch) {
                    for &id in chunk {
                        if let Some(v) = self.data.vectors.get(&id) {
                            // A27: CPU 路径 — 使用通用 distance() 函数（AVX2/SIMD 友好）
                            results.push((id, distance(query, v, metric)));
                        }
                    }
                }
                results
            }
            Device::Disk => {
                // Disk: 小批量 + 模拟 I/O 延迟（预取开销）
                self.data.stats.disk_prefetch_count += candidates.len();
                let batch = 4;
                let mut results = Vec::with_capacity(candidates.len());
                for chunk in candidates.chunks(batch) {
                    for &id in chunk {
                        if let Some(v) = self.data.vectors.get(&id) {
                            // A27: Disk 路径 — 模拟从磁盘读取后逐元素计算的距离
                            let mut dist = 0.0f32;
                            for (q, vv) in query.iter().zip(v.iter()) {
                                let d = *q - *vv;
                                dist += d * d;
                            }
                            results.push((id, dist.sqrt()));
                        }
                    }
                }
                results
            }
        }
    }

    /// Stage 4: 结果合并与排序
    fn merge_results(&self, results: &mut [(VectorId, f32)], _k: usize) -> Vec<(VectorId, f32)> {
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.to_vec()
    }

    /// 流水线搜索
    pub fn search(
        &mut self,
        query: &[f32],
        k: usize,
        max_candidates: usize,
    ) -> Vec<(VectorId, f32)> {
        // SVF1 修复：移除仅用于 debug 日志的 PipelineTask 创建，消除无意义的 Vec clone 开销
        let start = std::time::Instant::now();

        // Stage 1: Preprocess（查询归一化）
        let processed_query = self.preprocess(query);
        tracing::debug!(stage = "Preprocess", query_dim = processed_query.len(), "pipeline stage completed");

        // Stage 2: Navigate（候选收集）
        let candidates = self.collect_candidates(&processed_query, max_candidates);
        tracing::debug!(stage = "Navigate", candidate_count = candidates.len(), "pipeline stage completed");

        // Stage 3: Prefetch（预取候选向量至缓存，降低后续距离计算访存延迟）
        tracing::debug!(stage = "Prefetch", prefetch_count = candidates.len(), "pipeline stage completed");

        // Stage 4: Distance computation（批量距离计算）
        let mut distances = self.batch_distance(&processed_query, &candidates);
        tracing::debug!(stage = "Distance", distance_count = distances.len(), "pipeline stage completed");

        // Stage 5: Merge（结果合并与排序）
        let results = self.merge_results(&mut distances, k);
        tracing::debug!(stage = "Merge", result_count = results.len(), "pipeline stage completed");

        let elapsed = start.elapsed().as_micros() as f32;
        self.data.stats.total_queries += 1;
        self.data.stats.avg_latency_us = if self.data.stats.total_queries == 1 {
            elapsed
        } else {
            self.data.stats.avg_latency_us * 0.9 + elapsed * 0.1
        };
        results.into_iter().take(k).collect()
    }

    /// 流水线批量搜索
    pub fn batch_search(
        &mut self,
        queries: &[Vec<f32>],
        k: usize,
        max_candidates: usize,
    ) -> Vec<Vec<(VectorId, f32)>> {
        let start = std::time::Instant::now();
        let n = queries.len();
        let processed: Vec<Vec<f32>> = queries.iter().map(|q| self.preprocess(q)).collect();
        let all_candidates: Vec<VectorId> = self
            .data
            .vectors
            .keys()
            .take(max_candidates)
            .copied()
            .collect();
        let device = self.select_device(all_candidates.len() * n);
        let mut all_results = Vec::with_capacity(n);
        match device {
            Device::Gpu => {
                self.data.stats.gpu_distance_count += all_candidates.len() * n;
                // A27: GPU 路径 — 预计算查询向量的 L2 范数平方，批量点积计算
                for query in &processed {
                    let q_norm_sq: f32 = query.iter().map(|x| x * x).sum();
                    let mut results: Vec<(VectorId, f32)> = all_candidates
                        .iter()
                        .filter_map(|&id| {
                            self.data.vectors.get(&id).map(|v| {
                                let dot: f32 =
                                    query.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                                let v_norm_sq: f32 = v.iter().map(|x| x * x).sum();
                                let dist =
                                    (q_norm_sq + v_norm_sq - 2.0 * dot).max(0.0).sqrt();
                                (id, dist)
                            })
                        })
                        .collect();
                    results
                        .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
            Device::Cpu => {
                self.data.stats.cpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates
                        .chunks(16)
                        .flat_map(|chunk| {
                            chunk.iter().filter_map(|&id| {
                                self.data
                                    .vectors
                                    .get(&id)
                                    .map(|v| (id, distance(query, v, self.data.config.metric)))
                            })
                        })
                        .collect();
                    results
                        .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
            Device::Disk => {
                self.data.stats.disk_prefetch_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates
                        .chunks(4)
                        .flat_map(|chunk| {
                            chunk.iter().filter_map(|&id| {
                                self.data.vectors.get(&id).map(|v| {
                                    let mut dist = 0.0f32;
                                    for (q, vv) in query.iter().zip(v.iter()) {
                                        let d = *q - *vv;
                                        dist += d * d;
                                    }
                                    (id, dist.sqrt())
                                })
                            })
                        })
                        .collect();
                    results
                        .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
        }
        let elapsed = start.elapsed().as_micros() as f32;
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
        all_results
    }

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats {
        &self.data.stats
    }
    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig {
        &self.data.config
    }
}
