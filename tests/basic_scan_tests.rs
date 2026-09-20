//! basic_scan.rs 覆盖率测试 — BitcaskBackend 基础扫描

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

fn make_backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().expect("创建 BitcaskBackend 失败")
}

fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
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
                name: "city".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn setup_backend_with_data(table: &str) -> Arc<BitcaskBackend> {
    let backend = Arc::new(make_backend());
    backend.create_table(&make_entity(table)).expect("建表失败");
    let rows = vec![
        (1i64, "alice", 20i64, "NYC"),
        (2, "bob", 25, "LA"),
        (3, "carol", 30, "SF"),
        (4, "dave", 25, "NYC"),
        (5, "eve", 35, "LA"),
    ];
    for (id, name, age, city) in rows {
        let data: HashMap<String, Value> = [
            ("id".to_string(), json!(id)),
            ("name".to_string(), json!(name)),
            ("age".to_string(), json!(age)),
            ("city".to_string(), json!(city)),
        ]
        .into_iter()
        .collect();
        backend.insert(table, id, data).expect("插入应成功");
    }
    backend
}

// === scan_impl ===

#[test]
fn scan_impl_empty_table_returns_empty() {
    let backend = Arc::new(make_backend());
    backend
        .create_table(&make_entity("empty_table"))
        .expect("建表失败");
    let result = backend.scan("empty_table").expect("scan 失败");
    assert!(result.is_empty());
}

#[test]
fn scan_impl_returns_all_rows_sorted() {
    let table = "scan_full";
    let backend = setup_backend_with_data(table);
    let result = backend.scan(table).expect("scan 失败");
    assert_eq!(result.len(), 5);
    assert_eq!(result[0].key, 1);
    assert_eq!(result[1].key, 2);
    assert_eq!(result[2].key, 3);
    assert_eq!(result[3].key, 4);
    assert_eq!(result[4].key, 5);
}

#[test]
fn scan_impl_returns_all_fields() {
    let table = "scan_fields";
    let backend = setup_backend_with_data(table);
    let result = backend.scan(table).expect("scan 失败");
    assert_eq!(result.len(), 5);
    assert_eq!(result[0].field_names.len(), 4);
}

// === scan_projected_impl ===

#[test]
fn scan_projected_empty_fields_equals_scan_impl() {
    let table = "proj_empty";
    let backend = setup_backend_with_data(table);
    let projected = backend
        .scan_projected(table, &[])
        .expect("scan_projected 失败");
    let full = backend.scan(table).expect("scan 失败");
    assert_eq!(projected.len(), full.len());
}

#[test]
fn scan_projected_nonexistent_fields_returns_empty() {
    let table = "proj_nonexist";
    let backend = setup_backend_with_data(table);
    let result = backend
        .scan_projected(table, &["xyz".to_string(), "nonexist".to_string()])
        .expect("scan_projected 失败");
    assert!(result.is_empty());
}

#[test]
fn scan_projected_returns_only_requested_fields() {
    let table = "proj_normal";
    let backend = setup_backend_with_data(table);
    let result = backend
        .scan_projected(table, &["name".to_string(), "city".to_string()])
        .expect("scan_projected 失败");
    assert_eq!(result.len(), 5);
    assert_eq!(result[0].field_names.len(), 2);
    assert!(result[0].field_names.contains(&"name".to_string()));
    assert!(result[0].field_names.contains(&"city".to_string()));
}

#[test]
fn scan_projected_zero_capacity_returns_empty() {
    let backend = Arc::new(make_backend());
    backend
        .create_table(&make_entity("empty_proj"))
        .expect("建表失败");
    let result = backend
        .scan_projected("empty_proj", &["name".to_string()])
        .expect("scan_projected 失败");
    assert!(result.is_empty());
}

#[test]
fn scan_projected_partial_fields_filters_nonexistent() {
    let table = "proj_partial";
    let backend = setup_backend_with_data(table);
    let result = backend
        .scan_projected(table, &["name".to_string(), "xyz".to_string()])
        .expect("scan_projected 失败");
    assert_eq!(result.len(), 5);
    assert_eq!(result[0].field_names.len(), 1);
    assert_eq!(result[0].field_names[0], "name");
}

#[test]
fn scan_projected_single_field() {
    let table = "proj_single";
    let backend = setup_backend_with_data(table);
    let result = backend
        .scan_projected(table, &["age".to_string()])
        .expect("scan_projected 失败");
    assert_eq!(result.len(), 5);
    assert_eq!(result[0].field_names.len(), 1);
    assert_eq!(result[0].field_names[0], "age");
}

// === scan_raw_impl ===
//
// scan_raw_impl 有两条路径：
//   - 快路径（L86-90）：secure_provider 为 None 且 scan_raw_direct 返回 Ok 时直接返回。
//     create_table 会对 I64 主键的表自动调用 enable_direct_index，因此 open_memory()
//     + create_table(I64 pk) + insert 即走快路径。
//   - 慢路径（L91-114）：基于 for_each_value 遍历 live value 视图，按格式字节分两条分支：
//       * bincode 分支（L96-104）：FORMAT_BINCODE 前缀，从 [1..9] 取 key、[9..] 取 raw。
//       * json   分支（L105-110）：合法 JSON 且含 i64 key 字段时保留全量字节（兼容旧数据）。
//     open_memory_secure_for_test() 会注入 secure_provider，强制走慢路径。

#[test]
fn scan_raw_empty_table_returns_empty() {
    let backend = Arc::new(make_backend());
    backend
        .create_table(&make_entity("empty_raw"))
        .expect("建表失败");
    let result = backend.scan_raw("empty_raw").expect("scan_raw 失败");
    assert!(result.is_empty());
}

/// scan_raw 在无 secure_provider 的后端上应返回全部行、按 key 升序、raw 负载非空。
/// 注：内存引擎下 scan_raw_direct 返回 Err（无 mmap direct index），实际走慢路径，
/// 因此本例同时回归慢路径对 FORMAT_V2（schema-aware 写入）的处理。
#[test]
fn scan_raw_returns_all_rows_sorted() {
    let table = "raw_fast";
    let backend = setup_backend_with_data(table);
    let result = backend.scan_raw(table).expect("scan_raw 失败");

    assert_eq!(result.len(), 5, "scan_raw 应返回所有 5 行");
    assert_eq!(result[0].0, 1);
    assert_eq!(result[1].0, 2);
    assert_eq!(result[2].0, 3);
    assert_eq!(result[3].0, 4);
    assert_eq!(result[4].0, 5);
    // 慢路径返回的是 [FORMAT][key 8B] 之后的 payload，必须非空。
    assert!(
        result.iter().all(|(_, raw)| !raw.is_empty()),
        "raw 负载不应为空"
    );
}

/// scan_raw 返回的 key 集合必须与 scan() 的 key 集合一致（跨路径一致性）。
#[test]
fn scan_raw_keys_match_scan_keys() {
    let table = "raw_fast_keys";
    let backend = setup_backend_with_data(table);
    let raw_keys: Vec<i64> = backend
        .scan_raw(table)
        .expect("scan_raw 失败")
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let scan_keys: Vec<i64> = backend
        .scan(table)
        .expect("scan 失败")
        .into_iter()
        .map(|r| r.key)
        .collect();
    assert_eq!(raw_keys, scan_keys, "scan_raw 与 scan 的 key 视图必须一致");
}

/// 慢路径 bincode/v2 分支：open_memory_secure_for_test 注入 secure_provider，
/// 快路径条件 (secure_provider.is_none()) 失败，强制走 for_each_value 慢路径。
/// insert 经 serialize_row_safe 产出 FORMAT_V2 格式（schema 已注册），命中 FORMAT_V2 分支。
#[test]
fn scan_raw_slow_path_secure_returns_all_rows_sorted() {
    let table = "raw_slow_secure";
    let backend = Arc::new(BitcaskBackend::open_memory_secure_for_test().expect("创建后端失败"));
    backend.create_table(&make_entity(table)).expect("建表失败");
    let rows = vec![
        (10i64, "alice", 20i64, "NYC"),
        (20, "bob", 25, "LA"),
        (30, "carol", 30, "SF"),
    ];
    for (id, name, age, city) in rows {
        let data: HashMap<String, Value> = [
            ("id".to_string(), json!(id)),
            ("name".to_string(), json!(name)),
            ("age".to_string(), json!(age)),
            ("city".to_string(), json!(city)),
        ]
        .into_iter()
        .collect();
        backend.insert(table, id, data).expect("插入应成功");
    }

    let result = backend.scan_raw(table).expect("scan_raw 失败");

    assert_eq!(result.len(), 3, "scan_raw 慢路径应返回所有 3 行");
    assert_eq!(result[0].0, 10);
    assert_eq!(result[1].0, 20);
    assert_eq!(result[2].0, 30);
    assert!(
        result.iter().all(|(_, raw)| !raw.is_empty()),
        "raw 负载不应为空"
    );
}

/// 慢路径下 scan_raw 与 scan 的 key 视图一致性（跨路径回归）。
#[test]
fn scan_raw_slow_path_keys_match_scan_keys() {
    let table = "raw_slow_keys";
    let backend = Arc::new(BitcaskBackend::open_memory_secure_for_test().expect("创建后端失败"));
    backend.create_table(&make_entity(table)).expect("建表失败");
    for (id, name) in [(1i64, "a"), (2, "b"), (3, "c")] {
        let data: HashMap<String, Value> = [
            ("id".to_string(), json!(id)),
            ("name".to_string(), json!(name)),
            ("age".to_string(), json!(0)),
            ("city".to_string(), json!("X")),
        ]
        .into_iter()
        .collect();
        backend.insert(table, id, data).expect("插入应成功");
    }
    let raw_keys: Vec<i64> = backend
        .scan_raw(table)
        .expect("scan_raw 失败")
        .into_iter()
        .map(|(k, _)| k)
        .collect();
    let scan_keys: Vec<i64> = backend
        .scan(table)
        .expect("scan 失败")
        .into_iter()
        .map(|r| r.key)
        .collect();
    assert_eq!(
        raw_keys, scan_keys,
        "慢路径下 scan_raw 与 scan 的 key 必须一致"
    );
}
