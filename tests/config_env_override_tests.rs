//! config::env_override 集成测试
//! 覆盖 config/env_override.rs：PKS_<SECTION>_<FIELD> 环境变量覆盖（铁律 20）。
//! 通过自定义 MockEnv（实现公开 EnvReader trait）注入，完全不碰全局环境变量，并行安全。

use std::collections::HashMap;

use pks_db::config::env_override::{apply_env_overrides_with, EnvReader};
use pks_db::config::PksConfig;

/// 可注入的环境变量读取器（内存 HashMap），隔离全局环境变量。
struct MockEnv(HashMap<String, String>);
impl MockEnv {
    fn new() -> Self {
        Self(HashMap::new())
    }
    fn set(mut self, k: &str, v: impl Into<String>) -> Self {
        self.0.insert(k.into(), v.into());
        self
    }
}
impl EnvReader for MockEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

#[test]
fn no_env_vars_leaves_config_at_defaults() {
    // Arrange
    let mut cfg = PksConfig::default();
    let before = cfg.clone();

    // Act
    apply_env_overrides_with(&mut cfg, &MockEnv::new()).unwrap();

    // Assert
    assert_eq!(cfg, before);
}

#[test]
fn bitcask_numeric_fields_are_overridden() {
    // Arrange
    let env = MockEnv::new()
        .set("PKS_BITCASK_REGION_SIZE_MB", "128")
        .set("PKS_BITCASK_FLUSH_INTERVAL_MS", "20")
        .set("PKS_BITCASK_GC_THRESHOLD_REGIONS", "8");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(cfg.bitcask.region_size_mb, 128);
    assert_eq!(cfg.bitcask.flush_interval_ms, 20);
    assert_eq!(cfg.bitcask.gc_threshold_regions, 8);
}

#[test]
fn hnsw_numeric_and_metric_are_overridden() {
    // Arrange
    let env = MockEnv::new()
        .set("PKS_HNSW_M", "24")
        .set("PKS_HNSW_EF_SEARCH", "100")
        .set("PKS_HNSW_METRIC", "l2");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(cfg.hnsw.m, 24);
    assert_eq!(cfg.hnsw.ef_search, 100);
    assert_eq!(cfg.hnsw.metric, pks_db::storage::vector::DistanceMetric::L2);
}

#[test]
fn hnsw_metric_accepts_alias_and_rejects_invalid() {
    // Arrange：dot 是 inner_product 别名
    let env = MockEnv::new().set("PKS_HNSW_METRIC", "dot");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(
        cfg.hnsw.metric,
        pks_db::storage::vector::DistanceMetric::InnerProduct
    );

    // 非法 metric → Err（不静默回退）
    let env_bad = MockEnv::new().set("PKS_HNSW_METRIC", "wat");
    let mut cfg_bad = PksConfig::default();
    assert!(apply_env_overrides_with(&mut cfg_bad, &env_bad).is_err());
}

#[test]
fn bm25_fields_overridden_and_invalid_variant_rejected() {
    // Arrange
    let env = MockEnv::new()
        .set("PKS_BM25_K1", "1.5")
        .set("PKS_BM25_VARIANT", "bm25plus");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(cfg.bm25.k1, 1.5);

    // 非法 variant → Err
    let env_bad = MockEnv::new().set("PKS_BM25_VARIANT", "nope");
    let mut cfg_bad = PksConfig::default();
    assert!(apply_env_overrides_with(&mut cfg_bad, &env_bad).is_err());
}

#[test]
fn semantic_cache_metric_invalid_rejected_and_valid_accepted() {
    // Arrange：非法 metric
    let env_bad = MockEnv::new().set("PKS_SEMANTIC_CACHE_METRIC", "bad");
    let mut cfg_bad = PksConfig::default();

    // Act & Assert：非法 → Err
    assert!(apply_env_overrides_with(&mut cfg_bad, &env_bad).is_err());

    // 合法 cosine + max_entries
    let env_ok = MockEnv::new()
        .set("PKS_SEMANTIC_CACHE_METRIC", "cosine")
        .set("PKS_SEMANTIC_CACHE_MAX_ENTRIES", "5000");
    let mut cfg = PksConfig::default();
    apply_env_overrides_with(&mut cfg, &env_ok).unwrap();
    assert_eq!(cfg.semantic_cache.max_entries, 5000);
}

#[test]
fn security_whitelist_valid_accepted_and_invalid_char_rejected() {
    // Arrange：合法白名单（字母/数字/_/-/.）
    let env = MockEnv::new()
        .set("PKS_SECURITY_TLS_MIN_VERSION", "1.3")
        .set("PKS_SECURITY_KEY_ZEROIZE", "true")
        .set("PKS_SECURITY_ACTUATE_WHITELIST", "fn_a, fn-b, fn.c");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(cfg.security.tls_min_version, "1.3");
    assert!(cfg.security.key_zeroize);
    assert!(cfg.security.actuate_whitelist.contains("fn_a"));

    // 非法字符（元素含空格）→ Err
    let env_bad = MockEnv::new().set("PKS_SECURITY_ACTUATE_WHITELIST", "good, ba d");
    let mut cfg_bad = PksConfig::default();
    assert!(apply_env_overrides_with(&mut cfg_bad, &env_bad).is_err());
}

#[test]
fn learning_and_plugin_fields_are_overridden() {
    // Arrange
    let env = MockEnv::new()
        .set("PKS_LEARNING_UNIFIED_LEARNING_RATE", "0.01")
        .set("PKS_PLUGIN_DSQP_ENABLED", "false");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).unwrap();

    // Assert
    assert_eq!(cfg.learning.unified_learning_rate, 0.01);
    assert!(!cfg.plugins.dsqp_enabled);
}

#[test]
fn unparseable_numeric_value_propagates_config_error() {
    // Arrange：非数字赋给数值字段
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "not_a_number");
    let mut cfg = PksConfig::default();

    // Act
    let res = apply_env_overrides_with(&mut cfg, &env);

    // Assert：ConfigError，不静默回退
    assert!(res.is_err());
}
