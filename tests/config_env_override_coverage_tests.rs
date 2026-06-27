//! config/env_override.rs 覆盖率驱动测试（铁律 20 补充）
//!
//! 使用 MockEnv（HashMap）实现 EnvReader，完全隔离全局环境变量，
//! 天然并行安全。覆盖 apply_*_env 全部子函数的正常路径和错误路径。

use std::collections::HashMap;

use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::config::{Bm25Variant, PksConfig};
use pks_db::storage::vector::DistanceMetric;

// ========================================================================
// MockEnv — 可注入的环境变量读取器（HashMap 实现）
// ========================================================================

/// 测试用 Mock 环境变量读取器，使用 HashMap 模拟环境变量。
struct MockEnv {
    vars: HashMap<String, String>,
}

impl MockEnv {
    fn new() -> Self {
        Self {
            vars: HashMap::new(),
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        self.vars.insert(key.to_string(), value.to_string());
    }
}

impl EnvReader for MockEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

// ========================================================================
// apply_bitcask_env — 4 个字段：全字段覆盖 + 错误路径
// ========================================================================

/// Bitcask region_size_mb 覆盖
#[test]
fn bitcask_region_size_mb_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_REGION_SIZE_MB", "256");
    let original = cfg.bitcask.region_size_mb;

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.bitcask.region_size_mb, 256,
        "PKS_BITCASK_REGION_SIZE_MB=256 应覆盖默认值 {}",
        original
    );
}

/// Bitcask flush_interval_ms 覆盖
#[test]
fn bitcask_flush_interval_ms_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_FLUSH_INTERVAL_MS", "50");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.flush_interval_ms, 50);
}

/// Bitcask gc_threshold_regions 覆盖
#[test]
fn bitcask_gc_threshold_regions_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_GC_THRESHOLD_REGIONS", "8");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.gc_threshold_regions, 8);
}

/// Bitcask batch_buffer_kb 覆盖
#[test]
fn bitcask_batch_buffer_kb_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_BATCH_BUFFER_KB", "512");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.batch_buffer_kb, 512);
}

/// Bitcask 非法 region_size_mb 值返回错误
#[test]
fn bitcask_region_size_mb_invalid_returns_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_REGION_SIZE_MB", "abc");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(result.is_err(), "非法值 'abc' 应返回 ConfigError");
}

// ========================================================================
// apply_hnsw_env — 8 个字段 + metric 枚举 3 变体 + 非法 metric
// ========================================================================

/// HNSW ef_search 覆盖
#[test]
fn hnsw_ef_search_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_EF_SEARCH", "300");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.ef_search, 300);
}

/// HNSW ef_construction 覆盖
#[test]
fn hnsw_ef_construction_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_EF_CONSTRUCTION", "400");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.ef_construction, 400);
}

/// HNSW m 覆盖
#[test]
fn hnsw_m_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_M", "32");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.m, 32);
}

/// HNSW m0 覆盖
#[test]
fn hnsw_m0_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_M0", "64");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.m0, 64);
}

/// HNSW level_mult 覆盖
#[test]
fn hnsw_level_mult_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_LEVEL_MULT", "3");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.level_mult, 3.0);
}

/// HNSW dim 覆盖
#[test]
fn hnsw_dim_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_DIM", "768");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.dim, 768);
}

/// HNSW pq_m 覆盖
#[test]
fn hnsw_pq_m_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_PQ_M", "48");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.pq_m, 48);
}

/// HNSW search_patience 覆盖
#[test]
fn hnsw_search_patience_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_SEARCH_PATIENCE", "5");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.search_patience, 5);
}

/// HNSW metric = cosine
#[test]
fn hnsw_metric_cosine_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "cosine");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.hnsw.metric,
        DistanceMetric::Cosine,
        "PKS_HNSW_METRIC=cosine 应映射到 Cosine"
    );
}

/// HNSW metric = l2
#[test]
fn hnsw_metric_l2_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "l2");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.metric, DistanceMetric::L2);
}

/// HNSW metric = euclidean（l2 别名）
#[test]
fn hnsw_metric_euclidean_alias() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "euclidean");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.metric, DistanceMetric::L2, "euclidean 应映射到 L2");
}

/// HNSW metric = inner_product
#[test]
fn hnsw_metric_inner_product_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "inner_product");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.hnsw.metric, DistanceMetric::InnerProduct);
}

/// HNSW metric = dot（inner_product 别名）
#[test]
fn hnsw_metric_dot_alias() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "dot");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.hnsw.metric,
        DistanceMetric::InnerProduct,
        "dot 应映射到 InnerProduct"
    );
}

/// HNSW 非法 metric 返回错误
#[test]
fn hnsw_metric_invalid_returns_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_HNSW_METRIC", "manhattan");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(
        result.is_err(),
        "非法 metric 'manhattan' 应返回 ConfigError"
    );
}

// ========================================================================
// apply_bm25_env — 4 个字段 + variant 枚举 3 变体 + 非法 variant
// ========================================================================

/// BM25 k1 覆盖
#[test]
fn bm25_k1_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_K1", "2.5");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.bm25.k1 - 2.5).abs() < 1e-6);
}

/// BM25 b 覆盖
#[test]
fn bm25_b_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_B", "0.85");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.bm25.b - 0.85).abs() < 1e-6);
}

/// BM25 delta 覆盖（B57 补齐字段）
#[test]
fn bm25_delta_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_DELTA", "0.1");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.bm25.delta - 0.1).abs() < 1e-6, "BM25 delta 应被覆盖");
}

/// BM25 variant = classic
#[test]
fn bm25_variant_classic_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_VARIANT", "classic");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
}

/// BM25 variant = bm25l
#[test]
fn bm25_variant_bm25l_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_VARIANT", "bm25l");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25L);
}

/// BM25 variant = bm25+
#[test]
fn bm25_variant_bm25plus_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_VARIANT", "bm25+");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25Plus);
}

/// BM25 variant = bm25plus（别名）
#[test]
fn bm25_variant_bm25plus_alias() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_VARIANT", "bm25plus");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.bm25.variant,
        Bm25Variant::Bm25Plus,
        "bm25plus 应映射到 Bm25Plus"
    );
}

/// BM25 非法 variant 返回错误
#[test]
fn bm25_variant_invalid_returns_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_VARIANT", "bm25turbo");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(
        result.is_err(),
        "非法 variant 'bm25turbo' 应返回 ConfigError"
    );
}

// ========================================================================
// apply_semantic_cache_env — 9 个字段 + metric 枚举 + 非法 metric
// ========================================================================

/// SemanticCache max_entries 覆盖
#[test]
fn semantic_cache_max_entries_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_MAX_ENTRIES", "5000");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.max_entries, 5000);
}

/// SemanticCache similarity_threshold 覆盖
#[test]
fn semantic_cache_similarity_threshold_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_SIMILARITY_THRESHOLD", "0.95");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.semantic_cache.similarity_threshold - 0.95).abs() < 1e-6);
}

/// SemanticCache default_ttl_secs 覆盖
#[test]
fn semantic_cache_default_ttl_secs_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_DEFAULT_TTL_SECS", "7200");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.default_ttl_secs, 7200);
}

/// SemanticCache learning_rate 覆盖
#[test]
fn semantic_cache_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_LEARNING_RATE", "0.5");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.semantic_cache.learning_rate - 0.5).abs() < 1e-6);
}

/// SemanticCache initial_epsilon 覆盖
#[test]
fn semantic_cache_initial_epsilon_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_INITIAL_EPSILON", "0.2");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.semantic_cache.initial_epsilon - 0.2).abs() < 1e-6);
}

/// SemanticCache epsilon_decay 覆盖
#[test]
fn semantic_cache_epsilon_decay_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_EPSILON_DECAY", "0.98");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.semantic_cache.epsilon_decay - 0.98).abs() < 1e-6);
}

/// SemanticCache min_epsilon 覆盖
#[test]
fn semantic_cache_min_epsilon_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_MIN_EPSILON", "0.01");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.semantic_cache.min_epsilon - 0.01).abs() < 1e-6);
}

/// SemanticCache reward_window 覆盖
#[test]
fn semantic_cache_reward_window_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_REWARD_WINDOW", "200");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.reward_window, 200);
}

/// SemanticCache metric = cosine
#[test]
fn semantic_cache_metric_cosine_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_METRIC", "cosine");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.metric, DistanceMetric::Cosine);
}

/// SemanticCache metric = l2
#[test]
fn semantic_cache_metric_l2_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_METRIC", "l2");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.metric, DistanceMetric::L2);
}

/// SemanticCache metric = dot
#[test]
fn semantic_cache_metric_dot_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_METRIC", "dot");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.semantic_cache.metric, DistanceMetric::InnerProduct);
}

/// SemanticCache 非法 metric 返回错误
#[test]
fn semantic_cache_metric_invalid_returns_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SEMANTIC_CACHE_METRIC", "manhattan");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(result.is_err(), "非法 metric 应返回 ConfigError");
}

// ========================================================================
// apply_security_env — tls_min_version, key_zeroize, actuate_whitelist
// ========================================================================

/// Security tls_min_version 覆盖
#[test]
fn security_tls_min_version_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_TLS_MIN_VERSION", "1.3");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.security.tls_min_version, "1.3");
}

/// Security key_zeroize 覆盖
#[test]
fn security_key_zeroize_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_KEY_ZEROIZE", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!(!cfg.security.key_zeroize, "key_zeroize 应被覆盖为 false");
}

/// Security actuate_whitelist 覆盖
#[test]
fn security_actuate_whitelist_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_ACTUATE_WHITELIST", "admin,monitor,db_reader");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.security.actuate_whitelist, "admin,monitor,db_reader",
        "actuate_whitelist 应被覆盖"
    );
}

/// Security actuate_whitelist 非法字符返回错误（感叹号）
#[test]
fn security_actuate_whitelist_invalid_char_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_ACTUATE_WHITELIST", "admin!root");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(
        result.is_err(),
        "actuate_whitelist 包含非法字符应返回 ConfigError"
    );
}

/// Security actuate_whitelist 包含下划线和连字符（合法）
#[test]
fn security_actuate_whitelist_valid_special_chars() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_ACTUATE_WHITELIST", "svc_read-only, backup_v2");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.security.actuate_whitelist, "svc_read-only, backup_v2",
        "下划线和连字符应在白名单中合法"
    );
}

/// Security actuate_whitelist 空元素合法（跳过）
#[test]
fn security_actuate_whitelist_empty_element_skipped() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_ACTUATE_WHITELIST", "admin,,monitor");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.security.actuate_whitelist, "admin,,monitor",
        "空元素应被跳过不报错"
    );
}

/// Security actuate_whitelist 空格元素合法（trim 后跳过）
#[test]
fn security_actuate_whitelist_spaces_trimmed() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_SECURITY_ACTUATE_WHITELIST", "admin , monitor");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.security.actuate_whitelist, "admin , monitor",
        "空格应被 trim 后合法"
    );
}

// ========================================================================
// apply_learning_env — 5 个学习率字段
// ========================================================================

/// Learning unified_learning_rate 覆盖
#[test]
fn learning_unified_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_LEARNING_UNIFIED_LEARNING_RATE", "0.01");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.learning.unified_learning_rate - 0.01).abs() < 1e-8);
}

/// Learning litune_learning_rate 覆盖
#[test]
fn learning_litune_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_LEARNING_LITUNE_LEARNING_RATE", "0.001");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.learning.litune_learning_rate - 0.001).abs() < 1e-8);
}

/// Learning transql_learning_rate 覆盖
#[test]
fn learning_transql_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_LEARNING_TRANSQL_LEARNING_RATE", "5e-4");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.learning.transql_learning_rate - 5e-4).abs() < 1e-10);
}

/// Learning gnn_learning_rate 覆盖
#[test]
fn learning_gnn_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_LEARNING_GNN_LEARNING_RATE", "0.05");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.learning.gnn_learning_rate - 0.05).abs() < 1e-8);
}

/// Learning cache_learning_rate 覆盖
#[test]
fn learning_cache_learning_rate_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_LEARNING_CACHE_LEARNING_RATE", "0.02");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.learning.cache_learning_rate - 0.02).abs() < 1e-8);
}

// ========================================================================
// apply_plugin_env — 4 个布尔开关字段
// ========================================================================

/// Plugin dsqp_enabled 覆盖
#[test]
fn plugin_dsqp_enabled_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_PLUGIN_DSQP_ENABLED", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!(!cfg.plugins.dsqp_enabled, "dsqp_enabled 应被覆盖为 false");
}

/// Plugin bitcask_enabled 覆盖
#[test]
fn plugin_bitcask_enabled_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_PLUGIN_BITCASK_ENABLED", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!(!cfg.plugins.bitcask_enabled);
}

/// Plugin pax_enabled 覆盖
#[test]
fn plugin_pax_enabled_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_PLUGIN_PAX_ENABLED", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!(!cfg.plugins.pax_enabled);
}

/// Plugin crypto_enabled 覆盖
#[test]
fn plugin_crypto_enabled_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_PLUGIN_CRYPTO_ENABLED", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!(!cfg.plugins.crypto_enabled);
}

// ========================================================================
// 集成场景：多 Section 同时覆盖
// ========================================================================

/// 同时覆盖多个 section 的字段
#[test]
fn multi_section_override() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_REGION_SIZE_MB", "128");
    env.set("PKS_HNSW_EF_SEARCH", "500");
    env.set("PKS_BM25_K1", "1.8");
    env.set("PKS_SEMANTIC_CACHE_MAX_ENTRIES", "10000");
    env.set("PKS_LEARNING_UNIFIED_LEARNING_RATE", "0.005");
    env.set("PKS_PLUGIN_DSQP_ENABLED", "false");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.region_size_mb, 128);
    assert_eq!(cfg.hnsw.ef_search, 500);
    assert!((cfg.bm25.k1 - 1.8).abs() < 1e-6);
    assert_eq!(cfg.semantic_cache.max_entries, 10000);
    assert!((cfg.learning.unified_learning_rate - 0.005).abs() < 1e-8);
    assert!(!cfg.plugins.dsqp_enabled);
}

/// 未设置任何环境变量时配置保持不变
#[test]
fn no_env_vars_keeps_defaults() {
    // Arrange
    let mut cfg = PksConfig::default();
    let defaults = cfg.clone();
    let env = MockEnv::new();

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(
        cfg.bitcask.region_size_mb, defaults.bitcask.region_size_mb,
        "未设置环境变量时 region_size_mb 应保持不变"
    );
    assert_eq!(
        cfg.hnsw.ef_search, defaults.hnsw.ef_search,
        "未设置环境变量时 ef_search 应保持不变"
    );
}

// ========================================================================
// 边界：u64 和 f32 的 FromStr 解析
// ========================================================================

/// u64 字段大值（接近 u64::MAX 一半）
#[test]
fn u64_large_value_parsed() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_REGION_SIZE_MB", "1000000");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.region_size_mb, 1_000_000);
}

/// u64 字段零值
#[test]
fn u64_zero_value_parsed() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_FLUSH_INTERVAL_MS", "0");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert_eq!(cfg.bitcask.flush_interval_ms, 0, "零值应合法");
}

/// f32 字段负值
#[test]
fn f32_negative_value_parsed() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BM25_K1", "-1.0");

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

    // Assert
    assert!((cfg.bm25.k1 - (-1.0)).abs() < 1e-6, "负值应被解析");
}

/// u64 字段负值返回错误
#[test]
fn u64_negative_value_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let mut env = MockEnv::new();
    env.set("PKS_BITCASK_REGION_SIZE_MB", "-5");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    assert!(result.is_err(), "u64 字段负值应返回解析错误");
}
