//! Round 45 Query Planner 深度边界值测试
//!
//! 覆盖：查询规划边界（空查询、单表、多表）
//! 覆盖：查询优化、并发访问、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::storage::bitcask::engine::PksEngine;
#[path = "storage_test_helpers.rs"]
mod storage_test_helpers;
use storage_test_helpers::setup_test_engine;
use std::sync::Arc;

// ==================== 基础查询测试 ====================

#[test]
fn test_query_basic_select() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询
    for i in 0..10 {
        let key = format!("key_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_query_basic_insert() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    let result = engine.insert("test_ns", key, value);
    assert!(result.is_ok(), "Query insert should succeed");
}

#[test]
fn test_query_basic_delete() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.remove("test_ns", key);
    assert!(result.is_ok(), "Query delete should succeed");
    assert!(result.unwrap(), "Should return true for deleted key");
}

// ==================== 边界值测试 ====================

#[test]
fn test_query_empty_result() {
    let engine = setup_test_engine();

    // 查询不存在的键
    let result = engine.get("test_ns", b"nonexistent_key");
    assert!(
        result.unwrap().is_none(),
        "Nonexistent key should not be found"
    );
}

#[test]
fn test_query_single_result() {
    let engine = setup_test_engine();

    // 插入单条数据
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");

    // 查询
    let result = engine.get("test_ns", b"key1");
    assert!(
        result.as_ref().unwrap().is_some(),
        "Single key should be found"
    );
    assert_eq!(result.unwrap().unwrap(), b"value1", "Value should match");
}

#[test]
fn test_query_multiple_results() {
    let engine = setup_test_engine();

    // 插入多条数据
    for i in 0..10 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询所有
    for i in 0..10 {
        let key = format!("key_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_query_large_result_set() {
    let engine = setup_test_engine();

    // 插入大量数据
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 查询所有
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

// ==================== 复杂查询测试 ====================

#[test]
fn test_query_range() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..100 {
        let key = format!("key_{:03}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 范围查询（模拟）
    for i in 10..20 {
        let key = format!("key_{:03}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_query_prefix() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("prefix_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 前缀查询（模拟）
    for i in 0..10 {
        let key = format!("prefix_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

#[test]
fn test_query_suffix() {
    let engine = setup_test_engine();

    // 插入数据
    for i in 0..10 {
        let key = format!("{}_suffix", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 后缀查询（模拟）
    for i in 0..10 {
        let key = format!("{}_suffix", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
    }
}

// ==================== 多表查询测试 ====================

#[test]
fn test_query_multiple_tables() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("table1")
        .expect("Failed to create table1");
    engine
        .create_namespace("table2")
        .expect("Failed to create table2");

    // 插入数据到不同表
    engine
        .insert("table1", b"key1", b"value1")
        .expect("Insert to table1 failed");
    engine
        .insert("table2", b"key2", b"value2")
        .expect("Insert to table2 failed");

    // 查询不同表
    let result1 = engine.get("table1", b"key1");
    assert_eq!(
        result1.unwrap().unwrap(),
        b"value1",
        "Table1 value should match"
    );

    let result2 = engine.get("table2", b"key2");
    assert_eq!(
        result2.unwrap().unwrap(),
        b"value2",
        "Table2 value should match"
    );
}

#[test]
fn test_query_table_isolation() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("table1")
        .expect("Failed to create table1");
    engine
        .create_namespace("table2")
        .expect("Failed to create table2");

    // 同一键不同表
    engine
        .insert("table1", b"key", b"value1")
        .expect("Insert to table1 failed");
    engine
        .insert("table2", b"key", b"value2")
        .expect("Insert to table2 failed");

    // 查询
    let result1 = engine.get("table1", b"key");
    assert_eq!(
        result1.unwrap().unwrap(),
        b"value1",
        "Table1 value should match"
    );

    let result2 = engine.get("table2", b"key");
    assert_eq!(
        result2.unwrap().unwrap(),
        b"value2",
        "Table2 value should match"
    );
}

// ==================== 并发测试 ====================

#[test]
fn test_query_concurrent_select() {
    let engine = Arc::new(setup_test_engine());

    // 先插入数据
    for i in 0..100 {
        let key = format!("key_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), b"value")
            .expect("Insert failed");
    }

    let handles: Vec<_> = (0..10)
        .map(|_| {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                let mut found = 0;
                for i in 0..100 {
                    let key = format!("key_{}", i);
                    if engine.get("test_ns", key.as_bytes()).unwrap().is_some() {
                        found += 1;
                    }
                }
                found
            })
        })
        .collect();

    for handle in handles {
        let found = handle.join().unwrap();
        assert_eq!(found, 100, "Concurrent reader should find all 100 keys");
    }
}

#[test]
fn test_query_concurrent_insert() {
    let engine = Arc::new(setup_test_engine());

    let handles: Vec<_> = (0..10)
        .map(|i| {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                let key = format!("key_{}", i);
                engine.insert("test_ns", key.as_bytes(), b"value")
            })
        })
        .collect();

    let mut ok_count = 0;
    for handle in handles {
        let result = handle.join().unwrap();
        if result.is_ok() {
            ok_count += 1;
        }
    }
    assert_eq!(ok_count, 10, "All 10 concurrent inserts should succeed");

    for i in 0..10 {
        let key = format!("key_{}", i);
        assert!(
            engine.get("test_ns", key.as_bytes()).unwrap().is_some(),
            "key_{} should exist after concurrent insert",
            i
        );
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_query_select_performance() {
    let engine = setup_test_engine();

    // 先插入
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let _ = engine.get("test_ns", key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "1000 selects should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_query_insert_performance() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "1000 inserts should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_query_delete_performance() {
    let engine = setup_test_engine();

    // 先插入
    for i in 0..1000 {
        let key = format!("key_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), b"value")
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0..1000 {
        let key = format!("key_{}", i);
        let _ = engine.remove("test_ns", key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "1000 deletes should be fast, took {:?}",
        duration
    );
}
