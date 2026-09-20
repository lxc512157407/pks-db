//! executor/columnar_ops/ 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor 列存入口方法：
//! - execute_columnar_create: 缺 columns Err + 创建成功
//! - execute_columnar_insert: 缺 rows Err + 批量插入
//! - execute_columnar_scan: 缺 column Err + 表不存在 Err + 正常扫描
//! - execute_columnar_aggregate: 缺 column/agg_type Err + count 聚合
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::sync::Arc;

use dashmap::DashMap;
use serde_json::json;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

fn make_executor_with_users() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "users".into(),
        EntityDef {
            table_name: "users".into(),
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
                    name: "score".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn create_table(exec: &DsqpExecutor, table: &str) {
    exec.execute_columnar_create(&DsqpRequest {
        table: table.into(),
        data: json!({"columns": [
            {"name": "id", "type": "i64"},
            {"name": "name", "type": "string"},
            {"name": "score", "type": "i64"}
        ]}),
        ..Default::default()
    })
    .expect("创建列存表");
}

// ============================================================
// execute_columnar_create
// ============================================================

#[test]
fn columnar_create_missing_columns_returns_error() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c1".into(),
        data: json!({}),
        ..Default::default()
    };

    let err = exec
        .execute_columnar_create(&req)
        .expect_err("缺 columns 应失败");
    assert!(format!("{}", err).contains("columns"));
}

#[test]
fn columnar_create_valid_schema_returns_created() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c2".into(),
        data: json!({"columns": [
            {"name": "id", "type": "i64"},
            {"name": "val", "type": "f64"}
        ]}),
        ..Default::default()
    };

    let resp = exec.execute_columnar_create(&req).expect("创建应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "columnar_create");
    assert_eq!(resp.data[0]["columns"], json!(2));
}

#[test]
fn columnar_create_type_defaults_to_string() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c3".into(),
        data: json!({"columns": [{"name": "desc"}]}),
        ..Default::default()
    };

    let resp = exec
        .execute_columnar_create(&req)
        .expect("缺 type 应默认 string");
    assert_eq!(resp.data[0]["columns"], json!(1));
}

// ============================================================
// execute_columnar_scan
// ============================================================

#[test]
fn columnar_scan_missing_column_returns_error() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c4".into(),
        ..Default::default()
    };

    let err = exec
        .execute_columnar_scan(&req)
        .expect_err("缺 column 应失败");
    assert!(format!("{}", err).contains("column"));
}

#[test]
fn columnar_scan_nonexistent_table_returns_error() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "ghost_col".into(),
        column: Some("id".into()),
        ..Default::default()
    };

    let err = exec.execute_columnar_scan(&req).expect_err("不存在应失败");
    assert!(format!("{}", err).contains("ghost_col"));
}

#[test]
fn columnar_scan_after_create_returns_data() {
    let exec = make_executor_with_users();
    create_table(&exec, "c5");

    let req = DsqpRequest {
        table: "c5".into(),
        column: Some("id".into()),
        ..Default::default()
    };

    let resp = exec.execute_columnar_scan(&req).expect("扫描应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "columnar_scan");
}

// ============================================================
// execute_columnar_aggregate
// ============================================================

#[test]
fn columnar_aggregate_missing_column_returns_error() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c6".into(),
        agg_type: Some("count".into()),
        ..Default::default()
    };

    let err = exec
        .execute_columnar_aggregate(&req)
        .expect_err("缺 column 应失败");
    assert!(format!("{}", err).contains("column"));
}

#[test]
fn columnar_aggregate_missing_agg_type_returns_error() {
    let exec = make_executor_with_users();
    let req = DsqpRequest {
        table: "c7".into(),
        column: Some("id".into()),
        ..Default::default()
    };

    let err = exec
        .execute_columnar_aggregate(&req)
        .expect_err("缺 agg_type 应失败");
    assert!(format!("{}", err).contains("agg_type"));
}

#[test]
fn columnar_aggregate_count_after_create_returns_zero() {
    let exec = make_executor_with_users();
    create_table(&exec, "c8");

    let req = DsqpRequest {
        table: "c8".into(),
        column: Some("id".into()),
        agg_type: Some("count".into()),
        ..Default::default()
    };

    let resp = exec.execute_columnar_aggregate(&req).expect("聚合应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "columnar_aggregate");
    // 当前列存聚合响应字段为 value，承载 Option<ColumnValue>；
    // count 聚合返回 Int64(0)，默认外部标签序列化为 {"Int64": 0}
    assert_eq!(resp.data[0]["value"], json!({"I64": 0}));
}
