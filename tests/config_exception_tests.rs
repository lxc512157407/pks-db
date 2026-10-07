//! 配置异常值/错误路径测试（铁律 29 阶段 2，步骤 G）
//!
//! 聚焦 TOML 解析错误、类型不匹配、环境变量非法值的错误路径覆盖。
//! 每条 Err 分支都有对应测试，断言错误类型 + 关键消息（铁律 19）。
//! 边界合法值见 `config_boundary_tests.rs`。
//!
//! 覆盖源文件：src/config/mod.rs、src/config/env_override.rs

#![allow(clippy::cognitive_complexity)]

use pks_db::config::PksConfig;
use pks_db::config::env_override::{EnvReader, apply_env_overrides_with};
use pks_db::error::PksError;
use rstest::rstest;
use std::collections::HashMap;

/// 测试用 Mock 环境变量读取器（隔离全局状态，并行安全）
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
// TOML 类型不匹配错误（serde 反序列化失败 → ConfigParse）
// ========================================================================

/// TOML 类型不匹配返回 ConfigParse 错误，source 链完整（参数化）
#[rstest]
#[case::string_to_int("[bitcask]\nregion_size_mb = \"big\"\n")]
#[case::float_to_uint("version = 1.5\n")]
#[case::string_to_uint("version = \"one\"\n")]
#[case::neg_to_u64("[bitcask]\nregion_size_mb = -1\n")]
#[case::int_to_bool("[security]\nkey_zeroize = 123\n")]
#[case::array_to_scalar("[bm25]\nk1 = [1.0, 2.0]\n")]
#[case::string_to_float("[bm25]\nk1 = \"fast\"\n")]
#[case::int_to_float_marker("[bm25]\nb = true\n")]
fn load_type_mismatch_returns_parse_error(#[case] toml_content: &str) {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("type_mismatch.toml");
    std::fs::write(&path, toml_content).expect("写入测试文件失败");

    // Act
    let result = PksConfig::load(&path);

    // Assert
    let err = result.expect_err("类型不匹配应返回错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("config parse error"),
        "类型不匹配应返回 ConfigParse（Display=配置解析错误），实际: {}",
        msg
    );
    // 铁律 19：错误链 source 必须保留底层 toml 错误
    assert!(
        std::error::Error::source(&err).is_some(),
        "ConfigParse 的 source() 应返回底层 toml 错误，错误链不应断裂"
    );
}

// ========================================================================
// TOML 语法错误（括号/引号/重复键/非法赋值）
// ========================================================================

/// TOML 语法错误返回 ConfigParse（参数化）
#[rstest]
#[case::unclosed_bracket("[bitcask\nregion_size_mb = 64\n")]
#[case::unclosed_string("[security]\ntls_min_version = \"unterminated\n")]
#[case::dup_key("[bm25]\nk1 = 1.0\nk1 = 2.0\n")]
#[case::invalid_assign("[bm25]\nk1 == 1.0\n")]
#[case::bare_value("[security]\ntls_min_version = abc\n")]
fn load_syntax_error_returns_parse_error(#[case] toml_content: &str) {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("syntax_err.toml");
    std::fs::write(&path, toml_content).expect("写入测试文件失败");

    // Act
    let result = PksConfig::load(&path);

    // Assert
    let err = result.expect_err("语法错误应返回错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("config parse error"),
        "TOML 语法错误应返回 ConfigParse，实际: {}",
        msg
    );
    assert!(
        std::error::Error::source(&err).is_some(),
        "语法错误应保留底层 toml source 链"
    );
}

// ========================================================================
// load 错误路径：文件不存在 / 路径指向目录
// ========================================================================

/// load 不存在的文件返回 IO 错误，source 链完整
#[test]
fn load_nonexistent_file_returns_io_error_with_source() {
    // Arrange
    let path = "/nonexistent/pks-db-path/that/does/not/exist.toml";

    // Act
    let result = PksConfig::load(path);

    // Assert
    let err = result.expect_err("不存在的文件应返回错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("IO error"),
        "不存在文件应返回 IO 错误，实际: {}",
        msg
    );
    assert!(
        std::error::Error::source(&err).is_some(),
        "IO 错误应保留 source 链"
    );
}

/// load 路径指向目录返回 IO 错误
#[test]
fn load_directory_path_returns_io_error() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    // tmp.path() 本身是目录，read_to_string 会失败

    // Act
    let result = PksConfig::load(tmp.path());

    // Assert
    let err = result.expect_err("指向目录的路径应返回 IO 错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("IO error"),
        "目录路径应返回 IO 错误，实际: {}",
        msg
    );
}

// ========================================================================
// validate 错误路径：每条 Err 分支精确消息断言
// ========================================================================

/// validate region_size_mb=0 错误消息包含字段名
#[test]
fn validate_region_size_zero_message_contains_field() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 0;

    // Act
    let err = cfg.validate().expect_err("region_size_mb=0 应被拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("region_size_mb"),
        "错误消息应包含字段名 region_size_mb: {}",
        msg
    );
    assert!(
        matches!(err, PksError::ConfigError(_)),
        "应为 ConfigError 变体"
    );
}

/// validate hnsw.m=0 错误消息包含字段名
#[test]
fn validate_hnsw_m_zero_message_contains_field() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 0;

    // Act
    let err = cfg.validate().expect_err("hnsw.m=0 应被拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("hnsw.m"),
        "错误消息应包含字段名 hnsw.m: {}",
        msg
    );
}

/// validate bm25.k1<=0 错误消息包含字段名
#[test]
fn validate_bm25_k1_non_positive_message_contains_field() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.k1 = 0.0;

    // Act
    let err = cfg.validate().expect_err("bm25.k1=0 应被拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(msg.contains("k1"), "错误消息应包含字段名 k1: {}", msg);
}

/// validate bm25.b 越界错误消息包含范围说明
#[test]
fn validate_bm25_b_out_of_range_message_contains_range() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.bm25.b = 2.0;

    // Act
    let err = cfg.validate().expect_err("bm25.b=2.0 应被拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("bm25.b"),
        "错误消息应包含字段名 bm25.b: {}",
        msg
    );
    assert!(
        msg.contains("0") && msg.contains("1"),
        "错误消息应包含范围 [0, 1]: {}",
        msg
    );
}

/// validate max_entries=0 错误消息包含字段名
#[test]
fn validate_max_entries_zero_message_contains_field() {
    // Arrange
    let mut cfg = PksConfig::default();
    cfg.semantic_cache.max_entries = 0;

    // Act
    let err = cfg.validate().expect_err("max_entries=0 应被拒绝");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("max_entries"),
        "错误消息应包含字段名 max_entries: {}",
        msg
    );
}

// ========================================================================
// 环境变量非法值（铁律 20：不静默回退，返回 ConfigError）
// ========================================================================

/// 数值类环境变量非法值返回 ConfigError，消息含字段名与原值（参数化）
#[rstest]
#[case::empty_int("PKS_BITCASK_REGION_SIZE_MB", "")]
#[case::non_numeric_int("PKS_BITCASK_REGION_SIZE_MB", "abc")]
#[case::float_for_usize("PKS_HNSW_M", "1.5")]
#[case::neg_usize("PKS_HNSW_M", "-1")]
#[case::non_float("PKS_BM25_K1", "not_a_number")]
#[case::non_bool("PKS_PLUGIN_DSQP_ENABLED", "yes")]
#[case::bool_one("PKS_PLUGIN_DSQP_ENABLED", "1")]
#[case::empty_flush("PKS_BITCASK_FLUSH_INTERVAL_MS", " ")]
fn env_invalid_value_returns_config_error(#[case] key: &str, #[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set(key, val);

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    let err = result.expect_err("非法环境变量值应返回错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("config error"),
        "应为 ConfigError（Display=配置错误），实际: {}",
        msg
    );
    assert!(
        msg.contains(key),
        "错误消息应包含环境变量名 {}: {}",
        key,
        msg
    );
}

/// u64 负值环境变量返回错误（铁律 20：不静默回退）
#[test]
fn env_u64_negative_value_returns_error() {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", "-5");

    // Act
    let result = apply_env_overrides_with(&mut cfg, &env);

    // Assert
    let err = result.expect_err("u64 负值应返回错误");
    let msg = format!("{}", err);
    assert!(
        msg.contains("PKS_BITCASK_REGION_SIZE_MB"),
        "错误消息应包含变量名: {}",
        msg
    );
    assert!(msg.contains("-5"), "错误消息应包含非法原值: {}", msg);
}

// ========================================================================
// 环境变量枚举非法值（metric / variant 手动 match）
// ========================================================================

/// PKS_HNSW_METRIC 非法值返回错误，消息含可选项
#[rstest]
#[case::empty("")]
#[case::unknown("manhattan")]
#[case::typo("cosin")]
fn env_hnsw_metric_invalid_returns_error(#[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_HNSW_METRIC", val);

    // Act
    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("非法 metric 应返回错误");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("PKS_HNSW_METRIC"),
        "错误消息应包含变量名: {}",
        msg
    );
    assert!(
        msg.contains("cosine"),
        "错误消息应提示合法选项 cosine: {}",
        msg
    );
}

/// PKS_BM25_VARIANT 非法值返回错误，消息含可选项
#[rstest]
#[case::empty("")]
#[case::unknown("bm25turbo")]
#[case::typo("clasik")]
fn env_bm25_variant_invalid_returns_error(#[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_BM25_VARIANT", val);

    // Act
    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("非法 variant 应返回错误");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("PKS_BM25_VARIANT"),
        "错误消息应包含变量名: {}",
        msg
    );
    assert!(
        msg.contains("classic"),
        "错误消息应提示合法选项 classic: {}",
        msg
    );
}

// ========================================================================
// actuate_whitelist 非法字符（B75 校验逻辑，🟠-5 放宽后更新）
// ========================================================================

/// actuate_whitelist 含 shell 危险字符/空白返回错误（参数化）。
/// 🟠-5（审计批次 03）调整：原测试将 `/` 和 `@` 判为非法，但它们是合法的
/// 模块命名分隔符（`api/v1`、`notify@prod`），已放宽允许。此处仅保留真正
/// 危险的字符——分号（shell 命令拼接）和空格（标识符中无意义）。
#[rstest]
#[case::semicolon("admin;rm")]
#[case::space_in_token("ad min")]
#[case::pipe("admin|cat")]
#[case::dollar("admin$var")]
fn env_actuate_whitelist_invalid_char_returns_error(#[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_SECURITY_ACTUATE_WHITELIST", val);

    // Act
    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("含非法字符的白名单应返回错误");

    // Assert
    let msg = format!("{}", err);
    assert!(
        msg.contains("actuate_whitelist"),
        "错误消息应包含字段名 actuate_whitelist: {}",
        msg
    );
    assert!(msg.contains("非法元素"), "错误消息应说明非法元素: {}", msg);
}

/// actuate_whitelist 合法字符组合通过（字母/数字/下划线/连字符/点号/逗号）
#[rstest]
#[case::simple("admin")]
#[case::comma_list("admin,monitor")]
#[case::with_dash("read-only")]
#[case::with_dot("v1.2.3")]
#[case::with_underscore("user_group")]
#[case::alphanumeric("node123")]
#[case::trailing_comma("admin,")]
fn env_actuate_whitelist_valid_chars_accepted(#[case] val: &str) {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_SECURITY_ACTUATE_WHITELIST", val);

    // Act
    apply_env_overrides_with(&mut cfg, &env).expect("合法字符应通过");

    // Assert
    assert_eq!(
        cfg.security.actuate_whitelist, val,
        "合法白名单值应被精确写入"
    );
}

// ========================================================================
// 错误链完整性（铁律 19）
// ========================================================================

/// 环境变量解析错误的 source 链应存在（ConfigError 无 source，但 Display 完整）
#[test]
fn env_parse_error_display_contains_full_context() {
    // Arrange
    let mut cfg = PksConfig::default();
    let env = MockEnv::new().set("PKS_HNSW_EF_SEARCH", "not_a_number");

    // Act
    let err = apply_env_overrides_with(&mut cfg, &env).expect_err("非数字 ef_search 应返回错误");

    // Assert — ConfigError 是叶子错误，source 为 None，但 Display 完整
    let msg = format!("{}", err);
    assert!(
        msg.contains("PKS_HNSW_EF_SEARCH"),
        "Display 应包含变量名: {}",
        msg
    );
    assert!(
        msg.contains("not_a_number"),
        "Display 应包含非法原值: {}",
        msg
    );
    // 契约对齐：错误文案统一英文（"parse failed"），与全库错误串风格一致
    assert!(
        msg.contains("parse failed"),
        "Display 应说明解析失败: {}",
        msg
    );
}

/// TOML 解析错误的 Debug 输出比 Display 更详细（铁律 19 分离）
#[test]
fn config_parse_debug_more_verbose_than_display() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("debug_test.toml");
    std::fs::write(&path, "[bitcask\n").expect("写入失败");

    // Act
    let err = PksConfig::load(&path).expect_err("语法错误应返回错误");

    // Assert — Display 用户友好（短），Debug 完整链路（长）
    let display = format!("{}", err);
    let debug = format!("{:?}", err);
    assert!(
        debug.len() >= display.len(),
        "Debug 输出应不少于 Display：Display={} 字节, Debug={} 字节",
        display.len(),
        debug.len()
    );
    assert!(
        display.contains("config parse error"),
        "Display 应用户友好: {}",
        display
    );
}
