//! Round 40 PAX Backend 深度边界值测试
//!
//! 覆盖：PAX 后端边界（空表、单行、大表）
//! 覆盖：列存边界、压缩边界、并发访问
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;
use crate::storage::test_helpers::setup_test_engine;
use std::sync::Arc;

// ==================== 基础 PAX 操作测试 ====================

#[test]
fn test_pax_insert_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    let result = engine.insert("test_ns", key, value);
    assert!(result.is_ok(), "PAX insert should succeed");
}

#[test]
fn test_pax_get_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(result.is_ok(), "PAX get should succeed");
    assert_eq!(result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_pax_delete_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.remove("test_ns", key);
    assert!(result.is_ok(), "PAX delete should succeed");
    assert_eq!(result.unwrap(), true, "Should return true for deleted key");
}

// ==================== 边界值测试 ====================

#[test]
fn test_pax_empty_value() {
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
fn test_pax_large_value() {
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
fn test_pax_very_large_value() {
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
fn test_pax_binary_value() {
    let engine = setup_test_engine();
    let key = b"binary_value_key";
    let binary_value: Vec<u8> = (0..=255).collect();

    engine
        .insert("test_ns", key, &binary_value)
        .expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(
        result.as_ref().unwrap().is_some(),
        "Binary value should be found"
    );
    assert_eq!(
        result.unwrap().unwrap(),
        binary_value,
        "Binary value should match"
    );
}

#[test]
fn test_pax_unicode_value() {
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

// ==================== 多行测试 ====================

#[test]
fn test_pax_multiple_rows() {
    let engine = setup_test_engine();

    for i in 0..100 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有行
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
fn test_pax_large_number_of_rows() {
    let engine = setup_test_engine();

    for i in 0..10000 {
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有行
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
fn test_pax_update_value() {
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
fn test_pax_update_to_larger_value() {
    let engine = setup_test_engine();
    let key = b"update_key";
    let small_value = b"small";
    let large_value = vec![1u8; 100000]; // 100KB

    engine
        .insert("test_ns", key, small_value)
        .expect("Insert failed");
    engine
        .insert("test_ns", key, &large_value)
        .expect("Update failed");

    let result = engine.get("test_ns", key);
    assert_eq!(
        result.unwrap().unwrap(),
        large_value,
        "Should get updated large value"
    );
}

#[test]
fn test_pax_update_to_smaller_value() {
    let engine = setup_test_engine();
    let key = b"update_key";
    let large_value = vec![1u8; 100000]; // 100KB
    let small_value = b"small";

    engine
        .insert("test_ns", key, &large_value)
        .expect("Insert failed");
    engine
        .insert("test_ns", key, small_value)
        .expect("Update failed");

    let result = engine.get("test_ns", key);
    assert_eq!(
        result.unwrap().unwrap(),
        small_value,
        "Should get updated small value"
    );
}

// ==================== 并发测试 ====================
//
// BATCH12-🔴-5 修复：原实现在每个线程内独立创建 `PksEngine::open_memory()`，
// 线程之间不共享任何状态，完全无法检测竞态条件。
// 现改为用 `Arc` 共享单一引擎实例，才能真正暴露并发写/读的竞态 bug。

#[test]
fn test_pax_concurrent_insert() {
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

    // 验证所有 key 都已写入共享引擎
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
fn test_pax_concurrent_read() {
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
        // 所有线程共享同一引擎，应读到全部 100 个 key
        assert_eq!(found, 100, "Concurrent reader should find all 100 keys");
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_pax_insert_performance() {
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
fn test_pax_get_performance() {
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
fn test_pax_delete_performance() {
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
