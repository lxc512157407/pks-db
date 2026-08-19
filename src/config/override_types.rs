//! 子配置 Override 结构体定义
//!
//! 每个 `*ConfigOverride` 与 `*Config` 一一对应，以 `Option<T>` 精确表达
//! "显式设置"（Some）与"未设置"（None）。这些类型与宏生成的 `apply` 实现
//! 配合，构成操作层配置覆盖的核心数据结构（S1.18/S1.19）。
//!
//! 序列化分层（DSQP 铁律）：本模块仅派生 `Serialize/Deserialize` 供 bincode
//! 操作层持久化使用，不暴露任何 TOML/JSON 文本接口。
use serde::{Deserialize, Serialize};

use super::subconfigs::Bm25Variant;
use crate::storage::vector::DistanceMetric;

/// Bitcask 配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BitcaskConfigOverride {
    /// Region 封存阈值（MB）
    #[serde(default)]
    pub region_size_mb: Option<u64>,
    /// GC 触发阈值
    #[serde(default)]
    pub gc_threshold_regions: Option<usize>,
    /// Journal 刷盘间隔（ms）
    #[serde(default)]
    pub flush_interval_ms: Option<u64>,
    /// 批量写入缓冲区（KB），CAMAL 专属
    #[serde(default)]
    pub batch_buffer_kb: Option<u64>,
    /// 🟠-24：是否启用存储加密
    #[serde(default)]
    pub enable_encryption: Option<bool>,
    /// 🟠-24：加密 provider 名称
    #[serde(default)]
    pub crypto_provider: Option<String>,
    /// 是否启用 LZ4 值压缩
    #[serde(default)]
    pub enable_compression: Option<bool>,
}

/// HNSW 配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct HnswConfigOverride {
    #[serde(default)]
    pub m: Option<usize>,
    #[serde(default)]
    pub m0: Option<usize>,
    #[serde(default)]
    pub ef_construction: Option<usize>,
    #[serde(default)]
    pub ef_search: Option<usize>,
    #[serde(default)]
    pub level_mult: Option<f64>,
    #[serde(default)]
    pub metric: Option<DistanceMetric>,
    #[serde(default)]
    pub dim: Option<usize>,
    #[serde(default)]
    pub pq_m: Option<usize>,
    #[serde(default)]
    pub search_patience: Option<usize>,
}

/// BM25 配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Bm25ConfigOverride {
    #[serde(default)]
    pub k1: Option<f32>,
    #[serde(default)]
    pub b: Option<f32>,
    #[serde(default)]
    pub delta: Option<f32>,
    #[serde(default)]
    pub variant: Option<Bm25Variant>,
}

/// 语义缓存配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SemanticCacheConfigOverride {
    #[serde(default)]
    pub similarity_threshold: Option<f32>,
    #[serde(default)]
    pub max_entries: Option<usize>,
    #[serde(default)]
    pub default_ttl_secs: Option<u64>,
    #[serde(default)]
    pub learning_rate: Option<f32>,
    #[serde(default)]
    pub initial_epsilon: Option<f32>,
    #[serde(default)]
    pub epsilon_decay: Option<f32>,
    #[serde(default)]
    pub min_epsilon: Option<f32>,
    #[serde(default)]
    pub reward_window: Option<usize>,
    #[serde(default)]
    pub metric: Option<DistanceMetric>,
}

/// 自学习配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LearningConfigOverride {
    #[serde(default)]
    pub unified_learning_rate: Option<f32>,
    #[serde(default)]
    pub litune_learning_rate: Option<f32>,
    #[serde(default)]
    pub transql_learning_rate: Option<f32>,
    #[serde(default)]
    pub gnn_learning_rate: Option<f32>,
    #[serde(default)]
    pub cache_learning_rate: Option<f32>,
}

/// 安全配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SecurityConfigOverride {
    #[serde(default)]
    pub tls_min_version: Option<String>,
    #[serde(default)]
    pub actuate_whitelist: Option<String>,
    #[serde(default)]
    pub key_zeroize: Option<bool>,
    #[serde(default)]
    pub rls_mode: Option<String>,
}

/// 插件配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PluginConfigOverride {
    #[serde(default)]
    pub dsqp_enabled: Option<bool>,
    #[serde(default)]
    pub bitcask_enabled: Option<bool>,
    #[serde(default)]
    pub pax_enabled: Option<bool>,
    #[serde(default)]
    pub crypto_enabled: Option<bool>,
}
