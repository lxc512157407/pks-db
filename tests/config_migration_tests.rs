use pks_db::config::PksConfig;
use pks_db::PksDb;
use std::path::Path;

/// 端到端迁移测试：A 机导出配置 → B 机导入 → 参数生效
#[test]
fn config_export_import_across_machines() {
    // A 机：创建自定义配置并导出
    let machine_a = tempfile::tempdir().unwrap();
    let export_path = machine_a.path().join("pks-export.toml");

    let mut a_config = PksConfig::default();
    a_config.bitcask.region_size_mb = 32;
    a_config.bitcask.gc_threshold_regions = 2;
    a_config.bitcask.flush_interval_ms = 50;
    a_config.hnsw.m = 8;
    a_config.hnsw.ef_search = 64;
    a_config.bm25.k1 = 1.8;
    a_config.semantic_cache.max_entries = 500;
    a_config.validate().unwrap();
    a_config.save(&export_path).unwrap();

    // B 机：从 A 机导出的 TOML 加载配置
    let machine_b = tempfile::tempdir().unwrap();
    let imported = PksConfig::load(&export_path).unwrap();
    assert_eq!(imported.bitcask.region_size_mb, 32);
    assert_eq!(imported.bitcask.gc_threshold_regions, 2);
    assert_eq!(imported.bitcask.flush_interval_ms, 50);
    assert_eq!(imported.hnsw.m, 8);
    assert_eq!(imported.hnsw.ef_search, 64);
    assert!((imported.bm25.k1 - 1.8).abs() < f32::EPSILON);
    assert_eq!(imported.semantic_cache.max_entries, 500);

    // B 机：使用导入配置打开数据库
    let db_path = machine_b.path().join("db");
    let db = PksDb::open_with_config(Path::new(&db_path), imported.clone()).unwrap();

    // S1.17 验证：export_config 返回实际生效的 Bitcask 参数（非默认值 stub）
    let exported = db.export_config().unwrap();
    assert_eq!(exported.bitcask.region_size_mb, 32);
    assert_eq!(exported.bitcask.gc_threshold_regions, 2);
    assert_eq!(exported.bitcask.flush_interval_ms, 50);
}

#[test]
fn open_with_config_applies_bitcask_params() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("db");

    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 16;
    config.bitcask.flush_interval_ms = 100;
    config.bitcask.gc_threshold_regions = 8;

    let db = PksDb::open_with_config(Path::new(&db_path), config).unwrap();

    // S1.17 验证：export_config 反映实际运行参数
    let exported = db.export_config().unwrap();
    assert_eq!(exported.bitcask.region_size_mb, 16);
    assert_eq!(exported.bitcask.flush_interval_ms, 100);
    assert_eq!(exported.bitcask.gc_threshold_regions, 8);
}

/// S1.17 新增：export_config 返回默认值当未通过 open_with_config 设置时
#[test]
fn export_config_returns_defaults_for_fresh_db() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("db");

    let db = PksDb::open_with_config(Path::new(&db_path), PksConfig::default()).unwrap();
    let exported = db.export_config().unwrap();
    assert_eq!(exported.bitcask.region_size_mb, 64);
    assert_eq!(exported.bitcask.flush_interval_ms, 10);
    assert_eq!(exported.bitcask.gc_threshold_regions, 4);
}
