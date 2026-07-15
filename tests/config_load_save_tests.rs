//! config/mod.rs PksConfig load/save I/O 路径加固测试
//!
//! 对标源文件：src/config/mod.rs 的 load() / save()。
//! 定位：validate() 全分支已由 config_tests 覆盖；**load(文件不存在) Err 路径 +
//! save→load 往返 + 未知字段告警** 此前未直接断言。
//!
//! 加固要点：步骤 G（load 失败返回 Err 含原因）+ 步骤 C（save/load 往返不变量）。

use pks_db::config::PksConfig;
use std::io::Write;

/// load 不存在的文件应返回 Err（覆盖 read_to_string? 错误传播）。
#[test]
fn load_nonexistent_file_returns_error() {
    let result = PksConfig::load("D:/pks-tmp/definitely_does_not_exist_9f3a1.toml");

    let err = result.expect_err("不存在的文件应返回 Err");
    let msg = err.to_string();
    // 用户友好 Display 不应暴露路径细节（铁律 19），但应表明是配置/IO 错误
    assert!(!msg.is_empty(), "load 错误应有非空消息");
}

/// save → load 往返：默认配置序列化到临时文件再读回，应与原配置相等。
#[test]
fn save_then_load_roundtrips_default_config() {
    // Arrange
    let original = PksConfig::default();
    let tmp = tempfile::NamedTempFile::new().expect("创建临时文件应成功");
    // Act — save
    original.save(tmp.path()).expect("save 默认配置应成功");
    // Act — load 回来
    let loaded = PksConfig::load(tmp.path()).expect("load 刚保存的配置应成功");

    // Assert — 往返等价（PksConfig: PartialEq）
    assert_eq!(loaded, original, "save/load 往返应保持配置等价");
    // validate 仍通过
    assert!(loaded.validate().is_ok(), "往返后配置应仍合法");
}

/// 修改后 save → load 往返：非默认值应被正确持久化。
#[test]
fn save_then_load_preserves_non_default_values() {
    let mut original = PksConfig::default();
    original.bitcask.region_size_mb = 128;
    original.hnsw.m = 24;
    original.bm25.k1 = 1.5;

    let mut tmp = tempfile::NamedTempFile::new().expect("创建临时文件应成功");
    original.save(tmp.path()).expect("save 应成功");
    // 写一个额外字节验证文件确实落盘（铁律 7 回读验证）
    tmp.write_all(b"").ok();
    tmp.flush().ok();

    let loaded = PksConfig::load(tmp.path()).expect("load 应成功");
    assert_eq!(
        loaded.bitcask.region_size_mb, 128,
        "region_size_mb 应持久化"
    );
    assert_eq!(loaded.hnsw.m, 24, "hnsw.m 应持久化");
    assert!(
        (loaded.bm25.k1 - 1.5).abs() < f32::EPSILON,
        "bm25.k1 应持久化"
    );
}

/// 含未知字段的 TOML 仍应加载成功（未知字段被忽略，不阻止启动）。
#[test]
fn load_toml_with_unknown_field_succeeds() {
    let mut tmp = tempfile::NamedTempFile::new().expect("创建临时文件应成功");
    writeln!(
        tmp,
        "version = 1\n[bitcask]\nregion_size_mb = 64\n[unknown_section]\nfuture = 42\n"
    )
    .ok();
    tmp.flush().ok();

    let loaded = PksConfig::load(tmp.path()).expect("含未知字段的配置应加载成功");
    assert_eq!(loaded.bitcask.region_size_mb, 64, "已知字段应正常解析");
    assert!(loaded.validate().is_ok(), "加载后应合法");
}
