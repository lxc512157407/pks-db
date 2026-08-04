//! Executor 模块集成测试 - 第5轮覆盖率驱动生成
//!
//! 覆盖完整业务流程：
//! - CRUD 全流程
//! - 批量操作
//! - 多 namespace 操作

use crate::storage::bitcask::engine::PksEngine;

/// 测试完整 CRUD 流程
#[test]
fn test_full_crud_workflow() {
    let engine = PksEngine::open_memory().unwrap();

    // 1. 创建 namespace
    engine.create_namespace("workflow_test").unwrap();

    // 2. 批量插入
    for i in 0..50 {
        let key = format!("item_{}", i);
        let value = format!("data_{}", i);
        engine
            .insert("workflow_test", key.as_bytes(), value.as_bytes())
            .unwrap();
    }

    // 3. 验证数量
    let count = engine.count("workflow_test").unwrap();
    assert_eq!(count, 50);

    // 4. 更新部分数据
    for i in 0..25 {
        let key = format!("item_{}", i);
        let new_value = format!("updated_{}", i);
        engine
            .insert("workflow_test", key.as_bytes(), new_value.as_bytes())
            .unwrap();
    }

    // 5. 验证更新
    assert_eq!(
        engine.get("workflow_test", b"item_0").unwrap(),
        Some(b"updated_0".to_vec())
    );

    // 6. 删除部分数据
    for i in 25..50 {
        let key = format!("item_{}", i);
        engine.remove("workflow_test", key.as_bytes()).unwrap();
    }

    // 7. 验证删除后数量
    let count = engine.count("workflow_test").unwrap();
    assert_eq!(count, 25);
}

/// 测试多 namespace 集成
#[test]
fn test_multi_namespace_integration() {
    let engine = PksEngine::open_memory().unwrap();

    // 创建多个 namespace
    let namespaces = ["ns_a", "ns_b", "ns_c"];
    for ns in &namespaces {
        engine.create_namespace(ns).unwrap();
    }

    // 各 namespace 独立操作
    for (idx, ns) in namespaces.iter().enumerate() {
        for i in 0..10 {
            let key = format!("key_{}", i);
            let value = format!("{}_{}", ns, idx);
            engine.insert(ns, key.as_bytes(), value.as_bytes()).unwrap();
        }
    }

    // 验证各 namespace 数据隔离
    for (idx, ns) in namespaces.iter().enumerate() {
        let count = engine.count(ns).unwrap();
        assert_eq!(count, 10);

        let expected_value = format!("{}_{}", ns, idx);
        assert_eq!(
            engine.get(ns, b"key_0").unwrap(),
            Some(expected_value.as_bytes().to_vec())
        );
    }
}

/// 测试数据持久化（内存模式）
#[test]
fn test_data_persistence_memory() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("persist_test").unwrap();

    // 插入数据
    engine
        .insert("persist_test", b"persistent_key", b"persistent_value")
        .unwrap();

    // 立即查询
    assert_eq!(
        engine.get("persist_test", b"persistent_key").unwrap(),
        Some(b"persistent_value".to_vec())
    );

    // 多次查询验证一致性
    for _ in 0..10 {
        assert_eq!(
            engine.get("persist_test", b"persistent_key").unwrap(),
            Some(b"persistent_value".to_vec())
        );
    }
}

/// 测试批量操作性能
#[test]
fn test_batch_performance() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("perf_test").unwrap();

    // 批量插入1000条
    for i in 0..1000 {
        let key = format!("perf_key_{}", i);
        engine
            .insert("perf_test", key.as_bytes(), b"value")
            .unwrap();
    }

    // 验证数量
    let count = engine.count("perf_test").unwrap();
    assert_eq!(count, 1000);

    // 批量查询
    for i in 0..100 {
        let key = format!("perf_key_{}", i * 10);
        assert!(engine.get("perf_test", key.as_bytes()).unwrap().is_some());
    }
}
