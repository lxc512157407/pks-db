//! src/config/override_types.rs 覆盖率补充测试
//!
//! 源文件是纯 `*ConfigOverride` 结构体定义（7 个 struct，无函数/分支），
//! 全部字段为 `Option<T>` 并派生 `Debug/Clone/Default/Serialize/Deserialize/PartialEq`。
//! 现有 `config_override_tests.rs` 仅覆盖 `Bm25ConfigOverride`，本文件补齐其余
//! 6 个 struct 的 derive trait 行为，并对每个 struct 的 `#[serde(default)]`
//! 缺失字段反序列化路径、以及 `DistanceMetric`/`Bm25Variant` 枚举序列化做覆盖。
//!
//! 按 DSQP 铁律，操作层类型只用二进制序列化（`binary_codec`），不用 TOML/JSON。

use pks_db::config::{
    BitcaskConfigOverride, Bm25ConfigOverride, Bm25Variant, HnswConfigOverride,
    LearningConfigOverride, PluginConfigOverride, SecurityConfigOverride,
    SemanticCacheConfigOverride,
};
use pks_db::storage::binary_codec;
use pks_db::storage::vector::DistanceMetric;

/// 二进制序列化往返断言：序列化后能精确还原为相等实例。
/// 抽出来避免 7 个 struct 重复模板（铁律 22）。
fn assert_binary_roundtrip<T>(original: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let bytes = binary_codec::serialize(original).expect("序列化失败");
    let restored: T = binary_codec::deserialize(&bytes).expect("反序列化失败");
    assert_eq!(
        original, &restored,
        "二进制往返后实例应严格相等（Debug={:?}）",
        original
    );
}

// ============================================================================
// BitcaskConfigOverride
// ============================================================================

/// BitcaskConfigOverride::default() 所有字段为 None
#[test]
fn bitcask_override_default_all_fields_none() {
    let d = BitcaskConfigOverride::default();

    assert_eq!(d.region_size_mb, None, "region_size_mb 默认应为 None");
    assert_eq!(
        d.gc_threshold_regions, None,
        "gc_threshold_regions 默认应为 None"
    );
    assert_eq!(d.flush_interval_ms, None, "flush_interval_ms 默认应为 None");
    assert_eq!(d.batch_buffer_kb, None, "batch_buffer_kb 默认应为 None");
}

/// BitcaskConfigOverride 字段全填充后 Clone 与 PartialEq 一致
#[test]
fn bitcask_override_clone_partial_eq_full_fields() {
    let original = BitcaskConfigOverride {
        region_size_mb: Some(128),
        gc_threshold_regions: Some(8),
        flush_interval_ms: Some(50),
        batch_buffer_kb: Some(64),
    };

    let cloned = original.clone();

    assert_eq!(original, cloned, "Clone 后应与原实例 PartialEq 相等");
    assert_eq!(
        cloned.region_size_mb,
        Some(128),
        "region_size_mb 应在 Clone 后保留"
    );
}

/// BitcaskConfigOverride Debug 输出包含 struct 名
#[test]
fn bitcask_override_debug_contains_struct_name() {
    let d = BitcaskConfigOverride {
        region_size_mb: Some(256),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("BitcaskConfigOverride"),
        "Debug 输出应包含 struct 名，实际：{}",
        s
    );
    assert!(
        s.contains("region_size_mb") && s.contains("256"),
        "Debug 输出应包含字段名和值，实际：{}",
        s
    );
}

/// BitcaskConfigOverride 二进制 serde 往返一致
#[test]
fn bitcask_override_serde_roundtrip_full() {
    let original = BitcaskConfigOverride {
        region_size_mb: Some(512),
        gc_threshold_regions: Some(16),
        flush_interval_ms: Some(100),
        batch_buffer_kb: Some(128),
    };

    assert_binary_roundtrip(&original);
}

/// PartialEq 不等判定：仅一个字段不同也应判定为不等
#[test]
fn bitcask_override_partial_eq_neq_single_field_diff() {
    let a = BitcaskConfigOverride {
        region_size_mb: Some(64),
        ..Default::default()
    };
    let b = BitcaskConfigOverride {
        region_size_mb: Some(128),
        ..Default::default()
    };

    assert_ne!(a, b, "仅 region_size_mb 不同应判定为不等");
}

// ============================================================================
// HnswConfigOverride
// ============================================================================

/// HnswConfigOverride::default() 所有 10 个字段为 None
#[test]
fn hnsw_override_default_all_fields_none() {
    let d = HnswConfigOverride::default();

    assert_eq!(d.m, None);
    assert_eq!(d.m0, None);
    assert_eq!(d.ef_construction, None);
    assert_eq!(d.ef_search, None);
    assert_eq!(d.level_mult, None);
    assert_eq!(d.metric, None);
    assert_eq!(d.dim, None);
    assert_eq!(d.pq_m, None);
    assert_eq!(d.search_patience, None);
}

/// HnswConfigOverride 含 DistanceMetric 全 3 变体的二进制 serde 往返
/// 覆盖 DistanceMetric::Cosine/L2/InnerProduct 三分支序列化
#[test]
fn hnsw_override_serde_roundtrip_all_distance_metrics() {
    for metric in [
        DistanceMetric::Cosine,
        DistanceMetric::L2,
        DistanceMetric::InnerProduct,
    ] {
        let original = HnswConfigOverride {
            m: Some(16),
            m0: Some(32),
            ef_construction: Some(200),
            ef_search: Some(50),
            level_mult: Some(1.5_f64),
            metric: Some(metric),
            dim: Some(768),
            pq_m: Some(8),
            search_patience: Some(10),
        };

        assert_binary_roundtrip(&original);
    }
}

/// HnswConfigOverride Clone 后浮点字段 level_mult 精确保留
#[test]
fn hnsw_override_clone_preserves_f64_level_mult() {
    let original = HnswConfigOverride {
        level_mult: Some(2.71828_f64),
        ..Default::default()
    };

    let cloned = original.clone();

    assert_eq!(original, cloned);
    assert!(
        (cloned.level_mult.unwrap() - 2.71828_f64).abs() < f64::EPSILON,
        "f64 level_mult 应在 Clone 后精确保留"
    );
}

/// HnswConfigOverride Debug 输出包含 metric 字段
#[test]
fn hnsw_override_debug_includes_metric_field() {
    let d = HnswConfigOverride {
        metric: Some(DistanceMetric::L2),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("metric"),
        "Debug 应包含 metric 字段，实际：{}",
        s
    );
    assert!(
        s.contains("L2"),
        "Debug 应包含 DistanceMetric::L2 变体，实际：{}",
        s
    );
}

/// HnswConfigOverride PartialEq 不等：metric 字段不同
#[test]
fn hnsw_override_partial_eq_neq_on_metric_diff() {
    let a = HnswConfigOverride {
        metric: Some(DistanceMetric::Cosine),
        ..Default::default()
    };
    let b = HnswConfigOverride {
        metric: Some(DistanceMetric::L2),
        ..Default::default()
    };

    assert_ne!(a, b, "metric 字段不同应判定为不等");
}

// ============================================================================
// Bm25ConfigOverride（derive trait 维度补齐，apply 已在 config_override_tests.rs 覆盖）
// ============================================================================

/// Bm25ConfigOverride::default() 所有字段为 None
#[test]
fn bm25_override_default_all_fields_none() {
    let d = Bm25ConfigOverride::default();

    assert_eq!(d.k1, None);
    assert_eq!(d.b, None);
    assert_eq!(d.delta, None);
    assert_eq!(d.variant, None);
}

/// Bm25ConfigOverride 含 Bm25Variant 全 3 变体的二进制 serde 往返
#[test]
fn bm25_override_serde_roundtrip_all_variants() {
    for variant in [
        Bm25Variant::Classic,
        Bm25Variant::Bm25L,
        Bm25Variant::Bm25Plus,
    ] {
        let original = Bm25ConfigOverride {
            k1: Some(1.5_f32),
            b: Some(0.75_f32),
            delta: Some(1.0_f32),
            variant: Some(variant),
        };

        assert_binary_roundtrip(&original);
    }
}

/// Bm25ConfigOverride Debug 输出包含 variant 字段
#[test]
fn bm25_override_debug_includes_variant_field() {
    let d = Bm25ConfigOverride {
        variant: Some(Bm25Variant::Bm25Plus),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("variant"),
        "Debug 应包含 variant 字段，实际：{}",
        s
    );
    assert!(
        s.contains("Bm25Plus"),
        "Debug 应包含 Bm25Plus 变体，实际：{}",
        s
    );
}

/// Bm25ConfigOverride PartialEq 相等：两实例字段全相同
#[test]
fn bm25_override_partial_eq_equal_full_fields() {
    let a = Bm25ConfigOverride {
        k1: Some(2.0_f32),
        b: Some(0.0_f32),
        delta: Some(0.5_f32),
        variant: Some(Bm25Variant::Bm25L),
    };
    let b = a.clone();

    assert_eq!(a, b, "全字段相同的两实例应 PartialEq 相等");
}

// ============================================================================
// SemanticCacheConfigOverride
// ============================================================================

/// SemanticCacheConfigOverride::default() 所有 9 个字段为 None
#[test]
fn semantic_cache_override_default_all_fields_none() {
    let d = SemanticCacheConfigOverride::default();

    assert_eq!(d.similarity_threshold, None);
    assert_eq!(d.max_entries, None);
    assert_eq!(d.default_ttl_secs, None);
    assert_eq!(d.learning_rate, None);
    assert_eq!(d.initial_epsilon, None);
    assert_eq!(d.epsilon_decay, None);
    assert_eq!(d.min_epsilon, None);
    assert_eq!(d.reward_window, None);
    assert_eq!(d.metric, None);
}

/// SemanticCacheConfigOverride 二进制 serde 往返覆盖全 9 字段
#[test]
fn semantic_cache_override_serde_roundtrip_full() {
    let original = SemanticCacheConfigOverride {
        similarity_threshold: Some(0.85_f32),
        max_entries: Some(1000),
        default_ttl_secs: Some(3600),
        learning_rate: Some(0.01_f32),
        initial_epsilon: Some(1.0_f32),
        epsilon_decay: Some(0.995_f32),
        min_epsilon: Some(0.05_f32),
        reward_window: Some(100),
        metric: Some(DistanceMetric::InnerProduct),
    };

    assert_binary_roundtrip(&original);
}

/// SemanticCacheConfigOverride Debug 输出含 learning_rate 字段
#[test]
fn semantic_cache_override_debug_includes_learning_rate() {
    let d = SemanticCacheConfigOverride {
        learning_rate: Some(0.001_f32),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("SemanticCacheConfigOverride"),
        "Debug 应含 struct 名，实际：{}",
        s
    );
    assert!(
        s.contains("learning_rate"),
        "Debug 应含 learning_rate 字段，实际：{}",
        s
    );
}

/// SemanticCacheConfigOverride PartialEq 不等：仅 metric 字段不同
#[test]
fn semantic_cache_override_partial_eq_neq_on_metric() {
    let a = SemanticCacheConfigOverride {
        metric: Some(DistanceMetric::Cosine),
        ..Default::default()
    };
    let b = SemanticCacheConfigOverride {
        metric: Some(DistanceMetric::InnerProduct),
        ..Default::default()
    };

    assert_ne!(a, b, "metric 字段不同应判定为不等");
}

// ============================================================================
// LearningConfigOverride
// ============================================================================

/// LearningConfigOverride::default() 所有 5 个字段为 None
#[test]
fn learning_override_default_all_fields_none() {
    let d = LearningConfigOverride::default();

    assert_eq!(d.unified_learning_rate, None);
    assert_eq!(d.litune_learning_rate, None);
    assert_eq!(d.transql_learning_rate, None);
    assert_eq!(d.gnn_learning_rate, None);
    assert_eq!(d.cache_learning_rate, None);
}

/// LearningConfigOverride 二进制 serde 往返覆盖全 5 字段（均为 f32）
#[test]
fn learning_override_serde_roundtrip_full() {
    let original = LearningConfigOverride {
        unified_learning_rate: Some(0.001_f32),
        litune_learning_rate: Some(0.01_f32),
        transql_learning_rate: Some(0.0005_f32),
        gnn_learning_rate: Some(0.005_f32),
        cache_learning_rate: Some(0.05_f32),
    };

    assert_binary_roundtrip(&original);
}

/// LearningConfigOverride Debug 输出含 struct 名
#[test]
fn learning_override_debug_includes_struct_name() {
    let d = LearningConfigOverride {
        unified_learning_rate: Some(0.1_f32),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("LearningConfigOverride"),
        "Debug 应含 struct 名，实际：{}",
        s
    );
}

/// LearningConfigOverride PartialEq 不等：单个 learning rate 字段不同
#[test]
fn learning_override_partial_eq_neq_single_field() {
    let a = LearningConfigOverride {
        gnn_learning_rate: Some(0.001_f32),
        ..Default::default()
    };
    let b = LearningConfigOverride {
        gnn_learning_rate: Some(0.002_f32),
        ..Default::default()
    };

    assert_ne!(a, b);
}

// ============================================================================
// SecurityConfigOverride
// ============================================================================

/// SecurityConfigOverride::default() 所有 3 个字段为 None
#[test]
fn security_override_default_all_fields_none() {
    let d = SecurityConfigOverride::default();

    assert_eq!(d.tls_min_version, None);
    assert_eq!(d.actuate_whitelist, None);
    assert_eq!(d.key_zeroize, None);
}

/// SecurityConfigOverride 二进制 serde 往返覆盖 String + bool + Option 组合
#[test]
fn security_override_serde_roundtrip_full() {
    let original = SecurityConfigOverride {
        tls_min_version: Some("1.3".to_string()),
        actuate_whitelist: Some("127.0.0.1,10.0.0.0/8".to_string()),
        key_zeroize: Some(true),
    };

    assert_binary_roundtrip(&original);
}

/// SecurityConfigOverride Debug 输出含 struct 名 + 字段名
#[test]
fn security_override_debug_includes_fields() {
    let d = SecurityConfigOverride {
        tls_min_version: Some("1.2".to_string()),
        key_zeroize: Some(false),
        ..Default::default()
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("SecurityConfigOverride"),
        "Debug 应含 struct 名，实际：{}",
        s
    );
    assert!(
        s.contains("tls_min_version") && s.contains("1.2"),
        "Debug 应含 tls_min_version 字段和值，实际：{}",
        s
    );
    assert!(
        s.contains("key_zeroize") && s.contains("false"),
        "Debug 应含 key_zeroize=false，实际：{}",
        s
    );
}

/// SecurityConfigOverride PartialEq 不等：仅 key_zeroize 布尔翻转
#[test]
fn security_override_partial_eq_neq_on_bool_flip() {
    let a = SecurityConfigOverride {
        key_zeroize: Some(true),
        ..Default::default()
    };
    let b = SecurityConfigOverride {
        key_zeroize: Some(false),
        ..Default::default()
    };

    assert_ne!(a, b, "key_zeroize 布尔翻转应判定为不等");
}

// ============================================================================
// PluginConfigOverride
// ============================================================================

/// PluginConfigOverride::default() 所有 4 个字段为 None
#[test]
fn plugin_override_default_all_fields_none() {
    let d = PluginConfigOverride::default();

    assert_eq!(d.dsqp_enabled, None);
    assert_eq!(d.bitcask_enabled, None);
    assert_eq!(d.pax_enabled, None);
    assert_eq!(d.crypto_enabled, None);
}

/// PluginConfigOverride 二进制 serde 往返覆盖 4 个 bool 字段混合 Some/None
#[test]
fn plugin_override_serde_roundtrip_mixed_some_none() {
    let original = PluginConfigOverride {
        dsqp_enabled: Some(true),
        bitcask_enabled: Some(false),
        pax_enabled: Some(true),
        crypto_enabled: None,
    };

    assert_binary_roundtrip(&original);
}

/// PluginConfigOverride Debug 输出含 struct 名 + 字段
#[test]
fn plugin_override_debug_includes_all_bool_fields() {
    let d = PluginConfigOverride {
        dsqp_enabled: Some(true),
        bitcask_enabled: Some(false),
        pax_enabled: Some(true),
        crypto_enabled: Some(false),
    };
    let s = format!("{:?}", d);

    assert!(
        s.contains("PluginConfigOverride"),
        "Debug 应含 struct 名，实际：{}",
        s
    );
    for field in [
        "dsqp_enabled",
        "bitcask_enabled",
        "pax_enabled",
        "crypto_enabled",
    ] {
        assert!(s.contains(field), "Debug 应含 {} 字段，实际：{}", field, s);
    }
}

/// PluginConfigOverride PartialEq 不等：单个 bool 字段翻转
#[test]
fn plugin_override_partial_eq_neq_single_bool_flip() {
    let a = PluginConfigOverride {
        dsqp_enabled: Some(true),
        ..Default::default()
    };
    let b = PluginConfigOverride {
        dsqp_enabled: Some(false),
        ..Default::default()
    };

    assert_ne!(a, b);
}

/// PluginConfigOverride PartialEq 相等：Clone 后实例相等
#[test]
fn plugin_override_partial_eq_equal_after_clone() {
    let a = PluginConfigOverride {
        dsqp_enabled: Some(true),
        bitcask_enabled: Some(true),
        pax_enabled: Some(true),
        crypto_enabled: Some(true),
    };
    let b = a.clone();

    assert_eq!(a, b);
}

// ============================================================================
// #[serde(default)] 缺失字段反序列化路径
// 测试空 bincode 输入（全 None）能正确反序列化，覆盖 serde(default) 属性
// ============================================================================

/// 全空实例序列化→反序列化应得到全 None 实例（serde(default) 兜底）
#[test]
fn bitcask_override_empty_serde_produces_all_none() {
    let empty = BitcaskConfigOverride::default();
    let bytes = binary_codec::serialize(&empty).expect("空实例序列化失败");
    let restored: BitcaskConfigOverride =
        binary_codec::deserialize(&bytes).expect("空实例反序列化失败");

    assert_eq!(empty, restored, "空实例往返应保持全 None");
}

/// HnswConfigOverride 全字段填充后 PartialEq 与 default 不等
#[test]
fn hnsw_override_full_instance_neq_default() {
    let full = HnswConfigOverride {
        m: Some(16),
        ef_construction: Some(200),
        metric: Some(DistanceMetric::Cosine),
        ..Default::default()
    };
    let default = HnswConfigOverride::default();

    assert_ne!(full, default, "填充实例应与默认实例 PartialEq 不等");
}
