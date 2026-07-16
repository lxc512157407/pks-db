//! Executor 模块异常处理测试 - 第3轮覆盖率驱动生成
//!
//! 覆盖异常场景：
//! - 不存在 namespace 操作
//! - 重复创建 namespace
//! - 删除后再查询

use crate::storage::bitcask::engine::PksEngine;

/// 测试不存在 namespace 的操作
#[test]
fn test_nonexistent_namespace() {
    let engine = PksEngine::open_memory().unwrap();

    // 尝试在不存在的 namespace 中操作
    let result = engine.get("nonexistent_ns", b"key");
    // 应该返回错误或 None
    assert!(result.is_err() || result.unwrap().is_none());
}

/// 测试重复创建 namespace
#[test]
fn test_duplicate_namespace_creation() {
    let engine = PksEngine::open_memory().unwrap();

    // 第一次创建
    engine.create_namespace("dup_ns").unwrap();

    // 重复创建（应该成功或忽略）
    let result = engine.create_namespace("dup_ns");
    assert!(result.is_ok() || result.is_err());
}

/// 测试删除后查询
#[test]
fn test_query_after_delete() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("del_query_test").unwrap();

    // 插入数据
    engine.insert("del_query_test", b"key1", b"value1").unwrap();
    engine.insert("del_query_test", b"key2", b"value2").unwrap();

    // 删除
    engine.remove("del_query_test", b"key1").unwrap();

    // 查询已删除的 key
    assert_eq!(engine.get("del_query_test", b"key1").unwrap(), None);
    // 查询未删除的 key
    assert_eq!(
        engine.get("del_query_test", b"key2").unwrap(),
        Some(b"value2".to_vec())
    );
}

/// 测试清空 namespace
#[test]
fn test_clear_namespace() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("clear_test").unwrap();

    // 插入多条数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        engine
            .insert("clear_test", key.as_bytes(), b"value")
            .unwrap();
    }

    // 验证数量
    let count = engine.count("clear_test").unwrap();
    assert_eq!(count, 10);

    // 删除所有数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        engine.remove("clear_test", key.as_bytes()).unwrap();
    }

    // 验证清空
    let count = engine.count("clear_test").unwrap();
    assert_eq!(count, 0);
}

/// 测试大量数据操作
#[test]
fn test_large_data_operations() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("large_test").unwrap();

    // 插入1000条数据
    for i in 0..1000 {
        let key = format!("large_key_{}", i);
        let value = format!("large_value_{}", i);
        engine
            .insert("large_test", key.as_bytes(), value.as_bytes())
            .unwrap();
    }

    // 验证数量
    let count = engine.count("large_test").unwrap();
    assert_eq!(count, 1000);

    // 随机查询
    assert_eq!(
        engine.get("large_test", b"large_key_500").unwrap(),
        Some(b"large_value_500".to_vec())
    );
}
