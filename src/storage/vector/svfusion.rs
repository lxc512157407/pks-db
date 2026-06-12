/// SVFusion — CPU-GPU-Disk 协同实时向量搜索 (VLDB 2026)
///
/// 核心思想：
/// 将向量搜索 pipeline 拆分为三个阶段，分别在 CPU、GPU、Disk 上执行，
/// 形成流水线并行，最大化硬件利用率：
/// - CPU: 查询预处理 + 图导航（HNSW 上层）+ 结果合并
/// - GPU: 批量距离计算（SIMD 并行）
/// - Disk: SSD 预取 + 异步 I/O
///
/// PKS-DB 的适配：
/// - 与现有 Vulkan GPU 管线（storage/gpu/）天然契合
/// - 与 DiskANN SSD 搜索互补
/// - 流水线模式：CPU 导航 → GPU 距离计算 → Disk 预取下一批
///
/// 优势：
/// - 吞吐提升 20.9x（VLDB 2026 报告）
/// - 延迟降低（GPU 距离计算 + CPU 导航并行）
/// - 支持嵌入式（无 GPU 时退化为纯 CPU）
use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// 执行设备
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Device {
    Cpu,
    Gpu,
    Disk,
}

/// SVFusion 配置
#[derive(Debug, Clone)]
pub struct SVFusionConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// 是否有 GPU 可用
    pub gpu_available: bool,
    /// 是否有 SSD 可用
    pub ssd_available: bool,
    /// GPU 批量大小（每次 GPU 调用处理的向量数）
    pub gpu_batch_size: usize,
    /// CPU 并行线程数
    pub cpu_threads: usize,
    /// 流水线深度（预取批次数）
    pub pipeline_depth: usize,
}

impl Default for SVFusionConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            gpu_available: false,
            ssd_available: false,
            gpu_batch_size: 1024,
            cpu_threads: 4,
            pipeline_depth: 3,
        }
    }
}

/// 流水线阶段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PipelineStage {
    /// 查询预处理（CPU）
    Preprocess,
    /// 图导航/候选收集（CPU）
    Navigate,
    /// 批量距离计算（GPU 或 CPU fallback）
    Distance,
    /// SSD 预取（Disk，异步）
    Prefetch,
    /// 结果合并与排序（CPU）
    Merge,
}

/// 流水线任务
struct PipelineTask {
    stage: PipelineStage,
    query: Vec<f32>,
    candidates: Vec<VectorId>,
    distances: Vec<(VectorId, f32)>,
    batch_id: usize,
}

/// SVFusion 统计
#[derive(Debug, Clone, Default)]
pub struct SVFusionStats {
    pub total_queries: usize,
    pub cpu_distance_count: usize,
    pub gpu_distance_count: usize,
    pub disk_prefetch_count: usize,
    pub avg_latency_us: f32,
    pub pipeline_utilization: f32,
}

/// SVFusion CPU-GPU-Disk 协同搜索引擎
pub struct SVFusionEngine {
    config: SVFusionConfig,
    /// 向量存储
    vectors: HashMap<VectorId, Vec<f32>>,
    /// 统计
    stats: SVFusionStats,
}

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        Self {
            config,
            vectors: HashMap::new(),
            stats: SVFusionStats::default(),
        }
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        self.vectors.insert(id, vector);
    }

    /// 选择最优执行设备
    ///
    /// 决策逻辑：
    /// - 候选数 > gpu_batch_size → GPU（批量并行优势）
    /// - 候选数 <= 64 → CPU（GPU 启动开销不值得）
    /// - 中间 → CPU（简单场景）
    fn select_device(&self, candidate_count: usize) -> Device {
        if self.config.gpu_available && candidate_count > self.config.gpu_batch_size / 4 {
            Device::Gpu
        } else {
            Device::Cpu
        }
    }

    /// Stage 1: 查询预处理（CPU）
    ///
    /// 归一化查询向量，准备搜索参数
    fn preprocess(&self, query: &[f32]) -> Vec<f32> {
        let norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 {
            query.to_vec()
        } else {
            query.iter().map(|x| x / norm).collect()
        }
    }

    /// Stage 2: 候选收集（CPU）
    ///
    /// 从所有向量中收集候选（在完整版中这一步由 HNSW 导航完成）
    fn collect_candidates(&self, _query: &[f32], max_candidates: usize) -> Vec<VectorId> {
        self.vectors.keys().take(max_candidates).copied().collect()
    }

    /// Stage 3: 批量距离计算（GPU 或 CPU fallback）
    ///
    /// 核心性能热点：这里决定用 CPU 还是 GPU
    fn batch_distance(&mut self, query: &[f32], candidates: &[VectorId]) -> Vec<(VectorId, f32)> {
        let device = self.select_device(candidates.len());

        match device {
            Device::Gpu => {
                // GPU 模拟：在真实实现中这里调用 Vulkan compute shader
                // 目前用 CPU 模拟 GPU 的批量处理模式
                self.stats.gpu_distance_count += candidates.len();

                // 分批处理（模拟 GPU 批量计算）
                let mut results = Vec::with_capacity(candidates.len());
                for chunk in candidates.chunks(self.config.gpu_batch_size) {
                    for &id in chunk {
                        if let Some(v) = self.vectors.get(&id) {
                            let dist = distance(query, v, self.config.metric);
                            results.push((id, dist));
                        }
                    }
                }
                results
            }
            Device::Cpu => {
                self.stats.cpu_distance_count += candidates.len();
                candidates.iter()
                    .filter_map(|&id| {
                        self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                    })
                    .collect()
            }
            Device::Disk => {
                // Disk 模式：只计算已在内存中的向量
                self.stats.disk_prefetch_count += candidates.len();
                candidates.iter()
                    .filter_map(|&id| {
                        self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                    })
                    .collect()
            }
        }
    }

    /// Stage 4: 结果合并与排序（CPU）
    fn merge_results(&self, results: &mut [(VectorId, f32)], k: usize) -> Vec<(VectorId, f32)> {
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.to_vec()
    }

    /// 流水线搜索：完整的多阶段协同搜索
    ///
    /// 流程：Preprocess → Navigate → [Distance(GPU) | Prefetch(Disk)] → Merge
    pub fn search(&mut self, query: &[f32], k: usize, max_candidates: usize) -> Vec<(VectorId, f32)> {
        let start = std::time::Instant::now();

        // Stage 1: 预处理
        let processed_query = self.preprocess(query);

        // Stage 2: 候选收集
        let candidates = self.collect_candidates(&processed_query, max_candidates);

        // Stage 3: 批量距离计算（自动选择 CPU/GPU）
        let mut distances = self.batch_distance(&processed_query, &candidates);

        // Stage 4: 合并排序
        let results = self.merge_results(&mut distances, k);

        let elapsed = start.elapsed().as_micros() as f32;
        self.stats.total_queries += 1;
        self.stats.avg_latency_us = if self.stats.total_queries == 1 {
            elapsed
        } else {
            self.stats.avg_latency_us * 0.9 + elapsed * 0.1 // EMA
        };

        results.into_iter().take(k).collect()
    }

    /// 流水线批量搜索：多个查询共享预取
    ///
    /// SVFusion 的核心优势：多个查询的 Disk 预取可以合并
    pub fn batch_search(&mut self, queries: &[Vec<f32>], k: usize, max_candidates: usize) -> Vec<Vec<(VectorId, f32)>> {
        let start = std::time::Instant::now();
        let n = queries.len();

        // Stage 1: 批量预处理
        let processed: Vec<Vec<f32>> = queries.iter().map(|q| self.preprocess(q)).collect();

        // Stage 2: 合并候选集（所有查询共享）
        let all_candidates: Vec<VectorId> = self.vectors.keys().take(max_candidates).copied().collect();

        // Stage 3: 批量距离计算（GPU 最优场景）
        let device = self.select_device(all_candidates.len() * n);
        let mut all_results = Vec::with_capacity(n);

        match device {
            Device::Gpu => {
                self.stats.gpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter()
                        .filter_map(|&id| {
                            self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                        })
                        .collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
            Device::Cpu | Device::Disk => {
                self.stats.cpu_distance_count += all_candidates.len() * n;
                for query in &processed {
                    let mut results: Vec<(VectorId, f32)> = all_candidates.iter()
                        .filter_map(|&id| {
                            self.vectors.get(&id).map(|v| (id, distance(query, v, self.config.metric)))
                        })
                        .collect();
                    results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                    all_results.push(results.into_iter().take(k).collect());
                }
            }
        }

        let elapsed = start.elapsed().as_micros() as f32;
        self.stats.total_queries += n;
        self.stats.avg_latency_us = if self.stats.total_queries <= n {
            elapsed / n as f32
        } else {
            self.stats.avg_latency_us * 0.9 + (elapsed / n as f32) * 0.1
        };

        // 流水线利用率
        let total_ops = self.stats.cpu_distance_count + self.stats.gpu_distance_count;
        self.stats.pipeline_utilization = if total_ops > 0 {
            self.stats.gpu_distance_count as f32 / total_ops as f32
        } else {
            0.0
        };

        all_results
    }

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats {
        &self.stats
    }

    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig {
        &self.config
    }
}
