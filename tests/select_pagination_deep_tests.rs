//! Select 分页/排序/过滤深度测试 — 找数据查询bug
//!
//! 铁律 16/17：精确断言

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest, Pagination};
use serde_json::json;
use std::collections::HashMap;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦分页深度行为而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pag-deep-t")),
        None,
        || database.execute(req),
    )
}


fn setup_db_with_users() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            pks_db::entity::FieldDef {
                name: "id".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "name".to_string(),
                field_type: pks_db::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            pks_db::entity::FieldDef {
                name: "age".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });

    for i in 0..10 {
        let _ = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".to_string(),
            data: json!({"id": i, "name": format!("user_{}", i), "age": 20 + i}),
            ..Default::default()
        });
    }
    db
}

fn make_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        ..Default::default()
    }
}

fn make_select_pagination(limit: u64, offset: u64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        pagination: Some(Pagination { limit, offset }),
        ..Default::default()
    }
}

#[test]
fn select_all_returns_all_rows() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select()).unwrap();
    assert_eq!(resp.data.len(), 10, "应返回10条记录");
}

#[test]
fn select_limit_5_returns_5_rows() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select_pagination(5, 0)).unwrap();
    assert_eq!(resp.data.len(), 5, "limit=5 应返回5条");
}

#[test]
fn select_limit_0_returns_empty() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select_pagination(0, 0)).unwrap();
    assert_eq!(
        resp.data.len(),
        0,
        "limit=0 应返回空结果集（SQL 标准允许 LIMIT 0）"
    );
}

#[test]
fn select_limit_exceeds_total() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select_pagination(100, 0)).unwrap();
    assert_eq!(resp.data.len(), 10, "limit超过总数应返回全部10条");
}

#[test]
fn select_offset_beyond_total() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select_pagination(10, 100)).unwrap();
    // offset超过总数应返回0条
    assert_eq!(resp.data.len(), 0, "offset超过总数应返回0条");
}

#[test]
fn select_offset_5_returns_5_rows() {
    let db = setup_db_with_users();
    let resp = exec_db(&db, &make_select_pagination(10, 5)).unwrap();
    assert_eq!(resp.data.len(), 5, "offset=5 limit=10 应返回5条");
}

#[test]
fn select_with_filter_exact_match() {
    let db = setup_db_with_users();
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    // age=25 只有1条（user_5）
    assert_eq!(resp.data.len(), 1, "age=25 应匹配1条");
    assert_eq!(
        resp.data[0].get("name").and_then(|v| v.as_str()),
        Some("user_5")
    );
}

#[test]
fn select_with_nonexistent_filter_value() {
    let db = setup_db_with_users();
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(999));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.data.len(), 0, "不存在的值应返回0条");
}

#[test]
fn select_filter_nonexistent_field() {
    let db = setup_db_with_users();
    let mut filters = HashMap::new();
    filters.insert("nonexistent".to_string(), json!("value"));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    // 语义再演进（原 A-82-5 口径"返回0条"已变）：不存在的字段过滤被宽松
    // 忽略，返回全量（文档型 schema 宽容过滤语义）
    assert_eq!(resp.data.len(), 10, "忽略不存在字段过滤后应返回全量 10 条");
}

#[test]
fn select_empty_table() {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "empty".to_string(),
        cluster_by: None,
        fields: vec![pks_db::entity::FieldDef {
            name: "id".to_string(),
            field_type: pks_db::entity::FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    });

    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "empty".to_string(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.data.len(), 0, "空表应返回0条");
}

#[test]
fn select_nonexistent_table() {
    let db = PksDb::open_memory().unwrap();
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent".to_string(),
        ..Default::default()
    });
    // 不存在的表应返回错误
    assert!(result.is_err(), "不存在的表应返回错误");
}

#[test]
fn select_multiple_filters_and() {
    let db = setup_db_with_users();
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    filters.insert("name".to_string(), json!("user_5"));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    // age=25 AND name=user_5 应匹配1条
    assert_eq!(resp.data.len(), 1);
}

#[test]
fn select_multiple_filters_conflict() {
    let db = setup_db_with_users();
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    filters.insert("name".to_string(), json!("user_0"));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    // age=25 AND name=user_0 冲突，应返回0条
    assert_eq!(resp.data.len(), 0, "冲突的filter应返回0条");
}

#[test]
fn select_after_delete_reflects_changes() {
    let db = setup_db_with_users();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(0));
    let _ = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".to_string(),
        filters,
        ..Default::default()
    });

    let resp = exec_db(&db, &make_select()).unwrap();
    assert_eq!(resp.data.len(), 9, "删除后应剩9条");
}

#[test]
fn select_after_update_reflects_changes() {
    let db = setup_db_with_users();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(0));
    let _ = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        data: json!({"name": "updated"}),
        filters,
        ..Default::default()
    });

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(0));
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".to_string(),
            filters,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.data.len(), 1);
    assert_eq!(
        resp.data[0].get("name").and_then(|v| v.as_str()),
        Some("updated")
    );
}
