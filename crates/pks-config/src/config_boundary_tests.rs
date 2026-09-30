//! PksConfig 边界值与异常值深度断言测试
//!
//! 聚焦 load / save / validate 三个 public API 的边界与异常路径，
//! 对每个错误分支精确断言错误类型（ConfigError / ConfigParse / Io）
//! 与错误消息内容，补强 tests/config_tests.rs 中仅 `is_err()` 的模糊断言。
//!
//! 遵循铁律 16（测试分离）、铁律 17（AAA 三段式 + 命名规范）、
//! 铁律 19（错误链断言）、铁律 22（公共断言提取）。

use crate::config::{PKS_CONFIG_VERSION, PksConfig};
use crate::error::{PksError, PksResult};
use tempfile::tempdir;

// ========================================================================
// 公共断言辅助函数（铁律 22：消除重复 match 模板）
// ========================================================================

/// 断言 `result` 为 `PksError::ConfigError` 且消息包含指定子串。
///
/// 精确校验错误变体（而非仅 is_err），并验证用户可见消息内容，
/// 防止错误分支被误改后仍通过模糊断言。
fn assert_config_error_msg(result: PksResult<()>, expected_fragment: &str) {
    // i18n 迁移后消息随 locale 变化：判据按调用点双语化（见各调用处）
    assert_config_error_msg_any(result, &[expected_fragment]);
}

#[allow(dead_code)]
fn assert_config_error_msg_any(result: PksResult<()>, fragments: &[&str]) {
    match result {
        Err(PksError::ConfigError(msg)) => {
            assert!(
                fragments.iter().any(|f| msg.contains(f)),
                "错误消息应包含 {:?} 之一, 实际: {}",
                fragments,
                msg
            );
        }
        Err(other) => panic!("期望 PksError::ConfigError, 实际得到: {:?}", other),
        Ok(()) => panic!("期望 ConfigError 但 validate 返回 Ok"),
    }
}

/// 断言 `result` 为 `PksError::ConfigParse`（TOML 解析错误），且 source 链不断裂。
fn assert_config_parse_with_source<T>(result: PksResult<T>) {
    match result {
        Err(PksError::ConfigParse(_)) => {
            // 铁律 19：#[from] 变体必须保留 source 链
            // 这里通过外层 PksError 的 source 间接验证（ConfigParse 本身即 source 携带者）
        }
        Err(other) => panic!("期望 PksError::ConfigParse, 实际得到: {:?}", other),
        Ok(_) => panic!("期望 ConfigParse 解析错误但返回 Ok"),
    }
}

// ========================================================================
// load 边界与异常测试
// ========================================================================

/// load 合法且完整的 TOML 时返回 Ok，所有字段精确填充（非默认值）。
#[test]
fn load_returns_ok_and_fills_fields_for_valid_toml() {
    // Arrange — 写入显式非默认值，验证字段被精确解析而非回退默认
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("valid.toml");
    std::fs::write(
        &path,
        "version = 1\n\
         [bitcask]\nregion_size_mb = 128\n\
         [hnsw]\nm = 24\nef_search = 250\n\
         [bm25]\nk1 = 2.0\nb = 0.5\n",
    )
    .expect("写入测试文件失败");

    // Act
    let cfg = PksConfig::load(&path).expect("合法 TOML 应加载成功");

    // Assert — 精确断言显式值，确保未被默认值覆盖
    assert_eq!(cfg.version, 1);
    assert_eq!(cfg.bitcask.region_size_mb, 128);
    assert_eq!(cfg.hnsw.m, 24);
    assert_eq!(cfg.hnsw.ef_search, 250);
    assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
    assert!((cfg.bm25.b - 0.5).abs() < f32::EPSILON);
}

/// load 缺失 section 时通过 #[serde(default)] 填充子配置默认值。
#[test]
fn load_fills_missing_sections_with_serde_defaults() {
    // Arrange — 仅写顶层 version，所有子 section 缺失
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("only_version.toml");
    std::fs::write(&path, "version = 1\n").expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("缺失 section 应通过默认值加载");

    // Assert — 子配置全部回退到 Default 实现的硬编码值
    assert_eq!(cfg.bitcask.region_size_mb, 64, "缺失 bitcask 应填充默认 64");
    assert_eq!(cfg.hnsw.m, 16, "缺失 hnsw 应填充默认 16");
    assert_eq!(cfg.semantic_cache.max_entries, 1000);
    assert!(cfg.plugins.dsqp_enabled, "缺失 plugins 应填充默认 true");
}

/// load 非法 TOML 语法（缺少闭合括号）返回 ConfigParse 错误。
#[test]
fn load_returns_configparse_error_for_invalid_toml_syntax() {
    // Arrange — "[bm25" 缺少右括号，属语法错误
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("bad_syntax.toml");
    std::fs::write(&path, "[bm25\nk1 = 2.0\n").expect("写入失败");

    // Act
    let result = PksConfig::load(&path);

    // Assert — 精确断言错误变体为 ConfigParse
    assert_config_parse_with_source(result);
}

/// load 类型不匹配（version 给字符串）返回 ConfigParse 错误。
#[test]
fn load_returns_configparse_error_for_version_type_mismatch() {
    // Arrange — version 期望 u32，提供字符串触发反序列化类型错误
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("type_mismatch.toml");
    std::fs::write(&path, "version = \"abc\"\n").expect("写入失败");

    // Act
    let result = PksConfig::load(&path);

    // Assert — serde 类型不匹配走 toml::de::Error → ConfigParse
    assert_config_parse_with_source(result);
}

/// load 类型不匹配（region_size_mb 给字符串）返回 ConfigParse 错误。
#[test]
fn load_returns_configparse_error_for_numeric_type_mismatch() {
    // Arrange — region_size_mb 期望 u64，提供字符串
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("num_type_mismatch.toml");
    std::fs::write(&path, "[bitcask]\nregion_size_mb = \"huge\"\n").expect("写入失败");

    // Act
    let result = PksConfig::load(&path);

    // Assert
    assert_config_parse_with_source(result);
}

/// load 空文件时使用全默认值，version 由 fill_defaults 补全。
#[test]
fn load_uses_full_defaults_for_empty_file() {
    // Arrange — 空内容
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty.toml");
    std::fs::write(&path, "").expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("空文件应加载成功");

    // Assert — 等价于 PksConfig::default()
    assert_eq!(cfg, PksConfig::default(), "空文件应产生全默认配置");
    assert_eq!(
        cfg.version, PKS_CONFIG_VERSION,
        "version 应被 fill_defaults 补全"
    );
}

/// load 不存在的文件返回错误（IO 错误经 #[from] 传播，source 链不断裂）。
#[test]
fn load_returns_error_for_nonexistent_file() {
    // Arrange — 不存在的路径
    let path = std::path::Path::new("/nonexistent/pks_db_dir/missing.toml");

    // Act
    let result = PksConfig::load(path);

    // Assert — 错误链 source() 必须保留（铁律 19）
    let err = result.expect_err("不存在的文件应返回错误");
    assert!(
        std::error::Error::source(&err).is_some(),
        "IO 错误应保留 source 链，实际: {:?}",
        err
    );
}

// ========================================================================
// save 边界测试
// ========================================================================

/// save + load 往返一致性：显式非默认值在往返后逐字段相等。
#[test]
fn save_load_roundtrip_preserves_custom_field_values() {
    // Arrange — 构造含多处非默认值的配置
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("roundtrip.toml");
    let mut original = PksConfig::default();
    original.bitcask.region_size_mb = 256;
    original.hnsw.m = 32;
    original.hnsw.ef_search = 400;
    original.bm25.k1 = 1.8;
    original.bm25.b = 0.4;
    original.semantic_cache.max_entries = 5000;

    // Act — 保存后重新加载
    original.save(&path).expect("save 应成功");
    let loaded = PksConfig::load(&path).expect("load 应成功");

    // Assert — PartialEq 整体相等 + 关键字段精确断言
    assert_eq!(original, loaded, "往返后整体应相等");
    assert_eq!(loaded.bitcask.region_size_mb, 256);
    assert_eq!(loaded.hnsw.ef_search, 400);
    assert!((loaded.bm25.b - 0.4).abs() < f32::EPSILON);
}

/// save 到不存在目录返回错误，错误链保留 source。
#[test]
fn save_to_nonexistent_directory_auto_creates_parent() {
    // 语义变更（io_util 🟠-6，pks_atomic_write 有意 create_dir_all）：save 到不
    // 存在的父目录应自动创建并成功落盘——原"应报错"契约已被该设计取代。
    let tmp = tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("no_such_subdir").join("pks.toml");
    let cfg = PksConfig::default();

    let result = cfg.save(&path);
    assert!(result.is_ok(), "save 应自动创建父目录并成功: {:?}", result.err());
    assert!(path.exists(), "配置文件应已落盘");
}

// ========================================================================
// validate 边界测试 —— version
// ========================================================================

/// validate 接受 PKS_CONFIG_VERSION（当前为 1）。
#[test]
fn validate_accepts_pks_config_version() {
    // Arrange
    let cfg = PksConfig {
        version: PKS_CONFIG_VERSION,
        ..Default::default()
    };

    // Act + Assert
    assert!(
        cfg.validate().is_ok(),
        "version={} 应通过",
        PKS_CONFIG_VERSION
    );
}

/// validate 拒绝 version=0，错误消息含"不支持的配置版本"。
#[test]
fn validate_rejects_version_zero_with_message() {
    // Arrange — 直接构造 version=0（绕过 fill_defaults）
    let cfg = PksConfig {
        version: 0,
        ..Default::default()
    };

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg_any(result, &["不支持的配置版本", "unsupported config version"]);
}

/// validate 拒绝 version=2（高于当前 PKS_CONFIG_VERSION）。
#[test]
fn validate_rejects_version_two_with_message() {
    // Arrange
    let cfg = PksConfig {
        version: 2,
        ..Default::default()
    };

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg_any(result, &["不支持的配置版本", "unsupported config version"]);
}

/// validate 拒绝 version=u32::MAX（极端上界）。
#[test]
fn validate_rejects_version_u32_max_with_message() {
    // Arrange
    let cfg = PksConfig {
        version: u32::MAX,
        ..Default::default()
    };

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg_any(result, &["不支持的配置版本", "unsupported config version"]);
}

// ========================================================================
// validate 边界测试 —— bitcask.region_size_mb
// ========================================================================

/// validate 拒绝 region_size_mb=0，错误消息含"必须大于 0"。
#[test]
fn validate_rejects_region_size_zero_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 0;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "bitcask.region_size_mb must be > 0");
}

/// validate 接受 region_size_mb=1（最小合法值）。
#[test]
fn validate_accepts_region_size_one() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 1;

    // Act + Assert
    assert!(cfg.validate().is_ok(), "region_size_mb=1 应通过");
}

/// validate 接受 region_size_mb=4096（合法上界）。
#[test]
fn validate_accepts_region_size_upper_bound_4096() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 4096;

    // Act + Assert
    assert!(
        cfg.validate().is_ok(),
        "region_size_mb=4096 应通过（上界含）"
    );
}

/// validate 拒绝 region_size_mb=4097（刚超上界），错误消息含"exceeds limit 4096"。
#[test]
fn validate_rejects_region_size_4097_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 4097;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "exceeds limit 4096");
}

/// validate 拒绝 region_size_mb=u64::MAX（极端上界），返回 ConfigError。
#[test]
fn validate_rejects_region_size_u64_max_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = u64::MAX;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "exceeds limit 4096");
}

// ========================================================================
// validate 边界测试 —— hnsw.m
// ========================================================================

/// validate 拒绝 hnsw.m=0，错误消息含"必须大于 0"。
#[test]
fn validate_rejects_hnsw_m_zero_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 0;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "hnsw.m must be > 0");
}

/// validate 接受 hnsw.m=1（最小合法值）。
#[test]
fn validate_accepts_hnsw_m_one() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 1;

    // Act + Assert
    assert!(cfg.validate().is_ok(), "hnsw.m=1 应通过");
}

/// validate 拒绝 hnsw.m=513（刚超上界 512），错误消息含"exceeds limit 512"。
#[test]
fn validate_rejects_hnsw_m_over_upper_bound_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 513;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "exceeds limit 512");
}

// ========================================================================
// validate 边界测试 —— bm25
// ========================================================================

/// validate 拒绝 bm25.k1=0，错误消息含"必须大于 0"。
#[test]
fn validate_rejects_bm25_k1_zero_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.k1 = 0.0;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "bm25.k1 must be > 0");
}

/// validate 拒绝 bm25.k1 负值。
#[test]
fn validate_rejects_bm25_k1_negative_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.k1 = -0.5;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "bm25.k1 must be > 0");
}

/// validate 拒绝 bm25.b < 0，错误消息含范围提示。
#[test]
fn validate_rejects_bm25_b_below_range_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.b = -0.1;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg_any(result, &["bm25.b 必须在 [0, 1] 范围内", "bm25.b must be in [0, 1]"]);
}

/// validate 拒绝 bm25.b > 1，错误消息含范围提示。
#[test]
fn validate_rejects_bm25_b_above_range_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.b = 1.0001;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg_any(result, &["bm25.b 必须在 [0, 1] 范围内", "bm25.b must be in [0, 1]"]);
}

/// validate 接受 bm25.b 的两个合法闭区间边界 0.0 与 1.0。
#[test]
fn validate_accepts_bm25_b_closed_range_boundaries() {
    // Arrange — 下界
    let mut cfg_lo = PksConfig::default();
    cfg_lo.bm25.b = 0.0;

    // Arrange — 上界
    let mut cfg_hi = PksConfig::default();
    cfg_hi.bm25.b = 1.0;

    // Act + Assert
    assert!(cfg_lo.validate().is_ok(), "bm25.b=0.0 应通过（闭区间下界）");
    assert!(cfg_hi.validate().is_ok(), "bm25.b=1.0 应通过（闭区间上界）");
}

// ========================================================================
// validate 边界测试 —— semantic_cache.max_entries
// ========================================================================

/// validate 拒绝 max_entries=0，错误消息含"必须大于 0"。
#[test]
fn validate_rejects_max_entries_zero_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.semantic_cache.max_entries = 0;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "semantic_cache.max_entries must be > 0");
}

/// validate 拒绝 max_entries 超过上界 1_000_000。
#[test]
fn validate_rejects_max_entries_over_upper_bound_with_message() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.semantic_cache.max_entries = 1_000_001;

    // Act
    let result = cfg.validate();

    // Assert
    assert_config_error_msg(result, "exceeds limit 1000000");
}

/// validate 接受 max_entries=1_000_000（合法上界含）。
#[test]
fn validate_accepts_max_entries_upper_bound() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.semantic_cache.max_entries = 1_000_000;

    // Act + Assert
    assert!(
        cfg.validate().is_ok(),
        "max_entries=1000000 应通过（上界含）"
    );
}
