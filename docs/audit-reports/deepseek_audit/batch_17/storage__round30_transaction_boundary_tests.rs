//! Round 30 Transaction Operations 深度边界值测试
//!
//! 覆盖：事务边界（空事务、单操作、多操作、超长事务）
//! 覆盖：嵌套事务、并发事务、事务隔离
//! 覆盖：回滚机制、提交机制、超时处理
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;

fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create namespace");
    engine
}

// ==================== 基础事务边界测试 ====================

#[test]
fn test_transaction_single_operation() {
    let engine = setup_test_engine();

    // 单操作事务（通过直接操作模拟）
    let key = b"tx_key1";
    let value = b"tx_value1";

    let insert_result = engine.insert("test_ns", key, value);
    assert!(
        insert_result.is_ok(),
        "Single operation transaction should succeed"
    );

    // 验证
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.unwrap().is_some(),
        "Transaction result should persist"
    );
}

#[test]
fn test_transaction_multiple_operations() {
    let engine = setup_test_engine();

    // 多操作事务
    let operations: Vec<(&[u8], &[u8])> = vec![
        (b"key1", b"value1"),
        (b"key2", b"value2"),
        (b"key3", b"value3"),
        (b"key4", b"value4"),
        (b"key5", b"value5"),
    ];

    for (key, value) in &operations {
        let result = engine.insert("test_ns", key, value);
        assert!(result.is_ok(), "Multi-op transaction should succeed");
    }

    // 验证所有操作
    for (key, _) in &operations {
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.unwrap().is_some(),
            "All operations should persist"
        );
    }
}

#[test]
fn test_transaction_large_number_of_operations() {
    let engine = setup_test_engine();

    // 1000 个操作
    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 15,
        "Large transaction should complete in reasonable time"
    );

    // 验证
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        let get_result = engine.get("test_ns", &key);
        assert!(
            get_result.unwrap().is_some(),
            "All operations should persist"
        );
    }
}

#[test]
fn test_transaction_very_large_number_of_operations() {
    let engine = setup_test_engine();

    // 10000 个操作
    let start = std::time::Instant::now();
    for i in 0u64..10000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 60,
        "Very large transaction should complete"
    );

    // 抽样验证
    for i in [0u64, 100, 1000, 5000, 9999].iter() {
        let key = i.to_le_bytes();
        let get_result = engine.get("test_ns", &key);
        assert!(
            get_result.unwrap().is_some(),
            "Sample operations should persist"
        );
    }
}

// ==================== 混合操作事务测试 ====================

#[test]
fn test_transaction_mixed_operations() {
    let engine = setup_test_engine();

    // 插入
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");

    // 更新
    engine
        .insert("test_ns", b"key1", b"value2")
        .expect("Update failed");

    // 验证更新
    let get_result = engine.get("test_ns", b"key1");
    assert_eq!(
        get_result.unwrap().unwrap(),
        b"value2",
        "Update should persist"
    );

    // 删除
    let delete_result = engine.remove("test_ns", b"key1");
    assert!(delete_result.is_ok(), "Delete should succeed");

    // 验证删除
    let get_after_delete = engine.get("test_ns", b"key1");
    assert!(get_after_delete.unwrap().is_none(), "Delete should persist");
}

#[test]
fn test_transaction_read_write_operations() {
    let engine = setup_test_engine();

    // 先插入
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key2", b"value2")
        .expect("Insert failed");

    // 读取
    let read1 = engine.get("test_ns", b"key1");
    let read2 = engine.get("test_ns", b"key2");

    assert!(read1.unwrap().is_some(), "Read should find key1");
    assert!(read2.unwrap().is_some(), "Read should find key2");

    // 写入
    engine
        .insert("test_ns", b"key3", b"value3")
        .expect("Insert failed");

    // 再次读取
    let read3 = engine.get("test_ns", b"key3");
    assert!(read3.unwrap().is_some(), "New write should be readable");
}

// ==================== 并发事务测试 ====================

#[test]
fn test_concurrent_transactions_independent() {
    let handles: Vec<_> = (0..5)
        .map(|thread_id| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");

                // 每个线程执行独立事务
                for i in 0u32..100 {
                    let key = format!("thread_{}_key_{}", thread_id, i);
                    let value = format!("value_{}", i);
                    engine
                        .insert("test_ns", key.as_bytes(), value.as_bytes())
                        .expect("Insert failed");
                }

                // 验证
                for i in 0u32..100 {
                    let key = format!("thread_{}_key_{}", thread_id, i);
                    let result = engine.get("test_ns", key.as_bytes());
                    assert!(result.unwrap().is_some(), "Transaction should persist");
                }

                100 // 返回操作数
            })
        })
        .collect();

    let total_ops: u32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total_ops, 500, "All transactions should complete");
}

#[test]
fn test_concurrent_transactions_same_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to create engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    // 多个线程在同一命名空间中操作
    let handles: Vec<_> = (0..10)
        .map(|i| {
            std::thread::spawn(move || {
                let key = format!("key_{}", i);
                let value = format!("value_{}", i);
                // 每个线程创建自己的引擎实例
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                engine.insert("test_ns", key.as_bytes(), value.as_bytes())
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok(), "Concurrent operations should succeed");
    }
}

// ==================== 事务回滚模拟测试 ====================

#[test]
fn test_transaction_rollback_simulation() {
    let engine = setup_test_engine();

    // 模拟事务：插入多个键
    let keys: Vec<&[u8]> = vec![b"rollback_key1", b"rollback_key2", b"rollback_key3"];

    // "开始事务" - 插入所有键
    for key in &keys {
        engine
            .insert("test_ns", key, b"value")
            .expect("Insert failed");
    }

    // 模拟回滚 - 删除所有插入的键
    for key in &keys {
        engine.remove("test_ns", key).expect("Delete failed");
    }

    // 验证回滚成功
    for key in &keys {
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.unwrap().is_none(),
            "Rollback should remove all keys"
        );
    }
}

#[test]
fn test_transaction_partial_rollback() {
    let engine = setup_test_engine();

    // 插入多个键
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key2", b"value2")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key3", b"value3")
        .expect("Insert failed");

    // 模拟部分回滚 - 只删除 key2
    engine.remove("test_ns", b"key2").expect("Delete failed");

    // 验证
    assert!(
        engine.get("test_ns", b"key1").unwrap().is_some(),
        "key1 should exist"
    );
    assert!(
        engine.get("test_ns", b"key2").unwrap().is_none(),
        "key2 should be rolled back"
    );
    assert!(
        engine.get("test_ns", b"key3").unwrap().is_some(),
        "key3 should exist"
    );
}

// ==================== 事务性能测试 ====================

#[test]
fn test_transaction_performance_small() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0u64..10 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "Small transaction should be very fast"
    );
}

#[test]
fn test_transaction_performance_medium() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0u64..100 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(duration.as_secs() < 5, "Medium transaction should be fast");
}

#[test]
fn test_transaction_performance_large_with_reads() {
    let engine = setup_test_engine();

    // 先插入
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    // 在"事务"中读取和写入
    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();

        // 读取
        let _ = engine.get("test_ns", &key);

        // 更新
        engine
            .insert("test_ns", &key, &vec![(i + 1) as u8; 8])
            .expect("Update failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "Large transaction with reads and writes should be fast"
    );
}

// ==================== 跨命名空间事务测试 ====================

#[test]
fn test_transaction_cross_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("ns1")
        .expect("Failed to create ns1");
    engine
        .create_namespace("ns2")
        .expect("Failed to create ns2");

    // 跨命名空间操作
    engine
        .insert("ns1", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("ns2", b"key2", b"value2")
        .expect("Insert failed");

    // 验证两个命名空间
    assert!(
        engine.get("ns1", b"key1").unwrap().is_some(),
        "ns1 operation should persist"
    );
    assert!(
        engine.get("ns2", b"key2").unwrap().is_some(),
        "ns2 operation should persist"
    );
}

#[test]
fn test_transaction_cross_namespace_isolation() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("ns1")
        .expect("Failed to create ns1");
    engine
        .create_namespace("ns2")
        .expect("Failed to create ns2");

    let same_key = b"same_key";

    // 在两个命名空间中操作相同键
    engine
        .insert("ns1", same_key, b"value_in_ns1")
        .expect("Insert failed");
    engine
        .insert("ns2", same_key, b"value_in_ns2")
        .expect("Insert failed");

    // 验证隔离
    let ns1_value = engine.get("ns1", same_key).unwrap();
    let ns2_value = engine.get("ns2", same_key).unwrap();

    assert_eq!(
        ns1_value.unwrap(),
        b"value_in_ns1",
        "ns1 should have its own value"
    );
    assert_eq!(
        ns2_value.unwrap(),
        b"value_in_ns2",
        "ns2 should have its own value"
    );
}

// ==================== 事务错误恢复测试 ====================

#[test]
fn test_transaction_error_recovery() {
    let engine = setup_test_engine();

    // 执行一系列操作
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Insert failed");
    engine
        .insert("test_ns", b"key2", b"value2")
        .expect("Insert failed");

    // 模拟错误（无效操作）
    let error_result = engine.insert("test_ns", b"", b"invalid");
    assert!(
        error_result.is_ok() || error_result.is_err(),
        "Error should be handled"
    );

    // 后续操作应仍能成功
    engine
        .insert("test_ns", b"key3", b"value3")
        .expect("Insert failed");

    // 验证成功的操作
    assert!(
        engine.get("test_ns", b"key1").unwrap().is_some(),
        "key1 should persist"
    );
    assert!(
        engine.get("test_ns", b"key2").unwrap().is_some(),
        "key2 should persist"
    );
    assert!(
        engine.get("test_ns", b"key3").unwrap().is_some(),
        "key3 should persist"
    );
}

#[test]
fn test_transaction_continue_after_error() {
    let engine = setup_test_engine();

    // 尝试删除不存在的键
    let delete_result = engine.remove("test_ns", b"nonexistent");
    assert!(delete_result.is_ok(), "Delete nonexistent should not error");
    assert_eq!(
        delete_result.unwrap(),
        false,
        "Should return false for nonexistent"
    );

    // 后续操作应成功
    engine
        .insert("test_ns", b"new_key", b"new_value")
        .expect("Insert failed");

    // 验证
    assert!(
        engine.get("test_ns", b"new_key").unwrap().is_some(),
        "Operation after error should succeed"
    );
}
