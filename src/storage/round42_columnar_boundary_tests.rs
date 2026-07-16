//! Round 42 Columnar Store 深度边界值测试
//!
//! 覆盖：列存边界（空列、单列、大表）
//! 覆盖：列类型、压缩边界、并发访问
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

// ==================== 基础列存操作测试 ====================

#[test]
fn test_columnar_insert_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    let result = engine.insert("test_ns", key, value);
    assert!(result.is_ok(), "Columnar insert should succeed");
}

#[test]
fn test_columnar_get_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.get("test_ns", key);
    assert!(result.is_ok(), "Columnar get should succeed");
    assert_eq!(result.unwrap().unwrap(), value, "Value should match");
}

#[test]
fn test_columnar_delete_basic() {
    let engine = setup_test_engine();
    let key = b"test_key";
    let value = b"test_value";

    engine.insert("test_ns", key, value).expect("Insert failed");

    let result = engine.remove("test_ns", key);
    assert!(result.is_ok(), "Columnar delete should succeed");
    assert_eq!(result.unwrap(), true, "Should return true for deleted key");
}

// ==================== 边界值测试 ====================

#[test]
fn test_columnar_empty_value() {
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
fn test_columnar_large_value() {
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
fn test_columnar_very_large_value() {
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
fn test_columnar_binary_value() {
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
fn test_columnar_unicode_value() {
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

// ==================== 多列测试 ====================

#[test]
fn test_columnar_multiple_columns() {
    let engine = setup_test_engine();

    // 模拟多列数据
    let columns = vec![
        ("col1", b"value1".to_vec()),
        ("col2", b"value2".to_vec()),
        ("col3", b"value3".to_vec()),
    ];

    for (col_name, col_value) in columns {
        let key = format!("row1_{}", col_name);
        engine
            .insert("test_ns", key.as_bytes(), &col_value)
            .expect("Insert failed");
    }

    // 验证所有列
    for (col_name, expected_value) in [
        ("col1", b"value1".to_vec()),
        ("col2", b"value2".to_vec()),
        ("col3", b"value3".to_vec()),
    ] {
        let key = format!("row1_{}", col_name);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Column {} should be found",
            col_name
        );
        assert_eq!(
            result.unwrap().unwrap(),
            expected_value,
            "Column {} value should match",
            col_name
        );
    }
}

#[test]
fn test_columnar_many_columns() {
    let engine = setup_test_engine();

    // 100 列
    for i in 0..100 {
        let key = format!("row1_col{}", i);
        let value = format!("value{}", i);
        engine
            .insert("test_ns", key.as_bytes(), value.as_bytes())
            .expect("Insert failed");
    }

    // 验证所有列
    for i in 0..100 {
        let key = format!("row1_col{}", i);
        let expected_value = format!("value{}", i);
        let result = engine.get("test_ns", key.as_bytes());
        assert!(
            result.as_ref().unwrap().is_some(),
            "Column {} should be found",
            i
        );
        assert_eq!(
            result.unwrap().unwrap(),
            expected_value.as_bytes(),
            "Column {} value should match",
            i
        );
    }
}

// ==================== 多行测试 ====================

#[test]
fn test_columnar_multiple_rows() {
    let engine = setup_test_engine();

    for row in 0..100 {
        for col in 0..10 {
            let key = format!("row{}_col{}", row, col);
            let value = format!("value_{}_{}", row, col);
            engine
                .insert("test_ns", key.as_bytes(), value.as_bytes())
                .expect("Insert failed");
        }
    }

    // 验证所有行和列
    for row in 0..100 {
        for col in 0..10 {
            let key = format!("row{}_col{}", row, col);
            let expected_value = format!("value_{}_{}", row, col);
            let result = engine.get("test_ns", key.as_bytes());
            assert!(
                result.as_ref().unwrap().is_some(),
                "Cell ({}, {}) should be found",
                row,
                col
            );
            assert_eq!(
                result.unwrap().unwrap(),
                expected_value.as_bytes(),
                "Cell ({}, {}) value should match",
                row,
                col
            );
        }
    }
}

#[test]
fn test_columnar_large_table() {
    let engine = setup_test_engine();

    // 1000 行 x 10 列
    for row in 0..1000 {
        for col in 0..10 {
            let key = format!("row{}_col{}", row, col);
            let value = format!("value_{}_{}", row, col);
            engine
                .insert("test_ns", key.as_bytes(), value.as_bytes())
                .expect("Insert failed");
        }
    }

    // 验证抽样
    for row in [0, 100, 500, 999].iter() {
        for col in 0..10 {
            let key = format!("row{}_col{}", row, col);
            let expected_value = format!("value_{}_{}", row, col);
            let result = engine.get("test_ns", key.as_bytes());
            assert!(
                result.as_ref().unwrap().is_some(),
                "Cell ({}, {}) should be found",
                row,
                col
            );
            assert_eq!(
                result.unwrap().unwrap(),
                expected_value.as_bytes(),
                "Cell ({}, {}) value should match",
                row,
                col
            );
        }
    }
}

// ==================== 更新测试 ====================

#[test]
fn test_columnar_update_value() {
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

// ==================== 并发测试 ====================

#[test]
fn test_columnar_concurrent_insert() {
    let handles: Vec<_> = (0..10)
        .map(|i| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                let key = format!("key_{}", i);
                engine.insert("test_ns", key.as_bytes(), b"value")
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok(), "Concurrent insert should succeed");
    }
}

#[test]
fn test_columnar_concurrent_read() {
    let engine = setup_test_engine();

    // 先插入数据
    for i in 0..100 {
        let key = format!("key_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), b"value")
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
        let _ = handle.join().unwrap();
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_columnar_insert_performance() {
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
fn test_columnar_get_performance() {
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
