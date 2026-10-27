//! 向量索引测试模块入口
//!
//! 包含公共 helper 函数和类型 re-export，供各子模块使用。
//! 子模块按功能分组：基础距离、HNSW 操作、基准测试、召回率、优势报告等。

mod advantage_report;
#[path = "../hnsw_search_tests.rs"]
mod hnsw_search_tests;
mod bench_hybrid;
mod bench_scale;
mod bench_pg_compare;
mod bench_knn_anatomy;
mod distance_basic;
mod hnsw_ops;
mod pgvector_distance;
mod recall_eval;
mod sift1m_recall;
mod sift1m_multi_engine;
mod tuner_integration;
mod tuner_ivf2;
mod v5_advantage_report;

#[path = "../hnsw_diskann_boundary_tests.rs"]
mod hnsw_diskann_boundary_tests;
#[path = "../hnsw_insert_tests.rs"]
mod hnsw_insert_tests;
#[path = "../hnsw_merge_tests.rs"]
mod hnsw_merge_tests;
#[path = "../hnsw_persist_tests.rs"]
mod hnsw_persist_tests;
#[path = "../hnsw_types_shg_tests.rs"]
mod hnsw_types_shg_tests;
#[path = "../hnsw_types_tests.rs"]
mod hnsw_types_tests;
#[path = "../plan0_vector_diskann_tests.rs"]
mod plan0_vector_diskann_tests;
#[path = "../plan0_vector_equiv_tests.rs"]
mod plan0_vector_equiv_tests;
#[path = "../plan0_vector_ivf_store_router_tests.rs"]
mod plan0_vector_ivf_store_router_tests;
#[path = "../plan0_vector_ivfpq_tests.rs"]
mod plan0_vector_ivfpq_tests;
#[path = "../plan0_vector_persist_tests.rs"]
mod plan0_vector_persist_tests;
#[path = "../plan0_vector_router_litune_tests.rs"]
mod plan0_vector_router_litune_tests;
#[path = "../plan0_vector_router_tests.rs"]
mod plan0_vector_router_tests;
#[path = "../storage_vector_distance_neon_tests.rs"]
mod storage_vector_distance_neon_tests;
#[path = "../storage_vector_hnsw_merge_tests.rs"]
mod storage_vector_hnsw_merge_tests;
#[path = "../storage_vector_hnsw_search_adaptive_tests.rs"]
mod storage_vector_hnsw_search_adaptive_tests;
#[path = "../storage_vector_persist_tests.rs"]
mod storage_vector_persist_tests;
#[path = "../storage_vector_vector_stream_tests.rs"]
mod storage_vector_vector_stream_tests;
#[path = "../vector_differentiable_retriever_tests.rs"]
mod vector_differentiable_retriever_tests;
#[path = "../vector_distance_boundary_tests.rs"]
mod vector_distance_boundary_tests;
#[path = "../vector_ivf2_tests.rs"]
mod vector_ivf2_tests;
#[path = "../vector_meta_codec_boundary_tests.rs"]
mod vector_meta_codec_boundary_tests;
#[path = "../vector_rbac_tests.rs"]
mod vector_rbac_tests;
#[path = "../vector_store_search_tests.rs"]
mod vector_store_search_tests;
#[path = "../vector_stream_tests.rs"]
mod vector_stream_tests;
#[path = "../vector_tests.rs"]
mod vector_tests;

// ── 从父模块 re-export 类型（供子模块通过 super:: 使用）──
pub(crate) use super::distance::{DistanceMetric, distance, normalize};
pub(crate) use super::gptuner::{DatasetProfile, GPTuner, GPTunerConfig, TuningRecommendation};
pub(crate) use super::graph_vector::{GraphEdge, GraphVectorIndex, GraphVectorNode, HybridQuery};
pub(crate) use super::hnsw::{HnswConfig, HnswIndex};
pub(crate) use super::ivf_pq::{IvfPqConfig, IvfPqIndex};
pub(crate) use super::ivf2::{AttrFilter, AttrValue, Ivf2Config, Ivf2Index};
pub(crate) use super::litune::{LiTuneConfig, LiTuneOptimizer, QueryObservation, TunableParam};
pub(crate) use super::rbac::{Permission, Role, User, VectorRbac};
pub(crate) use super::semantic_cache::{SemanticCacheConfig, SemanticCacheOptimizer};
pub(crate) use super::store::VectorStore;
pub(crate) use super::svfusion::{SVFusionConfig, SVFusionEngine};
pub(crate) use super::transql::{
    QueryFeatures, QueryIntent, RerankFeatures, TransqlConfig, TransqlEngine,
};
pub(crate) use super::vector_stream::{
    StreamEvent, StreamOperator, StreamResult, VectorStreamConfig, VectorStreamEngine,
};
pub(crate) use super::watermark::{VectorWatermark, WatermarkConfig};

// ── 公共 helper ──

/// 简单 RNG (XorShift64)
pub(crate) struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static C: AtomicU64 = AtomicU64::new(1);
        Self {
            state: C.fetch_add(1, Ordering::Relaxed) | 1,
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub(crate) fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub(crate) fn make_test_index(dim: usize) -> HnswIndex {
    HnswIndex::new(HnswConfig {
        dim,
        m: 4,
        m0: 8,
        ef_construction: 20,
        ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(),
        ..Default::default()
    })
}

pub(crate) fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
    normalize(&mut v);
    v
}

/// 暴力精确 top-K（用于召回率计算）
pub(crate) fn brute_force_top_k(
    query: &[f32],
    vectors: &[(u64, Vec<f32>)],
    k: usize,
    metric: DistanceMetric,
) -> Vec<(u64, f32)> {
    let mut scored: Vec<(u64, f32)> = vectors
        .iter()
        .map(|(id, v)| (*id, distance(query, v, metric)))
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(k);
    scored
}

/// 计算 HNSW 召回率
pub(crate) fn compute_recall(
    index: &HnswIndex,
    queries: &[Vec<f32>],
    ground_truth: &[Vec<u64>],
    k: usize,
) -> f32 {
    let mut hits = 0usize;
    let mut total = 0usize;
    for (qi, q) in queries.iter().enumerate() {
        let res: std::collections::HashSet<u64> =
            index.search(q, k).iter().map(|(id, _)| *id).collect();
        let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        hits += res.intersection(&gt).count();
        total += k;
    }
    if total == 0 {
        0.0
    } else {
        hits as f32 / total as f32
    }
}

/// Cosine 配置工厂
pub(crate) fn cosine_config(dim: usize, ef_c: usize, ef_s: usize) -> HnswConfig {
    HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: ef_c,
        ef_search: ef_s,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
        search_patience: 5,
    }
}
