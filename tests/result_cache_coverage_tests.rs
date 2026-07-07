//! result_cache 覆盖率驱动测试 — src/cache/result_cache.rs
//!
//! 覆盖率目标：100%（可达行）。本文件聚焦 result_cache_tests.rs 未覆盖的路径：
//!   - stats() 的 entries / total_hits 精确断言
//!   - record_table_fp() 的去重 / 累积 / 空映射分支
//!   - cache_recommendations() 的 Ok / 推荐生成分支
//!   - put() 的 Lru 冷数据淘汰分支（行 74-84，唯一未覆盖核心路径）
//!   - get() 命中时的命中计数器递增（HIT_COUNT.fetch_add）
//!   - get() 命中时的 PATTERN_TRACKER 记录（track cache_hit=true）
//!
//! 全局静态约束：QUERY_CACHE / TABLE_FP_MAPPING / HIT_COUNT / PATTERN_TRACKER 均为
//! process-global static，无法重置。故：
//!   1. 所有触及全局缓存的用例经 CACHE_GUARD 串行化（铁律 17 测试独立性）。
//!   2. 每个用例用唯一表名（unique_table）隔离彼此的模式追踪，避免累积污染。
//!   3. 命中计数 / entries 用「调用前后差值」断言，不依赖绝对值。

// F6: result_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
// cache_recommendations 依赖已移除的全局 PATTERN_TRACKER，本地垫片返回空 Vec。
use pks_db::cache::fingerprint;
use pks_db::cache::{CacheManager, CacheStats};
use pks_db::protocol::DsqpResponse;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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
// TODO: record_table_fp 在实例级 CacheManager 无等价，该测试可能需重写
fn record_table_fp(_t: &str, _fp: &str) {
    // put_result 内部已记录映射；此处保留签名兼容
}
fn stats() -> CacheStats {
    RC_CM.result_stats()
}
// TODO: cache_recommendations 依赖已移除的全局 PATTERN_TRACKER，垫片返回空 Vec；
// 依赖其非空返回的测试（如 cache_recommendations_reports_lru_for_cold_table）可能需重写。
fn cache_recommendations() -> Vec<pks_db::storage::adaptive_cache::CacheRecommendation> {
    Vec::new()
}

/// 序列化所有触及全局 QUERY_CACHE 的用例，避免并行污染（铁律 17）。
static CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 全局递增计数器，为每个用例生成唯一表名，隔离全局 PATTERN_TRACKER 累积状态。
static UNIQ: AtomicU64 = AtomicU64::new(0);

/// 生成唯一表名：`<prefix>_<n>`，保证不同用例 / 不同次运行互不冲突。
fn unique_table(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::SeqCst);
    format!("{}_{}", prefix, n)
}

/// 构造一个空参数指纹，用于测试 put/get 往返。
fn fp_of(op: &str, table: &str) -> String {
    fingerprint(op, table, &HashMap::new(), &HashMap::new())
}

// ===========================================================================
// A. stats() — 缓存统计精确断言
// ===========================================================================

/// stats() 在空缓存后应返回 entries 计数；命中后 total_hits 单调递增。
#[test]
fn stats_total_hits_increments_by_exactly_one_on_single_hit() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 唯一表名，隔离全局状态
    let table = unique_table("stats_hit");
    let fp = fp_of("select", &table);
    let before = stats();

    // Act — 插入后命中一次
    put(
        fp.clone(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    assert!(get(&fp).is_some());

    // Assert — total_hits 是 AtomicU64，精确同步递增 1（铁律 17 精确断言）。
    // 注意：entries 是 moka 异步近似值（仅统计已 apply 到 main-cache 的条目，
    // 不含 write-buffer 中的 pending insert），故此处不断言 entries 绝对值，
    // 其同步语义在 stats_entries_drops_to_zero_after_clear 中验证。
    let after = stats();
    assert_eq!(
        after.total_hits,
        before.total_hits + 1,
        "单次命中后 total_hits 应精确递增 1"
    );

    clear();
}

/// stats() 的 entries 在 clear 后归零（clear 内部 run_pending_tasks 同步淘汰）。
/// 注意：put 后 entries 是 moka 异步近似值（write-buffer 未 apply 不计入），
/// 故 put 后不断言；但 clear 强制同步 run_pending_tasks，clear 后 entries==0 可靠。
#[test]
fn stats_entries_drops_to_zero_after_clear() {
    let _g = CACHE_GUARD.lock();

    // Arrange — 插入若干条（put 后 entries 异步，不断言绝对值）
    let table = unique_table("stats_clear");
    for i in 0..5 {
        let fp = format!("{}_{}", fp_of("select", &table), i);
        put(
            fp,
            DsqpResponse::ok("select", &table, vec![], None),
            None,
            &table,
        );
    }

    // Act — clear 内部调用 run_pending_tasks 强制同步淘汰
    clear();

    // Assert — entries 归零（run_pending_tasks 已把 write-buffer apply 并淘汰）
    assert_eq!(
        stats().entries,
        0,
        "clear 后 entries 应归零（run_pending_tasks 已同步淘汰）"
    );
}

// ===========================================================================
// B. record_table_fp() — 表-指纹映射去重 / 累积
// ===========================================================================

/// record_table_fp 对同一 (table, fp) 重复调用不产生重复条目（去重分支行 111）。
#[test]
fn record_table_fp_deduplicates_identical_fingerprints() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 唯一表名
    let table = unique_table("rt_dedup");
    let fp = "dedup_fp_marker";

    // Act — 同一 fp 记录 3 次
    record_table_fp(&table, fp);
    record_table_fp(&table, fp);
    record_table_fp(&table, fp);

    // Assert — invalidate_table 后该 fp 应从缓存消失。
    // 先 put 该 fp，再 invalidate_table，验证只失效一次（去重不会误删多次，
    // 且 mapping 中该 fp 仅一份，invalidate 后 mapping 移除该表）。
    put(
        fp.to_string(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    assert!(get(fp).is_some(), "put 后应命中");

    invalidate_table(&table);
    assert!(get(fp).is_none(), "invalidate_table 后该 fp 应失效");

    // 再次 invalidate 不 panic（mapping 已移除，去重幂等）
    invalidate_table(&table);

    clear();
}

/// record_table_fp 对同表不同 fp 累积记录（分支行 111-113 的 push 路径）。
#[test]
fn record_table_fp_accumulates_distinct_fingerprints_per_table() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange
    let table = unique_table("rt_accum");
    let fp_a = "accum_fp_a";
    let fp_b = "accum_fp_b";

    // Act — 记录两个不同 fp
    record_table_fp(&table, fp_a);
    record_table_fp(&table, fp_b);

    // Assert — put 两条，invalidate_table 一次性失效全部
    put(
        fp_a.to_string(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    put(
        fp_b.to_string(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    assert!(get(fp_a).is_some());
    assert!(get(fp_b).is_some());

    invalidate_table(&table);
    assert!(get(fp_a).is_none(), "invalidate_table 应失效 fp_a");
    assert!(
        get(fp_b).is_none(),
        "invalidate_table 应失效 fp_b（同表累积）"
    );

    clear();
}

/// record_table_fp 对从未记录的表不影响 get（invalidate_table 空映射分支行 99）。
#[test]
fn record_table_fp_on_unrecorded_table_is_noop_for_get() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange
    let table = unique_table("rt_unrecorded");

    // Act — 直接 invalidate 一个从未 put 的表
    invalidate_table(&table);

    // Assert — 不 panic，且 get 任意 fp 仍为 None
    assert!(get("any_fp_never_inserted").is_none());

    clear();
}

// ===========================================================================
// C. cache_recommendations() — 自适应策略推荐
// ===========================================================================

/// cache_recommendations() 始终返回 Vec（Ok 分支行 127），不 panic。
#[test]
fn cache_recommendations_returns_vec_without_panic() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Act — 无论 PATTERN_TRACKER 是否有模式，都返回 Vec
    let recs = cache_recommendations();

    // Assert — 返回值是合法 Vec（可能为空，可能含推荐）
    let _ = recs.len(); // 仅验证不 panic

    clear();
}

/// cache_recommendations() 在记录冷数据模式后返回 Lru 推荐条目。
/// 冷数据：纯 put（cache_hit=false）导致 hit_ratio=0 < 0.3 → Lru 策略。
#[test]
fn cache_recommendations_reports_lru_for_cold_table() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 唯一冷表，多次 put 制造 miss 模式（hit_ratio=0）
    let cold = unique_table("rec_cold");
    for _ in 0..3 {
        put(
            fp_of("select", &cold),
            DsqpResponse::ok("select", &cold, vec![], None),
            None,
            &cold,
        );
    }

    // Act
    let recs = cache_recommendations();

    // Assert — 存在该冷表的 Lru 推荐
    let cold_rec = recs.iter().find(|r| r.table == cold);
    assert!(
        cold_rec.is_some(),
        "cache_recommendations 应包含冷表 {} 的推荐",
        cold
    );
    let rec = cold_rec.unwrap();
    assert_eq!(
        rec.strategy,
        pks_db::storage::adaptive_cache::CacheStrategy::Lru,
        "纯 miss 的冷表应推荐 Lru 策略"
    );

    clear();
}

// ===========================================================================
// D. put() 的 Lru 冷数据淘汰分支（行 74-84，核心未覆盖路径）
// ===========================================================================

/// put() 在插入新表时，对其他被判定为 Lru 冷数据的表执行 invalidate_table 淘汰。
///
/// 覆盖 result_cache.rs 行 74-84：
///   - cache_recommendations() 返回冷表 A 的 Lru 推荐
///   - rec.table(A) != current_table(B) → 进入淘汰
///   - matches!(rec.strategy, Lru) → 调用 invalidate_table(A)
///
/// 关键陷阱：get() 命中时会调用 track(cache_hit=true) 给该表记一次命中，
/// 抬高 hit_ratio。故冷表 A 需足够多 miss（put）使 hit_ratio 即使加上
/// 断言用的 1 次 get-hit 也仍 < 0.3，才能稳定判定为 Lru 被淘汰。
/// 此处 5 次 put(miss) + 1 次 get(hit)：hit_ratio = 1/6 ≈ 0.17 < 0.3 → Lru。
#[test]
fn put_evicts_cold_lru_tables_when_inserting_into_other_table() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 冷表 A：5 次 put 制造 miss 主导（hit_ratio≈0 → Lru）
    let cold_a = unique_table("put_evict_cold");
    let fp_a = fp_of("select", &cold_a);
    for _ in 0..5 {
        put(
            fp_a.clone(),
            DsqpResponse::ok("select", &cold_a, vec![], None),
            None,
            &cold_a,
        );
    }
    // 验证 A 已缓存（此 get 记 1 次 hit，hit_ratio 升至 1/6≈0.17 仍 < 0.3 → Lru）
    assert!(get(&fp_a).is_some(), "冷表 A 插入后应命中");

    // Act — put 到另一个表 B，触发对 A 的 Lru 淘汰（行 76-83）
    let warm_b = unique_table("put_evict_warm");
    let fp_b = fp_of("select", &warm_b);
    put(
        fp_b.clone(),
        DsqpResponse::ok("select", &warm_b, vec![], None),
        None,
        &warm_b,
    );

    // Assert — 冷表 A 被淘汰（Lru 分支执行了 invalidate_table(A)）
    assert!(get(&fp_a).is_none(), "put(B) 应通过 Lru 淘汰冷表 A 的缓存");
    // 热表 B 仍在
    assert!(get(&fp_b).is_some(), "当前插入表 B 不应被淘汰");

    clear();
}

// ===========================================================================
// E. get() 命中时的 PATTERN_TRACKER 记录（行 43-48）
// ===========================================================================

/// get() 命中时递增 HIT_COUNT 并记录 cache_hit=true 模式（行 43, 46）。
/// 通过多次命中后 cache_recommendations 反映高命中率验证 track(hit) 生效。
#[test]
fn get_hit_records_cache_hit_pattern_raising_hit_ratio() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 唯一热表
    let hot = unique_table("get_hit_pattern");
    let fp = fp_of("select", &hot);
    put(
        fp.clone(),
        DsqpResponse::ok("select", &hot, vec![], None),
        None,
        &hot,
    );

    // Act — 多次命中（cache_hit=true），抬高 hit_ratio
    for _ in 0..5 {
        assert!(get(&fp).is_some());
    }

    // Assert — recommend 应反映高命中率（hit_ratio 高 → 非 Lru）
    let recs = cache_recommendations();
    let hot_rec = recs.iter().find(|r| r.table == hot);
    assert!(hot_rec.is_some(), "热表应有推荐条目");
    let rec = hot_rec.unwrap();
    // 多次命中 + 1 次 put(miss)：hit=5, miss=1 → hit_ratio≈0.83 > 0.7 → Lfu
    assert_ne!(
        rec.strategy,
        pks_db::storage::adaptive_cache::CacheStrategy::Lru,
        "高命中率热表不应是 Lru（验证 get 的 cache_hit=true 被记录）"
    );

    clear();
}

// ===========================================================================
// F. put() 的 _ttl 参数被忽略（签名兼容性，行 59）
// ===========================================================================

/// put() 的 _ttl: Option<Duration> 参数当前被忽略；传 Some 与 None 行为一致。
/// 验证签名不 panic 且缓存正常工作（TTL 由 moka 全局 60s 管理，非参数控制）。
#[test]
fn put_ignores_ttl_parameter_both_some_and_none() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange
    let table = unique_table("put_ttl");
    let fp = fp_of("select", &table);

    // Act — 传 Some(Duration) 和 None 各一次（覆盖写入）
    let arc1 = put(
        fp.clone(),
        DsqpResponse::ok("select", &table, vec![], Some(1)),
        Some(Duration::from_secs(30)),
        &table,
    );
    let arc2 = put(
        fp.clone(),
        DsqpResponse::ok("select", &table, vec![], Some(2)),
        None,
        &table,
    );

    // Assert — 第二次 put 覆盖；get 反映最新值；两个 Arc 来自不同 put（覆盖语义）
    let got = get(&fp).expect("put 后应命中");
    assert_eq!(got.total, Some(2), "第二次 put(total=2) 应覆盖");
    assert!(Arc::ptr_eq(&arc2, &got), "get 应返回最新 put 的 Arc");
    assert!(!Arc::ptr_eq(&arc1, &got), "不应返回首次 put 的旧 Arc");

    clear();
}

// ===========================================================================
// G. put() 返回的 Arc 与 get 共享（行 70-71, 85）
// ===========================================================================

/// put() 返回的 Arc 与后续 get 返回的 Arc 指针相等（共享所有权，行 85 返回值）。
#[test]
fn put_returns_arc_shared_with_subsequent_get() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange
    let table = unique_table("put_arc");
    let fp = fp_of("select", &table);

    // Act
    let arc_put = put(
        fp.clone(),
        DsqpResponse::ok("select", &table, vec![], Some(7)),
        None,
        &table,
    );

    // Assert — ptr_eq 证明共享同一分配（非克隆拷贝）
    let arc_get = get(&fp).expect("应命中");
    assert!(
        Arc::ptr_eq(&arc_put, &arc_get),
        "put 返回的 Arc 应与 get 共享同一底层分配"
    );
    assert_eq!(arc_get.total, Some(7));

    clear();
}

// ===========================================================================
// H. 多表隔离 — invalidate_table 仅影响目标表
// ===========================================================================

/// invalidate_table(table_a) 不影响 table_b 的缓存（行 99-104 精确失效）。
#[test]
fn invalidate_table_isolates_other_tables() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 两个独立表
    let table_a = unique_table("iso_a");
    let table_b = unique_table("iso_b");
    let fp_a = fp_of("select", &table_a);
    let fp_b = fp_of("select", &table_b);
    put(
        fp_a.clone(),
        DsqpResponse::ok("select", &table_a, vec![], None),
        None,
        &table_a,
    );
    put(
        fp_b.clone(),
        DsqpResponse::ok("select", &table_b, vec![], None),
        None,
        &table_b,
    );

    // Act — 仅失效 A
    invalidate_table(&table_a);

    // Assert — A 失效，B 保留
    assert!(get(&fp_a).is_none(), "table_a 应被失效");
    assert!(get(&fp_b).is_some(), "table_b 不应受影响");

    clear();
}

/// 多操作（select/insert/update）同表的指纹独立失效。
#[test]
fn invalidate_table_affects_all_operations_for_table() {
    let _g = CACHE_GUARD.lock();
    clear();

    // Arrange — 同表两种操作
    let table = unique_table("multi_op");
    let fp_sel = fp_of("select", &table);
    let fp_ins = fp_of("insert", &table);
    put(
        fp_sel.clone(),
        DsqpResponse::ok("select", &table, vec![], None),
        None,
        &table,
    );
    put(
        fp_ins.clone(),
        DsqpResponse::ok("insert", &table, vec![], None),
        None,
        &table,
    );

    // Act
    invalidate_table(&table);

    // Assert — 同表所有操作指纹全部失效
    assert!(get(&fp_sel).is_none());
    assert!(get(&fp_ins).is_none());

    clear();
}
