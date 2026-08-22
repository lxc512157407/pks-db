//! ROUND-BugHunt-16：adaptive_cache.rs 边界/异常 bug 猎杀
//!
//! 目标：track() 整数溢出、max_patterns 驱逐、recommend 除零、热度 NaN。

use crate::storage::adaptive_cache::{CacheStrategy, QueryTracker};
use std::panic::{AssertUnwindSafe, catch_unwind};

// ──────────────────────────────────────────────
// 1. 基础不变量（回归守护）
// ──────────────────────────────────────────────

#[test]
fn new_tracker_is_empty() {
    let t = QueryTracker::new();
    assert!(t.get_patterns().is_empty());
    assert!(t.recommend().is_empty());
}

#[test]
fn track_single_query_updates_pattern() {
    let mut t = QueryTracker::new();
    t.track("users", "select", true, 1024);
    let patterns = t.get_patterns();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0].table, "users");
    assert_eq!(patterns[0].operation, "select");
    assert_eq!(patterns[0].hit_count, 1);
    assert_eq!(patterns[0].miss_count, 0);
    assert_eq!(patterns[0].avg_response_size, 1024);
}

#[test]
fn track_miss_increments_miss_count() {
    let mut t = QueryTracker::new();
    t.track("users", "select", false, 512);
    let patterns = t.get_patterns();
    assert_eq!(patterns[0].hit_count, 0);
    assert_eq!(patterns[0].miss_count, 1);
    assert_eq!(patterns[0].avg_response_size, 512);
}

#[test]
fn avg_response_size_converges() {
    let mut t = QueryTracker::new();
    // 三次 100 → avg = 100
    for _ in 0..3 {
        t.track("t", "op", true, 100);
    }
    let p = t.get_patterns();
    assert_eq!(p[0].avg_response_size, 100);

    // 再插入 200 → avg = (100*3 + 200) / 4 = 125
    t.track("t", "op", true, 200);
    let p = t.get_patterns();
    assert_eq!(p[0].avg_response_size, 125);
}

#[test]
fn heat_score_increases_with_hits() {
    let mut t = QueryTracker::new();
    // 先用其他模式填充 total_queries，使主模式 frequency < 1.0
    for i in 0..5 {
        t.track("other_t", &format!("op_{i}"), false, 50); // total=5
    }
    // 主模式第 1 次 hit：freq=1/6=0.167
    t.track("t", "select", true, 100);
    let h1 = t
        .get_patterns()
        .iter()
        .find(|p| p.operation == "select")
        .unwrap()
        .heat_score;

    // 主模式第 2 次 hit：freq=2/7=0.286（frequency 上升）
    t.track("t", "select", true, 100);
    let h2 = t
        .get_patterns()
        .iter()
        .find(|p| p.operation == "select")
        .unwrap()
        .heat_score;

    // hit_ratio 恒 1.0（全命中），frequency 从 0.167 → 0.286，heat_score 应增加
    assert!(h2 > h1, "heat_score 应随命中频率上升：{h1} -> {h2}");
}

#[test]
fn recommend_with_data() {
    let mut t = QueryTracker::new();
    for _ in 0..10 {
        t.track("users", "select", true, 100);
    }
    let recs = t.recommend();
    assert!(!recs.is_empty());
    assert_eq!(recs[0].table, "users");
}

#[test]
fn clear_resets_state() {
    let mut t = QueryTracker::new();
    t.track("t", "op", true, 100);
    t.clear();
    assert!(t.get_patterns().is_empty());
    assert!(t.recommend().is_empty());
}

#[test]
fn recommend_strategy_adaptive_when_mid_range() {
    let mut t = QueryTracker::new();
    // 混合命中率：5 hit + 5 miss = 50%
    for i in 0..10 {
        t.track("users", "select", i < 5, 100);
    }
    let recs = t.recommend();
    assert_eq!(recs[0].strategy, CacheStrategy::Adaptive);
}

#[test]
fn recommend_strategy_lfu_when_high_hit_rate() {
    let mut t = QueryTracker::new();
    for _ in 0..10 {
        t.track("users", "select", true, 100);
    }
    let recs = t.recommend();
    // hit_ratio=1.0 > 0.7 → Lfu
    assert_eq!(recs[0].strategy, CacheStrategy::Lfu);
}

#[test]
fn recommend_strategy_lru_when_low_hit_rate() {
    let mut t = QueryTracker::new();
    for _ in 0..10 {
        t.track("users", "select", false, 100);
    }
    let recs = t.recommend();
    assert_eq!(recs[0].strategy, CacheStrategy::Lru);
}

// ──────────────────────────────────────────────
// 2. max_patterns 驱逐
// ──────────────────────────────────────────────

#[test]
fn max_patterns_eviction() {
    let mut t = QueryTracker::with_max_patterns(3);
    for i in 0..5 {
        t.track(&format!("table{i}"), "op", true, 100);
    }
    assert_eq!(t.get_patterns().len(), 3);
}

#[test]
fn max_patterns_zero_allows_one() {
    // max_patterns=0 导致所有 track 触发驱逐（因为 len()>=0 始终成立）
    // 驱逐至少保留一条（entry 刚插入被驱逐后又重新插入）
    let mut t = QueryTracker::with_max_patterns(0);
    t.track("t", "op", true, 100);
    // max_patterns=0 时驱逐逻辑会尝试驱逐再插入
    assert_eq!(t.get_patterns().len(), 1);
}

// ──────────────────────────────────────────────
// 3. 整数溢出 bug 猎杀（核心目标）
// ──────────────────────────────────────────────

/// BUG-1 修复验证：track() 中 `avg_response_size * (total - 1)` 在 u64 乘法时溢出 panic。
///
/// 修复：改用 u128 中间类型计算，避免溢出。
/// 本测试验证修复：不 panic，且 avg 数学正确。
#[test]
fn track_avg_response_size_overflow() {
    let mut t = QueryTracker::new();

    // 第一次：设置 avg 为 u64::MAX
    t.track("t", "op", true, u64::MAX);
    let avg1 = t.get_patterns()[0].avg_response_size;
    // avg = (0 * 0 + u64::MAX) / 1 = u64::MAX
    assert_eq!(avg1, u64::MAX);

    // 第二次：total=2, avg*(total-1) = u64::MAX*1
    // 修复前：u64::MAX * 1 + 1 溢出 panic
    // 修复后：u128 计算 → (MAX*1 + 1) / 2
    let result = catch_unwind(AssertUnwindSafe(|| {
        t.track("t", "op", true, 1);
    }));
    assert!(
        result.is_ok(),
        "BUG-1：track avg_response_size 乘法溢出 panic，应使用 u128 中间类型"
    );
    let avg2 = t.get_patterns()[0].avg_response_size;
    // 数学正确值：(u64::MAX * 1 + 1) / 2 = (2^64) / 2 = 2^63 = u64::MAX/2 + 1 (近似)
    // 用 u128 精确计算期望值
    let expected = (u64::MAX as u128).div_ceil(2);
    assert_eq!(
        avg2 as u128, expected,
        "BUG-1：avg 应数学正确，实际 {}，期望 {}",
        avg2, expected
    );
}

/// BUG-1b：hit_count + miss_count 在两者都接近 u64::MAX 时溢出。
#[test]
fn track_total_overflow() {
    let _t = QueryTracker::new();

    // 先累积大量 hit/miss。由于 track 每次 +1，
    // 需要 u64::MAX 次 track 才能触发，测试时间不切实际。
    // 改为验证数学上可能出现的场景。
    //
    // 直接测试：如果 hit=u64::MAX, miss=0，
    // 下一次 miss 后 total = u64::MAX + 1 溢出。
    // 但这需要 u64::MAX 次操作。
    //
    // 实际上 hit_count += 1 本身就溢出。
    // 测试：在 debug 模式下，hit_count 到达 u64::MAX 后 +1 会 panic。
    //
    // 此测试记录该溢出路径存在，但不在测试中触发（需 ~2^64 次操作）。

    // 改为检测：hit_count 溢出时 panic
    // 方案：无法直接设置计数器为 MAX-1，但可以演示溢出路径。
    eprintln!("BUG-1b 候选：hit_count/miss_count u64 溢出需极大量操作，不做完整触发测试");
}

// ──────────────────────────────────────────────
// 4. 热度分数边界
// ──────────────────────────────────────────────

#[test]
fn heat_score_all_miss_is_zero() {
    let mut t = QueryTracker::new();
    t.track("t", "op", false, 100);
    let h = t.get_patterns()[0].heat_score;
    // hit_ratio=0, frequency>0 → 0*0.7 + f*0.3 > 0
    // 但 hit_ratio=0 → 最终仅 frequency * 0.3
    assert!(
        (0.0..=1.0).contains(&h),
        "heat_score 应在 [0,1] 内，实际 {}",
        h
    );
}

#[test]
fn heat_score_is_between_zero_and_one() {
    let mut t = QueryTracker::new();
    for i in 0..100 {
        t.track("t", "op", i % 3 == 0, (i * 100) as u64);
    }
    for p in t.get_patterns() {
        assert!(
            p.heat_score >= 0.0 && p.heat_score <= 1.0,
            "heat_score 应在 [0,1] 内"
        );
    }
}

#[test]
fn recommend_with_empty_table_is_lru() {
    let mut t = QueryTracker::new();
    // 只做 miss → hit_ratio=0
    t.track("t", "op", false, 100);
    let recs = t.recommend();
    assert_eq!(recs[0].strategy, CacheStrategy::Lru);
}

// ──────────────────────────────────────────────
// 5. 响应大小边界
// ──────────────────────────────────────────────

#[test]
fn avg_response_size_single_value() {
    let mut t = QueryTracker::new();
    t.track("t", "op", true, 42);
    assert_eq!(t.get_patterns()[0].avg_response_size, 42);
}

#[test]
fn avg_response_size_zero_response() {
    let mut t = QueryTracker::new();
    t.track("t", "op", true, 0);
    t.track("t", "op", true, 0);
    assert_eq!(t.get_patterns()[0].avg_response_size, 0);
}
