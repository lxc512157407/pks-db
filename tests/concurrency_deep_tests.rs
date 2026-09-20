//! 并发深度测试 — 寻找竞态条件和数据丢失bug
//!
//! 铁律 16/17：精确断言验证并发数据一致性

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// DSQP 管道带权限闸门（anonymous 缺写授权）。并发场景下每个工作线程
/// 需在自身线程内重建 scope（task-local 不跨 std::thread 传播）——
/// 按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("concurrent-t")),
        None,
        || database.execute(req),
    )
}


fn setup_db() -> Arc<PksDb> {
    let db = PksDb::open_memory().unwrap();
    let _ = db.create_table(pks_db::entity::EntityDef {
        table_name: "counter".to_string(),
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
                name: "value".to_string(),
                field_type: pks_db::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    Arc::new(db)
}

fn make_insert(id: i64, value: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "counter".to_string(),
        data: json!({"id": id, "value": value}),
        ..Default::default()
    }
}

fn make_select() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "counter".to_string(),
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  并发插入 — 不同主键
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn concurrent_insert_different_keys_no_loss() {
    let db = setup_db();
    let mut handles = vec![];

    for i in 0..50 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = exec_db(&db, &make_insert(i, i * 10));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let resp = exec_db(&db, &make_select()).unwrap();
    // 应该正好50条记录（不同主键）
    assert_eq!(
        resp.data.len(),
        50,
        "并发插入50个不同主键应无丢失，实际 {}",
        resp.data.len()
    );
}

#[test]
fn concurrent_insert_same_key_last_wins() {
    let db = setup_db();
    let mut handles = vec![];

    for i in 0..20 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            // 都插入 id=1，value 不同
            let _ = exec_db(&db, &make_insert(1, i));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let resp = exec_db(&db, &make_select()).unwrap();
    // 主键去重后应只有1条记录
    assert_eq!(
        resp.data.len(),
        1,
        "并发插入相同主键应去重为1条，实际 {}",
        resp.data.len()
    );
}

#[test]
fn concurrent_insert_batch_no_loss() {
    let db = setup_db();
    let mut handles = vec![];

    for thread_id in 0..10 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            // 每个线程插入50条，主键不重叠
            for i in 0..50 {
                let key = thread_id * 1000 + i;
                let _ = exec_db(&db, &make_insert(key, key));
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let resp = exec_db(&db, &make_select()).unwrap();
    // 10线程 × 50条 = 500条
    assert_eq!(
        resp.data.len(),
        500,
        "并发批量插入应无丢失，实际 {}",
        resp.data.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  并发读写
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn concurrent_read_while_write() {
    let db = setup_db();
    // 先插入一些数据
    for i in 0..100 {
        let _ = exec_db(&db, &make_insert(i, i));
    }

    let mut handles = vec![];
    // 并发读
    for _ in 0..5 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            for _ in 0..10 {
                let _ = exec_db(&db, &make_select());
            }
        }));
    }
    // 并发写
    for i in 100..200 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = exec_db(&db, &make_insert(i, i));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    // 不应 panic
    let resp = exec_db(&db, &make_select()).unwrap();
    assert!(resp.data.len() >= 100, "并发读写后应至少100条");
}

// ═══════════════════════════════════════════════════════════════════════
//  并发删除
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn concurrent_delete_no_double_delete() {
    let db = setup_db();
    for i in 0..50 {
        let _ = exec_db(&db, &make_insert(i, i));
    }

    let mut handles = vec![];
    for i in 0..50 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let mut filters = HashMap::new();
            filters.insert("id".to_string(), json!(i));
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "counter".to_string(),
                filters,
                ..Default::default()
            });
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let resp = exec_db(&db, &make_select()).unwrap();
    // 全部删除后应为0
    assert_eq!(
        resp.data.len(),
        0,
        "并发删除后应无记录，实际 {}",
        resp.data.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  并发更新同一行
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn concurrent_update_same_row() {
    let db = setup_db();
    let _ = exec_db(&db, &make_insert(1, 0));

    let mut handles = vec![];
    for i in 0..20 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let mut filters = HashMap::new();
            filters.insert("id".to_string(), json!(1));
            let _ = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Update,
                table: "counter".to_string(),
                data: json!({"value": i}),
                filters,
                ..Default::default()
            });
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    // 不应 panic，且应只有1条记录
    let resp = exec_db(&db, &make_select()).unwrap();
    assert_eq!(resp.data.len(), 1, "并发更新同一行后应仍为1条");
}

// ═══════════════════════════════════════════════════════════════════════
//  并发创建表
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn concurrent_create_same_table() {
    let db = PksDb::open_memory().unwrap();
    let db = Arc::new(db);

    let mut handles = vec![];
    for _ in 0..10 {
        let db = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let _ = db.create_table(pks_db::entity::EntityDef {
                table_name: "concurrent_table".to_string(),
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
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    // 不应 panic
}
