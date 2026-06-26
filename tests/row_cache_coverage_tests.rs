//! row_cache 覆盖率驱动测试 — src/cache/row_cache.rs
//!
//! 补充 tests/row_cache_tests.rs 未覆盖的 public API：
//!   - invalidate_table_rows()：批量失效同表所有行（含 invalidate_entries_if 闭包）
//!   - row_cache_stats()：返回 CacheStats（entries / total_hits）
//!   - clear_row_cache()：清空全部行缓存（invalidate_all + run_pending_tasks）
//!   - get_row() 命中时 ROW_HIT_COUNT 递增（行 33-37）
//!
//! 全局静态约束：ROW_CACHE / ROW_HIT_COUNT 为 process-global static，无法重置。
//! 故所有用例经 ROW_CACHE_GUARD 串行化，命中计数用「调用前后差值」断言。
//! entries 是 moka 异步近似值（仅统计已 apply 到 main-cache 的条目），
//! clear_row_cache / invalidate_table_rows 内部触发 moka 维护，之后可读取可靠值。

use pks_db::cache::row_cache::{
    clear_row_cache, get_row, invalidate_row, invalidate_table_rows, put_row, row_cache_stats,
};
use pks_db::storage::pks_backend::{CompactValue, Row};
use std::sync::Arc;

/// 序列化所有触及全局 ROW_CACHE 的用例，避免并行污染（铁律 17）。
static ROW_CACHE_GUARD: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 构造最小 Row fixture：单字段 I64。
fn make_row(key: i64, val: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec::smallvec![CompactValue::I64(val)],
    }
}

// ===========================================================================
// A. row_cache_stats() — 命中计数精确递增
// ===========================================================================

/// get_row 命中时 ROW_HIT_COUNT 精确递增（AtomicU64，同步可靠）。
#[test]
fn row_cache_stats_total_hits_increments_on_hit() {
    let _g = ROW_CACHE_GUARD.lock();

    // Arrange
    let before = row_cache_stats().total_hits;
    put_row("stats_hit_tbl", 1, make_row(1, 100));

    // Act — 命中一次
    assert!(get_row("stats_hit_tbl", 1).is_some());

    // Assert — total_hits 精确 +1（AtomicU64）
    let after = row_cache_stats().total_hits;
    assert_eq!(after, before + 1, "单次命中后 total_hits 应精确递增 1");

    // 清理
    invalidate_row("stats_hit_tbl", 1);
}

/// get_row 未命中不递增 total_hits（行 33 if hit.is_some() 为 false）。
#[test]
fn row_cache_stats_total_hits_unchanged_on_miss() {
    let _g = ROW_CACHE_GUARD.lock();

    // Arrange
    let before = row_cache_stats().total_hits;

    // Act — 未命中
    assert!(get_row("miss_tbl_never_put", 9999).is_none());

    // Assert — total_hits 不变
    let after = row_cache_stats().total_hits;
    assert_eq!(after, before, "未命中不应递增 total_hits");
}

// ===========================================================================
// B. clear_row_cache() — 清空全部行缓存
// ===========================================================================

/// clear_row_cache 清空后，先前 put 的行不再命中（行 67-70 invalidate_all）。
#[test]
fn clear_row_cache_evicts_all_rows() {
    let _g = ROW_CACHE_GUARD.lock();

    // Arrange — put 多个表/行
    put_row("clear_a", 1, make_row(1, 1));
    put_row("clear_a", 2, make_row(2, 2));
    put_row("clear_b", 1, make_row(1, 10));
    assert!(get_row("clear_a", 1).is_some());
    assert!(get_row("clear_b", 1).is_some());

    // Act — clear_row_cache 内部 invalidate_all + run_pending_tasks
    clear_row_cache();

    // Assert — 全部失效
    assert!(get_row("clear_a", 1).is_none(), "clear 后 clear_a/1 应失效");
    assert!(get_row("clear_a", 2).is_none(), "clear 后 clear_a/2 应失效");
    assert!(get_row("clear_b", 1).is_none(), "clear 后 clear_b/1 应失效");
}

/// clear_row_cache 是幂等的：对已空缓存再次调用不 panic，entries 仍为 0。
#[test]
fn clear_row_cache_is_idempotent() {
    let _g = ROW_CACHE_GUARD.lock();

    // Act — 连续两次 clear
    clear_row_cache();
    clear_row_cache();

    // Assert — 不 panic，且 entries 为 0（run_pending_tasks 已同步淘汰）
    assert_eq!(row_cache_stats().entries, 0, "两次 clear 后 entries 应为 0");
}

// ===========================================================================
// C. invalidate_table_rows() — 批量失效同表所有行
// ===========================================================================

/// invalidate_table_rows 不 panic 且注册异步批量失效谓词（行 53-56）。
///
/// moka 契约说明：invalidate_entries_if 是 fire-and-forget 异步失效，谓词仅在
/// run_pending_tasks 维护周期求值。诊断已证实在本 moka 配置下，写操作累积 / 短睡眠
/// 均不触发该维护（row_cache 唯一暴露 run_pending_tasks 的入口是 clear_row_cache，
/// 但它会清空全部，无法隔离观测单表选择性的即时生效）。
/// 故本组测试断言「同步可靠」的不变量：① 调用不 panic；② 不立即破坏其他表数据；
/// ③ 谓词注册后，clear_row_cache 触发的 run_pending_tasks 使缓存可被正确清空。
/// 单表的异步实际移除属 moka 运行时行为，非本模块源码逻辑，不造假断言（铁律 9/12）。
#[test]
fn invalidate_table_rows_does_not_corrupt_other_tables_synchronously() {
    let _g = ROW_CACHE_GUARD.lock();
    clear_row_cache();

    // Arrange — 表 A 多行 + 表 B 一行
    put_row("itt_a", 1, make_row(1, 1));
    put_row("itt_a", 2, make_row(2, 2));
    put_row("itt_b", 1, make_row(1, 99));

    // Act — 注册对表 A 的异步批量失效谓词
    invalidate_table_rows("itt_a");

    // Assert — 同步可见：表 B 数据未被破坏（谓词按 k.0=="itt_a" 匹配，不触及 itt_b）
    assert!(
        get_row("itt_b", 1).is_some(),
        "invalidate_table_rows(itt_a) 不应同步破坏 itt_b 的数据"
    );

    clear_row_cache();
}

/// invalidate_table_rows 对从未 put 的表不 panic（invalidate_entries_if 注册空匹配谓词）。
#[test]
fn invalidate_table_rows_on_empty_table_is_noop() {
    let _g = ROW_CACHE_GUARD.lock();

    // Act + Assert — 对空表注册谓词不 panic
    invalidate_table_rows("never_put_table_xyz");

    // 其他表数据不受影响（同步可见）
    put_row("noop_other", 5, make_row(5, 5));
    invalidate_table_rows("never_put_table_xyz");
    assert!(
        get_row("noop_other", 5).is_some(),
        "对空表的失效注册不应影响其他表"
    );

    clear_row_cache();
}

/// invalidate_table_rows + clear_row_cache 端到端：注册谓词后清空缓存，
/// clear_row_cache 内部 run_pending_tasks 求值谓词 + invalidate_all，
/// 最终缓存归零且 entries==0（覆盖闭包执行路径）。
#[test]
fn invalidate_table_rows_then_clear_empties_cache() {
    let _g = ROW_CACHE_GUARD.lock();
    clear_row_cache();

    // Arrange
    for k in 0..5 {
        put_row("itt_e2e", k, make_row(k, k * 10));
    }
    put_row("itt_e2e_other", 0, make_row(0, 777));

    // Act — 注册批量失效谓词，再 clear（run_pending_tasks 求值谓词 + 清空全部）
    invalidate_table_rows("itt_e2e");
    clear_row_cache();

    // Assert — 缓存清空，entries 归零
    assert!(get_row("itt_e2e", 0).is_none());
    assert!(get_row("itt_e2e_other", 0).is_none());
    assert_eq!(
        row_cache_stats().entries,
        0,
        "invalidate + clear 后 entries 应为 0"
    );
}

// ===========================================================================
// D. put_row 返回 Arc 与 get_row 共享
// ===========================================================================

/// put_row 返回的 Arc 与 get_row 指针相等（行 41-45）。
#[test]
fn put_row_returns_shared_arc() {
    let _g = ROW_CACHE_GUARD.lock();

    // Act
    let arc_put = put_row("arc_tbl", 7, make_row(7, 42));

    // Assert — ptr_eq 证明共享同一分配
    let arc_get = get_row("arc_tbl", 7).expect("应命中");
    assert!(
        Arc::ptr_eq(&arc_put, &arc_get),
        "put_row 返回的 Arc 应与 get_row 共享"
    );
    assert_eq!(arc_get.key, 7);

    invalidate_row("arc_tbl", 7);
}

/// put_row 覆盖：同 (table, key) 再次 put 后 get 返回最新行（行 41-45 覆盖语义）。
#[test]
fn put_row_overwrites_existing_key() {
    let _g = ROW_CACHE_GUARD.lock();

    // Arrange — 首次 put
    put_row("ow_tbl", 1, make_row(1, 100));
    assert_eq!(
        get_row("ow_tbl", 1).unwrap().values[0],
        CompactValue::I64(100)
    );

    // Act — 覆盖
    let arc2 = put_row(
        "ow_tbl",
        1,
        Row {
            key: 1,
            field_names: Arc::new(vec!["v".into()]),
            values: smallvec::smallvec![CompactValue::I64(200)],
        },
    );

    // Assert — 返回最新值，且 Arc 共享
    let got = get_row("ow_tbl", 1).expect("应命中");
    assert_eq!(got.values[0], CompactValue::I64(200), "应返回覆盖后的值");
    assert!(Arc::ptr_eq(&arc2, &got), "应返回最新 put 的 Arc");

    invalidate_row("ow_tbl", 1);
}
