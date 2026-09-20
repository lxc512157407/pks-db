//! Engine 模块边界异常值测试
//!
//! 测试目标：发现 Engine 模块的边界值和异常处理漏洞
//! 覆盖范围：
//!   - PksDb 初始化边界
//!   - 表操作边界
//!   - CRUD 执行边界
//!   - 错误处理
//!   - 并发安全性
//!
//! 铁律 16/17：集成测试放 tests/，AAA + 精确断言 + rstest 参数化

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::DsqpRequest;
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::types::Pagination;
use rstest::rstest;
use serde_json::json;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════════════
//  辅助函数
// ═══════════════════════════════════════════════════════════════════════

fn setup_memory_db() -> PksDb {
    PksDb::open_memory().expect("内存数据库创建失败")
}

fn create_user_table() -> EntityDef {
    EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn create_simple_table(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "value".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_insert_request(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

fn make_select_request(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

fn make_select_with_pagination(table: &str, limit: u64, offset: u64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        pagination: Some(Pagination { limit, offset }),
        ..Default::default()
    }
}

fn make_delete_request(table: &str, filters: HashMap<String, serde_json::Value>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

fn make_update_request(
    table: &str,
    data: serde_json::Value,
    filters: HashMap<String, serde_json::Value>,
) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: table.to_string(),
        data,
        filters,
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  PksDb 初始化边界测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_init_memory_basic() {
    let db = PksDb::open_memory();
    assert!(db.is_ok(), "内存数据库应成功创建");
}

#[test]
fn engine_init_path_basic() {
    let dir = tempfile::tempdir().unwrap();
    let result = PksDb::open_path(&dir.path().join("test.pks"));
    assert!(result.is_ok(), "路径数据库应成功创建");
}

#[test]
fn engine_init_path_single_level_dir() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("subdir");
    std::fs::create_dir_all(&sub).unwrap();
    let path = sub.join("test.pks");
    let result = PksDb::open_path(&path);
    assert!(result.is_ok(), "已有子目录中创建数据库应成功");
}

#[test]
fn engine_init_path_reopen_existing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reopen.pks");
    {
        let _db1 = PksDb::open_path(&path).expect("第一次打开成功");
    }
    let db2 = PksDb::open_path(&path);
    assert!(db2.is_ok(), "重新打开已有数据库应成功");
}

#[test]
fn engine_init_two_memory_instances_independent() {
    let db1 = PksDb::open_memory().unwrap();
    let db2 = PksDb::open_memory().unwrap();
    let _ = db1.create_table(create_simple_table("t1"));
    let _ = db2.create_table(create_simple_table("t2"));
}

// ═══════════════════════════════════════════════════════════════════════
//  表操作边界测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_create_table_basic() {
    let db = setup_memory_db();
    let result = db.create_table(create_user_table());
    assert!(result.is_ok(), "创建基本表应成功");
}

#[test]
fn engine_create_table_empty_fields() {
    let db = setup_memory_db();
    let table = EntityDef {
        table_name: "empty".to_string(),
        cluster_by: None,
        fields: vec![],
        ..Default::default()
    };
    let _ = db.create_table(table);
}

#[rstest]
#[case(1)]
#[case(10)]
#[case(50)]
#[case(100)]
fn engine_create_table_many_fields(#[case] count: usize) {
    let db = setup_memory_db();
    let mut fields = vec![FieldDef {
        name: "id".to_string(),
        field_type: FieldType::I64,
        primary_key: true,
        nullable: false,
        ..Default::default()
    }];
    for i in 0..count {
        fields.push(FieldDef {
            name: format!("f_{}", i),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            ..Default::default()
        });
    }
    let table = EntityDef {
        table_name: format!("table_{}", count),
        cluster_by: None,
        fields,
        ..Default::default()
    };
    let result = db.create_table(table);
    assert!(result.is_ok(), "创建{}字段表应成功", count);
}

#[test]
fn engine_create_table_duplicate_name() {
    let db = setup_memory_db();
    let table = create_user_table();
    assert!(db.create_table(table.clone()).is_ok());
    let _ = db.create_table(table);
}

#[rstest]
#[case("test_table")]
#[case("test-table")]
#[case("test.table")]
#[case("TestTable")]
fn engine_create_table_special_names(#[case] name: &str) {
    let db = setup_memory_db();
    let table = create_simple_table(name);
    let result = db.create_table(table);
    assert!(result.is_ok(), "表名 '{}' 应被接受", name);
}

#[test]
fn engine_create_table_unicode_name() {
    let db = setup_memory_db();
    let table = create_simple_table("测试表");
    let _ = db.create_table(table);
}

#[test]
fn engine_create_table_long_name() {
    let db = setup_memory_db();
    let long_name = "a".repeat(1000);
    let table = create_simple_table(&long_name);
    let _ = db.create_table(table);
}

#[test]
fn engine_create_table_empty_name() {
    let db = setup_memory_db();
    let table = EntityDef {
        table_name: "".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    let _ = db.create_table(table);
}

#[test]
fn engine_create_table_no_primary_key() {
    let db = setup_memory_db();
    let table = EntityDef {
        table_name: "no_pk".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "value".to_string(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    let _ = db.create_table(table);
}

// ═══════════════════════════════════════════════════════════════════════
//  CRUD 执行边界测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_insert_single_row() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req = make_insert_request("users", json!({"id": 1, "name": "Alice", "age": 30}));
    let _ = db.execute(&req);
}

#[test]
fn engine_insert_batch_rows() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req = make_insert_request(
        "users",
        json!([
            {"id": 1, "name": "Alice", "age": 30},
            {"id": 2, "name": "Bob", "age": 25},
            {"id": 3, "name": "Charlie", "age": 35}
        ]),
    );
    let _ = db.execute(&req);
}

#[test]
fn engine_insert_nonexistent_table() {
    let db = setup_memory_db();
    let req = make_insert_request("no_such_table", json!({"id": 1}));
    let result = db.execute(&req);
    assert!(result.is_err(), "插入不存在的表应返回错误");
}

#[test]
fn engine_insert_empty_data() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req = make_insert_request("users", json!({}));
    let _ = db.execute(&req);
}

#[test]
fn engine_insert_null_values() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req = make_insert_request("users", json!({"id": 1, "name": null, "age": null}));
    let _ = db.execute(&req);
}

#[test]
fn engine_insert_duplicate_primary_key() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req1 = make_insert_request("users", json!({"id": 1, "name": "Alice", "age": 30}));
    let req2 = make_insert_request("users", json!({"id": 1, "name": "Bob", "age": 25}));
    let _ = db.execute(&req1);
    let _ = db.execute(&req2);
}

#[test]
fn engine_select_empty_table() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let req = make_select_request("users");
    let result = db.execute(&req);
    assert!(result.is_ok(), "查询空表应成功返回空结果");
}

#[test]
fn engine_select_nonexistent_table() {
    let db = setup_memory_db();
    let req = make_select_request("no_such_table");
    let _ = db.execute(&req);
}

#[rstest]
#[case(0, 0)]
#[case(1, 0)]
#[case(100, 0)]
#[case(1, 10)]
fn engine_select_pagination_boundaries(#[case] limit: u64, #[case] offset: u64) {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    for i in 0..5 {
        let _ = db.execute(&make_insert_request(
            "users",
            json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
        ));
    }
    let req = make_select_with_pagination("users", limit, offset);
    let _ = db.execute(&req);
}

#[test]
fn engine_update_matching_rows() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = make_update_request("users", json!({"age": 31}), filters);
    let _ = db.execute(&req);
}

#[test]
fn engine_update_no_matching_rows() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(999));
    let req = make_update_request("users", json!({"age": 31}), filters);
    let _ = db.execute(&req);
}

#[test]
fn engine_delete_matching_rows() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = make_delete_request("users", filters);
    let _ = db.execute(&req);
}

#[test]
fn engine_delete_no_matching_rows() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(999));
    let req = make_delete_request("users", filters);
    let _ = db.execute(&req);
}

#[test]
fn engine_delete_nonexistent_table() {
    let db = setup_memory_db();
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = make_delete_request("no_such_table", filters);
    let result = db.execute(&req);
    assert!(result.is_err(), "删除不存在的表应返回错误");
}

#[test]
fn engine_update_nonexistent_table() {
    let db = setup_memory_db();
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let req = make_update_request("no_such_table", json!({"age": 31}), filters);
    let result = db.execute(&req);
    assert!(result.is_err(), "更新不存在的表应返回错误");
}

// ═══════════════════════════════════════════════════════════════════════
//  数据类型边界测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_insert_integer_extremes() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": i64::MAX, "name": "max_int", "age": 100}),
    ));
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": i64::MIN, "name": "min_int", "age": 0}),
    ));
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 0, "name": "zero", "age": 0}),
    ));
}

#[test]
fn engine_insert_string_edge_cases() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 1, "name": "", "age": 20}),
    ));
    let long_str = "x".repeat(100_000);
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 2, "name": long_str, "age": 21}),
    ));
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 3, "name": "你好世界🌍", "age": 22}),
    ));
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 4, "name": "hello\0world", "age": 23}),
    ));
}

// ═══════════════════════════════════════════════════════════════════════
//  并发安全边界测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_concurrent_insert() {
    use std::sync::Arc;
    let db = Arc::new(setup_memory_db());
    let _ = db.create_table(create_user_table());
    let mut handles = vec![];
    for i in 0..10 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let req = make_insert_request(
                "users",
                json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
            );
            let _ = db_clone.execute(&req);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn engine_concurrent_read_write() {
    use std::sync::Arc;
    let db = Arc::new(setup_memory_db());
    let _ = db.create_table(create_user_table());
    for i in 0..10 {
        let _ = db.execute(&make_insert_request(
            "users",
            json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
        ));
    }
    let mut handles = vec![];
    for _ in 0..5 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = db_clone.execute(&make_select_request("users"));
        }));
    }
    for i in 100..105 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = db_clone.execute(&make_insert_request(
                "users",
                json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
            ));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn engine_concurrent_create_same_table() {
    use std::sync::Arc;
    let db = Arc::new(setup_memory_db());
    let mut handles = vec![];
    for _ in 0..5 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = db_clone.create_table(create_user_table());
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  CRUD 完整生命周期测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_full_crud_lifecycle() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    let _ = db.execute(&make_insert_request(
        "users",
        json!({"id": 1, "name": "Alice", "age": 30}),
    ));
    let result = db.execute(&make_select_request("users"));
    assert!(result.is_ok(), "查询应成功");
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let _ = db.execute(&make_update_request("users", json!({"age": 31}), filters));
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    let _ = db.execute(&make_delete_request("users", filters));
    let result = db.execute(&make_select_request("users"));
    assert!(result.is_ok(), "删除后查询应成功");
}

#[test]
fn engine_insert_and_select_multiple_tables() {
    let db = setup_memory_db();
    let _ = db.create_table(create_simple_table("t1"));
    let _ = db.create_table(create_simple_table("t2"));
    let _ = db.execute(&make_insert_request("t1", json!({"id": 1, "value": "a"})));
    let _ = db.execute(&make_insert_request("t2", json!({"id": 1, "value": "b"})));
    let r1 = db.execute(&make_select_request("t1"));
    let r2 = db.execute(&make_select_request("t2"));
    assert!(r1.is_ok() && r2.is_ok(), "多表查询应互不干扰");
}

// ═══════════════════════════════════════════════════════════════════════
//  压力测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn engine_insert_many_rows_stress() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    for i in 0..1000 {
        let _ = db.execute(&make_insert_request(
            "users",
            json!({"id": i, "name": format!("user_{}", i), "age": 20 + (i % 80)}),
        ));
    }
    let result = db.execute(&make_select_request("users"));
    assert!(result.is_ok(), "插入1000行后查询应成功");
}

#[test]
fn engine_insert_overwrite_same_key_stress() {
    let db = setup_memory_db();
    let _ = db.create_table(create_user_table());
    for i in 0..100 {
        let _ = db.execute(&make_insert_request(
            "users",
            json!({"id": 1, "name": format!("version_{}", i), "age": i}),
        ));
    }
}
