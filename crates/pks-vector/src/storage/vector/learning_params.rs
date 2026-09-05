//! 学习率 / HNSW 构建参数 / 语义缓存阈值的运行时覆盖（2026-09-05 死旋钮接线）
//!
//! 审计背景：`[learning]` 五个学习率、`[hnsw]` 结构参数（m/m0/ef_construction）、
//! `[semantic_cache].similarity_threshold` 此前配置面可设但运行时零消费
//! （死旋钮）。本模块提供原子静态覆盖点：引擎启动路径
//! （`pks-engine engine_config::apply_config`）与热切换（`apply_config_diff`）
//! 写入，各子系统构造/盖章时经 `effective_*` 读取，未设置时回落调用方原
//! 硬编码默认——未配置用户零行为变化（ef_construction 除外，见下）。
//!
//! 语义约定：
//! - f32 位型存储，`F32_UNSET_BITS`（-1.0，恒不合法的正数域）= 未设置；
//! - usize 以 `0` = 未设置；
//! - 学习率/结构参数均为**构造期参数**：热切换更新静态只影响后续新建实例
//!   （存量实例持旧值；HNSW 持久化索引按文件头恢复，不受静态影响）。
//! - ⚠️ 行为变更声明：`[hnsw]` 配置默认 ef_construction=200，而
//!   `RouterConfig::default` 历史硬编码 100——接线后未自定义配置的用户新建
//!   索引生效值 100→200（建图变慢、召回升高）。m/m0 历史值与配置默认一致。
//! - ⚠️ `SIMILARITY_THRESHOLD` 只服务向量搜索结果缓存（unfiltered 路径，
//!   键=查询向量哈希、不涉及 filters）；**绝不**接回 approx 精确查询路径
//!   ——S7 实锤（2026-09-04 余弦 0.986 顶替不同 filters）的军令状仍然有效。

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// f32 未设置哨兵位型（-1.0 的 bits；学习率/阈值恒为正，-1.0 不可能是合法值）
pub const F32_UNSET_BITS: u32 = 0xBF80_0000;

fn effective_f32(static_bits: &AtomicU32, default_value: f32) -> f32 {
    let bits = static_bits.load(Ordering::Relaxed);
    if bits == F32_UNSET_BITS {
        default_value
    } else {
        f32::from_bits(bits)
    }
}

// ── [learning] 五个学习率 ────────────────────────────────────────────────────

/// Unified 学习率（消费方：`self_learning::UnifiedLearner`，原硬编码 0.01）
pub static UNIFIED_LEARNING_RATE: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_unified_learning_rate(default_value: f32) -> f32 {
    effective_f32(&UNIFIED_LEARNING_RATE, default_value)
}

/// LiTune 学习率（消费方：`litune::core` Q-learning 默认配置，原硬编码 0.1）
pub static LITUNE_LEARNING_RATE: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_litune_learning_rate(default_value: f32) -> f32 {
    effective_f32(&LITUNE_LEARNING_RATE, default_value)
}

/// TransQL 学习率（消费方：`transql::intent TransqlConfig::default`，原硬编码 0.01）
pub static TRANSQL_LEARNING_RATE: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_transql_learning_rate(default_value: f32) -> f32 {
    effective_f32(&TRANSQL_LEARNING_RATE, default_value)
}

/// GNN-RAG 学习率（消费方：`graph_gnn_rag::differentiable`，原硬编码 0.01）
pub static GNN_LEARNING_RATE: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_gnn_learning_rate(default_value: f32) -> f32 {
    effective_f32(&GNN_LEARNING_RATE, default_value)
}

/// 语义缓存 RL 学习率（消费方：`semantic_cache` vCache 反馈更新，原硬编码 0.1）
pub static CACHE_LEARNING_RATE: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_cache_learning_rate(default_value: f32) -> f32 {
    effective_f32(&CACHE_LEARNING_RATE, default_value)
}

// ── [semantic_cache].similarity_threshold ───────────────────────────────────

/// 语义缓存命中阈值（余弦距离口径，越小越严；0.02 = 代码内历史默认）。
/// 只影响**后续插入**条目的盖章值（与 max_entries 的插入时消费一致）；
/// 存量条目沿用盖章时阈值（vCache 动态调整语义不变）。
pub static SIMILARITY_THRESHOLD: AtomicU32 = AtomicU32::new(F32_UNSET_BITS);
pub fn effective_similarity_threshold(configured: f32) -> f32 {
    effective_f32(&SIMILARITY_THRESHOLD, configured)
}

// ── [hnsw] 结构参数（构建期，仅影响新建索引）────────────────────────────────

/// HNSW 每层最大邻居数（0 = 未设置；历史硬编码 16）
pub static HNSW_M_BUILD: AtomicUsize = AtomicUsize::new(0);
pub fn effective_hnsw_m(default_value: usize) -> usize {
    let v = HNSW_M_BUILD.load(Ordering::Relaxed);
    if v == 0 { default_value } else { v }
}

/// HNSW 底层最大邻居数（0 = 未设置；历史硬编码 32）
pub static HNSW_M0_BUILD: AtomicUsize = AtomicUsize::new(0);
pub fn effective_hnsw_m0(default_value: usize) -> usize {
    let v = HNSW_M0_BUILD.load(Ordering::Relaxed);
    if v == 0 { default_value } else { v }
}

/// HNSW 构建搜索宽度（0 = 未设置；RouterConfig 历史硬编码 100，配置默认 200）
pub static HNSW_EF_CONSTRUCTION_BUILD: AtomicUsize = AtomicUsize::new(0);
pub fn effective_hnsw_ef_construction(default_value: usize) -> usize {
    let v = HNSW_EF_CONSTRUCTION_BUILD.load(Ordering::Relaxed);
    if v == 0 { default_value } else { v }
}
