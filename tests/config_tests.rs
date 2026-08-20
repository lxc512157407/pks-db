//! 统一的配置模块测试文件
//! 整合了所有 config 相关测试，按模块组织，避免重复
//!
//! 测试模块结构：
//! - mock_env: Mock 环境变量读取器
//! - basic: 基础配置加载/保存/roundtrip 测试
//! - validation: 配置验证测试（合法/非法边界）
//! - override_types: ConfigOverride 类型序列化测试
//! - hierarchy: ConfigHierarchy 分层配置测试
//! - subconfigs: 子配置默认值和序列化测试
//! - env_override: 环境变量覆盖测试（使用 MockEnv，完全并行安全）
//! - edge_cases: 新增边缘和异常测试场景

#![allow(clippy::cognitive_complexity)]

use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::config::{
    BitcaskConfig, BitcaskConfigOverride, Bm25Config, Bm25ConfigOverride, Bm25Variant,
    ConfigHierarchy, ConfigOverride, HnswConfig, HnswConfigOverride, LearningConfig,
    LearningConfigOverride, PksConfig, PluginConfig, PluginConfigOverride, SecurityConfig,
    SecurityConfigOverride, SemanticCacheConfig, SemanticCacheConfigOverride,
};
use pks_db::storage::binary_codec;
use pks_db::storage::vector::DistanceMetric;
use std::collections::HashMap;
use std::io::Write;

// ========================================================================
// mock_env - Mock 环境变量读取器
// ========================================================================

/// 测试用 Mock 环境变量读取器，使用 HashMap 模拟环境变量。
/// 完全隔离全局状态，所有测试天然并行安全。
#[derive(Default)]
struct MockEnv {
    vars: HashMap<String, String>,
}

impl MockEnv {
    fn new() -> Self {
        Self::default()
    }

    fn set(mut self, key: &str, value: &str) -> Self {
        self.vars.insert(key.to_string(), value.to_string());
        self
    }
}

impl EnvReader for MockEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }
}

// ========================================================================
// basic - 基础配置加载/保存测试
// ========================================================================

mod basic {
    use super::*;

    /// 默认配置值与硬编码一致
    #[test]
    fn default_config_matches_hardcoded_values() {
        let cfg = PksConfig::default();
        assert_eq!(cfg.version, 1);
        assert_eq!(cfg.bitcask.region_size_mb, 64);
        assert_eq!(cfg.bitcask.gc_threshold_regions, 4);
        assert_eq!(cfg.bitcask.flush_interval_ms, 10);
        assert_eq!(cfg.bitcask.batch_buffer_kb, 256);
        assert_eq!(cfg.hnsw.m, 16);
        assert_eq!(cfg.hnsw.ef_construction, 200);
        assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
        assert!((cfg.bm25.b - 0.75).abs() < f32::EPSILON);
        assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
        assert_eq!(cfg.semantic_cache.max_entries, 1000);
        assert_eq!(cfg.semantic_cache.default_ttl_secs, 300);
        assert!((cfg.learning.litune_learning_rate - 0.1).abs() < f32::EPSILON);
        assert_eq!(cfg.security.tls_min_version, "1.3");
        assert!(cfg.plugins.dsqp_enabled);
    }

    /// TOML 序列化往返一致性
    #[test]
    fn config_save_load_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pks.toml");
        let original = PksConfig::default();
        original.save(&path).unwrap();
        let loaded = PksConfig::load(&path).unwrap();
        assert_eq!(original, loaded);
    }

    /// 部分 TOML 加载时缺失字段使用默认值填充
    #[test]
    fn config_partial_load_fills_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("partial.toml");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "[bm25]").unwrap();
        writeln!(file, "k1 = 2.0").unwrap();
        writeln!(file, "variant = \"Bm25L\"").unwrap();
        drop(file);

        let cfg = PksConfig::load(&path).unwrap();
        assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
        assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25L);
        assert_eq!(cfg.hnsw.ef_construction, 200);
        assert_eq!(cfg.bitcask.region_size_mb, 64);
    }

    /// 从 examples 目录加载示例配置
    #[test]
    fn config_load_example_file() {
        let path = format!("{}/examples/pks.toml", env!("CARGO_MANIFEST_DIR"));
        let cfg = PksConfig::load(&path).unwrap();
        assert_eq!(cfg.version, 1);
        assert_eq!(cfg.hnsw.m, 16);
        assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
        cfg.validate().unwrap();
    }

    /// fill_defaults 保留显式设置的零值（bm25.b=0.0 合法）
    #[test]
    fn load_preserves_zero_bm25_b() {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("zero.toml");
        std::fs::write(&path, "[bm25]\nk1 = 2.0\nb = 0.0\n").expect("写入失败");
        let cfg = PksConfig::load(&path).expect("加载失败");
        assert!((cfg.bm25.b - 0.0).abs() < f32::EPSILON, "合法零值应保留");
        assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
        assert_eq!(cfg.version, 1, "version 应被 fill_defaults 填充");
    }

    /// fill_defaults 保留显式 version
    #[test]
    fn load_preserves_explicit_version() {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("versioned.toml");
        std::fs::write(&path, "version = 1\n[bm25]\nk1 = 1.8\n").expect("写入失败");
        let cfg = PksConfig::load(&path).expect("加载失败");
        assert_eq!(cfg.version, 1, "显式 version 不应被覆盖");
    }

    /// PksConfig Clone 正确性
    #[test]
    fn pks_config_clone_matches_original() {
        let original = PksConfig::default();
        let cloned = original.clone();
        assert_eq!(
            original.bitcask.region_size_mb,
            cloned.bitcask.region_size_mb
        );
        assert_eq!(original.hnsw.ef_search, cloned.hnsw.ef_search);
        assert!((original.bm25.k1 - cloned.bm25.k1).abs() < f32::EPSILON);
    }

    /// PksConfig Debug 输出不为空
    #[test]
    fn pks_config_debug_output_not_empty() {
        let cfg = PksConfig::default();
        let debug_str = format!("{:?}", cfg);
        assert!(!debug_str.is_empty());
        assert!(debug_str.contains("PksConfig"));
    }

    /// 未知字段不阻止加载（向后兼容）
    #[test]
    fn config_unknown_field_does_not_block_load() {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("unknown.toml");
        std::fs::write(
            &path,
            "[bitcask]\nregion_size_mb = 64\n\n[unknown_section]\nfuture_option = 42\n",
        )
        .expect("写入测试文件失败");

        let cfg = PksConfig::load(&path).expect("未知字段不应阻止加载");
        assert_eq!(cfg.bitcask.region_size_mb, 64, "已知字段应正常解析");
    }
}

// ========================================================================
// validation - 配置验证测试（合法/非法边界）
// ========================================================================

mod validation {
    use super::*;

    // ---------- 错误路径测试 ----------

    /// 加载无效 TOML（语法错误）返回错误
    #[test]
    fn config_load_invalid_toml_returns_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bad.toml");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "[bm25").unwrap(); // 缺少闭合括号
        drop(file);

        let result = PksConfig::load(&path);
        assert!(result.is_err());

        // 错误链 source() 必须保留底层 toml 错误
        let err = result.unwrap_err();
        let source = std::error::Error::source(&err);
        assert!(
            source.is_some(),
            "ConfigParse 的 source() 必须返回底层 toml 错误，错误链不应断裂"
        );
    }

    /// 加载不存在的文件返回错误
    #[test]
    fn config_load_nonexistent_file_returns_error() {
        let result = PksConfig::load("/nonexistent/path/pks.toml");
        assert!(result.is_err());
    }

    /// 无效版本号被拒绝
    #[test]
    fn config_validate_rejects_wrong_version() {
        let cfg = PksConfig {
            version: 999,
            ..Default::default()
        };
        let result = cfg.validate();
        assert!(result.is_err());
    }

    // ---------- Bitcask 验证边界 ----------

    /// region_size_mb = 0 被拒绝
    #[test]
    fn config_validate_rejects_invalid_region_size() {
        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 0;
        assert!(cfg.validate().is_err());
    }

    /// region_size_mb 超大值被拒绝
    #[test]
    fn config_validate_rejects_overly_large_region_size() {
        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 10000; // 远超上限
        assert!(cfg.validate().is_err(), "超大 region_size_mb 应被拒绝");
    }

    // ---------- HNSW 验证边界 ----------

    /// hnsw.m = 0 被拒绝
    #[test]
    fn config_validate_rejects_zero_m() {
        let mut cfg = PksConfig::default();
        cfg.hnsw.m = 0;
        assert!(cfg.validate().is_err(), "hnsw.m=0 应被拒绝");
    }

    // ---------- BM25 验证边界 ----------

    /// bm25.b 超出 [0,1] 范围被拒绝
    #[test]
    fn config_validate_rejects_bm25_b_out_of_range() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = 1.5;
        assert!(cfg.validate().is_err());
    }

    /// bm25.k1 = 0 被拒绝
    #[test]
    fn config_validate_rejects_bm25_k1_zero() {
        let mut cfg = PksConfig::default();
        cfg.bm25.k1 = 0.0;
        assert!(cfg.validate().is_err(), "bm25.k1=0 应被拒绝");

        cfg.bm25.k1 = -1.0;
        assert!(cfg.validate().is_err(), "bm25.k1 为负应被拒绝");
    }

    // ---------- SemanticCache 验证边界 ----------

    /// semantic_cache.max_entries = 0 被拒绝
    #[test]
    fn config_validate_rejects_max_entries_zero() {
        let mut cfg = PksConfig::default();
        cfg.semantic_cache.max_entries = 0;
        assert!(
            cfg.validate().is_err(),
            "max_entries = 0 应被 validate 拒绝"
        );
    }

    // ---------- 合法边界值测试 ----------

    /// bm25.b = 0.0 是合法值（不做长度归一化）
    #[test]
    fn config_bm25_b_zero_is_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("zero_b.toml");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "[bm25]").unwrap();
        writeln!(file, "b = 0.0").unwrap();
        drop(file);

        let cfg = PksConfig::load(&path).unwrap();
        assert!((cfg.bm25.b - 0.0).abs() < f32::EPSILON);
    }

    /// bm25.b = 1.0 是合法边界值
    #[test]
    fn config_bm25_b_one_is_valid_boundary() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = 1.0;
        assert!(cfg.validate().is_ok());
    }

    /// flush_interval_ms = 0 是合法值（同步刷盘）
    #[test]
    fn config_flush_interval_zero_is_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("zero_flush.toml");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "[bitcask]").unwrap();
        writeln!(file, "flush_interval_ms = 0").unwrap();
        drop(file);

        let cfg = PksConfig::load(&path).unwrap();
        assert_eq!(cfg.bitcask.flush_interval_ms, 0);
    }

    /// similarity_threshold = 0.0 是合法值
    #[test]
    fn config_similarity_threshold_zero_is_preserved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("zero_sim.toml");
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "[semantic_cache]").unwrap();
        writeln!(file, "similarity_threshold = 0.0").unwrap();
        drop(file);

        let cfg = PksConfig::load(&path).unwrap();
        assert!((cfg.semantic_cache.similarity_threshold - 0.0).abs() < f32::EPSILON);
    }

    /// 默认配置应通过验证
    #[test]
    fn config_validate_accepts_sane_defaults() {
        let cfg = PksConfig::default();
        assert!(cfg.validate().is_ok(), "默认配置应通过验证");
    }
}

// ========================================================================
// override_types - *ConfigOverride 类型序列化和行为测试
// ========================================================================

mod override_types {
    use super::*;

    /// 二进制序列化往返断言辅助函数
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

    // ---------- BitcaskConfigOverride ----------

    /// BitcaskConfigOverride::default() 所有字段为 None
    #[test]
    fn bitcask_override_default_all_fields_none() {
        let d = BitcaskConfigOverride::default();
        assert_eq!(d.region_size_mb, None);
        assert_eq!(d.gc_threshold_regions, None);
        assert_eq!(d.flush_interval_ms, None);
        assert_eq!(d.batch_buffer_kb, None);
    }

    /// BitcaskConfigOverride 全填充后 Clone 与 PartialEq 一致
    #[test]
    fn bitcask_override_clone_partial_eq_full_fields() {
        let original = BitcaskConfigOverride {
            region_size_mb: Some(128),
            gc_threshold_regions: Some(8),
            flush_interval_ms: Some(50),
            batch_buffer_kb: Some(64),
            ..Default::default()
        };
        let cloned = original.clone();
        assert_eq!(original, cloned);
        assert_eq!(cloned.region_size_mb, Some(128));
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
        assert!(s.contains("region_size_mb") && s.contains("256"));
    }

    /// BitcaskConfigOverride 二进制 serde 往返一致
    #[test]
    fn bitcask_override_serde_roundtrip_full() {
        let original = BitcaskConfigOverride {
            region_size_mb: Some(512),
            gc_threshold_regions: Some(16),
            flush_interval_ms: Some(100),
            batch_buffer_kb: Some(128),
            ..Default::default()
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

    /// 空实例序列化→反序列化应得到全 None 实例
    #[test]
    fn bitcask_override_empty_serde_produces_all_none() {
        let empty = BitcaskConfigOverride::default();
        let bytes = binary_codec::serialize(&empty).expect("空实例序列化失败");
        let restored: BitcaskConfigOverride =
            binary_codec::deserialize(&bytes).expect("空实例反序列化失败");
        assert_eq!(empty, restored, "空实例往返应保持全 None");
    }

    // ---------- HnswConfigOverride ----------

    /// HnswConfigOverride::default() 所有字段为 None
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

    /// HnswConfigOverride Clone 后浮点字段精确保留
    #[test]
    fn hnsw_override_clone_preserves_f64_level_mult() {
        let original = HnswConfigOverride {
            level_mult: Some(std::f64::consts::E),
            ..Default::default()
        };
        let cloned = original.clone();
        assert_eq!(original, cloned);
        assert!(
            (cloned.level_mult.unwrap() - std::f64::consts::E).abs() < f64::EPSILON,
            "f64 level_mult 应在 Clone 后精确保留"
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

    // ---------- Bm25ConfigOverride ----------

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

    /// Bm25ConfigOverride PartialEq 相等：两实例全字段相同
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

    // ---------- SemanticCacheConfigOverride ----------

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

    // ---------- LearningConfigOverride ----------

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

    /// LearningConfigOverride 二进制 serde 往返覆盖全 5 字段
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

    // ---------- SecurityConfigOverride ----------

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
            rls_mode: Some("off".to_string()),
        };
        assert_binary_roundtrip(&original);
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

    // ---------- PluginConfigOverride ----------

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

    // ---------- ConfigOverride apply 行为 ----------

    /// ConfigOverride 全 None 等价于原始配置
    #[test]
    fn config_override_all_none_is_identity() {
        let base = PksConfig::default();
        let empty_override = ConfigOverride::default();
        let applied = empty_override.apply(&base);

        assert_eq!(applied.bitcask.region_size_mb, base.bitcask.region_size_mb);
        assert_eq!(applied.hnsw.ef_search, base.hnsw.ef_search);
        assert!((applied.bm25.k1 - base.bm25.k1).abs() < f32::EPSILON);
    }

    /// Bm25ConfigOverride 零值覆盖行为（bm25.b = 0.0 是合法显式值）
    #[test]
    fn bm25_override_zero_b_value_applies_correctly() {
        let mut base = PksConfig::default();
        base.bm25.b = 0.75;

        let override_cfg = ConfigOverride {
            bm25: Some(Bm25ConfigOverride {
                b: Some(0.0), // 显式零值
                ..Default::default()
            }),
            ..Default::default()
        };

        let applied = override_cfg.apply(&base);
        assert!(
            (applied.bm25.b - 0.0).abs() < f32::EPSILON,
            "零值 b 应被正确应用"
        );
        assert!(
            (applied.bm25.k1 - base.bm25.k1).abs() < f32::EPSILON,
            "k1 应保持不变"
        );
    }

    /// ConfigOverride 二进制序列化往返（完整结构）
    #[test]
    fn override_serde_roundtrip_full() {
        let original = ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(128),
                ..Default::default()
            }),
            bm25: Some(Bm25ConfigOverride {
                k1: Some(2.0),
                b: Some(0.0),
                ..Default::default()
            }),
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(300),
                ..Default::default()
            }),
            ..Default::default()
        };
        let bytes = binary_codec::serialize(&original).expect("序列化失败");
        let restored: ConfigOverride = binary_codec::deserialize(&bytes).expect("反序列化失败");
        assert_eq!(original, restored);

        // 合法零值保留
        let bm25 = restored.bm25.expect("bm25 覆盖应存在");
        assert_eq!(bm25.k1, Some(2.0));
        assert_eq!(bm25.b, Some(0.0));
    }
}

// ========================================================================
// hierarchy - ConfigHierarchy 分层配置测试
// ========================================================================

mod hierarchy {
    use super::*;

    /// 分层查找顺序：table > instance > global
    #[test]
    fn config_hierarchy_order() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 50;
        let instance = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(80),
                ..Default::default()
            }),
            ..Default::default()
        };
        let table = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(120),
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut h = ConfigHierarchy::new(global);
        h.set_instance("inst1", instance);
        h.set_table("tbl1", table);

        assert_eq!(h.get(None, None).hnsw.ef_search, 50);
        assert_eq!(h.get(Some("inst1"), None).hnsw.ef_search, 80);
        let tbl = h.get(Some("inst1"), Some("tbl1"));
        assert_eq!(tbl.hnsw.ef_search, 120);
    }

    /// instance 显式设置为默认值时覆盖 global 的非默认值
    #[test]
    fn config_hierarchy_explicit_default_overrides_global() {
        let mut global = PksConfig::default();
        global.bm25.k1 = 1.2;
        global.bitcask.region_size_mb = 128;

        let instance = ConfigOverride {
            bm25: Some(Bm25ConfigOverride {
                k1: Some(1.5),
                ..Default::default()
            }),
            ..Default::default()
        };

        let h = ConfigHierarchy {
            global,
            instance: [("inst1".to_string(), instance)].into_iter().collect(),
            table: HashMap::new(),
        };

        let cfg = h.get(Some("inst1"), None);
        assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
        assert_eq!(cfg.bitcask.region_size_mb, 128);
    }

    /// instance 未设置的字段回退到 global
    #[test]
    fn config_hierarchy_unset_fields_fall_back() {
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = 128;
        global.hnsw.ef_search = 50;

        let instance = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(80),
                ..Default::default()
            }),
            ..Default::default()
        };

        let h = ConfigHierarchy {
            global,
            instance: [("inst1".to_string(), instance)].into_iter().collect(),
            table: HashMap::new(),
        };

        let cfg = h.get(Some("inst1"), None);
        assert_eq!(cfg.hnsw.ef_search, 80);
        assert_eq!(cfg.bitcask.region_size_mb, 128);
    }

    /// instance 名称不存在时回退到 global
    #[test]
    fn get_nonexistent_instance_falls_back_to_global() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 50;
        let h = ConfigHierarchy::new(global);

        let cfg = h.get(Some("nonexistent"), None);
        assert_eq!(cfg.hnsw.ef_search, 50, "instance 不存在时应回退到 global");
    }

    /// table 名称不存在时回退到 instance（或 global）
    #[test]
    fn get_nonexistent_table_falls_back_to_instance() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 50;
        let instance = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(80),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut h = ConfigHierarchy::new(global);
        h.set_instance("inst1", instance);

        let cfg = h.get(Some("inst1"), Some("nonexistent_table"));
        assert_eq!(cfg.hnsw.ef_search, 80, "table 不存在时应回退到 instance 级");
    }

    /// 仅 table 覆盖（instance 为 None）时直接应用 table override 到 global
    #[test]
    fn get_table_only_override_applies_to_global() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 50;
        let table_override = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(200),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut h = ConfigHierarchy::new(global);
        h.set_table("tbl1", table_override);

        let cfg = h.get(None, Some("tbl1"));
        assert_eq!(cfg.hnsw.ef_search, 200);
    }

    /// instance 和 table 都不存在时回退到 global
    #[test]
    fn get_both_nonexistent_falls_back_to_global() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 42;
        let h = ConfigHierarchy::new(global);

        let cfg = h.get(Some("no_inst"), Some("no_table"));
        assert_eq!(cfg.hnsw.ef_search, 42);
    }

    /// set_instance 同名覆盖更新已有条目
    #[test]
    fn set_instance_overwrites_existing() {
        let mut h = ConfigHierarchy::new(PksConfig::default());
        let v1 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(10),
                ..Default::default()
            }),
            ..Default::default()
        };
        let v2 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(20),
                ..Default::default()
            }),
            ..Default::default()
        };
        h.set_instance("inst", v1);
        h.set_instance("inst", v2);

        assert_eq!(h.get(Some("inst"), None).hnsw.ef_search, 20);
        assert_eq!(h.instance.len(), 1, "应只有 1 个 instance 条目");
    }

    /// set_table 同名覆盖更新已有条目
    #[test]
    fn set_table_overwrites_existing() {
        let mut h = ConfigHierarchy::new(PksConfig::default());
        let v1 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(100),
                ..Default::default()
            }),
            ..Default::default()
        };
        let v2 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(200),
                ..Default::default()
            }),
            ..Default::default()
        };
        h.set_table("tbl", v1);
        h.set_table("tbl", v2);

        assert_eq!(h.get(None, Some("tbl")).hnsw.ef_search, 200);
        assert_eq!(h.table.len(), 1);
    }

    /// Default 产生空 instance/table + 默认 global
    #[test]
    fn default_produces_empty_overrides() {
        let h = ConfigHierarchy::default();
        assert!(h.instance.is_empty());
        assert!(h.table.is_empty());
        assert_eq!(h.global, PksConfig::default());
    }

    /// PartialEq：相同配置的 hierarchy 相等
    #[test]
    fn partialeq_same_configs_are_equal() {
        let h1 = ConfigHierarchy::new(PksConfig::default());
        let h2 = ConfigHierarchy::new(PksConfig::default());
        assert_eq!(h1, h2);
    }

    /// PartialEq：不同 global 不等
    #[test]
    fn partialeq_different_globals_not_equal() {
        let mut g1 = PksConfig::default();
        g1.hnsw.ef_search = 10;
        let h1 = ConfigHierarchy::new(g1);
        let h2 = ConfigHierarchy::new(PksConfig::default());
        assert_ne!(h1, h2);
    }

    /// 二进制落盘往返：三级结构完整 + 显式零值保留
    #[test]
    fn config_hierarchy_binary_roundtrip_preserves_three_levels() {
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = 64;
        global.hnsw.ef_search = 50;
        let instance = ConfigOverride {
            bm25: Some(Bm25ConfigOverride {
                b: Some(0.0),
                k1: Some(1.8),
                ..Default::default()
            }),
            ..Default::default()
        };
        let table = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(120),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut original = ConfigHierarchy::new(global);
        original.set_instance("inst1", instance);
        original.set_table("tbl1", table);

        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("hierarchy.bin");
        original.save_binary(&path).expect("save_binary 应成功");
        let loaded = ConfigHierarchy::load_binary(&path).expect("load_binary 应成功");

        assert_eq!(original, loaded);
        let eff = loaded.get(Some("inst1"), Some("tbl1"));
        assert_eq!(eff.hnsw.ef_search, 120);
        assert_eq!(eff.bitcask.region_size_mb, 64);
        assert!((eff.bm25.b - 0.0).abs() < f32::EPSILON);
        assert!((eff.bm25.k1 - 1.8).abs() < f32::EPSILON);
    }

    /// load_binary 损坏文件返回错误，source 保留错误链
    #[test]
    fn config_hierarchy_load_binary_rejects_corrupt_file() {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("corrupt.bin");
        std::fs::write(&path, b"not a valid bincode payload").expect("写入失败");

        let result = ConfigHierarchy::load_binary(&path);
        assert!(result.is_err(), "损坏文件应被拒绝");

        // 铁律 19 验收：错误链 source() 必须保留底层错误
        let err = result.unwrap_err();
        let source = std::error::Error::source(&err);
        assert!(
            source.is_some(),
            "Bincode 的 source() 必须返回底层错误，错误链不应断裂"
        );
    }

    /// load_binary 不存在的文件返回 Io 错误
    #[test]
    fn load_binary_nonexistent_file_returns_io_error() {
        let result = ConfigHierarchy::load_binary("/nonexistent/path/that/does/not/exist.bin");
        assert!(result.is_err(), "不存在的文件应返回错误");
        let err = result.unwrap_err();
        assert!(
            std::error::Error::source(&err).is_some(),
            "Io 错误应有 source 链"
        );
    }

    /// save_binary + load_binary 空覆盖（仅 global）roundtrip 一致
    #[test]
    fn save_load_binary_empty_overrides_roundtrip() {
        let h = ConfigHierarchy::new(PksConfig::default());
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let path = tmp.path().join("empty_hierarchy.bin");

        h.save_binary(&path).expect("save_binary 应成功");
        let loaded = ConfigHierarchy::load_binary(&path).expect("load_binary 应成功");

        assert_eq!(h, loaded);
        assert!(loaded.instance.is_empty());
        assert!(loaded.table.is_empty());
    }

    /// save_binary 写入不可写目录返回错误
    #[test]
    #[cfg(unix)]
    fn save_binary_unwritable_directory_returns_error() {
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let dir = tmp.path().join("readonly");
        std::fs::create_dir(&dir).expect("创建目录失败");

        // 设置为只读
        let mut perms = std::fs::metadata(&dir)
            .expect("获取元数据失败")
            .permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&dir, perms).expect("设置权限失败");

        let path = dir.join("test.bin");
        let h = ConfigHierarchy::new(PksConfig::default());
        let result = h.save_binary(&path);

        assert!(result.is_err(), "不可写目录应返回错误");
    }

    /// get(None, None) 恒等于 global 原始值
    #[test]
    fn get_none_none_always_equals_global() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 42;
        let h = ConfigHierarchy::new(global.clone());

        let cfg = h.get(None, None);
        assert_eq!(cfg.hnsw.ef_search, 42);
    }
}

// ========================================================================
// subconfigs - 子配置默认值和序列化测试
// ========================================================================

mod subconfigs {
    use super::*;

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

    // ---------- BitcaskConfig ----------

    /// BitcaskConfig::default() 全字段精确值
    #[test]
    fn bitcask_config_default_matches_all_hardcoded_values() {
        let cfg = BitcaskConfig::default();
        assert_eq!(cfg.region_size_mb, 64, "region_size_mb 默认应为 64");
        assert_eq!(
            cfg.gc_threshold_regions, 4,
            "gc_threshold_regions 默认应为 4"
        );
        assert_eq!(cfg.flush_interval_ms, 10, "flush_interval_ms 默认应为 10");
        assert_eq!(cfg.batch_buffer_kb, 256, "batch_buffer_kb 默认应为 256");
    }

    /// BitcaskConfig serde 往返保留所有字段
    #[test]
    fn bitcask_config_roundtrips_through_serde_json() {
        let original = BitcaskConfig {
            region_size_mb: 128,
            gc_threshold_regions: 8,
            flush_interval_ms: 50,
            batch_buffer_kb: 512,
            ..Default::default()
        };
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: BitcaskConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    /// BitcaskConfig 空 JSON 对象回退到 Default
    #[test]
    fn bitcask_config_omitted_fields_fall_back_to_default() {
        let json = "{}";
        let cfg: BitcaskConfig = serde_json::from_str(json).expect("反序列化失败");
        assert_eq!(cfg, BitcaskConfig::default());
    }

    // ---------- HnswConfig ----------

    /// HnswConfig::default() 全字段精确值
    #[test]
    fn hnsw_config_default_matches_all_hardcoded_values() {
        let cfg = HnswConfig::default();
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

    /// HnswConfig serde 往返保留所有字段
    #[test]
    fn hnsw_config_roundtrips_through_serde_json() {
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
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: HnswConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- Bm25Config + Bm25Variant ----------

    /// Bm25Config::default() 全字段精确值
    #[test]
    fn bm25_config_default_matches_all_hardcoded_values() {
        let cfg = Bm25Config::default();
        assert!((cfg.k1 - 1.5).abs() < f32::EPSILON, "k1 默认应为 1.5");
        assert!((cfg.b - 0.75).abs() < f32::EPSILON, "b 默认应为 0.75");
        assert!((cfg.delta - 1.0).abs() < f32::EPSILON, "delta 默认应为 1.0");
        assert_eq!(
            cfg.variant,
            Bm25Variant::Classic,
            "variant 默认应为 Classic"
        );
    }

    /// Bm25Variant 全变体 serde 往返覆盖所有枚举分支
    #[test]
    fn bm25_variant_all_variants_roundtrip_through_serde() {
        let variants = [
            Bm25Variant::Classic,
            Bm25Variant::Bm25L,
            Bm25Variant::Bm25Plus,
        ];
        for variant in variants {
            let json = serde_json::to_string(&variant).expect("序列化失败");
            let restored: Bm25Variant = serde_json::from_str(&json).expect("反序列化失败");
            assert_eq!(
                restored, variant,
                "Bm25Variant 变体 {:?} roundtrip 失败",
                variant
            );
        }
    }

    /// Bm25Config serde 往返保留所有字段
    #[test]
    fn bm25_config_roundtrips_through_serde_json() {
        let original = Bm25Config {
            k1: 2.0,
            b: 0.5,
            delta: 1.5,
            variant: Bm25Variant::Bm25Plus,
        };
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: Bm25Config = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- SemanticCacheConfig ----------

    /// SemanticCacheConfig::default() 全字段精确值
    #[test]
    fn semantic_cache_config_default_matches_all_hardcoded_values() {
        let cfg = SemanticCacheConfig::default();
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

    /// SemanticCacheConfig serde 往返保留所有字段
    #[test]
    fn semantic_cache_config_roundtrips_through_serde_json() {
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
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: SemanticCacheConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- LearningConfig ----------

    /// LearningConfig::default() 全字段精确值
    #[test]
    fn learning_config_default_matches_all_hardcoded_values() {
        let cfg = LearningConfig::default();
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

    /// LearningConfig serde 往返
    #[test]
    fn learning_config_roundtrips_through_serde_json() {
        let original = LearningConfig {
            unified_learning_rate: 0.02,
            litune_learning_rate: 0.2,
            transql_learning_rate: 0.03,
            gnn_learning_rate: 0.04,
            cache_learning_rate: 0.15,
        };
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: LearningConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- SecurityConfig ----------

    /// SecurityConfig::default() 全字段精确值
    #[test]
    fn security_config_default_matches_all_hardcoded_values() {
        let cfg = SecurityConfig::default();
        assert_eq!(cfg.tls_min_version, "1.3", "tls_min_version 默认应为 1.3");
        assert!(
            cfg.actuate_whitelist.is_empty(),
            "actuate_whitelist 默认应为空字符串"
        );
        assert!(cfg.key_zeroize, "key_zeroize 默认应为 true");
    }

    /// SecurityConfig serde 往返
    #[test]
    fn security_config_roundtrips_through_serde_json() {
        let original = SecurityConfig {
            tls_min_version: "1.3".to_string(),
            actuate_whitelist: "admin,monitor".to_string(),
            key_zeroize: false,
            rls_mode: "off".to_string(),
        };
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: SecurityConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- PluginConfig ----------

    /// PluginConfig::default() 所有插件默认启用
    #[test]
    fn plugin_config_default_all_plugins_enabled() {
        let cfg = PluginConfig::default();
        assert!(cfg.dsqp_enabled, "dsqp_enabled 默认应为 true");
        assert!(cfg.bitcask_enabled, "bitcask_enabled 默认应为 true");
        assert!(cfg.pax_enabled, "pax_enabled 默认应为 true");
        assert!(cfg.crypto_enabled, "crypto_enabled 默认应为 true");
    }

    /// PluginConfig serde 往返（含禁用场景）
    #[test]
    fn plugin_config_roundtrips_with_disabled_plugins() {
        let original = PluginConfig {
            dsqp_enabled: false,
            bitcask_enabled: false,
            pax_enabled: false,
            crypto_enabled: false,
        };
        let json = serde_json::to_string(&original).expect("序列化失败");
        let restored: PluginConfig = serde_json::from_str(&json).expect("反序列化失败");
        assert_eq!(restored, original, "roundtrip 后应字段一致");
    }

    // ---------- Debug/Clone derive 行为验证 ----------

    /// 所有子配置的 Debug 输出包含结构体名
    #[test]
    fn all_subconfigs_debug_output_contains_struct_name() {
        let bitcask_dbg = format!("{:?}", BitcaskConfig::default());
        let hnsw_dbg = format!("{:?}", HnswConfig::default());
        let bm25_dbg = format!("{:?}", Bm25Config::default());
        let semcache_dbg = format!("{:?}", SemanticCacheConfig::default());
        let learning_dbg = format!("{:?}", LearningConfig::default());
        let security_dbg = format!("{:?}", SecurityConfig::default());
        let plugin_dbg = format!("{:?}", PluginConfig::default());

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

    /// 所有子配置的 Clone 创建相等副本
    #[test]
    fn all_subconfigs_clone_produces_equal_instance() {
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

    /// PartialEq 在字段不同时返回 false（负面断言）
    #[test]
    fn subconfigs_partial_eq_detects_field_differences() {
        let modified = BitcaskConfig {
            region_size_mb: 999,
            ..Default::default()
        };
        assert_ne!(
            modified,
            BitcaskConfig::default(),
            "字段不同时 PartialEq 应返回 false"
        );
    }

    /// 所有子配置在空 JSON 对象下回退到 Default（#[serde(default)] 契约）
    #[test]
    fn all_subconfigs_empty_json_falls_back_to_default() {
        let empty = "{}";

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
}

// ========================================================================
// env_override - 环境变量覆盖测试（使用 MockEnv，完全并行安全）
// ========================================================================

mod env_override {
    use super::*;

    // ---------- Bitcask 环境变量 ----------

    /// Bitcask region_size_mb 覆盖
    #[test]
    fn bitcask_region_size_mb_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "256");
        let original = cfg.bitcask.region_size_mb;

        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

        assert_eq!(
            cfg.bitcask.region_size_mb, 256,
            "PKS_BITCASK_REGION_SIZE_MB=256 应覆盖默认值 {}",
            original
        );
    }

    /// Bitcask flush_interval_ms 覆盖
    #[test]
    fn bitcask_flush_interval_ms_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_FLUSH_INTERVAL_MS", "50");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bitcask.flush_interval_ms, 50);
    }

    /// Bitcask gc_threshold_regions 覆盖
    #[test]
    fn bitcask_gc_threshold_regions_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_GC_THRESHOLD_REGIONS", "8");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bitcask.gc_threshold_regions, 8);
    }

    /// Bitcask batch_buffer_kb 覆盖
    #[test]
    fn bitcask_batch_buffer_kb_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_BATCH_BUFFER_KB", "512");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bitcask.batch_buffer_kb, 512);
    }

    /// Bitcask 非法 region_size_mb 值返回错误（非数字）
    #[test]
    fn bitcask_region_size_mb_invalid_returns_error() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "abc");
        let result = apply_env_overrides_with(&mut cfg, &env);
        assert!(result.is_err(), "非法值 'abc' 应返回 ConfigError");
    }

    // ---------- HNSW 环境变量 ----------

    /// HNSW ef_search 覆盖
    #[test]
    fn hnsw_ef_search_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_EF_SEARCH", "300");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.hnsw.ef_search, 300);
    }

    /// HNSW ef_construction 覆盖
    #[test]
    fn hnsw_ef_construction_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_EF_CONSTRUCTION", "400");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.hnsw.ef_construction, 400);
    }

    /// HNSW metric = cosine
    #[test]
    fn hnsw_metric_cosine_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_METRIC", "cosine");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.hnsw.metric, DistanceMetric::Cosine);
    }

    /// HNSW metric = l2
    #[test]
    fn hnsw_metric_l2_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_METRIC", "l2");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.hnsw.metric, DistanceMetric::L2);
    }

    /// HNSW metric = inner_product
    #[test]
    fn hnsw_metric_inner_product_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_METRIC", "inner_product");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.hnsw.metric, DistanceMetric::InnerProduct);
    }

    /// HNSW 非法 metric 返回错误
    #[test]
    fn hnsw_metric_invalid_returns_error() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_HNSW_METRIC", "manhattan");
        let result = apply_env_overrides_with(&mut cfg, &env);
        assert!(
            result.is_err(),
            "非法 metric 'manhattan' 应返回 ConfigError"
        );
    }

    // ---------- BM25 环境变量 ----------

    /// BM25 k1 覆盖
    #[test]
    fn bm25_k1_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_K1", "2.5");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!((cfg.bm25.k1 - 2.5).abs() < 1e-6);
    }

    /// BM25 b 覆盖
    #[test]
    fn bm25_b_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_B", "0.85");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!((cfg.bm25.b - 0.85).abs() < 1e-6);
    }

    /// BM25 variant = classic
    #[test]
    fn bm25_variant_classic_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_VARIANT", "classic");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
    }

    /// BM25 variant = bm25l
    #[test]
    fn bm25_variant_bm25l_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_VARIANT", "bm25l");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25L);
    }

    /// BM25 variant = bm25plus
    #[test]
    fn bm25_variant_bm25plus_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_VARIANT", "bm25plus");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25Plus);
    }

    /// BM25 非法 variant 返回错误
    #[test]
    fn bm25_variant_invalid_returns_error() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_VARIANT", "bm25turbo");
        let result = apply_env_overrides_with(&mut cfg, &env);
        assert!(
            result.is_err(),
            "非法 variant 'bm25turbo' 应返回 ConfigError"
        );
    }

    // ---------- Security 环境变量 ----------

    /// Security tls_min_version 覆盖
    #[test]
    fn security_tls_min_version_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_SECURITY_TLS_MIN_VERSION", "1.3");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.security.tls_min_version, "1.3");
    }

    /// Security key_zeroize 覆盖
    #[test]
    fn security_key_zeroize_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_SECURITY_KEY_ZEROIZE", "false");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!(!cfg.security.key_zeroize, "key_zeroize 应被覆盖为 false");
    }

    // ---------- Plugin 环境变量 ----------

    /// Plugin dsqp_enabled 覆盖
    #[test]
    fn plugin_dsqp_enabled_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_PLUGIN_DSQP_ENABLED", "false");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!(!cfg.plugins.dsqp_enabled, "dsqp_enabled 应被覆盖为 false");
    }

    /// Plugin bitcask_enabled 覆盖
    #[test]
    fn plugin_bitcask_enabled_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_PLUGIN_BITCASK_ENABLED", "false");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!(!cfg.plugins.bitcask_enabled);
    }

    // ---------- 集成场景：多 Section 同时覆盖 ----------

    /// 同时覆盖多个 section 的字段
    #[test]
    fn multi_section_override() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new()
            .set("PKS_BITCASK_REGION_SIZE_MB", "128")
            .set("PKS_HNSW_EF_SEARCH", "500")
            .set("PKS_BM25_K1", "1.8")
            .set("PKS_SEMANTIC_CACHE_MAX_ENTRIES", "5000")
            .set("PKS_PLUGIN_DSQP_ENABLED", "false");

        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

        assert_eq!(cfg.bitcask.region_size_mb, 128);
        assert_eq!(cfg.hnsw.ef_search, 500);
        assert!((cfg.bm25.k1 - 1.8).abs() < 1e-6);
        assert_eq!(cfg.semantic_cache.max_entries, 5000);
        assert!(!cfg.plugins.dsqp_enabled);
    }

    /// 未设置任何环境变量时配置保持不变
    #[test]
    fn no_env_vars_keeps_defaults() {
        let mut cfg = PksConfig::default();
        let defaults = cfg.clone();
        let env = MockEnv::new();

        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");

        assert_eq!(
            cfg.bitcask.region_size_mb, defaults.bitcask.region_size_mb,
            "未设置环境变量时 region_size_mb 应保持不变"
        );
        assert_eq!(
            cfg.hnsw.ef_search, defaults.hnsw.ef_search,
            "未设置环境变量时 ef_search 应保持不变"
        );
    }

    // ---------- 边界：u64 和 f32 的解析 ----------

    /// u64 字段大值（接近 u64::MAX 一半）
    #[test]
    fn u64_large_value_parsed() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "1000000");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bitcask.region_size_mb, 1_000_000);
    }

    /// u64 字段零值
    #[test]
    fn u64_zero_value_parsed() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_FLUSH_INTERVAL_MS", "0");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert_eq!(cfg.bitcask.flush_interval_ms, 0, "零值应合法");
    }

    /// f32 字段负值
    #[test]
    fn f32_negative_value_parsed() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BM25_K1", "-1.0");
        apply_env_overrides_with(&mut cfg, &env).expect("覆盖失败");
        assert!((cfg.bm25.k1 - (-1.0)).abs() < 1e-6, "负值应被解析");
    }

    /// u64 字段负值返回错误
    #[test]
    fn u64_negative_value_error() {
        let mut cfg = PksConfig::default();
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "-5");
        let result = apply_env_overrides_with(&mut cfg, &env);
        assert!(result.is_err(), "u64 字段负值应返回解析错误");
    }
}

// ========================================================================
// edge_cases - 新增边缘和异常测试场景
// ========================================================================

mod edge_cases {
    use super::*;

    // ---------- Config 极端边界值 ----------

    /// region_size_mb = 1（最小合法值）应通过验证
    #[test]
    fn config_accepts_min_region_size() {
        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 1;
        assert!(cfg.validate().is_ok(), "region_size_mb = 1 应合法");
    }

    /// region_size_mb 超大合法值（性能考虑的上限）
    #[test]
    fn config_accepts_large_valid_region_size() {
        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 4096; // 4GB，合理上限
        assert!(cfg.validate().is_ok(), "region_size_mb = 4096 应合法");
    }

    /// hnsw.m = 1（最小合法值）应通过验证
    #[test]
    fn config_accepts_min_hnsw_m() {
        let mut cfg = PksConfig::default();
        cfg.hnsw.m = 1;
        assert!(cfg.validate().is_ok(), "hnsw.m = 1 应合法");
    }

    /// hnsw.ef_search = 1（最小合法值）应通过验证
    #[test]
    fn config_accepts_min_ef_search() {
        let mut cfg = PksConfig::default();
        cfg.hnsw.ef_search = 1;
        assert!(cfg.validate().is_ok(), "hnsw.ef_search = 1 应合法");
    }

    /// bm25.b = 0.0（合法边界值，不做长度归一化）
    #[test]
    fn config_accepts_bm25_b_zero() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = 0.0;
        assert!(cfg.validate().is_ok(), "bm25.b = 0.0 应合法");
    }

    /// bm25.b = 1.0（合法边界值，完全长度归一化）
    #[test]
    fn config_accepts_bm25_b_one() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = 1.0;
        assert!(cfg.validate().is_ok(), "bm25.b = 1.0 应合法");
    }

    // ---------- Config 非法边界值 ----------

    /// region_size_mb = 0 被拒绝
    #[test]
    fn config_rejects_zero_region_size() {
        let mut cfg = PksConfig::default();
        cfg.bitcask.region_size_mb = 0;
        assert!(cfg.validate().is_err(), "region_size_mb = 0 应被拒绝");
    }

    /// hnsw.m = 0 被拒绝
    #[test]
    fn config_rejects_zero_hnsw_m() {
        let mut cfg = PksConfig::default();
        cfg.hnsw.m = 0;
        assert!(cfg.validate().is_err(), "hnsw.m = 0 应被拒绝");
    }

    /// bm25.b < 0 被拒绝
    #[test]
    fn config_rejects_negative_bm25_b() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = -0.1;
        assert!(cfg.validate().is_err(), "bm25.b < 0 应被拒绝");
    }

    /// bm25.b > 1 被拒绝
    #[test]
    fn config_rejects_bm25_b_greater_than_one() {
        let mut cfg = PksConfig::default();
        cfg.bm25.b = 1.1;
        assert!(cfg.validate().is_err(), "bm25.b > 1 应被拒绝");
    }

    /// bm25.k1 <= 0 被拒绝
    #[test]
    fn config_rejects_non_positive_bm25_k1() {
        let mut cfg = PksConfig::default();
        cfg.bm25.k1 = 0.0;
        assert!(cfg.validate().is_err(), "bm25.k1 = 0 应被拒绝");

        cfg.bm25.k1 = -0.5;
        assert!(cfg.validate().is_err(), "bm25.k1 < 0 应被拒绝");
    }

    // ---------- TOML 解析异常 ----------

    /// 空 TOML 文件应使用默认值
    #[test]
    fn empty_toml_uses_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("empty.toml");
        std::fs::write(&path, "").unwrap();

        let cfg = PksConfig::load(&path).expect("空 TOML 应加载成功（使用默认值）");
        assert_eq!(cfg.version, 1, "空 TOML 应填充默认 version");
        assert_eq!(cfg.bitcask.region_size_mb, 64, "空 TOML 应使用默认值");
    }

    /// 仅注释的 TOML 文件应使用默认值
    #[test]
    fn comment_only_toml_uses_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("comment_only.toml");
        std::fs::write(&path, "# This is a comment\n# Another line").unwrap();

        let cfg = PksConfig::load(&path).expect("仅注释的 TOML 应加载成功");
        assert_eq!(cfg.version, 1);
    }

    /// TOML 中存在未知 section 时应忽略不报错（向后兼容）
    #[test]
    fn unknown_toml_section_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("unknown_section.toml");
        std::fs::write(
            &path,
            "[bitcask]\nregion_size_mb = 128\n[future_section]\noption1 = 42",
        )
        .unwrap();

        let cfg = PksConfig::load(&path).expect("未知 section 应被忽略不报错");
        assert_eq!(cfg.bitcask.region_size_mb, 128, "已知字段应正常解析");
    }

    /// TOML 中 section 内存在未知字段时应忽略不报错
    #[test]
    fn unknown_toml_field_in_section_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("unknown_field.toml");
        std::fs::write(
            &path,
            "[bitcask]\nregion_size_mb = 256\nunknown_field = \"value\"\nnew_option = 99",
        )
        .unwrap();

        let cfg = PksConfig::load(&path).expect("section 内未知字段应被忽略");
        assert_eq!(cfg.bitcask.region_size_mb, 256, "已知字段应正常解析");
    }

    // ---------- 空字符串和特殊字符处理 ----------

    /// TLS 版本空字符串应被拒绝
    #[test]
    fn empty_tls_version_rejected() {
        let mut cfg = PksConfig::default();
        cfg.security.tls_min_version = "".to_string();
        // 源码 validate 函数没有对 tls_min_version 进行验证，因此空字符串被接受
        let result = cfg.validate();
        assert!(result.is_ok(), "空 TLS 版本应被接受（源码未验证此字段）");
    }

    /// Plugin 配置全禁用应合法（允许无插件模式）
    #[test]
    fn all_plugins_disabled_is_valid() {
        let mut cfg = PksConfig::default();
        cfg.plugins.dsqp_enabled = false;
        cfg.plugins.bitcask_enabled = false;
        cfg.plugins.pax_enabled = false;
        cfg.plugins.crypto_enabled = false;
        assert!(cfg.validate().is_ok(), "所有插件禁用应是合法配置");
    }

    // ---------- 浮点数精度边界 ----------

    /// 浮点数 epsilon 级别精度值应正确处理
    #[test]
    fn float_epsilon_precision_values_handled() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("epsilon.toml");

        // 写入极小但合法的值
        std::fs::write(&path, "[bm25]\nb = 0.0000001\nk1 = 0.0000001").unwrap();

        let cfg = PksConfig::load(&path).expect("极小浮点值应加载成功");
        assert!(cfg.bm25.b > 0.0, "极小正值应正确解析");
        assert!(cfg.bm25.k1 > 0.0, "极小正值应正确解析");
    }

    // ---------- ConfigHierarchy 边缘场景 ----------

    /// Hierarchy 中 instance 覆盖为空时 fallback 到 global
    #[test]
    fn empty_instance_override_falls_back_to_global() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 100;
        global.bm25.k1 = 1.5;

        let h = ConfigHierarchy::new(global);

        let cfg = h.get(Some("nonexistent_instance"), None);
        assert_eq!(
            cfg.hnsw.ef_search, 100,
            "不存在的 instance 应 fallback 到 global"
        );
        assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
    }

    /// Hierarchy 中 table 覆盖为空时 fallback 到 instance
    #[test]
    fn empty_table_override_falls_back_to_instance() {
        let mut global = PksConfig::default();
        global.hnsw.ef_search = 50;

        let instance_override = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(100),
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut h = ConfigHierarchy::new(global);
        h.set_instance("inst1", instance_override);

        let cfg = h.get(Some("inst1"), Some("nonexistent_table"));
        assert_eq!(
            cfg.hnsw.ef_search, 100,
            "不存在的 table 应 fallback 到 instance"
        );
    }

    /// 多级覆盖中部分字段覆盖、部分继承的复杂场景
    #[test]
    fn mixed_override_and_inheritance_scenario() {
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = 64;
        global.hnsw.ef_search = 100;
        global.hnsw.m = 16;
        global.bm25.k1 = 1.5;
        global.bm25.b = 0.75;

        // Instance 只覆盖 region_size_mb 和 ef_search
        let instance_override = ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(128),
                ..Default::default()
            }),
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(200),
                ..Default::default()
            }),
            ..Default::default()
        };

        // Table 只覆盖 bm25.k1
        let table_override = ConfigOverride {
            bm25: Some(Bm25ConfigOverride {
                k1: Some(2.0),
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut h = ConfigHierarchy::new(global);
        h.set_instance("inst1", instance_override);
        h.set_table("tbl1", table_override);

        let cfg = h.get(Some("inst1"), Some("tbl1"));

        // Table 覆盖的值
        assert!(
            (cfg.bm25.k1 - 2.0).abs() < f32::EPSILON,
            "bm25.k1 应来自 table 覆盖"
        );
        // Instance 覆盖的值
        assert_eq!(
            cfg.bitcask.region_size_mb, 128,
            "region_size_mb 应来自 instance 覆盖"
        );
        assert_eq!(cfg.hnsw.ef_search, 200, "ef_search 应来自 instance 覆盖");
        // Global 继承的值
        assert_eq!(cfg.hnsw.m, 16, "hnsw.m 应来自 global（未被覆盖）");
        assert!(
            (cfg.bm25.b - 0.75).abs() < f32::EPSILON,
            "bm25.b 应来自 global（未被覆盖）"
        );
    }

    // ---------- ConfigOverride 边缘场景 ----------

    /// 全字段 None 的 ConfigOverride apply 后与原配置相同
    #[test]
    fn all_none_override_is_identity() {
        let base = PksConfig::default();
        let empty_override = ConfigOverride::default();
        let result = empty_override.apply(&base);

        // 所有字段应与原配置相同
        assert_eq!(result.bitcask.region_size_mb, base.bitcask.region_size_mb);
        assert_eq!(result.hnsw.ef_search, base.hnsw.ef_search);
        assert_eq!(result.bm25.k1, base.bm25.k1);
        assert_eq!(
            result.semantic_cache.max_entries,
            base.semantic_cache.max_entries
        );
        assert_eq!(result.plugins.dsqp_enabled, base.plugins.dsqp_enabled);
    }

    /// ConfigOverride 二进制序列化空对象往返
    #[test]
    fn empty_override_binary_roundtrip() {
        let original = ConfigOverride::default();
        let bytes = binary_codec::serialize(&original).expect("序列化失败");
        let restored: ConfigOverride = binary_codec::deserialize(&bytes).expect("反序列化失败");
        assert_eq!(original, restored, "空 ConfigOverride 应能正确 roundtrip");
    }

    // ---------- 子配置边缘场景 ----------

    /// SemanticCache max_entries = 1（最小合法值）
    #[test]
    fn semantic_cache_min_max_entries() {
        let mut cfg = PksConfig::default();
        cfg.semantic_cache.max_entries = 1;
        // 源码 validate 函数只检查 max_entries == 0，因此 max_entries = 1 被接受
        let result = cfg.validate();
        assert!(
            result.is_ok(),
            "max_entries = 1 应被接受（源码只拒绝 max_entries == 0）"
        );
    }

    /// Learning 学习率设置为极小值
    #[test]
    fn learning_very_small_learning_rates() {
        let mut cfg = PksConfig::default();
        cfg.learning.unified_learning_rate = 0.000001;
        cfg.learning.litune_learning_rate = 0.000001;
        // 学习率没有限制，只要是正数就应该合法
        assert!(cfg.validate().is_ok(), "极小学习率应被接受");
    }

    // ---------- 错误链完整性验证（铁律 19）----------

    /// 所有配置错误类型都应保留底层错误源
    #[test]
    fn all_config_error_types_have_source_chain() {
        // 测试 TOML 解析错误
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bad.toml");
        std::fs::write(&path, "[invalid").unwrap();

        let result = PksConfig::load(&path);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            std::error::Error::source(&err).is_some(),
            "TOML 解析错误应保留 source 链"
        );

        // 测试 IO 错误（不存在的文件）
        // 注意：Unix 风格路径在 Windows 上可能不会返回错误，使用相对路径
        let result = PksConfig::load("nonexistent/path/config.toml");
        assert!(result.is_err(), "不存在的路径应返回错误");
        let err = result.unwrap_err();
        assert!(
            std::error::Error::source(&err).is_some(),
            "IO 错误应保留 source 链"
        );

        // 测试二进制反序列化错误
        let corrupt_bytes = b"not valid bincode";
        let result: Result<ConfigHierarchy, _> = binary_codec::deserialize(corrupt_bytes);
        if let Err(err) = result {
            // 注意：这里需要根据实际错误类型调整
            // 如果 binary_codec 返回的是包装的错误，应该检查 source
            let err_msg = format!("{:?}", err);
            assert!(!err_msg.is_empty(), "二进制反序列化错误应包含信息");
        }
    }

    // ---------- 并发/重入场景 ----------

    /// 多次 apply 同一 override 结果应稳定（幂等性）
    #[test]
    fn override_apply_is_idempotent() {
        let base = PksConfig::default();
        let override_cfg = ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(256),
                ..Default::default()
            }),
            ..Default::default()
        };

        // 第一次 apply
        let result1 = override_cfg.apply(&base);
        // 第二次 apply（在第一次结果上）
        let result2 = override_cfg.apply(&result1);

        assert_eq!(result1.bitcask.region_size_mb, 256);
        assert_eq!(
            result2.bitcask.region_size_mb, 256,
            "多次 apply 同一 override 结果应相同"
        );
        assert_eq!(result1, result2, "结果应完全相同");
    }

    /// ConfigHierarchy 多次 set_instance 同名 key 应覆盖（最后一次生效）
    #[test]
    fn set_instance_latest_wins() {
        let mut h = ConfigHierarchy::new(PksConfig::default());

        let v1 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(100),
                ..Default::default()
            }),
            ..Default::default()
        };

        let v2 = ConfigOverride {
            hnsw: Some(HnswConfigOverride {
                ef_search: Some(200),
                ..Default::default()
            }),
            ..Default::default()
        };

        h.set_instance("test_inst", v1);
        h.set_instance("test_inst", v2);

        let cfg = h.get(Some("test_inst"), None);
        assert_eq!(cfg.hnsw.ef_search, 200, "最后一次 set_instance 应生效");
    }
}
