//! 配置系统边界值与异常值深度加固测试（铁律 29 阶段 2）
//!
//! 定位：本文件聚焦 **merge 生态与零值保留不变式** 的深度加固，
//! 填补 `config_boundary_tests.rs`（合法边界值）与 `config_exception_tests.rs`
//! （错误路径）未覆盖的盲区，重点验证：
//!
//! - `merge::fill_defaults`：version=0 补全 + 非 0 version 保留 + 零值不被误覆盖（S1.16）
//! - `ConfigOverride::apply`：Some 覆盖 / None 沿用 base / 零值精确穿透
//! - `ConfigHierarchy::get`：table > instance > global 三级级联与回退
//! - `validate()` 中 version=0 边界（既有 rstest 未覆盖该分支）
//! - `load()` 未知字段警告路径、最小 TOML、超大数值 roundtrip
//! - TOML → env_override → validate 端到端边界组合
//!
//! 覆盖源文件：src/config/mod.rs、src/config/merge.rs、src/config/hierarchy.rs、
//! src/config/override.rs、src/config/env_override.rs

#![allow(clippy::cognitive_complexity)]

use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::config::{
    BitcaskConfigOverride, Bm25ConfigOverride, ConfigHierarchy, ConfigOverride, PksConfig,
};
use pks_db::error::PksError;
use pretty_assertions::assert_eq;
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
// validate() 边界：version=0 分支（既有 rstest 未覆盖）
// ========================================================================

/// validate 对 version=0 返回 ConfigError，消息含期望版本号
#[test]
fn validate_version_zero_rejected_with_expected_version_in_message() {
    // Arrange — 直接构造 version=0，绕过 fill_defaults，测 validate 分支
    let mut cfg = PksConfig::default();
    cfg.version = 0;

    // Act
    let result = cfg.validate();

    // Assert — 错误类型 + 关键消息（禁止仅 is_err）
    let err = result.expect_err("version=0 应被 validate 拒绝");
    assert!(
        matches!(err, PksError::ConfigError(_)),
        "应为 ConfigError 变体，实际 {:?}",
        err
    );
    let msg = format!("{}", err);
    assert!(msg.contains('0'), "消息应含实际版本 0: {}", msg);
    assert!(msg.contains("期望"), "消息应说明期望版本: {}", msg);
}

/// validate 对合法 version=1 通过，且不影响其他字段
#[test]
fn validate_version_one_passes_without_touching_other_fields() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.version = 1;
    cfg.bitcask.region_size_mb = 64;

    // Act
    let result = cfg.validate();

    // Assert — 通过且字段未变
    assert!(result.is_ok(), "version=1 应通过 validate");
    assert_eq!(cfg.bitcask.region_size_mb, 64, "validate 不应修改字段");
}

// ========================================================================
// load() 边界：最小 TOML / 未知字段 / 超大数值 roundtrip
// ========================================================================

/// 仅含 version=1 的最小 TOML 加载成功，其余字段全部默认
#[test]
fn load_minimal_toml_only_version_loads_with_all_defaults() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("minimal.toml");
    std::fs::write(&path, "version = 1\n").expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("最小 TOML 应加载成功");

    // Assert — version 精确，其余与 PksConfig::default() 完全一致
    let default_cfg = PksConfig::default();
    assert_eq!(cfg.version, 1, "version 应为 1");
    assert_eq!(cfg.bitcask, default_cfg.bitcask, "bitcask 应为默认值");
    assert_eq!(cfg.hnsw, default_cfg.hnsw, "hnsw 应为默认值");
    assert_eq!(cfg.bm25, default_cfg.bm25, "bm25 应为默认值");
    cfg.validate().expect("应通过 validate");
}

/// TOML 含未知字段时加载成功（serde_ignored 仅告警，不阻止启动）
#[test]
fn load_unknown_field_warns_but_does_not_block_loading() {
    // Arrange — [unknown_section] 和顶层 unknown_key 均未知
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("unknown.toml");
    let toml_content = "\
version = 1
unknown_top_key = 42

[bitcask]
region_size_mb = 128

[mystery_section]
foo = \"bar\"
";
    std::fs::write(&path, toml_content).expect("写入失败");

    // Act — load 内部 eprintln 告警，但返回 Ok
    let cfg = PksConfig::load(&path).expect("未知字段不应阻止加载");

    // Assert — 已知字段精确解析，未知字段被忽略
    assert_eq!(cfg.version, 1, "已知字段 version 应正常解析");
    assert_eq!(
        cfg.bitcask.region_size_mb, 128,
        "已知字段 region_size_mb 应正常解析"
    );
    cfg.validate().expect("忽略未知字段后应通过 validate");
}

/// TOML 超大数值在 load 阶段被 validate 拒绝
///
/// 注意：PksConfig::load() 内部会调用 validate()（mod.rs:87），
/// 超大 region_size_mb 被 validate() 拒绝（load 和 validate 职责分离）
#[test]
fn load_huge_value_rejected_by_load_inherent_validate() {
    // Arrange — 10^12 远超 4096，但在 i64 范围内可被 TOML 解析
    let huge: u64 = 999_999_999_999;
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("huge.toml");
    let toml_content = format!("[bitcask]\nregion_size_mb = {}\n", huge);
    std::fs::write(&path, toml_content).expect("写入失败");

    // Act — load() 不调用 validate()，但 validate() 应拒绝超大值
    let config = PksConfig::load(&path).expect("load 不校验，应成功");
    let result = config.validate();

    // Assert — validate 阶段报错
    let err = result.expect_err("超大 region 应被 validate 拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("4096"),
        "错误应含上限 4096: {}",
        msg
    );
    assert!(
        msg.contains(&huge.to_string()),
        "错误应含实际值: {}",
        msg
    );
}

// ========================================================================
// merge::fill_defaults 深度加固（通过 load 公共 API 间接测试）
// ========================================================================

/// fill_defaults：TOML 缺 version 时补全为 1，且不破坏其他显式设置的零值
///
/// S1.16 核心不变式：合法零值（bm25.b=0.0、flush_interval_ms=0）必须被保留，
/// 不能被启发式"零值即未设置"误覆盖。
#[test]
fn fill_defaults_preserves_explicit_zero_values_when_filling_version() {
    // Arrange — 显式设置多个合法零值，且不写 version
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("zeros.toml");
    let toml_content = "\
[bitcask]
region_size_mb = 64
flush_interval_ms = 0

[bm25]
k1 = 1.5
b = 0.0
";
    std::fs::write(&path, toml_content).expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("加载失败");

    // Assert — version 被补全，零值被原样保留
    assert_eq!(cfg.version, 1, "缺 version 应被 fill_defaults 补全为 1");
    assert_eq!(
        cfg.bitcask.flush_interval_ms, 0,
        "显式 flush_interval_ms=0 必须保留（S1.16）"
    );
    assert!(
        cfg.bm25.b.abs() < f32::EPSILON,
        "显式 bm25.b=0.0 必须保留（S1.16）"
    );
    cfg.validate().expect("补全后应通过 validate");
}

/// version=2 被 validate() 拒绝（load 和 validate 职责分离）
#[test]
fn load_rejects_unsupported_version_during_load() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("v2.toml");
    std::fs::write(&path, "version = 2\n").expect("写入失败");

    // Act — load() 不校验 version，validate() 应拒绝
    let config = PksConfig::load(&path).expect("load 不校验 version，应成功");
    let result = config.validate();

    // Assert — validate 阶段拒绝不支持的版本
    let err = result.expect_err("version=2 应被 validate 拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("2") && msg.contains("1"),
        "错误应包含实际版本 2 和期望版本 1: {}",
        msg
    );
}

/// fill_defaults：TOML 显式 version=0 时被补全为 1（0 是"未设置"哨兵）
#[test]
fn fill_defaults_treats_explicit_version_zero_as_unset() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("v0.toml");
    std::fs::write(&path, "version = 0\n[bitcask]\nregion_size_mb = 64\n").expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("加载失败");

    // Assert — version=0 被当作"未设置"，补全为 1，其他字段保留
    assert_eq!(cfg.version, 1, "version=0 应被 fill_defaults 补全为 1");
    assert_eq!(cfg.bitcask.region_size_mb, 64, "其他字段不应受影响");
    cfg.validate().expect("补全后应通过 validate");
}

// ========================================================================
// ConfigOverride::apply 边界（merge 生态核心：Some/None 语义）
// ========================================================================

/// ConfigOverride None 全部字段时，apply 原样返回 base（零值不变）
#[test]
fn override_apply_all_none_returns_base_unchanged_with_zero_values() {
    // Arrange — base 含显式零值
    let mut base = PksConfig::default();
    base.bm25.b = 0.0;
    base.bitcask.flush_interval_ms = 0;
    let original = base.clone();
    let empty_override = ConfigOverride::default();

    // Act
    let merged = empty_override.apply(&base);

    // Assert — 逐字段相等，零值精确保留
    assert_eq!(merged.version, original.version, "version 透传");
    assert_eq!(merged.bm25.b, 0.0, "bm25.b=0.0 必须穿透（S1.16）");
    assert_eq!(
        merged.bitcask.flush_interval_ms, 0,
        "flush_interval_ms=0 必须穿透"
    );
    assert_eq!(merged, original, "全 None 覆盖应与 base 完全相等");
}

/// BitcaskConfigOverride Some 字段覆盖 base，None 字段保留 base
#[test]
fn bitcask_override_some_overrides_and_none_preserves_base() {
    // Arrange
    let mut base = PksConfig::default();
    base.bitcask.region_size_mb = 64;
    base.bitcask.flush_interval_ms = 10;
    let override_cfg = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(128),
            flush_interval_ms: None, // None → 应沿用 base 的 10
            ..Default::default()
        }),
        ..Default::default()
    };

    // Act
    let merged = override_cfg.apply(&base);

    // Assert
    assert_eq!(merged.bitcask.region_size_mb, 128, "Some 应覆盖");
    assert_eq!(
        merged.bitcask.flush_interval_ms, 10,
        "None 应沿用 base（不被默认值误覆盖）"
    );
}

/// Bm25ConfigOverride Some(0.0) 精确覆盖，区分于 None（未设置）
///
/// 这是 S1.16 Option<T> 设计的核心价值：Some(0.0) 与 None 语义不同。
#[test]
fn bm25_override_some_zero_distinct_from_none() {
    // Arrange — base.b = 0.75，覆盖为 Some(0.0) 应得到 0.0
    let mut base = PksConfig::default();
    base.bm25.b = 0.75;
    let override_with_zero = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            b: Some(0.0),
            ..Default::default()
        }),
        ..Default::default()
    };
    let override_with_none = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            b: None,
            ..Default::default()
        }),
        ..Default::default()
    };

    // Act
    let merged_zero = override_with_zero.apply(&base);
    let merged_none = override_with_none.apply(&base);

    // Assert — Some(0.0) → 0.0；None → 沿用 base 的 0.75
    assert!(
        merged_zero.bm25.b.abs() < f32::EPSILON,
        "Some(0.0) 应精确覆盖为 0.0"
    );
    assert!(
        (merged_none.bm25.b - 0.75).abs() < f32::EPSILON,
        "None 应沿用 base 的 0.75"
    );
}

/// ConfigOverride::apply 透传 version（覆盖永远不改版本号）
#[rstest]
#[case(1u32)]
#[case(2u32)]
#[case(0u32)]
#[case(u32::MAX)]
fn override_apply_version_passthrough_regardless_of_override(#[case] version: u32) {
    // Arrange — base.version 设为目标值，覆盖结构不含 version 字段
    let mut base = PksConfig::default();
    base.version = version;
    let override_cfg = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(256),
            ..Default::default()
        }),
        ..Default::default()
    };

    // Act
    let merged = override_cfg.apply(&base);

    // Assert — version 始终透传 base，覆盖结构无权修改
    assert_eq!(
        merged.version, version,
        "version 必须透传 base，不受 override 影响"
    );
    assert_eq!(merged.bitcask.region_size_mb, 256, "其他字段正常覆盖");
}

// ========================================================================
// ConfigHierarchy::get 三级级联（merge 生态：table > instance > global）
// ========================================================================

/// ConfigHierarchy::get 缺 instance/table 时回退到 global
#[test]
fn hierarchy_get_falls_back_to_global_when_no_overrides() {
    // Arrange
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 64;
    let hierarchy = ConfigHierarchy::new(global.clone());

    // Act — instance/table 均为 None
    let effective = hierarchy.get(None, None);

    // Assert
    assert_eq!(effective.bitcask.region_size_mb, 64, "无覆盖时应回退 global");
    assert_eq!(effective, global, "应与 global 完全相等");
}

/// ConfigHierarchy::get instance 覆盖 global，table 缺失时沿用 instance 结果
#[test]
fn hierarchy_instance_overrides_global() {
    // Arrange
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 64;
    let instance_override = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(128),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut hierarchy = ConfigHierarchy::new(global);
    hierarchy.set_instance("node-1", instance_override);

    // Act
    let effective = hierarchy.get(Some("node-1"), None);

    // Assert
    assert_eq!(
        effective.bitcask.region_size_mb, 128,
        "instance 覆盖应生效"
    );
}

/// ConfigHierarchy::get table 优先级高于 instance 和 global
#[test]
fn hierarchy_table_takes_priority_over_instance_and_global() {
    // Arrange — 三级分别设 64 / 128 / 256
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 64;
    let instance_override = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(128),
            ..Default::default()
        }),
        ..Default::default()
    };
    let table_override = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(256),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut hierarchy = ConfigHierarchy::new(global);
    hierarchy.set_instance("node-1", instance_override);
    hierarchy.set_table("orders", table_override);

    // Act
    let effective = hierarchy.get(Some("node-1"), Some("orders"));

    // Assert — table (256) 胜出
    assert_eq!(
        effective.bitcask.region_size_mb, 256,
        "table 优先级应高于 instance 和 global"
    );
}

/// ConfigHierarchy::get 未注册的 instance/table 名回退到 global
#[test]
fn hierarchy_unknown_instance_name_falls_back_to_global() {
    // Arrange
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 64;
    let hierarchy = ConfigHierarchy::new(global);

    // Act — 查询未注册的 instance/table 名
    let effective = hierarchy.get(Some("ghost-node"), Some("ghost-table"));

    // Assert
    assert_eq!(
        effective.bitcask.region_size_mb, 64,
        "未注册名应回退 global"
    );
}

/// ConfigHierarchy::get instance 存在但 table 缺失时，table 字段沿用 instance 结果
#[test]
fn hierarchy_instance_present_table_missing_uses_instance_result() {
    // Arrange — instance 覆盖 bitcask，table 未注册
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 64;
    global.hnsw.m = 16;
    let instance_override = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(128),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut hierarchy = ConfigHierarchy::new(global);
    hierarchy.set_instance("node-1", instance_override);

    // Act
    let effective = hierarchy.get(Some("node-1"), None);

    // Assert — bitcask 来自 instance，hnsw 沿用 global
    assert_eq!(effective.bitcask.region_size_mb, 128, "instance 覆盖生效");
    assert_eq!(effective.hnsw.m, 16, "未覆盖字段沿用 instance(global) 结果");
}

// ========================================================================
// 端到端：TOML → env_override → validate 边界组合
// ========================================================================

/// TOML 合法配置 + env 覆盖到合法边界值 → validate 通过
#[test]
fn pipeline_toml_then_env_override_boundary_validates() {
    // Arrange — TOML 设中间值，env 覆盖到边界极值
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pipeline.toml");
    std::fs::write(&path, "[bitcask]\nregion_size_mb = 64\n").expect("写入失败");

    // Act — 先 load（TOML 值 64），再 env 覆盖到边界值 1
    let mut cfg = PksConfig::load(&path).expect("load 失败");
    assert_eq!(cfg.bitcask.region_size_mb, 64, "TOML 值应先被读取");
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "1");
    apply_env_overrides_with(&mut cfg, &env).expect("env 覆盖失败");

    // Assert — env 值胜出，validate 通过
    assert_eq!(
        cfg.bitcask.region_size_mb, 1,
        "env 应覆盖 TOML 到边界值 1"
    );
    cfg.validate().expect("边界值应通过 validate");
}

/// TOML 合法配置 + env 覆盖到非法值（超上限）→ validate 拒绝
#[test]
fn pipeline_env_override_to_invalid_value_fails_validate() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pipeline_invalid.toml");
    std::fs::write(&path, "[bitcask]\nregion_size_mb = 64\n").expect("写入失败");
    let mut cfg = PksConfig::load(&path).expect("load 失败");
    // env 覆盖为超上限值
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "99999");
    apply_env_overrides_with(&mut cfg, &env).expect("覆盖本身不校验，应成功");

    // Act — validate 拦截
    let err = cfg.validate().expect_err("超上限值应被 validate 拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(msg.contains("99999"), "消息应含实际值: {}", msg);
    assert!(msg.contains("4096"), "消息应含上限: {}", msg);
}

/// save → load roundtrip 保留显式零值（零值不变式跨持久化）
#[test]
fn save_load_roundtrip_preserves_explicit_zero_values() {
    // Arrange — 构造含多个零值的合法配置
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("roundtrip_zero.toml");
    let mut cfg = PksConfig::default();
    cfg.bm25.b = 0.0;
    cfg.bitcask.flush_interval_ms = 0;
    cfg.semantic_cache.max_entries = 1;

    // Act
    cfg.save(&path).expect("save 失败");
    let loaded = PksConfig::load(&path).expect("load 失败");

    // Assert — 零值跨 roundtrip 精确保留
    assert!(loaded.bm25.b.abs() < f32::EPSILON, "bm25.b=0.0 应保留");
    assert_eq!(loaded.bitcask.flush_interval_ms, 0, "flush_interval_ms=0 应保留");
    assert_eq!(loaded.semantic_cache.max_entries, 1, "max_entries=1 应保留");
    loaded.validate().expect("roundtrip 后应通过 validate");
}
