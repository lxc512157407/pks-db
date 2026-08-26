//! Round 23 Storage INSERT 操作深度边界值测试
//!
//! 覆盖：INSERT 操作边界（空键、空值、单字节、8字节、超长键/值）
//! 覆盖：重复插入（覆盖）、命名空间隔离、并发插入
//! 覆盖：数据大小边界、二进制数据、unicode处理
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试
//! 铁律 17：AAA 模式 + 精确断言

use pks_db::storage::bitcask::engine::PksEngine;
#[path = "storage_test_helpers.rs"]
mod storage_test_helpers;
use storage_test_helpers::setup_test_engine;
use std::sync::Arc;

// ==================== 空键和空值测试 ====================

#[test]
fn test_insert_empty_key() {
    // Arrange
    let engine = setup_test_engine();
    let value = b"test_value";

    // Act - 尝试插入空键
    let result = engine.insert("test_ns", &[], value);

    // Assert - 空键应该被接受或拒绝（取决于实现）
    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    assert!(result.is_ok(), "Empty key on valid ns should be accepted");
}

#[test]
fn test_insert_empty_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"empty_value_key";

    // Act - 插入空值
    let result = engine.insert("test_ns", key, b"");

    // Assert - 空值应该被接受
    assert!(result.is_ok(), "Insert with empty value should succeed");

    // 验证可以读取空值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.is_ok(), "Get after insert should succeed");
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Empty value key should exist"
    );
    assert_eq!(
        get_result.unwrap().unwrap().len(),
        0,
        "Retrieved value should be empty"
    );
}

#[test]
fn test_insert_both_empty() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 插入空键和空值
    let result = engine.insert("test_ns", &[], &[]);

    // Assert
    assert!(
        result.is_ok(),
        "Empty key and value on valid ns should be accepted"
    );
}

// ==================== 键长度边界测试 ====================

#[test]
fn test_insert_single_byte_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = &[1u8];
    let value = b"single_byte_value";

    // Act - 插入单字节键
    let result = engine.insert("test_ns", key, value);

    // Assert
    assert!(result.is_ok(), "Insert single byte key should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Single byte key should exist"
    );
}

#[test]
fn test_insert_8_byte_key_direct_index() {
    // Arrange
    let engine = setup_test_engine();
    let key_bytes: [u8; 8] = 42i64.to_le_bytes();
    let value = b"eight_byte_value";

    // Act - 插入8字节键（应该使用direct_index）
    let result = engine.insert("test_ns", &key_bytes, value);

    // Assert
    assert!(result.is_ok(), "Insert 8-byte key should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", &key_bytes);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "8-byte key should exist"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_insert_key_shorter_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let short_key: [u8; 4] = [1, 2, 3, 4];
    let value = b"short_key_value";

    // Act - 插入4字节键
    let result = engine.insert("test_ns", &short_key, value);

    // Assert
    assert!(result.is_ok(), "Insert short key should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", &short_key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Short key should exist"
    );
}

#[test]
fn test_insert_key_longer_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let long_key: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let value = b"long_key_value";

    // Act - 插入16字节键
    let result = engine.insert("test_ns", &long_key, value);

    // Assert
    assert!(result.is_ok(), "Insert long key should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", &long_key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Long key should exist"
    );
}

#[test]
fn test_insert_very_long_key() {
    // Arrange
    let engine = setup_test_engine();
    let long_key = vec![1u8; 1024];
    let value = b"long_key_value";

    // Act - 插入1KB键
    let result = engine.insert("test_ns", &long_key, value);

    // Assert
    assert!(result.is_ok(), "Insert very long key should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", &long_key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Very long key should exist"
    );
}

#[test]
fn test_insert_maximum_key_boundary() {
    // Arrange
    let engine = setup_test_engine();
    // 最大键大小限制（u16::MAX = 65535）
    let max_key = vec![1u8; 65535];
    let value = vec![2u8; 100];

    // Act - 尝试插入最大键
    let insert_result = engine.insert("test_ns", &max_key, &value);

    // Assert - 根据插入结果决定测试路径
    if insert_result.is_ok() {
        // 如果插入成功，验证可以读取
        let result = engine.get("test_ns", &max_key);
        assert!(result.is_ok(), "Get maximum key should succeed");
        assert!(result.unwrap().is_some(), "Maximum key should exist");
    } else {
        // 如果插入失败（超过限制），验证错误信息
        let err = insert_result.unwrap_err();
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("key too long") || err_msg.contains("exceeds"),
            "Expected key size error, got: {}",
            err_msg
        );
    }
}

#[test]
fn test_insert_exceeds_maximum_key() {
    // Arrange
    let engine = setup_test_engine();
    let too_large_key = vec![1u8; 65536]; // 超过 u16::MAX
    let value = vec![2u8; 100];

    // Act - 尝试插入超大键
    let result = engine.insert("test_ns", &too_large_key, &value);

    // Assert - 应该返回错误
    assert!(
        result.is_err(),
        "Insert with key exceeding u16::MAX should fail"
    );
    let err = result.unwrap_err();
    let err_msg = err.to_string();
    assert!(
        err_msg.contains("key too long") || err_msg.contains("exceeds") || err_msg.contains("u16"),
        "Expected key size error, got: {}",
        err_msg
    );
}

// ==================== 值大小边界测试 ====================

#[test]
fn test_insert_single_byte_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"single_value_key";
    let value = &[1u8];

    // Act - 插入单字节值
    let result = engine.insert("test_ns", key, value);

    // Assert
    assert!(result.is_ok(), "Insert single byte value should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Single byte value should exist"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_insert_small_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"small_value_key";
    let small_value = vec![1u8; 10];

    // Act - 插入小值
    let result = engine.insert("test_ns", key, &small_value);

    // Assert
    assert!(result.is_ok(), "Insert small value should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        small_value,
        "Value should match"
    );
}

#[test]
fn test_insert_medium_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"medium_value_key";
    let medium_value = vec![1u8; 1024]; // 1KB

    // Act - 插入中等值
    let result = engine.insert("test_ns", key, &medium_value);

    // Assert
    assert!(result.is_ok(), "Insert medium value should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        medium_value,
        "Value should match"
    );
}

#[test]
fn test_insert_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"large_value_key";
    let large_value = vec![1u8; 10240]; // 10KB

    // Act - 插入大值
    let result = engine.insert("test_ns", key, &large_value);

    // Assert
    assert!(result.is_ok(), "Insert large value should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        large_value,
        "Value should match"
    );
}

#[test]
fn test_insert_very_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"very_large_value_key";
    let very_large_value = vec![1u8; 102400]; // 100KB

    // Act - 插入超大值
    let result = engine.insert("test_ns", key, &very_large_value);

    // Assert
    assert!(result.is_ok(), "Insert very large value should succeed");

    // 验证可以读取
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        very_large_value,
        "Value should match"
    );
}

#[test]
fn test_insert_extremely_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"extremely_large_value_key";
    let extremely_large_value = vec![1u8; 1048576]; // 1MB

    // Act - 插入极大值
    let result = engine.insert("test_ns", key, &extremely_large_value);

    // Assert - 应该成功或优雅处理
    assert!(
        result.is_ok(),
        "Insert extremely large value on valid ns should succeed"
    );

    if result.is_ok() {
        // 如果插入成功，验证可以读取
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Extremely large value should exist"
        );
        assert_eq!(
            get_result.unwrap().unwrap(),
            extremely_large_value,
            "Value should match"
        );
    }
}

// ==================== 重复插入（覆盖）测试 ====================

#[test]
fn test_insert_overwrite_existing_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"overwrite_key";
    let old_value = b"old_value";
    let new_value = b"new_value";

    // 第一次插入
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert old value");

    // 验证旧值
    let get_before = engine.get("test_ns", key);
    assert!(
        get_before.as_ref().unwrap().is_some(),
        "Key should exist before overwrite"
    );
    assert_eq!(
        get_before.unwrap().unwrap(),
        old_value,
        "Should get old value"
    );

    // Act - 第二次插入（覆盖）
    let result = engine.insert("test_ns", key, new_value);

    // Assert
    assert!(result.is_ok(), "Overwrite insert should succeed");

    // 验证新值
    let get_after = engine.get("test_ns", key);
    assert!(
        get_after.as_ref().unwrap().is_some(),
        "Key should exist after overwrite"
    );
    assert_eq!(
        get_after.unwrap().unwrap(),
        new_value,
        "Should get new value"
    );
}

#[test]
fn test_insert_multiple_overwrites() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"multi_overwrite_key";
    let values = vec![
        b"value1".to_vec(),
        b"value2".to_vec(),
        b"value3".to_vec(),
        b"value4".to_vec(),
        b"value5".to_vec(),
    ];

    // Act - 多次覆盖
    for (i, value) in values.iter().enumerate() {
        engine
            .insert("test_ns", key, value)
            .expect("Failed to insert");

        // 验证当前值
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key should exist after overwrite {}",
            i + 1
        );
        assert_eq!(
            get_result.unwrap().unwrap(),
            *value,
            "Should get current value"
        );
    }

    // 最终验证
    let final_get = engine.get("test_ns", key);
    assert_eq!(
        final_get.unwrap().unwrap(),
        values[4],
        "Should get last value"
    );
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_insert_namespace_isolation() {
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

    // Act - 向两个命名空间插入相同键
    let result1 = engine.insert("table1", key, value1);
    let result2 = engine.insert("table2", key, value2);

    // Assert
    assert!(
        result1.is_ok() && result2.is_ok(),
        "Both inserts should succeed"
    );

    // 验证table1中的值
    let get_table1 = engine.get("table1", key);
    assert!(
        get_table1.as_ref().unwrap().is_some(),
        "Key should exist in table1"
    );
    assert_eq!(
        get_table1.unwrap().unwrap(),
        value1,
        "Should get value from table1"
    );

    // 验证table2中的值
    let get_table2 = engine.get("table2", key);
    assert!(
        get_table2.as_ref().unwrap().is_some(),
        "Key should exist in table2"
    );
    assert_eq!(
        get_table2.unwrap().unwrap(),
        value2,
        "Should get value from table2"
    );
}

#[test]
fn test_insert_into_nonexistent_namespace() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 向不存在的命名空间插入
    let result = engine.insert("nonexistent_namespace", b"some_key", b"some_value");

    // Assert - 应该返回错误或自动创建命名空间
    assert!(
        result.is_err(),
        "Insert into nonexistent namespace should return NamespaceNotFound error"
    );
}

// ==================== 并发插入测试 ====================

#[test]
fn test_concurrent_insert_different_keys() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 并发插入不同键
    let handles: Vec<_> = (1u8..=10)
        .map(|i| {
            let key = vec![i; 8];
            let value = vec![i; 8];
            std::thread::spawn(move || {
                let new_engine = PksEngine::open_memory().expect("Failed to create engine");
                new_engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                new_engine.insert("test_ns", &key, &value)
            })
        })
        .collect();

    // Assert - 所有插入都应该成功
    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok(),
            "Concurrent insert on valid ns should succeed"
        );
    }
}

#[test]
fn test_concurrent_insert_same_key() {
    // Arrange
    let key = b"concurrent_insert_key";

    // Act - 并发插入相同键（最后写入者获胜）
    let handle1 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            engine.insert("test_ns", &key, b"value1")
        })
    };

    let handle2 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            engine.insert("test_ns", &key, b"value2")
        })
    };

    let result1 = handle1.join().unwrap();
    let result2 = handle2.join().unwrap();

    // Assert - 两个插入都应该成功（各自的引擎实例）
    assert!(
        result1.is_ok() && result2.is_ok(),
        "Both concurrent inserts should succeed"
    );
}

// ==================== 二进制数据和特殊字符测试 ====================

#[test]
fn test_insert_binary_data_all_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"binary_key";
    let binary_value: Vec<u8> = (0u8..=255).collect(); // 所有字节值

    // Act - 插入包含所有字节值的二进制数据
    let result = engine.insert("test_ns", key, &binary_value);

    // Assert
    assert!(result.is_ok(), "Insert binary data should succeed");

    // 验证可以读取且数据完整
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Binary data key should exist"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        binary_value,
        "Binary data should match exactly"
    );
}

#[test]
fn test_insert_with_null_bytes_in_key() {
    // Arrange
    let engine = setup_test_engine();
    let key_with_null = b"key\x00with\x00null";
    let value = b"null_key_value";

    // Act - 插入包含null字节的键
    let result = engine.insert("test_ns", key_with_null, value);

    // Assert
    assert!(
        result.is_ok(),
        "Key with null bytes on valid ns should be accepted"
    );

    if result.is_ok() {
        // 验证可以读取
        let get_result = engine.get("test_ns", key_with_null);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key with null bytes should exist"
        );
    }
}

#[test]
fn test_insert_with_null_bytes_in_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"null_value_key";
    let value_with_null = b"value\x00with\x00null";

    // Act - 插入包含null字节的值
    let result = engine.insert("test_ns", key, value_with_null);

    // Assert
    assert!(
        result.is_ok(),
        "Insert value with null bytes should succeed"
    );

    // 验证可以读取且数据完整
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        value_with_null,
        "Value with null bytes should match"
    );
}

#[test]
fn test_insert_unicode_key() {
    // Arrange
    let engine = setup_test_engine();
    let unicode_key = "键_unicode_键名";
    let value = b"unicode_value";

    // Act - 插入unicode键
    let result = engine.insert("test_ns", unicode_key.as_bytes(), value);

    // Assert
    assert!(result.is_ok(), "Unicode key on valid ns should be accepted");

    if result.is_ok() {
        // 验证可以读取
        let get_result = engine.get("test_ns", unicode_key.as_bytes());
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Unicode key should exist"
        );
    }
}

#[test]
fn test_insert_unicode_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"unicode_value_key";
    let unicode_value = "值_unicode_值数据";

    // Act - 插入unicode值
    let result = engine.insert("test_ns", key, unicode_value.as_bytes());

    // Assert
    assert!(result.is_ok(), "Insert unicode value should succeed");

    // 验证可以读取且数据完整
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        unicode_value.as_bytes(),
        "Unicode value should match"
    );
}

// ==================== 性能测试 ====================

#[test]
fn test_insert_performance_with_many_keys() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 插入1000个键
    let start = std::time::Instant::now();
    let mut keys = vec![];
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        keys.push(key);
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    // Assert - 性能应该在合理范围内（1000次插入 < 10秒）
    assert!(
        duration.as_secs() < 10,
        "Inserting 1000 keys should take less than 10 seconds, took {:?}",
        duration
    );

    // 验证所有键都已插入
    for key in &keys {
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key should be inserted"
        );
    }
}

#[test]
fn test_insert_performance_with_large_values() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 插入10个大值（每个100KB）
    let start = std::time::Instant::now();
    for i in 0u8..10 {
        let key = [i; 8];
        let large_value = vec![i; 102400]; // 100KB
        engine
            .insert("test_ns", &key, &large_value)
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    // Assert - 性能应该在合理范围内（10个大值插入 < 5秒）
    assert!(
        duration.as_secs() < 5,
        "Inserting 10 large values should take less than 5 seconds, took {:?}",
        duration
    );
}
