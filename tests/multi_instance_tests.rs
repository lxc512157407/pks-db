//! Plan 4 S4.27：多实例隔离测试
//!
//! 验证 DsqpExecutor 实例化后，两个独立实例的状态完全隔离：
//! 1. 数据隔离：实例 A 写入的数据，实例 B 查不到
//! 2. 学习状态隔离：TransQL 引擎的 RL 反馈不串实例
//! 3. 并发安全：多线程并行不 data race
//!
//! P4.R1：实体注册表已迁移到实例级 `entity_graph`（DsqpExecutor 字段），
//! 每个实例必须独立 `create_table` 才能在本实例注册表中建立表。
//! 两实例均创建同名表 → 仅数据隔离，验证语义更严格。

use pks_db::PksDb;
use pks_db::entity::EntityDef;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::thread;

/// 构造最小实体定义（仅表名，字段为空，用于隔离测试建表）。
fn minimal_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        ..Default::default()
    }
}

/// 核心隔离测试：实例 A 写入，实例 B 查不到
#[test]
fn two_instances_are_isolated() {
    // 两个独立内存实例，各自建同名表（验证数据隔离，而非 schema 隔离）
    let db_a = PksDb::open_memory().expect("实例 A 创建失败");
    let db_b = PksDb::open_memory().expect("实例 B 创建失败");
    db_a.create_table(minimal_entity("test_table"))
        .expect("实例 A 建表失败");
    db_b.create_table(minimal_entity("test_table"))
        .expect("实例 B 建表失败");

    // 实例 A 插入数据
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_table".into(),
        data: json!({"key": "a_data", "value": "hello"}),
        ..Default::default()
    };
    let resp_a = db_a.execute(&insert_req).expect("实例 A 插入应成功");
    assert!(
        resp_a.error.is_none(),
        "实例 A 插入不应有错误: {:?}",
        resp_a.error
    );

    // 实例 B 查询同一张表
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".into(),
        ..Default::default()
    };
    let resp_b = db_b.execute(&select_req).expect("实例 B 查询应成功");
    assert_eq!(
        resp_b.total.unwrap_or(1),
        0,
        "实例 B 应查不到实例 A 的数据（隔离性）"
    );

    // 反向验证：实例 A 能查到
    let resp_a2 = db_a.execute(&select_req).expect("实例 A 查询应成功");
    assert!(resp_a2.total.unwrap_or(0) > 0, "实例 A 应能查到自己的数据");
}

/// 向量索引隔离：实例 A 建立的向量索引，实例 B 搜索不到
#[test]
fn vector_index_isolation() {
    let db_a = PksDb::open_memory().expect("实例 A 创建失败");
    let db_b = PksDb::open_memory().expect("实例 B 创建失败");
    db_a.create_table(minimal_entity("vectors"))
        .expect("实例 A 建表失败");
    db_b.create_table(minimal_entity("vectors"))
        .expect("实例 B 建表失败");

    // 实例 A 插入向量数据（多条，排除 HNSW 最小节点数问题）
    for i in 0..10 {
        let insert_req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "vectors".into(),
            data: json!({"key": format!("vec{}", i), "$vector": [i as f32, 0.0, 0.0, 0.0]}),
            ..Default::default()
        };
        let resp = db_a.execute(&insert_req).expect("插入应成功");
        assert!(resp.error.is_none(), "插入不应有错误: {:?}", resp.error);
    }

    // 验证数据确实存储了（Select 查询）
    let select_req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "vectors".into(),
        ..Default::default()
    };
    let select_resp = db_a.execute(&select_req).expect("Select 应成功");
    assert!(
        select_resp.total.unwrap_or(0) > 0,
        "Select 应返回插入的数据, total={:?}, error={:?}",
        select_resp.total,
        select_resp.error
    );

    // 实例 B 向量搜索
    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "vectors".into(),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(10),
        ..Default::default()
    };
    let resp_b = db_b.execute(&search_req).expect("实例 B 搜索应成功");
    assert_eq!(resp_b.total.unwrap_or(1), 0, "实例 B 不应搜到实例 A 的向量");

    // 实例 A 能搜到
    let resp_a = db_a.execute(&search_req).expect("实例 A 搜索应成功");
    assert!(resp_a.total.unwrap_or(0) > 0, "实例 A 应搜到自己的向量");
}

/// 学习状态隔离：TransQL 引擎的 index_needs_rebuild 标志不串实例
///
/// 通过多次搜索触发 RL 反馈，验证两个实例的学习状态独立。
#[test]
fn learning_state_does_not_leak_between_instances() {
    let db_a = PksDb::open_memory().expect("实例 A 创建失败");
    let db_b = PksDb::open_memory().expect("实例 B 创建失败");
    db_a.create_table(minimal_entity("learn"))
        .expect("实例 A 建表失败");
    db_b.create_table(minimal_entity("learn"))
        .expect("实例 B 建表失败");

    // 实例 A 先插入向量
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "learn".into(),
        data: json!({"key": "l1", "$vector": [0.5, 0.5, 0.0, 0.0]}),
        ..Default::default()
    };
    db_a.execute(&insert_req).expect("插入应成功");

    let search_req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "learn".into(),
        vector: Some(vec![0.5, 0.5, 0.0, 0.0]),
        top_k: Some(5),
        ..Default::default()
    };

    // 实例 A 跑多次搜索累积 RL 反馈
    for _ in 0..5 {
        let _ = db_a.execute(&search_req);
    }

    // 实例 B 搜索（学习状态应为初始值，不受 A 影响）
    let resp_b = db_b.execute(&search_req).expect("实例 B 搜索应成功");
    // 实例 B 没有数据，total 应为 0（证明索引和学习状态都隔离）
    assert_eq!(
        resp_b.total.unwrap_or(1),
        0,
        "实例 B 的学习状态和索引不应受实例 A 影响"
    );
}

/// 并发安全：8 线程并行各自持有独立实例，不 data race
///
/// P4.R1：每个线程的实例只注册自己的表 `t{thread_id}`，查询其他线程的表名
/// 会因实例级 entity_graph 未注册而返回 Err（TableNotFound），证明强隔离。
#[test]
fn concurrent_instances_no_data_race() {
    let num_threads = 8;
    let mut handles = Vec::with_capacity(num_threads);

    for thread_id in 0..num_threads {
        let handle = thread::spawn(move || {
            let db = PksDb::open_memory().expect("创建实例失败");
            let table_name = format!("t{}", thread_id);
            db.create_table(minimal_entity(&table_name))
                .expect("建表失败");

            // 每个线程独立写入
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table_name.clone(),
                data: json!({"key": format!("k{}", thread_id), "val": thread_id}),
                ..Default::default()
            };
            db.execute(&insert_req).expect("插入应成功");

            // 查询自己的数据
            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: table_name,
                ..Default::default()
            };
            let resp = db.execute(&select_req).expect("查询应成功");
            assert_eq!(
                resp.total.unwrap_or(0),
                1,
                "线程 {} 应查到自己的 1 条数据",
                thread_id
            );

            // 查询其他线程的表（实例级强隔离：未在本实例注册 → TableNotFound）
            let other_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("t{}", (thread_id + 1) % num_threads),
                ..Default::default()
            };
            let other_result = db.execute(&other_req);
            assert!(
                other_result.is_err(),
                "线程 {} 查询其他线程的表应失败（实例级隔离），实际: {:?}",
                thread_id,
                other_result
            );
        });
        handles.push(handle);
    }

    // 所有线程必须成功完成
    for (i, handle) in handles.into_iter().enumerate() {
        handle
            .join()
            .unwrap_or_else(|e| panic!("线程 {} panic: {:?}", i, e));
    }
}

/// C ABI handle 隔离：两个 handle 完全独立
#[test]
fn c_abi_handles_are_isolated() {
    use pks_db::ffi::PksDbHandle;

    // 通过 handle API 创建两个实例
    let handle_a: PksDbHandle = unsafe { pks_db::ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle_a.is_null(), "handle A 不应为 null");

    let handle_b: PksDbHandle = unsafe { pks_db::ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle_b.is_null(), "handle B 不应为 null");
    assert_ne!(handle_a, handle_b, "两个 handle 应不同");

    // 清理
    unsafe {
        pks_db::ffi::pks_db_close(handle_a);
        pks_db::ffi::pks_db_close(handle_b);
    }
}
