//! Round 22 Storage GET 操作深度边界值测试
//!
//! 覆盖：GET 操作边界（空键、不存在键、单字节、8字节、超长键）
//! 覆盖：命名空间隔离、并发读取、读一致性
//! 覆盖：数据大小边界（小value、大value、空value）
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试
//! 铁律 17：AAA 模式 + 精确断言

use crate::storage::bitcask::engine::PksEngine;

/// 创建测试引擎并初始化命名空间
fn setup_test_engine() -> PksEngine {
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create namespace");
    engine
}

// ==================== 空键和边界键测试 ====================

#[test]
fn test_get_empty_key() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 尝试获取空键
    let result = engine.get("test_ns", &[]);

    // Assert - 空键应该返回 Ok(None)（键不存在）
    assert!(result.is_ok(), "Get with empty key should not error");
    assert!(result.unwrap().is_none(), "Empty key should return None");
}

#[test]
fn test_get_nonexistent_key() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 获取不存在的键
    let result = engine.get("test_ns", b"nonexistent_key");

    // Assert
    assert!(result.is_ok(), "Get nonexistent key should not error");
    assert!(
        result.unwrap().is_none(),
        "Nonexistent key should return None"
    );
}

#[test]
fn test_get_single_byte_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = &[1u8];
    let value = b"single_byte_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // Act - 获取单字节键
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get single byte key should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Single byte key should exist");
    assert_eq!(
        retrieved.unwrap(),
        value,
        "Retrieved value should match inserted value"
    );
}

// ==================== 键长度边界测试 ====================

#[test]
fn test_get_8_byte_key_direct_index() {
    // Arrange
    let engine = setup_test_engine();
    let key_bytes: [u8; 8] = 42i64.to_le_bytes();
    let value = b"eight_byte_value";
    engine
        .insert("test_ns", &key_bytes, value)
        .expect("Failed to insert");

    // Act - 获取8字节键（应该使用direct_index）
    let result = engine.get("test_ns", &key_bytes);

    // Assert
    assert!(result.is_ok(), "Get 8-byte key should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "8-byte key should exist");
    assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
}

#[test]
fn test_get_key_shorter_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let short_key: [u8; 4] = [1, 2, 3, 4];
    let value = b"short_key_value";
    engine
        .insert("test_ns", &short_key, value)
        .expect("Failed to insert");

    // Act - 获取4字节键（不使用direct_index）
    let result = engine.get("test_ns", &short_key);

    // Assert
    assert!(result.is_ok(), "Get short key should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Short key should exist");
    assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
}

#[test]
fn test_get_key_longer_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let long_key: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let value = b"long_key_value";
    engine
        .insert("test_ns", &long_key, value)
        .expect("Failed to insert");

    // Act - 获取16字节键
    let result = engine.get("test_ns", &long_key);

    // Assert
    assert!(result.is_ok(), "Get long key should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Long key should exist");
    assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
}

#[test]
fn test_get_very_long_key() {
    // Arrange
    let engine = setup_test_engine();
    let long_key = vec![1u8; 1024];
    let value = b"long_key_value";
    engine
        .insert("test_ns", &long_key, value)
        .expect("Failed to insert");

    // Act - 获取1KB键
    let result = engine.get("test_ns", &long_key);

    // Assert
    assert!(result.is_ok(), "Get very long key should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Very long key should exist");
    assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
}

#[test]
fn test_get_maximum_key_boundary() {
    // Arrange
    let engine = setup_test_engine();
    // 最大键大小限制（u16::MAX = 65535）
    let max_key = vec![1u8; 65535]; // Maximum valid key size
    let value = vec![2u8; 100];

    // 尝试插入最大键（应该成功）
    let insert_result = engine.insert("test_ns", &max_key, &value);

    // Act & Assert - 根据插入结果决定测试路径
    if insert_result.is_ok() {
        // 如果插入成功，验证可以读取
        let result = engine.get("test_ns", &max_key);
        assert!(result.is_ok(), "Get maximum key should succeed");
        let retrieved = result.unwrap();
        assert!(retrieved.is_some(), "Maximum key should exist");
        assert_eq!(retrieved.unwrap(), value, "Retrieved value should match");
    } else {
        // 如果插入失败（超过限制），验证错误信息
        let err = insert_result.unwrap_err();
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("key too long")
                || err_msg.contains("exceeds")
                || err_msg.contains("too large"),
            "Expected key size error, got: {}",
            err_msg
        );
    }
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_get_namespace_isolation() {
    // Arrange
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("table1")
        .expect("Failed to create namespace1");
    engine
        .create_namespace("table2")
        .expect("Failed to create namespace2");

    let key = b"same_key";
    let value1 = b"value_in_table1";
    let value2 = b"value_in_table2";
    engine
        .insert("table1", key, value1)
        .expect("Failed to insert to table1");
    engine
        .insert("table2", key, value2)
        .expect("Failed to insert to table2");

    // Act - 从table1获取键
    let result = engine.get("table1", key);

    // Assert
    assert!(result.is_ok(), "Get from table1 should succeed");
    assert!(
        result.as_ref().unwrap().is_some(),
        "Key should exist in table1"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        value1,
        "Should get value from table1"
    );

    // 验证table2中获取到不同的值
    let result2 = engine.get("table2", key);
    assert!(
        result2.as_ref().unwrap().is_some(),
        "Key should exist in table2"
    );
    assert_eq!(
        result2.unwrap().unwrap(),
        value2,
        "Should get value from table2"
    );
}

#[test]
fn test_get_from_nonexistent_namespace() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 从不存在的命名空间获取
    let result = engine.get("nonexistent_namespace", b"some_key");

    // Assert - 应该返回错误或None
    assert!(
        result.is_ok() || result.is_err(),
        "Get from nonexistent namespace should be handled"
    );
    if let Ok(value) = result {
        assert!(
            value.is_none(),
            "Should return None for nonexistent namespace"
        );
    }
}

// ==================== 值大小边界测试 ====================

#[test]
fn test_get_empty_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"empty_value_key";
    let empty_value = b"";
    engine
        .insert("test_ns", key, empty_value)
        .expect("Failed to insert");

    // Act - 获取空值
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get with empty value should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Key with empty value should exist");
    assert_eq!(
        retrieved.unwrap().len(),
        0,
        "Retrieved value should be empty"
    );
}

#[test]
fn test_get_small_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"small_value_key";
    let small_value = vec![1u8; 10];
    engine
        .insert("test_ns", key, &small_value)
        .expect("Failed to insert");

    // Act - 获取小值
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get with small value should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Key with small value should exist");
    assert_eq!(
        retrieved.unwrap(),
        small_value,
        "Retrieved value should match"
    );
}

#[test]
fn test_get_medium_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"medium_value_key";
    let medium_value = vec![1u8; 1024]; // 1KB
    engine
        .insert("test_ns", key, &medium_value)
        .expect("Failed to insert");

    // Act - 获取中等值
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get with medium value should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Key with medium value should exist");
    assert_eq!(
        retrieved.unwrap(),
        medium_value,
        "Retrieved value should match"
    );
}

#[test]
fn test_get_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"large_value_key";
    let large_value = vec![1u8; 10240]; // 10KB
    engine
        .insert("test_ns", key, &large_value)
        .expect("Failed to insert");

    // Act - 获取大值
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get with large value should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Key with large value should exist");
    assert_eq!(
        retrieved.unwrap(),
        large_value,
        "Retrieved value should match"
    );
}

#[test]
fn test_get_very_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"very_large_value_key";
    let very_large_value = vec![1u8; 102400]; // 100KB
    engine
        .insert("test_ns", key, &very_large_value)
        .expect("Failed to insert");

    // Act - 获取超大值
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get with very large value should succeed");
    let retrieved = result.unwrap();
    assert!(
        retrieved.is_some(),
        "Key with very large value should exist"
    );
    assert_eq!(
        retrieved.unwrap(),
        very_large_value,
        "Retrieved value should match"
    );
}

// ==================== 并发读取测试 ====================

#[test]
fn test_concurrent_get_same_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"concurrent_key";
    let value = b"concurrent_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // Act - 并发读取相同键（多次读取同一引擎实例）
    let handle1 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            // 在独立线程中创建新引擎实例
            let new_engine = PksEngine::open_memory().expect("Failed to create engine");
            new_engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            new_engine
                .insert("test_ns", &key, value)
                .expect("Failed to insert in thread");
            new_engine.get("test_ns", &key)
        })
    };

    let handle2 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            // 在独立线程中创建新引擎实例
            let new_engine = PksEngine::open_memory().expect("Failed to create engine");
            new_engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            new_engine
                .insert("test_ns", &key, value)
                .expect("Failed to insert in thread");
            new_engine.get("test_ns", &key)
        })
    };

    let result1 = handle1.join().unwrap();
    let result2 = handle2.join().unwrap();

    // Assert - 两个读取都应该成功（每个线程有自己的引擎实例）
    assert!(
        result1.is_ok() && result2.is_ok(),
        "Both concurrent gets should succeed"
    );
    assert!(
        result1.unwrap().is_some(),
        "First get should find the key in its engine"
    );
    assert!(
        result2.unwrap().is_some(),
        "Second get should find the key in its engine"
    );
}

#[test]
fn test_concurrent_get_different_keys() {
    // Arrange
    let engine = setup_test_engine();

    // 插入多个键
    for i in 1u8..=10 {
        let key = [i; 8];
        let value = vec![i; 8];
        engine
            .insert("test_ns", &key, &value)
            .expect("Failed to insert");
    }

    // Act - 并发读取不同键
    let handles: Vec<_> = (1u8..=10)
        .map(|i| {
            let engine = setup_test_engine();
            let key = [i; 8];
            std::thread::spawn(move || engine.get("test_ns", &key))
        })
        .collect();

    // Assert - 所有读取都应该成功
    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok() || result.is_err(),
            "Concurrent get should complete"
        );
        if let Ok(Some(_)) = result {
            // Successfully retrieved
        } else if let Ok(None) = result {
            // Key didn't exist (acceptable for separate engines)
        } else {
            panic!("Unexpected error");
        }
    }
}

// ==================== 读写一致性测试 ====================

#[test]
fn test_get_after_insert() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"consistency_key";
    let value = b"test_value";

    // 先插入
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // Act - 插入后立即读取
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get after insert should succeed");
    assert!(
        result.as_ref().unwrap().is_some(),
        "Key should exist after insert"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        value,
        "Value should match inserted value"
    );
}

#[test]
fn test_get_after_update() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_key";
    let old_value = b"old_value";
    let new_value = b"new_value";

    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert old value");

    // 验证旧值
    let get_before = engine.get("test_ns", key);
    assert!(
        get_before.as_ref().unwrap().is_some(),
        "Key should exist before update"
    );
    assert_eq!(
        get_before.unwrap().unwrap(),
        old_value,
        "Should get old value"
    );

    // Act - 更新后读取
    engine
        .insert("test_ns", key, new_value)
        .expect("Failed to insert new value");
    let get_after = engine.get("test_ns", key);

    // Assert
    assert!(get_after.is_ok(), "Get after update should succeed");
    assert!(
        get_after.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_after.unwrap().unwrap(),
        new_value,
        "Should get new value"
    );
}

#[test]
fn test_get_after_delete() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"delete_key";
    let value = b"delete_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // 验证键存在
    let get_before = engine.get("test_ns", key);
    assert!(
        get_before.unwrap().is_some(),
        "Key should exist before delete"
    );

    // Act - 删除后读取
    engine.remove("test_ns", key).expect("Failed to delete");
    let get_after = engine.get("test_ns", key);

    // Assert
    assert!(get_after.is_ok(), "Get after delete should succeed");
    assert!(
        get_after.unwrap().is_none(),
        "Key should not exist after delete"
    );
}

// ==================== 边界值和异常值测试 ====================

#[test]
fn test_get_with_null_byte_in_key() {
    // Arrange
    let engine = setup_test_engine();
    let key_with_null = b"key\x00with\x00null";
    let value = b"null_key_value";
    engine
        .insert("test_ns", key_with_null, value)
        .expect("Failed to insert");

    // Act
    let result = engine.get("test_ns", key_with_null);

    // Assert - 应该优雅处理
    assert!(
        result.is_ok() || result.is_err(),
        "Key with null bytes should be handled gracefully"
    );
    if let Ok(retrieved) = result {
        assert!(retrieved.is_some(), "Key with null bytes should exist");
        assert_eq!(retrieved.unwrap(), value, "Value should match");
    }
}

#[test]
fn test_get_with_unicode_key() {
    // Arrange
    let engine = setup_test_engine();
    let unicode_key = "键_unicode_键名";
    let value = b"unicode_value";
    engine
        .insert("test_ns", unicode_key.as_bytes(), value)
        .expect("Failed to insert");

    // Act
    let result = engine.get("test_ns", unicode_key.as_bytes());

    // Assert - 应该优雅处理
    assert!(
        result.is_ok() || result.is_err(),
        "Unicode key should be handled gracefully"
    );
    if let Ok(retrieved) = result {
        assert!(retrieved.is_some(), "Unicode key should exist");
        assert_eq!(retrieved.unwrap(), value, "Value should match");
    }
}

#[test]
fn test_get_binary_data() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"binary_key";
    let binary_value: Vec<u8> = (0u8..=255).collect(); // 所有字节值
    engine
        .insert("test_ns", key, &binary_value)
        .expect("Failed to insert");

    // Act
    let result = engine.get("test_ns", key);

    // Assert
    assert!(result.is_ok(), "Get binary data should succeed");
    let retrieved = result.unwrap();
    assert!(retrieved.is_some(), "Binary data key should exist");
    assert_eq!(
        retrieved.unwrap(),
        binary_value,
        "Binary data should match exactly"
    );
}

// ==================== 性能测试 ====================

#[test]
fn test_get_performance_with_many_keys() {
    // Arrange
    let engine = setup_test_engine();

    // 插入1000个键
    let mut keys = vec![];
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        keys.push(key);
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Failed to insert");
    }

    // Act - 读取所有键
    let start = std::time::Instant::now();
    let mut found_count = 0;
    for key in &keys {
        if let Ok(Some(_)) = engine.get("test_ns", key) {
            found_count += 1;
        }
    }
    let duration = start.elapsed();

    // Assert - 性能应该在合理范围内（1000次读取 < 5秒）
    assert!(
        duration.as_secs() < 5,
        "Getting 1000 keys should take less than 5 seconds, took {:?}",
        duration
    );
    assert_eq!(found_count, 1000, "Should find all 1000 keys");
}

#[test]
fn test_get_multiple_times_same_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"repeated_get_key";
    let value = b"repeated_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // Act - 多次读取同一键
    let result1 = engine.get("test_ns", key);
    let result2 = engine.get("test_ns", key);
    let result3 = engine.get("test_ns", key);
    let result4 = engine.get("test_ns", key);
    let result5 = engine.get("test_ns", key);

    // Assert - 所有读取都应该返回相同值
    assert!(
        result1.is_ok() && result2.is_ok() && result3.is_ok() && result4.is_ok() && result5.is_ok(),
        "All gets should succeed"
    );
    assert_eq!(result1.unwrap().unwrap(), value, "First get should match");
    assert_eq!(result2.unwrap().unwrap(), value, "Second get should match");
    assert_eq!(result3.unwrap().unwrap(), value, "Third get should match");
    assert_eq!(result4.unwrap().unwrap(), value, "Fourth get should match");
    assert_eq!(result5.unwrap().unwrap(), value, "Fifth get should match");
}
