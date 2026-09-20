use pks_db::PksDb;
/// 第5轮：并发和性能测试
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::sync::Arc;
use std::thread;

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


static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn setup_db() -> (Arc<PksDb>, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    let db = PksDb::open_memory().expect("open_memory failed");
    let entity = EntityDef {
        table_name: "concurrent_test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "thread".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "item".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).unwrap();
    (Arc::new(db), guard)
}

#[test]
fn test_concurrent_inserts() {
    let (db, _guard) = setup_db();
    let mut handles = Vec::new();

    for i in 0..10 {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for j in 0..100 {
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "concurrent_test".into(),
                    data: json!({"thread": i, "item": j}),
                    ..Default::default()
                };
                exec_db(&db_clone, &req).unwrap();
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "concurrent_test".into(),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.total, Some(1000));
}

#[test]
fn test_concurrent_read_write() {
    let (db, _guard) = setup_db();

    for i in 0..100 {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "concurrent_test".into(),
            data: json!({"thread": 0, "item": i}),
            ..Default::default()
        };
        exec_db(&db, &req).unwrap();
    }

    let mut handles = Vec::new();

    let db_w = db.clone();
    handles.push(thread::spawn(move || {
        for i in 100..200 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "concurrent_test".into(),
                data: json!({"thread": 1, "item": i}),
                ..Default::default()
            };
            exec_db(&db_w, &req).unwrap();
        }
    }));

    for _ in 0..5 {
        let db_r = db.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..50 {
                let req = DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "concurrent_test".into(),
                    ..Default::default()
                };
                exec_db(&db_r, &req).unwrap();
            }
        }));
    }

    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn test_batch_performance() {
    let (db, _guard) = setup_db();
    let mut batch = Vec::new();
    for i in 0..500 {
        batch.push(json!({"thread": 0, "item": i}));
    }
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "concurrent_test".into(),
        data: serde_json::Value::Array(batch),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.total, Some(500));
}

#[test]
fn test_transaction_batch() {
    let (db, _guard) = setup_db();
    let requests = vec![
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "concurrent_test".into(),
            data: json!({"thread": 0, "item": 1}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "concurrent_test".into(),
            data: json!({"thread": 0, "item": 2}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "concurrent_test".into(),
            data: json!({"thread": 0, "item": 3}),
            ..Default::default()
        },
    ];
    let responses = {
        use pks_db::auth::principal_context::scope_with_auth_sync;
        scope_with_auth_sync(
            Some(pks_db::auth::Principal::super_admin("concurrent-t")),
            None,
            || db.execute_batch(&requests),
        )
    };
    assert_eq!(responses.len(), 3);
    for resp in &responses {
        assert_eq!(resp.status, "success");
    }
}
