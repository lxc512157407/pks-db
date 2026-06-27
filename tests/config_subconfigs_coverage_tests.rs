//! config/subconfigs.rs 覆盖率驱动测试
//!
//! 源文件是纯数据结构定义（8 struct + 1 enum + 8 Default impl），无业务逻辑分支。
//! 覆盖率由以下 derive 代码路径驱动：
//! - Default impl（每个 struct 的默认值构造）
//! - Serialize/Deserialize（serde roundtrip）
//! - PartialEq（字段级相等比较）
//! - Debug/Clone
//!
//! 已有 config_subconfigs_tests.rs 仅抽样断言了部分 Default 值，
//! 本文件补全：每个 struct 全字段 Default 精确断言 + serde roundtrip + Bm25Variant 全变体。

use pks_db::config::{
    BitcaskConfig, Bm25Config, Bm25Variant, HnswConfig, LearningConfig, PluginConfig,
    SecurityConfig, SemanticCacheConfig,
};
use pks_db::storage::vector::DistanceMetric;

// ============================================================================
// BitcaskConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 BitcaskConfig::default() 全字段精确值。
/// 这些值是生产环境默认参数，变更需评估性能影响。
#[test]
fn bitcask_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = BitcaskConfig::default();

    // Assert — 全字段精确断言
    assert_eq!(cfg.region_size_mb, 64, "region_size_mb 默认应为 64");
    assert_eq!(
        cfg.gc_threshold_regions, 4,
        "gc_threshold_regions 默认应为 4"
    );
    assert_eq!(cfg.flush_interval_ms, 10, "flush_interval_ms 默认应为 10");
    assert_eq!(cfg.batch_buffer_kb, 256, "batch_buffer_kb 默认应为 256");
}

/// 验证 BitcaskConfig serde roundtrip 保留所有字段。
#[test]
fn bitcask_config_roundtrips_through_serde_json() {
    // Arrange
    let original = BitcaskConfig {
        region_size_mb: 128,
        gc_threshold_regions: 8,
        flush_interval_ms: 50,
        batch_buffer_kb: 512,
    };

    // Act — roundtrip
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: BitcaskConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

/// 验证 BitcaskConfig #[serde(default)] 缺省字段回退。
#[test]
fn bitcask_config_omitted_fields_fall_back_to_default() {
    // Arrange — 空 JSON 对象
    let json = "{}";

    // Act
    let cfg: BitcaskConfig = serde_json::from_str(json).expect("反序列化失败");

    // Assert — 全部回退到 Default
    assert_eq!(cfg, BitcaskConfig::default());
}

// ============================================================================
// HnswConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 HnswConfig::default() 全字段精确值。
#[test]
fn hnsw_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = HnswConfig::default();

    // Assert — 全字段精确断言
    assert_eq!(cfg.m, 16, "m 默认应为 16");
    assert_eq!(cfg.m0, 32, "m0 默认应为 32");
    assert_eq!(cfg.ef_construction, 200, "ef_construction 默认应为 200");
    assert_eq!(cfg.ef_search, 100, "ef_search 默认应为 100");
    assert!(
        (cfg.level_mult - 1.0 / (16.0f64).ln()).abs() < f64::EPSILON,
        "level_mult 默认应为 1/ln(16)"
    );
    assert_eq!(cfg.metric, DistanceMetric::Cosine, "metric 默认应为 Cosine");
    assert_eq!(cfg.dim, 128, "dim 默认应为 128");
    assert_eq!(cfg.pq_m, 0, "pq_m 默认应为 0");
    assert_eq!(cfg.search_patience, 5, "search_patience 默认应为 5");
}

/// 验证 HnswConfig serde roundtrip 保留所有字段。
#[test]
fn hnsw_config_roundtrips_through_serde_json() {
    // Arrange
    let original = HnswConfig {
        m: 24,
        m0: 48,
        ef_construction: 300,
        ef_search: 150,
        level_mult: 0.5,
        metric: DistanceMetric::L2,
        dim: 256,
        pq_m: 8,
        search_patience: 10,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: HnswConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// Bm25Config + Bm25Variant: 全字段 Default + 全变体 + serde
// ============================================================================

/// 验证 Bm25Config::default() 全字段精确值。
#[test]
fn bm25_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = Bm25Config::default();

    // Assert
    assert!((cfg.k1 - 1.5).abs() < f32::EPSILON, "k1 默认应为 1.5");
    assert!((cfg.b - 0.75).abs() < f32::EPSILON, "b 默认应为 0.75");
    assert!((cfg.delta - 1.0).abs() < f32::EPSILON, "delta 默认应为 1.0");
    assert_eq!(
        cfg.variant,
        Bm25Variant::Classic,
        "variant 默认应为 Classic"
    );
}

/// 验证 Bm25Variant 全变体 serde roundtrip。
/// 覆盖 enum 的所有序列化分支。
#[test]
fn bm25_variant_all_variants_roundtrip_through_serde() {
    // Arrange — 三个变体
    let variants = [
        Bm25Variant::Classic,
        Bm25Variant::Bm25L,
        Bm25Variant::Bm25Plus,
    ];

    for variant in variants {
        // Act
        let json = serde_json::to_string(&variant).expect("序列化失败");
        let restored: Bm25Variant = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        assert_eq!(
            restored, variant,
            "Bm25Variant 变体 {:?} roundtrip 失败",
            variant
        );
    }
}

/// 验证 Bm25Config serde roundtrip 保留所有字段。
#[test]
fn bm25_config_roundtrips_through_serde_json() {
    // Arrange
    let original = Bm25Config {
        k1: 2.0,
        b: 0.5,
        delta: 1.5,
        variant: Bm25Variant::Bm25Plus,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: Bm25Config = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// SemanticCacheConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 SemanticCacheConfig::default() 全字段精确值。
#[test]
fn semantic_cache_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = SemanticCacheConfig::default();

    // Assert
    assert!(
        (cfg.similarity_threshold - 0.02).abs() < f32::EPSILON,
        "similarity_threshold 默认应为 0.02"
    );
    assert_eq!(cfg.max_entries, 1000, "max_entries 默认应为 1000");
    assert_eq!(cfg.default_ttl_secs, 300, "default_ttl_secs 默认应为 300");
    assert!(
        (cfg.learning_rate - 0.1).abs() < f32::EPSILON,
        "learning_rate 默认应为 0.1"
    );
    assert!(
        (cfg.initial_epsilon - 0.3).abs() < f32::EPSILON,
        "initial_epsilon 默认应为 0.3"
    );
    assert!(
        (cfg.epsilon_decay - 0.995).abs() < f32::EPSILON,
        "epsilon_decay 默认应为 0.995"
    );
    assert!(
        (cfg.min_epsilon - 0.05).abs() < f32::EPSILON,
        "min_epsilon 默认应为 0.05"
    );
    assert_eq!(cfg.reward_window, 100, "reward_window 默认应为 100");
    assert_eq!(cfg.metric, DistanceMetric::Cosine, "metric 默认应为 Cosine");
}

/// 验证 SemanticCacheConfig serde roundtrip 保留所有字段。
#[test]
fn semantic_cache_config_roundtrips_through_serde_json() {
    // Arrange
    let original = SemanticCacheConfig {
        similarity_threshold: 0.05,
        max_entries: 5000,
        default_ttl_secs: 600,
        learning_rate: 0.05,
        initial_epsilon: 0.5,
        epsilon_decay: 0.98,
        min_epsilon: 0.01,
        reward_window: 200,
        metric: DistanceMetric::L2,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: SemanticCacheConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// LearningConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 LearningConfig::default() 全字段精确值。
#[test]
fn learning_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = LearningConfig::default();

    // Assert
    assert!(
        (cfg.unified_learning_rate - 0.01).abs() < f32::EPSILON,
        "unified_learning_rate 默认应为 0.01"
    );
    assert!(
        (cfg.litune_learning_rate - 0.1).abs() < f32::EPSILON,
        "litune_learning_rate 默认应为 0.1"
    );
    assert!(
        (cfg.transql_learning_rate - 0.01).abs() < f32::EPSILON,
        "transql_learning_rate 默认应为 0.01"
    );
    assert!(
        (cfg.gnn_learning_rate - 0.01).abs() < f32::EPSILON,
        "gnn_learning_rate 默认应为 0.01"
    );
    assert!(
        (cfg.cache_learning_rate - 0.1).abs() < f32::EPSILON,
        "cache_learning_rate 默认应为 0.1"
    );
}

/// 验证 LearningConfig serde roundtrip。
#[test]
fn learning_config_roundtrips_through_serde_json() {
    // Arrange
    let original = LearningConfig {
        unified_learning_rate: 0.02,
        litune_learning_rate: 0.2,
        transql_learning_rate: 0.03,
        gnn_learning_rate: 0.04,
        cache_learning_rate: 0.15,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: LearningConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// SecurityConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 SecurityConfig::default() 全字段精确值。
#[test]
fn security_config_default_matches_all_hardcoded_values() {
    // Act
    let cfg = SecurityConfig::default();

    // Assert
    assert_eq!(cfg.tls_min_version, "1.3", "tls_min_version 默认应为 1.3");
    assert!(
        cfg.actuate_whitelist.is_empty(),
        "actuate_whitelist 默认应为空字符串"
    );
    assert!(cfg.key_zeroize, "key_zeroize 默认应为 true");
}

/// 验证 SecurityConfig serde roundtrip。
#[test]
fn security_config_roundtrips_through_serde_json() {
    // Arrange
    let original = SecurityConfig {
        tls_min_version: "1.2".to_string(),
        actuate_whitelist: "bitcask,pax".to_string(),
        key_zeroize: false,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: SecurityConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// PluginConfig: 全字段 Default + serde roundtrip
// ============================================================================

/// 验证 PluginConfig::default() 全字段精确值。
#[test]
fn plugin_config_default_all_plugins_enabled() {
    // Act
    let cfg = PluginConfig::default();

    // Assert — 所有插件默认启用
    assert!(cfg.dsqp_enabled, "dsqp_enabled 默认应为 true");
    assert!(cfg.bitcask_enabled, "bitcask_enabled 默认应为 true");
    assert!(cfg.pax_enabled, "pax_enabled 默认应为 true");
    assert!(cfg.crypto_enabled, "crypto_enabled 默认应为 true");
}

/// 验证 PluginConfig serde roundtrip（含禁用场景）。
#[test]
fn plugin_config_roundtrips_with_disabled_plugins() {
    // Arrange — 全部禁用
    let original = PluginConfig {
        dsqp_enabled: false,
        bitcask_enabled: false,
        pax_enabled: false,
        crypto_enabled: false,
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let restored: PluginConfig = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(restored, original, "roundtrip 后应字段一致");
}

// ============================================================================
// Debug/Clone derive 行为
// ============================================================================

/// 验证所有子配置的 Debug 输出包含结构体名。
/// 覆盖 Debug derive 代码路径。
#[test]
fn all_subconfigs_debug_output_contains_struct_name() {
    // Act — 格式化 Debug
    let bitcask_dbg = format!("{:?}", BitcaskConfig::default());
    let hnsw_dbg = format!("{:?}", HnswConfig::default());
    let bm25_dbg = format!("{:?}", Bm25Config::default());
    let semcache_dbg = format!("{:?}", SemanticCacheConfig::default());
    let learning_dbg = format!("{:?}", LearningConfig::default());
    let security_dbg = format!("{:?}", SecurityConfig::default());
    let plugin_dbg = format!("{:?}", PluginConfig::default());

    // Assert — 每个结构体名都应出现在 Debug 输出中
    assert!(
        bitcask_dbg.contains("BitcaskConfig"),
        "BitcaskConfig Debug 缺失"
    );
    assert!(hnsw_dbg.contains("HnswConfig"), "HnswConfig Debug 缺失");
    assert!(bm25_dbg.contains("Bm25Config"), "Bm25Config Debug 缺失");
    assert!(
        semcache_dbg.contains("SemanticCacheConfig"),
        "SemanticCacheConfig Debug 缺失"
    );
    assert!(
        learning_dbg.contains("LearningConfig"),
        "LearningConfig Debug 缺失"
    );
    assert!(
        security_dbg.contains("SecurityConfig"),
        "SecurityConfig Debug 缺失"
    );
    assert!(
        plugin_dbg.contains("PluginConfig"),
        "PluginConfig Debug 缺失"
    );
}

/// 验证所有子配置的 Clone 创建相等副本。
/// 覆盖 Clone + PartialEq derive 代码路径。
#[test]
fn all_subconfigs_clone_produces_equal_instance() {
    // Act — Clone 后比较相等
    assert_eq!(BitcaskConfig::default().clone(), BitcaskConfig::default());
    assert_eq!(HnswConfig::default().clone(), HnswConfig::default());
    assert_eq!(Bm25Config::default().clone(), Bm25Config::default());
    assert_eq!(
        SemanticCacheConfig::default().clone(),
        SemanticCacheConfig::default()
    );
    assert_eq!(LearningConfig::default().clone(), LearningConfig::default());
    assert_eq!(SecurityConfig::default().clone(), SecurityConfig::default());
    assert_eq!(PluginConfig::default().clone(), PluginConfig::default());
}

/// 验证 PartialEq 在字段不同时返回 false（负面断言）。
/// 确保 PartialEq 不是恒真。
#[test]
fn subconfigs_partial_eq_detects_field_differences() {
    // Arrange — 修改一个字段
    let mut modified = BitcaskConfig::default();
    modified.region_size_mb = 999;

    // Assert — 不同应不相等
    assert_ne!(
        modified,
        BitcaskConfig::default(),
        "字段不同时 PartialEq 应返回 false"
    );
}

// ============================================================================
// #[serde(default)] 全局回退验证
// ============================================================================

/// 验证所有子配置在空 JSON 对象下回退到 Default。
/// 这是 #[serde(default)] 在每个 struct 级别的契约。
#[test]
fn all_subconfigs_empty_json_falls_back_to_default() {
    // Arrange
    let empty = "{}";

    // Act + Assert — 每个配置反序列化空对象应等于 Default
    let bc: BitcaskConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(bc, BitcaskConfig::default());

    let hc: HnswConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(hc, HnswConfig::default());

    let bmc: Bm25Config = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(bmc, Bm25Config::default());

    let scc: SemanticCacheConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(scc, SemanticCacheConfig::default());

    let lc: LearningConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(lc, LearningConfig::default());

    let sc: SecurityConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(sc, SecurityConfig::default());

    let pc: PluginConfig = serde_json::from_str(empty).expect("反序列化失败");
    assert_eq!(pc, PluginConfig::default());
}
