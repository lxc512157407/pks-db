use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::plugin::{IndexPlugin, Plugin, PluginCategory};
use pks_db::storage::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use pks_db::storage::table::{NoopStatsCollector, TableHandle};
use std::sync::Arc;

struct DummyIndex;

impl Plugin for DummyIndex {
    fn name(&self) -> &str {
        "dummy_index"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Index
    }
}

impl IndexPlugin for DummyIndex {
    fn index_type(&self) -> &str {
        "dummy"
    }
}

fn user_entity() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 验证 TableHandle 同时组合存储、索引插件和统计收集器。
#[test]
fn table_handle_composes_storage_indexes_and_stats() {
    // Arrange
    let entity = user_entity();
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存存储失败"));
    storage.create_table(&entity).expect("创建表失败");
    let index: Arc<dyn IndexPlugin> = Arc::new(DummyIndex);
    let stats = Arc::new(NoopStatsCollector::default());
    let handle = TableHandle::new(entity, Arc::clone(&storage), vec![index], stats);

    // Act
    handle
        .insert_binary(1, &[CompactValue::String("Alice".into())])
        .expect("写入应成功");
    let row = handle.get(1).expect("读取应成功").expect("行应存在");

    // Assert
    assert_eq!(handle.table_name(), "users");
    assert_eq!(handle.index_count(), 1);
    assert_eq!(row.key, 1);
    assert_eq!(handle.stats().writes, 1);
    assert_eq!(handle.stats().reads, 1);
}
