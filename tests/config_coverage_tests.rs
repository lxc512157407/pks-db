//! Config 模块覆盖率补充测试
//!
//! 覆盖 env_override.rs、merge.rs、subconfigs.rs 等低覆盖率模块，
//! 包含环境变量覆盖、边界值、错误路径等场景。
//! 按铁律 16 从 src 内嵌测试迁移至 tests/ 目录。
//!
//! 【架构说明】
//! 使用可注入的 `EnvReader` trait（env_override.rs 中定义）实现完全并行测试：
//! - 正式代码传 `StdEnv`（调用 `std::env::var`）
//! - 测试代码传 MockEnv（纯内存 HashMap），完全不碰全局环境变量
//!
//! 因此所有测试天然并行安全，无需 serial_test crate，无需 unsafe。

use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::config::{BitcaskConfig, ConfigOverride, HnswConfig, PksConfig};
use pks_db::error::PksError;

use std::collections::HashMap;

// ────────────── MockEnv：可注入的环境变量读取器 ──────────────

/// 纯内存的环境变量 Mock，替代 std::env::var，实现测试完全并行隔离
#[derive(Default)]
struct MockEnv(HashMap<String, String>);

impl MockEnv {
    fn new() -> Self {
        Self::default()
    }

    fn set(mut self, key: &str, val: &str) -> Self {
        self.0.insert(key.to_string(), val.to_string());
        self
    }
}

impl EnvReader for MockEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

// ────────────── 环境变量覆盖测试（使用 MockEnv，完全并行安全）
//
// 设计说明：
// - 不使用 serial_test，不使用 unsafe { std::env::set_var }
// - MockEnv 是纯内存结构，每个测试独立构造，零全局状态污染
// - 通过 apply_env_overrides_with() 注入 MockEnv，测试代码完全可并行

/// PKS_BITCASK_REGION_SIZE_MB 环境变量正确覆盖
#[test]
fn env_override_bitcask_region_size() {
    // Arrange — MockEnv 注入，不碰真实环境变量
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "512");
    let mut cfg = PksConfig::default();

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("环境变量覆盖应成功");

    // Assert
    assert_eq!(cfg.bitcask.region_size_mb, 512);
}

/// PKS_HNSW_EF_SEARCH 环境变量正确覆盖
#[test]
fn env_override_hnsw_ef_search() {
    let env = MockEnv::new().set("PKS_HNSW_EF_SEARCH", "200");
    let mut cfg = PksConfig::default();

    apply_env_overrides_with(&mut cfg, &env).expect("环境变量覆盖应成功");

    assert_eq!(cfg.hnsw.ef_search, 200);
}

/// PKS_HNSW_METRIC 非法值返回 ConfigError（覆盖铁律20验证路径）
#[test]
fn env_override_hnsw_metric_invalid_returns_error() {
    let env = MockEnv::new().set("PKS_HNSW_METRIC", "invalid_metric");
    let mut cfg = PksConfig::default();

    let result = apply_env_overrides_with(&mut cfg, &env);
    assert!(result.is_err(), "非法 metric 值应返回错误");
    match result {
        Err(PksError::ConfigError(msg)) => {
            assert!(msg.contains("无效"), "错误消息应包含'无效'");
            assert!(msg.contains("PKS_HNSW_METRIC"));
        }
        _ => panic!("应返回 ConfigError"),
    }
}

/// 数值类型环境变量解析失败时返回明确的错误信息
#[test]
fn env_override_invalid_number_returns_error() {
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "not_a_number");
    let mut cfg = PksConfig::default();

    let result = apply_env_overrides_with(&mut cfg, &env);
    assert!(result.is_err(), "非法数值应返回错误");
    match result {
        Err(PksError::ConfigError(msg)) => {
            assert!(msg.contains("解析失败"), "错误消息应包含'解析失败'");
        }
        _ => panic!("应返回 ConfigError"),
    }
}

/// 多环境变量同时覆盖互不干扰（验证并行场景下的隔离性）
#[test]
fn env_override_multiple_fields_simultaneously() {
    let env = MockEnv::new()
        .set("PKS_BITCASK_REGION_SIZE_MB", "256")
        .set("PKS_HNSW_EF_SEARCH", "150")
        .set("PKS_BM25_K1", "1.5");
    let mut cfg = PksConfig::default();

    apply_env_overrides_with(&mut cfg, &env).expect("多字段覆盖应成功");

    assert_eq!(cfg.bitcask.region_size_mb, 256);
    assert_eq!(cfg.hnsw.ef_search, 150);
    assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
}

// ────────────── ConfigOverride 完整路径测试（不操作环境变量，可并行）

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

/// Bm25ConfigOverride 零值覆盖行为（与 roundtrip 测试呼应）
#[test]
fn bm25_override_zero_b_value_applies_correctly() {
    let mut base = PksConfig::default();
    base.bm25.b = 0.75;

    let override_cfg = ConfigOverride {
        bm25: Some(pks_db::config::Bm25ConfigOverride {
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

// ────────────── 子配置模块测试（纯值操作，可并行）

/// BitcaskConfig 默认值正确性
#[test]
fn bitcask_config_default_values() {
    let cfg = BitcaskConfig::default();
    assert_eq!(cfg.region_size_mb, 64);
    assert_eq!(cfg.flush_interval_ms, 10);
    assert!(cfg.gc_threshold_regions > 0);
    assert!(cfg.batch_buffer_kb > 0);
}

/// HnswConfig 默认值正确性
#[test]
fn hnsw_config_default_values() {
    let cfg = HnswConfig::default();
    assert_eq!(cfg.ef_search, 100);
    assert_eq!(cfg.ef_construction, 200);
    assert_eq!(cfg.m, 16);
    assert_eq!(cfg.dim, 128);
    assert!(cfg.level_mult > 0.0);
}

/// Bm25Config 默认值边界检查
#[test]
fn bm25_config_default_boundary_values() {
    let cfg = PksConfig::default();
    assert!(cfg.bm25.k1 >= 1.0 && cfg.bm25.k1 <= 2.5);
    assert!(cfg.bm25.b >= 0.0 && cfg.bm25.b <= 1.0);
}

// ────────────── PksConfig 顶层配置测试（纯值操作，可并行）

/// PksConfig default 生成完整配置（验证所有子配置正确初始化）
#[test]
fn pks_config_default_has_all_subconfigs() {
    let cfg = PksConfig::default();
    assert_eq!(cfg.bitcask.region_size_mb, 64);
    assert_eq!(cfg.hnsw.ef_search, 100);
    assert!(cfg.bm25.k1 >= 1.0);
    assert!(cfg.learning.unified_learning_rate >= 0.0);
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

/// PksConfig Debug 输出不为空（确保 Debug derive 工作正常）
#[test]
fn pks_config_debug_output_not_empty() {
    let cfg = PksConfig::default();
    let debug_str = format!("{:?}", cfg);
    assert!(!debug_str.is_empty());
    assert!(debug_str.contains("PksConfig"));
}

// ────────────── 配置验证测试（纯值操作，可并行）

/// 验证 bitcask.region_size_mb 边界检查（B121 约束）
#[test]
fn config_validate_rejects_zero_region_size() {
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 0;
    assert!(cfg.validate().is_err(), "region_size_mb=0 应被拒绝");
}

/// 验证 bitcask.region_size_mb 上限检查（B121 约束）
#[test]
fn config_validate_rejects_overly_large_region_size() {
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 10000; // 远超 4096 上限
    assert!(cfg.validate().is_err(), "超大 region_size_mb 应被拒绝");
}

/// 验证 hnsw.m 边界检查
#[test]
fn config_validate_rejects_zero_m() {
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 0;
    assert!(cfg.validate().is_err(), "hnsw.m=0 应被拒绝");
}

/// 验证 bm25.k1 正性检查
#[test]
fn config_validate_rejects_non_positive_k1() {
    let mut cfg = PksConfig::default();
    cfg.bm25.k1 = 0.0;
    assert!(cfg.validate().is_err(), "bm25.k1=0 应被拒绝");

    cfg.bm25.k1 = -1.0;
    assert!(cfg.validate().is_err(), "bm25.k1 为负应被拒绝");
}

/// 正常配置应通过验证
#[test]
fn config_validate_accepts_sane_defaults() {
    let cfg = PksConfig::default();
    assert!(cfg.validate().is_ok(), "默认配置应通过验证");
}

// ────────────── TOML 序列化/反序列化测试（文件操作，可并行）

/// 配置 roundtrip 一致性
#[test]
fn config_serde_roundtrip() {
    let original = PksConfig::default();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test_config.toml");

    original.save(&path).expect("保存应成功");
    let restored = PksConfig::load(&path).expect("加载应成功");

    // 检查关键配置项
    assert_eq!(
        original.bitcask.region_size_mb,
        restored.bitcask.region_size_mb
    );
    assert_eq!(original.hnsw.ef_search, restored.hnsw.ef_search);
    assert!((original.bm25.k1 - restored.bm25.k1).abs() < f32::EPSILON);
}
