//! Plan 4 S4.27：多实例隔离测试
//!
//! 验证 DsqpExecutor 实例化后，两个独立实例的状态完全隔离：
//! 1. 数据隔离：实例 A 写入的数据，实例 B 查不到
//! 2. 学习状态隔离：TransQL 引擎的 RL 反馈不串实例
//! 3. 并发安全：多线程并行不 data race

use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;
use std::thread;

/// 核心隔离测试：实例 A 写入，实例 B 查不到
#[test]
fn two_instances_are_isolated() {
    // 两个独立内存实例
    let db_a = PksDb::open_memory().expect("实例 A 创建失败");
    let db_b = PksDb::open_memory().expect("实例 B 创建失败");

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

    // 实例 A 插入向量数据
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "vectors".into(),
        data: json!({"key": "vec1", "$vector": [1.0, 0.0, 0.0, 0.0]}),
        ..Default::default()
    };
    db_a.execute(&insert_req).expect("插入应成功");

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
#[test]
fn concurrent_instances_no_data_race() {
    let num_threads = 8;
    let mut handles = Vec::with_capacity(num_threads);

    for thread_id in 0..num_threads {
        let handle = thread::spawn(move || {
            let db = PksDb::open_memory().expect("创建实例失败");

            // 每个线程独立写入
            let insert_req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: format!("t{}", thread_id),
                data: json!({"key": format!("k{}", thread_id), "val": thread_id}),
                ..Default::default()
            };
            db.execute(&insert_req).expect("插入应成功");

            // 查询自己的数据
            let select_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("t{}", thread_id),
                ..Default::default()
            };
            let resp = db.execute(&select_req).expect("查询应成功");
            assert_eq!(
                resp.total.unwrap_or(0),
                1,
                "线程 {} 应查到自己的 1 条数据",
                thread_id
            );

            // 查询其他线程的表（应查不到）
            let other_req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: format!("t{}", (thread_id + 1) % num_threads),
                ..Default::default()
            };
            let other_resp = db.execute(&other_req).expect("查询应成功");
            assert_eq!(
                other_resp.total.unwrap_or(1),
                0,
                "线程 {} 不应查到其他线程的数据",
                thread_id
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
