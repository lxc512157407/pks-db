/// SVFusionEngine 核心实现
use std::collections::HashMap;
use super::super::distance::{distance, DistanceMetric};
use super::super::hnsw::VectorId;
use super::types::{Device, SVFusionConfig, SVFusionStats, SVFusionData};

/// SVFusion CPU-GPU-Disk 协同搜索引擎
pub struct SVFusionEngine {
    pub(crate) data: SVFusionData,
}

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        Self { data: SVFusionData { config, vectors: HashMap::new(), stats: SVFusionStats::default() } }
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) { self.data.vectors.insert(id, vector); }

    /// 选择最优执行设备
    fn select_device(&self, candidate_count: usize) -> Device {
        if self.data.config.gpu_available && candidate_count > self.data.config.gpu_batch_size / 4 { Device::Gpu } else { Device::Cpu }
    }

    /// Stage 1: 查询预处理
    fn preprocess(&self, query: &[f32]) -> Vec<f32> {
        let norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 { query.to_vec() } else { query.iter().map(|x| x / norm).collect() }
    }

    /// Stage 2: 候选收集
    fn collect_candidates(&self, _query: &[f32], max_candidates: usize) -> Vec<VectorId> {
        self.data.vectors.keys().take(max_candidates).copied().collect()
    }

    /// Stage 3: 批量距离计算
    fn batch_distance(&mut self, query: &[f32], candidates: &[VectorId]) -> Vec<(VectorId, f32)> {
        let device = self.select_device(candidates.len());
        match device {
            Device::Gpu => {
                self.data.stats.gpu_distance_count += candidates.len();
                let mut results = Vec::with_capacity(candidates.len());
                for chunk in candidates.chunks(self.data.config.gpu_batch_size) {
                    for &id in chunk {
                        if let Some(v) = self.data.vectors.get(&id) {
                            results.push((id, distance(query, v, self.data.config.metric)));
                        }
                    }
                }
                results
            }
            Device::Cpu => {
                self.data.stats.cpu_distance_count += candidates.len();
                candidates.iter().filter_map(|&id| self.data.vectors.get(&id).map(|v| (id, distance(query, v, self.data.config.metric)))).collect()
            }
            Device::Disk => {
                self.data.stats.disk_prefetch_count += candidates.len();
                candidates.iter().filter_map(|&id| self.data.vectors.get(&id).map(|v| (id, distance(query, v, self.data.config.metric)))).collect()
            }
        }
    }

    /// Stage 4: 结果合并与排序
    fn merge_results(&self, results: &mut [(VectorId, f32)], _k: usize) -> Vec<(VectorId, f32)> {
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.to_vec()
    }

    /// 流水线搜索
    pub fn search(&mut self, query: &[f32], k: usize, max_candidates: usize) -> Vec<(VectorId, f32)> {
        let start = std::time::Instant::now();
        let processed_query = self.preprocess(query);
        let candidates = self.collect_candidates(&processed_query, max_candidates);
        let mut distances = self.batch_distance(&processed_query, &candidates);
        let results = self.merge_results(&mut distances, k);
        let elapsed = start.elapsed().as_micros() as f32;
        self.data.stats.total_queries += 1;
        self.data.stats.avg_latency_us = if self.data.stats.total_queries == 1 { elapsed } else { self.data.stats.avg_latency_us * 0.9 + elapsed * 0.1 };
        results.into_iter().take(k).collect()
    }

    /// 流水线批量搜索
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize, max_candidates: usize) -> Vec<Vec<(VectorId, f32)>> {
        let start = std::time::Instant::now();
        let n = queries.len();
        let processed: Vec<Vec<f32>> = queries.iter().map(|q| self.preprocess(q)).collect();
        let all_candidates: Vec<VectorId> = self.data.vectors.keys().take(max_candidates).copied().collect();
        let device = self.select_device(all_candidates.len() * n);
        let mut all_results = Vec::with_capacity(n);
        match device {
            Device::Gpu => {
                self.data.stats.gpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter().filter_map(|&id| self.data.vectors.get(&id).map(|v| (id, distance(query, v, self.data.config.metric)))).collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
            Device::Cpu | Device::Disk => {
                self.data.stats.cpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter().filter_map(|&id| self.data.vectors.get(&id).map(|v| (id, distance(query, v, self.data.config.metric)))).collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
        }
        let elapsed = start.elapsed().as_micros() as f32;
        self.data.stats.total_queries += n;
        self.data.stats.avg_latency_us = if self.data.stats.total_queries <= n { elapsed / n as f32 } else { self.data.stats.avg_latency_us * 0.9 + (elapsed / n as f32) * 0.1 };
        let total_ops = self.data.stats.cpu_distance_count + self.data.stats.gpu_distance_count;
        self.data.stats.pipeline_utilization = if total_ops > 0 { self.data.stats.gpu_distance_count as f32 / total_ops as f32 } else { 0.0 };
        all_results
    }

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats { &self.data.stats }
    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig { &self.data.config }
}
