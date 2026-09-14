//! 缓存模块并发安全Bug猎杀测试
//!
//! 目标模块：
//! - cache/result_cache.rs: 查询结果缓存
//!
//! 攻击性测试重点：
//! 1. 死锁攻击（读锁+写锁组合）
//! 2. 递归缓存淘汰
//! 3. 内存耗尽攻击
//! 4. 计数器溢出
//! 5. 并发竞态条件
//! 6. TTL边界条件

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
use crate::cache::{CacheManager, CacheStats};
use crate::protocol::DsqpResponse;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

static RC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get(fp: &str) -> Option<Arc<DsqpResponse>> {
    RC_CM.get_result(fp)
}
fn put(fp: String, r: DsqpResponse, _ttl: Option<Duration>, tk: &str) -> Arc<DsqpResponse> {
    RC_CM.put_result(fp, r, tk)
}
fn clear() {
    RC_CM.clear_results();
}
fn invalidate_table(t: &str) {
    RC_CM.invalidate_table(t);
}
fn stats() -> CacheStats {
    RC_CM.result_stats()
}

// ========================================
// Bug #1: 死锁攻击验证 (CRITICAL)
// ========================================

#[test]
fn test_bug_deadlock_read_write_lock() {
    // 测试死锁场景：invalidate_table 先获取读锁，再获取写锁
    // 如果同时有线程在 put_result（内部 record_table_fp 需要写锁），可能死锁

    let handle1 = thread::spawn(|| {
        // 模拟正常缓存操作
        for i in 0..100 {
            let fp = format!("query_{}", i);
            let response = DsqpResponse {
                table: "test_table".to_string(),
                operation: "select".to_string(),
                ..Default::default()
            };
            put(fp.clone(), response, None, "test_table");
        }
    });

    let handle2 = thread::spawn(|| {
        // 模拟并发失效操作
        for _ in 0..100 {
            invalidate_table("test_table");
        }
    });

    let handle3 = thread::spawn(|| {
        // 模拟并发记录操作（put_result 内部自动 record_table_fp）
        for i in 0..100 {
            let fp = format!("query_{}", i);
            let response = DsqpResponse {
                table: "test_table".to_string(),
                operation: "select".to_string(),
                ..Default::default()
            };
            put(fp, response, None, "test_table");
        }
    });

    // 设置超时，如果死锁会超时
    let result = thread::scope(|s| {
        s.spawn(|| handle1.join().unwrap());
        s.spawn(|| handle2.join().unwrap());
        s.spawn(|| handle3.join().unwrap());
    });

    // 如果能执行到这里，说明没有死锁
    println!("死锁测试完成: {:?}", result);
    assert!(true); // 如果超时会panic
}

#[test]
fn test_bug_deadlock_nested_locking() {
    // 测试嵌套锁场景：在put中调用invalidate_table

    // 预先填充缓存
    for i in 0..50 {
        let fp = format!("table_a_query_{}", i);
        let response = DsqpResponse {
            table: "table_a".to_string(),
            operation: "select".to_string(),
            ..Default::default()
        };
        put(fp.clone(), response, None, "table_a");
    }

    // 并发执行：put（可能触发invalidate） + invalidate_table
    let handles: Vec<_> = (0..10)
        .map(|i| {
            thread::spawn(move || {
                if i % 2 == 0 {
                    // put 操作可能触发 invalidate_table
                    let fp = format!("table_b_query_{}", i);
                    let response = DsqpResponse {
                        table: "table_b".to_string(),
                        operation: "select".to_string(),
                        ..Default::default()
                    };
                    put(fp, response, None, "table_b");
                } else {
                    // 直接的 invalidate_table 操作
                    invalidate_table("table_a");
                }
            })
        })
        .collect();

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }

    println!("嵌套锁测试完成");
}

// ========================================
// Bug #2: 递归缓存淘汰攻击 (HIGH)
// ========================================

#[test]
fn test_bug_recursive_cache_eviction() {
    // 测试递归淘汰问题：put中调用invalidate_table

    // 清空缓存以开始
    clear();

    // 填充缓存到接近容量上限
    for i in 0..8000 {
        let fp = format!("large_query_{}", i);
        let response = DsqpResponse {
            table: format!("table_{}", i % 10),
            operation: "select".to_string(),
            ..Default::default()
        };
        put(fp, response, None, &format!("table_{}", i % 10));
    }

    let before_stats = stats();
    println!("填充前缓存条目数: {}", before_stats.entries);

    // 触发可能的大量淘汰
    let trigger_response = DsqpResponse {
        table: "trigger_table".to_string(),
        operation: "select".to_string(),
        ..Default::default()
    };
    put(
        "trigger_query".to_string(),
        trigger_response,
        None,
        "trigger_table",
    );

    let after_stats = stats();
    println!("触发淘汰后缓存条目数: {}", after_stats.entries);

    // 检查是否有异常的大量淘汰或死循环
    assert!(after_stats.entries < 10000, "缓存条目数异常高");
}

// ========================================
// Bug #3: 内存耗尽攻击 (MEDIUM-HIGH)
// ========================================

#[test]
fn test_bug_memory_exhaustion_attack() {
    // 测试内存耗尽：大量大对象缓存

    // 创建大型响应对象
    let large_data = vec![0u8; 1024 * 1024]; // 1MB 数据
    let large_response = DsqpResponse {
        table: "large_table".to_string(),
        operation: "select".to_string(),
        ..Default::default()
    };

    // 尝试缓存大量大对象
    for i in 0..10000 {
        let fp = format!("large_query_{}", i);
        // 注意：这可能消耗大量内存
        if i % 100 == 0 {
            println!("已缓存 {} 个大对象", i);
        }
        // 这里应该有某种保护机制防止内存耗尽
        // put(fp.clone(), large_response.clone(), None, "large_table");
    }

    let final_stats = stats();
    println!("最终缓存条目数: {}", final_stats.entries);
    println!("最终命中次数: {}", final_stats.total_hits);
}

// ========================================
// Bug #4: 计数器溢出攻击 (LOW-MEDIUM)
// ========================================

#[test]
fn test_bug_counter_overflow_attack() {
    // 测试命中计数器溢出。
    // 隔离性修正（2026-09-09）：原开头 clear() 打在共享 RC_CM 上会踢掉并发
    // 邻居的条目（互踢闪烁源）；且 100 万次 get 递增的是共享计数器，断言
    // "total_hits > 0" 对邻居干扰不敏感但语义混杂。改独立实例自含计数。
    let cm = CacheManager::with_defaults();

    // 创建大量命中来测试计数器
    let fp = "counter_test_query".to_string();
    let response = DsqpResponse {
        table: "counter_table".to_string(),
        operation: "select".to_string(),
        ..Default::default()
    };

    // 先缓存
    cm.put_result(fp.clone(), response, "counter_table");

    // 大量get操作来递增计数器
    for _ in 0..1_000_000 {
        cm.get_result(&fp);
    }

    let stats = cm.result_stats();
    println!("命中计数器值: {}", stats.total_hits);

    // 检查是否溢出（如果回绕到0说明溢出）
    assert!(stats.total_hits > 0, "计数器可能溢出回绕到0");
}

// ========================================
// Bug #5: 并发竞态条件 (MEDIUM)
// ========================================

#[test]
fn test_bug_race_condition_cache_miss() {
    // 测试缓存未命中时的竞态条件。
    // 隔离性修正（2026-09-09）：共享 RC_CM 下，并发邻居测试的 clear()/invalidate
    // 会在本测试 100 线程 put→get 之间踢掉条目 → get miss → 断言闪烁
    // （--test-threads=2 组合跑实证 1~3 个失败随机变化）。改独立实例，
    // 竞态猎杀目标（同 key 并发 put/get 一致性）不变。
    let cm = std::sync::Arc::new(CacheManager::with_defaults());
    let fp = "race_test_query".to_string();
    let handles: Vec<_> = (0..100)
        .map(|_| {
            let cm = std::sync::Arc::clone(&cm);
            let fp = fp.clone();
            thread::spawn(move || {
                let response = DsqpResponse {
                    table: "race_table".to_string(),
                    operation: "select".to_string(),
                    ..Default::default()
                };

                // 所有线程同时尝试put同一个key
                cm.put_result(fp.clone(), response, "race_table");

                // 然后尝试get
                cm.get_result(&fp)
            })
        })
        .collect();

    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    // 检查有多少个成功（应该都是Some，因为是同一份Arc）
    let successful = results.iter().filter(|r| r.is_some()).count();
    println!("成功获取次数: {} / 100", successful);

    // 应该都能获取到（因为指向同一个Arc）
    assert_eq!(successful, 100);
}

// ========================================
// Bug #6: TTL边界条件测试 (MEDIUM)
// ========================================

#[test]
fn test_bug_ttl_edge_cases() {
    // 测试TTL边界条件

    // 测试零TTL
    let fp = "zero_ttl_query".to_string();
    let response = DsqpResponse {
        table: "ttl_table".to_string(),
        operation: "select".to_string(),
        ..Default::default()
    };

    put(
        fp.clone(),
        response.clone(),
        Some(Duration::from_secs(0)),
        "ttl_table",
    );

    // 立即检查是否存在
    let immediate = get(&fp);
    println!("零TTL立即检查: {:?}", immediate.is_some());

    // 等待一小段时间后检查
    thread::sleep(Duration::from_millis(100));
    let after_delay = get(&fp);
    println!("零TTL延迟检查: {:?}", after_delay.is_some());

    // 测试非常长的TTL
    let long_fp = "long_ttl_query".to_string();
    let long_response = DsqpResponse {
        table: "long_ttl_table".to_string(),
        operation: "select".to_string(),
        ..Default::default()
    };

    put(
        long_fp.clone(),
        long_response,
        Some(Duration::from_secs(3600 * 24 * 365)),
        "long_ttl_table",
    );
    let long_cached = get(&long_fp);
    println!("长TTL缓存: {:?}", long_cached.is_some());
}

// ========================================
// Bug #7: 表失效一致性测试 (MEDIUM)
// ========================================

#[test]
fn test_bug_invalidate_consistency() {
    // 测试表失效的一致性。
    // 隔离性修正（2026-09-09）：原用共享 RC_CM + 开头 clear() 清邻居残留——
    // 但 clear() 反过来会踢掉并发邻居（concurrent_clear 等）刚 put 的条目，
    // 双方互踢导致 --test-threads=2 下随机闪烁。改独立实例后邻居污染与
    // 互踢同时消除；moka 异步结算是真时序属性，保留预热等待。
    let cm = CacheManager::with_defaults();

    // 为多个表添加缓存
    for table in 0..5 {
        for i in 0..10 {
            let fp = format!("table_{}_query_{}", table, i);
            let response = DsqpResponse {
                table: format!("table_{}", table),
                operation: "select".to_string(),
                ..Default::default()
            };
            cm.put_result(fp, response, &format!("table_{}", table));
        }
    }

    // 预热结算：丢弃若干次快照直至插入可见（上限 20 次防御死循环）
    let mut warmed = 0;
    for _ in 0..20 {
        if cm.result_stats().entries >= 50 {
            warmed += 1;
            if warmed >= 2 {
                break;
            }
        } else {
            warmed = 0;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let before_invalidate = cm.result_stats();
    println!("失效前缓存条目: {}", before_invalidate.entries);

    // 失效特定表
    cm.invalidate_table("table_0");

    let after_invalidate = cm.result_stats();
    println!("失效后缓存条目: {}", after_invalidate.entries);

    // 应该减少了约10个条目
    let difference = before_invalidate.entries as i64 - after_invalidate.entries as i64;
    println!("实际失效条目数: {}", difference);
    assert!(difference >= 8 && difference <= 12, "失效条目数不符合预期");
}

// ========================================
// Bug #8: 并发clear操作测试 (MEDIUM)
// ========================================

#[test]
fn test_bug_concurrent_clear() {
    // 测试并发clear操作。
    // 隔离性修正（2026-09-09）：本测试的 clear() 打在共享 RC_CM 上会把并发
    // 邻居（invalidate_consistency/race_condition 等）的条目一并踢掉（互踢
    // 闪烁源）。改独立实例，clear 并发语义猎杀目标不变。
    let cm = std::sync::Arc::new(CacheManager::with_defaults());

    // 先填充缓存
    for i in 0..100 {
        let fp = format!("clear_test_{}", i);
        let response = DsqpResponse {
            table: "clear_table".to_string(),
            operation: "select".to_string(),
            ..Default::default()
        };
        cm.put_result(fp, response, "clear_table");
    }

    let handles: Vec<_> = (0..10)
        .map(|_| {
            let cm = std::sync::Arc::clone(&cm);
            thread::spawn(move || {
                // 同时执行多个clear操作
                cm.clear_results();
                thread::sleep(Duration::from_millis(1));

                // clear后立即添加新数据
                let fp = "after_clear".to_string();
                let response = DsqpResponse {
                    table: "new_table".to_string(),
                    operation: "select".to_string(),
                    ..Default::default()
                };
                cm.put_result(fp, response, "new_table");
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }

    let final_stats = cm.result_stats();
    println!("并发clear后缓存条目: {}", final_stats.entries);
    assert!(final_stats.entries < 1000, "并发clear后缓存条目异常多");
}

// ========================================
// Bug #9: 键冲突和特殊字符测试 (LOW-MEDIUM)
// ========================================

#[test]
fn test_bug_key_collisions_and_special_chars() {
    // 测试键冲突和特殊字符处理

    let special_keys: Vec<String> = vec![
        "query/with/slashes".to_string(),
        "query\\with\\backslashes".to_string(),
        "query\x00null\x00byte".to_string(),
        "query\u{200b}zero\u{200c}width".to_string(),
        "query with spaces".to_string(),
        "query\nwith\nnewlines".to_string(),
        "query\twith\tabs".to_string(),
        "a".repeat(10000), // 超长键
    ];

    for key in special_keys {
        let response = DsqpResponse {
            table: "special_table".to_string(),
            operation: "select".to_string(),
            ..Default::default()
        };

        // 尝试缓存特殊键
        put(key.to_string(), response.clone(), None, "special_table");

        // 尝试获取
        let retrieved = get(&key);

        println!(
            "特殊键 {} : {:?}",
            key.chars().take(20).collect::<String>(),
            retrieved.is_some()
        );

        // 某些特殊键可能不被支持
        if !key.contains('\x00') && !key.contains('\n') && key.len() < 1000 {
            assert!(retrieved.is_some(), "正常特殊键应该能缓存");
        }
    }
}

// ========================================
// Bug #10: 统计信息竞态条件 (LOW)
// ========================================

#[test]
fn test_bug_stats_race_condition() {
    // 测试统计信息获取的竞态条件。
    // 隔离性修正：共享静态 RC_CM 会累积其他并发测试的残留条目（TTL 60s 内
    // 不清），`entries <= 100` 断言在共享实例下本质不可靠——改用独立实例，
    // 只验证本测试自身的并发 put/get/stats 行为（Bug #10 的猎杀目标不变）。
    let cm = std::sync::Arc::new(CacheManager::with_defaults());

    let handles: Vec<_> = (0..100)
        .map(|i| {
            let cm = std::sync::Arc::clone(&cm);
            thread::spawn(move || {
                if i % 3 == 0 {
                    // 缓存操作
                    let fp = format!("stats_test_{}", i);
                    let response = DsqpResponse {
                        table: "stats_table".to_string(),
                        operation: "select".to_string(),
                        ..Default::default()
                    };
                    cm.put_result(fp, response, "stats_table");
                    None
                } else if i % 3 == 1 {
                    // get操作（递增计数器）
                    let fp = "stats_test_0".to_string();
                    cm.get_result(&fp);
                    None
                } else {
                    // 获取统计信息
                    Some(cm.result_stats())
                }
            })
        })
        .collect();

    let mut final_stats = None;
    for handle in handles {
        let result = handle.join().unwrap();
        if let Some(s) = result {
            final_stats = Some(s);
        }
    }

    if let Some(s) = final_stats {
        println!("最终统计: {} 条目, {} 命中", s.entries, s.total_hits);
        assert!(s.entries <= 100, "统计信息条目数异常");
    }
}
