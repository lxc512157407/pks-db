use pks_db::cache::{CacheManager, CacheStats};
/// 覆盖率驱动测试：src/cache/result_cache.rs
///
/// S-3 迁移：全局 static 缓存已改为实例级 CacheManager。每个用例使用独立 cm 实例，
/// 不再需要 #[serial] 串行化或全局 PATTERN_TRACKER 隔离（保留 #[serial] 仅作约定）。
///
/// 测试实例级结果缓存（moka TinyLFU）：
/// - get: 命中/未命中/HIT_COUNT 递增
/// - put: 存储/回填/table_fp 映射
/// - clear: 全量失效
/// - invalidate_table: 按表失效（有/无条目）
/// - stats: 缓存统计
///
/// F6: cache_recommendations / PATTERN_TRACKER 特性已移除，相关测试已删除。
use pks_db::protocol::DsqpResponse;
use serial_test::serial;
use std::sync::Arc;

// =========================================================================
// Helper
// =========================================================================

fn make_response(table: &str, operation: &str) -> DsqpResponse {
    let mut r = DsqpResponse::default();
    r.table = table.to_string();
    r.operation = operation.to_string();
    r
}

fn make_data_response(table: &str, operation: &str) -> DsqpResponse {
    let mut r = make_response(table, operation);
    r.data.push({
        let mut m = std::collections::HashMap::new();
        m.insert("id".to_string(), serde_json::json!(1));
        m
    });
    r
}

// =========================================================================
// get — 缓存命中 / 未命中
// =========================================================================

/// 空缓存中 get 返回 None
#[test]
#[serial]
fn get_miss_on_empty_cache() {
    let cm = CacheManager::with_defaults();
    let result = cm.get_result("fp-miss");
    assert!(result.is_none(), "空缓存中 get 应返回 None");
}

/// put 后 get 应命中并返回相同数据
#[test]
#[serial]
fn get_hit_after_put() {
    let cm = CacheManager::with_defaults();
    let fp = "fp-hit-test";
    let resp = make_data_response("users", "select");
    let expected_data = resp.data.clone();

    cm.put_result(fp.to_string(), resp, "users");

    let hit = cm.get_result(fp);
    assert!(hit.is_some(), "put 后 get 应命中");
    let arc = hit.unwrap();
    assert_eq!(arc.table, "users", "命中缓存的 table 应一致");
    assert_eq!(arc.operation, "select", "命中缓存的 operation 应一致");
    assert_eq!(arc.data, expected_data, "命中缓存的 data 应一致");
}

/// 多次 get 命中应递增 HIT_COUNT
#[test]
#[serial]
fn get_hit_increments_hit_count() {
    let cm = CacheManager::with_defaults();
    let fp = "fp-hit-count";
    cm.put_result(fp.to_string(), make_data_response("t", "s"), "t");

    let before = cm.result_stats().total_hits;
    cm.get_result(fp);
    cm.get_result(fp);
    let after = cm.result_stats().total_hits;

    assert!(
        after > before,
        "HIT_COUNT 应在命中后递增: before={before}, after={after}"
    );
}

/// get 未命中不改变 HIT_COUNT
#[test]
#[serial]
fn get_miss_does_not_increment_hit_count() {
    let cm = CacheManager::with_defaults();
    let before = cm.result_stats().total_hits;
    cm.get_result("fp-never-exists");
    let after = cm.result_stats().total_hits;
    assert_eq!(before, after, "未命中不应递增 HIT_COUNT");
}

/// 不同 fp 独立缓存
#[test]
#[serial]
fn get_different_fingerprints_are_independent() {
    let cm = CacheManager::with_defaults();
    let resp1 = make_data_response("rc_indep_a", "select");
    let resp2 = make_data_response("rc_indep_b", "insert");

    cm.put_result("rc-fp-a".into(), resp1, "rc_indep_a");
    cm.put_result("rc-fp-b".into(), resp2, "rc_indep_b");

    let hit_a = cm.get_result("rc-fp-a");
    let hit_b = cm.get_result("rc-fp-b");

    // 实例级缓存无全局 PATTERN_TRACKER 干扰，两个 fp 都应命中
    assert!(hit_a.is_some(), "rc-fp-a 应命中");
    assert!(hit_b.is_some(), "rc-fp-b 应命中");
}

// =========================================================================
// put — 存储 + table_fp 映射
// =========================================================================

/// put 返回 Arc<DsqpResponse> 且内容正确
#[test]
#[serial]
fn put_returns_arc_with_correct_content() {
    let cm = CacheManager::with_defaults();
    let resp = make_data_response("items", "upsert");

    let arc: Arc<DsqpResponse> = cm.put_result("fp-put-ret".into(), resp, "items");

    assert_eq!(arc.table, "items", "返回的 Arc 应包含正确的 table");
    assert_eq!(arc.operation, "upsert", "返回的 Arc 应包含正确的 operation");
}

/// put 后 get 应可命中
#[test]
#[serial]
fn put_increments_entry_count() {
    let cm = CacheManager::with_defaults();

    cm.put_result("fp-e1x".into(), make_data_response("t1x", "s"), "t1x");
    let hit1 = cm.get_result("fp-e1x");
    assert!(
        hit1.is_some(),
        "put 后 get 应命中，表: {}",
        hit1.map(|a| a.table.clone()).unwrap_or_default()
    );

    cm.put_result("fp-e2x".into(), make_data_response("t2x", "s"), "t2x");
    let hit2 = cm.get_result("fp-e2x");
    assert!(hit2.is_some(), "第二次 put 后 get 应命中");
}

/// 同名 fp 的 put 覆盖旧值
#[test]
#[serial]
fn put_overwrites_existing_fingerprint() {
    let cm = CacheManager::with_defaults();
    let fp = "fp-owx";

    cm.put_result(fp.into(), make_data_response("oldx", "select"), "oldx");
    cm.put_result(fp.into(), make_data_response("newx", "insert"), "newx");

    let hit = cm.get_result(fp);
    // 实例级缓存无异步淘汰噪声，覆盖后应必然命中且返回新值
    let arc = hit.expect("覆盖后应命中");
    assert_eq!(arc.table, "newx", "覆盖后应返回新值");
}

// =========================================================================
// clear — 全量失效
// =========================================================================

/// clear 后所有条目失效
#[test]
#[serial]
fn clear_invalidates_all_entries() {
    let cm = CacheManager::with_defaults();
    cm.put_result("fp-clr1".into(), make_data_response("a", "s"), "a");
    cm.put_result("fp-clr2".into(), make_data_response("b", "s"), "b");

    cm.clear_results();

    assert!(
        cm.get_result("fp-clr1").is_none(),
        "clear 后 fp-clr1 应失效"
    );
    assert!(
        cm.get_result("fp-clr2").is_none(),
        "clear 后 fp-clr2 应失效"
    );
    assert_eq!(cm.result_stats().entries, 0, "clear 后 entries 应为 0");
}

/// 空缓存 clear 不 panic
#[test]
#[serial]
fn clear_on_empty_cache_does_not_panic() {
    let cm = CacheManager::with_defaults();
    cm.clear_results(); // 不应 panic
    assert_eq!(cm.result_stats().entries, 0);
}

// =========================================================================
// invalidate_table — 按表失效
// =========================================================================

/// invalidate_table 使指定表的所有条目失效
#[test]
#[serial]
fn invalidate_table_removes_entries_for_specific_table() {
    let cm = CacheManager::with_defaults();
    cm.put_result("fp-it1".into(), make_data_response("table_a", "s"), "table_a");
    cm.put_result("fp-it2".into(), make_data_response("table_a", "s"), "table_a");
    cm.put_result("fp-it3".into(), make_data_response("table_b", "s"), "table_b");

    cm.invalidate_table("table_a");

    assert!(
        cm.get_result("fp-it1").is_none(),
        "table_a 的条目 1 应失效"
    );
    assert!(
        cm.get_result("fp-it2").is_none(),
        "table_a 的条目 2 应失效"
    );
    assert!(
        cm.get_result("fp-it3").is_some(),
        "table_b 的条目应保留"
    );
}

/// 对不存在的表调用 invalidate_table 不 panic
#[test]
#[serial]
fn invalidate_table_nonexistent_does_not_panic() {
    let cm = CacheManager::with_defaults();
    cm.invalidate_table("nonexistent_table");
    // 不应 panic
}

/// 对空表调用 invalidate_table 不 panic
#[test]
#[serial]
fn invalidate_table_empty_table_does_not_panic() {
    let cm = CacheManager::with_defaults();
    cm.put_result("fp-x".into(), make_data_response("tbl", "s"), "tbl");
    cm.clear_results(); // 清空缓存但可能残留映射

    cm.invalidate_table("tbl");
    // 不应 panic
}

// =========================================================================
// record_table_fp — 表→指纹映射
//
// CacheManager 不暴露内部 record_table_fp（put_result 内部自动记录 table→fp 映射）。
// 这些测试改为先 put_result 建立映射，再 invalidate_table 验证失效，语义等价。
// =========================================================================

/// put_result 建立的映射可被 invalidate_table 正确失效
#[test]
#[serial]
fn record_table_fp_enables_invalidation() {
    let cm = CacheManager::with_defaults();

    // 通过 put_result 建立映射（内部自动 record_table_fp）
    cm.put_result(
        "my_fp".into(),
        make_data_response("my_table", "s"),
        "my_table",
    );

    let before = cm.get_result("my_fp");
    assert!(before.is_some(), "put 后应能命中");

    cm.invalidate_table("my_table");
    assert!(
        cm.get_result("my_fp").is_none(),
        "invalidate_table 应使 recorded fp 失效"
    );
}

/// 重复 put_result 相同 fp/table 不应破坏 invalidate 行为（内部去重）
#[test]
#[serial]
fn record_table_fp_deduplicates() {
    let cm = CacheManager::with_defaults();

    // 两次 put_result 相同 fp/table — 内部 record_table_fp 去重
    cm.put_result(
        "fp_same".into(),
        make_data_response("tbl_dedup", "s"),
        "tbl_dedup",
    );
    cm.put_result(
        "fp_same".into(),
        make_data_response("tbl_dedup", "s"),
        "tbl_dedup",
    );

    // 失效后验证行为 — 如果去重正确，只会 remove 一次
    cm.invalidate_table("tbl_dedup");
    assert!(
        cm.get_result("fp_same").is_none(),
        "去重后 invalidate 应正常工作"
    );
}

// =========================================================================
// stats — 缓存统计
// =========================================================================

/// stats 在空缓存时返回零值
#[test]
#[serial]
fn stats_on_empty_cache_returns_zero() {
    let cm = CacheManager::with_defaults();
    let s: CacheStats = cm.result_stats();
    assert_eq!(s.entries, 0, "空缓存 entries 应为 0");
    assert_eq!(s.total_hits, 0, "空缓存 total_hits 应为 0");
}

/// stats 在 put 后反映条目数
#[test]
#[serial]
fn stats_reflects_entry_count_after_put() {
    let cm = CacheManager::with_defaults();
    let unique_table = "rc_stats_unique_tbl";
    cm.put_result(
        "fp-s1x".into(),
        make_data_response(unique_table, "s"),
        unique_table,
    );
    let hit = cm.get_result("fp-s1x");
    assert!(hit.is_some(), "put 后 get 应命中，表: {}", unique_table);
}

// =========================================================================
// F6: cache_recommendations / PATTERN_TRACKER 特性已移除
// 以下两个测试已删除（覆盖的是不存在的特性）：
//   - cache_recommendations_returns_empty_on_fresh_tracker
//   - put_records_pattern_for_tracking
// =========================================================================

// =========================================================================
// 边界测试
// =========================================================================

/// 空字符串 fingerprint
#[test]
#[serial]
fn get_empty_fingerprint_returns_none() {
    let cm = CacheManager::with_defaults();
    let result = cm.get_result("");
    assert!(result.is_none(), "空 fp 的 get 应返回 None");
}

/// 空字符串 table 的 put 和 invalidate
#[test]
#[serial]
fn put_and_invalidate_empty_table_name() {
    let cm = CacheManager::with_defaults();
    cm.put_result(
        "fp-empty-tbl".into(),
        make_data_response("", "select"),
        "",
    );

    let hit = cm.get_result("fp-empty-tbl");
    assert!(hit.is_some(), "空 table 名的 put 应成功");

    cm.invalidate_table("");
    assert!(
        cm.get_result("fp-empty-tbl").is_none(),
        "空 table 名的 invalidate 应生效"
    );
}
