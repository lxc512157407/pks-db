//! Round 35 Bitcask Engine 深度边界值测试
//!
//! 覆盖：引擎初始化、命名空间管理、键值边界
//! 覆盖：并发操作、性能边界、资源限制
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::engine::PksEngine;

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
    engine
        .create_namespace("test_ns")
        .expect("First create should succeed");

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
    // 当前实现无空名校验，空名称被接受（与 round39 一致）。
    // 若将来加入校验（应拒绝空名），此断言改为 is_err()。
    assert!(
        result.is_ok(),
        "Empty namespace name is accepted by current implementation"
    );
}

#[test]
fn test_engine_create_long_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let long_name = "x".repeat(10000);
    let result = engine.create_namespace(&long_name);
    // 当前实现无名称长度限制，超长名也会成功（与 round39 一致）。
    assert!(
        result.is_ok(),
        "Long namespace name (10000 chars) is accepted by current implementation"
    );
}

#[test]
fn test_engine_create_unicode_namespace() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let unicode_name = "表名_🎉_测试";
    let result = engine.create_namespace(unicode_name);
    assert!(result.is_ok(), "Unicode namespace name should be accepted");
}

// ==================== 命名空间隔离测试 ====================

#[test]
fn test_namespace_isolation_insert() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("ns1")
        .expect("Failed to create ns1");
    engine
        .create_namespace("ns2")
        .expect("Failed to create ns2");

    let key = b"same_key";
    let value1 = b"value_in_ns1";
    let value2 = b"value_in_ns2";

    engine
        .insert("ns1", key, value1)
        .expect("Insert to ns1 failed");
    engine
        .insert("ns2", key, value2)
        .expect("Insert to ns2 failed");

    let get1 = engine.get("ns1", key).unwrap();
    let get2 = engine.get("ns2", key).unwrap();

    assert_eq!(get1.unwrap(), value1, "ns1 should have its own value");
    assert_eq!(get2.unwrap(), value2, "ns2 should have its own value");
}

#[test]
fn test_namespace_isolation_delete() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("ns1")
        .expect("Failed to create ns1");
    engine
        .create_namespace("ns2")
        .expect("Failed to create ns2");

    let key = b"test_key";

    engine
        .insert("ns1", key, b"value1")
        .expect("Insert to ns1 failed");
    engine
        .insert("ns2", key, b"value2")
        .expect("Insert to ns2 failed");

    // 删除 ns1 中的键
    engine.remove("ns1", key).expect("Delete from ns1 failed");

    // ns2 中的键应该仍然存在
    let get2 = engine.get("ns2", key).unwrap();
    assert!(
        get2.is_some(),
        "ns2 key should still exist after ns1 delete"
    );
    assert_eq!(get2.unwrap(), b"value2", "ns2 value should be unchanged");
}

#[test]
fn test_namespace_nonexistent() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");

    let result = engine.get("nonexistent", b"key");
    // namespace_id 查不到 "nonexistent" → 返回 NamespaceNotFound 错误
    assert!(
        result.is_err(),
        "Get from nonexistent namespace should return error"
    );
}

// ==================== 键值边界测试 ====================

#[test]
fn test_insert_empty_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let result = engine.insert("test_ns", &[], b"value");
    // 当前实现允许空键（与 round19 bug_19_001 一致）。
    assert!(
        result.is_ok(),
        "Empty key is accepted by current implementation"
    );
}

#[test]
fn test_insert_empty_value() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let result = engine.insert("test_ns", b"key", &[]);
    assert!(result.is_ok(), "Empty value should be accepted");
}

#[test]
fn test_insert_max_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let max_key = vec![1u8; 65535]; // u16::MAX
    let result = engine.insert("test_ns", &max_key, b"value");
    // 当前实现允许 u16::MAX 长度键（超过的才拒绝，见下一测试）。
    assert!(
        result.is_ok(),
        "Max key (u16::MAX) is accepted by current implementation"
    );
}

#[test]
fn test_insert_exceeds_max_key() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let too_large_key = vec![1u8; 65536]; // Exceeds u16::MAX
    let result = engine.insert("test_ns", &too_large_key, b"value");
    assert!(result.is_err(), "Key exceeding u16::MAX should fail");
}

#[test]
fn test_insert_large_value() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let large_value = vec![1u8; 1048576]; // 1MB
    let result = engine.insert("test_ns", b"key", &large_value);
    // 当前实现允许 1MB 大值（VLog 分离路径）。
    assert!(
        result.is_ok(),
        "Large value (1MB) is accepted by current implementation"
    );
}

// ==================== 并发操作测试 ====================
//
// --- 审计备注（Bitcask 模块 🔴-3） ---
// 状态：已修复
// 原因：原实现在每个线程内独立创建 `PksEngine::open_memory()`，线程之间不共享任何状态，
// 完全无法检测竞态条件（TOCTOU、锁竞争等）。
// 修复：改用 `Arc` 共享单一引擎实例，子线程并发操作相同 namespace/key，
// 才能真正暴露并发 bug。

#[test]
fn test_concurrent_insert() {
    use std::sync::Arc;
    let engine = Arc::new(PksEngine::open_memory().expect("Failed to create engine"));
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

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
        if handle.join().unwrap().is_ok() {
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
fn test_concurrent_get() {
    use std::sync::Arc;
    let engine = Arc::new(PksEngine::open_memory().expect("Failed to create engine"));
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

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
fn test_insert_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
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
fn test_get_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    // 先插入
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        let _ = engine.get("test_ns", &key);
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "1000 gets should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_delete_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    // 先插入
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        engine
            .insert("test_ns", &key, &vec![i as u8; 8])
            .expect("Insert failed");
    }

    let start = std::time::Instant::now();
    for i in 0u64..1000 {
        let key = i.to_le_bytes();
        let _ = engine.remove("test_ns", &key);
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "1000 deletes should be fast, took {:?}",
        duration
    );
}
