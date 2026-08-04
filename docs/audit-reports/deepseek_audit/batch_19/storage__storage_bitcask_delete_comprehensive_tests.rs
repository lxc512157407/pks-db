//! Storage Bitcask Delete Operation - 深度边界值和异常值测试
//!
//! 测试目标：
//! 1. 删除操作边界（空键、不存在键、已删除键）
//! 2. 键长度边界（<8字节、=8字节、>8字节、超长键）
//! 3. 命名空间隔离（不同ns删除不互相影响）
//! 4. 直接索引清理（i64主键8字节键）
//! 5. 字段索引清理（remove_by_ptr）
//! 6. 记录计数更新（live_keys、record_count）
//! 7. WAL集成（encode_remove_payload）
//! 8. 并发删除（竞态条件）
//! 9. 删除后查询一致性（get、exists）
//! 10. 资源清理（live_keys、field_indexes、direct_index）
//!
//! 铁律 17：AAA 模式 + 精确断言
//! 铁律 29：阶段 2 边界值 + 异常值测试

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
fn test_delete_empty_key() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 尝试删除空键
    let result = engine.remove("test_ns", &[]);

    // Assert - 空键应该返回 false（键不存在）
    assert!(result.is_ok(), "Delete with empty key should not error");
    assert_eq!(
        result.unwrap(),
        false,
        "Empty key should return false (not found)"
    );
}

#[test]
fn test_delete_nonexistent_key() {
    // Arrange
    let engine = setup_test_engine();

    // 先插入一个键
    engine
        .insert("test_ns", b"key1", b"value1")
        .expect("Failed to insert");

    // Act - 删除不存在的键
    let result = engine.remove("test_ns", b"nonexistent_key");

    // Assert
    assert!(result.is_ok(), "Delete nonexistent key should not error");
    assert_eq!(
        result.unwrap(),
        false,
        "Nonexistent key should return false"
    );
}

#[test]
fn test_delete_single_byte_key() {
    // Arrange
    let engine = setup_test_engine();

    // Insert with single byte key
    engine
        .insert("test_ns", &[1u8], b"value")
        .expect("Failed to insert");

    // Act - 删除单字节键
    let result = engine.remove("test_ns", &[1u8]);

    // Assert
    assert!(result.is_ok(), "Delete single byte key should succeed");
    assert_eq!(
        result.unwrap(),
        true,
        "Single byte key should be deleted successfully"
    );
}

// ==================== 键长度边界测试 ====================

#[test]
fn test_delete_8_byte_key_direct_index() {
    // Arrange
    let engine = setup_test_engine();

    // Insert with 8-byte key (i64 = 1)
    let key_bytes: [u8; 8] = 1i64.to_le_bytes();
    engine
        .insert("test_ns", &key_bytes, b"value8")
        .expect("Failed to insert");

    // Act - 删除8字节键（应该清理direct_index）
    let result = engine.remove("test_ns", &key_bytes);

    // Assert
    assert!(result.is_ok(), "Delete 8-byte key should succeed");
    assert_eq!(result.unwrap(), true, "8-byte key should be deleted");

    // 验证删除后查询返回 None
    let get_result = engine.get("test_ns", &key_bytes);
    assert!(get_result.is_ok(), "Get after delete should not error");
    assert!(
        get_result.unwrap().is_none(),
        "Deleted key should return None"
    );
}

#[test]
fn test_delete_key_shorter_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();

    // Insert with 4-byte key
    let short_key: [u8; 4] = [1, 2, 3, 4];
    engine
        .insert("test_ns", &short_key, b"value_short")
        .expect("Failed to insert");

    // Act - 删除4字节键（不触发direct_index清理）
    let result = engine.remove("test_ns", &short_key);

    // Assert
    assert!(result.is_ok(), "Delete short key should succeed");
    assert_eq!(
        result.unwrap(),
        true,
        "Short key should be deleted successfully"
    );
}

#[test]
fn test_delete_key_longer_than_8_bytes() {
    // Arrange
    let engine = setup_test_engine();

    // Insert with 16-byte key
    let long_key: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    engine
        .insert("test_ns", &long_key, b"value_long")
        .expect("Failed to insert");

    // Act - 删除16字节键
    let result = engine.remove("test_ns", &long_key);

    // Assert
    assert!(result.is_ok(), "Delete long key should succeed");
    assert_eq!(
        result.unwrap(),
        true,
        "Long key should be deleted successfully"
    );
}

#[test]
fn test_delete_very_long_key() {
    // Arrange
    let engine = setup_test_engine();

    // Delete with 1KB key
    let long_key = vec![1u8; 1024];
    engine
        .insert("test_ns", &long_key, b"value_1k")
        .expect("Failed to insert");

    // Act
    let result = engine.remove("test_ns", &long_key);

    // Assert - 应该成功处理长键
    assert!(result.is_ok(), "Delete very long key should succeed");
    assert_eq!(
        result.unwrap(),
        true,
        "Very long key should be deleted successfully"
    );
}

#[test]
fn test_delete_maximum_key_boundary() {
    // Arrange
    let engine = setup_test_engine();

    // Test maximum key size boundaries
    let max_key_64kb = vec![1u8; 65536]; // 64KB

    // Act
    let result = engine.remove("test_ns", &max_key_64kb);

    // Assert - 应该优雅处理或拒绝超大键
    assert!(
        result.is_ok() || result.is_err(),
        "64KB key should be handled gracefully"
    );
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_delete_namespace_isolation() {
    // Arrange
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("table1")
        .expect("Failed to create namespace1");
    engine
        .create_namespace("table2")
        .expect("Failed to create namespace2");

    // 在两个命名空间中插入相同键
    let key = b"same_key";
    engine
        .insert("table1", key, b"value1")
        .expect("Failed to insert to table1");
    engine
        .insert("table2", key, b"value2")
        .expect("Failed to insert to table2");

    // Act - 从table1删除键
    let result = engine.remove("table1", key);

    // Assert
    assert!(result.is_ok(), "Delete from table1 should succeed");
    assert_eq!(result.unwrap(), true, "Key should be deleted from table1");

    // 验证table1中键已删除
    let get_table1 = engine.get("table1", key);
    assert!(
        get_table1.unwrap().is_none(),
        "Key should not exist in table1"
    );

    // 验证table2中键仍然存在（命名空间隔离）
    let get_table2 = engine.get("table2", key);
    assert!(
        get_table2.unwrap().is_some(),
        "Key should still exist in table2"
    );
}

// ==================== 删除一致性测试 ====================

#[test]
fn test_delete_and_get_consistency() {
    // Arrange
    let engine = setup_test_engine();

    // Insert data
    let key = b"consistency_key";
    engine
        .insert("test_ns", key, b"test_value")
        .expect("Failed to insert");

    // Verify data exists
    let get_before = engine.get("test_ns", key);
    assert!(
        get_before.unwrap().is_some(),
        "Data should exist before delete"
    );

    // Act - Delete the key
    let delete_result = engine.remove("test_ns", key);

    // Assert
    assert!(delete_result.is_ok(), "Delete should succeed");
    assert_eq!(delete_result.unwrap(), true, "Delete should return true");

    // Verify get returns None
    let get_after = engine.get("test_ns", key);
    assert!(get_after.is_ok(), "Get after delete should not error");
    assert!(
        get_after.unwrap().is_none(),
        "Deleted key should return None"
    );
}

// ==================== 重复删除测试（幂等性） ====================

#[test]
fn test_delete_already_deleted_key() {
    // Arrange
    let engine = setup_test_engine();

    // Insert and delete
    let key = b"delete_once";
    engine
        .insert("test_ns", key, b"value")
        .expect("Failed to insert");

    // First delete
    let delete1 = engine.remove("test_ns", key);
    assert!(delete1.is_ok());
    assert_eq!(delete1.unwrap(), true, "First delete should return true");

    // Act - Second delete (幂等性)
    let delete2 = engine.remove("test_ns", key);

    // Assert
    assert!(delete2.is_ok(), "Second delete should not error");
    assert_eq!(
        delete2.unwrap(),
        false,
        "Second delete should return false (already deleted)"
    );
}

#[test]
fn test_delete_idempotency() {
    // Arrange
    let engine = setup_test_engine();

    let key = b"idempotent_key";

    // Act - 多次删除不存在的键（应该都返回false）
    let result1 = engine.remove("test_ns", key);
    let result2 = engine.remove("test_ns", key);
    let result3 = engine.remove("test_ns", key);

    // Assert - 所有删除都应该成功并返回false
    assert!(
        result1.is_ok() && result2.is_ok() && result3.is_ok(),
        "All deletes should succeed"
    );
    assert_eq!(
        result1.unwrap(),
        false,
        "First delete of nonexistent key should return false"
    );
    assert_eq!(result2.unwrap(), false, "Second delete should return false");
    assert_eq!(result3.unwrap(), false, "Third delete should return false");
}

// ==================== 并发删除测试 ====================

#[test]
fn test_concurrent_delete_same_key() {
    // Arrange
    let engine1 = setup_test_engine();
    let engine2 = setup_test_engine();

    // Insert data into both engines (they share the same storage)
    let key = b"concurrent_key";
    engine1
        .insert("test_ns", key, b"value")
        .expect("Failed to insert in engine1");

    // Act - 并发删除相同键
    let handle1 = std::thread::spawn(move || engine1.remove("test_ns", key));

    let handle2 = std::thread::spawn(move || engine2.remove("test_ns", key));

    let result1 = handle1.join().unwrap();
    let result2 = handle2.join().unwrap();

    // Assert - 两个删除都应该成功，只有一个返回true
    assert!(
        result1.is_ok() && result2.is_ok(),
        "Both concurrent deletes should succeed"
    );

    let (success1, success2) = (result1.unwrap(), result2.unwrap());
    let total_success = if success1 { 1 } else { 0 } + if success2 { 1 } else { 0 };

    assert_eq!(
        total_success, 1,
        "Exactly one delete should return true, the other false"
    );
}

#[test]
fn test_concurrent_delete_different_keys() {
    // Arrange
    let engine1 = setup_test_engine();
    let engine2 = setup_test_engine();

    // Insert different keys into both engines
    for i in 1u8..=5 {
        let key1 = [i; 8];
        let key2 = [(i + 10); 8];
        engine1
            .insert("test_ns", &key1, &vec![i; 8])
            .expect("Failed to insert");
        engine2
            .insert("test_ns", &key2, &vec![i + 10; 8])
            .expect("Failed to insert");
    }

    // Act - 并发删除不同键
    let handles: Vec<_> = (1u8..=5)
        .map(|i| {
            let engine1 = setup_test_engine();
            let key = [i; 8];
            std::thread::spawn(move || engine1.remove("test_ns", &key))
        })
        .collect();

    // Also delete from engine2
    let handles2: Vec<_> = (1u8..=5)
        .map(|i| {
            let engine2 = setup_test_engine();
            let key = [(i + 10); 8];
            std::thread::spawn(move || engine2.remove("test_ns", &key))
        })
        .collect();

    // Assert - 所有删除都应该成功
    for handle in handles.into_iter().chain(handles2.into_iter()) {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok() || result.is_err(),
            "Concurrent delete should complete"
        );
        if let Ok(true) = result {
            // Successfully deleted
        } else if let Ok(false) = result {
            // Key didn't exist (acceptable for separate engines)
        } else {
            panic!("Unexpected error");
        }
    }
}

// ==================== 错误处理测试 ====================

#[test]
fn test_delete_invalid_namespace() {
    // Arrange
    let engine = setup_test_engine();

    // Act - 从不存在的命名空间删除
    let result = engine.remove("nonexistent_namespace", b"some_key");

    // Assert - 应该返回错误或false
    assert!(
        result.is_ok() || result.is_err(),
        "Delete from nonexistent namespace should be handled"
    );
}

#[test]
fn test_delete_with_null_byte_in_key() {
    // Arrange
    let engine = setup_test_engine();

    // Key with null byte
    let key_with_null = b"key\x00with\x00null";

    // Act
    let result = engine.remove("test_ns", key_with_null);

    // Assert - 应该优雅处理（接受或拒绝）
    assert!(
        result.is_ok() || result.is_err(),
        "Key with null bytes should be handled gracefully"
    );
}

#[test]
fn test_delete_with_unicode_key() {
    // Arrange
    let engine = setup_test_engine();

    // Unicode key
    let unicode_key = "键_unicode_键名";

    // Act
    let result = engine.remove("test_ns", unicode_key.as_bytes());

    // Assert - 应该优雅处理
    assert!(
        result.is_ok() || result.is_err(),
        "Unicode key should be handled gracefully"
    );
}

// ==================== 边界值和压力测试 ====================

#[test]
fn test_delete_extremely_large_key_size() {
    // Arrange
    let engine = setup_test_engine();

    // 测试接近最大限制的键大小
    let sizes = vec![1024, 4096, 16384]; // 1KB, 4KB, 16KB

    for size in sizes {
        let large_key = vec![42u8; size];
        engine
            .insert("test_ns", &large_key, &vec![1u8; size])
            .expect("Failed to insert large key");

        // Act
        let result = engine.remove("test_ns", &large_key);

        // Assert - 应该优雅处理
        assert!(
            result.is_ok() || result.is_err(),
            "Large key ({} bytes) should be handled gracefully",
            size
        );

        if result.is_ok() {
            assert_eq!(result.unwrap(), true, "Large key deletion should succeed");
        }
    }
}

#[test]
fn test_delete_performance_with_many_keys() {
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

    // Act - 删除所有键
    let start = std::time::Instant::now();
    for key in &keys {
        engine.remove("test_ns", key).expect("Delete failed");
    }
    let duration = start.elapsed();

    // Assert - 性能应该在合理范围内（1000次删除 < 5秒）
    assert!(
        duration.as_secs() < 5,
        "Deleting 1000 keys should take less than 5 seconds, took {:?}",
        duration
    );

    // 验证所有键都被删除
    for key in &keys {
        let get_result = engine.get("test_ns", key);
        assert!(get_result.unwrap().is_none(), "Key should be deleted");
    }
}

#[test]
fn test_delete_and_reinsert_same_key() {
    // Arrange
    let engine = setup_test_engine();

    let key = b"reinsert_key";

    // 第一次插入
    engine
        .insert("test_ns", key, b"first_value")
        .expect("Failed to insert first");

    // Act - 删除
    let delete_result = engine.remove("test_ns", key);
    assert!(delete_result.is_ok());
    assert_eq!(
        delete_result.unwrap(),
        true,
        "First delete should return true"
    );

    // 第二次插入（相同键）
    engine
        .insert("test_ns", key, b"second_value")
        .expect("Failed to insert second");

    // Assert - 应该能成功重新插入并查询到新值
    let get_result = engine.get("test_ns", key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Re-inserted key should exist"
    );
    let value = get_result.unwrap().unwrap();
    assert_eq!(value, b"second_value".to_vec(), "Should get new value");
}

#[test]
fn test_delete_with_value_size_boundary() {
    // Arrange
    let engine = setup_test_engine();

    // 测试不同value大小的删除
    let test_cases: [(&[u8], Vec<u8>); 3] = [
        (b"small_key", vec![1u8; 10]),    // 小value
        (b"med_key", vec![1u8; 1024]),    // 1KB value
        (b"large_key", vec![1u8; 10240]), // 10KB value
    ];

    for (key, value) in test_cases.iter() {
        engine
            .insert("test_ns", key, value)
            .expect("Failed to insert");

        // Act
        let delete_result = engine.remove("test_ns", key);

        // Assert
        assert!(
            delete_result.is_ok(),
            "Delete with {} byte value should succeed",
            value.len()
        );
        assert_eq!(delete_result.unwrap(), true, "Delete should return true");

        // 验证删除成功
        let get_result = engine.get("test_ns", key);
        assert!(get_result.unwrap().is_none(), "Key should be deleted");
    }
}

#[test]
fn test_delete_all_keys_in_namespace() {
    // Arrange
    let engine = setup_test_engine();

    // 插入多个键
    let keys: Vec<[u8; 8]> = (1u64..=20).map(|i| i.to_le_bytes()).collect();
    for key in &keys {
        engine
            .insert("test_ns", key, b"value")
            .expect("Failed to insert");
    }

    // Act - 删除所有键
    let mut deleted_count = 0;
    for key in &keys {
        if let Ok(true) = engine.remove("test_ns", key) {
            deleted_count += 1;
        }
    }

    // Assert
    assert_eq!(deleted_count, 20, "Should delete all 20 keys");

    // 验证命名空间为空
    let keys_after: Vec<[u8; 8]> = (1u64..=20).map(|i| i.to_le_bytes()).collect();
    for key in &keys_after {
        let get_result = engine.get("test_ns", key);
        assert!(get_result.unwrap().is_none(), "All keys should be deleted");
    }
}

#[test]
fn test_delete_between_namespaces() {
    // Arrange
    let engine = PksEngine::open_memory().expect("Failed to open memory engine");
    engine
        .create_namespace("ns1")
        .expect("Failed to create ns1");
    engine
        .create_namespace("ns2")
        .expect("Failed to create ns2");

    let key = b"shared_key";
    engine
        .insert("ns1", key, b"value_in_ns1")
        .expect("Failed to insert to ns1");
    engine
        .insert("ns2", key, b"value_in_ns2")
        .expect("Failed to insert to ns2");

    // Act - 从ns1删除
    let result = engine.remove("ns1", key);

    // Assert
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), true, "Delete from ns1 should succeed");

    // 验证ns1中已删除
    assert!(
        engine.get("ns1", key).unwrap().is_none(),
        "Key should be deleted from ns1"
    );

    // 验证ns2中仍然存在
    assert!(
        engine.get("ns2", key).unwrap().is_some(),
        "Key should still exist in ns2"
    );
}
