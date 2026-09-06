//! Plan 4 S4.27：多实例隔离测试（lib 内置）
//!
//! 验证 DsqpExecutor 实例化后，两个独立实例的状态完全隔离：
//! 1. 数据隔离：实例 A 写入的数据，实例 B 查不到
//! 2. 向量索引隔离
//! 3. 学习状态隔离：TransQL 引擎的 RL 反馈不串实例
//! 4. 并发安全：多线程并行不 data race

use crate::PksDb;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::thread;


// CR-2026-09-06-OrphanResurrection：S23.0 起 public 角色 fail-closed（匿名仅
// Select），断链前写的 DML 断言不注入身份会 anonymous lacks permission。
// 产品语义不动，测试侧注入授权主体（engine_tests.rs 同款 pattern）。
fn exec_as_admin(
    db: &crate::PksDb,
    req: &crate::protocol::DsqpRequest,
) -> crate::error::PksResult<crate::protocol::DsqpResponse> {
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("orphan-resurrection")),
        None,
        || db.execute(req),
    )
}

/// OrphanResurrection：现行契约 insert 不自动建表——统一 helper。
fn db_with_table(table: &str) -> crate::PksDb {
    let db = crate::PksDb::open_memory().expect("db");
    db.create_table(crate::entity::EntityDef {
        table_name: table.to_string(),
        fields: vec![crate::entity::FieldDef {
            name: "id".to_string(),
            field_type: crate::entity::FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("建表");
    db
}

/// 核心隔离测试：实例 A 写入，实例 B 查不到
#[test]
fn two_instances_are_isolated() {
    let db_a = db_with_table("test_table");
    let db_b = db_with_table("test_table");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_table".into(),
        data: json!({"key": "a_data", "value": "hello"}),
        ..Default::default()
    };
    let resp_a = exec_as_admin(&db_a, &insert_req).expect("实例 A 插入应成功");
    assert!(resp_a.error.is_none(), "实例 A 插入不应有错误");

    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        ..Default::default()
    };
    let resp_b = exec_as_admin(&db_b, &select_req).expect("实例 B 查询应成功");
    assert_eq!(resp_b.total.unwrap_or(1), 0, "实例 B 应查不到实例 A 的数据");

    let resp_a2 = exec_as_admin(&db_a, &select_req).expect("实例 A 查询应成功");
    assert!(resp_a2.total.unwrap_or(0) > 0, "实例 A 应能查到自己的数据");
}

/// 向量索引隔离：实例 A 建立的向量索引，实例 B 搜索不到
#[test]
fn vector_index_isolation() {
    let db_a = db_with_table("vectors");
    let db_b = db_with_table("vectors");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "vectors".into(),
        data: json!({"key": "vec1", "$vector": [1.0, 0.0, 0.0, 0.0]}),
        ..Default::default()
    };
    exec_as_admin(&db_a, &insert_req).expect("插入应成功");

    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "vectors".into(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(10),
        ..Default::default()
    };
    let resp_b = exec_as_admin(&db_b, &search_req).expect("实例 B 搜索应成功");
    assert_eq!(resp_b.total.unwrap_or(1), 0, "实例 B 不应搜到实例 A 的向量");

    let resp_a = exec_as_admin(&db_a, &search_req).expect("实例 A 搜索应成功");
    assert!(resp_a.total.unwrap_or(0) > 0, "实例 A 应搜到自己的向量");
}

/// 学习状态隔离：TransQL 引擎的 RL 反馈不串实例
#[test]
fn learning_state_does_not_leak_between_instances() {
    let db_a = db_with_table("learn");
    let db_b = db_with_table("learn");

    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "learn".into(),
        data: json!({"key": "l1", "$vector": [0.5, 0.5, 0.0, 0.0]}),
        ..Default::default()
    };
    exec_as_admin(&db_a, &insert_req).expect("插入应成功");

    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "learn".into(),
        vector: Some(vec![0.5, 0.5, 0.0, 0.0]),
        top_k: Some(5),
        ..Default::default()
    };

    // 实例 A 跑多次搜索累积 RL 反馈
    for _ in 0..5 {
        let _ = exec_as_admin(&db_a, &search_req);
    }

    // 实例 B 搜索（学习状态应为初始值，不受 A 影响）
    let resp_b = exec_as_admin(&db_b, &search_req).expect("实例 B 搜索应成功");
    assert_eq!(
        resp_b.total.unwrap_or(1),
        0,
        "实例 B 的学习状态和索引不应受实例 A 影响"
    );
}

/// 并发安全：8 线程并行各自持有独立实例，不 data race
#[test]
fn concurrent_instances_no_data_race() {
    let num_threads = 8;
    let mut handles = Vec::with_capacity(num_threads);

    for thread_id in 0..num_threads {
        let handle = thread::spawn(move || {
            let db = PksDb::open_memory().expect("创建实例失败");

            // OrphanResurrection：现行契约 insert 不自动建表（auto-create 语义
            // 已移除），先建表（绿测试 executor_select_postprocess_tests 同款）。
            db.create_table(crate::entity::EntityDef {
                table_name: format!("t{}", thread_id),
                fields: vec![crate::entity::FieldDef {
                    name: "key".to_string(),
                    field_type: crate::entity::FieldType::String,
                    primary_key: false,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .expect("建表应成功");

            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: format!("t{}", thread_id),
                data: json!({"key": format!("k{}", thread_id), "val": thread_id}),
                ..Default::default()
            };
            exec_as_admin(&db, &insert_req).expect("插入应成功");

            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("t{}", thread_id),
                ..Default::default()
            };
            let resp = exec_as_admin(&db, &select_req).expect("查询应成功");
            assert_eq!(resp.total.unwrap_or(0), 1, "线程应查到自己的数据");
        });
        handles.push(handle);
    }

    for handle in handles {
        handle.join().expect("线程不应 panic");
    }
}
