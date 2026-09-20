//! 事务回滚正确性变异攻击
use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("创建DB失败");
    db.create_table(EntityDef {
        table_name: "t".to_string(),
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
                name: "v".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("创建表失败");
    db
}

fn txn_via(txn: &str) -> HashMap<String, String> {
    HashMap::from([("transaction_id".to_string(), txn.to_string())])
}

fn begin(db: &PksDb) -> String {
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "t".to_string(),
            ..Default::default()
        })
        .expect("begin失败");
    resp.data
        .first()
        .and_then(|r| r.get("transaction_id").cloned())
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

fn count(db: &PksDb) -> usize {
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".to_string(),
        ..Default::default()
    })
    .map(|r| r.data.len())
    .unwrap_or(0)
}

/// rollback 应撤销 insert
#[test]
fn rollback_undo_insert() {
    let db = make_db();
    let txn = begin(&db);
    println!("txn_id: {}", txn);

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("insert失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("rollback失败");

    assert_eq!(count(&db), 0, "rollback 应撤销 insert");
}

/// commit 后数据持久
#[test]
fn commit_persists() {
    let db = make_db();
    let txn = begin(&db);

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("insert失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("commit失败");

    assert_eq!(count(&db), 1, "commit 后应有1条");
}

/// rollback 应撤销 update，恢复原值
#[test]
fn rollback_undo_update() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        ..Default::default()
    })
    .expect("插入失败");

    let txn = begin(&db);
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "t".to_string(),
        data: json!({"v": 999}),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("update失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("rollback失败");

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "t".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");
    let v = resp
        .data
        .first()
        .and_then(|r| r.get("v"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    assert_eq!(v, 100, "rollback 应恢复原值100，实际 {}", v);
}

/// rollback 应撤销 delete
#[test]
fn rollback_undo_delete() {
    let db = make_db();
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "t".to_string(),
        data: json!({"id": 1, "v": 100}),
        ..Default::default()
    })
    .expect("插入失败");

    let txn = begin(&db);
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "t".to_string(),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("delete失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("rollback失败");

    assert_eq!(count(&db), 1, "rollback 应恢复被删除的行");
}

/// 不存在的 txn_id rollback 应安全
#[test]
fn rollback_nonexistent_txn_safe() {
    let db = make_db();
    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "t".to_string(),
        via: txn_via("nonexistent_txn"),
        ..Default::default()
    });
    // 不应panic
}

/// 重复 commit 应安全
#[test]
fn double_commit_safe() {
    let db = make_db();
    let txn = begin(&db);
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    })
    .expect("第一次commit");

    let _ = db.execute(&DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "t".to_string(),
        via: txn_via(&txn),
        ..Default::default()
    });
    // 不应panic
}
