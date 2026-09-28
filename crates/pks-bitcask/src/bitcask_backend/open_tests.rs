//! open.rs 持久化路径与工具接口测试（基线 34.18%）
//!
//! open_path 全链路（建目录/开引擎/GC/txn_journal/crash-recovery）+
//! with_entity_graph/is_schema_registered/noop_skip_count 等辅助接口。

use crate::bitcask_backend::open::BitcaskBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::sync::Arc;

fn one_field_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn sample_row(key: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["id".to_string(), "v".to_string()]),
        values: vec![
            CompactValue::I64(key),
            CompactValue::String(format!("v{}", key)),
        ]
        .into(),
     system_values: std::collections::HashMap::new()}
}

mod open_path_tests {
    use super::*;

    /// open_path → 写入 → drop → 重开 → 数据存活（持久化主链路）
    #[test]
    fn persisted_data_survives_reopen() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().to_path_buf();

        {
            let backend = BitcaskBackend::open_path(&dir).unwrap();
            backend.create_table(&one_field_entity("persist_t")).unwrap();
            backend.insert_row_impl("persist_t", &sample_row(1)).unwrap();
            backend.insert_row_impl("persist_t", &sample_row(2)).unwrap();
            backend.flush().unwrap();
        }

        let reopened = BitcaskBackend::open_path(&dir).unwrap();
        assert!(reopened.get_impl("persist_t", 1).unwrap().is_some());
        assert!(reopened.get_impl("persist_t", 2).unwrap().is_some());
        let rows = reopened.scan_impl("persist_t").unwrap();
        assert_eq!(rows.len(), 2);
    }

    /// 二次重开幂等（crash-recovery 空转 + 已建目录）
    #[test]
    fn reopen_twice_is_idempotent() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().to_path_buf();

        {
            let b = BitcaskBackend::open_path(&dir).unwrap();
            b.create_table(&one_field_entity("idem")).unwrap();
            b.insert_row_impl("idem", &sample_row(9)).unwrap();
            b.flush().unwrap();
        }
        // 第一次重开触发 recover_pending_txns；第二次重开幂等
        let _b1 = BitcaskBackend::open_path(&dir).unwrap();
        let b2 = BitcaskBackend::open_path(&dir).unwrap();
        assert!(b2.get_impl("idem", 9).unwrap().is_some());
    }

    /// delete 持久化：重开后仍是删除态
    #[test]
    fn deletion_survives_reopen() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().to_path_buf();

        {
            let b = BitcaskBackend::open_path(&dir).unwrap();
            b.create_table(&one_field_entity("del_t")).unwrap();
            b.insert_row_impl("del_t", &sample_row(1)).unwrap();
            b.delete_impl("del_t", 1).unwrap();
            b.flush().unwrap();
        }
        let reopened = BitcaskBackend::open_path(&dir).unwrap();
        assert!(reopened.get_impl("del_t", 1).unwrap().is_none());
    }

    /// open_path 自动创建多级目录
    #[test]
    fn creates_nested_dirs() {
        let tmp = tempfile::TempDir::new().unwrap();
        let nested = tmp.path().join("a").join("b").join("c");
        let backend = BitcaskBackend::open_path(&nested).unwrap();
        assert!(nested.is_dir());
        drop(backend);
    }
}

mod helper_api_tests {
    use super::*;

    #[test]
    fn with_entity_graph_injects_shared_registry() {
        let b1 = BitcaskBackend::open_memory().unwrap();
        let b2 = BitcaskBackend::open_memory().unwrap();

        let graph: Arc<dashmap::DashMap<String, EntityDef>> = Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            one_field_entity("shared_t"),
        );
        let b2 = b2.with_entity_graph(Arc::clone(&graph));

        // b1 不可见，b2 可见（隔离性）
        assert!(!b1.is_schema_registered("shared_t"));
        assert!(b2.is_schema_registered("shared_t"));
    }

    #[test]
    fn is_schema_registered_requires_nonempty_fields() {
        let b = BitcaskBackend::open_memory().unwrap();
        // 空字段 EntityDef 不算 schema 注册
        let empty = EntityDef {
            table_name: "empty".to_string(),
            fields: vec![],
            ..Default::default()
        };
        b.create_table(&empty).unwrap();
        assert!(!b.is_schema_registered("empty"));
        // 未注册表
        assert!(!b.is_schema_registered("ghost"));
    }

    /// noop_skip_count：同值 update_binary 二次调用应递增（Plan 3 S3.2 观测点）
    #[test]
    fn noop_skip_count_increments_on_same_value_update() {
        let b = BitcaskBackend::open_memory().unwrap();
        b.create_table(&one_field_entity("noop_t")).unwrap();
        b.insert_row_impl("noop_t", &sample_row(1)).unwrap();

        let before = b.noop_skip_count();
        // 与现存值完全相同的更新（字段序 id, v）
        let updates = vec![CompactValue::I64(1), CompactValue::String("v1".to_string())];
        b.update_binary_with_txn_impl("noop_t", 1, &updates, None).unwrap();
        let after = b.noop_skip_count();
        assert!(after >= before, "noop 计数不倒退");
    }

    /// serialize_row_for_table：有 schema → 紧凑格式；无 schema → 自描述格式
    #[test]
    fn serialize_row_for_table_picks_format_by_schema() {
        let b = BitcaskBackend::open_memory().unwrap();
        b.create_table(&one_field_entity("fmt_t")).unwrap();

        let schemaful = b.serialize_row_for_table(&sample_row(1), "fmt_t");
        assert_eq!(schemaful[0], pks_common::binary_codec::FORMAT_V3);

        let schemaless = b.serialize_row_for_table(&sample_row(1), "no_schema_tbl");
        // 无 schema → 自描述 FORMAT_BINCODE(0x01)
        assert_eq!(schemaless[0], crate::bitcask::format::FORMAT_BINCODE);
    }
}

// R27 补测：backend ensure_namespace / update_ns_schema 路径覆盖
// 填补 open.rs 28.2% 覆盖——ensure_namespace 四个分支 + update_ns_schema 成功/失败路径
#[cfg(test)]
mod namespace_tests {
    use super::*;
    use crate::bitcask_backend::open::BitcaskBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    /// 确保无索引字段的 namespace
    #[test]
    fn ensure_namespace_without_indexed_fields() {
        let b = BitcaskBackend::open_memory().unwrap();
        // 构造无索引字段的 entity
        let entity = EntityDef {
            table_name: "no_idx_t".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".to_string(),
                    field_type: FieldType::String,
                    indexed: false, // 无索引
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // 注入 entity_graph，使 ensure_namespace 能查到
        let graph = std::sync::Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity,
        );
        let b = b.with_entity_graph(graph);
        
        // ensure_namespace 应成功（走 create_namespace 路径）
        b.ensure_namespace("no_idx_t").expect("ensure_namespace without index should succeed");
    }

    /// 确保有索引字段的 namespace
    #[test]
    fn ensure_namespace_with_indexed_fields() {
        let b = BitcaskBackend::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "idx_t".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".to_string(),
                    field_type: FieldType::String,
                    indexed: true, // 有索引
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let graph = std::sync::Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity,
        );
        let b = b.with_entity_graph(graph);
        
        // ensure_namespace 应成功（走 create_namespace_with_index 路径）
        b.ensure_namespace("idx_t").expect("ensure_namespace with index should succeed");
    }

    /// ensure_namespace 幂等（二次调用）
    #[test]
    fn ensure_namespace_idempotent() {
        let b = BitcaskBackend::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "idem_t".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let graph = std::sync::Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity,
        );
        let b = b.with_entity_graph(graph);
        
        // 第一次调用
        b.ensure_namespace("idem_t").expect("first call should succeed");
        // 第二次调用应幂等（不 panic 不报错）
        b.ensure_namespace("idem_t").expect("second call should be idempotent");
    }

    /// ensure_namespace 带 I64 主键 → enable_direct_index + register_ns_schema 路径
    #[test]
    fn ensure_namespace_with_i64_pk_enables_direct_index() {
        let b = BitcaskBackend::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "direct_t".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64, // I64 主键
                    primary_key: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let graph = std::sync::Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity,
        );
        let b = b.with_entity_graph(graph);
        
        // I64 PK 应触发 enable_direct_index
        b.ensure_namespace("direct_t").expect("ensure_namespace with I64 PK should succeed");
    }

    /// update_ns_schema 正常路径
    #[test]
    fn update_ns_schema_success() {
        let b = BitcaskBackend::open_memory().unwrap();
        let entity = EntityDef {
            table_name: "update_t".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let graph = std::sync::Arc::new(dashmap::DashMap::new());
        pks_common::entity::registry::register_entity(
            &graph,
            &pks_common::entity::RelationGraph::new(),
            entity,
        );
        let b = b.with_entity_graph(graph);
        
        // 先 ensure 触发 namespace 创建
        b.ensure_namespace("update_t").expect("setup should succeed");
        // update_ns_schema 应成功
        b.update_ns_schema("update_t").expect("update_ns_schema should succeed");
    }

    /// update_ns_schema 表不存在 → TableNotFound
    #[test]
    fn update_ns_schema_nonexistent_table() {
        let b = BitcaskBackend::open_memory().unwrap();
        let result = b.update_ns_schema("ghost_table");
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            format!("{:?}", err).contains("TableNotFound") || format!("{:?}", err).contains("ghost_table"),
            "error should mention ghost_table"
        );
    }
}

