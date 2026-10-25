//! 引擎类型定义与路由配置
//!
//! 实现成熟度: [Partial]
//!
//! 包含引擎类型枚举、路由器配置结构体及其默认值实现。

use super::super::distance::DistanceMetric;
use super::super::hnsw::HnswConfig;
use super::super::ivf_pq::IvfPqConfig;

/// 引擎类型
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EngineType {
    /// HNSW 图索引（小中数据集，高精度）
    Hnsw,
    /// IVF-PQ 倒排乘积量化（大数据集，高速度低内存）
    IvfPq,
}

/// 引擎路由器配置
#[derive(Debug, Clone)]
pub struct RouterConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// 切换到 IVF-PQ 的数据量阈值
    pub ivf_pq_threshold: usize,
    /// GPU 批量距离计算阈值
    pub gpu_batch_threshold: usize,
    /// 自动启用 PQ 压缩的数据量阈值（0 = 不自动）
    pub auto_pq_threshold: usize,
    /// 是否允许跨 `auto_pq_threshold` 时自动启用 PQ 导航。
    /// 默认 false（安全默认）：v3 实测 PQ 导航召回塌陷 3-6x（plan §8.10），
    /// 故默认不自动启用；需显式置 true 或 env PKS_VECTOR_PQ_AUTO=1 才启用。
    pub pq_auto_enabled: bool,
    /// PQ 自动启用前的召回自检门槛（0..1）；用于启用前自检逻辑（见 router_core）。
    pub pq_auto_recall_gate: f32,
    /// 自动切换 FAVOR 过滤搜索的数据量阈值
    pub favor_threshold: usize,
    /// IVF-PQ 配置
    pub ivf_pq_config: IvfPqConfig,
    /// HNSW 配置
    pub hnsw_config: HnswConfig,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            ivf_pq_threshold: 100_000,
            gpu_batch_threshold: 32,
            auto_pq_threshold: 50_000,
            pq_auto_enabled: false,
            pq_auto_recall_gate: 0.90,
            favor_threshold: 20_000,
            ivf_pq_config: IvfPqConfig {
                nlist: 256,
                nprobe: 8,
                m: 8,
                dim: 128,
                metric: DistanceMetric::Cosine,
                kmeans_iters: 25,
            },
            hnsw_config: HnswConfig {
                // 构建参数经 learning_params 运行时覆盖（[hnsw] 配置接线，
                // 2026-09-05）：未设置时回落下方历史硬编码值；仅影响新建索引。
                m: crate::storage::vector::learning_params::effective_hnsw_m(16),
                m0: crate::storage::vector::learning_params::effective_hnsw_m0(32),
                ef_construction: crate::storage::vector::learning_params::effective_hnsw_ef_construction(100),
                ef_search: 100,
                level_mult: 1.0 / (16.0f64).ln(),
                metric: DistanceMetric::Cosine,
                dim: 128,
                pq_m: 0,
                search_patience: 5,
            },
        }
    }
}
