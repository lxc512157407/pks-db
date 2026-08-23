//! learned_index_pla::pla 覆盖率驱动集成测试
//!
//! 覆盖目标：`PiecewiseLinearIndex`（分段线性学习索引）+ `LinearSegment`。
//! 维度：train / rebuild_segments（空、斜率=0、PAVA 池化）/ predict（空段、二分命中/未命中、
//! 负位置 clamp）/ update 阈值重建 / insert / flush / 元信息 / predictor 路径。
//! proptest 不变量：确定性 / 训练键预测落误差界内 / 升序键预测非降。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + proptest）。

use crate::storage::learned_index_pla::PiecewiseLinearIndex;

use proptest::prelude::*;

// ── 构造与空索引 ───────────────────────────────────────────────

/// new 后无段：predict 任意 key 返回 (0, 0)（空段早返回分支）。
#[test]
fn pla_empty_predict_returns_zero() {
    let idx = PiecewiseLinearIndex::new(8);

    assert_eq!(idx.predict(42.0), (0, 0));
    assert_eq!(idx.segment_count(), 0);
    assert_eq!(idx.trained_samples(), 0);
    assert_eq!(idx.pending_update_count(), 0);
}

/// train 空数据：清空段、样本归零（rebuild_segments 空输入分支）。
#[test]
fn pla_train_empty_clears_segments() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]); // 先有数据
    assert!(idx.segment_count() > 0);

    idx.train(&[], &[]);

    assert_eq!(idx.segment_count(), 0);
    assert_eq!(idx.trained_samples(), 0);
}

// ── train / rebuild_segments 分支 ───────────────────────────────

/// train 升序键后段数与样本数正确，predict 命中训练键。
#[test]
fn pla_train_builds_segments_and_predicts_trained_key() {
    let mut idx = PiecewiseLinearIndex::new(8);

    idx.train(&[1.0, 2.0, 3.0, 4.0], &[0, 10, 20, 30]);

    // 4 点完美线性（pos = 10×key − 10，逐点误差 0）在 max_error=8 下贪心合并为
    // 1 段（原注释"每段覆盖相邻 2 点"的假设不成立：误差界足以吞下全部线性点）
    assert_eq!(idx.segment_count(), 1);
    assert_eq!(idx.trained_samples(), 4);
    // 训练键 2.0 的预测应贴近真实位置 10（且在误差界内）
    let (pos, err) = idx.predict(2.0);
    assert!(
        err > 0 || pos == 10,
        "predict(2.0) pos={}, err={}",
        pos,
        err
    );
    let diff = (pos as i64 - 10).abs();
    assert!(
        diff <= err,
        "训练键预测应落误差界内: |{}-10|={} > {}",
        pos,
        diff,
        err
    );
}

/// 重复 key（keys 差为 0）走 slope=0 分支；预测恒为 intercept（PAVA 后首位置）。
#[test]
fn pla_train_duplicate_keys_uses_zero_slope() {
    let mut idx = PiecewiseLinearIndex::new(8);

    // 重复 key 5.0：keys[end]-keys[i]==0 → slope=0 分支
    idx.train(&[5.0, 5.0], &[10, 20]);

    // [10,20] 已单调 → PAVA 原样；intercept=monotonic[0]=10
    assert_eq!(idx.predict(5.0).0, 10);
}

/// 非单调 positions 触发 PAVA 池化分支（levels[last-1] > levels[last] 时合并）。
#[test]
fn pla_train_non_monotonic_positions_pools_via_pava() {
    let mut idx = PiecewiseLinearIndex::new(8);

    // [100, 0] 非单调 → PAVA 池化为 [50, 50]
    idx.train(&[1.0, 2.0], &[100, 0]);

    // 池化后两位置均 50，slope=0，intercept=50
    assert_eq!(idx.predict(1.0).0, 50);
    assert_eq!(idx.predict(2.0).0, 50);
}

// ── predict 边界 ───────────────────────────────────────────────

/// predict 未命中任何段（key 在段之间/之外）回退到最近段（Err 分支 .min(len-1)）。
#[test]
fn pla_predict_miss_falls_back_to_nearest_segment() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[10.0, 20.0], &[0, 100]);

    // key=5.0 < key_start=10 → 二分未命中 → 回退到段 0，线性外推
    let (pos, _err) = idx.predict(5.0);
    // slope=(100-0)/(20-10)=10, intercept=0-10*10=-100 → 10*5-100=-50 → clamp 0
    assert_eq!(pos, 0);
}

/// 线性外推为负位置时 clamp 到 0（pos.max(0) 分支）。
#[test]
fn pla_predict_clamps_negative_position_to_zero() {
    let mut idx = PiecewiseLinearIndex::new(8);
    // 大 key 小 position，外推到 0 时为负
    idx.train(&[100.0, 200.0], &[0, 10]);

    let (pos, _err) = idx.predict(0.0);
    assert_eq!(pos, 0, "负预测位置应 clamp 到 0");
}

// ── update / insert / flush 阈值与 pending ─────────────────────

/// update 未达阈值(64)：累积 pending，不重建。
#[test]
fn pla_update_below_threshold_accumulates_pending() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]); // train 清空 pending
    let base = idx.segment_count();

    for i in 0..63 {
        idx.update(100.0 + i as f64, i as u64);
    }

    assert_eq!(idx.pending_update_count(), 63);
    assert_eq!(idx.segment_count(), base, "未达阈值不应重建");
}

/// update 达到阈值(64)：触发 rebuild_with_pending_updates，pending 清零、段重建。
#[test]
fn pla_update_at_threshold_triggers_rebuild() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);

    for i in 0..63 {
        idx.update(100.0 + i as f64, i as u64);
    }
    assert_eq!(idx.pending_update_count(), 63);

    // 第 64 次：>= rebuild_threshold(64) → 重建
    idx.update(200.0, 999);

    assert_eq!(idx.pending_update_count(), 0, "重建后 pending 应清零");
    assert!(idx.segment_count() > 0);
}

/// insert 是 update 的别名（走同一 pending 路径）。
#[test]
fn pla_insert_aliases_update() {
    let mut idx = PiecewiseLinearIndex::new(8);

    idx.insert(7.0, 70);

    assert_eq!(idx.pending_update_count(), 1);
}

/// flush_pending_updates 把 pending 纳入模型并重建。
#[test]
fn pla_flush_pending_rebuilds() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.update(1.0, 10);
    idx.update(2.0, 20);
    assert_eq!(idx.pending_update_count(), 2);

    idx.flush_pending_updates();

    assert_eq!(idx.pending_update_count(), 0);
    assert!(idx.segment_count() > 0);
}

/// flush 无 pending 时是 no-op（rebuild_with_pending_updates 空输入早返回）。
#[test]
fn pla_flush_empty_pending_is_noop() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);
    let segs = idx.segment_count();

    idx.flush_pending_updates();

    assert_eq!(idx.pending_update_count(), 0);
    assert_eq!(idx.segment_count(), segs, "无 pending 不应改变段数");
}

// ── 元信息 / predictor 路径 / clone ────────────────────────────

/// 多次 predict 后 predictor 路径可用：prediction_accuracy 有限、predict_next_range 不 panic。
#[test]
fn pla_predictor_paths_callable_after_predicts() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);

    for k in 0..10 {
        idx.predict(k as f64);
    }

    let acc = idx.prediction_accuracy();
    assert!(acc.is_finite(), "accuracy 应为有限值");
    // predict_next_range 在记录查询后应可调用（Some 或 None 均合法，关键是不 panic）
    let _ = idx.predict_next_range();
}

/// clone 产生独立副本（修改原不影响副本）。
#[test]
fn pla_clone_is_independent() {
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&[1.0, 2.0], &[0, 10]);
    let snapshot = idx.clone();

    idx.update(99.0, 999); // 原索引变更

    assert_eq!(snapshot.pending_update_count(), 0, "副本不受原变更影响");
    assert_eq!(idx.pending_update_count(), 1);
}

// ── serde 反序列化默认值 ───────────────────────────────────────

/// 反序列化省略默认字段时触发所有 #[serde(default)]：
/// default_predictor（predictor skip）、default_rebuild_threshold（rebuild_threshold 缺省）。
#[test]
fn pla_deserialize_minimal_json_uses_serde_defaults() {
    // Arrange — 仅必填字段 segments/max_error/trained_samples，省略其余带 default 的字段
    let json = r#"{"segments":[],"max_error":8,"trained_samples":0}"#;

    // Act — 反序列化触发 default_predictor + default_rebuild_threshold + 空 Vec 默认
    let mut de: PiecewiseLinearIndex = serde_json::from_str(json).expect("反序列化应接受最小 JSON");

    // Assert — 默认值生效
    assert_eq!(de.segment_count(), 0);
    assert_eq!(de.trained_samples(), 0);
    assert_eq!(de.pending_update_count(), 0);
    // rebuild_threshold 默认 64（default_rebuild_threshold）：63 次 update 不触发重建
    for i in 0..63 {
        de.update(i as f64, i as u64);
    }
    assert_eq!(
        de.pending_update_count(),
        63,
        "默认阈值 64 下 63 次 update 不应重建"
    );
    // predictor 默认构造（default_predictor）：predict 不 panic
    let _ = de.predict(1.0);
}

// ── proptest 不变量 ────────────────────────────────────────────

/// 升序整数键 + 随机 positions 的策略助手。
fn trained_index(positions: &[u64]) -> PiecewiseLinearIndex {
    let keys: Vec<f64> = (0..positions.len()).map(|i| i as f64).collect();
    let mut idx = PiecewiseLinearIndex::new(8);
    idx.train(&keys, positions);
    idx
}

proptest! {
    /// 不变量：predict 确定——同一索引对同一 key 两次预测结果完全相同。
    #[test]
    fn prop_predict_deterministic(positions in proptest::collection::vec(0u64..5000, 1..40)) {
        let idx = trained_index(&positions);

        for k in 0..positions.len() {
            let a = idx.predict(k as f64);
            let b = idx.predict(k as f64);
            prop_assert_eq!(a, b);
        }
    }

    /// 不变量：训练键预测落在报告误差界内。
    /// 由于 positions 为整数，predict(k).0 - orig 与段内 err_k 同为 round(monotonic-orig)，
    /// 故 |predict.0 - orig| <= err 恒成立（PAV + 段误差上界的联合保证）。
    #[test]
    fn prop_trained_key_prediction_within_error_bound(
        positions in proptest::collection::vec(0u64..5000, 1..40)
    ) {
        let idx = trained_index(&positions);

        for (k, &orig) in positions.iter().enumerate() {
            let (pred, err) = idx.predict(k as f64);
            let diff = (pred as i64 - orig as i64).abs();
            prop_assert!(
                diff <= err,
                "k={}: |pred({}) - orig({})| = {} > err = {}",
                k,
                pred,
                orig,
                diff,
                err
            );
        }
    }

    /// 不变量：升序训练键的预测位置非降。
    /// slope 被 `.max(0.0)` 钳为非负，且 PAVA 保证位置单调 → 预测随 key 升序非降。
    #[test]
    fn prop_predictions_non_decreasing_over_ascending_keys(
        positions in proptest::collection::vec(0u64..5000, 2..40)
    ) {
        let idx = trained_index(&positions);

        for k in 0..positions.len() - 1 {
            let lo = idx.predict(k as f64).0;
            let hi = idx.predict((k + 1) as f64).0;
            prop_assert!(lo <= hi, "predict({})={} > predict({})={}", k, lo, k + 1, hi);
        }
    }
}
