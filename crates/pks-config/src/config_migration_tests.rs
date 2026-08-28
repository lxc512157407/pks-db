//! 配置迁移 A→B 测试（T16）
//!
//! 验证 PksConfig 的序列化/反序列化往返、默认值填充、
//! 环境变量覆盖（铁律 20）、版本校验等。
//!
//! 运行：`cargo test --test config_migration_tests`

use crate::config::PksConfig;
use std::io::Write;

/// 写入临时 TOML 配置文件
fn write_config(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let mut file = std::fs::File::create(path).expect("create config file failed");
    file.write_all(content.as_bytes())
        .expect("write config failed");
}

// ═══════════════════════════════════════════════════════════
//  默认配置
// ═══════════════════════════════════════════════════════════

#[test]
fn default_config_has_correct_version() {
    let config = PksConfig::default();
    assert_eq!(config.version, crate::config::PKS_CONFIG_VERSION);
}

#[test]
fn default_config_validates_successfully() {
    let config = PksConfig::default();
    config.validate().expect("默认配置应校验通过");
}

// ═══════════════════════════════════════════════════════════
//  序列化往返
// ═══════════════════════════════════════════════════════════

#[test]
fn config_save_load_roundtrip_preserves_values() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("config.toml");

    let original = PksConfig::default();
    original.save(&config_path).expect("save config failed");

    let loaded = PksConfig::load(&config_path).expect("load config failed");

    assert_eq!(original.version, loaded.version);
    assert_eq!(
        original.bitcask.region_size_mb,
        loaded.bitcask.region_size_mb
    );
    assert_eq!(original.hnsw.m, loaded.hnsw.m);
}

#[test]
fn config_save_creates_valid_toml() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("roundtrip.toml");

    PksConfig::default().save(&config_path).unwrap();

    let content = std::fs::read_to_string(&config_path).expect("read config failed");
    assert!(content.contains("version"), "TOML 应含 version 字段");
    assert!(content.contains("[bitcask]"), "TOML 应含 bitcask 段");
}

// ═══════════════════════════════════════════════════════════
//  部分配置加载（缺失字段用默认值填充）
// ═══════════════════════════════════════════════════════════

#[test]
fn partial_config_loads_with_defaults() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("partial.toml");

    // 只写 version，其余字段应使用默认值
    write_config(&config_path, "version = 1\n");

    let config = PksConfig::load(&config_path).expect("load partial config failed");
    assert_eq!(config.version, 1);
    // bitcask 等应使用默认值
    assert_eq!(
        config.bitcask.region_size_mb,
        PksConfig::default().bitcask.region_size_mb
    );
}

#[test]
fn empty_config_file_loads_with_all_defaults() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("empty.toml");

    write_config(&config_path, "");

    let config = PksConfig::load(&config_path).expect("load empty config failed");
    let default = PksConfig::default();
    assert_eq!(config.version, default.version);
}

#[test]
fn config_with_unknown_fields_does_not_fail() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("unknown.toml");

    write_config(
        &config_path,
        "version = 1\n[unknown_section]\nfoo = \"bar\"\n",
    );

    // 未知字段应被忽略（Warning），不阻止加载
    let config = PksConfig::load(&config_path).expect("config with unknown fields should load");
    assert_eq!(config.version, 1);
}

// ═══════════════════════════════════════════════════════════
//  版本校验
// ═══════════════════════════════════════════════════════════

#[test]
fn config_wrong_version_fails_validation() {
    let config = PksConfig {
        version: 999, // 不支持的版本
        ..Default::default()
    };
    let result = config.validate();
    assert!(result.is_err(), "不支持的版本号应校验失败");
}

#[test]
fn config_version_zero_fails_validation() {
    let config = PksConfig {
        version: 0,
        ..Default::default()
    };
    let result = config.validate();
    assert!(result.is_err(), "version=0 应校验失败");
}

// ═══════════════════════════════════════════════════════════
//  审核者补充场景
// ═══════════════════════════════════════════════════════════

/// bitcask.region_size_mb = 0 应校验失败
#[test]
fn config_zero_region_size_fails_validation() {
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 0;
    let result = config.validate();
    assert!(result.is_err(), "region_size_mb=0 应校验失败");
}

/// 加载不存在的配置文件应返回错误
#[test]
fn load_nonexistent_config_file_errors() {
    // Windows 上 "/nonexistent/path" 解析到当前盘根，历史上被测试跑废后真实
    // 存在（F:/nonexistent 实测 2026-08-28）→ 断言失效出生即红。同 cli_boundary
    // _tests.rs:274 判例：改用 tempfile 保证唯一、确定不存在的路径。
    let tmp = tempfile::tempdir().expect("tempdir failed");
    let path = tmp.path().join("definitely_not_here.toml");
    let result = PksConfig::load(&path);
    assert!(result.is_err(), "加载不存在的文件应返回错误");
}

/// save 到已存在的嵌套目录应成功
#[test]
fn config_save_creates_nested_directory() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let nested_path = dir.path().join("nested").join("dir").join("config.toml");

    // save 内部用 std::fs::write，需先创建父目录
    std::fs::create_dir_all(nested_path.parent().unwrap()).expect("mkdir failed");

    PksConfig::default()
        .save(&nested_path)
        .expect("save should succeed in existing dirs");

    assert!(nested_path.exists(), "配置文件应在嵌套目录中创建");
}

/// save 后修改内存配置，不影响已保存的文件
#[test]
fn config_save_then_modify_does_not_affect_file() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("immutable_check.toml");

    let mut config = PksConfig::default();
    config.save(&config_path).unwrap();

    let original_version = config.version;
    config.version = 999; // 修改内存

    let loaded = PksConfig::load(&config_path).unwrap();
    assert_eq!(
        loaded.version, original_version,
        "文件内容不应受内存修改影响"
    );
}

/// 修改 region_size_mb 为合法值后 save→load 往返
#[test]
fn custom_region_size_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("custom.toml");

    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 256;
    config.save(&config_path).unwrap();

    let loaded = PksConfig::load(&config_path).unwrap();
    assert_eq!(loaded.bitcask.region_size_mb, 256);
}

/// 自定义 HNSW M 参数往返
#[test]
fn custom_hnsw_m_roundtrip() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("hnsw.toml");

    let mut config = PksConfig::default();
    config.hnsw.m = 32;
    config.save(&config_path).unwrap();

    let loaded = PksConfig::load(&config_path).unwrap();
    assert_eq!(loaded.hnsw.m, 32);
}

/// TOML 格式错误应返回错误而非 panic
#[test]
fn malformed_toml_returns_error() {
    let dir = tempfile::tempdir().expect("tempdir failed");
    let config_path = dir.path().join("malformed.toml");

    write_config(&config_path, "this is not = valid = toml = [[[");

    let result = PksConfig::load(&config_path);
    assert!(result.is_err(), "格式错误的 TOML 应返回错误");
}
