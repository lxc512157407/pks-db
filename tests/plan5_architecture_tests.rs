use pks_db::PksDb;
use pks_db::config::PksConfig;
use pks_db::entity::{EntityDef, FieldDef, FieldType};

fn user_entity() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

/// 验证 create_table 会把 TableHandle 接入生产路径，而不是只停留在测试构造。
#[test]
fn create_table_registers_table_handle() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    let entity = user_entity();

    // Act
    db.create_table(entity).expect("创建表失败");
    let handle = db.get_table_handle("users").expect("应创建表级句柄");

    // Assert
    assert_eq!(handle.table_name(), "users");
    assert_eq!(handle.index_count(), 0);
}

/// 验证 update_config 通过 ArcSwap 原子替换配置快照，export_config 能读到热切换后的值。
#[test]
fn update_config_swaps_exported_config_snapshot() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    let mut config = PksConfig::default();
    config.bm25.k1 = 1.75;
    config.bitcask.region_size_mb = 96;
    config.bitcask.flush_interval_ms = 25;
    config.bitcask.gc_threshold_regions = 7;

    // Act
    db.update_config(config).expect("配置热切换失败");
    let exported = db.export_config().expect("导出配置失败");

    // Assert
    assert_eq!(exported.bm25.k1, 1.75);
    assert_eq!(exported.bitcask.region_size_mb, 96);
    assert_eq!(exported.bitcask.flush_interval_ms, 25);
    assert_eq!(exported.bitcask.gc_threshold_regions, 7);
}
