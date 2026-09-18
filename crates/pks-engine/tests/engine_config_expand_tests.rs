//! Engine 配置边界测试
//!
//! Plan41 §3.2：engine proptest —— 配置组合律
//! 扩展 BitcaskConfig 字段的 roundtrip 测试（已在 engine_config_tests.rs 测 3 字段）。
//! 用确定性单测覆盖新增字段。

use pks_engine::PksDb;
use pks_engine::config::PksConfig;

#[test]
fn update_export_batch_buffer_kb_roundtrip() {
    // 边界值：最小值
    let db = PksDb::open_memory().unwrap();
    let mut config = PksConfig::default();
    config.bitcask.batch_buffer_kb = 1;
    db.update_config(config).unwrap();
    let exported = db.export_config().unwrap();
    assert_eq!(exported.bitcask.batch_buffer_kb, 1);

    // 典型值
    let mut config = PksConfig::default();
    config.bitcask.batch_buffer_kb = 256;
    db.update_config(config).unwrap();
    let exported = db.export_config().unwrap();
    assert_eq!(exported.bitcask.batch_buffer_kb, 256);
}

#[test]
fn update_export_composite_config_stability() {
    // 组合多个字段同时更新，验证一致性
    let db = PksDb::open_memory().unwrap();
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 128;
    config.bitcask.flush_interval_ms = 50;
    config.bitcask.gc_threshold_regions = 8;
    config.bitcask.batch_buffer_kb = 512;

    db.update_config(config).unwrap();
    let exported = db.export_config().unwrap();

    assert_eq!(exported.bitcask.region_size_mb, 128);
    assert_eq!(exported.bitcask.flush_interval_ms, 50);
    assert_eq!(exported.bitcask.gc_threshold_regions, 8);
    assert_eq!(exported.bitcask.batch_buffer_kb, 512);
}
