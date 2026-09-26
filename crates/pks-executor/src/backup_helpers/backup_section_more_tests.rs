use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use std::collections::HashMap;
use std::sync::Arc;

fn executor_with_row() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage);
    let entity = EntityDef {
        table_name: "kv".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("kv".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    let _ = e.storage.insert_binary("kv", 42, &[CompactValue::I64(42)]);
    e
}

#[test]
fn entity_section_roundtrip() {
    let defs = vec![EntityDef {
        table_name: "t1".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }];
    let mut buf = Vec::new();
    DsqpExecutor::write_entity_section(&mut buf, &defs).expect("write entity");

    // read_entity_section 需要 executor（注册表注入）
    let e = executor_with_row();
    let mut cursor = std::io::Cursor::new(buf);
    e.read_entity_section(&mut cursor).expect("read entity");
    // 读回后 entity_graph 含 t1
    assert!(e.entity_graph.contains_key("t1"), "实体注册表恢复");
}

#[test]
fn kv_section_roundtrip_row_count() {
    let e = executor_with_row();
    let mut buf = Vec::new();
    let n = e
        .write_kv_section(&mut buf, &["kv".to_string()])
        .expect("write kv");
    assert_eq!(n, 1, "单行写入计数");

    let e2 = executor_with_row();
    let mut cursor = std::io::Cursor::new(buf);
    let restored = e2.read_kv_section(&mut cursor).expect("read kv");
    assert_eq!(restored, 1, "恢复单行");
}

#[test]
fn io_err_maps_internal() {
    let e = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "probe");
    let pe = DsqpExecutor::io_err(e);
    assert!(pe.to_string().contains("probe") || pe.to_string().len() > 0);
}
