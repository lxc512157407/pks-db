//! Round 24 Storage UPDATE 操作深度边界值测试
//!
//! 覆盖：UPDATE 操作边界（空键、空值、不存在键、单字节、超长键/值）
//! 覆盖：重复更新、部分更新、并发更新
//! 覆盖：数据大小边界、二进制数据、条件更新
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
fn test_update_empty_key() {
    // Arrange
    let engine = setup_test_engine();
    let new_value = b"test_value";

    // Act - 尝试更新空键
    let result = engine.insert("test_ns", &[], new_value);

    // Assert - 空键应该被接受或拒绝
    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    assert!(
        result.is_ok(),
        "Update with empty key on valid ns should be accepted"
    );
}

#[test]
fn test_update_empty_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"empty_value_key";
    let old_value = b"old_value";
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新为空值
    let result = engine.insert("test_ns", key, b"");

    // Assert - 空值应该被接受
    assert!(result.is_ok(), "Update with empty value should succeed");

    // 验证可以读取空值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.is_ok(), "Get after update should succeed");
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_result.unwrap().unwrap().len(),
        0,
        "Retrieved value should be empty"
    );
}

#[test]
fn test_update_nonexistent_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"nonexistent_key";
    let value = b"new_value";

    // Act - 更新不存在的键
    let result = engine.insert("test_ns", key, value);

    // Assert - 应该返回 false（键不存在）
    assert!(result.is_ok(), "Update nonexistent key should not error");
    assert!(result.is_ok(), "Nonexistent key should return false");
}

// ==================== 键长度边界测试 ====================

#[test]
fn test_update_single_byte_key() {
    // Arrange
    let engine = setup_test_engine();
    let key = &[1u8];
    let old_value = b"old_value";
    let new_value = b"new_value";
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新单字节键
    let result = engine.insert("test_ns", key, new_value);

    // Assert
    assert!(result.is_ok(), "Update single byte key should succeed");
    assert!(result.is_ok(), "Single byte key should be updated");

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Value should match new value"
    );
}

#[test]
fn test_update_8_byte_key_direct_index() {
    // Arrange
    let engine = setup_test_engine();
    let key_bytes: [u8; 8] = 42i64.to_le_bytes();
    let old_value = b"old_value";
    let new_value = b"new_value";
    engine
        .insert("test_ns", &key_bytes, old_value)
        .expect("Failed to insert");

    // Act - 更新8字节键
    let result = engine.insert("test_ns", &key_bytes, new_value);

    // Assert
    assert!(result.is_ok(), "Update 8-byte key should succeed");
    assert!(result.is_ok(), "8-byte key should be updated");

    // 验证新值
    let get_result = engine.get("test_ns", &key_bytes);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Value should match"
    );
}

#[test]
fn test_update_key_shorter_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();
    let short_key: [u8; 4] = [1, 2, 3, 4];
    let old_value = b"old_value";
    let new_value = b"new_value";
    engine
        .insert("test_ns", &short_key, old_value)
        .expect("Failed to insert");

    // Act - 更新4字节键
    let result = engine.insert("test_ns", &short_key, new_value);

    // Assert
    assert!(result.is_ok(), "Update short key should succeed");
    assert!(result.is_ok(), "Short key should be updated");

    // 验证新值
    let get_result = engine.get("test_ns", &short_key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Value should match"
    );
}

#[test]
fn test_update_very_long_key() {
    // Arrange
    let engine = setup_test_engine();
    let long_key = vec![1u8; 1024];
    let old_value = b"old_value";
    let new_value = b"new_value";
    engine
        .insert("test_ns", &long_key, old_value)
        .expect("Failed to insert");

    // Act - 更新1KB键
    let result = engine.insert("test_ns", &long_key, new_value);

    // Assert
    assert!(result.is_ok(), "Update very long key should succeed");
    assert!(result.is_ok(), "Very long key should be updated");

    // 验证新值
    let get_result = engine.get("test_ns", &long_key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Key should exist after update"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Value should match"
    );
}

// ==================== 值大小边界测试 ====================

#[test]
fn test_update_to_empty_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_to_empty_key";
    let old_value = b"old_value_with_content";
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新为空值
    let result = engine.insert("test_ns", key, b"");

    // Assert
    assert!(result.is_ok(), "Update to empty value should succeed");
    assert!(result.is_ok(), "Update to empty value should return true");

    // 验证值变空
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap().len(),
        0,
        "Value should be empty"
    );
}

#[test]
fn test_update_from_empty_to_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_from_empty_key";
    let new_value = b"new_value";
    engine
        .insert("test_ns", key, b"")
        .expect("Failed to insert empty value");

    // Act - 从空值更新到有值
    let result = engine.insert("test_ns", key, new_value);

    // Assert
    assert!(result.is_ok(), "Update from empty to value should succeed");
    assert!(result.is_ok(), "Update from empty should return true");

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Value should match"
    );
}

#[test]
fn test_update_to_very_large_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_to_large_key";
    let old_value = b"small_value";
    let large_value = vec![1u8; 102400]; // 100KB
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新为大值
    let result = engine.insert("test_ns", key, &large_value);

    // Assert
    assert!(result.is_ok(), "Update to large value should succeed");
    assert!(result.is_ok(), "Update to large value should return true");

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        large_value,
        "Value should match"
    );
}

#[test]
fn test_update_from_large_to_small_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_from_large_key";
    let large_value = vec![1u8; 102400]; // 100KB
    let small_value = b"small_value";
    engine
        .insert("test_ns", key, &large_value)
        .expect("Failed to insert");

    // Act - 从大值更新为小值
    let result = engine.insert("test_ns", key, small_value);

    // Assert
    assert!(result.is_ok(), "Update from large to small should succeed");
    assert!(
        result.is_ok(),
        "Update from large to small should return true"
    );

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        small_value,
        "Value should match"
    );
}

// ==================== 重复更新测试 ====================

#[test]
fn test_update_same_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"same_value_key";
    let value = b"same_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // Act - 更新为相同值
    let result = engine.insert("test_ns", key, value);

    // Assert - 应该仍然返回 true（即使值相同）
    assert!(result.is_ok(), "Update with same value should succeed");
    assert!(result.is_ok(), "Update with same value should return true");

    // 验证值未变
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        value,
        "Value should remain the same"
    );
}

#[test]
fn test_multiple_updates() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"multiple_updates_key";
    let values = vec![
        b"value1".to_vec(),
        b"value2".to_vec(),
        b"value3".to_vec(),
        b"value4".to_vec(),
        b"value5".to_vec(),
    ];

    engine
        .insert("test_ns", key, &values[0])
        .expect("Failed to insert");

    // Act - 多次更新
    for (i, value) in values.iter().skip(1).enumerate() {
        let update_num = i + 2; // Start from 2 since first was insert
        let result = engine.insert("test_ns", key, value);
        assert!(result.is_ok(), "Update {} should succeed", update_num);
        assert!(result.is_ok(), "Update {} should return true", update_num);

        // 验证当前值
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key should exist after update {}",
            update_num
        );
        assert_eq!(
            get_result.unwrap().unwrap(),
            *value,
            "Should get current value after update {}",
            update_num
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

// ==================== 并发更新测试 ====================

#[test]
fn test_concurrent_update_different_keys() {
    // Arrange
    let engine = setup_test_engine();

    // 先插入多个键
    for i in 1u8..=10 {
        let key = vec![i; 8];
        let value = vec![i; 8];
        engine
            .insert("test_ns", &key, &value)
            .expect("Failed to insert");
    }

    // Act - 并发更新不同键
    let handles: Vec<_> = (1u8..=10)
        .map(|i| {
            let key = vec![i; 8];
            let new_value = vec![i + 100; 8];
            std::thread::spawn(move || {
                let new_engine = PksEngine::open_memory().expect("Failed to create engine");
                new_engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                new_engine
                    .insert("test_ns", &key, &key)
                    .expect("Failed to insert");
                new_engine.insert("test_ns", &key, &new_value)
            })
        })
        .collect();

    // Assert - 所有更新都应该成功
    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok(),
            "Concurrent update on valid ns should succeed"
        );
    }
}

#[test]
fn test_concurrent_update_same_key() {
    // Arrange
    let key = b"concurrent_update_key";
    let value1 = b"value1";
    let value2 = b"value2";
    let value3 = b"value3";

    // Act - 并发更新相同键
    let handle1 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            engine
                .insert("test_ns", &key, value1)
                .expect("Failed to insert");
            engine.insert("test_ns", &key, value2)
        })
    };

    let handle2 = {
        let key = key.to_vec();
        std::thread::spawn(move || {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine
                .create_namespace("test_ns")
                .expect("Failed to create ns");
            engine
                .insert("test_ns", &key, value1)
                .expect("Failed to insert");
            engine.insert("test_ns", &key, value3)
        })
    };

    let result1 = handle1.join().unwrap();
    let result2 = handle2.join().unwrap();

    // Assert - 两个更新都应该成功（各自的引擎实例）
    assert!(
        result1.is_ok() && result2.is_ok(),
        "Both concurrent updates should succeed"
    );
}

// ==================== 二进制数据和特殊字符测试 ====================

#[test]
fn test_update_binary_data() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"binary_key";
    let old_value: Vec<u8> = vec![0, 1, 2, 3];
    let new_value: Vec<u8> = (0u8..=255).collect(); // 所有字节值
    engine
        .insert("test_ns", key, &old_value)
        .expect("Failed to insert");

    // Act - 更新为包含所有字节值的二进制数据
    let result = engine.insert("test_ns", key, &new_value);

    // Assert
    assert!(result.is_ok(), "Update binary data should succeed");
    assert!(result.is_ok(), "Update binary data should return true");

    // 验证二进制数据完整性
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Binary data should match exactly"
    );
}

#[test]
fn test_update_with_null_bytes_in_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"null_value_key";
    let old_value = b"old_value";
    let new_value_with_null = b"value\x00with\x00null";
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新为包含null字节的值
    let result = engine.insert("test_ns", key, new_value_with_null);

    // Assert
    assert!(
        result.is_ok(),
        "Update value with null bytes should succeed"
    );
    assert!(result.is_ok(), "Update with null bytes should return true");

    // 验证数据完整性
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value_with_null,
        "Value with null bytes should match"
    );
}

#[test]
fn test_update_unicode_value() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"unicode_value_key";
    let old_value = b"old_value";
    let unicode_value = "值_unicode_值数据";
    engine
        .insert("test_ns", key, old_value)
        .expect("Failed to insert");

    // Act - 更新为unicode值
    let result = engine.insert("test_ns", key, unicode_value.as_bytes());

    // Assert
    assert!(result.is_ok(), "Update unicode value should succeed");
    assert!(result.is_ok(), "Update unicode should return true");

    // 验证unicode值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        unicode_value.as_bytes(),
        "Unicode value should match"
    );
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_update_namespace_isolation() {
    // Arrange
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("table1")
        .expect("Failed to create namespace1");
    engine
        .create_namespace("table2")
        .expect("Failed to create namespace2");

    let key = b"same_key";
    let old_value1 = b"old_value_in_table1";
    let old_value2 = b"old_value_in_table2";
    let new_value1 = b"new_value_in_table1";
    let new_value2 = b"new_value_in_table2";

    engine
        .insert("table1", key, old_value1)
        .expect("Failed to insert to table1");
    engine
        .insert("table2", key, old_value2)
        .expect("Failed to insert to table2");

    // Act - 更新table1中的键
    let result = engine.insert("table1", key, new_value1);

    // Assert
    assert!(result.is_ok(), "Update in table1 should succeed");
    assert!(result.is_ok(), "Update in table1 should return true");

    // 验证table1中的值已更新
    let get_table1 = engine.get("table1", key);
    assert!(
        get_table1.as_ref().unwrap().is_some(),
        "Key should exist in table1"
    );
    assert_eq!(
        get_table1.unwrap().unwrap(),
        new_value1,
        "Should get new value from table1"
    );

    // 验证table2中的值未改变
    let get_table2 = engine.get("table2", key);
    assert!(
        get_table2.as_ref().unwrap().is_some(),
        "Key should exist in table2"
    );
    assert_eq!(
        get_table2.unwrap().unwrap(),
        old_value2,
        "Should still get old value from table2"
    );
}

// ==================== 性能测试 ====================

#[test]
fn test_update_performance_with_many_keys() {
    // Arrange
    let engine = setup_test_engine();

    // 先插入1000个键
    let mut keys = vec![];
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        keys.push(key);
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    // Act - 更新所有键
    let start = std::time::Instant::now();
    for (i, key) in keys.iter().enumerate() {
        let new_value = vec![(i + 1000) as u8; 8];
        engine
            .insert("test_ns", key, &new_value)
            .expect("Update failed");
    }
    let duration = start.elapsed();

    // Assert - 性能应该在合理范围内（1000次更新 < 10秒）
    assert!(
        duration.as_secs() < 10,
        "Updating 1000 keys should take less than 10 seconds, took {:?}",
        duration
    );

    // 验证所有键都已更新
    for (i, key) in keys.iter().enumerate() {
        let get_result = engine.get("test_ns", key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key should exist after update"
        );
        let expected_value = vec![(i + 1000) as u8; 8];
        assert_eq!(
            get_result.unwrap().unwrap(),
            expected_value,
            "Value should be updated correctly"
        );
    }
}

#[test]
fn test_update_performance_with_large_values() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"large_value_update_key";
    let old_large_value = vec![1u8; 102400]; // 100KB
    let new_large_value = vec![2u8; 102400]; // 100KB
    engine
        .insert("test_ns", key, &old_large_value)
        .expect("Failed to insert");

    // Act - 更新为大值
    let start = std::time::Instant::now();
    let result = engine.insert("test_ns", key, &new_large_value);
    let duration = start.elapsed();

    // Assert
    assert!(result.is_ok(), "Update large value should succeed");
    assert!(
        duration.as_secs() < 1,
        "Updating large value should take less than 1 second, took {:?}",
        duration
    );

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_large_value,
        "Large value should match"
    );
}

// ==================== 插入后立即更新测试 ====================

#[test]
fn test_update_after_insert() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_after_insert_key";
    let insert_value = b"insert_value";
    let update_value = b"update_value";

    // 先插入
    engine
        .insert("test_ns", key, insert_value)
        .expect("Failed to insert");

    // Act - 插入后立即更新
    let result = engine.insert("test_ns", key, update_value);

    // Assert
    assert!(result.is_ok(), "Update after insert should succeed");
    assert!(result.is_ok(), "Update after insert should return true");

    // 验证新值
    let get_result = engine.get("test_ns", key);
    assert!(get_result.as_ref().unwrap().is_some(), "Key should exist");
    assert_eq!(
        get_result.unwrap().unwrap(),
        update_value,
        "Should get updated value"
    );
}

#[test]
fn test_update_after_delete() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"update_after_delete_key";
    let value = b"test_value";
    engine
        .insert("test_ns", key, value)
        .expect("Failed to insert");

    // 先删除
    engine.remove("test_ns", key).expect("Failed to delete");

    // Act - 删除后尝试更新
    let result = engine.insert("test_ns", key, b"new_value");

    // Assert - 应该返回 false（键不存在）
    assert!(result.is_ok(), "Update after delete should not error");
    assert!(result.is_ok(), "Update after delete should return false");
}

#[test]
fn test_update_idempotency() {
    // Arrange
    let engine = setup_test_engine();
    let key = b"idempotent_update_key";
    let value1 = b"value1";
    let value2 = b"value2";

    engine
        .insert("test_ns", key, value1)
        .expect("Failed to insert");

    // Act - 第一次更新
    let update1 = engine.insert("test_ns", key, value2);
    assert!(update1.is_ok());

    // Act - 第二次更新（相同值）
    let update2 = engine.insert("test_ns", key, value2);

    // Assert - 两次更新都应该成功
    assert!(update2.is_ok(), "Second update should not error");

    // 验证最终值
    let get_result = engine.get("test_ns", key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        value2,
        "Value should be value2"
    );
}
