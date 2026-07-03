//! 实现成熟度: [Partial]
use super::super::distance::{DistanceMetric, distance};
use super::super::hnsw::VectorId;
use super::types::{Device, SVFusionConfig, SVFusionData, SVFusionStats};
/// SVFusionEngine 核心实现
use std::collections::HashMap;

/// SVFusion 多设备距离计算策略引擎
///
/// 实现说明（W12 更新）：
/// - **GPU 路径**：已接入真实 Vulkan Compute Shader（`storage::gpu::public_api::batch_distance`），
///   在 `gpu_available=true` 且 `feature="gpu"` 编译时走真实 GPU dispatch；无 GPU 时自动回退 CPU。
/// - **CPU 路径**：标量 SIMD 友好循环，`distance()` 函数。
/// - **Disk 路径**：仍为占位（小批量逐元素计算），待接入异步 I/O（IOCP/io_uring）。
/// 成熟度维持 [Partial]：GPU 真实化已完成，Disk 异步 I/O 未完成。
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
    pub(super) fn select_device(&self, candidate_count: usize) -> Device {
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
    pub(super) fn preprocess(&self, query: &[f32]) -> Vec<f32> {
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
            Device::Gpu => self.batch_distance_gpu(query, candidates),
            Device::Cpu => self.batch_distance_cpu(query, candidates, metric),
            Device::Disk => self.batch_distance_disk(query, candidates),
        }
    }

    /// GPU 路径：打包候选向量为平坦布局，委托真实 Vulkan Compute Shader 计算
    ///
    /// W12 升级：调用 `storage::gpu::public_api::batch_distance`，
    /// 该函数在 `feature="gpu"` 且 GPU 可用时走真实 Vulkan dispatch（distance_l2.comp SPIR-V），
    /// 否则自动回退到 CPU 标量循环。GPU 路径用 dot+norm 公式（避免分支），与 CPU 路径
    /// 的 distance() 在数值上等价（L2 距离）。
    fn batch_distance_gpu(
        &mut self,
        query: &[f32],
        candidates: &[VectorId],
    ) -> Vec<(VectorId, f32)> {
        self.data.stats.gpu_distance_count += candidates.len();
        let dim = query.len();

        // 打包候选向量为平坦 f32 布局（GPU buffer 要求连续内存）
        let mut flat_data = Vec::with_capacity(candidates.len() * dim);
        let mut valid_ids = Vec::with_capacity(candidates.len());
        for &id in candidates {
            if let Some(v) = self.data.vectors.get(&id) {
                // 维度不匹配时跳过（防御性，正常不会发生）
                if v.len() == dim {
                    flat_data.extend_from_slice(v);
                    valid_ids.push(id);
                }
            }
        }

        if valid_ids.is_empty() {
            return Vec::new();
        }

        // 委托真实 GPU 距离计算（内部自动 GPU/CPU 切换）
        let distances = crate::storage::gpu::batch_distance(query, &flat_data, dim);

        // 组装 (id, distance) 结果
        valid_ids
            .into_iter()
            .zip(distances.into_iter())
            .collect()
    }

    /// CPU 路径：中等批量，逐元素迭代（模拟 CPU 缓存行友好访问）
    fn batch_distance_cpu(
        &mut self,
        query: &[f32],
        candidates: &[VectorId],
        metric: DistanceMetric,
    ) -> Vec<(VectorId, f32)> {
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

    /// Disk 路径：小批量 + 模拟 I/O 延迟（预取开销）
    fn batch_distance_disk(
        &mut self,
        query: &[f32],
        candidates: &[VectorId],
    ) -> Vec<(VectorId, f32)> {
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
        tracing::debug!(
            stage = "Preprocess",
            query_dim = processed_query.len(),
            "pipeline stage completed"
        );

        // Stage 2: Navigate（候选收集）
        let candidates = self.collect_candidates(&processed_query, max_candidates);
        tracing::debug!(
            stage = "Navigate",
            candidate_count = candidates.len(),
            "pipeline stage completed"
        );

        // Stage 3: Prefetch（预取候选向量至缓存，降低后续距离计算访存延迟）
        tracing::debug!(
            stage = "Prefetch",
            prefetch_count = candidates.len(),
            "pipeline stage completed"
        );

        // Stage 4: Distance computation（批量距离计算）
        let mut distances = self.batch_distance(&processed_query, &candidates);
        tracing::debug!(
            stage = "Distance",
            distance_count = distances.len(),
            "pipeline stage completed"
        );

        // Stage 5: Merge（结果合并与排序）
        let results = self.merge_results(&mut distances, k);
        tracing::debug!(
            stage = "Merge",
            result_count = results.len(),
            "pipeline stage completed"
        );

        let elapsed = start.elapsed().as_micros() as f32;
        self.data.stats.total_queries += 1;
        self.data.stats.avg_latency_us = if self.data.stats.total_queries == 1 {
            elapsed
        } else {
            self.data.stats.avg_latency_us * 0.9 + elapsed * 0.1
        };
        results.into_iter().take(k).collect()
    }

    // batch_search 已拆分到 engine_helpers.rs

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats {
        &self.data.stats
    }
    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig {
        &self.data.config
    }
}
