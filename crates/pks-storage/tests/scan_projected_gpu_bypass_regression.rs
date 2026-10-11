//! 57-🔴-9 回归锚：大表（≥5000 行，GPU 过滤路径激活阈值）带投影的
//! scan_filtered_projected 必须裁列——GPU 快路径不接投影参数，带投影时
//! 绕过 GPU 交回 CPU 投影扫描（pax_backend/backend_helpers/scans.rs
//! do_scan_filtered_projected 的 fields.is_empty() 守卫）。
//!
//! 丢失形态（sqlite index/view/10000 v6 账本 50 条）：`SELECT pk FROM tab
//! WHERE c3 > K` 返回整行 7 列（45,780 值 vs pinned 6,540）。

use pks_common::entity::{EntityDef, FieldDef, FieldType, IndexKeyPart, IndexMeta};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

#[test]
fn large_table_scan_filtered_projected_keeps_projection() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(PaxBackend::new_with_wal(dir.path()).expect("new_with_wal"));
    let ent = EntityDef {
        table_name: "big".into(),
        fields: vec![
            FieldDef { name: "pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "c0".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c1".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "c2".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c3".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c4".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "c5".into(), field_type: FieldType::String, ..Default::default() },
        ],
        indexes: {
            let mut m = HashMap::new();
            let meta = IndexMeta {
                name: "idx_c3".into(),
                table: "big".into(),
                keys: vec![IndexKeyPart::Column("c3".into())],
                unique: false,
                include: vec![],
                predicate: None,
                using: None,
                with_options: HashMap::new(),
                concurrently: false,
            };
            m.insert(meta.name.clone(), meta);
            m
        },
        ..Default::default()
    };
    storage.create_table(&ent).unwrap();
    for i in 0..10_000i64 {
        StorageBackend::insert_binary(
            &*storage,
            "big",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::I64(i * 10),
                pks_common::value::CompactValue::F64(i as f64),
                pks_common::value::CompactValue::String(format!("s{i}")),
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::F64(i as f64),
                pks_common::value::CompactValue::String(format!("t{i}")),
            ],
        )
        .unwrap();
    }
    // rotate 成块（大表块状存储路径）
    let _ = storage.rotate_hot_to_cold_force("big");

    let mut filters = HashMap::new();
    filters.insert("c3".to_string(), json!({ "$gt": 3459 }));
    let fields = vec!["pk".to_string()];
    let rows = storage
        .scan_filtered_projected("big", &filters, &fields)
        .expect("scan_filtered_projected");
    let cols: std::collections::HashSet<usize> = rows.iter().map(|r| r.field_names.len()).collect();
    eprintln!("存储层 scan_filtered_projected: rows={} 列数集={:?} 首行names={:?}",
              rows.len(), cols, rows.first().map(|r| r.field_names.as_ref()));
    assert_eq!(cols, std::iter::once(1).collect(), "存储层应只返回单列行");
}
