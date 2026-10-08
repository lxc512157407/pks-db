use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend as _;

fn backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().unwrap()
}

fn entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn seed_row(b: &BitcaskBackend, table: &str, key: i64, v: i64, s: &str) {
    let mut m = HashMap::new();
    m.insert("id".to_string(), serde_json::json!(key));
    m.insert("v".to_string(), serde_json::json!(v));
    m.insert("s".to_string(), serde_json::json!(s));
    b.insert(table, key, m).unwrap();
}

fn get_v(b: &BitcaskBackend, table: &str, key: i64) -> Option<i64> {
    b.get(table, key)
        .unwrap()
        .and_then(|r| r.values.iter().zip(r.field_names.iter()).find(|(val, name)| name.as_str() == "v").map(|(val, _)| val.to_json_value().as_i64()).flatten())
}

#[test]
fn update_merges_partial_fields_keeps_others() {
    let b = backend();
    b.create_table(&entity("um")).unwrap();
    seed_row(&b, "um", 1, 100, "hello");
    // 只改 s：v 保持 100
    b.update("um", 1, HashMap::from([("s".to_string(), serde_json::json!("world"))])).unwrap();
    let row = b.get("um", 1).unwrap().unwrap();
    let by_name = |name: &str| {
        row.values
            .iter()
            .zip(row.field_names.iter())
            .find(|(_, n)| n.as_str() == name)
            .map(|(v, _)| v.to_json_value())
    };
    assert_eq!(by_name("v"), Some(serde_json::json!(100)), "未更新字段保留");
    assert_eq!(by_name("s"), Some(serde_json::json!("world")));
}

#[test]
fn update_nonexistent_key_creates_null_based_row() {
    // 行不存在 → 全 Null 占位行 + 应用更新（field_names/values 等长防越界）
    let b = backend();
    b.create_table(&entity("un")).unwrap();
    b.update("un", 9, HashMap::from([("v".to_string(), serde_json::json!(42))])).unwrap();
    assert_eq!(get_v(&b, "un", 9), Some(42), "占位行更新生效");
    // 其余字段为 Null
    let row = b.get("un", 9).unwrap().unwrap();
    let s = row.values.iter().zip(row.field_names.iter()).find(|(_, n)| n.as_str() == "s").map(|(v, _)| v.to_json_value());
    assert_eq!(s, Some(serde_json::Value::Null));
}

#[test]
fn update_after_delete_tombstone_rejects() {
    // Layer 5：deleted key 的 update 直接 Ok 短路——不复活
    let b = backend();
    b.create_table(&entity("ut")).unwrap();
    seed_row(&b, "ut", 1, 100, "x");
    b.delete("ut", 1).unwrap();
    b.update("ut", 1, HashMap::from([("v".to_string(), serde_json::json!(999))])).unwrap();
    assert!(b.get("ut", 1).unwrap().is_none(), "tombstone 后 update 不复活");
}

#[test]
fn update_binary_noop_skip_identical_values() {
    // Plan3 S3.2：新旧值相同 → 跳过 engine.insert（noop_skip_count 计数）
    let b = backend();
    b.create_table(&entity("ub")).unwrap();
    seed_row(&b, "ub", 1, 100, "same");
    let before = b.noop_skip_count.load(std::sync::atomic::Ordering::Relaxed);
    let values: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(100),
        CompactValue::from_json_value(serde_json::json!("same")),
    ];
    b.update_binary("ub", 1, &values).unwrap();
    let after = b.noop_skip_count.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(after, before + 1, "相同值更新计入 noop 跳过");
    assert_eq!(get_v(&b, "ub", 1), Some(100));
}

#[test]
fn update_binary_changed_value_writes() {
    let b = backend();
    b.create_table(&entity("ub0")).unwrap();
    seed_row(&b, "ub0", 1, 100, "old");
    let values: Vec<CompactValue> = vec![
        CompactValue::I64(1),
        CompactValue::I64(200),
        CompactValue::from_json_value(serde_json::json!("new")),
    ];
    b.update_binary("ub0", 1, &values).unwrap();
    assert_eq!(get_v(&b, "ub0", 1), Some(200), "变化值真正写入");
}

#[test]
fn update_atomic_inc_adds_and_set_assigns() {
    // atomic 路径：算子对象走 apply_update_operation_to_value
    let b = backend();
    b.create_table(&entity("ua")).unwrap();
    seed_row(&b, "ua", 1, 100, "x");
    // {"v": {"$inc": 5}} → v = 105
    b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!({"$inc": 5}))])).unwrap();
    assert_eq!(get_v(&b, "ua", 1), Some(105), "$inc 加 5");
    // {"v": {"$inc": null}} → +1（MongoDB 兼容语义）
    b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!({"$inc": null}))])).unwrap();
    assert_eq!(get_v(&b, "ua", 1), Some(106), "$inc null = +1");
    // 非算子对象 = 直接 set
    b.update_atomic("ua", 1, &HashMap::from([("v".to_string(), serde_json::json!(7))])).unwrap();
    assert_eq!(get_v(&b, "ua", 1), Some(7), "裸值 set");
}

#[test]
fn update_with_txn_rollback_restores_old_value() {
    let b = backend();
    b.create_table(&entity("ur")).unwrap();
    seed_row(&b, "ur", 1, 100, "x");
    b.begin("txn-u").unwrap();
    b.update_with_txn("ur", 1, HashMap::from([("v".to_string(), serde_json::json!(555))]), Some("txn-u")).unwrap();
    assert_eq!(get_v(&b, "ur", 1), Some(555));
    b.rollback("txn-u").unwrap();
    assert_eq!(get_v(&b, "ur", 1), Some(100), "rollback 还原旧值 100");
}

#[test]
fn update_many_batch_equivalence_and_rollback() {
    let b = backend();
    b.create_table(&entity("umm")).unwrap();
    seed_row(&b, "umm", 1, 10, "a");
    seed_row(&b, "umm", 2, 20, "b");
    seed_row(&b, "umm", 3, 30, "c");
    // 语义实锤：update_many = 普通 set（row.set 直接赋值），算子解析仅在
    // update_atomic 路径——此处用裸值，rollback 全还原
    b.begin("txn-m").unwrap();
    let updates = HashMap::from([("v".to_string(), serde_json::json!(1000))]);
    b.update_many_with_txn("umm", &[1, 2, 3], &updates, Some("txn-m")).unwrap();
    assert_eq!(get_v(&b, "umm", 1), Some(1000));
    assert_eq!(get_v(&b, "umm", 3), Some(1000), "三行同 set 1000");
    b.rollback("txn-m").unwrap();
    assert_eq!(get_v(&b, "umm", 1), Some(10), "批量 rollback 还原");
    assert_eq!(get_v(&b, "umm", 3), Some(30));
    // 空 keys → Ok no-op
    b.update_many_with_txn("umm", &[], &updates, None).unwrap();
}

// wire_compare v11 fail-closed：旧行字节 open/deserialize 失败时，UPDATE
// 曾静默回 null_row → row.set 只填更新列 → 写回「全 Null + 单字段」错位行
// （线上实锤 count(aid)=9999、坏行 `||-200|`）。现在必须显式报错且不覆盖。
#[test]
fn update_refuses_corrupted_existing_row() {
    let b = backend();
    b.create_table(&entity("ct")).unwrap();
    seed_row(&b, "ct", 1, 10, "x");

    // 直接把 journal 里的行字节改坏（写入一段无法反序列化的载荷）
    let junk = b.seal_value_bytes(&[0xFF, 0x00, 0x01]).unwrap();
    b.engine.insert("ct", &1i64.to_le_bytes(), &junk).unwrap();

    let mut patch = HashMap::new();
    patch.insert("v".to_string(), serde_json::json!(99));
    let err = b.update_with_txn("ct", 1, patch.clone(), None).unwrap_err();
    assert!(
        err.to_string().contains("refusing to overwrite"),
        "坏行 UPDATE 应显式拒绝，实际: {err}"
    );
    // 批量路径同款
    let err2 = b.update_many_with_txn("ct", &[1], &patch, None).unwrap_err();
    assert!(err2.to_string().contains("refusing to overwrite"), "批量路径: {err2}");
    // 行未被覆盖成错位行（仍是坏字节本身，或至少不含 v=99 的伪行）
    let row = b.get("ct", 1).unwrap();
    assert!(
        row.map(|r| r.iter().all(|(_, v)| !matches!(v, pks_common::value::CompactValue::I64(99))))
            .unwrap_or(true),
        "失败 UPDATE 不得写回伪行"
    );
}

// 原子路径（$add）同款 fail-closed
#[test]
fn update_atomic_refuses_corrupted_existing_row() {
    let b = backend();
    b.create_table(&entity("ct2")).unwrap();
    seed_row(&b, "ct2", 1, 10, "x");
    let junk = b.seal_value_bytes(&[0xAB, 0xCD]).unwrap();
    b.engine.insert("ct2", &1i64.to_le_bytes(), &junk).unwrap();

    let mut ops = HashMap::new();
    ops.insert("v".to_string(), serde_json::json!({"$add": 1}));
    let err = b.update_atomic_with_txn("ct2", 1, &ops, None).unwrap_err();
    assert!(err.to_string().contains("refusing to overwrite"), "原子路径: {err}");
}
