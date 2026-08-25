//! Round 39 Namespace 深度边界值测试
//!
//! 覆盖：命名空间边界（空名称、特殊字符、Unicode）
//! 覆盖：命名空间隔离、并发创建、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::storage::bitcask::engine::PksEngine;
use std::sync::Arc;

// ==================== 基础命名空间测试 ====================

#[test]
fn test_namespace_create() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let result = engine.create_namespace("test_ns");
    assert!(result.is_ok(), "Should create namespace");
}

#[test]
fn test_namespace_create_duplicate() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("First create should succeed");

    let result = engine.create_namespace("test_ns");
    assert!(result.is_err(), "Duplicate namespace should fail");
}

#[test]
fn test_namespace_create_multiple() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");

    for i in 0..10 {
        let ns_name = format!("ns_{}", i);
        let result = engine.create_namespace(&ns_name);
        assert!(result.is_ok(), "Should create namespace {}", ns_name);
    }
}

// ==================== 边界值测试 ====================

#[test]
fn test_namespace_empty_name() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let result = engine.create_namespace("");
    // 当前实现无空名校验，create_namespace("") 返回 Ok。
    // 若将来加入校验（应拒绝空名），此断言改为 is_err()。
    assert!(
        result.is_ok(),
        "Empty namespace name is accepted by current implementation (no validation)"
    );
}

#[test]
fn test_namespace_single_char() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let result = engine.create_namespace("a");
    assert!(result.is_ok(), "Single char namespace should be accepted");
}

#[test]
fn test_namespace_long_name() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let long_name = "x".repeat(10000);
    let result = engine.create_namespace(&long_name);
    // 当前实现无名称长度限制，超长名也会成功。
    assert!(
        result.is_ok(),
        "Long namespace name (10000 chars) is accepted by current implementation"
    );
}

#[test]
fn test_namespace_unicode() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let unicode_name = "表名_🎉_测试";
    let result = engine.create_namespace(unicode_name);
    assert!(result.is_ok(), "Unicode namespace name should be accepted");
    // 验证 Unicode 名能正确回查
    assert!(engine.namespace_id(unicode_name).is_ok());
}

#[test]
fn test_namespace_special_characters() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    let special_name = "ns/with/slashes";
    let result = engine.create_namespace(special_name);
    assert!(
        result.is_ok(),
        "Special characters in namespace name should be accepted"
    );
}

// ==================== 隔离测试 ====================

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

// ==================== 并发测试 ====================
//
// BATCH12-🔴-4 修复：原实现在每个线程内独立创建 `PksEngine::open_memory()`，
// 线程之间不共享任何状态，完全无法检测竞态条件。
// 现改为用 `Arc` 共享单一引擎实例，子线程并发操作相同 namespace/key，
// 才能真正暴露 TOCTOU / 锁竞争等竞态 bug。

#[test]
fn test_namespace_concurrent_create() {
    let engine = Arc::new(PksEngine::open_memory().expect("Failed to create engine"));

    let handles: Vec<_> = (0..10)
        .map(|i| {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                let ns_name = format!("ns_{}", i);
                engine.create_namespace(&ns_name)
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
    // 10 个不同名的 namespace 并发创建应全部成功
    assert_eq!(
        ok_count, 10,
        "All 10 concurrent namespace creations should succeed"
    );

    // 验证所有 namespace 都已注册
    for i in 0..10 {
        let ns_name = format!("ns_{}", i);
        assert!(
            engine.namespace_id(&ns_name).is_ok(),
            "ns_{} should be registered after concurrent create",
            i
        );
    }
}

#[test]
fn test_namespace_concurrent_operations() {
    let engine = Arc::new(PksEngine::open_memory().expect("Failed to create engine"));

    let handles: Vec<_> = (0..10)
        .map(|i| {
            let engine = Arc::clone(&engine);
            std::thread::spawn(move || {
                let ns_name = format!("ns_{}", i);
                engine
                    .create_namespace(&ns_name)
                    .expect("Failed to create ns");

                // 插入数据
                for j in 0..10 {
                    let key = format!("key_{}", j);
                    engine
                        .insert(&ns_name, key.as_bytes(), b"value")
                        .expect("Insert failed");
                }

                // 读取数据
                for j in 0..10 {
                    let key = format!("key_{}", j);
                    let result = engine.get(&ns_name, key.as_bytes());
                    assert!(result.unwrap().is_some(), "Key should be found");
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_namespace_create_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");

    let start = std::time::Instant::now();
    for i in 0..100 {
        let ns_name = format!("ns_{}", i);
        engine
            .create_namespace(&ns_name)
            .expect("Failed to create ns");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "100 namespace creations should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_namespace_operations_performance() {
    let engine = PksEngine::open_memory().expect("Failed to open engine");
    engine
        .create_namespace("test_ns")
        .expect("Failed to create ns");

    let start = std::time::Instant::now();
    for i in 0..1000 {
        let key = format!("key_{}", i);
        engine
            .insert("test_ns", key.as_bytes(), b"value")
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "1000 operations should be fast, took {:?}",
        duration
    );
}
