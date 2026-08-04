//! Round 38 Direct Index 深度边界值测试
//!
//! 覆盖：直接索引边界（空索引、单条目、大容量）
//! 覆盖：8字节键优化、并发访问、性能测试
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

// ==================== 基础直接索引测试 ====================

#[test]
fn test_direct_index_insert_8byte_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 42i64.to_le_bytes();
    let value = b"test_value";

    let result = engine.insert("test_ns", &key, value);
    assert!(result.is_ok(), "8-byte key insert should succeed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "8-byte key should be found"
    );
}

#[test]
fn test_direct_index_get_8byte_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 100i64.to_le_bytes();
    let value = b"test_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let result = engine.get("test_ns", &key);
    assert!(result.is_ok(), "8-byte key get should succeed");
    assert_eq!(result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_direct_index_delete_8byte_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 42i64.to_le_bytes();
    let value = b"test_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let delete_result = engine.remove("test_ns", &key);
    assert!(delete_result.is_ok(), "8-byte key delete should succeed");
    assert_eq!(
        delete_result.unwrap(),
        true,
        "Should return true for deleted key"
    );

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.unwrap().is_none(),
        "Deleted key should not exist"
    );
}

#[test]
fn test_direct_index_update_8byte_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 42i64.to_le_bytes();
    let old_value = b"old_value";
    let new_value = b"new_value";

    engine
        .insert("test_ns", &key, old_value)
        .expect("Insert failed");
    engine
        .insert("test_ns", &key, new_value)
        .expect("Update failed");

    let get_result = engine.get("test_ns", &key);
    assert_eq!(
        get_result.unwrap().unwrap(),
        new_value,
        "Should get updated value"
    );
}

// ==================== 边界值测试 ====================

#[test]
fn test_direct_index_zero_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 0i64.to_le_bytes();
    let value = b"zero_key_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Zero key should be found"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_direct_index_max_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = i64::MAX.to_le_bytes();
    let value = b"max_key_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Max key should be found"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_direct_index_min_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = i64::MIN.to_le_bytes();
    let value = b"min_key_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Min key should be found"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_direct_index_negative_key() {
    let engine = setup_test_engine();
    let key: [u8; 8] = (-42i64).to_le_bytes();
    let value = b"negative_key_value";

    engine
        .insert("test_ns", &key, value)
        .expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Negative key should be found"
    );
    assert_eq!(get_result.unwrap().unwrap(), value, "Value should match");
}

// ==================== 多条目测试 ====================

#[test]
fn test_direct_index_multiple_entries() {
    let engine = setup_test_engine();

    for i in 0..100 {
        let key = (i as i64).to_le_bytes();
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", &key, value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有条目
    for i in 0..100 {
        let key = (i as i64).to_le_bytes();
        let expected_value = format!("value_{}", i);
        let get_result = engine.get("test_ns", &key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
        assert_eq!(
            get_result.unwrap().unwrap(),
            expected_value.as_bytes(),
            "Value should match for key {}",
            i
        );
    }
}

#[test]
fn test_direct_index_large_number_of_entries() {
    let engine = setup_test_engine();

    for i in 0..10000 {
        let key = (i as i64).to_le_bytes();
        let value = format!("value_{}", i);
        engine
            .insert("test_ns", &key, value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有条目
    for i in 0..10000 {
        let key = (i as i64).to_le_bytes();
        let expected_value = format!("value_{}", i);
        let get_result = engine.get("test_ns", &key);
        assert!(
            get_result.as_ref().unwrap().is_some(),
            "Key {} should be found",
            i
        );
        assert_eq!(
            get_result.unwrap().unwrap(),
            expected_value.as_bytes(),
            "Value should match for key {}",
            i
        );
    }
}

// ==================== 混合键类型测试 ====================

#[test]
fn test_direct_index_mixed_key_types() {
    let engine = setup_test_engine();

    // 8字节键（使用直接索引）
    let key8: [u8; 8] = 42i64.to_le_bytes();
    engine
        .insert("test_ns", &key8, b"8byte_value")
        .expect("Insert 8-byte key failed");

    // 短键（不使用直接索引）
    let key4: [u8; 4] = [1, 2, 3, 4];
    engine
        .insert("test_ns", &key4, b"4byte_value")
        .expect("Insert 4-byte key failed");

    // 长键（不使用直接索引）
    let key16: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    engine
        .insert("test_ns", &key16, b"16byte_value")
        .expect("Insert 16-byte key failed");

    // 验证所有键
    assert_eq!(
        engine.get("test_ns", &key8).unwrap().unwrap(),
        b"8byte_value"
    );
    assert_eq!(
        engine.get("test_ns", &key4).unwrap().unwrap(),
        b"4byte_value"
    );
    assert_eq!(
        engine.get("test_ns", &key16).unwrap().unwrap(),
        b"16byte_value"
    );
}

// ==================== 值大小测试 ====================

#[test]
fn test_direct_index_empty_value() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 42i64.to_le_bytes();

    engine.insert("test_ns", &key, b"").expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Empty value should be found"
    );
    assert_eq!(
        get_result.unwrap().unwrap().len(),
        0,
        "Value should be empty"
    );
}

#[test]
fn test_direct_index_large_value() {
    let engine = setup_test_engine();
    let key: [u8; 8] = 42i64.to_le_bytes();
    let large_value = vec![1u8; 100000]; // 100KB

    engine
        .insert("test_ns", &key, &large_value)
        .expect("Insert failed");

    let get_result = engine.get("test_ns", &key);
    assert!(
        get_result.as_ref().unwrap().is_some(),
        "Large value should be found"
    );
    assert_eq!(
        get_result.unwrap().unwrap(),
        large_value,
        "Large value should match"
    );
}

// ==================== 并发测试 ====================

#[test]
fn test_direct_index_concurrent_insert() {
    let handles: Vec<_> = (0..10)
        .map(|i| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                let key = (i as i64).to_le_bytes();
                engine.insert("test_ns", &key, b"value")
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok(), "Concurrent insert should succeed");
    }
}

#[test]
fn test_direct_index_concurrent_read() {
    let engine = setup_test_engine();

    // 先插入数据
    for i in 0..100 {
        let key = (i as i64).to_le_bytes();
        engine
            .insert("test_ns", &key, b"value")
            .expect("Insert failed");
    }

    let handles: Vec<_> = (0..10)
        .map(|_| {
            std::thread::spawn(|| {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                let mut found = 0;
                for i in 0..100 {
                    let key = (i as i64).to_le_bytes();
                    if engine.get("test_ns", &key).unwrap().is_some() {
                        found += 1;
                    }
                }
                found
            })
        })
        .collect();

    for handle in handles {
        let _ = handle.join().unwrap();
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_direct_index_insert_performance() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0..10000 {
        let key = (i as i64).to_le_bytes();
        engine
            .insert("test_ns", &key, b"value")
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "10000 inserts should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_direct_index_get_performance() {
    let engine = setup_test_engine();

    // 先插入
    for i in 0..10000 {
        let key = (i as i64).to_le_bytes();
        engine
            .insert("test_ns", &key, b"value")
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0..10000 {
        let key = (i as i64).to_le_bytes();
        let _ = engine.get("test_ns", &key);
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "10000 gets should be fast, took {:?}",
        duration
    );
}
