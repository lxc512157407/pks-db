//! ConfigOverride — 分层配置覆盖的顶层结构（操作层二进制持久化专用）
//!
//! 使用 `Option<T>` 精确表达"显式设置"（Some）与"未设置"（None），
//! 避免 merge.rs 中"零值即未设置"的启发式误覆盖合法零值（S1.16）。
//!
//! `apply` 实现由宏生成（S1.19），消除重复代码。
//! 子配置 Override 结构体定义见 [`super::override_types`]。
use serde::{Deserialize, Serialize};

use super::subconfigs::*;

// Re-export 子结构体，使 `crate::config::r#override::*ConfigOverride` 路径
// 在拆分后保持不变（hierarchy.rs、mod.rs 的 pub use 无需改动）
pub use super::override_types::{
    BitcaskConfigOverride, Bm25ConfigOverride, HnswConfigOverride, LearningConfigOverride,
    PluginConfigOverride, SecurityConfigOverride, SemanticCacheConfigOverride,
};

/// 顶层配置覆盖
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ConfigOverride {
    /// Bitcask 覆盖
    #[serde(default)]
    pub bitcask: Option<BitcaskConfigOverride>,
    /// HNSW 覆盖
    #[serde(default)]
    pub hnsw: Option<HnswConfigOverride>,
    /// BM25 覆盖
    #[serde(default)]
    pub bm25: Option<Bm25ConfigOverride>,
    /// 语义缓存覆盖
    #[serde(default)]
    pub semantic_cache: Option<SemanticCacheConfigOverride>,
    /// 自学习覆盖
    #[serde(default)]
    pub learning: Option<LearningConfigOverride>,
    /// 安全覆盖
    #[serde(default)]
    pub security: Option<SecurityConfigOverride>,
    /// 插件覆盖
    #[serde(default)]
    pub plugins: Option<PluginConfigOverride>,
}

/// 生成顶层 `ConfigOverride::apply`（S1.19 宏消除重复）
///
/// `version` 直接透传 base（顶层版本不受覆盖影响），
/// 其余字段走 `Some(覆盖).apply(base) / None(沿用 base)` 模式。
/// 这样顶层 apply 不再手写 40 行样板代码，函数长度合规。
macro_rules! impl_config_override_apply {
    ($override:ty, $base:path, { $($field:ident),+ $(,)? }) => {
        impl $override {
            /// 将覆盖应用到 base，Some 字段采用覆盖值，None 字段沿用 base
            pub fn apply(&self, base: &$base) -> $base {
                $base {
                    version: base.version,
                    $($field: self.$field.as_ref()
                        .map(|o| o.apply(&base.$field))
                        .unwrap_or_else(|| base.$field.clone()),)+
                }
            }
        }
    };
}

impl_config_override_apply!(ConfigOverride, super::PksConfig, {
    bitcask,
    hnsw,
    bm25,
    semantic_cache,
    learning,
    security,
    plugins,
});

/// 为子配置 Override 生成 `apply` 实现（S1.19 宏消除重复）
///
/// 注意：`$base` 必须为 `ident`（结构体名），不能是复合类型，
/// 因为宏内部用 `$base { ... }` 构造结构体字面量。
macro_rules! impl_override_apply {
    ($override:ident, $base:ident, { $($field:ident),+ $(,)? }) => {
        impl $override {
            /// 将覆盖应用到 base，Some 字段采用覆盖值，None 字段沿用 base
            pub fn apply(&self, base: &$base) -> $base {
                $base {
                    $($field: self.$field.clone().unwrap_or_else(|| base.$field.clone()),)+
                }
            }
        }
    };
}

impl_override_apply!(BitcaskConfigOverride, BitcaskConfig, {
    region_size_mb,
    gc_threshold_regions,
    flush_interval_ms,
    batch_buffer_kb,
});

impl_override_apply!(HnswConfigOverride, HnswConfig, {
    m,
    m0,
    ef_construction,
    ef_search,
    level_mult,
    metric,
    dim,
    pq_m,
    search_patience,
});

impl_override_apply!(Bm25ConfigOverride, Bm25Config, {
    k1,
    b,
    delta,
    variant,
});

impl_override_apply!(SemanticCacheConfigOverride, SemanticCacheConfig, {
    similarity_threshold,
    max_entries,
    default_ttl_secs,
    learning_rate,
    initial_epsilon,
    epsilon_decay,
    min_epsilon,
    reward_window,
    metric,
});

impl_override_apply!(LearningConfigOverride, LearningConfig, {
    unified_learning_rate,
    litune_learning_rate,
    transql_learning_rate,
    gnn_learning_rate,
    cache_learning_rate,
});

impl_override_apply!(SecurityConfigOverride, SecurityConfig, {
    tls_min_version,
    actuate_whitelist,
    key_zeroize,
});

impl_override_apply!(PluginConfigOverride, PluginConfig, {
    dsqp_enabled,
    bitcask_enabled,
    pax_enabled,
    crypto_enabled,
});
