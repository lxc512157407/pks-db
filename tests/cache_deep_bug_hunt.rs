//! cache 模块深度 bug 猎杀 - 第二轮攻击性测试
//!
//! 第一轮测试（17 个测试）全部通过，未发现明显的并发 bug。
//! 现在进行第二轮更深入的测试，针对：
//! 1. JSON 序列化非确定性导致的指纹碰撞
//! 2. 内存泄漏和资源清理问题
//! 3. 逻辑错误和边界条件
//! 4. 数据一致性的隐蔽问题
//!
//! S-3 迁移：全局 static 缓存已改为实例级 CacheManager。并发测试通过 Arc<CacheManager>
//! 在线程间共享同一实例。

use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use pks_db::cache::filter_plan::FilterOp;
use pks_db::cache::CacheManager;
use pks_db::protocol::DsqpResponse;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use serde_json::json;

// ============================================================================
// BUG HUNT #12: JSON 序列化非确定性导致的指纹不一致
// ============================================================================

/// BUG HUNT: 测试 HashMap Value 序列化的非确定性
///
/// **潜在Bug**: compute_filter_fingerprint 使用 format!("{}={}", k, filters[k])
/// 这会触发 Value 的 Display 实现，使用 serde_json::to_string。
/// 但是，如果 filters 包含 Object 类型，serde_json::to_string 的字段顺序可能不稳定！
///
/// **攻击方式**: 相同的 JSON Object（字段顺序不同）是否产生相同指纹？
#[test]
fn bug_json_object_serialization_order_determinism() {
    use serde_json::json;

    // 创建两个相同但字段顺序不同的 JSON Object
    let obj1 = json!({"b": 1, "a": 2});
    let obj2 = json!({"a": 2, "b": 1});

    // 验证：JSON 值相等
    assert_eq!(obj1, obj2, "JSON 值应该相等");

    // 但是，序列化后的字符串可能不同！
    let s1 = obj1.to_string();
    let s2 = obj2.to_string();

    // 如果这里不相等，说明发现了序列化非确定性的 bug
    // 这会导致相同的过滤器产生不同的指纹，破坏缓存
    if s1 != s2 {
        // 这是个 BUG！相同的 JSON 对象应该产生相同的序列化结果
        panic!("发现 JSON 序列化非确定性 bug: {} != {}", s1, s2);
    }

    // 如果这里通过，说明 serde_json 自动处理了字段排序（通常确实如此）
    // 但让我们验证在 filter_plan 中的实际行为
}

/// BUG HUNT: 测试嵌套 Object 的指纹计算
///
/// **潜在Bug**: 如果过滤器包含嵌套的 Object，且字段顺序不同，指纹是否相同？
#[test]
fn bug_nested_object_filter_fingerprint_consistency() {
    use std::collections::HashMap;

    // 两个相同但字段顺序不同的嵌套 Object
    let obj1 = json!({"x": {"b": 1, "a": 2}, "y": 10});
    let obj2 = json!({"x": {"a": 2, "b": 1}, "y": 10});

    let mut filters1 = HashMap::new();
    filters1.insert("complex".to_string(), obj1);

    let mut filters2 = HashMap::new();
    filters2.insert("complex".to_string(), obj2);

    // 计算 fingerprint
    let fp1 = fingerprint("select", "test", &filters1, &HashMap::new());
    let fp2 = fingerprint("select", "test", &filters2, &HashMap::new());

    // 如果这里不相等，说明发现了指纹计算的 bug
    assert_eq!(fp1, fp2, "相同但字段顺序不同的嵌套 Object 应产生相同指纹");
}

/// BUG HUNT: 测试数组顺序的敏感性
///
/// **潜在Bug**: 如果数组顺序不同，指纹应该不同，但如果值相同但顺序不同的数组被错误地视为相同，那就是 bug
#[test]
fn bug_array_order_sensitivity() {
    let arr1 = json!(["a", "b", "c"]);
    let arr2 = json!(["c", "b", "a"]);

    let mut filters1 = HashMap::new();
    filters1.insert("list".to_string(), arr1);

    let mut filters2 = HashMap::new();
    filters2.insert("list".to_string(), arr2);

    let fp1 = fingerprint("select", "test", &filters1, &HashMap::new());
    let fp2 = fingerprint("select", "test", &filters2, &HashMap::new());

    // 数组顺序不同 → 指纹应该不同
    assert_ne!(fp1, fp2, "数组顺序不同应产生不同指纹");

    // 但是，如果使用 pattern_fingerprint，应该相同（因为都是 Array 类型）
    let pfp1 = pattern_fingerprint("select", "test", &filters1, &HashMap::new());
    let pfp2 = pattern_fingerprint("select", "test", &filters2, &HashMap::new());

    // pattern_fingerprint 应该忽略数组内容，只保留类型
    assert_eq!(pfp1, pfp2, "pattern_fingerprint 应忽略数组顺序");
}

// ============================================================================
// BUG HUNT #13: 内存泄漏和资源清理问题
// ============================================================================

/// BUG HUNT: 测试 cache 的内存泄漏
///
/// **潜在Bug**: 频繁的 put/clear 操作可能导致内存泄漏
///
/// **攻击方式**: 进行大量的 put/clear 循环，检查内存是否持续增长
#[test]
fn bug_memory_leak_repeated_put_clear() {
    let cm = CacheManager::with_defaults();

    let iterations = 1000;
    let table = "mem_leak_test";

    for i in 0..iterations {
        // 每次插入大量数据
        for j in 0..100 {
            let fp = format!("fp_{}_{}", i, j);
            let response = DsqpResponse::ok("select", table, vec![], None);
            cm.put_result(fp, response, table);
        }

        // 每 100 次清理一次
        if i % 100 == 0 {
            cm.clear_results();
        }
    }

    cm.clear_results();

    // 如果这里内存使用异常高，说明发现了内存泄漏
    // （Rust 通常不会有这个问题，但如果存在 Arc 循环引用等，仍可能泄漏）
    // 这个测试主要通过 Valgrind 或其他内存分析工具来验证
}

/// BUG HUNT: 测试 TABLE_FP_MAPPING 的清理问题
///
/// **潜在Bug**: invalidate_table 后，TABLE_FP_MAPPING 中可能残留数据
///
/// 注：record_table_fp 不再是公共 API，put_result 内部自动记录映射。
/// 通过 put_result 建立映射，再 invalidate_table 验证清理，语义等价。
#[test]
fn bug_table_fp_mapping_cleanup_residual() {
    let cm = CacheManager::with_defaults();

    let table = "cleanup_test";

    // 通过 put_result 记录多个 fp（内部自动 record_table_fp）
    for i in 0..10 {
        let fp = format!("fp_{}", i);
        let response = DsqpResponse::ok("select", table, vec![], None);
        cm.put_result(fp, response, table);
    }

    // invalidate_table 应该清理所有数据
    cm.invalidate_table(table);

    // 再次记录相同表的新 fp，应该不会有残留
    for i in 100..110 {
        let fp = format!("fp_{}", i);
        let response = DsqpResponse::ok("select", table, vec![], None);
        cm.put_result(fp, response, table);
    }

    // 再次 invalidate
    cm.invalidate_table(table);

    // 如果这里发现残留数据（通过内部状态检查），说明发现了清理 bug
    // 但由于 TABLE_FP_MAPPING 是私有的，我们无法直接检查
    // 这个测试主要通过反复操作触发潜在问题
}

// ============================================================================
// BUG HUNT #14: 逻辑错误和边界条件
// ============================================================================

/// BUG HUNT: 测试 prepare_filter 的编译逻辑
///
/// **潜在Bug**: compile_single_filter 对某些边界情况的处理可能错误
///
/// **攻击方式**: 使用各种奇怪的 JSON 结构，看是否能触发编译错误
#[test]
fn bug_compile_filter_edge_cases() {
    let cm = CacheManager::with_defaults();

    let test_cases = vec![
        // 空对象
        (json!({}), "应编译为 Eq"),
        // 嵌套的 $ 前缀
        (json!({"$gte": {"$lte": 10}}), "嵌套 $ 前缀的处理"),
        // $in 包含非数组
        (json!({"$in": "not_array"}), "$in 非数组值"),
        // $in 空数组
        (json!({"$in": []}), "$in 空数组"),
        // 多个操作符组合
        (json!({"$gte": 10, "$lte": 20, "$in": [1, 2]}), "多个操作符"),
        // 未知操作符
        (json!({"$unknown": 42}), "未知操作符"),
    ];

    for (value, desc) in test_cases {
        let mut filters = HashMap::new();
        filters.insert("test".to_string(), value);

        // 不应该 panic
        let fp = cm.prepare_filter(&filters);

        // 应该能获取到 plan
        let plan = cm.get_filter_plan(&fp);
        assert!(plan.is_some(), "{}: 应能编译成功", desc);

        // 验证 plan 不为空
        let plan = plan.unwrap();
        assert!(!plan.filters.is_empty(), "{}: 编译结果不应为空", desc);
    }
}

/// BUG HUNT: 测试 FilterOp::Range 的边界条件
///
/// **潜在Bug**: Range(lo, hi) 在 lo > hi 时可能有问题
#[test]
fn bug_filter_range_with_reversed_bounds() {
    let cm = CacheManager::with_defaults();

    // 这是一个边界情况：下限 > 上限
    let lo = json!(100);
    let hi = json!(10);

    let mut filters = HashMap::new();
    filters.insert("range".to_string(), json!({"$gte": lo, "$lte": hi}));

    let fp = cm.prepare_filter(&filters);
    let plan = cm.get_filter_plan(&fp).expect("应编译成功");

    match &plan.filters[0].1 {
        FilterOp::Range(actual_lo, actual_hi) => {
            // 验证值的传递（即使逻辑上不合理）
            assert_eq!(actual_lo, &lo, "下限应正确传递");
            assert_eq!(actual_hi, &hi, "上限应正确传递");

            // 如果这里需要验证 lo <= hi 的约束，应该在这里检查
            // 但当前的实现可能没有这个检查，这可能是个潜在问题
        }
        _ => panic!("应编译为 Range"),
    }
}

/// BUG HUNT: 测试特殊 Unicode 字符的指纹计算
///
/// **潜在Bug**: Unicode 规范化可能导致相同字符的不同形式产生不同指纹
#[test]
fn bug_unicode_normalization_fingerprint_collision() {
    // é 可以有两种形式：组合字符 (e + ́) 和预组合字符 (é)
    let composed = "é";  // U+00E9
    let decomposed = "e\u{0301}";  // e + combining acute

    let mut filters1 = HashMap::new();
    filters1.insert("text".to_string(), json!(composed));

    let mut filters2 = HashMap::new();
    filters2.insert("text".to_string(), json!(decomposed));

    let fp1 = fingerprint("select", "test", &filters1, &HashMap::new());
    let fp2 = fingerprint("select", "test", &filters2, &HashMap::new());

    // 如果这里不相等，说明发现了 Unicode 规范化的 bug
    // （这是一个常见的安全问题：不同的 Unicode 表示形式可能绕过安全检查）
    if fp1 != fp2 {
        println!("警告：Unicode 规范化问题 - 相同字符的不同形式产生不同指纹");
        println!("composed: {}", composed);
        println!("decomposed: {}", decomposed);
        println!("fp1: {}", fp1);
        println!("fp2: {}", fp2);

        // 这可能是个安全相关的 bug！
        // 在生产环境中，攻击者可能利用这一点绕过过滤或缓存
    }

    // 注意：这可能不是 bug，而是设计选择
    // 但如果是安全相关的应用，这可能是一个问题
}

// ============================================================================
// BUG HUNT #15: 数据一致性的隐蔽问题
// ============================================================================

/// BUG HUNT: 测试并发 put 的后写入者胜出
///
/// **潜在Bug**: 多个线程同时 put 相同的 fp，最终值应该是哪个？
///
/// **攻击方式**: 并发 put 相同的 key 但不同的 value，验证最终一致性
#[test]
fn bug_concurrent_put_same_key_different_values() {
    let cm = Arc::new(CacheManager::with_defaults());
    let table = "concurrent_put_test".to_string();
    let fp = "same_fp_different_values".to_string();
    let thread_count = 10;

    let handles: Vec<_> = (0..thread_count)
        .map(|i| {
            let cm = Arc::clone(&cm);
            let table = table.clone();
            let fp = fp.clone();
            thread::spawn(move || {
                let response = DsqpResponse::ok(
                    "select",
                    &table,
                    vec![],
                    Some(i as u64), // 修复：使用 u64 而不是 String
                );
                cm.put_result(fp.clone(), response, &table);
            })
        })
        .collect();

    for handle in handles {
        handle.join().expect("thread should complete");
    }

    // 验证：最终应该有一个确定的值（后写入者胜出）
    let result = cm.get_result(&fp);
    assert!(result.is_some(), "应该能获取到值");

    // 注意：我们无法预测哪个值会胜出（这是竞态条件）
    // 但应该有一个确定的值，而不是 None 或 panic
    let result = result.unwrap();
    // 验证有某个 total 值（不一定是哪个具体值）
    let _total = result.total; // 修复：使用 total 字段而不是 transaction_id
}

/// BUG HUNT: 测试 TTL 过期时的竞态条件
///
/// **潜在Bug**: 在 TTL 即将过期时访问，可能存在竞态窗口
#[test]
fn bug_ttl_expiration_race_condition() {
    use pks_db::storage::ttl::TtlManager;

    let ttl = TtlManager::new();
    let table = "ttl_race_test";
    let key = 9999;

    // 注册 1 秒 TTL
    ttl.register(table, key, 1);

    // 在即将过期时（900ms）频繁检查
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(1100) {
        let _ = ttl.is_expired(table, key);
        // 不要 sleep，高频访问
    }

    // 最终应该过期
    assert!(ttl.is_expired(table, key), "应该最终过期");

    // 如果这里 panic 或行为不一致，说明发现了 TTL 过期的竞态 bug
}
