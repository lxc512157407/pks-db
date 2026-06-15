use super::super::distance::DistanceMetric;
use super::super::hnsw::VectorId;
/// SVFusion 类型定义
use std::collections::HashMap;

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
    pub dim: usize,
    pub metric: DistanceMetric,
    pub gpu_available: bool,
    pub ssd_available: bool,
    pub gpu_batch_size: usize,
    pub cpu_threads: usize,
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
pub(crate) enum PipelineStage {
    Preprocess,
    Navigate,
    Distance,
    Prefetch,
    Merge,
}

/// 流水线任务
pub(crate) struct PipelineTask {
    pub(crate) stage: PipelineStage,
    pub(crate) query: Vec<f32>,
    pub(crate) candidates: Vec<VectorId>,
    pub(crate) distances: Vec<(VectorId, f32)>,
    pub(crate) batch_id: usize,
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

/// 引擎内部数据
pub(crate) struct SVFusionData {
    pub(crate) config: SVFusionConfig,
    pub(crate) vectors: HashMap<VectorId, Vec<f32>>,
    pub(crate) stats: SVFusionStats,
}
