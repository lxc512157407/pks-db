//! filtered_scan.rs 覆盖率测试 — BitcaskBackend 过滤扫描
//!
//! 对标 src/storage/bitcask_backend/scan/filtered_scan.rs：
//! - scan_filtered_impl(table, filters: &[(&str, &Value)]) — tuple 入口
//! - scan_filtered_hashmap_impl(table, filters: &HashMap) — HashMap 入口（trait 走此路径）
//! - scan_filtered_binary_impl(table, filters: &[(String, CompactValue)]) — 二进制快路径
//!
//! 由于三个 impl 都是 pub(crate)，集成测试通过 StorageBackend::scan_filtered trait
//! 方法间接覆盖 scan_filtered_hashmap_impl；同时通过 executor select 路径覆盖更多场景。
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::{json, Value};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};

// ============================================================
// helpers
// ============================================================

fn make_backend() -> BitcaskBackend {
    BitcaskBackend::open_memory().expect("创建 BitcaskBackend 失败")
}

fn make_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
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
                name: "active".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn setup_backend_with_data(table: &str) -> Arc<BitcaskBackend> {
    let backend = Arc::new(make_backend());
    backend.create_table(&make_entity(table)).expect("建表失败");
    // 插入 5 行测试数据
    let rows = vec![
        (1i64, "alice", 20i64, true),
        (2, "bob", 25, true),
        (3, "carol", 30, false),
        (4, "dave", 25, true),
        (5, "eve", 35, false),
    ];
    for (id, name, age, active) in rows {
        let data: HashMap<String, Value> = [
            ("id".to_string(), json!(id)),
            ("name".to_string(), json!(name)),
            ("age".to_string(), json!(age)),
            ("active".to_string(), json!(active)),
        ]
        .into_iter()
        .collect();
        backend
            .insert(table, id, data)
            .expect("插入应成功");
    }
    backend
}

fn make_executor_with_data(table: &str) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> = setup_backend_with_data(table);
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(table.to_string(), make_entity(table));
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn select_with_filters(table: &str, filters: Vec<(&str, Value)>) -> DsqpRequest {
    let mut req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    };
    for (k, v) in filters {
        req.filters.insert(k.to_string(), v);
    }
    req
}

// ═══════════════════════════════════════════════════════════════
// 空过滤路径 — scan_filtered_hashmap_impl 中 filters.is_empty() 分支
// ═══════════════════════════════════════════════════════════════

/// 空 filter 应等价于 scan_impl，返回全表。
#[test]
fn scan_filtered_empty_filters_returns_all_rows() {
    let table = "users_empty";
    let backend = setup_backend_with_data(table);
    let filters = HashMap::new();
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("空过滤扫描应成功");
    assert_eq!(rows.len(), 5, "空过滤应返回所有 5 行");
}

// ═══════════════════════════════════════════════════════════════
// 单条件过滤路径
// ═══════════════════════════════════════════════════════════════

/// 单条件过滤：name = "alice"，应只返回 1 行。
#[test]
fn scan_filtered_single_string_match() {
    let table = "users_s1";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("alice"));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("过滤扫描应成功");
    assert_eq!(rows.len(), 1, "name=alice 应只匹配 1 行");
    assert_eq!(rows[0].key, 1, "应为主键 1");
}

/// 单条件过滤：age = 25，应返回 2 行（bob、dave）。
#[test]
fn scan_filtered_single_int_match_multiple() {
    let table = "users_s2";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("过滤扫描应成功");
    assert_eq!(rows.len(), 2, "age=25 应匹配 2 行");
    let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![2, 4], "应为 bob(2) 和 dave(4)");
}

/// 单条件过滤：active = true，应返回 3 行。
#[test]
fn scan_filtered_single_bool_match() {
    let table = "users_s3";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("active".to_string(), json!(true));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("过滤扫描应成功");
    assert_eq!(rows.len(), 3, "active=true 应匹配 3 行");
}

/// 单条件过滤无匹配：name = "nonexistent"，应返回 0 行。
#[test]
fn scan_filtered_single_no_match() {
    let table = "users_s4";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("nonexistent"));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("过滤扫描应成功");
    assert!(rows.is_empty(), "无匹配应返回空");
}

// ═══════════════════════════════════════════════════════════════
// 多条件过滤路径 — filters.len() > 1
// ═══════════════════════════════════════════════════════════════

/// 多条件 AND：age=25 AND active=true，应返回 2 行（bob、dave 都 active=true）。
#[test]
fn scan_filtered_multi_condition_and() {
    let table = "users_m1";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    filters.insert("active".to_string(), json!(true));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("多条件扫描应成功");
    assert_eq!(rows.len(), 2, "age=25 AND active=true 应匹配 2 行");
}

/// 多条件 AND：age=30 AND active=false，应只匹配 carol。
#[test]
fn scan_filtered_multi_condition_strict() {
    let table = "users_m2";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30));
    filters.insert("active".to_string(), json!(false));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("多条件扫描应成功");
    assert_eq!(rows.len(), 1, "age=30 AND active=false 应匹配 1 行");
    assert_eq!(rows[0].key, 3, "应为 carol(3)");
}

/// 多条件 AND 无匹配：age=25 AND active=false（dave/bob 都 active=true）。
#[test]
fn scan_filtered_multi_condition_no_match() {
    let table = "users_m3";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    filters.insert("active".to_string(), json!(false));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("多条件扫描应成功");
    assert!(rows.is_empty(), "age=25 AND active=false 无匹配");
}

// ═══════════════════════════════════════════════════════════════
// 边界场景
// ═══════════════════════════════════════════════════════════════

/// 不存在的字段过滤：filter 在 HashMap 但表无此列 → 应返回 0 行（filter_rows 视为不匹配）。
#[test]
fn scan_filtered_nonexistent_field_returns_empty() {
    let table = "users_e1";
    let backend = setup_backend_with_data(table);
    let mut filters = HashMap::new();
    filters.insert("nonexistent_col".to_string(), json!("any"));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("扫描应成功");
    assert!(rows.is_empty(), "不存在的字段过滤应返回空");
}

/// 空表 + 非空 filter，应返回 0 行。
#[test]
fn scan_filtered_empty_table_with_filter() {
    let table = "users_empty_table";
    let backend = make_backend();
    backend.create_table(&make_entity(table)).expect("建表失败");
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("any"));
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("空表扫描应成功");
    assert!(rows.is_empty(), "空表过滤应返回空");
}

/// 空表 + 空 filter，应返回 0 行（走 scan_impl 短路）。
#[test]
fn scan_filtered_empty_table_no_filter() {
    let table = "users_empty_no_filter";
    let backend = make_backend();
    backend.create_table(&make_entity(table)).expect("建表失败");
    let filters = HashMap::new();
    let rows = backend
        .scan_filtered(table, &filters)
        .expect("空表空过滤应成功");
    assert!(rows.is_empty(), "空表应返回空");
}

/// 不存在的表名 — scan_impl 内部对不存在表应返回空（不 panic）。
#[test]
fn scan_filtered_nonexistent_table_returns_empty() {
    let backend = make_backend();
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("any"));
    let rows = backend
        .scan_filtered("nonexistent_table_xyz", &filters)
        .expect("不存在表扫描应返回空而非 panic");
    assert!(rows.is_empty(), "不存在表应返回空");
}

// ═══════════════════════════════════════════════════════════════
// 通过 executor select 路径覆盖（与 select.rs 协同）
// ═══════════════════════════════════════════════════════════════

/// 通过 executor select + filters 走 scan_filtered 路径。
#[test]
fn executor_select_with_filter_uses_scan_filtered() {
    let table = "users_exec";
    let exec = make_executor_with_data(table);
    let req = select_with_filters(table, vec![("age", json!(25))]);
    let resp = exec.execute_select(&req).expect("executor select 应成功");
    assert_eq!(resp.data.len(), 2, "age=25 应匹配 2 行");
}

/// 通过 executor select 无 filter → 全表扫描（不走 scan_filtered，但对照基准）。
#[test]
fn executor_select_no_filter_returns_all() {
    let table = "users_exec_all";
    let exec = make_executor_with_data(table);
    let req = select_req(table);
    let resp = exec.execute_select(&req).expect("executor select 应成功");
    assert_eq!(resp.data.len(), 5, "无过滤应返回 5 行");
}

fn select_req(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        ..Default::default()
    }
}

/// executor select + 多条件 filter。
#[test]
fn executor_select_with_multiple_filters() {
    let table = "users_exec_multi";
    let exec = make_executor_with_data(table);
    let req = select_with_filters(
        table,
        vec![("age", json!(25)), ("active", json!(true))],
    );
    let resp = exec.execute_select(&req).expect("executor select 应成功");
    assert_eq!(resp.data.len(), 2, "age=25 AND active=true 应匹配 2 行");
}

/// executor select + 字符串 filter。
#[test]
fn executor_select_with_string_filter() {
    let table = "users_exec_str";
    let exec = make_executor_with_data(table);
    let req = select_with_filters(table, vec![("name", json!("carol"))]);
    let resp = exec.execute_select(&req).expect("executor select 应成功");
    assert_eq!(resp.data.len(), 1, "name=carol 应匹配 1 行");
}

/// executor select + 无匹配 filter。
#[test]
fn executor_select_with_no_match_filter() {
    let table = "users_exec_nomatch";
    let exec = make_executor_with_data(table);
    let req = select_with_filters(table, vec![("name", json!("zzz"))]);
    let resp = exec.execute_select(&req).expect("executor select 应成功");
    assert!(resp.data.is_empty(), "无匹配应返回空");
}

// ═══════════════════════════════════════════════════════════════
// scan_filtered_impl — tuple slice 入口（L15-30, 16 lines）
// ═══════════════════════════════════════════════════════════════

/// scan_filtered_impl 空切片 → 走 scan_impl 短路返回全表。
#[test]
fn scan_filtered_impl_empty_slice_returns_all() {
    let table = "users_sfi_empty";
    let backend = setup_backend_with_data(table);
    let filters: &[(&str, &Value)] = &[];
    let rows = backend
        .scan_filtered_impl(table, filters)
        .expect("空切片扫描应成功");
    assert_eq!(rows.len(), 5, "空切片应返回所有 5 行");
}

/// scan_filtered_impl 单条件过滤：name = "alice"。
#[test]
fn scan_filtered_impl_single_filter() {
    let table = "users_sfi_single";
    let backend = setup_backend_with_data(table);
    let v = json!("alice");
    let filters: &[(&str, &Value)] = &[("name", &v)];
    let rows = backend
        .scan_filtered_impl(table, filters)
        .expect("过滤扫描应成功");
    assert_eq!(rows.len(), 1, "name=alice 应只匹配 1 行");
    assert_eq!(rows[0].key, 1);
}

/// scan_filtered_impl 多条件过滤：age=25 AND active=true。
#[test]
fn scan_filtered_impl_multi_filters() {
    let table = "users_sfi_multi";
    let backend = setup_backend_with_data(table);
    let v1 = json!(25);
    let v2 = json!(true);
    let filters: &[(&str, &Value)] = &[("age", &v1), ("active", &v2)];
    let rows = backend
        .scan_filtered_impl(table, filters)
        .expect("多条件扫描应成功");
    assert_eq!(rows.len(), 2, "age=25 AND active=true 应匹配 2 行");
}

/// scan_filtered_impl 无匹配 → 空结果。
#[test]
fn scan_filtered_impl_no_match() {
    let table = "users_sfi_none";
    let backend = setup_backend_with_data(table);
    let v = json!("nonexistent");
    let filters: &[(&str, &Value)] = &[("name", &v)];
    let rows = backend
        .scan_filtered_impl(table, filters)
        .expect("扫描应成功");
    assert!(rows.is_empty(), "无匹配应返回空");
}

// ═══════════════════════════════════════════════════════════════
// scan_filtered_binary_impl — 二进制快路径（L47-78, 32 lines）
// ═══════════════════════════════════════════════════════════════

/// scan_filtered_binary_impl 空 filters → 走 scan_impl 短路。
#[test]
fn scan_filtered_binary_empty_returns_all() {
    let table = "users_bin_empty";
    let backend = setup_backend_with_data(table);
    let filters: &[(String, CompactValue)] = &[];
    let rows = backend
        .scan_filtered_binary_impl(table, filters)
        .expect("空二进制过滤应成功");
    assert_eq!(rows.len(), 5, "空过滤器应返回所有 5 行");
}

/// scan_filtered_binary_impl 单条件字符串过滤：name = "alice"。
#[test]
fn scan_filtered_binary_single_string() {
    let table = "users_bin_str";
    let backend = setup_backend_with_data(table);
    let filters = vec![("name".to_string(), CompactValue::from("alice"))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("二进制过滤应成功");
    assert_eq!(rows.len(), 1, "name=alice 应只匹配 1 行");
    assert_eq!(rows[0].key, 1);
}

/// scan_filtered_binary_impl 单条件整数过滤：age = 25。
#[test]
fn scan_filtered_binary_single_int() {
    let table = "users_bin_int";
    let backend = setup_backend_with_data(table);
    let filters = vec![("age".to_string(), CompactValue::from(25i64))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("二进制过滤应成功");
    assert_eq!(rows.len(), 2, "age=25 应匹配 2 行");
}

/// scan_filtered_binary_impl 单条件布尔过滤：active = true。
#[test]
fn scan_filtered_binary_single_bool() {
    let table = "users_bin_bool";
    let backend = setup_backend_with_data(table);
    let filters = vec![("active".to_string(), CompactValue::from(Value::from(true)))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("二进制过滤应成功");
    assert_eq!(rows.len(), 3, "active=true 应匹配 3 行");
}

/// scan_filtered_binary_impl 多条件 AND。
#[test]
fn scan_filtered_binary_multi_and() {
    let table = "users_bin_multi";
    let backend = setup_backend_with_data(table);
    let filters = vec![
        ("age".to_string(), CompactValue::from(25i64)),
        ("active".to_string(), CompactValue::from(Value::from(true))),
    ];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("多条件二进制过滤应成功");
    assert_eq!(rows.len(), 2, "age=25 AND active=true 应匹配 2 行");
}

/// scan_filtered_binary_impl 无匹配 → 空结果。
#[test]
fn scan_filtered_binary_no_match() {
    let table = "users_bin_none";
    let backend = setup_backend_with_data(table);
    let filters = vec![("name".to_string(), CompactValue::from("zzz"))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("二进制过滤应成功");
    assert!(rows.is_empty(), "无匹配应返回空");
}

/// scan_filtered_binary_impl 不存在的字段 → 空结果。
#[test]
fn scan_filtered_binary_nonexistent_field() {
    let table = "users_bin_nonexist";
    let backend = setup_backend_with_data(table);
    let filters = vec![("nonexistent_col".to_string(), CompactValue::from(42i64))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("扫描应成功");
    assert!(rows.is_empty(), "不存在的字段应返回空");
}

/// scan_filtered_binary_impl 空表 + 非空 filter → 空结果。
#[test]
fn scan_filtered_binary_empty_table() {
    let table = "users_bin_empty_table";
    let backend = make_backend();
    backend.create_table(&make_entity(table)).expect("建表失败");
    let filters = vec![("name".to_string(), CompactValue::from("any"))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("空表扫描应成功");
    assert!(rows.is_empty(), "空表应返回空");
}

/// scan_filtered_binary_impl 返回结果按键排序。
#[test]
fn scan_filtered_binary_results_sorted_by_key() {
    let table = "users_bin_sort";
    let backend = setup_backend_with_data(table);
    let filters = vec![("active".to_string(), CompactValue::from(Value::from(true)))];
    let rows = backend
        .scan_filtered_binary_impl(table, &filters)
        .expect("扫描应成功");
    let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
    let mut expected = keys.clone();
    expected.sort_unstable();
    assert_eq!(keys, expected, "结果应按键升序排列");
}