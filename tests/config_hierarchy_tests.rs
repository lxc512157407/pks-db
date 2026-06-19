//! ConfigHierarchy 单元测试（S1.28 迁移自 src/config/hierarchy.rs）
use std::collections::HashMap;

use pks_db::config::{
    Bm25ConfigOverride, ConfigHierarchy, ConfigOverride, HnswConfigOverride, PksConfig,
};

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

/// 构造含三级 + 显式零值的 hierarchy（往返测试复用）
fn make_hierarchy_with_zero_value() -> ConfigHierarchy {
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
    let mut h = ConfigHierarchy::new(global);
    h.set_instance("inst1", instance);
    h.set_table("tbl1", table);
    h
}

/// bincode 落盘往返：三级结构完整 + 显式零值保留
#[test]
fn config_hierarchy_bincode_roundtrip_preserves_three_levels() {
    let original = make_hierarchy_with_zero_value();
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

/// 损坏的二进制文件应被 load_binary 拒绝，且 source() 保留 bincode 错误链（铁律 19）
#[test]
fn config_hierarchy_load_binary_rejects_corrupt_file() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("corrupt.bin");
    std::fs::write(&path, b"not a valid bincode payload").expect("写入失败");
    let result = ConfigHierarchy::load_binary(&path);
    assert!(result.is_err(), "损坏文件应被拒绝");

    // 铁律 19 验收：Bincode 的 source() 必须返回底层 bincode::Error
    let err = result.unwrap_err();
    let source = std::error::Error::source(&err);
    assert!(
        source.is_some(),
        "Bincode 的 source() 必须返回底层错误，错误链不应断裂"
    );
}
