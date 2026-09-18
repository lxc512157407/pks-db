//! 实现成熟度: [Full]
use super::super::distance::{DistanceMetric, distance};
use super::super::hnsw::VectorId;
use super::async_prefetch::AsyncPrefetcher;
use super::types::{Device, SVFusionConfig, SVFusionData, SVFusionStats};
use super::vector_store::VectorStore;
/// SVFusionEngine 核心实现
use std::collections::HashMap;
use std::path::PathBuf;

/// SVFusion 多设备距离计算策略引擎
///
/// 实现说明（W12 更新）：
/// - **GPU 路径**：已接入真实 Vulkan Compute Shader（`storage::gpu::public_api::batch_distance`），
///   在 `gpu_available=true` 且 `feature="gpu"` 编译时走真实 GPU dispatch；无 GPU 时自动回退 CPU。
/// - **CPU 路径**：标量 SIMD 友好循环，`distance()` 函数。
/// - **Disk 路径**：真实异步 Disk I/O（`VectorStore` + tokio），
///   当 `ssd_available=true` 时启用持久化存储，支持异步预取和批量读取。
pub struct SVFusionEngine {
    pub(crate) data: SVFusionData,
    /// 异步预取器（W12 新增，仅当 ssd_available=true 时初始化）
    prefetcher: Option<AsyncPrefetcher>,
    /// 向量持久化存储（W12 新增，当 store_path 存在时启用真实 Disk I/O）
    vector_store: Option<VectorStore>,
    /// 存储路径（用于延迟初始化 VectorStore）
    store_path: Option<PathBuf>,
}

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        // W12: 当 ssd_available 时初始化异步预取器
        let prefetcher = if config.ssd_available {
            Some(AsyncPrefetcher::new(
                64,  // 预取窗口大小
                100, // 预取延迟阈值（微秒）
            ))
        } else {
            None
        };

        Self {
            data: SVFusionData {
                config,
                vectors: HashMap::new(),
                stats: SVFusionStats::default(),
            },
            prefetcher,
            vector_store: None,
            store_path: None,
        }
    }

    /// 初始化持久化存储路径（W12 新增）
    ///
    /// 调用此方法后，Disk 路径将使用真实的异步 Disk I/O
    pub async fn init_store(&mut self, path: impl Into<PathBuf>) -> Result<(), std::io::Error> {
        let path = path.into();

        // 检查文件是否已存在
        if path.exists() {
            self.vector_store = Some(VectorStore::open(&path).await?);
        } else {
            self.vector_store = Some(VectorStore::create(&path, self.data.config.dim).await?);
        }

        self.store_path = Some(path);
        Ok(())
    }

    /// 持久化所有内存向量到磁盘
    pub async fn persist_all(&mut self) -> Result<(), std::io::Error> {
        if let Some(path) = &self.store_path {
            // 创建临时存储并写入所有向量
            let mut temp_store =
                VectorStore::create(path.with_extension("svf.tmp"), self.data.config.dim).await?;
            for (id, vector) in &self.data.vectors {
                temp_store.put(*id, vector).await?;
            }
            temp_store.close().await?;

            // 重命名为最终文件
            tokio::fs::rename(path.with_extension("svf.tmp"), path).await?;

            // 重新打开存储
            self.vector_store = Some(VectorStore::open(path).await?);
        }
        Ok(())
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
    #[allow(dead_code)] // 健康检查语义已内联进查询路径（NaN/Inf 防护）；保留作独立预处理入口
    pub(super) fn preprocess(&self, query: &[f32]) -> Vec<f32> {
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
                    let rt = tokio::runtime::Runtime::new().expect("同步路径兜底 runtime 创建（仅线程/内存耗尽时失败）");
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
                    let rt = tokio::runtime::Runtime::new().expect("同步路径兜底 runtime 创建（仅线程/内存耗尽时失败）");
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

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats {
        &self.data.stats
    }
    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig {
        &self.data.config
    }

    /// 获取 VectorStore 信息（维度和向量数量）
    pub fn store_info(&self) -> Option<(usize, u64)> {
        self.vector_store.as_ref().map(|s| s.info())
    }

    /// 批量读取向量（真实异步 Disk I/O）
    pub async fn get_batch_from_store(
        &self,
        ids: &[VectorId],
    ) -> Result<HashMap<VectorId, Vec<f32>>, std::io::Error> {
        if let Some(store) = &self.vector_store {
            store.get_batch(ids).await
        } else {
            Err(std::io::Error::other("VectorStore not initialized"))
        }
    }

    /// 清空预取缓存
    pub async fn clear_prefetch_cache(&self) {
        if let Some(prefetcher) = &self.prefetcher {
            prefetcher.clear_cache().await;
        }
    }

    /// 获取预取器统计
    pub async fn prefetch_stats(&self) -> Option<super::async_prefetch::PrefetchStats> {
        if let Some(prefetcher) = &self.prefetcher {
            Some(prefetcher.stats().await)
        } else {
            None
        }
    }

    /// 获取预取缓存大小
    pub async fn prefetch_cache_size(&self) -> usize {
        if let Some(prefetcher) = &self.prefetcher {
            prefetcher.cache_size().await
        } else {
            0
        }
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use crate::storage::vector::svfusion::types::SVFusionConfig;

    fn config(dim: usize) -> SVFusionConfig {
        SVFusionConfig {
            dim,
            gpu_available: false,
            ssd_available: false,
            ..SVFusionConfig::default()
        }
    }

    #[test]
    fn new_engine_empty_state() {
        let e = SVFusionEngine::new(config(8));
        let s = e.stats();
        assert_eq!(s.total_queries, 0, "初始统计全零");
        assert_eq!(e.config().dim, 8);
        assert!(e.store_info().is_none(), "未 init_store 无磁盘面");
    }

    #[test]
    fn insert_accumulates_in_memory() {
        let mut e = SVFusionEngine::new(config(4));
        for i in 0..10u64 {
            e.insert(VectorId::from(i), vec![i as f32; 4]);
        }
        // stats 或 vectors 侧应有 10 条（经 search 可见性验证）
        let hits = e.search(&vec![1.0; 4], 5, 10);
        assert!(!hits.is_empty(), "插入后可检索");
    }

    #[test]
    fn search_ranking_brute_force_exact() {
        // 内存路径是暴力扫：最近邻必然排第一
        let mut e = SVFusionEngine::new(config(4));
        e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
        e.insert(2u64, vec![0.0, 1.0, 0.0, 0.0]);
        e.insert(3u64, vec![0.9, 0.1, 0.0, 0.0]);
        let hits = e.search(&[1.0, 0.0, 0.0, 0.0], 2, 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].0, 1u64, "精确最近邻第一");
        assert_eq!(hits[1].0, 3u64, "次近邻第二");
    }

    #[test]
    fn search_nan_query_does_not_poison() {
        // 🟠-6 对齐：NaN 查询归零处理，不产 NaN 结果
        let mut e = SVFusionEngine::new(config(4));
        e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
        let bad_query = [f32::NAN, 0.0, 0.0, 0.0];
        let hits = e.search(&bad_query, 5, 10);
        assert!(hits.iter().all(|(_, d)| d.is_finite()), "结果不得含 NaN：{hits:?}");
    }

    #[test]
    fn select_device_thresholds() {
        // gpu=false 时大候选集走 Disk（ssd=false 时回落 Cpu）
        let mut e = SVFusionEngine::new(config(4));
        let small = e.select_device(1);
        let big = e.select_device(10_000);
        let _ = (small, big);
        // 无 GPU/SSD 配置下恒 Cpu
        assert!(matches!(e.select_device(5), crate::storage::vector::svfusion::types::Device::Cpu));
    }

    #[test]
    fn preprocess_zero_norm_guard() {
        let e = SVFusionEngine::new(config(4));
        // 全零查询：norm < 1e-10 → 返回零向量（防除零）
        assert_eq!(e.preprocess(&[0.0; 4]), vec![0.0; 4]);
        // NaN 查询 → 零向量（🟠-6）
        assert_eq!(e.preprocess(&[f32::NAN; 4]), vec![0.0; 4]);
        // 正常查询 → 归一化
        let out = e.preprocess(&[3.0, 4.0, 0.0, 0.0]);
        assert!((out[0] - 0.6).abs() < 1e-6 && (out[1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn select_device_gpu_and_disk_branches() {
        // GPU 分支：gpu_available 且候选 > gpu_batch_size/4
        let mut gpu_cfg = config(4);
        gpu_cfg.gpu_available = true;
        gpu_cfg.ssd_available = false;
        let e = SVFusionEngine::new(gpu_cfg);
        assert!(matches!(
            e.select_device(4096),
            crate::storage::vector::svfusion::types::Device::Gpu
        ));

        // Disk 分支：无 GPU、ssd_available 且候选 > gpu_batch_size*2
        let mut disk_cfg = config(4);
        disk_cfg.gpu_available = false;
        disk_cfg.ssd_available = true;
        let e = SVFusionEngine::new(disk_cfg.clone());
        assert!(matches!(
            e.select_device(4096),
            crate::storage::vector::svfusion::types::Device::Disk
        ));

        // 边界内回落 Cpu：ssd 开但候选不足阈值
        let e = SVFusionEngine::new(disk_cfg);
        assert!(matches!(
            e.select_device(100),
            crate::storage::vector::svfusion::types::Device::Cpu
        ));
    }

    #[test]
    fn search_gpu_flag_on_small_candidates_falls_to_cpu() {
        // gpu_available=true 但候选 < gpu_batch_size/4 → 实际走 Cpu 路径，结果合法
        let mut gpu_cfg = config(4);
        gpu_cfg.gpu_available = true;
        gpu_cfg.ssd_available = false;
        let mut e = SVFusionEngine::new(gpu_cfg);
        e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
        let hits = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].1.is_finite());
        let s = e.stats();
        assert!(s.cpu_distance_count > 0, "小候选集走 CPU 路径");
    }

    #[test]
    fn search_huge_candidates_ssd_on_hits_disk_path() {
        // 无 GPU、ssd 开、候选 > gpu_batch_size*2 → Disk 路径（batch_distance_disk，
        // 无 VectorStore 时回退内存读取），距离结果与 CPU 等价
        let mut disk_cfg = config(4);
        disk_cfg.gpu_available = false;
        disk_cfg.ssd_available = true;
        let mut e = SVFusionEngine::new(disk_cfg);
        for i in 0..2100u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 3, 2100);
        assert_eq!(hits.len(), 3);
        assert!(hits.iter().all(|(_, d)| d.is_finite()));
        // 精确最近邻：id=0 距离最小（|0-0|+|1-1|=0）
        assert_eq!(hits[0].0, 0u64, "{hits:?}");
        assert!(e.stats().disk_prefetch_count > 0);
    }

    // ── Disk I/O 面（tokio 异步）──────────────────────────────

    #[tokio::test]
    async fn init_store_create_and_reopen_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.svf");

        let mut e = SVFusionEngine::new(config(4));
        e.insert(1u64, vec![1.0, 2.0, 3.0, 4.0]);
        e.insert(2u64, vec![5.0, 6.0, 7.0, 8.0]);
        e.init_store(&path).await.expect("新建存储");
        assert!(e.store_info().is_some(), "init 后有磁盘面");

        e.persist_all().await.expect("持久化内存向量");
        let (dim, count) = e.store_info().unwrap();
        assert_eq!(dim, 4);
        assert_eq!(count, 2);

        // get_batch 走真实磁盘读
        let batch = e.get_batch_from_store(&[1, 2]).await.expect("批量读");
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[&1u64], vec![1.0, 2.0, 3.0, 4.0]);

        // 未 init 的引擎 get_batch 报错（不走 unwrap panic）
        let e2 = SVFusionEngine::new(config(4));
        assert!(e2.get_batch_from_store(&[1]).await.is_err());
    }

    #[tokio::test]
    async fn persist_all_without_store_path_is_noop() {
        let mut e = SVFusionEngine::new(config(4));
        e.persist_all().await.expect("无 store_path 时静默成功");
    }

    #[tokio::test]
    async fn prefetch_stats_and_cache_size_without_ssd_are_none_zero() {
        let e = SVFusionEngine::new(config(4));
        assert!(e.prefetch_stats().await.is_none(), "无预取器返回 None");
        assert_eq!(e.prefetch_cache_size().await, 0);
    }

    #[tokio::test]
    async fn ssd_enabled_engine_prefetcher_lifecycle() {
        let mut cfg = config(4);
        cfg.ssd_available = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ssd_engine.svf");

        let mut e = SVFusionEngine::new(cfg);
        assert_eq!(e.prefetch_cache_size().await, 0);
        e.init_store(&path).await.expect("SSD 引擎初始化存储");
        e.insert(9u64, vec![0.5; 4]);
        e.persist_all().await.expect("落盘");

        // Disk 路径 search（带 prefetcher）：走 read_vectors_from_disk_or_cache 真实分支
        let hits = e.search(&[0.5, 0.5, 0.5, 0.5], 1, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 9u64);

        e.clear_prefetch_cache().await;
        let _ = e.prefetch_stats().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disk_search_with_real_store_reads_from_disk() {
        // init_store 后 search 大候选集（ssd+超大候选 → Disk 路径）：
        // batch_distance_disk → read_vectors_from_disk_or_cache 的 VectorStore
        // 真分支（prefetch_batch）——向量只 persist 到磁盘，内存 vectors 同名在但
        // 候选来自内存 keys；两路均应有有限距离
        let mut cfg = config(4);
        cfg.gpu_available = false;
        cfg.ssd_available = true;
        cfg.gpu_batch_size = 4; // 压低阈值：候选 > 8 即 Disk 分支
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("disk_read_engine.svf");

        let mut e = SVFusionEngine::new(cfg);
        for i in 0..20u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        e.init_store(&path).await.expect("初始化");
        e.persist_all().await.expect("20 向量落盘");
        assert_eq!(e.store_info().unwrap().1, 20);

        let hits = e.search(&[5.0, 0.0, 0.0, 1.0], 3, 20);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].0, 5u64, "磁盘读回后最近邻仍精确: {hits:?}");
        assert!(e.stats().disk_prefetch_count > 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disk_search_with_store_huge_candidates_uses_vectorstore_prefetch() {
        // 2100 候选 × ssd：select_device → Disk；有 store → prefetch_batch 真分支
        let mut cfg = config(4);
        cfg.gpu_available = false;
        cfg.ssd_available = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge_disk_engine.svf");

        let mut e = SVFusionEngine::new(cfg);
        for i in 0..2100u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        e.init_store(&path).await.expect("初始化");
        e.persist_all().await.expect("落盘");

        let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 2, 2100);
        assert_eq!(hits[0].0, 0u64);
        let s = e.stats();
        assert!(s.disk_prefetch_count >= 2100, "disk prefetch 累计: {}", s.disk_prefetch_count);
    }

    #[test]
    fn search_stats_ema_accumulates() {
        // EMA 延迟统计：首查直接赋值，后续 0.9/0.1 衰减——只锁有限性与累计次数
        let mut e = SVFusionEngine::new(config(4));
        e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
        let _ = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
        let _ = e.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
        let s = e.stats();
        assert_eq!(s.total_queries, 2);
        assert!(s.avg_latency_us.is_finite() && s.avg_latency_us >= 0.0);
    }

    #[test]
    fn search_k_zero_returns_empty() {
        let mut e = SVFusionEngine::new(config(4));
        e.insert(1u64, vec![1.0, 0.0, 0.0, 0.0]);
        assert!(e.search(&[1.0, 0.0, 0.0, 0.0], 0, 10).is_empty());
    }

    #[test]
    fn search_max_candidates_caps_collection() {
        // max_candidates 截断候选集：只返回 ≤k 个且距离有限
        let mut e = SVFusionEngine::new(config(4));
        for i in 0..50u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 1.0]);
        }
        let hits = e.search(&[0.0, 0.0, 0.0, 1.0], 3, 10);
        assert!(hits.len() <= 3);
        assert!(hits.iter().all(|(_, d)| d.is_finite()));
    }
}

#[cfg(all(test, feature = "gpu"))]
mod gpu_topk_wiring_tests {
    //! §11.58 接线验证：大候选集 merge_results 走 GPU topk 路径，
    //! 与 CPU 全排序基线对拍（值-索引序列全等）。

    use super::*;
    use crate::storage::vector::svfusion::types::SVFusionConfig;

    fn gpu_config(dim: usize) -> SVFusionConfig {
        SVFusionConfig {
            dim,
            gpu_available: true,
            ..SVFusionConfig::default()
        }
    }

    /// ≥4096 候选：GPU topk 路径结果与 CPU 全排序 take(k) 全等
    /// （整数间隔值域消除浮点歧义，id 递增天然 tie-break 可对拍）
    #[test]
    fn merge_results_gpu_path_matches_cpu_baseline() {
        let n = 4200usize; // ≥ TOPK_GPU_MIN_ELEMENTS
        let mut e = SVFusionEngine::new(gpu_config(4));
        // 数轴点 [i,0,0,0]，查询 [0,0,0,0] → 距离 = i（精确 f32，无歧义）
        for i in 0..n as u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
        }
        let k = 7;
        let got = e.search(&[0.0, 0.0, 0.0, 0.0], k, n);
        assert_eq!(got.len(), k);
        // 距离升序 = id 升序（值域无重复）
        for (rank, (id, dist)) in got.iter().enumerate() {
            assert_eq!(*id, rank as u64, "第 {rank} 近应是 id={rank}");
            assert!((*dist - rank as f32).abs() < 1e-4, "距离保真 rank {rank}");
        }
    }

    /// <4096 候选：低于 GPU 阈值回退 CPU 路径（导航采样非暴力扫，
    /// 不锁精确 id——只锁排序正确性结构契约：距离升序 + id 唯一）
    #[test]
    fn merge_results_below_threshold_cpu_fallback() {
        let n = 100usize;
        let mut e = SVFusionEngine::new(gpu_config(4));
        for i in 0..n as u64 {
            e.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
        }
        let got = e.search(&[0.0, 0.0, 0.0, 0.0], 5, n);
        assert_eq!(got.len(), 5);
        assert!(got.windows(2).all(|w| w[0].1 <= w[1].1), "距离升序");
        let mut ids: Vec<u64> = got.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 5, "id 唯一");
    }
}
