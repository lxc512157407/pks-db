//! src/config/override.rs 覆盖率驱动测试
//!
//! 补充 config_override_tests.rs 未覆盖的分支：
//! - 顶层 ConfigOverride::apply 的 7 个子配置 Some/None 分支
//! - 每个子配置 Override::apply 的 Some/None 分支
//! - version 透传
//! - 二进制序列化往返（全子配置）
use pks_db::config::{
    BitcaskConfigOverride, Bm25ConfigOverride, Bm25Variant, ConfigOverride, HnswConfigOverride,
    LearningConfigOverride, PksConfig, PluginConfigOverride, SecurityConfigOverride,
    SemanticCacheConfigOverride,
};
use pks_db::storage::binary_codec;
use pks_db::storage::vector::DistanceMetric;

// =========================================================================
// 顶层 ConfigOverride::apply — 每个子配置 Some 分支
// =========================================================================

/// 顶层 apply 对 bitcask Some 覆盖生效
#[test]
fn top_apply_bitcask_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(128),
            gc_threshold_regions: Some(8),
            flush_interval_ms: Some(50),
            batch_buffer_kb: Some(512),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(
        applied.bitcask.region_size_mb, 128,
        "bitcask region_size_mb 覆盖"
    );
    assert_eq!(applied.bitcask.gc_threshold_regions, 8);
    assert_eq!(applied.bitcask.flush_interval_ms, 50);
    assert_eq!(applied.bitcask.batch_buffer_kb, 512);
}

/// 顶层 apply 对 hnsw Some 覆盖生效
#[test]
fn top_apply_hnsw_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        hnsw: Some(HnswConfigOverride {
            m: Some(32),
            m0: Some(64),
            ef_construction: Some(400),
            ef_search: Some(200),
            level_mult: Some(0.5),
            metric: Some(DistanceMetric::L2),
            dim: Some(256),
            pq_m: Some(16),
            search_patience: Some(10),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(applied.hnsw.m, 32, "hnsw m 覆盖");
    assert_eq!(applied.hnsw.ef_search, 200);
    assert_eq!(applied.hnsw.dim, 256);
    assert_eq!(applied.hnsw.metric, DistanceMetric::L2);
}

/// 顶层 apply 对 semantic_cache Some 覆盖生效
#[test]
fn top_apply_semantic_cache_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        semantic_cache: Some(SemanticCacheConfigOverride {
            similarity_threshold: Some(0.05),
            max_entries: Some(5000),
            default_ttl_secs: Some(600),
            learning_rate: Some(0.2),
            initial_epsilon: Some(0.5),
            epsilon_decay: Some(0.99),
            min_epsilon: Some(0.01),
            reward_window: Some(200),
            metric: Some(DistanceMetric::Cosine),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(
        applied.semantic_cache.max_entries, 5000,
        "semantic_cache max_entries 覆盖"
    );
    assert_eq!(applied.semantic_cache.metric, DistanceMetric::Cosine);
}

/// 顶层 apply 对 learning Some 覆盖生效
#[test]
fn top_apply_learning_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        learning: Some(LearningConfigOverride {
            unified_learning_rate: Some(0.05),
            litune_learning_rate: Some(0.2),
            transql_learning_rate: Some(0.02),
            gnn_learning_rate: Some(0.03),
            cache_learning_rate: Some(0.15),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(
        applied.learning.unified_learning_rate, 0.05,
        "learning unified 覆盖"
    );
    assert_eq!(applied.learning.cache_learning_rate, 0.15);
}

/// 顶层 apply 对 security Some 覆盖生效
#[test]
fn top_apply_security_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        security: Some(SecurityConfigOverride {
            tls_min_version: Some("1.2".into()),
            actuate_whitelist: Some("select,insert".into()),
            key_zeroize: Some(false),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(applied.security.tls_min_version, "1.2", "security tls 覆盖");
    assert!(
        !applied.security.key_zeroize,
        "security key_zeroize 覆盖为 false"
    );
}

/// 顶层 apply 对 plugins Some 覆盖生效
#[test]
fn top_apply_plugins_some_override() {
    let base = PksConfig::default();
    let o = ConfigOverride {
        plugins: Some(PluginConfigOverride {
            dsqp_enabled: Some(false),
            bitcask_enabled: Some(false),
            pax_enabled: Some(true),
            crypto_enabled: Some(false),
        }),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert!(!applied.plugins.dsqp_enabled, "plugins dsqp 覆盖为 false");
    assert!(applied.plugins.pax_enabled, "plugins pax 保持 true");
}

// =========================================================================
// 顶层 ConfigOverride::apply — None 分支（回退 base）
// =========================================================================

/// 顶层 apply 对所有 None 字段回退到 base 值
#[test]
fn top_apply_all_none_falls_back_to_base() {
    let base = PksConfig::default();
    let o = ConfigOverride::default();

    let applied = o.apply(&base);

    // version 透传
    assert_eq!(applied.version, base.version, "version 应透传");
    // 所有子配置回退到 base
    assert_eq!(applied.bitcask, base.bitcask, "bitcask 回退");
    assert_eq!(applied.hnsw, base.hnsw, "hnsw 回退");
    assert_eq!(applied.bm25, base.bm25, "bm25 回退");
    assert_eq!(
        applied.semantic_cache, base.semantic_cache,
        "semantic_cache 回退"
    );
    assert_eq!(applied.learning, base.learning, "learning 回退");
    assert_eq!(applied.security, base.security, "security 回退");
    assert_eq!(applied.plugins, base.plugins, "plugins 回退");
}

// =========================================================================
// 子配置 Override::apply — Some 字段覆盖 + None 字段回退
// =========================================================================

/// BitcaskConfigOverride apply 混合 Some/None
#[test]
fn bitcask_override_apply_mixed_some_none() {
    let base = pks_db::config::BitcaskConfig::default();
    let o = BitcaskConfigOverride {
        region_size_mb: Some(256),
        gc_threshold_regions: None, // 回退
        flush_interval_ms: Some(20),
        batch_buffer_kb: None, // 回退
    };

    let applied = o.apply(&base);

    assert_eq!(applied.region_size_mb, 256, "Some 覆盖");
    assert_eq!(
        applied.gc_threshold_regions, base.gc_threshold_regions,
        "None 回退"
    );
    assert_eq!(applied.flush_interval_ms, 20);
    assert_eq!(applied.batch_buffer_kb, base.batch_buffer_kb);
}

/// HnswConfigOverride apply 混合 Some/None
#[test]
fn hnsw_override_apply_mixed_some_none() {
    let base = pks_db::config::HnswConfig::default();
    let o = HnswConfigOverride {
        m: Some(48),
        ef_search: Some(300),
        ..Default::default() // 其余 None
    };

    let applied = o.apply(&base);

    assert_eq!(applied.m, 48, "Some 覆盖");
    assert_eq!(applied.ef_search, 300);
    assert_eq!(applied.m0, base.m0, "None 回退");
    assert_eq!(applied.dim, base.dim, "None 回退");
}

/// SemanticCacheConfigOverride apply 混合
#[test]
fn semantic_cache_override_apply_mixed() {
    let base = pks_db::config::SemanticCacheConfig::default();
    let o = SemanticCacheConfigOverride {
        max_entries: Some(9999),
        default_ttl_secs: Some(999),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(applied.max_entries, 9999);
    assert_eq!(applied.default_ttl_secs, 999);
    assert_eq!(
        applied.similarity_threshold, base.similarity_threshold,
        "None 回退"
    );
}

/// LearningConfigOverride apply 混合
#[test]
fn learning_override_apply_mixed() {
    let base = pks_db::config::LearningConfig::default();
    let o = LearningConfigOverride {
        unified_learning_rate: Some(0.99),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert_eq!(applied.unified_learning_rate, 0.99);
    assert_eq!(
        applied.litune_learning_rate, base.litune_learning_rate,
        "None 回退"
    );
}

/// SecurityConfigOverride apply 混合
#[test]
fn security_override_apply_mixed() {
    let base = pks_db::config::SecurityConfig::default();
    let o = SecurityConfigOverride {
        key_zeroize: Some(false),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert!(!applied.key_zeroize, "Some(false) 覆盖");
    assert_eq!(applied.tls_min_version, base.tls_min_version, "None 回退");
}

/// PluginConfigOverride apply 混合
#[test]
fn plugin_override_apply_mixed() {
    let base = pks_db::config::PluginConfig::default();
    let o = PluginConfigOverride {
        dsqp_enabled: Some(false),
        ..Default::default()
    };

    let applied = o.apply(&base);

    assert!(!applied.dsqp_enabled, "Some(false) 覆盖");
    assert!(applied.bitcask_enabled, "None 回退保持 true");
}

// =========================================================================
// 二进制序列化往返（全子配置）
// =========================================================================

/// 全子配置填充的 ConfigOverride 二进制序列化往返
#[test]
fn full_config_override_binary_serde_roundtrip() {
    let original = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(256),
            gc_threshold_regions: Some(8),
            flush_interval_ms: Some(50),
            batch_buffer_kb: Some(512),
        }),
        hnsw: Some(HnswConfigOverride {
            m: Some(32),
            ef_search: Some(200),
            metric: Some(DistanceMetric::L2),
            ..Default::default()
        }),
        bm25: Some(Bm25ConfigOverride {
            k1: Some(2.0),
            b: Some(0.0), // 合法零值
            delta: Some(0.5),
            variant: Some(Bm25Variant::Bm25Plus),
        }),
        semantic_cache: Some(SemanticCacheConfigOverride {
            max_entries: Some(5000),
            metric: Some(DistanceMetric::Cosine),
            ..Default::default()
        }),
        learning: Some(LearningConfigOverride {
            unified_learning_rate: Some(0.05),
            ..Default::default()
        }),
        security: Some(SecurityConfigOverride {
            tls_min_version: Some("1.2".into()),
            key_zeroize: Some(false),
            ..Default::default()
        }),
        plugins: Some(PluginConfigOverride {
            dsqp_enabled: Some(false),
            ..Default::default()
        }),
    };

    let bytes = binary_codec::serialize(&original).expect("序列化失败");
    let restored: ConfigOverride = binary_codec::deserialize(&bytes).expect("反序列化失败");

    assert_eq!(original, restored, "全子配置往返应一致");
}

/// 空的 ConfigOverride（全 None）二进制序列化往返
#[test]
fn empty_config_override_binary_serde_roundtrip() {
    let original = ConfigOverride::default();

    let bytes = binary_codec::serialize(&original).expect("序列化失败");
    let restored: ConfigOverride = binary_codec::deserialize(&bytes).expect("反序列化失败");

    assert_eq!(original, restored, "空 ConfigOverride 往返应一致");
}

// =========================================================================
// Default 行为
// =========================================================================

/// ConfigOverride::default() 所有字段为 None
#[test]
fn config_override_default_is_all_none() {
    let d = ConfigOverride::default();
    assert!(d.bitcask.is_none(), "default bitcask 应为 None");
    assert!(d.hnsw.is_none());
    assert!(d.bm25.is_none());
    assert!(d.semantic_cache.is_none());
    assert!(d.learning.is_none());
    assert!(d.security.is_none());
    assert!(d.plugins.is_none());
}
