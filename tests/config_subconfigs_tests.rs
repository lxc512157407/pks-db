//! 子配置默认值测试（S1.29 迁移自 src/config/subconfigs.rs）
use pks_db::config::{
    BitcaskConfig, Bm25Config, HnswConfig, LearningConfig, PluginConfig, SecurityConfig,
    SemanticCacheConfig,
};

/// 各子配置的 Default 与原硬编码值一致
#[test]
fn subconfigs_defaults_match_hardcoded() {
    assert_eq!(BitcaskConfig::default().region_size_mb, 64);
    assert_eq!(HnswConfig::default().ef_construction, 200);
    assert!((Bm25Config::default().k1 - 1.5).abs() < f32::EPSILON);
    assert_eq!(SemanticCacheConfig::default().max_entries, 1000);
    assert!((LearningConfig::default().litune_learning_rate - 0.1).abs() < f32::EPSILON);
    assert_eq!(SecurityConfig::default().tls_min_version, "1.3");
    assert!(PluginConfig::default().dsqp_enabled);
}
