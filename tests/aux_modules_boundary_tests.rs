//! 辅助模块（fingerprint / filter_plan / metrics / lock_util / ttl_bridge）边界与不变量测试
//!
//! 铁律 29 阶段 2 深度加固 — 步骤 B（边界值）+ G（错误路径深断言）+ C（proptest 不变量）。
//!
//! 对标源文件：
//! - src/cache/fingerprint.rs（fingerprint / pattern_fingerprint / hex_encode / hash_field）
//! - src/cache/filter_plan.rs（prepare_filter / get_filter_plan / clear_filter_plan_cache / FilterPlan）
//! - src/metrics.rs（PksMetrics / MetricsSnapshot）
//! - src/lock_util.rs（lock_or_recover / read_or_recover / write_or_recover / lock_err）
//! - src/cache/ttl_bridge.rs（register_ttl / has_ttl / is_expired）
//!
//! 设计原则：
//! - 不重复已有专项测试（fingerprint_invariants / filter_plan_invariant / metrics_coverage /
//!   lock_util_coverage / cache_ttl_bridge_coverage / mcp_boundary_exception）的 happy-path。
//! - 聚焦未覆盖的边界分支与安全不变量（抗拼接碰撞、溢出 wrap、格式契约）。
//!
//! 关于 net_guard（SSRF 防护）：`validate_safe_url` 为 `pub(crate)`，集成测试（独立 crate）无法
//! 访问；其边界（IPv6 / 0.0.0.0 / localhost / userinfo@）已由 src/net_guard.rs 内嵌
//! `#[cfg(test)] mod tests` 覆盖（铁律 16 例外：安全关键代码私有测试内嵌），此处不重复。

use pks_db::cache::CacheManager;
use pks_db::cache::filter_plan::FilterPlan;
use pks_db::cache::fingerprint::{fingerprint, hex_encode, pattern_fingerprint};
use pks_db::cache::ttl_bridge::{has_ttl, is_expired, register_ttl};
use pks_db::error::PksError;
use pks_db::lock_util::{lock_err, lock_or_recover, read_or_recover, write_or_recover};
use pks_db::metrics::{MetricsSnapshot, PksMetrics};
use proptest::prelude::*;
use rstest::rstest;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;

// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
static FP_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(f: &HashMap<String, serde_json::Value>) -> Arc<str> {
    FP_CM.prepare_filter(f)
}
fn get_filter_plan(id: &str) -> Option<FilterPlan> {
    FP_CM.get_filter_plan(id)
}
fn clear_filter_plan_cache() {
    FP_CM.clear_filter_plans();
}

// ============================================================================
// fingerprint.rs — hex_encode 边界
// ============================================================================

/// hex_encode 对空字节切片应返回空字符串（零长输出）。
#[test]
fn hex_encode_empty_slice_returns_empty_string() {
    // Act
    let s = hex_encode(&[]);

    // Assert
    assert!(s.is_empty(), "空字节切片应编码为空字符串");
}

/// hex_encode 对已知字节应精确编码为小写十六进制（rstest 参数化覆盖边界字节）。
#[rstest]
#[case::zero_byte(&[0x00], "00")]
#[case::max_byte(&[0xff], "ff")]
#[case::ascii_ab(b"AB", "4142")]
#[case::mixed(&[0x12, 0x34, 0xab, 0xcd], "1234abcd")]
#[case::high_bytes(&[0xfe, 0xdc, 0xba], "fedcba")]
fn hex_encode_known_bytes_correct(#[case] input: &[u8], #[case] expected: &str) {
    // Act
    let s = hex_encode(input);

    // Assert — 精确匹配预期十六进制串（小写）
    assert_eq!(s, expected, "字节 {:02x?} 应编码为 {}", input, expected);
    assert_eq!(s.len(), input.len() * 2, "输出长度应为输入的 2 倍");
}

/// hex_encode 输出应仅含 0-9a-f 字符（格式契约，rstest 多组验证）。
#[rstest]
#[case(&[0x00, 0x99])]
#[case(&[0xff, 0xee, 0xdd])]
#[case(b"hello world")]
fn hex_encode_output_is_lowercase_hex_only(#[case] input: &[u8]) {
    // Act
    let s = hex_encode(input);

    // Assert — 每个字符都在 0-9a-f 范围
    assert!(
        s.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "hex 输出应仅含小写十六进制字符，实际: {}",
        s
    );
}

// ============================================================================
// fingerprint.rs — fingerprint / pattern_fingerprint 边界与语义
// ============================================================================

/// 全空输入（空 operation / table / filters / fields）不应 panic，且返回 64 位 hex。
#[test]
fn fingerprint_empty_inputs_does_not_panic() {
    // Arrange
    let empty_filters = HashMap::new();
    let empty_fields = HashMap::new();

    // Act
    let fp = fingerprint("", "", &empty_filters, &empty_fields);

    // Assert — 仍为合法 64 位十六进制（SHA256 摘要）
    assert_eq!(fp.len(), 64, "空输入也应产生 64 位摘要");
    assert!(
        fp.chars().all(|c| c.is_ascii_hexdigit()),
        "应为十六进制字符"
    );
}

/// 值精确 fingerprint 对同结构异值应不同；模式 pattern_fingerprint 对同结构异值应相同。
/// 这验证两者的语义区分（fingerprint 含值，pattern 去值）。
#[test]
fn fingerprint_concrete_differs_but_pattern_stable_across_values() {
    // Arrange — 同结构（$gt 算子）、不同具体值
    let mut fa = HashMap::new();
    fa.insert("age".to_string(), json!({"$gt": 18}));
    let mut fb = HashMap::new();
    fb.insert("age".to_string(), json!({"$gt": 81}));
    let _empty_filters: HashMap<String, serde_json::Value> = HashMap::new();
    let empty_fields: HashMap<String, Vec<String>> = HashMap::new();

    // Act
    let concrete_a = fingerprint("select", "users", &fa, &empty_fields);
    let concrete_b = fingerprint("select", "users", &fb, &empty_fields);
    let pattern_a = pattern_fingerprint("select", "users", &fa, &empty_fields);
    let pattern_b = pattern_fingerprint("select", "users", &fb, &empty_fields);

    // Assert — 值精确指纹因值不同而不同；模式指纹因结构相同而相同
    assert_ne!(
        concrete_a, concrete_b,
        "值精确 fingerprint 应因具体值不同而不同"
    );
    assert_eq!(
        pattern_a, pattern_b,
        "模式 pattern_fingerprint 应因结构相同而相同（去值）"
    );
}

/// operation 变化应改变 fingerprint（rstest 参数化多种操作名）。
#[rstest]
#[case("select")]
#[case("insert")]
#[case("query")]
#[case("DELETE")]
fn fingerprint_changes_with_operation(#[case] op: &str) {
    // Arrange — 基准 operation 为 "select"
    let empty_filters: HashMap<String, serde_json::Value> = HashMap::new();
    let empty_fields: HashMap<String, Vec<String>> = HashMap::new();
    let baseline = fingerprint("select", "t", &empty_filters, &empty_fields);

    // Act
    let fp = fingerprint(op, "t", &empty_filters, &empty_fields);

    // Assert — 与基准不同的 operation 应产生不同指纹
    if op != "select" {
        assert_ne!(fp, baseline, "operation={} 应改变 fingerprint", op);
    } else {
        assert_eq!(fp, baseline, "相同 operation 应产生相同 fingerprint");
    }
}

/// table 变化应改变 fingerprint。
#[test]
fn fingerprint_changes_with_table() {
    // Arrange
    let empty_filters: HashMap<String, serde_json::Value> = HashMap::new();
    let empty_fields: HashMap<String, Vec<String>> = HashMap::new();
    let fp_a = fingerprint("select", "users", &empty_filters, &empty_fields);

    // Act
    let fp_b = fingerprint("select", "orders", &empty_filters, &empty_fields);

    // Assert
    assert_ne!(fp_a, fp_b, "不同 table 应产生不同 fingerprint");
}

/// fields（select 字段列表）变化应改变 fingerprint，且字段顺序无关（内部排序）。
#[test]
fn fingerprint_fields_change_alters_hash_and_order_independent() {
    // Arrange — 同一字段集，两种插入顺序
    let mut fa = HashMap::new();
    fa.insert(
        "users".to_string(),
        vec!["name".to_string(), "age".to_string()],
    );
    let mut fb = HashMap::new();
    fb.insert(
        "users".to_string(),
        vec!["age".to_string(), "name".to_string()],
    );
    let empty_filters: HashMap<String, serde_json::Value> = HashMap::new();
    let _empty_fields: HashMap<String, Vec<String>> = HashMap::new();

    // Act
    let fp_ordered = fingerprint("select", "t", &empty_filters, &fa);
    let fp_reversed = fingerprint("select", "t", &empty_filters, &fb);

    // Assert — 字段内部排序，顺序无关 → 相同指纹
    assert_eq!(fp_ordered, fp_reversed, "fields 内部排序应保证插入顺序无关");

    // 不同字段集应产生不同指纹
    let mut fc = HashMap::new();
    fc.insert("users".to_string(), vec!["name".to_string()]);
    let fp_diff = fingerprint("select", "t", &empty_filters, &fc);
    assert_ne!(fp_ordered, fp_diff, "不同字段集应产生不同 fingerprint");
}

// 不变量：fingerprint 输出恒为 64 字符的小写十六进制（SHA256 格式契约）。
proptest! {
    #[test]
    fn fingerprint_always_64_lowercase_hex(
        op in "[a-z]{0,8}",
        table in "[a-z]{0,8}"
    ) {
        // Arrange
        let filters = HashMap::new();
        let fields = HashMap::new();

        // Act
        let fp = fingerprint(&op, &table, &filters, &fields);

        // Assert
        prop_assert_eq!(fp.len(), 64, "fingerprint 应恒为 64 字符");
        prop_assert!(
            fp.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "fingerprint 应仅含小写十六进制: {}",
            fp
        );
    }
}

proptest! {
    /// 不变量（安全关键）：hash_field 的长度前缀应防止拼接碰撞。
    /// 相同字节流按不同边界切分为 (operation, table)，因长度前缀不同 → fingerprint 不同。
    /// 这是 fingerprint 抗 (selec,tusers) vs (select,users) 碰撞的核心保证。
    #[test]
    fn fingerprint_resists_concatenation_collision(
        body in "[a-zA-Z0-9]{4,30}",
    ) {
        // Arrange — 两种切法：切点 mid 与 mid-1，产生相同拼接 body 但长度前缀不同
        let mid = body.len() / 2;
        let mid = mid.max(2).min(body.len() - 1);
        let empty_filters: HashMap<String, serde_json::Value> = HashMap::new();
    let empty_fields: HashMap<String, Vec<String>> = HashMap::new();

        let op_a = &body[..mid];
        let table_a = &body[mid..];
        let op_b = &body[..mid - 1];
        let table_b = &body[mid - 1..];

        // Act
        let fa = fingerprint(op_a, table_a, &empty_filters, &empty_fields);
        let fb = fingerprint(op_b, table_b, &empty_filters, &empty_fields);

        // Assert — 长度前缀保证不同切法 → 不同指纹
        prop_assert_ne!(
            fa, fb,
            "长度前缀应防止拼接碰撞: ({:?},{:?}) vs ({:?},{:?})",
            op_a, table_a, op_b, table_b
        );
    }
}

// ============================================================================
// filter_plan.rs — 编译、roundtrip、清空边界
// ============================================================================

/// prepare_filter 对空 HashMap 应返回合法 filter_id（格式 "filter:"）。
#[test]
fn prepare_filter_empty_map_id_format() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let id = prepare_filter(&filters);

    // Assert — compute_filter_fingerprint 对空 map 输出 "filter:"（无键）
    assert!(
        id.starts_with("filter:"),
        "filter_id 应以 'filter:' 开头，实际: {}",
        id
    );
}

/// prepare_filter 对单字段应返回含字段名的 filter_id。
#[test]
fn prepare_filter_id_contains_field_name() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(18));

    // Act
    let id = prepare_filter(&filters);

    // Assert — 指纹包含 "age=18" 片段
    assert!(
        id.contains("age=18"),
        "filter_id 应含字段名与值，实际: {}",
        id
    );
    assert!(id.starts_with("filter:"), "应保留 filter: 前缀");
}

/// 编译 $gte 单字段 → FilterOp::Gt，to_filters_map 还原为 {"$gte": v}（roundtrip）。
#[test]
fn compile_gte_only_round_trips_to_filters_map() {
    // Arrange — 仅 $gte（无 $lte）命中 compile_single_filter 的 Gt 分支
    let mut filters = HashMap::new();
    filters.insert("score".to_string(), json!({"$gte": 60}));

    // Act
    let id = prepare_filter(&filters);
    let plan: FilterPlan = get_filter_plan(&id).expect("刚 prepare 的 plan 应可 get");
    let map = plan.to_filters_map();

    // Assert — Gt(60) 还原为 {"$gte": 60}
    assert_eq!(
        map.get("score"),
        Some(&json!({"$gte": 60})),
        "$gte 单字段应 round-trip 为 {{\"$gte\": v}}"
    );
}

/// 编译 $lte 单字段 → FilterOp::Lt，to_filters_map 还原为 {"$lte": v}（roundtrip）。
#[test]
fn compile_lte_only_round_trips_to_filters_map() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("score".to_string(), json!({"$lte": 200}));

    // Act
    let id = prepare_filter(&filters);
    let plan = get_filter_plan(&id).expect("plan 应命中缓存");
    let map = plan.to_filters_map();

    // Assert
    assert_eq!(
        map.get("score"),
        Some(&json!({"$lte": 200})),
        "$lte 单字段应 round-trip 为 {{\"$lte\": v}}"
    );
}

/// 编译 $in 列表 → FilterOp::In，to_filters_map 还原为数组（roundtrip）。
#[test]
fn compile_in_list_round_trips_to_filters_map() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("tags".to_string(), json!({"$in": [1, 2, 3]}));

    // Act
    let id = prepare_filter(&filters);
    let plan = get_filter_plan(&id).expect("plan 应命中缓存");
    let map = plan.to_filters_map();

    // Assert — In([1,2,3]) 还原为过滤器对象格式
    let tags_filter = map.get("tags").expect("tags filter should exist");
    assert!(
        tags_filter.is_object(),
        "filter should be an object, got: {}",
        tags_filter
    );
    assert_eq!(
        tags_filter.get("$in"),
        Some(&json!([1, 2, 3])),
        "$in 列表应 round-trip 为数组"
    );
}

/// prepare_filter 二次调用相同条件应返回相同 id（缓存命中复用）。
#[test]
fn prepare_filter_same_conditions_returns_same_id() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("k".to_string(), json!(42));

    // Act
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);

    // Assert — 相同条件（含相同值）→ 相同指纹 → 相同 id
    assert_eq!(id1, id2, "相同过滤条件应返回相同 filter_id");
}

/// clear_filter_plan_cache 后，已注册的 filter_id 再 get 应返回 None。
/// 使用 serial 隔离，避免清空全局缓存影响其他并行测试。
#[test]
#[serial_test::serial]
fn clear_cache_invalidates_registered_filter() {
    // Arrange — 用唯一字段避免与其他测试碰撞
    let mut filters = HashMap::new();
    filters.insert("clear_boundary_unique".to_string(), json!({"$gte": 7}));
    let id = prepare_filter(&filters);
    assert!(
        get_filter_plan(&id).is_some(),
        "前置：清空前应能 get 到 plan"
    );

    // Act
    clear_filter_plan_cache();

    // Assert — 清空后该 id 不再命中
    assert!(
        get_filter_plan(&id).is_none(),
        "clear 后 get_filter_plan 应返回 None"
    );
}

// 不变量：prepare_filter 后 get_filter_plan 必返回 Some，且 plan.fingerprint == 返回的 id。
// 验证缓存写入与读取的一致性契约。
proptest! {
    #[test]
    fn prepare_filter_get_roundtrip_consistent(
        field in "[a-z]{1,8}",
        val in -1000i64..1000
    ) {
        // Arrange
        let mut filters = HashMap::new();
        filters.insert(field.clone(), json!(val));

        // Act
        let id = prepare_filter(&filters);

        // Assert — prepare 后必能 get 到，且 plan 内嵌指纹 == id
        let plan = get_filter_plan(&id);
        prop_assert!(plan.is_some(), "prepare 后 get 应返回 Some");
        let plan = plan.expect("已断言 Some");
        prop_assert_eq!(plan.fingerprint, id, "plan.fingerprint 应等于返回的 id");
    }
}

// ============================================================================
// metrics.rs — 边界与溢出
// ============================================================================

/// record_query latency=0 应正常计数，total_latency_us 保持 0。
#[test]
fn record_query_zero_latency_increments_count_only() {
    // Arrange
    let m = PksMetrics::new();

    // Act
    m.record_query(true, 0);

    // Assert
    let s = m.snapshot();
    assert_eq!(s.query_count, 1, "query_count 应为 1");
    assert_eq!(s.total_latency_us, 0, "零延迟不累加");
    assert_eq!(s.error_count, 0, "成功不计错误");
}

/// record_query 多次后 u64::MAX 延迟累加应 wrap（Relaxed fetch_add 溢出回绕，不 panic）。
#[test]
fn record_query_max_latency_wraps_on_overflow() {
    // Arrange
    let m = PksMetrics::new();

    // Act — 第一次累加 u64::MAX
    m.record_query(true, u64::MAX);
    let s1 = m.snapshot();
    // 第二次再累加 u64::MAX → (MAX + MAX) mod 2^64 = MAX - 1
    m.record_query(true, u64::MAX);
    let s2 = m.snapshot();

    // Assert — fetch_add 溢出 wrap，不 panic
    assert_eq!(s1.total_latency_us, u64::MAX, "首次累加应为 MAX");
    assert_eq!(
        s2.total_latency_us,
        u64::MAX - 1,
        "二次累加 MAX 应 wrap 为 MAX-1"
    );
    assert_eq!(s2.query_count, 2, "计数独立于延迟溢出");
}

/// record_query 成功与失败混合时，error_count 仅统计失败次数（rstest 参数化比例）。
#[rstest]
#[case::all_success(10, 0)]
#[case::all_fail(0, 10)]
#[case::half(5, 5)]
#[case::one_fail(9, 1)]
fn record_query_success_failure_ratio(#[case] success_n: u32, #[case] fail_n: u32) {
    // Arrange
    let m = PksMetrics::new();

    // Act
    for _ in 0..success_n {
        m.record_query(true, 100);
    }
    for _ in 0..fail_n {
        m.record_query(false, 100);
    }

    // Assert — 精确计数
    let s = m.snapshot();
    assert_eq!(
        s.query_count,
        (success_n + fail_n) as u64,
        "query_count 应为成功+失败总数"
    );
    assert_eq!(s.error_count, fail_n as u64, "error_count 应等于失败数");
}

/// 多个 PksMetrics 实例互不干扰（实例级隔离契约）。
#[test]
fn metrics_instances_are_isolated() {
    // Arrange
    let m1 = PksMetrics::new();
    let m2 = PksMetrics::new();

    // Act — 只在 m1 记录
    m1.record_query(true, 50);

    // Assert — m2 不受影响
    assert_eq!(m1.snapshot().query_count, 1, "m1 应有 1 次记录");
    assert_eq!(m2.snapshot().query_count, 0, "m2 不应被串扰");
    assert_eq!(m2.snapshot().total_latency_us, 0, "m2 延迟不应累加");
}

/// avg_latency 应等于 total_latency / query_count，且 query_count=0 时返回 0（除零保护）。
#[rstest]
#[case::zero_queries(0, 0, 0)]
#[case::normal(1000, 10, 100)]
#[case::single(500, 1, 500)]
fn avg_latency_division_contract(#[case] total: u64, #[case] count: u64, #[case] expected: u64) {
    // Arrange — 直接构造 snapshot 绕过累加，精确控制字段
    let snap = MetricsSnapshot {
        query_count: count,
        error_count: 0,
        total_latency_us: total,
        replication_lag: Vec::new(),
    };

    // Act
    let avg = snap.avg_latency_us();

    // Assert
    assert_eq!(avg, expected, "avg_latency = total/count（除零返回 0）");
}

// 不变量：record_query 调用 n 次后 query_count 恒等于 n（计数精确性）。
proptest! {
    #[test]
    fn record_query_count_equals_invocation_count(
        n in 0u32..200,
        fail_ratio in 0u32..=100
    ) {
        // Arrange
        let m = PksMetrics::new();

        // Act
        for i in 0..n {
            let success = (i % 100) >= fail_ratio;
            m.record_query(success, 10);
        }

        // Assert
        let s = m.snapshot();
        prop_assert_eq!(s.query_count, n as u64, "query_count 应精确等于调用次数");
        prop_assert!(
            s.error_count <= s.query_count,
            "error_count 不应超过 query_count"
        );
    }
}

// ============================================================================
// lock_util.rs — 中毒恢复与并发边界
// ============================================================================

/// 多线程并发 read_or_recover 不应阻塞（RwLock 允许多读者）。
#[test]
fn multiple_read_locks_concurrent_do_not_block() {
    // Arrange
    let lock = Arc::new(RwLock::new(0u32));
    let lock_clone = Arc::clone(&lock);

    // Act — 主线程持读锁的同时，子线程也读
    let handle = thread::spawn(move || {
        let _g = read_or_recover(&lock_clone);
        // 若能执行到这里说明未死锁
        42
    });
    let _main_guard = read_or_recover(&lock);

    // Assert — 子线程应能完成（多读者不死锁）
    let result = handle.join().expect("多读者并发不应死锁或 panic");
    assert_eq!(result, 42, "子线程应在主线程持读锁时完成");
}

/// 连续两次 lock_or_recover 在中毒锁上都能恢复（不二次 panic）。
#[test]
fn lock_or_recover_recovers_twice_after_poison() {
    // Arrange — 制造中毒
    let m = Arc::new(Mutex::new(100i32));
    let m_clone = Arc::clone(&m);
    let _ = thread::spawn(move || {
        let _g = m_clone.lock().unwrap();
        panic!("故意中毒");
    })
    .join();

    // Act — 第一次恢复
    let g1 = lock_or_recover(&m);
    assert_eq!(*g1, 100, "第一次恢复应拿到值");
    drop(g1);

    // 第二次恢复（锁仍中毒，应再次降级成功）
    let g2 = lock_or_recover(&m);

    // Assert
    assert_eq!(*g2, 100, "第二次恢复应同样成功");
}

/// lock_err 返回的 PksError 应为 Internal 变体，且消息含上下文 ctx（精确类型断言）。
#[test]
fn lock_err_returns_internal_variant_with_context() {
    // Arrange — 制造中毒锁
    let m = Mutex::new(7u32);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = m.lock().unwrap();
        panic!("poison");
    }));

    // Act — 通过 map_err(lock_err(ctx)) 触发
    let pks_err = m
        .lock()
        .map_err(lock_err("边界测试锁"))
        .expect_err("中毒锁应产生 PksError");

    // Assert — 精确断言变体 + 消息含上下文
    assert!(
        matches!(pks_err, PksError::Internal(_)),
        "lock_err 应返回 PksError::Internal 变体，实际: {:?}",
        pks_err
    );
    let msg = pks_err.to_string();
    assert!(
        msg.contains("边界测试锁"),
        "错误消息应含 ctx 上下文 '边界测试锁'，实际: {}",
        msg
    );
    assert!(
        msg.contains("acquire"),
        "错误消息应含 'acquire' 动词（i18n 英文化后文案），实际: {}",
        msg
    );
}

/// lock_err 在未中毒锁上应不触发（map_err 返回 Ok，guard 可用）。
#[test]
fn lock_err_not_triggered_on_healthy_lock() {
    // Arrange
    let m = Mutex::new(99u32);

    // Act — map_err 仅在 Err 时调用 closure；健康锁走 Ok
    let guard = m.lock().map_err(lock_err("健康锁"));

    // Assert
    assert!(guard.is_ok(), "健康锁不应触发 lock_err");
    assert_eq!(*guard.unwrap(), 99, "应能访问受保护值");
}

/// lock_or_recover 对零大小类型 Mutex<()> 也应正常工作。
#[test]
fn lock_or_recover_unit_type_mutex() {
    // Arrange
    let m = Mutex::new(());

    // Act
    let _g = lock_or_recover(&m);

    // Assert — 不 panic 即通过（零大小类型边界）
    // 再次锁定验证 guard 已释放语义（drop 后可重新获取）
    drop(_g);
    let g2 = lock_or_recover(&m);
    assert_eq!(*g2, (), "零大小类型应保持值不变");
}

/// write_or_recover 中毒后应能写入新值（降级写入路径）。
#[test]
fn write_or_recover_after_poison_allows_mutation() {
    // Arrange
    let lock = Arc::new(RwLock::new(1u32));
    let lock_clone = Arc::clone(&lock);
    let _ = thread::spawn(move || {
        let _g = lock_clone.write().unwrap();
        panic!("写锁中毒");
    })
    .join();

    // Act — 中毒后降级获取写锁并修改
    {
        let mut g = write_or_recover(&lock);
        *g = 999;
    }

    // Assert — 修改应生效
    let g = read_or_recover(&lock);
    assert_eq!(*g, 999, "中毒后 write_or_recover 应能写入新值");
}

// ============================================================================
// ttl_bridge.rs — 负数 key 与极值边界
// ============================================================================

/// register_ttl 对负数 key（i64）应正常注册（key 类型为 i64）。
#[test]
fn register_ttl_negative_key_works() {
    // Arrange — 唯一 table 避免全局状态污染
    let table = format!("aux_neg_{}_{}", std::process::id(), "neg1");
    let key: i64 = -42;

    // Act
    register_ttl(&table, key, 3600);

    // Assert
    assert!(has_ttl(&table, key), "负数 key 应能正常注册并查询");
    assert!(!is_expired(&table, key), "刚注册的负数 key 不应过期");
}

/// register_ttl 对 i64::MIN 极值 key 应正常工作（不溢出、不 panic）。
#[test]
fn register_ttl_i64_min_key_works() {
    // Arrange
    let table = format!("aux_min_{}", std::process::id());
    let key = i64::MIN;

    // Act
    register_ttl(&table, key, 3600);

    // Assert — 极值 key 不 panic
    assert!(has_ttl(&table, key), "i64::MIN key 应可注册");
    assert!(!is_expired(&table, key), "极值 key 未过期");
}

/// register_ttl 对 i64::MAX 极值 key 应正常工作。
#[test]
fn register_ttl_i64_max_key_works() {
    // Arrange
    let table = format!("aux_max_{}", std::process::id());
    let key = i64::MAX;

    // Act
    register_ttl(&table, key, 100);

    // Assert
    assert!(has_ttl(&table, key), "i64::MAX key 应可注册");
}

/// TTL ttl_secs=1（最小正 TTL）注册后未过期，has_ttl 为 true。
#[test]
fn register_ttl_min_positive_secs_not_immediately_expired() {
    // Arrange
    let table = format!("aux_minsec_{}", std::process::id());
    let key = 31415;

    // Act
    register_ttl(&table, key, 1);

    // Assert — 立即检查，1s TTL 未到期
    assert!(!is_expired(&table, key), "1s TTL 注册后不应立即过期");
    assert!(has_ttl(&table, key));
}
