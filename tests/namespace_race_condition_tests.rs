//! Namespace Management 竞态条件Bug验证测试
//!
//! 目标模块：
//! - storage/bitcask/engine/namespace_mgmt.rs
//!
//! 重点关注：
//! 1. create_namespace_with_index 的TOCTOU竞态条件
//! 2. 双重写锁的性能问题
//! 3. ID分配的安全性

use pks_db::storage::bitcask::engine::PksEngine;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[test]
fn test_bug_create_namespace_race_condition() {
    // 测试 create_namespace_with_index 的TOCTOU竞态条件
    // 原始代码第53-56行：在读锁中检查name是否存在
    // 第58-69行：在读锁释放后才插入，存在竞态窗口

    let engine = Arc::new(PksEngine::open_memory().unwrap());
    let namespace_name = "test_namespace_race";

    // 启动多个线程同时创建相同的命名空间
    let handles: Vec<_> = (0..10)
        .map(|_| {
            let engine = Arc::clone(&engine);
            thread::spawn(move || {
                engine.create_namespace_with_index(
                    namespace_name,
                    &["field1".to_string(), "field2".to_string()],
                )
            })
        })
        .collect();

    // 等待所有线程完成
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 统计成功和失败的结果
    let successful = results.iter().filter(|r| r.is_ok()).count();
    let failed = results.iter().filter(|r| r.is_err()).count();

    println!("并发创建命名空间结果: {} 成功, {} 失败", successful, failed);

    // 预期：只有一个应该成功，其他应该失败
    // 但由于竞态条件，可能多个都成功或都失败
    assert_eq!(successful, 1, "应该只有一个线程成功创建命名空间");
}

#[test]
fn test_bug_double_write_lock_performance() {
    // 测试 create_namespace 的双重写锁性能问题
    // 第36行和第41-42行获取了两次写锁，性能低下

    let engine = Arc::new(PksEngine::open_memory().unwrap());

    let start = std::time::Instant::now();
    for i in 0..100 {
        let name = format!("test_namespace_{}", i);
        let _ = engine.create_namespace(&name);
    }
    let duration = start.elapsed();

    println!("创建100个命名空间耗时: {:?}", duration);

    // 性能检查：100个命名空间创建应该在合理时间内完成
    assert!(
        duration.as_millis() < 5000,
        "命名空间创建性能过慢，可能存在锁问题"
    );
}

#[test]
#[ignore = "infeasible: 每 namespace PartitionedIndex 急切分配 ~160MB（64 write_shards×64 shards×1024 slots），65545 ns ≈ 10TB 必然换页挂死。u16 回绕逻辑需存储层提供小规模注入点或惰性索引分配后恢复"]
fn test_bug_namespace_id_exhaustion_safety() {
    // 测试命名空间ID耗尽时的安全性
    // 第11-26行：ID分配逻辑

    let engine = Arc::new(PksEngine::open_memory().unwrap());

    // 尝试创建超过u16::MAX的命名空间，测试ID回绕安全性
    let mut results = Vec::new();
    for i in 0..(u16::MAX as usize + 10) {
        let name = format!("test_namespace_{}", i);
        let result = engine.create_namespace(&name);
        results.push((i, result.is_ok()));
    }

    // 验证在ID耗尽附近的行为
    let successful_after_max = results
        .iter()
        .filter(|(i, _)| *i > (u16::MAX as usize))
        .filter(|(_, success)| *success)
        .count();

    println!("超过u16::MAX后的成功创建数: {}", successful_after_max);

    // 检查是否有任何ID冲突
    let namespace_names = engine.namespace_names();
    println!("总命名空间数: {}", namespace_names.len());

    // 验证没有重复的命名空间
    assert_eq!(
        namespace_names.len(),
        results.iter().filter(|(_, s)| *s).count(),
        "不应该有重复的命名空间ID"
    );
}

#[test]
fn test_bug_concurrent_namespace_operations() {
    // 测试并发命名空间操作的安全性

    let engine = Arc::new(PksEngine::open_memory().unwrap());

    // 并发创建和查询命名空间
    let handles: Vec<_> = (0..20)
        .map(|i| {
            let engine = Arc::clone(&engine);
            thread::spawn(move || {
                let name = format!("ns_{}", i);

                // 创建命名空间
                if engine.create_namespace(&name).is_ok() {
                    // 立即查询
                    if engine.namespace_id(&name).is_ok() {
                        // 获取命名空间名称
                        if engine
                            .namespace_name(engine.namespace_id(&name).unwrap())
                            .is_ok()
                        {
                            // 成功完成所有操作
                        }
                    }
                }

                // 查询所有命名空间
                let names = engine.namespace_names();
                names.len()
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 每个线程在自己的时刻看到的命名空间数不应超过线程数（20 线程各建 1 个）。
    // 注：跨时刻计数求和上限是 1+2+...+20=210，不是 20——原断言把求和当成了终态计数。
    assert!(
        results.iter().all(|&n| n <= 20),
        "任意时刻命名空间数不应超过线程数，实际各线程观测: {:?}",
        results
    );
}

#[test]
#[ignore = "infeasible: 同 exhaustion——65635 ns × 160MB 急切索引分配不可行，待惰性分配/可注入 ID 空间后恢复"]
fn test_bug_namespace_name_collision_after_id_wrap() {
    // 测试ID回绕后的命名空间名称冲突

    let engine = Arc::new(PksEngine::open_memory().unwrap());

    // 创建大量命名空间直到ID回绕
    let mut created_count = 0;
    for i in 0..(u16::MAX as usize + 100) {
        let name = format!("wrap_test_{}", i);
        if engine.create_namespace(&name).is_ok() {
            created_count += 1;
        }
    }

    println!("ID回绕后成功创建的命名空间数: {}", created_count);

    // 验证系统仍然稳定
    let all_names = engine.namespace_names();
    assert!(!all_names.is_empty(), "应该有至少一个命名空间");

    // 验证没有名称冲突导致的ID覆盖
    let unique_ids: std::collections::HashSet<_> = all_names
        .iter()
        .filter_map(|name| engine.namespace_id(name).ok())
        .collect();

    assert_eq!(
        unique_ids.len(),
        all_names.len(),
        "每个命名空间应该有唯一的ID"
    );
}

#[test]
fn test_bug_memory_leak_in_namespace_operations() {
    // 测试命名空间操作是否有内存泄漏

    let engine = Arc::new(PksEngine::open_memory().unwrap());

    // 创建和删除大量命名空间
    for cycle in 0..10 {
        // 创建阶段
        for i in 0..100 {
            let name = format!("leak_test_{}_{}", cycle, i);
            let _ = engine.create_namespace(&name);
        }

        // 这里没有删除API，所以继续创建
        // 在真实场景中应该有清理机制
    }

    let final_count = engine.namespace_names().len();
    println!("内存泄漏测试后命名空间数: {}", final_count);

    // 验证系统没有崩溃或明显内存泄漏
    assert!(final_count > 0, "应该有命名空间被创建");
}

#[test]
fn test_bug_concurrent_indexed_field_creation() {
    // 测试并发创建带索引字段的命名空间

    let engine = Arc::new(PksEngine::open_memory().unwrap());
    let namespace_name = "indexed_concurrent_test";

    let fields = vec![
        "field1".to_string(),
        "field2".to_string(),
        "field3".to_string(),
    ];

    // 多个线程同时创建带索引的命名空间
    let handles: Vec<_> = (0..5)
        .map(|_| {
            let engine = Arc::clone(&engine);
            let fields = fields.clone();
            thread::spawn(move || engine.create_namespace_with_index(namespace_name, &fields))
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let successful = results.iter().filter(|r| r.is_ok()).count();
    println!("并发创建索引命名空间结果: {} 成功", successful);

    // 验证只有一个成功（由于竞态条件，可能都失败）
    assert!(
        successful <= 1,
        "应该最多只有一个线程成功创建带索引的命名空间"
    );

    // 验证命名空间确实被创建了
    let namespace_exists = engine.namespace_id(namespace_name).is_ok();
    assert!(namespace_exists, "命名空间应该被创建（即使有竞态条件）");
}
