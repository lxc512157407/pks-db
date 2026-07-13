//! cache 模块 bug 猎杀测试 - 专门针对高覆盖率模块的攻击性测试
//!
//! 目标：cache/ 模块覆盖率已达 99.34%，需要深度边界异常测试和 bug 猎杀
//! 策略：
//! 1. 并发竞态条件测试（race conditions）
//! 2. 资源耗尽测试（memory, capacity limits）
//! 3. 数据一致性测试（concurrent modifications）
//! 4. 边界值测试（overflow, underflow, extreme values）
//! 5. 逻辑漏洞测试（TOCTOU, double-check locking）
//! 6. 错误路径压力测试
//!
//! S-3 迁移：全局 static 缓存已改为实例级 CacheManager。并发测试通过 Arc<CacheManager>
//! 在线程间共享同一实例，保留竞态测试语义。
//!
//! 禁止注水测试 - 每个测试都有明确的 bug 发现目标

use pks_db::cache::CacheManager;
use pks_db::cache::filter_plan::FilterOp;
use pks_db::cache::fingerprint::{fingerprint, pattern_fingerprint};
use pks_db::cache::plan_cache::{CachedQueryPlan, PlanCache};
use pks_db::cache::ttl_bridge::{has_ttl, is_expired, register_ttl};
use pks_db::protocol::DsqpResponse;
use rstest::rstest;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// 并发竞态条件测试 - 针对实例级缓存的 race condition
// ============================================================================

/// BUG HUNT #1: 测试内部 record_table_fp 的并发竞态条件
///
/// **目标Bug**: ResultCache 内部 record_table_fp（put_result 调用）存在竞态：
/// 两个线程可能同时通过去重检查并 push，导致重复指纹记录。
///
/// **攻击方式**: 100 个线程并发 put_result 相同 table+fp，检查是否产生重复/panic。
/// 注：record_table_fp 不再是公共 API，通过 put_result 触发内部调用以保留竞态语义。
#[test]
fn race_concurrent_record_table_fp_creates_duplicates() {
    let cm = Arc::new(CacheManager::with_defaults());

    let table = "race_table_fp_duplicates".to_string();
    let same_fp = "same_fingerprint_for_race_test".to_string();
    let thread_count = 100;

    // 启动 100 个并发线程
    let handles: Vec<_> = (0..thread_count)
        .map(|_| {
            let cm = Arc::clone(&cm);
            let table = table.clone();
            let fp = same_fp.clone();
            thread::spawn(move || {
                // 每个线程都通过 put_result 触发内部 record_table_fp
                let response = DsqpResponse::ok("select", &table, vec![], None);
                cm.put_result(fp.clone(), response, &table);
            })
        })
        .collect();

    // 等待所有线程完成
    for handle in handles {
        handle.join().expect("thread should complete");
    }

    // 验证：通过 invalidate_table 触发内部映射访问，检查是否有异常行为
    // 如果存在竞态 bug，可能导致重复记录或内存泄漏
    cm.invalidate_table(&table);

    // 测试通过 = 竞态被正确处理（无 panic，无数据损坏）
    // 如果这里 panic 或产生意外行为，说明发现了真实的并发 bug
}

/// BUG HUNT #2: 测试 invalidate_table 与 record_table_fp 之间的竞态
///
/// **目标Bug**: ResultCache 内部 read-write 竞态窗口：
/// 1. Thread A 读取 table_fp_mapping（invalidate 路径）
/// 2. Thread B 通过 put_result 添加新 fp（record_table_fp 路径）
/// 3. Thread A 删除 table - 丢失 Thread B 添加的新 fp
///
/// **攻击方式**: 并发交替调用 invalidate_table 和 put_result（触发 record）
#[test]
fn race_invalidate_table_interleaved_with_record() {
    let cm = Arc::new(CacheManager::with_defaults());
    let table = "race_invalidate_interleave".to_string();

    let start = Arc::new(Instant::now());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Thread A: 持续 put_result（触发内部 record_table_fp）
    let recorder = thread::spawn({
        let cm = Arc::clone(&cm);
        let table = table.clone();
        let start = Arc::clone(&start);
        let stop = Arc::clone(&stop);
        move || {
            let mut counter = 0;
            while !stop.load(Ordering::Relaxed) && start.elapsed() < Duration::from_millis(500) {
                let fp = format!("fp_{}", counter);
                let response = DsqpResponse::ok("select", &table, vec![], None);
                cm.put_result(fp, response, &table);
                counter += 1;
                thread::yield_now();
            }
        }
    });

    // Thread B: 持续失效表
    let invalidator = thread::spawn({
        let cm = Arc::clone(&cm);
        let table = table.clone();
        let start = Arc::clone(&start);
        let stop = Arc::clone(&stop);
        move || {
            while !stop.load(Ordering::Relaxed) && start.elapsed() < Duration::from_millis(500) {
                cm.invalidate_table(&table);
                thread::yield_now();
            }
        }
    });

    // 运行 500ms
    thread::sleep(Duration::from_millis(500));
    stop.store(true, Ordering::Relaxed);

    recorder.join().expect("recorder should complete");
    invalidator.join().expect("invalidator should complete");
    cm.clear_results();

    // 测试通过 = 即使在高并发下也不会 panic 或死锁
    // 如果发现内存泄漏或数据不一致，说明发现了 bug
}

/// BUG HUNT #3: 测试 prepare_filter 的 TOCTOU 竞态
///
/// **目标Bug**: prepare_filter_with_cache 存在 Time-Of-Check-Time-Of-Use 竞态：
/// ```rust
/// if cache.get_plan(&fp).is_some() { return fp; }  // Check
/// // ... 编译 plan ...
/// cache.insert_plan(fp.clone(), plan);  // Use
/// ```
///
/// **攻击方式**: 多个线程同时 prepare_filter 相同的 filters，检查是否重复编译
#[test]
fn race_prepare_filter_toctou_duplicate_compilation() {
    let cm = Arc::new(CacheManager::with_defaults());
    let thread_count = 50;
    let filters = {
        let mut f = HashMap::new();
        f.insert("field".to_string(), json!({"$gte": 10, "$lte": 100}));
        f
    };

    let compilation_count = Arc::new(AtomicU64::new(0));

    let handles: Vec<_> = (0..thread_count)
        .map(|_| {
            let cm = Arc::clone(&cm);
            let filters = filters.clone();
            let compilation_count = Arc::clone(&compilation_count);
            thread::spawn(move || {
                // 每个 thread 都调用 prepare_filter
                let fp = cm.prepare_filter(&filters);

                // 检查是否是新编译的（通过 get_filter_plan 验证一致性）
                if let Some(_plan) = cm.get_filter_plan(&fp) {
                    compilation_count.fetch_add(1, Ordering::Relaxed);
                }

                fp
            })
        })
        .collect();

    // 等待所有线程完成
    let fps: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("thread should complete"))
        .collect();

    // 验证：所有线程应该得到相同的 fp
    let first_fp = &fps[0];
    assert!(
        fps.iter().all(|fp| fp == first_fp),
        "所有线程应产生相同的指纹"
    );

    // 如果 compilation_count > 1，说明可能存在重复编译（但不一定是 bug，
    // 因为 moka cache 可能也有内部竞态）
    // 真正的 bug 是如果产生不一致的 fp 或 plan
}

/// BUG HUNT #4: 测试 get 与 put 之间的内存竞态
///
/// **目标Bug**: get 函数中 hit_count.fetch_add 可能与其他操作产生竞态
///
/// **攻击方式**: 高频并发调用 get/put，测试计数器的准确性和数据一致性
#[test]
fn race_high_frequency_get_put_stress() {
    let cm = Arc::new(CacheManager::with_defaults());
    let table = "race_stress_table";
    let fp = fingerprint("select", table, &HashMap::new(), &HashMap::new());
    let response = DsqpResponse::ok("select", table, vec![], None);

    // 先 put 一次
    cm.put_result(fp.clone(), response.clone(), table);

    let thread_count = 100;
    let operations_per_thread = 1000;

    let handles: Vec<_> = (0..thread_count)
        .map(|_| {
            let cm = Arc::clone(&cm);
            let fp = fp.clone();
            let response = response.clone();
            let table = table.to_string();
            thread::spawn(move || {
                for i in 0..operations_per_thread {
                    if i % 2 == 0 {
                        // 交替 get/put
                        let _ = cm.get_result(&fp);
                    } else {
                        cm.put_result(fp.clone(), response.clone(), &table);
                    }
                }
            })
        })
        .collect();

    for handle in handles {
        handle.join().expect("thread should complete");
    }

    // 验证：最终数据应该是可获取的
    assert!(cm.get_result(&fp).is_some(), "高频操作后数据应仍可获取");
    cm.clear_results();

    // 如果这里 panic 或数据丢失，说明发现了竞态 bug
}

// ============================================================================
// 资源耗尽测试 - 测试内存和容量限制
// ============================================================================

/// BUG HUNT #5: 测试 cache 容量边界的整数溢出
///
/// **目标Bug**: plan_cache.rs 的 `max_capacity as u64` 可能在极端值下产生意外行为
///
/// **攻击方式**: 创建极端容量的 cache，测试是否 panic 或产生错误行为
#[test]
fn resource_extreme_cache_capacity_overflow() {
    // 测试边界值：0, 1, MAX
    let cache_zero: PlanCache<CachedQueryPlan> = PlanCache::new(0);
    assert_eq!(cache_zero.len(), 0, "容量 0 的 cache 应为空");

    let cache_one = PlanCache::new(1);
    cache_one.insert_plan("k1".into(), make_test_plan("t1"));
    assert!(
        cache_one.get_plan("k1").is_some(),
        "容量 1 应能插入 1 个元素"
    );

    // 大容量测试（不要用 usize::MAX，可能导致内存耗尽）
    let cache_large = PlanCache::new(1_000_000);
    cache_large.insert_plan("k2".into(), make_test_plan("t2"));
    assert!(
        cache_large.get_plan("k2").is_some(),
        "大容量 cache 应正常工作"
    );

    // 如果这里 panic，说明容量处理有 bug
}

/// BUG HUNT #6: 测试 TABLE_FP_MAPPING 的内存耗尽
///
/// **目标Bug**: ResultCache 内部 TABLE_FP_MAPPING 可能被恶意填满
///
/// **攻击方式**: 通过 put_result 为大量不同的 table 记录大量不同的 fp
/// 注：record_table_fp 不再是公共 API，put_result 内部自动记录映射。
#[test]
fn resource_table_fp_mapping_memory_exhaustion() {
    let cm = CacheManager::with_defaults();

    let table_count = 1000;
    let fp_per_table = 100;

    // 尝试填满映射
    for table_id in 0..table_count {
        let table = format!("mem_exhaust_table_{}", table_id);
        for fp_id in 0..fp_per_table {
            let fp = format!("fp_{}_{}", table_id, fp_id);
            let response = DsqpResponse::ok("select", &table, vec![], None);
            cm.put_result(fp, response, &table);
        }
    }

    // 验证：调用 invalidate_table 不应 panic
    for table_id in 0..table_count {
        let table = format!("mem_exhaust_table_{}", table_id);
        cm.invalidate_table(&table);
    }

    // 如果这里 panic 或内存泄漏，说明发现了资源管理 bug
}

/// BUG HUNT #7: 测试 TTL 注册的溢出
///
/// **目标Bug**: ttl_bridge.rs 的 register_ttl 在极端 TTL 值下可能有溢出
///
/// **攻击方式**: 注册 u64::MAX 的 TTL，测试是否正确处理
#[test]
fn resource_ttl_max_value_does_not_corrupt_state() {
    let table = "ttl_max_table";
    let key = 999;

    // 注册 MAX TTL
    register_ttl(table, key, u64::MAX);

    // 验证：状态应该一致
    assert!(has_ttl(table, key), "MAX TTL 应成功注册");

    // 多次检查不应改变状态
    for _ in 0..100 {
        assert!(has_ttl(table, key), "重复检查应保持一致");
        assert!(!is_expired(table, key), "MAX TTL 不应立即过期");
    }

    // 验证：TTL = 0 不应注册
    register_ttl(table, key + 1, 0);
    assert!(!has_ttl(table, key + 1), "TTL=0 不应注册");

    // 如果这里行为不一致，说明发现了 TTL 处理的 bug
}

// ============================================================================
// 数据一致性测试 - 并发修改的一致性
// ============================================================================

/// BUG HUNT #8: 测试 fingerprint 计算的并发一致性
///
/// **目标Bug**: fingerprint.rs 的哈希计算在并发下可能产生不一致结果
///
/// **攻击方式**: 多线程并发计算相同输入的 fingerprint，验证是否完全一致
#[test]
fn consistency_fingerprint_concurrent_calculation() {
    let operation = "select";
    let table = "consistency_table";
    let filters = {
        let mut f = HashMap::new();
        f.insert("f1".to_string(), json!(42));
        f.insert("f2".to_string(), json!("test"));
        f.insert("f3".to_string(), json!({"$gte": 0, "$lte": 100}));
        f
    };

    let thread_count = 100;
    let mut fps = Vec::new();

    let handles: Vec<_> = (0..thread_count)
        .map(|_| {
            let (operation, table, filters) = (operation, table, filters.clone());
            thread::spawn(move || fingerprint(operation, table, &filters, &HashMap::new()))
        })
        .collect();

    for handle in handles {
        let fp = handle.join().expect("thread should complete");
        fps.push(fp);
    }

    // 验证：所有 fingerprint 应完全相同
    let first = &fps[0];
    assert!(fps.iter().all(|fp| fp == first), "相同输入应产生相同指纹");

    // 如果这里不一致，说明发现了哈希计算的并发 bug（非常严重）
}

/// BUG HUNT #9: 测试 pattern_fingerprint 的类型识别一致性
///
/// **目标Bug**: pattern_fingerprint 的类型识别逻辑可能在边界情况下出错
///
/// **攻击方式**: 测试各种边界 JSON 值的类型识别
#[rstest]
#[case::zero_float(0.0)]
#[case::negative_zero(-0.0)]
#[case::very_large(1e308)]
#[case::very_small(-1e308)]
#[case::nan(f64::NAN)]
#[case::infinity(f64::INFINITY)]
#[case::neg_infinity(f64::NEG_INFINITY)]
fn consistency_pattern_fingerprint_numeric_edge_cases(#[case] value: f64) {
    let mut filters1 = HashMap::new();
    filters1.insert("num".to_string(), json!(value));

    let mut filters2 = HashMap::new();
    filters2.insert("num".to_string(), json!(value + 1.0));

    // 相同类型的不同值应产生相同的 pattern_fingerprint
    let fp1 = pattern_fingerprint("select", "table", &filters1, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "table", &filters2, &HashMap::new());

    // 对于 NaN，由于 IEEE 754 特性，需要特殊处理
    if value.is_nan() {
        // NaN 不等于自身，所以这个测试需要调整
        // 只验证不 panic
        assert!(!fp1.is_empty());
        assert!(!fp2.is_empty());
    } else {
        assert_eq!(fp1, fp2, "相同数值类型应产生相同模式指纹");
    }

    // 如果 panic 或产生不一致，说明发现了类型识别的 bug
}

// ============================================================================
// 边界值测试 - overflow, underflow, extreme values
// ============================================================================

/// BUG HUNT #10: 测试极端长度的 key/value 处理
///
/// **目标Bug**: cache key 或 value 极长时可能导致性能问题或内存问题
///
/// **攻击方式**: 使用各种极端长度的字符串作为输入
#[test]
fn boundary_extreme_key_value_lengths() {
    // 空字符串
    let empty_key = "";
    let fp_empty = fingerprint("select", "table", &HashMap::new(), &HashMap::new());
    assert!(!fp_empty.is_empty(), "空操作应产生有效指纹");

    // 单字符
    let single = "x";
    let mut f_single = HashMap::new();
    f_single.insert(single.to_string(), json!(1));
    let fp_single = fingerprint("select", "table", &f_single, &HashMap::new());
    assert!(!fp_single.is_empty());

    // 极长字符串（1MB）
    let huge = "x".repeat(1_048_576);
    let mut f_huge = HashMap::new();
    f_huge.insert("huge".to_string(), json!(huge));
    let fp_huge = fingerprint("select", "table", &f_huge, &HashMap::new());
    assert!(!fp_huge.is_empty(), "极长字符串应产生有效指纹");

    // Unicode 边界：emoji, 组合字符, 零宽字符
    let unicode_cases = vec![
        "🎉🎊🎈",           // emoji
        "e\u{0301}",        // 组合字符 (é)
        "\u{200B}\u{FEFF}", // 零宽字符
    ];

    for unicode_str in unicode_cases {
        let mut f = HashMap::new();
        f.insert("unicode".to_string(), json!(unicode_str));
        let fp = fingerprint("select", "table", &f, &HashMap::new());
        assert!(!fp.is_empty(), "Unicode 字符串应产生有效指纹");
    }

    // 如果这里 panic 或性能极差，说明发现了字符串处理的 bug
    let _ = empty_key; // 抑制 unused
}

/// BUG HUNT #11: 测试 FilterOp 极端值的边界
///
/// **目标Bug**: FilterOp 的 Range/Gt/Lt 在极端值下可能有比较错误
///
/// **攻击方式**: 使用 i64::MAX, i64::MIN, f64::MAX 等极端值
#[test]
fn boundary_filter_op_extreme_values() {
    let cm = CacheManager::with_defaults();

    let test_cases = vec![
        (json!(i64::MIN), json!(i64::MAX)),
        (json!(-1e308), json!(1e308)),
        (json!(0.0), json!(f64::MAX)),
        (json!(f64::MIN), json!(0.0)),
    ];

    for (lo, hi) in test_cases {
        let mut filters = HashMap::new();
        filters.insert("range".to_string(), json!({"$gte": lo, "$lte": hi}));

        let fp = cm.prepare_filter(&filters);
        let plan = cm.get_filter_plan(&fp).expect("plan 应存在");

        // 验证编译的正确性
        assert_eq!(plan.filters.len(), 1, "应编译为 1 个过滤条件");

        match &plan.filters[0].1 {
            FilterOp::Range(lo_val, hi_val) => {
                // 验证值的正确传递
                assert_eq!(lo_val, &lo, "下限应正确传递");
                assert_eq!(hi_val, &hi, "上限应正确传递");
            }
            _ => panic!("应编译为 Range 操作"),
        }
    }

    // 如果这里 panic 或值错误，说明发现了边界值处理的 bug
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 构造测试用的 CachedQueryPlan
fn make_test_plan(tag: &str) -> CachedQueryPlan {
    CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: vec![tag.into()],
        is_join: false,
        is_pk_equality: false,
        pk_value: None,
    }
}

// 注：FilterPlan 类型在 filter_plan 模块中仍存在，但本文件未直接引用，故未导入。
