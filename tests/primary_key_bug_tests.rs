//! 主键唯一性bug验证测试
//!
//! 验证重复主键是否正确覆盖

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦主键不变量而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pk-bug-t")),
        None,
        || database.execute(req),
    )
}


fn setup_db() -> PksDb {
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
        ],
        ..Default::default()
    });
    db
}

fn make_insert(data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data,
        ..Default::default()
    }
}

fn make_upsert(data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "users".to_string(),
        data,
        ..Default::default()
    }
}

fn make_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        ..Default::default()
    }
}

#[test]
fn duplicate_primary_key_bug() {
    let db = setup_db();

    // 插入 id=1
    let result = exec_db(&db, &make_insert(json!({"id": 1, "name": "Alice"})));
    assert!(result.is_ok(), "第一次插入应成功");

    // 插入 id=1 重复：安全演进——Insert 重复报 DuplicateKey，覆盖走 Upsert
    let result = exec_db(&db, &make_insert(json!({"id": 1, "name": "Bob"})));
    assert!(
        matches!(result, Err(pks_db::error::PksError::DuplicateKey(_))),
        "重复 Insert 应报 DuplicateKey"
    );
    let result = exec_db(&db, &make_upsert(json!({"id": 1, "name": "Bob"})));
    assert!(result.is_ok(), "Upsert 覆盖应成功");

    // 查询
    let result = exec_db(&db, &make_select());
    let resp = result.unwrap();

    // BUG: 应该只有1条记录，但实际有2条
    println!("记录数: {}", resp.data.len());
    for (i, row) in resp.data.iter().enumerate() {
        println!("记录 {}: {:?}", i, row);
    }

    // 这个断言会失败，因为主键唯一性约束失效
    assert_eq!(
        resp.data.len(),
        1,
        "BUG: 重复主键应覆盖，但实际创建了多条记录"
    );
}

#[test]
fn duplicate_primary_key_returns_correct_data() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(json!({"id": 1, "name": "Alice"})));
    let _ = exec_db(&db, &make_upsert(json!({"id": 1, "name": "Bob"})));

    let result = exec_db(&db, &make_select());
    let resp = result.unwrap();

    if resp.data.len() == 1 {
        // 如果只有1条记录，应该是最后插入的值
        assert_eq!(
            resp.data[0].get("name").cloned(),
            Some(json!("Bob")),
            "覆盖后应返回最新值"
        );
    } else {
        // BUG: 有多条记录
        panic!("BUG: 主键唯一性约束失效，有{}条记录", resp.data.len());
    }
}

#[test]
fn three_duplicate_keys_bug() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(json!({"id": 1, "name": "Alice"})));
    let _ = exec_db(&db, &make_upsert(json!({"id": 1, "name": "Bob"})));
    let _ = exec_db(&db, &make_insert(json!({"id": 1, "name": "Charlie"})));

    let result = exec_db(&db, &make_select());
    let resp = result.unwrap();

    // BUG: 应该只有1条记录
    assert_eq!(
        resp.data.len(),
        1,
        "BUG: 三次插入同一主键应只有1条记录，实际有{}",
        resp.data.len()
    );
}

#[test]
fn different_keys_not_affected() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(json!({"id": 1, "name": "Alice"})));
    let _ = exec_db(&db, &make_insert(json!({"id": 2, "name": "Bob"})));
    let _ = exec_db(&db, &make_insert(json!({"id": 3, "name": "Charlie"})));

    let result = exec_db(&db, &make_select());
    let resp = result.unwrap();

    // 不同主键应该有3条记录
    assert_eq!(resp.data.len(), 3, "不同主键应有3条记录");
}

#[test]
fn overwrite_updates_all_fields() {
    let db = setup_db();

    let _ = exec_db(&db, &make_insert(json!({"id": 1, "name": "Alice"})));
    let _ = exec_db(&db, &make_upsert(json!({"id": 1, "name": "Bob"})));

    let result = exec_db(&db, &make_select());
    let resp = result.unwrap();

    if resp.data.len() == 1 {
        assert_eq!(
            resp.data[0].get("name").cloned(),
            Some(json!("Bob")),
            "覆盖后name应更新为Bob"
        );
    }
}
