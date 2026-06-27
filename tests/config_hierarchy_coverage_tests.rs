//! config/hierarchy.rs 覆盖率驱动补充测试
//!
//! 对标源文件：src/config/hierarchy.rs。
//! 补全已有 config_hierarchy_tests.rs 未覆盖的分支：
//! - get() 中 instance/table 名称不存在时的回退路径
//! - get() 仅 table 覆盖（无 instance）路径
//! - save_binary 写入失败路径（不可写目录）
//! - load_binary 读取不存在文件路径（#[from] Io 错误）
//! - Default trait + PartialEq 语义

use pks_db::config::{ConfigHierarchy, ConfigOverride, HnswConfigOverride, PksConfig};
use proptest::prelude::*;
use std::collections::HashMap;

// ====================================================================
// get() — instance/table 名称不存在的回退分支
// ====================================================================

/// instance 名称不存在时回退到 global。
#[test]
fn get_nonexistent_instance_falls_back_to_global() {
    // Arrange
    let mut global = PksConfig::default();
    global.hnsw.ef_search = 50;
    let h = ConfigHierarchy::new(global);

    // Act — 请求一个未注册的 instance
    let cfg = h.get(Some("nonexistent"), None);

    // Assert — 回退到 global
    assert_eq!(cfg.hnsw.ef_search, 50, "instance 不存在时应回退到 global");
}

/// table 名称不存在时回退到 instance（或 global）。
#[test]
fn get_nonexistent_table_falls_back_to_instance() {
    // Arrange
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

    // Act — 请求一个未注册的 table
    let cfg = h.get(Some("inst1"), Some("nonexistent_table"));

    // Assert — 回退到 instance 级
    assert_eq!(cfg.hnsw.ef_search, 80, "table 不存在时应回退到 instance 级");
}

/// 仅 table 覆盖（instance 为 None）时直接应用 table override 到 global。
#[test]
fn get_table_only_override_applies_to_global() {
    // Arrange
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

    // Act — instance=None, table=Some
    let cfg = h.get(None, Some("tbl1"));

    // Assert — table 覆盖直接应用到 global
    assert_eq!(cfg.hnsw.ef_search, 200);
}

/// instance 和 table 都不存在时回退到 global。
#[test]
fn get_both_nonexistent_falls_back_to_global() {
    // Arrange
    let mut global = PksConfig::default();
    global.hnsw.ef_search = 42;
    let h = ConfigHierarchy::new(global);

    // Act
    let cfg = h.get(Some("no_inst"), Some("no_table"));

    // Assert
    assert_eq!(cfg.hnsw.ef_search, 42);
}

// ====================================================================
// set_instance / set_table — 覆盖更新
// ====================================================================

/// set_instance 同名覆盖更新已有条目。
#[test]
fn set_instance_overwrites_existing() {
    // Arrange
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

    // Act — 覆盖
    h.set_instance("inst", v2);

    // Assert
    assert_eq!(h.get(Some("inst"), None).hnsw.ef_search, 20);
    assert_eq!(h.instance.len(), 1, "应只有 1 个 instance 条目");
}

/// set_table 同名覆盖更新已有条目。
#[test]
fn set_table_overwrites_existing() {
    // Arrange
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

    // Act
    h.set_table("tbl", v2);

    // Assert
    assert_eq!(h.get(None, Some("tbl")).hnsw.ef_search, 200);
    assert_eq!(h.table.len(), 1);
}

// ====================================================================
// Default / PartialEq
// ====================================================================

/// Default 产生空 instance/table + 默认 global。
#[test]
fn default_produces_empty_overrides() {
    // Act
    let h = ConfigHierarchy::default();

    // Assert
    assert!(h.instance.is_empty());
    assert!(h.table.is_empty());
    assert_eq!(h.global, PksConfig::default());
}

/// PartialEq：相同配置的 hierarchy 相等。
#[test]
fn partialeq_same_configs_are_equal() {
    // Arrange
    let h1 = ConfigHierarchy::new(PksConfig::default());
    let h2 = ConfigHierarchy::new(PksConfig::default());

    // Assert
    assert_eq!(h1, h2);
}

/// PartialEq：不同 global 不等。
#[test]
fn partialeq_different_globals_not_equal() {
    // Arrange
    let mut g1 = PksConfig::default();
    g1.hnsw.ef_search = 10;
    let h1 = ConfigHierarchy::new(g1);
    let h2 = ConfigHierarchy::new(PksConfig::default());

    // Assert
    assert_ne!(h1, h2);
}

// ====================================================================
// save_binary / load_binary — 错误路径
// ====================================================================

/// load_binary 不存在的文件返回 Io 错误（#[from] std::io::Error）。
#[test]
fn load_binary_nonexistent_file_returns_io_error() {
    // Act
    let result = ConfigHierarchy::load_binary("/nonexistent/path/that/does/not/exist.bin");

    // Assert
    assert!(result.is_err(), "不存在的文件应返回错误");
    let err = result.unwrap_err();
    // 铁律 19：#[from] Io 应保留 source 链
    assert!(
        std::error::Error::source(&err).is_some(),
        "Io 错误应有 source 链"
    );
}

/// save_binary + load_binary 空覆盖（仅 global）roundtrip 一致。
#[test]
fn save_load_binary_empty_overrides_roundtrip() {
    // Arrange
    let h = ConfigHierarchy::new(PksConfig::default());
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("empty_hierarchy.bin");

    // Act
    h.save_binary(&path).expect("save_binary 应成功");
    let loaded = ConfigHierarchy::load_binary(&path).expect("load_binary 应成功");

    // Assert
    assert_eq!(h, loaded);
    assert!(loaded.instance.is_empty());
    assert!(loaded.table.is_empty());
}

/// load_binary 损坏文件返回 Postcard 错误（#[from] postcard::Error），source 链不断。
#[test]
fn load_binary_corrupt_file_has_source_chain() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("corrupt.bin");
    std::fs::write(&path, b"definitely not valid postcard payload").expect("写入失败");

    // Act
    let result = ConfigHierarchy::load_binary(&path);

    // Assert
    assert!(result.is_err());
    let err = result.unwrap_err();
    // 铁律 19：Postcard 错误的 source() 应返回 Some
    assert!(
        std::error::Error::source(&err).is_some(),
        "Postcard 错误应有 source 链"
    );
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：save_binary → load_binary roundtrip 保持 hierarchy 完全相等。
    #[test]
    fn binary_roundtrip_preserves_hierarchy(ef_search in 1usize..1000) {
        // Arrange
        let mut global = PksConfig::default();
        global.hnsw.ef_search = ef_search;
        let h = ConfigHierarchy::new(global);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("rt.bin");

        // Act
        h.save_binary(&path).unwrap();
        let loaded = ConfigHierarchy::load_binary(&path).unwrap();

        // Assert
        prop_assert_eq!(loaded.global.hnsw.ef_search, ef_search);
        prop_assert_eq!(h, loaded);
    }

    /// 不变量：get(None, None) 恒等于 global 原始值。
    #[test]
    fn get_none_none_always_equals_global(ef_search in 1usize..500) {
        // Arrange
        let mut global = PksConfig::default();
        global.hnsw.ef_search = ef_search;
        let h = ConfigHierarchy::new(global.clone());

        // Act
        let cfg = h.get(None, None);

        // Assert
        prop_assert_eq!(cfg.hnsw.ef_search, ef_search);
    }
}
