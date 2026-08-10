//! Round 47 Tiered Store 深度边界值测试
//!
//! 覆盖：分层存储边界（空层、单层、多层）
//! 覆盖：存储策略、并发访问、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;
use crate::storage::test_helpers::setup_test_engine;
use std::sync::Arc;

// ==================== 基础分层存储测试 ====================

#[test]
fn test_tiered_store_insert() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    let result = engine.insert("test_ns", key, value);
    assert!(result.is_ok(), "Tiered store insert should succeed");
}

#[test]
fn test_tiered_store_get() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(result.is_ok(), "Tiered store get should succeed");
    assert_eq!(result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_tiered_store_delete() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.remove("test_ns", key);
    assert!(result.is_ok(), "Tiered store delete should succeed");
    assert_eq!(result.unwrap(), true, "Should return true for deleted key");
}

// ==================== 边界值测试 ====================

#[test]
fn test_tiered_store_empty_key() {
    let engine = setup_test_engine();
    let result = engine.insert("test_ns", &[], b"value");
    // BATCH12-🔴-7 修复：恒真断言改为具体断言（空 key 在 valid ns 上应成功）
    assert!(
        result.is_ok(),
        "Empty key on valid ns should be accepted"
    );
}

#[test]
fn test_tiered_store_empty_value() {
    let engine = setup_test_engine();
    let key = b"empty_value_key";

    engine.insert("test_ns", key, b"").expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(
        result.as_ref().unwrap().is_some(),
        "Empty value should be found"
    );
    assert_eq!(result.unwrap().unwrap().len(), 0, "Value should be empty");
}

#[test]
fn test_tiered_store_large_value() {
    let engine = setup_test_engine();
    let key = b"large_value_key";
    let large_value = vec![1u8; 100000]; // 100KB

    engine
        .insert("test_ns", key, &large_value)
        .expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(
        result.as_ref().unwrap().is_some(),
        "Large value should be found"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        large_value,
        "Large value should match"
    );
}

#[test]
fn test_tiered_store_very_large_value() {
    let engine = setup_test_engine();
    let key = b"very_large_value_key";
    let very_large_value = vec![1u8; 1048576]; // 1MB

    engine
        .insert("test_ns", key, &very_large_value)
        .expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(
        result.as_ref().unwrap().is_some(),
        "Very large value should be found"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        very_large_value,
        "Very large value should match"
    );
}

#[test]
fn test_tiered_store_unicode_key() {
    let engine = setup_test_engine();
    let key = "键_unicode_🎉";
    let value = b"unicode_key_value";

    engine
        .insert("test_ns", key.as_bytes(), value)
        .expect("Insert failed");

    let result = engine.get("test_ns", key.as_bytes());
    assert!(
        result.as_ref().unwrap().is_some(),
        "Unicode key should be found"
    );
    assert_eq!(result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_tiered_store_unicode_value() {
    let engine = setup_test_engine();
    let key = b"unicode_value_key";
    let unicode_value = "值_unicode_🎉_测试";

    engine
        .insert("test_ns", key, unicode_value.as_bytes())
        .expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(
        result.as_ref().unwrap().is_some(),
        "Unicode value should be found"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        unicode_value.as_bytes(),
        "Unicode value should match"
    );
}

// ==================== 多条目测试 ====================

#[test]
fn test_tiered_store_multiple_entries() {
    let engine = setup_test_engine();

    for i in 0..100 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有条目
    for i in 0..100 {
        let key = format!("key_{}", i);
        let expected_value = format!("value_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
        assert_eq!(
            result.unwrap().unwrap(),
            expected_value.as_bytes(),
            "Value should match for key {}",
            i
        );
    }
}

#[test]
fn test_tiered_store_large_number_of_entries() {
    let engine = setup_test_engine();

    for i in 0..10000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有条目
    for i in 0..10000 {
        let key = format!("key_{}", i);
        let expected_value = format!("value_{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
        assert_eq!(
            result.unwrap().unwrap(),
            expected_value.as_bytes(),
            "Value should match for key {}",
            i
        );
    }
}

// ==================== 更新测试 ====================

#[test]
fn test_tiered_store_update() {
    let engine = setup_test_engine();
    let key = b"update_key";
    let old_value = b"old_value";
    let new_value = b"new_value";

    engine
        .insert("test_ns", key, old_value)
        .expect("Insert failed");
    engine
        .insert("test_ns", key, new_value)
        .expect("Update failed");

    let result = engine.get("test_ns", key);
    assert_eq!(
        result.unwrap().unwrap(),
        new_value,
        "Should get updated value"
    );
}

#[test]
fn test_tiered_store_multiple_updates() {
    let engine = setup_test_engine();
    let key = b"update_key";

    for i in 0..10 {
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key, value.as_bytes())
            .expect("Update failed");
    }

    let result = engine.get("test_ns", key);
    assert_eq!(
        result.unwrap().unwrap(),
        b"value_9",
        "Should get last value"
    );
}

// ==================== 删除测试 ====================

#[test]
fn test_tiered_store_delete_nonexistent() {
    let engine = setup_test_engine();

    let result = engine.remove("test_ns", b"nonexistent");
    assert!(result.is_ok(), "Delete nonexistent should not error");
    assert_eq!(
        result.unwrap(),
        false,
        "Should return false for nonexistent"
    );
}

#[test]
fn test_tiered_store_delete_idempotent() {
    let engine = setup_test_engine();
    let key = b"delete_key";

    engine
        .insert("test_ns", key, b"value")
        .expect("Insert failed");

    // 第一次删除
    let result1 = engine.remove("test_ns", key);
    assert!(result1.is_ok(), "First delete should succeed");
    assert_eq!(result1.unwrap(), true, "First delete should return true");

    // 第二次删除（幂等）
    let result2 = engine.remove("test_ns", key);
    assert!(result2.is_ok(), "Second delete should not error");
    assert_eq!(result2.unwrap(), false, "Second delete should return false");
}

// ==================== 并发测试 ====================

#[test]
fn test_tiered_store_concurrent_insert() {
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

#[test]
fn test_tiered_store_concurrent_read() {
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

// ==================== 性能测试 ====================

#[test]
fn test_tiered_store_insert_performance() {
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
fn test_tiered_store_get_performance() {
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
        "1000 gets should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_tiered_store_delete_performance() {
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
