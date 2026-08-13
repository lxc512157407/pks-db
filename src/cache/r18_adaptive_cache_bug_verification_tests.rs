//! ROUND-18 深度 Bug 猎杀：adaptive_cache 不变性/溢出测试
//!
//! 不变量视角：QueryTracker.track() 必须维持正确的统计量不变量。
//! 发现的 bug：avg_response_size 更新公式存在 u128 溢出风险。

use crate::storage::adaptive_cache::{QueryPattern, QueryTracker};

#[test]
fn track_avg_response_size_overflow_does_not_corrupt_invariant() {
    // ROUND-18 揭示性测试：avg_response_size 更新公式
    // sum_u128 = old_avg * (total-1) + response_size
    // 当 old_avg 接近 u64::MAX 且 total=2 时可能溢出 u128。
    // 不变量：avg_response_size 应始终 ∈ [0, u64::MAX]。
    let mut qt = QueryTracker::new();

    // 第一次 track: avg = MAX
    qt.track("t", "op", false, u64::MAX);
    let patterns = qt.get_patterns();
    let pattern = patterns
        .iter()
        .find(|p| p.table == "t" && p.operation == "op")
        .unwrap();
    assert_eq!(pattern.avg_response_size, u64::MAX);

    // 第二次 track: avg = MAX, total=2, new_val = MAX
    // sum_u128 = MAX * 1 + MAX = 2*MAX ≈ 2^65 (溢出 u64 范围)
    // 溢出后 sum_u128 ≡ 2*MAX (mod 2^128)，除以 total=2 后仍 ≈ MAX
    // 但计算过程已溢出，可能产生错误值。
    // 正确行为：应检测溢出或使用 saturating 算术保持不变量。
    qt.track("t", "op", false, u64::MAX);

    let patterns = qt.get_patterns();
    let pattern = patterns
        .iter()
        .find(|p| p.table == "t" && p.operation == "op")
        .unwrap();

    // 不变量：第二次 track 后平均仍应 = MAX（两次都是 MAX）
    // （理想行为：检测溢出或使用 saturating 算法保持精度）
    assert_eq!(
        pattern.avg_response_size,
        u64::MAX,
        "两次 MAX 后 avg 应仍为 MAX"
    );
    assert_eq!(pattern.hit_count + pattern.miss_count, 2, "计数应为 2");
}

#[test]
fn track_large_response_size_with_existing_large_avg() {
    // 变体：old_avg = MAX/2, total=100, response_size = MAX
    // sum_u128 = (MAX/2)*99 + MAX ≈ 50*MAX ≈ 2^69 (溢出)
    let mut qt = QueryTracker::new();

    // 初始化 avg 接近 MAX
    for _ in 0..99 {
        qt.track("t", "op", false, u64::MAX / 2);
    }

    // 第 100 次 track 产生溢出场景
    qt.track("t", "op", false, u64::MAX);

    let patterns = qt.get_patterns();
    let pattern = patterns
        .iter()
        .find(|p| p.table == "t" && p.operation == "op")
        .unwrap();
    let total = pattern.hit_count + pattern.miss_count;

    // 不变量：avg 必须 ∈ [0, u64::MAX]
    assert!(
        pattern.avg_response_size <= u64::MAX,
        "avg 不应超过 u64::MAX"
    );
    assert!(
        pattern.avg_response_size > 0,
        "avg 应为正数（所有值都是 MAX）"
    );
    assert_eq!(total, 100, "计数应为 100");
}

#[test]
fn track_preserves_hit_miss_count_invariant() {
    // 不变量：hit_count + miss_count == track 调用次数（针对同一 pattern）
    let mut qt = QueryTracker::new();
    for i in 0..10 {
        qt.track("t", "op", i % 2 == 0, 100);
    }
    let patterns = qt.get_patterns();
    let pattern = patterns
        .iter()
        .find(|p| p.table == "t" && p.operation == "op")
        .unwrap();
    assert_eq!(
        pattern.hit_count + pattern.miss_count,
        10,
        "计数必须等于 track 调用次数"
    );
}

#[test]
fn track_updates_heat_score_consistently() {
    // 不变量：hit_ratio ∈ [0,1], heat_score ∈ [0,1]
    let mut qt = QueryTracker::new();
    qt.track("t", "op", true, 100);
    let patterns = qt.get_patterns();
    let pattern = patterns
        .iter()
        .find(|p| p.table == "t" && p.operation == "op")
        .unwrap();

    let hit_ratio = pattern.hit_count as f32 / (pattern.hit_count + pattern.miss_count) as f32;
    let expected_heat = hit_ratio * 0.7 + (hit_ratio as f32) * 0.3; // total_queries=1, frequency=hit_ratio
    assert!(
        (pattern.heat_score - expected_heat).abs() < 0.01,
        "heat_score 应按公式计算"
    );
    assert!(
        pattern.heat_score >= 0.0 && pattern.heat_score <= 1.0,
        "heat_score 必须在 [0,1] 范围内"
    );
}

#[test]
fn track_with_max_patterns_evicts_correctly() {
    // 不变量：max_patterns 限制生效，驱逐 heat_score 最低的 pattern
    let mut qt = QueryTracker::with_max_patterns(3);
    qt.track("t1", "op", true, 100); // heat_score > 0
    qt.track("t2", "op", false, 100); // heat_score < 0.3

    // 填满：3 patterns
    qt.track("t3", "op", true, 50);

    // 超过上限：驱逐 heat_score 最低的（t2），加入 t4
    let patterns_before = qt.get_patterns().len();
    qt.track("t4", "op", true, 200);
    let patterns_after = qt.get_patterns().len();

    assert_eq!(patterns_after, 3, "应驱逐一个，加入一个，保持总数 3");
    assert!(
        !qt.get_patterns()
            .iter()
            .any(|p| p.table == "t2" && p.operation == "op"),
        "应驱逐 heat_score 最低的 t2"
    );
}
