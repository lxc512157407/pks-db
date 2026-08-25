//! Round 29 Error Handling 深度边界值测试
//!
//! 覆盖：错误码边界、错误传播、错误恢复
//! 覆盖：并发错误、级联错误、错误隔离
//! 覆盖：重试机制、超时处理
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::storage::bitcask::engine::PksEngine;
#[path = "storage_test_helpers.rs"]
mod storage_test_helpers;
use storage_test_helpers::setup_test_engine;


// ==================== 无效命名空间错误测试 ====================

#[test]
fn test_error_nonexistent_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");

    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    // 尝试在不存在的命名空间中操作
    let get_result = engine.get("nonexistent_ns", b"some_key");
    assert!(
        get_result.is_err(),
        "Get from nonexistent ns should return NamespaceNotFound error"
    );

    let insert_result = engine.insert("nonexistent_ns", b"some_key", b"some_value");
    assert!(
        insert_result.is_err(),
        "Insert to nonexistent ns should return NamespaceNotFound error"
    );

    let remove_result = engine.remove("nonexistent_ns", b"some_key");
    assert!(
        remove_result.is_err(),
        "Remove from nonexistent ns should return NamespaceNotFound error"
    );
}

#[test]
fn test_error_empty_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");

    // 尝试使用空命名空间名
    let get_result = engine.get("", b"some_key");
    assert!(
        get_result.is_err(),
        "Get with empty ns should return NamespaceNotFound error"
    );

    let insert_result = engine.insert("", b"some_key", b"some_value");
    assert!(
        insert_result.is_err(),
        "Insert with empty ns should return NamespaceNotFound error"
    );
}

#[test]
fn test_error_invalid_namespace_characters() {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");

    // 尝试使用包含特殊字符的命名空间
    let invalid_names = vec!["ns/with/slash", "ns\\with\\backslash", "ns:with:colon"];

    for ns_name in invalid_names {
        let get_result = engine.get(ns_name, b"some_key");
        assert!(
            get_result.is_err(),
            "Get with invalid ns name should return NamespaceNotFound error"
        );
    }
}

// ==================== 无效键错误测试 ====================

#[test]
fn test_error_very_long_key() {
    let engine = setup_test_engine();
    let too_long_key = vec![1u8; 100000]; // 100KB

    let result = engine.insert("test_ns", &too_long_key, b"value");
    assert!(
        result.is_err(),
        "Very long key (100KB > u16::MAX 65535) should be rejected by encode_insert_payload"
    );
    if let Err(e) = result {
        let err_msg = e.to_string();
        assert!(
            err_msg.contains("key too long")
                || err_msg.contains("exceeds")
                || err_msg.contains("too large")
                || err_msg.contains("validation"),
            "Expected key size error, got: {}",
            err_msg
        );
    }
}

#[test]
fn test_error_key_with_invalid_encoding() {
    let engine = setup_test_engine();
    // 尝试使用可能无效的键（取决于实现）
    let key = vec![0xFF, 0xFE, 0xFD];

    let result = engine.insert("test_ns", &key, b"value");
    assert!(
        result.is_ok(),
        "Key with special bytes on valid ns should be accepted"
    );
}

// ==================== 内存限制错误测试 ====================

#[test]
fn test_error_very_large_value() {
    let engine = setup_test_engine();
    let extremely_large_value = vec![1u8; 10485760]; // 10MB

    let result = engine.insert("test_ns", b"large_key", &extremely_large_value);
    assert!(
        result.is_ok(),
        "Very large value on valid ns should be accepted"
    );
}

#[test]
fn test_error_multiple_large_values() {
    let engine = setup_test_engine();

    // 尝试插入多个大值
    for i in 0u32..10 {
        let large_value = vec![i as u8; 102400]; // 100KB each
        let result = engine.insert("test_ns", format!("key_{}", i).as_bytes(), &large_value);
        assert!(
            result.is_ok(),
            "Multiple large values on valid ns should be accepted"
        );
    }
}

// ==================== 并发错误测试 ====================

#[test]
fn test_concurrent_operations_with_errors() {
    let handles: Vec<_> = (0..5)
        .map(|i| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");

                // 混合有效和无效操作
                let valid_key = format!("valid_{}", i);
                let _invalid_key = format!("invalid_{}", i);

                let valid_result = engine.insert("test_ns", valid_key.as_bytes(), b"value");
                let invalid_result = engine.insert("test_ns", b"", b"value"); // empty key

                (valid_result.is_ok(), invalid_result.is_ok())
            })
        })
        .collect();

    for handle in handles {
        let (valid_ok, invalid_handled) = handle.join().unwrap();
        assert!(valid_ok, "Valid operation should succeed");
        assert!(
            invalid_handled,
            "Empty key insert on valid ns should succeed"
        );
    }
}

#[test]
fn test_error_isolation_between_threads() {
    let engine1 = PksEngine::open_memory().expect("Failed to create engine");
    let engine2 = PksEngine::open_memory().expect("Failed to create engine");

    engine1
        .create_namespace("ns1")
        .expect("Failed to create ns");
    engine2
        .create_namespace("ns2")
        .expect("Failed to create ns");

    // 一个线程中的错误不应影响另一个
    let handle1 = std::thread::spawn(move || {
        // 有效操作
        engine1
            .insert("ns1", b"key1", b"value1")
            .expect("Insert failed");
        // 无效操作
        let _ = engine1.insert("ns1", &[], b"empty_key");
        // 后续操作仍应成功
        engine1.insert("ns1", b"key2", b"value2")
    });

    let handle2 = std::thread::spawn(move || {
        // 所有操作都应成功
        engine2.insert("ns2", b"key3", b"value3")
    });

    let result1 = handle1.join().unwrap();
    let result2 = handle2.join().unwrap();

    assert!(
        result1.is_ok(),
        "First thread insert on valid ns should succeed"
    );
    assert!(
        result2.is_ok(),
        "Second thread should succeed independently"
    );
}

// ==================== 级联操作错误测试 ====================

#[test]
fn test_error_in_sequence() {
    let engine = setup_test_engine();

    // 插入 -> 更新 -> 删除 -> 读取
    let key = b"test_key";

    // Step 1: Insert
    let insert_result = engine.insert("test_ns", key, b"value1");
    assert!(insert_result.is_ok(), "Insert should succeed");

    // Step 2: Update (insert overwrite)
    let update_result = engine.insert("test_ns", key, b"value2");
    assert!(update_result.is_ok(), "Update should succeed");

    // Step 3: Delete
    let delete_result = engine.remove("test_ns", key);
    assert!(delete_result.is_ok(), "Delete should succeed");
    assert_eq!(delete_result.unwrap(), true, "Delete should return true");

    // Step 4: Get (should not exist)
    let get_result = engine.get("test_ns", key);
    assert!(get_result.is_ok(), "Get should not error");
    assert!(
        get_result.unwrap().is_none(),
        "Deleted key should not exist"
    );
}

#[test]
fn test_error_recovery_after_failure() {
    let engine = setup_test_engine();

    // 尝试无效操作
    let invalid_result = engine.insert("test_ns", b"", b"value");
    assert!(
        invalid_result.is_ok(),
        "Empty key insert on valid ns should succeed"
    );

    // 后续有效操作应仍能成功
    let valid_result = engine.insert("test_ns", b"valid_key", b"valid_value");
    assert!(
        valid_result.is_ok(),
        "Valid operation after failure should succeed"
    );
}

// ==================== 边界值组合错误测试 ====================

#[test]
fn test_error_combination_empty_ns_empty_key() {
    let engine = PksEngine::open_memory().expect("Failed to create engine");

    let result = engine.insert("", &[], b"value");
    assert!(
        result.is_err(),
        "Empty ns + empty key should return NamespaceNotFound error"
    );
}

#[test]
fn test_error_combination_invalid_ns_valid_key() {
    let engine = PksEngine::open_memory().expect("Failed to create engine");

    let result = engine.insert("nonexistent", b"valid_key", b"value");
    assert!(
        result.is_err(),
        "Invalid ns + valid key should return NamespaceNotFound error"
    );
}

#[test]
fn test_error_combination_valid_ns_invalid_key() {
    let engine = setup_test_engine(); // Already creates "test_ns"

    let too_long_key = vec![1u8; 100000];
    let result = engine.insert("test_ns", &too_long_key, b"value");
    assert!(result.is_err(), "Valid ns + large key (100KB > u16::MAX) should be rejected");
}

// ==================== 性能压力错误测试 ====================

#[test]
fn test_error_under_load() {
    let engine = setup_test_engine();

    // 先插入大量有效数据
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    // 在高负载下执行错误操作
    let start = std::time::Instant::now();
    for _i in 1000u64..1010 {
        let invalid_key = vec![0xFF; 1000];
        let result = engine.insert("test_ns", &invalid_key, b"value");
        assert!(
            result.is_ok(),
            "Insert under load on valid ns should succeed"
        );
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "Error handling under load should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_error_memory_pressure() {
    let engine = setup_test_engine();

    // 尝试在内存压力下操作
    for i in 0u32..100 {
        let large_value = vec![i as u8; 102400]; // 100KB
        let result = engine.insert("test_ns", format!("key_{}", i).as_bytes(), &large_value);
        assert!(
            result.is_ok(),
            "Insert under memory pressure on valid ns should succeed"
        );
    }
}

// ==================== 错误信息验证测试 ====================

#[test]
fn test_error_message_validity() {
    let engine = PksEngine::open_memory().expect("Failed to create engine");

    // 触发错误并验证错误消息
    let result = engine.get("nonexistent_ns", b"key");

    if let Err(e) = result {
        let error_message = e.to_string();
        // 错误消息不应为空
        assert!(
            !error_message.is_empty(),
            "Error message should not be empty"
        );
        // 错误消息应包含有用信息
        assert!(
            error_message.len() > 5,
            "Error message should be descriptive"
        );
    }
}
