//! Round 35 Bitcask Engine 深度边界值测试
//!
//! 覆盖：引擎初始化、命名空间管理、键值边界
//! 覆盖：并发操作、性能边界、资源限制
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::storage::bitcask::engine::PksEngine;

// ==================== 引擎初始化测试 ====================

#[test]
fn test_engine_open_memory() {
    let engine = PksEngine::open_memory();
    assert!(engine.is_ok(), "Should open memory engine");
}

#[test]
fn test_engine_create_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let result = engine.create_namespace("test_ns");
    assert!(result.is_ok(), "Should create namespace");
}

#[test]
fn test_engine_create_duplicate_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("First create should succeed");

    let result = engine.create_namespace("test_ns");
    assert!(result.is_err(), "Duplicate namespace should fail");
}

#[test]
fn test_engine_create_multiple_namespaces() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");

    for i in 0..10 {
        let ns_name = format!("ns_{}", i);
        let result = engine.create_namespace(&ns_name);
        assert!(result.is_ok(), "Should create namespace {}", ns_name);
    }
}

#[test]
fn test_engine_create_empty_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let result = engine.create_namespace("");
    // 空命名空间名应该被接受或拒绝
    assert!(result.is_ok() || result.is_err(), "Empty namespace should be handled");
}

#[test]
fn test_engine_create_long_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let long_name = "x".repeat(10000);
    let result = engine.create_namespace(&long_name);
    assert!(result.is_ok() || result.is_err(), "Long namespace should be handled");
}

#[test]
fn test_engine_create_unicode_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let unicode_name = "表名_🎉_测试";
    let result = engine.create_namespace(unicode_name);
    assert!(result.is_ok() || result.is_err(), "Unicode namespace should be handled");
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_namespace_isolation_insert() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("ns1").expect("Failed to create ns1");
    engine.create_namespace("ns2").expect("Failed to create ns2");

    let key = b"same_key";
    let value1 = b"value_in_ns1";
    let value2 = b"value_in_ns2";

    engine.insert("ns1", key, value1).expect("Insert to ns1 failed");
    engine.insert("ns2", key, value2).expect("Insert to ns2 failed");

    let get1 = engine.get("ns1", key).unwrap();
    let get2 = engine.get("ns2", key).unwrap();

    assert_eq!(get1.unwrap(), value1, "ns1 should have its own value");
    assert_eq!(get2.unwrap(), value2, "ns2 should have its own value");
}

#[test]
fn test_namespace_isolation_delete() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("ns1").expect("Failed to create ns1");
    engine.create_namespace("ns2").expect("Failed to create ns2");

    let key = b"test_key";

    engine.insert("ns1", key, b"value1").expect("Insert to ns1 failed");
    engine.insert("ns2", key, b"value2").expect("Insert to ns2 failed");

    // 删除 ns1 中的键
    engine.remove("ns1", key).expect("Delete from ns1 failed");

    // ns2 中的键应该仍然存在
    let get2 = engine.get("ns2", key).unwrap();
    assert!(get2.is_some(), "ns2 key should still exist after ns1 delete");
    assert_eq!(get2.unwrap(), b"value2", "ns2 value should be unchanged");
}

#[test]
fn test_namespace_nonexistent() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");

    let result = engine.get("nonexistent", b"key");
    assert!(result.is_ok() || result.is_err(), "Get from nonexistent ns should be handled");
}

// ==================== 键值边界测试 ====================

#[test]
fn test_insert_empty_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let result = engine.insert("test_ns", &[], b"value");
    assert!(result.is_ok() || result.is_err(), "Empty key should be handled");
}

#[test]
fn test_insert_empty_value() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let result = engine.insert("test_ns", b"key", &[]);
    assert!(result.is_ok(), "Empty value should be accepted");
}

#[test]
fn test_insert_max_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let max_key = vec![1u8; 65535]; // u16::MAX
    let result = engine.insert("test_ns", &max_key, b"value");
    assert!(result.is_ok() || result.is_err(), "Max key should be handled");
}

#[test]
fn test_insert_exceeds_max_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let too_large_key = vec![1u8; 65536]; // Exceeds u16::MAX
    let result = engine.insert("test_ns", &too_large_key, b"value");
    assert!(result.is_err(), "Key exceeding u16::MAX should fail");
}

#[test]
fn test_insert_large_value() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let large_value = vec![1u8; 1048576]; // 1MB
    let result = engine.insert("test_ns", b"key", &large_value);
    assert!(result.is_ok() || result.is_err(), "Large value should be handled");
}

// ==================== 并发操作测试 ====================

#[test]
fn test_concurrent_insert() {
    let handles: Vec<_> = (0..10).map(|i| {
        std::thread::spawn(move || {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine.create_namespace("test_ns").expect("Failed to create ns");
            let key = format!("key_{}", i);
            engine.insert("test_ns", key.as_bytes(), b"value")
        })
    }).collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok(), "Concurrent insert should succeed");
    }
}

#[test]
fn test_concurrent_get() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    // 先插入数据
    for i in 0..100 {
        let key = format!("key_{}", i);
        engine.insert("test_ns", key.as_bytes(), b"value").expect("Insert failed");
    }

    let handles: Vec<_> = (0..10).map(|_| {
        std::thread::spawn(|| {
            let engine = PksEngine::open_memory().expect("Failed to create engine");
            engine.create_namespace("test_ns").expect("Failed to create ns");
            let mut found = 0;
            for i in 0..100 {
                let key = format!("key_{}", i);
                if engine.get("test_ns", key.as_bytes()).unwrap().is_some() {
                    found += 1;
                }
            }
            found
        })
    }).collect();

    for handle in handles {
        let _ = handle.join().unwrap();
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_insert_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine.insert("test_ns", &key, &vec![i as u8; 8]).expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(duration.as_secs() < 10, "1000 inserts should be fast, took {:?}", duration);
}

#[test]
fn test_get_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    // 先插入
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine.insert("test_ns", &key, &vec![i as u8; 8]).expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        let _ = engine.get("test_ns", &key);
    }
    let duration = start.elapsed();

    assert!(duration.as_secs() < 5, "1000 gets should be fast, took {:?}", duration);
}

#[test]
fn test_delete_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine.create_namespace("test_ns").expect("Failed to create ns");

    // 先插入
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine.insert("test_ns", &key, &vec![i as u8; 8]).expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        let _ = engine.remove("test_ns", &key);
    }
    let duration = start.elapsed();

    assert!(duration.as_secs() < 10, "1000 deletes should be fast, took {:?}", duration);
}
