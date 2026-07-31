/// PAX 存储引擎测试
use super::*;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Mutex;

// STATIC_OK: 测试串行锁
/// 串行化环境变量测试，避免并行测试冲突
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn make_test_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
    }
}

fn make_user_values(id: i64) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(format!("user_{id}")));
    m.insert("age".into(), serde_json::json!(25 + id % 50));
    m.insert(
        "salary".into(),
        serde_json::json!(50000.0 + id as f64 * 100.0),
    );
    m.insert("status".into(), serde_json::json!("active"));
    m
}

#[test]
fn test_pax_insert_and_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    backend.insert("users", 1, make_user_values(1)).unwrap();
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
}

#[test]
fn test_pax_rotate_and_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let row = backend.get("users", 500).unwrap().unwrap();
    assert_eq!(row.key, 500);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));
    let row = backend.get("users", 1999).unwrap().unwrap();
    assert_eq!(row.key, 1999);
}

#[test]
fn test_pax_scan() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let rows = backend.scan("users").unwrap();
    assert_eq!(rows.len(), 100);
}

#[test]
fn test_pax_scan_projected() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let rows = backend
        .scan_projected("users", &["name".into(), "age".into()])
        .unwrap();
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0].values.len(), 2);
}

#[test]
fn test_pax_update() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    backend.insert("users", 1, make_user_values(1)).unwrap();
    for i in 2..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    let mut updates = HashMap::new();
    updates.insert("name".into(), serde_json::json!("updated_user"));
    backend.update("users", 1, updates).unwrap();
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("updated_user"));
}

#[test]
fn test_pax_delete() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..2000i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    backend.delete("users", 500).unwrap();
    assert!(backend.get("users", 500).unwrap().is_none());
    let rows = backend.scan("users").unwrap();
    assert_eq!(rows.len(), 1999);
}

#[test]
fn test_pax_scan_filtered() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    for i in 0..100i64 {
        let mut vals = make_user_values(i);
        if i % 2 == 0 {
            vals.insert("status".into(), serde_json::json!("inactive"));
        }
        backend.insert("users", i, vals).unwrap();
    }
    let mut filters = HashMap::new();
    filters.insert("status".into(), serde_json::json!("inactive"));
    let rows = backend.scan_filtered("users", &filters).unwrap();
    assert_eq!(rows.len(), 50);
}

#[test]
fn test_pax_batch_insert() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();
    let rows: Vec<(i64, HashMap<String, Value>)> =
        (0..5000i64).map(|i| (i, make_user_values(i))).collect();
    backend.insert_many("users", &rows).unwrap();
    let all = backend.scan("users").unwrap();
    assert_eq!(all.len(), 5000);
    let row = backend.get("users", 2500).unwrap().unwrap();
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_2500"));
}

#[test]
fn test_pax_secure_column_chunk_persist_and_load() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: ENV_LOCK 互斥锁确保同一时间只有一个测试修改环境变量，
    // 避免了多线程环境变量操作的数据竞争，因此 unsafe 调用是安全的。
    unsafe {
        std::env::set_var("PKSDB_SM4_KEY", "0123456789abcdef0123456789abcdef");
        std::env::set_var("PKSDB_SECURE_RECORD", "1");
        std::env::set_var("PKSDB_SECURE_PAX", "1");
        std::env::set_var("PKSDB_CRYPTO_PROVIDER", "internal");
    }

    let dir = tempfile::tempdir().unwrap();
    let backend = PaxBackend::new();
    let entity = make_test_entity();
    backend.create_table(&entity).unwrap();
    for i in 0..2i64 {
        backend.insert("users", i, make_user_values(i)).unwrap();
    }
    backend.save(dir.path()).unwrap();

    let pax_path = dir.path().join("users.pax");
    let bytes = std::fs::read(&pax_path).unwrap();
    assert!(bytes.windows(4).any(|w| w == b"PKSC"));

    let table = super::utils::load_table_from_file(&pax_path, &entity).unwrap();
    let rows = table.scan_all();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].get("name").unwrap().as_str(), Some("user_1"));

    // SAFETY: 仍持有 ENV_LOCK 互斥锁保护，环境变量清理操作安全。
    unsafe {
        std::env::remove_var("PKSDB_SECURE_PAX");
        std::env::remove_var("PKSDB_SECURE_RECORD");
        std::env::remove_var("PKSDB_CRYPTO_PROVIDER");
        std::env::remove_var("PKSDB_SM4_KEY");
    }
}

#[test]
fn test_pax_bitcask_insert_get() {
    let backend = PaxBackend::new();
    backend.create_table(&make_test_entity()).unwrap();

    // insert_binary 现在走 bitcask 热区，不再走原 WAL+micro_batch 路径。
    let values = [
        CompactValue::I64(1),
        CompactValue::String("user_1".into()),
        CompactValue::I64(26),
        CompactValue::F64(50100.0),
        CompactValue::String("active".into()),
    ];
    backend.insert_binary("users", 1, &values).unwrap();

    // get 先查 bitcask 热区，预期直接命中。
    let row = backend.get("users", 1).unwrap().unwrap();
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
}
