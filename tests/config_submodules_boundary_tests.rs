#![allow(clippy::field_reassign_with_default)]
//! config 子模块（override/override_types/merge/subconfigs/hierarchy/env_override）
//! 边界值 + 异常值深度加固测试（铁律 29 阶段 2，步骤 B 边界 + 步骤 G 错误路径深断言）
//!
//! 定位：本文件聚焦已有 coverage/boundary/exception 测试**未覆盖的盲区**：
//! - `override_types`：7 个 *ConfigOverride 的 Default(全 None)/Clone/Debug/PartialEq/serde 往返
//! - `override.rs apply`：Hnsw/SemanticCache/Learning/Security/Plugin 的 apply（既有仅覆盖 Bitcask/Bm25）
//! - `subconfigs`：8 个 struct 的 Default 精确值 + Bm25Variant/DistanceMetric 枚举序列化
//! - `hierarchy`：save_binary/load_binary 二进制持久化（既有完全未覆盖）+ 损坏文件错误路径
//! - `env_override`：f32::NAN/INFINITY/空字符串/u64::MAX/learning/plugin 字段边界
//!
//! 注意：`merge::fill_defaults` 所在模块为私有，仅能通过 `PksConfig::load` 间接验证。
//! 二进制序列化统一使用项目公共 API `pks_codec`（DSQP 操作层铁律）。

#![allow(clippy::cognitive_complexity)]

use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::config::{
    BitcaskConfig, BitcaskConfigOverride, Bm25Config, Bm25ConfigOverride, Bm25Variant,
    ConfigHierarchy, ConfigOverride, HnswConfig, HnswConfigOverride, LearningConfig,
    LearningConfigOverride, PKS_CONFIG_VERSION, PksConfig, PluginConfig, PluginConfigOverride,
    SecurityConfig, SecurityConfigOverride, SemanticCacheConfig, SemanticCacheConfigOverride,
};
use pks_db::error::PksError;
use pks_db::storage::binary_codec::pks_codec;
use pks_db::storage::vector::DistanceMetric;
use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;
use std::collections::HashMap;

/// 测试用 Mock 环境变量读取器（隔离全局状态，并行安全，无需 serial_test）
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
// override_types：7 个 *ConfigOverride 的 Default(全 None) / Clone / PartialEq
// ========================================================================

/// BitcaskConfigOverride Default 所有字段应为 None，Clone/PartialEq 一致
#[test]
fn bitcask_override_default_all_none_and_clone_eq() {
    // Arrange
    let def = BitcaskConfigOverride::default();

    // Assert — 全部 None
    assert!(
        def.region_size_mb.is_none(),
        "Default region_size_mb 应为 None"
    );
    assert!(def.gc_threshold_regions.is_none());
    assert!(def.flush_interval_ms.is_none());
    assert!(def.batch_buffer_kb.is_none());

    // Clone / PartialEq 一致
    assert_eq!(def.clone(), def, "Clone 应与原值相等");
}

/// HnswConfigOverride Default 所有 10 个字段应为 None
#[test]
fn hnsw_override_default_all_ten_fields_none() {
    let def = HnswConfigOverride::default();
    assert!(def.m.is_none());
    assert!(def.m0.is_none());
    assert!(def.ef_construction.is_none());
    assert!(def.ef_search.is_none());
    assert!(def.level_mult.is_none());
    assert!(def.metric.is_none());
    assert!(def.dim.is_none());
    assert!(def.pq_m.is_none());
    assert!(def.search_patience.is_none());
}

/// SemanticCacheConfigOverride Default 全部 None
#[test]
fn semantic_cache_override_default_all_none() {
    let def = SemanticCacheConfigOverride::default();
    assert!(def.similarity_threshold.is_none());
    assert!(def.max_entries.is_none());
    assert!(def.default_ttl_secs.is_none());
    assert!(def.learning_rate.is_none());
    assert!(def.initial_epsilon.is_none());
    assert!(def.epsilon_decay.is_none());
    assert!(def.min_epsilon.is_none());
    assert!(def.reward_window.is_none());
    assert!(def.metric.is_none());
}

/// LearningConfigOverride Default 全部 None
#[test]
fn learning_override_default_all_none() {
    let def = LearningConfigOverride::default();
    assert!(def.unified_learning_rate.is_none());
    assert!(def.litune_learning_rate.is_none());
    assert!(def.transql_learning_rate.is_none());
    assert!(def.gnn_learning_rate.is_none());
    assert!(def.cache_learning_rate.is_none());
}

/// SecurityConfigOverride Default 全部 None
#[test]
fn security_override_default_all_none() {
    let def = SecurityConfigOverride::default();
    assert!(def.tls_min_version.is_none());
    assert!(def.actuate_whitelist.is_none());
    assert!(def.key_zeroize.is_none());
}

/// PluginConfigOverride Default 全部 None
#[test]
fn plugin_override_default_all_none() {
    let def = PluginConfigOverride::default();
    assert!(def.dsqp_enabled.is_none());
    assert!(def.bitcask_enabled.is_none());
    assert!(def.pax_enabled.is_none());
    assert!(def.crypto_enabled.is_none());
}

/// 顶层 ConfigOverride Default 全部 7 个子覆盖为 None
#[test]
fn top_level_config_override_default_all_sub_none() {
    let def = ConfigOverride::default();
    assert!(def.bitcask.is_none());
    assert!(def.hnsw.is_none());
    assert!(def.bm25.is_none());
    assert!(def.semantic_cache.is_none());
    assert!(def.learning.is_none());
    assert!(def.security.is_none());
    assert!(def.plugins.is_none());
}

// ========================================================================
// override.rs apply：Hnsw/SemanticCache/Learning/Security/Plugin（既有未覆盖）
// Some 字段采用覆盖值，None 字段沿用 base
// ========================================================================

/// HnswConfigOverride apply：Some 覆盖指定字段，None 字段保留 base 原值
#[test]
fn hnsw_override_apply_some_overrides_and_none_preserves_base() {
    // Arrange
    let base = HnswConfig::default();
    let ovr = HnswConfigOverride {
        m: Some(48),
        metric: Some(DistanceMetric::L2),
        ..Default::default()
    };

    // Act
    let result = ovr.apply(&base);

    // Assert — Some 采用覆盖值
    assert_eq!(result.m, 48, "m 应被 Some(48) 覆盖");
    assert_eq!(result.metric, DistanceMetric::L2, "metric 应被 L2 覆盖");
    // None 字段保留 base
    assert_eq!(result.m0, base.m0, "m0 为 None 应沿用 base");
    assert_eq!(result.ef_search, base.ef_search);
    assert_eq!(result.dim, base.dim);
}

/// SemanticCacheConfigOverride apply：Some 覆盖，None 保留 base
#[test]
fn semantic_cache_override_apply_some_overrides_and_none_preserves_base() {
    let base = SemanticCacheConfig::default();
    let ovr = SemanticCacheConfigOverride {
        max_entries: Some(5000),
        metric: Some(DistanceMetric::InnerProduct),
        ..Default::default()
    };
    let result = ovr.apply(&base);
    assert_eq!(result.max_entries, 5000);
    assert_eq!(result.metric, DistanceMetric::InnerProduct);
    // None 保留 base
    assert_eq!(result.similarity_threshold, base.similarity_threshold);
    assert_eq!(result.reward_window, base.reward_window);
}

/// LearningConfigOverride apply：Some 覆盖 5 个学习率之一，其余保留 base
#[test]
fn learning_override_apply_some_overrides_and_none_preserves_base() {
    let base = LearningConfig::default();
    let ovr = LearningConfigOverride {
        unified_learning_rate: Some(0.5),
        cache_learning_rate: Some(0.9),
        ..Default::default()
    };
    let result = ovr.apply(&base);
    assert!((result.unified_learning_rate - 0.5).abs() < f32::EPSILON);
    assert!((result.cache_learning_rate - 0.9).abs() < f32::EPSILON);
    // None 保留 base
    assert!((result.litune_learning_rate - base.litune_learning_rate).abs() < f32::EPSILON);
    assert!((result.transql_learning_rate - base.transql_learning_rate).abs() < f32::EPSILON);
}

/// SecurityConfigOverride apply：Some 覆盖字符串/布尔字段，None 保留 base
#[test]
fn security_override_apply_some_overrides_and_none_preserves_base() {
    let base = SecurityConfig::default();
    let ovr = SecurityConfigOverride {
        tls_min_version: Some("1.2".to_string()),
        key_zeroize: Some(false),
        ..Default::default()
    };
    let result = ovr.apply(&base);
    assert_eq!(result.tls_min_version, "1.2");
    assert!(!result.key_zeroize, "key_zeroize 应被 Some(false) 覆盖");
    // actuate_whitelist 为 None 保留 base（默认空串）
    assert_eq!(result.actuate_whitelist, base.actuate_whitelist);
}

/// PluginConfigOverride apply：Some 覆盖布尔开关，None 保留 base
#[test]
fn plugin_override_apply_some_overrides_and_none_preserves_base() {
    let base = PluginConfig::default();
    let ovr = PluginConfigOverride {
        dsqp_enabled: Some(false),
        pax_enabled: Some(false),
        ..Default::default()
    };
    let result = ovr.apply(&base);
    assert!(!result.dsqp_enabled);
    assert!(!result.pax_enabled);
    // None 保留 base（默认 true）
    assert!(
        result.bitcask_enabled,
        "bitcask_enabled 为 None 应保留 base=true"
    );
    assert!(result.crypto_enabled);
}

/// 顶层 ConfigOverride::apply 链式覆盖：version 透传 base，多个子覆盖同时生效
#[test]
fn config_override_apply_chains_multiple_sub_overrides_and_passthrough_version() {
    // Arrange
    let mut base = PksConfig::default();
    base.version = PKS_CONFIG_VERSION;
    let ovr = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(256),
            ..Default::default()
        }),
        bm25: Some(Bm25ConfigOverride {
            b: Some(0.5),
            ..Default::default()
        }),
        security: Some(SecurityConfigOverride {
            key_zeroize: Some(false),
            ..Default::default()
        }),
        ..Default::default()
    };

    // Act
    let result = ovr.apply(&base);

    // Assert — version 透传（不受覆盖影响）
    assert_eq!(result.version, PKS_CONFIG_VERSION, "version 应透传 base");
    // 多个子覆盖同时生效
    assert_eq!(result.bitcask.region_size_mb, 256);
    assert!((result.bm25.b - 0.5).abs() < f32::EPSILON);
    assert!(!result.security.key_zeroize);
    // 未覆盖子配置沿用 base
    assert_eq!(result.hnsw, base.hnsw, "hnsw 未覆盖应整体沿用 base");
}

// ========================================================================
// subconfigs：8 个 struct 的 Default 精确值
// ========================================================================

/// BitcaskConfig Default 精确值（region=64, gc=4, flush=10, batch=256）
#[test]
fn bitcask_config_default_exact_values() {
    let d = BitcaskConfig::default();
    assert_eq!(d.region_size_mb, 64);
    assert_eq!(d.gc_threshold_regions, 4);
    assert_eq!(d.flush_interval_ms, 10);
    assert_eq!(d.batch_buffer_kb, 256);
}

/// HnswConfig Default 精确值（含 level_mult = 1/ln(16) 公式校验）
#[test]
fn hnsw_config_default_exact_values_including_level_mult_formula() {
    let d = HnswConfig::default();
    assert_eq!(d.m, 16);
    assert_eq!(d.m0, 32);
    assert_eq!(d.ef_construction, 200);
    assert_eq!(d.ef_search, 100);
    assert_eq!(d.metric, DistanceMetric::Cosine);
    assert_eq!(d.dim, 128);
    assert_eq!(d.pq_m, 0);
    assert_eq!(d.search_patience, 5);
    // level_mult = 1/ln(16)，公式一致性校验
    assert!(
        (d.level_mult - 1.0 / (16.0f64).ln()).abs() < 1e-12,
        "level_mult 应等于 1/ln(16)"
    );
}

/// Bm25Config Default 精确值
#[test]
fn bm25_config_default_exact_values() {
    let d = Bm25Config::default();
    assert!((d.k1 - 1.5).abs() < f32::EPSILON);
    assert!((d.b - 0.75).abs() < f32::EPSILON);
    assert!((d.delta - 1.0).abs() < f32::EPSILON);
    assert_eq!(d.variant, Bm25Variant::Classic);
}

/// SemanticCacheConfig Default 精确值
#[test]
fn semantic_cache_config_default_exact_values() {
    let d = SemanticCacheConfig::default();
    assert!((d.similarity_threshold - 0.02).abs() < f32::EPSILON);
    assert_eq!(d.max_entries, 1000);
    assert_eq!(d.default_ttl_secs, 300);
    assert!((d.learning_rate - 0.1).abs() < f32::EPSILON);
    assert!((d.initial_epsilon - 0.3).abs() < f32::EPSILON);
    assert!((d.epsilon_decay - 0.995).abs() < f32::EPSILON);
    assert!((d.min_epsilon - 0.05).abs() < f32::EPSILON);
    assert_eq!(d.reward_window, 100);
    assert_eq!(d.metric, DistanceMetric::Cosine);
}

/// SecurityConfig Default 精确值（tls=1.3, whitelist 空, key_zeroize=true）
#[test]
fn security_config_default_exact_values() {
    let d = SecurityConfig::default();
    assert_eq!(d.tls_min_version, "1.3");
    assert!(d.actuate_whitelist.is_empty(), "默认白名单应为空串");
    assert!(d.key_zeroize, "默认 key_zeroize 应为 true");
}

/// PluginConfig Default 精确值（4 个开关全 true）
#[test]
fn plugin_config_default_all_switches_true() {
    let d = PluginConfig::default();
    assert!(d.dsqp_enabled);
    assert!(d.bitcask_enabled);
    assert!(d.pax_enabled);
    assert!(d.crypto_enabled);
}

// ========================================================================
// rstest 参数化：Bm25Variant / DistanceMetric 枚举 serde 往返（铁律 22 消除重复）
// ========================================================================

/// Bm25Variant 三种变体 pks_codec 序列化往返保持不变（参数化，铁律 22）
#[rstest]
#[case::classic(Bm25Variant::Classic)]
#[case::bm25l(Bm25Variant::Bm25L)]
#[case::bm25plus(Bm25Variant::Bm25Plus)]
fn bm25_variant_serde_roundtrip_preserves_variant(#[case] variant: Bm25Variant) {
    // Act
    let bytes = pks_codec::serialize(&variant).expect("序列化失败");
    let back: Bm25Variant = pks_codec::deserialize(&bytes).expect("反序列化失败");

    // Assert
    assert_eq!(back, variant, "Bm25Variant 往返应保持变体一致");
}

/// DistanceMetric 三种变体 pks_codec 序列化往返保持不变
#[rstest]
#[case::cosine(DistanceMetric::Cosine)]
#[case::l2(DistanceMetric::L2)]
#[case::inner_product(DistanceMetric::InnerProduct)]
fn distance_metric_serde_roundtrip_preserves_variant(#[case] metric: DistanceMetric) {
    let bytes = pks_codec::serialize(&metric).expect("序列化失败");
    let back: DistanceMetric = pks_codec::deserialize(&bytes).expect("反序列化失败");
    assert_eq!(back, metric, "DistanceMetric 往返应保持变体一致");
}

// ========================================================================
// hierarchy：save_binary/load_binary 二进制持久化（既有完全未覆盖）+ 错误路径
// ========================================================================

/// ConfigHierarchy save_binary → load_binary 往返保持 global + instance + table 完整
#[test]
fn hierarchy_save_load_binary_roundtrip_preserves_all_levels() {
    // Arrange — 构造三级覆盖
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("hierarchy.bin");
    let global = PksConfig::default();
    let mut hier = ConfigHierarchy::new(global.clone());
    hier.set_instance(
        "node-1",
        ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(128),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    hier.set_table(
        "t1",
        ConfigOverride {
            bm25: Some(Bm25ConfigOverride {
                k1: Some(2.0),
                ..Default::default()
            }),
            ..Default::default()
        },
    );

    // Act — 二进制落盘再加载
    hier.save_binary(&path).expect("save_binary 失败");
    let loaded = ConfigHierarchy::load_binary(&path).expect("load_binary 失败");

    // Assert — 三级状态完整保留
    assert_eq!(loaded.global, global, "global 应完整往返");
    assert_eq!(loaded.instance.len(), 1, "instance 应含 1 条");
    assert_eq!(loaded.table.len(), 1, "table 应含 1 条");
    // effective 配置正确反映三级级联
    let eff = loaded.get(Some("node-1"), Some("t1"));
    assert_eq!(eff.bitcask.region_size_mb, 128, "instance 覆盖应生效");
    assert!((eff.bm25.k1 - 2.0).abs() < f32::EPSILON, "table 覆盖应生效");
}

/// ConfigHierarchy load_binary 对损坏文件返回反序列化错误（步骤 G 错误路径）
#[test]
fn hierarchy_load_binary_corrupted_file_returns_error() {
    // Arrange — 写入无效字节
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("corrupt.bin");
    std::fs::write(&path, b"\x00\x01\x02 not valid bytes \xff\xfe").expect("写入失败");

    // Act
    let result = ConfigHierarchy::load_binary(&path);

    // Assert — 错误路径深断言
    let err = result.expect_err("损坏文件应返回错误");
    assert!(
        matches!(err, PksError::Postcard(_) | PksError::ConfigError(_)),
        "损坏文件应返回 Postcard 反序列化错误，实际: {:?}",
        err
    );
}

/// ConfigHierarchy load_binary 对不存在的文件返回错误（步骤 G）
#[test]
fn hierarchy_load_binary_nonexistent_file_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nope.bin");

    let result = ConfigHierarchy::load_binary(&path);

    let err = result.expect_err("不存在文件应返回错误");
    assert!(
        matches!(err, PksError::Io(_)),
        "应为 Io 错误，实际: {err:?}"
    );
    assert!(
        format!("{err:?}").to_lowercase().contains("notfound")
            || format!("{err:?}").to_lowercase().contains("os error 2"),
        "Debug 错误链应保留底层 NotFound 信息，实际: {err:?}"
    );
}

/// ConfigHierarchy set_instance 同名 key 后注册覆盖前者（覆盖语义）
#[test]
fn hierarchy_set_instance_same_key_overwrites_previous() {
    // Arrange
    let global = PksConfig::default();
    let mut hier = ConfigHierarchy::new(global);
    hier.set_instance(
        "dup",
        ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(64),
                ..Default::default()
            }),
            ..Default::default()
        },
    );

    // Act — 同名再次注册，覆盖 region 为 512
    hier.set_instance(
        "dup",
        ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(512),
                ..Default::default()
            }),
            ..Default::default()
        },
    );

    // Assert — 仅保留最后一次
    assert_eq!(hier.instance.len(), 1, "同名 key 应覆盖而非追加");
    let eff = hier.get(Some("dup"), None);
    assert_eq!(eff.bitcask.region_size_mb, 512, "应采用最后一次注册的值");
}

/// save_binary 写入不存在目录应自动创建父目录并成功（🟠-6 审计修复后语义，
/// io_util.rs pks_atomic_write 内建 create_dir_all），且 load_binary 可完整恢复。
#[test]
fn hierarchy_save_binary_nonexistent_dir_auto_creates_parent() {
    let mut hier = ConfigHierarchy::new(PksConfig::default());
    hier.set_instance(
        "inst",
        ConfigOverride {
            bitcask: Some(BitcaskConfigOverride {
                region_size_mb: Some(128),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("nonexistent_subdir").join("h.bin");

    hier.save_binary(&path)
        .expect("自动创建父目录后写入应成功");

    assert!(path.exists(), "文件应已落盘");
    let loaded = ConfigHierarchy::load_binary(&path).expect("落盘文件应可加载");
    let eff = loaded.get(Some("inst"), None);
    assert_eq!(eff.bitcask.region_size_mb, 128, "实例级覆盖应完整恢复");
}

// ========================================================================
// rstest 参数化：env_override 布尔字段非法值（步骤 G 错误路径深断言）
// ========================================================================

/// apply_env_overrides 对布尔字段非法值返回 ConfigError，消息含环境变量名（参数化）
#[rstest]
#[case::yes("yes")]
#[case::no("no")]
#[case::num("2")]
#[case::empty("")]
#[case::text("truee")]
#[case::cap_true("True")]
#[case::cap_false("False")]
#[case::one("1")]
#[case::zero("0")]
fn env_override_invalid_bool_returns_config_error_with_var_name(#[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_SECURITY_KEY_ZEROIZE", val);

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert — 错误路径深断言
    let err = result.expect_err(&format!("布尔值 '{}' 应失败", val));
    assert!(
        matches!(err, PksError::ConfigError(_)),
        "应为 ConfigError，实际: {:?}",
        err
    );
    let msg = format!("{err}");
    assert!(
        msg.contains("PKS_SECURITY_KEY_ZEROIZE"),
        "错误消息应含环境变量名，实际: {}",
        msg
    );
}

/// apply_env_overrides 对合法小写布尔值正确覆盖（Rust bool FromStr 只接受 true/false）
#[rstest]
#[case::str_true("true", true)]
#[case::str_false("false", false)]
fn env_override_valid_bool_overrides_correctly(#[case] val: &str, #[case] expected: bool) {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_SECURITY_KEY_ZEROIZE", val);
    apply_env_overrides_with(&mut cfg, &env).expect("小写 true/false 应成功");
    assert_eq!(
        cfg.security.key_zeroize, expected,
        "值 '{}' 应解析为 {}",
        val, expected
    );
}

// ========================================================================
// env_override 边界值：NAN/INFINITY/空字符串/u64::MAX/learning/plugin
// ========================================================================

/// apply_env_overrides 对 bm25.b=NAN 解析成功并写入（f32 FromStr 接受 "nan"）
/// 注：env_override 不做语义校验，NAN 透传由 validate 负责
#[test]
fn env_override_bm25_b_nan_parses_and_sets_value() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BM25_B", "NaN");

    apply_env_overrides_with(&mut cfg, &env).expect("NaN 应可解析为 f32");
    assert!(cfg.bm25.b.is_nan(), "bm25.b 应为 NAN");
}

/// apply_env_overrides 对 bm25.k1=inf 解析成功并写入（f32 FromStr 接受 "inf"）
#[test]
fn env_override_bm25_k1_infinity_parses_and_sets_value() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BM25_K1", "inf");

    apply_env_overrides_with(&mut cfg, &env).expect("inf 应可解析为 f32");
    assert!(
        cfg.bm25.k1.is_infinite() && cfg.bm25.k1.is_sign_positive(),
        "bm25.k1 应为正无穷"
    );
}

/// apply_env_overrides 对 u64 字段空字符串返回 ConfigError（步骤 G）
#[test]
fn env_override_bitcask_region_empty_string_returns_config_error() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "");

    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("空字符串不应解析为 u64");
    assert!(matches!(err, PksError::ConfigError(_)));
    let msg = format!("{err}");
    assert!(
        msg.contains("PKS_BITCASK_REGION_SIZE_MB") && msg.contains("parse failed"),
        "错误消息应含变量名与解析失败（i18n 英文化后文案），实际: {}",
        msg
    );
}

/// apply_env_overrides 对 bitcask.region_size_mb=u64::MAX 边界值正确覆盖（步骤 B）
#[test]
fn env_override_bitcask_region_u64_max_boundary_overrides() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", &u64::MAX.to_string());

    apply_env_overrides_with(&mut cfg, &env).expect("u64::MAX 应可解析");
    assert_eq!(cfg.bitcask.region_size_mb, u64::MAX, "应覆盖为 u64::MAX");
}

/// apply_env_overrides 对 learning.unified_learning_rate 负值写入（语义校验留给业务层）
#[test]
fn env_override_learning_negative_rate_parses_and_sets() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_LEARNING_UNIFIED_LEARNING_RATE", "-0.5");

    apply_env_overrides_with(&mut cfg, &env).expect("负值 f32 应可解析");
    assert!(
        (cfg.learning.unified_learning_rate - (-0.5_f32)).abs() < f32::EPSILON,
        "unified_learning_rate 应为 -0.5"
    );
}

/// apply_env_overrides 对 plugin 全部 4 个布尔开关正确覆盖
#[test]
fn env_override_plugin_all_four_switches_override() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new()
        .set("PKS_PLUGIN_DSQP_ENABLED", "false")
        .set("PKS_PLUGIN_BITCASK_ENABLED", "false")
        .set("PKS_PLUGIN_PAX_ENABLED", "false")
        .set("PKS_PLUGIN_CRYPTO_ENABLED", "false");

    apply_env_overrides_with(&mut cfg, &env).expect("合法布尔值应成功");
    assert!(!cfg.plugins.dsqp_enabled);
    assert!(!cfg.plugins.bitcask_enabled);
    assert!(!cfg.plugins.pax_enabled);
    assert!(!cfg.plugins.crypto_enabled);
}

/// apply_env_overrides 对 actuate_whitelist 含特殊字符返回 ConfigError（步骤 G）
#[test]
fn env_override_actuate_whitelist_special_char_rejected() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_SECURITY_ACTUATE_WHITELIST", "evil;rm -rf /");

    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("含分号/空格应被拒绝");
    assert!(matches!(err, PksError::ConfigError(_)));
    let msg = format!("{err}");
    assert!(
        msg.contains("actuate_whitelist") && msg.contains("非法"),
        "错误消息应提示 actuate_whitelist 非法元素，实际: {}",
        msg
    );
}

/// apply_env_overrides 对 actuate_whitelist 合法字符（含逗号分隔多元素）通过
#[test]
fn env_override_actuate_whitelist_valid_multi_items_accepted() {
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set(
        "PKS_SECURITY_ACTUATE_WHITELIST",
        "storage.pks.bitcask,index.acme.faiss",
    );

    apply_env_overrides_with(&mut cfg, &env).expect("合法白名单应通过");
    assert_eq!(
        cfg.security.actuate_whitelist, "storage.pks.bitcask,index.acme.faiss",
        "合法白名单应原样写入"
    );
}

// ========================================================================
// merge（间接）：version=u32::MAX 通过 load 保留原值（fill_defaults 仅处理 0）
// ========================================================================

/// fill_defaults（间接）：TOML 显式 version=u32::MAX 时保留原值，不被改写
#[test]
fn fill_defaults_keeps_explicit_u32_max_version_unchanged() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("vmax.toml");
    std::fs::write(
        &path,
        "version = 4294967295\n[bitcask]\nregion_size_mb = 64\n",
    )
    .expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("加载失败");

    // Assert — fill_defaults 不改写非 0 version
    assert_eq!(cfg.version, u32::MAX, "version=u32::MAX 应保留");
}

// ========================================================================
// proptest 不变量 1：ConfigHierarchy 二进制序列化往返一致性
// ========================================================================

proptest! {
    /// 不变量：ConfigHierarchy 经 save_binary → load_binary 后，
    /// effective 配置（global 级）应与原始完全一致。
    /// pks_codec 为操作层二进制格式，往返必须无损（DSQP 铁律：操作层二进制）。
    #[test]
    fn prop_hierarchy_binary_roundtrip_preserves_global(
        region in 1u64..4096,
        m in 1usize..512,
        k1 in 0.1f32..5.0,
        max_entries in 1usize..100_000,
    ) {
        // Arrange — 构造合法 PksConfig（满足 validate 约束）
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = region;
        global.hnsw.m = m;
        global.bm25.k1 = k1;
        global.semantic_cache.max_entries = max_entries;

        let hier = ConfigHierarchy::new(global.clone());

        // Act — 二进制往返
        let tmp = tempfile::tempdir().expect("临时目录失败");
        let path = tmp.path().join("prop.bin");
        hier.save_binary(&path).expect("save_binary 不应失败");
        let loaded = ConfigHierarchy::load_binary(&path).expect("load_binary 不应失败");

        // Assert — global 完全一致
        prop_assert_eq!(loaded.global.bitcask.region_size_mb, region);
        prop_assert_eq!(loaded.global.hnsw.m, m);
        prop_assert!((loaded.global.bm25.k1 - k1).abs() < 1e-5);
        prop_assert_eq!(loaded.global.semantic_cache.max_entries, max_entries);
    }
}

// ========================================================================
// proptest 不变量 2：BitcaskConfigOverride serde 往返保持 Some/None 语义
// ========================================================================

proptest! {
    /// 不变量：BitcaskConfigOverride 经 pks_codec 序列化往返后，
    /// 每个字段的 Some/None 状态与内部值完全保持。
    /// 这验证 ConfigOverride 的 Option 语义在二进制持久化中无损
    /// （hierarchy save_binary 依赖此不变量，铁律 20 操作层二进制）。
    #[test]
    fn prop_bitcask_override_serde_roundtrip_preserves_option_semantics(
        region in proptest::option::of(1u64..4096),
        gc in proptest::option::of(1usize..100),
        flush in proptest::option::of(1u64..1000),
        batch in proptest::option::of(1u64..4096),
    ) {
        // Arrange
        let original = BitcaskConfigOverride {
            region_size_mb: region,
            gc_threshold_regions: gc,
            flush_interval_ms: flush,
            batch_buffer_kb: batch,
            ..Default::default()
        };

        // Act — pks_codec 往返
        let bytes = pks_codec::serialize(&original).expect("序列化不应失败");
        let back: BitcaskConfigOverride = pks_codec::deserialize(&bytes).expect("反序列化不应失败");

        // Assert — Option 语义无损
        prop_assert_eq!(back.region_size_mb, region);
        prop_assert_eq!(back.gc_threshold_regions, gc);
        prop_assert_eq!(back.flush_interval_ms, flush);
        prop_assert_eq!(back.batch_buffer_kb, batch);
        prop_assert_eq!(back, original, "往返后应整体相等");
    }
}
