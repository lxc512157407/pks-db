//! lazy_stream_route_tests（自 backend_impl.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::super::PaxBackend;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;

fn backend_with_table(name: &str) -> PaxBackend {
    let b = PaxBackend::new();
    let entity = EntityDef {
        table_name: name.into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    b.entity_graph
        .read()
        .insert(name.to_string(), entity.clone());
    let _ = b.create_table(&entity);
    for i in 1..=3i64 {
        let _ = b.insert_binary(name, i, &[CompactValue::I64(i)]);
    }
    b
}

#[test]
fn lazy_chunk_stream_unknown_table_none_or_err() {
    let b = PaxBackend::new();
    // 未知表：无 entity → build_lazy_stream 内部报 TableNotFound 或 None
    let r = b.lazy_chunk_stream("ghost_tbl", &[], &Default::default(), &[]);
    assert!(r.is_err() || r.unwrap().is_none(), "未知表不 panic");
}

#[test]
fn lazy_scan_all_rows_unknown_table_err() {
    let b = PaxBackend::new();
    let r = b.lazy_scan_all_rows("ghost_tbl");
    assert!(r.is_err(), "未知表显式报错");
}

#[test]
fn lazy_scan_all_rows_known_table_no_panic() {
    let b = backend_with_table("lz_t");
    // 内存表（非 lazy 磁盘表）→ None 或 Some(全行)——产品语义，锁不 panic
    let r = b.lazy_scan_all_rows("lz_t");
    match r {
        Ok(None) => { /* 非 lazy 表，走 eager 路径 */ }
        Ok(Some(rows)) => assert_eq!(rows.len(), 3, "lazy 全行枚举"),
        Err(e) => panic!("已知表不应报错: {e}"),
    }
}
