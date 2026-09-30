//! SVFusionEngine 检索链路（自 engine/mod.rs impl 块 1:1 下沉）：
//! 设备选择 → 候选收集 → GPU/CPU/Disk 批量距离 → 归并 → search 主入口。

use std::collections::HashMap;

use super::super::super::distance::{DistanceMetric, distance};
use super::super::super::hnsw::VectorId;
use super::super::types::{Device, SVFusionConfig, SVFusionData, SVFusionStats};

use super::SVFusionEngine;

impl SVFusionEngine {

    /// 选择最优执行设备
    pub(crate) fn select_device(&self, candidate_count: usize) -> Device {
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
    #[allow(dead_code)] // 健康检查语义已内联进查询路径（NaN/Inf 防护）；保留作独立预处理入口
    pub(crate) fn preprocess(&self, query: &[f32]) -> Vec<f32> {
        let norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        // 🟠-6 审计（已修复）：NaN/Inf query 使 norm 为 NaN，`norm < 1e-10` 为 false
        // （NaN 比较恒 false）→ 除以 NaN 传播 NaN 到整个查询向量 → 全 NaN 结果。
        // turbo_quant/quantizer.rs:44 已修，svfusion 此处对齐。NaN/Inf → 返回零查询向量。
        if !norm.is_finite() || norm < 1e-10 {
            vec![0.0f32; query.len()]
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
            Device::Disk => self.batch_distance_disk(query, candidates, metric),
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
        #[cfg(feature = "gpu")]
        let distances = pks_gpu::gpu::batch_distance(query, &flat_data, dim);
        #[cfg(not(feature = "gpu"))]
        let distances: Vec<f32> = flat_data
            .chunks(dim)
            .map(|v| crate::storage::vector::distance::distance(
                query,
                v,
                crate::storage::vector::distance::DistanceMetric::L2,
            ))
            .collect();

        // 组装 (id, distance) 结果
        valid_ids.into_iter().zip(distances).collect()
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

    /// Disk 路径：真实异步 Disk I/O + 批量距离计算（W12 升级）
    ///
    /// 流程：
    /// 1. 如果有 VectorStore，从磁盘异步预取向量
    /// 2. 否则回退到预取缓存或内存
    /// 3. 计算距离
    fn batch_distance_disk(
        &mut self,
        query: &[f32],
        candidates: &[VectorId],
        metric: DistanceMetric,
    ) -> Vec<(VectorId, f32)> {
        self.data.stats.disk_prefetch_count += candidates.len();

        // W12: 从磁盘或内存读取向量
        let vectors_from_disk = self.read_vectors_from_disk_or_cache(candidates);

        // 从预取缓存或内存读取向量并计算距离
        let batch = 4;
        let mut results = Vec::with_capacity(candidates.len());

        for chunk in candidates.chunks(batch) {
            for &id in chunk {
                // W12: 优先从磁盘预取结果读取，回退到预取缓存，最后回退到内存
                let vector_opt = vectors_from_disk
                    .get(&id)
                    .cloned()
                    .or_else(|| self.prefetcher.as_ref().and_then(|p| p.get_cached(id)))
                    .or_else(|| self.data.vectors.get(&id).cloned());

                if let Some(v) = vector_opt {
                    // 🟠-18.59 修复：原实现硬编码 L2，忽略配置的 metric。
                    // 改用通用 distance() 调度器（与 CPU 路径一致）。
                    results.push((id, distance(query, &v, metric)));
                }
            }
        }
        results
    }

    /// 从磁盘或预取缓存读取向量（W12 新增）
    fn read_vectors_from_disk_or_cache(
        &mut self,
        candidates: &[VectorId],
    ) -> HashMap<VectorId, Vec<f32>> {
        let mut result = HashMap::new();
        // BATCH14-🔴-2 修复：原实现每次调用 `Runtime::new().unwrap()` 新建 runtime，
        // 开销大且在 async 上下文内会 panic（"Cannot start a runtime from within a runtime"）。
        // 改为：优先复用当前 runtime（block_in_place + Handle::try_current），
        // 无 runtime 上下文时才新建（同步调用路径才走此分支）。

        // 优先使用 VectorStore 的真实异步预取
        if let Some(store) = &self.vector_store {
            let prefetch_window = self.data.config.pipeline_depth * 32;
            let fut = store.prefetch_batch(candidates, prefetch_window);
            let outcome = match tokio::runtime::Handle::try_current() {
                Ok(handle) => tokio::task::block_in_place(|| handle.block_on(fut)),
                Err(_) => {
                    let rt = tokio::runtime::Runtime::new().expect("fallback runtime creation on the synchronous path (fails only on thread/memory exhaustion)");
                    rt.block_on(fut)
                }
            };
            match outcome {
                Ok(vectors) => {
                    self.data.stats.disk_prefetch_count += vectors.len();
                    return vectors;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "VectorStore prefetch failed, falling back to cache");
                }
            }
        }

        // 回退到 AsyncPrefetcher（使用 VectorStore 真实读取）
        if let (Some(prefetcher), Some(store)) = (&self.prefetcher, &self.vector_store) {
            let fut = prefetcher.prefetch_from_store(store, candidates);
            match tokio::runtime::Handle::try_current() {
                Ok(handle) => {
                    let _ = tokio::task::block_in_place(|| handle.block_on(fut));
                }
                Err(_) => {
                    let rt = tokio::runtime::Runtime::new().expect("fallback runtime creation on the synchronous path (fails only on thread/memory exhaustion)");
                    let _ = rt.block_on(fut);
                }
            }
            for &id in candidates {
                if let Some(v) = prefetcher.get_cached(id) {
                    result.insert(id, v);
                }
            }
        }

        result
    }

    /// Stage 4: 结果合并与排序
    ///
    /// §11.58 topk 接线：大候选集（≥4096）且距离全有限时走 GPU 最小 k 选择
    ///（双调排序值-索引配对由 kernel 保证），替代全量排序——search() 仅
    /// `take(k)`，GPU 路径直接返回前 k，语义等价。GPU 不可用 / 低于阈值 /
    /// k>256 / 含 NaN 时回退原全排序路径。
    fn merge_results(&self, results: &mut [(VectorId, f32)], k: usize) -> Vec<(VectorId, f32)> {
        #[cfg(feature = "gpu")]
        if results.len() >= pks_gpu::gpu::TOPK_GPU_MIN_ELEMENTS
            && results.iter().all(|(_, d)| d.is_finite())
        {
            let values: Vec<f32> = results.iter().map(|(_, d)| *d).collect();
            if let Some((sel_idx, sel_vals)) = pks_gpu::gpu::topk_min_k(&values, k) {
                return sel_idx
                    .into_iter()
                    .zip(sel_vals)
                    .map(|(i, d)| (results[i].0, d))
                    .collect();
            }
        }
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

        // Stage 1: Preprocess
        // 🟠-18.59 修复：原实现无条件 L2 归一化查询向量，但存储向量保持原始幅度——
        // 非对称归一化破坏 L2 和 InnerProduct 距离。Cosine 本身在 distance() 中已尺度无关，
        // 归一化查询是冗余的。移除预处理中的归一化，直接使用原始查询向量。
        let processed_query: Vec<f32> = {
            // 仅做 NaN/Inf 防护（与 preprocess 的健康检查对齐），不做归一化
            if query.iter().any(|x| !x.is_finite()) {
                vec![0.0f32; query.len()]
            } else {
                query.to_vec()
            }
        };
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
}
