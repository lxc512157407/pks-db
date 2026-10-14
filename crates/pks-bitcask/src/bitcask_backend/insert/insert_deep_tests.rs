use super::*;
use pks_common::storage_backend::StorageBackend as _;
use pks_common::entity::{EntityDef, FieldDef};

fn backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().unwrap()
}

fn entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn two_i64_row(key: i64, v: i64) -> Row {
    Row {
        key,
        field_names: std::sync::Arc::new(vec!["id".into(), "v".into()]),
        values: SmallVec::from_vec(vec![CompactValue::I64(key), CompactValue::I64(v)]),
     system_values: std::collections::HashMap::new()}
}

#[test]
fn field_type_value_size_exact_matrix() {
    use FieldType as FT;
    assert_eq!(field_type_value_size(&FT::I64), 9, "tag(1)+8");
    assert_eq!(field_type_value_size(&FT::F64), 9);
    assert_eq!(field_type_value_size(&FT::Timestamp), 9);
    assert_eq!(field_type_value_size(&FT::Time), 9);
    assert_eq!(field_type_value_size(&FT::Date), 9);
    assert_eq!(field_type_value_size(&FT::Serial), 9);
    assert_eq!(field_type_value_size(&FT::Bool), 2, "tag(1)+1");
    assert_eq!(field_type_value_size(&FT::Uuid), 17, "tag(1)+16");
    assert_eq!(field_type_value_size(&FT::Decimal { precision: 38, scale: 4 }), 17);
    assert_eq!(field_type_value_size(&FT::String), 29, "tag(1)+len(4)+avg24");
    assert_eq!(field_type_value_size(&FT::Bytes), 37);
    assert_eq!(field_type_value_size(&FT::Json), 69);
    assert_eq!(
        field_type_value_size(&FT::Enum { values: vec!["abcd".into(), "xy".into()], is_set: false }),
        1 + 4 + 4,
        "avg = 首个值长度"
    );
    assert_eq!(
        field_type_value_size(&FT::Array { element_type: Box::new(FT::I64), length: None }),
        1 + 4 + 9 * 8,
        "length None → 默认 8"
    );
    assert_eq!(
        field_type_value_size(&FT::Array { element_type: Box::new(FT::Bool), length: Some(3) }),
        1 + 4 + 2 * 3
    );
    assert_eq!(
        field_type_value_size(&FT::Struct {
            fields: vec![
                FieldDef { name: "x".into(), field_type: FT::I64, ..Default::default() },
                FieldDef { name: "y".into(), field_type: FT::Bool, ..Default::default() },
            ],
        }),
        1 + 9 + 2,
        "tag(1) + Σ 内部"
    );
}

#[test]
fn estimate_record_size_schema_vs_missing() {
    let b = backend();
    b.create_table(&entity("est")).unwrap();
    // base 9 + bitmap 8 + id(9) + v(9) = 35
    assert_eq!(estimate_record_size_from_schema("est", &b.entity_graph_arc()), 35);
    assert_eq!(estimate_record_size_from_schema("ghost", &b.entity_graph_arc()), 0, "未注册表 0");
    let empty = EntityDef { table_name: "mt".into(), ..Default::default() };
    b.create_table(&empty).unwrap();
    assert_eq!(estimate_record_size_from_schema("mt", &b.entity_graph_arc()), 0, "空字段表 0");
}

#[test]
fn insert_row_roundtrip_and_tombstone_clear() {
    // Layer 5 回归锚：delete 后重插同 key，get 不因 tombstone 误判已删
    let b = backend();
    b.create_table(&entity("tc")).unwrap();
    b.insert_row_impl("tc", &two_i64_row(1, 100)).unwrap();
    assert_eq!(
        b.get("tc", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(100))
    );
    b.delete_binary("tc", 1).unwrap();
    assert!(b.get("tc", 1).unwrap().is_none(), "删除后 None");
    b.insert_row_impl("tc", &two_i64_row(1, 200)).unwrap();
    assert_eq!(
        b.get("tc", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(200)),
        "重插复活（tombstone 清除契约）"
    );
}

#[test]
fn insert_many_rows_batch_semantics() {
    let b = backend();
    b.create_table(&entity("mb")).unwrap();
    let rows: Vec<(i64, Row)> = (1..=50).map(|i| (i, two_i64_row(i, i * 2))).collect();
    b.insert_many_rows_impl("mb", &rows).unwrap();
    assert_eq!(b.count("mb").unwrap(), 50);
    assert_eq!(
        b.get("mb", 25).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(50))
    );
}

#[test]
fn insert_many_binary_refs_chunked_equivalence() {
    let b = backend();
    b.create_table(&entity("ch")).unwrap();
    let rows: Vec<(i64, Vec<CompactValue>)> = (1..=2000)
        .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
        .collect();
    let refs: Vec<(i64, &[CompactValue])> =
        rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    b.insert_many_binary_refs_impl("ch", &refs).unwrap();
    assert_eq!(b.count("ch").unwrap(), 2000, "分批与单批行为等价：全量落库");
}

/// ★ 核心契约：replace 的两种事务快照（insert 快照删行 / 覆盖快照还原旧值）
#[test]
fn replace_txn_snapshot_semantics() {
    let b = backend();
    b.create_table(&entity("rs")).unwrap();
    b.insert_row_impl("rs", &two_i64_row(1, 100)).unwrap();

    // 场景 A：replace 新 key（insert 快照）→ rollback 删行
    b.begin("txn-a").unwrap();
    b.replace_row_with_txn_impl("rs", &two_i64_row(2, 200), Some("txn-a")).unwrap();
    assert!(b.get("rs", 2).unwrap().is_some());
    b.rollback("txn-a").unwrap();
    assert!(b.get("rs", 2).unwrap().is_none(), "新插入行 rollback 删除");

    // 场景 B：replace 已有 key 改值（旧值快照）→ rollback 还原 100
    b.begin("txn-b").unwrap();
    b.replace_row_with_txn_impl("rs", &two_i64_row(1, 111), Some("txn-b")).unwrap();
    assert_eq!(
        b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(111))
    );
    b.rollback("txn-b").unwrap();
    assert_eq!(
        b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(100)),
        "覆盖行 rollback 还原旧值 100"
    );

    // 场景 C：commit 不撤销
    b.begin("txn-c").unwrap();
    b.replace_row_with_txn_impl("rs", &two_i64_row(1, 222), Some("txn-c")).unwrap();
    b.commit("txn-c").unwrap();
    assert_eq!(
        b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(222))
    );
}

#[test]
fn replace_many_binary_overwrites_without_duplicate_check() {
    let b = backend();
    b.create_table(&entity("rm")).unwrap();
    b.insert_row_impl("rm", &two_i64_row(1, 1)).unwrap();
    let rows: Vec<(i64, Vec<CompactValue>)> = vec![
        (1, vec![CompactValue::I64(1), CompactValue::I64(111)]),
        (2, vec![CompactValue::I64(2), CompactValue::I64(222)]),
    ];
    let refs: Vec<(i64, &[CompactValue])> =
        rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    b.replace_many_binary_refs_impl("rm", &refs).unwrap();
    let all = b.scan("rm").unwrap();
    assert_eq!(all.len(), 2, "覆盖不增行");
    let v1 = all.iter().find(|r| r.key == 1).map(|r| r.values[1].to_json_value());
    assert_eq!(v1, Some(serde_json::json!(111)), "旧键被覆盖");
}

#[test]
fn replace_many_rows_with_txn_rollback_restores_batch() {
    let b = backend();
    b.create_table(&entity("rb")).unwrap();
    b.insert_row_impl("rb", &two_i64_row(1, 100)).unwrap();
    b.begin("txn-rb").unwrap();
    let rows: Vec<(i64, Row)> = vec![
        (1, two_i64_row(1, 111)), // 覆盖：快照旧值 100
        (2, two_i64_row(2, 222)), // 新插入：insert 快照
    ];
    b.replace_many_rows_with_txn_impl("rb", &rows, Some("txn-rb")).unwrap();
    b.rollback("txn-rb").unwrap();
    assert_eq!(
        b.get("rb", 1).unwrap().map(|r| r.values[1].to_json_value()),
        Some(serde_json::json!(100)),
        "覆盖行还原旧值"
    );
    assert!(b.get("rb", 2).unwrap().is_none(), "新增行被删除");
}
