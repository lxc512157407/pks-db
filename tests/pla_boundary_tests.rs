#![cfg(feature = "learned-index")]
//! PLA (分段线性学习索引) 边界/异常驱动测试 — ROUND-BugHunt-06
//!
//! 目标：测出 learned_index_pla/pla.rs 的精度丢失 + 饱和转换 bug。
//! 核心不变量：predict 对大 f64 key 不应返回 u64::MAX（饱和转换导致错误位置）。

use pks_db::storage::learned_index_pla::pla::PiecewiseLinearIndex;
use std::panic::{AssertUnwindSafe, catch_unwind};

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·精度丢失）：predict 中 key as f32 丢失精度
// ══════════════════════════════════════════════════════════════

/// predict 中 `key as f32 - 1.0`，当 key > 2^24 时 as f32 丢失精度，
/// 导致查询范围记录失真，影响 LAI v2 预测器学习。
///
/// 不变量：大 key 不应 panic，位置预测应在合理范围内。
#[test]
fn bughunt06_predict_large_key_no_panic() {
    let keys = vec![1000.0, 2000.0, 3000.0];
    let positions = vec![10, 20, 30];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    let result = catch_unwind(AssertUnwindSafe(|| {
        // 大 key（超过 f32 精度范围）
        let _ = pla.predict(f64::MAX / 2.0);
    }));

    assert!(
        result.is_ok(),
        "大 key predict 不应 panic：{:?}",
        result.err()
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·饱和转换）：predict 中 f64→i64 饱和
// ══════════════════════════════════════════════════════════════

/// predict 中 `(seg.slope * key + seg.intercept).round() as i64`，
/// 当计算结果超出 i64 范围时，`as i64` 饱和到 `i64::MAX`，
/// 然后 `pos.max(0) as u64` 得到 `u64::MAX`，返回完全错误的位置。
///
/// 不变量：predict 不应返回 u64::MAX（除非有实际理由）。
#[test]
fn bughunt06_predict_overflow_no_u64_max() {
    let keys = vec![0.0, 1e10, 2e10];
    let positions = vec![0, 1000, 2000];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    // 用极端大 key 触发计算溢出
    let (pos, _err) = pla.predict(f64::MAX);

    assert!(
        pos != u64::MAX,
        "predict 不应因饱和转换返回 u64::MAX（实际: {}）",
        pos
    );
}

/// predict 中负 key 的位置预测应不 panic。
#[test]
fn bughunt06_predict_negative_key_no_panic() {
    let keys = vec![-1000.0, -500.0, 0.0];
    let positions = vec![10, 20, 30];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    let (pos, _err) = pla.predict(-500.0);
    let _ = pos; // pos 为 u64，天然 >= 0；负 key predict 不 panic 即通过
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·空 segments）
// ══════════════════════════════════════════════════════════════

/// 空 PLA 的 predict 返回 (0, 0)。
#[test]
fn bughunt06_empty_pla_predict() {
    let pla = PiecewiseLinearIndex::new(5);
    let (pos, err) = pla.predict(42.0);

    assert_eq!(pos, 0, "空 PLA 预测位置应为 0");
    assert_eq!(err, 0, "空 PLA 预测误差应为 0");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 正常 train + predict 往返。
#[test]
fn bughunt06_normal_train_predict() {
    let keys = vec![0.0, 10.0, 20.0, 30.0];
    let positions = vec![0, 100, 200, 300];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    let (pos, err) = pla.predict(15.0);

    assert!(pos > 0, "15.0 应预测到正位置");
    assert!(err >= 0, "误差应 >= 0");
}

/// train 后 segment_count > 0。
#[test]
fn bughunt06_train_creates_segments() {
    let keys = vec![0.0, 10.0, 20.0];
    let positions = vec![0, 100, 200];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    assert!(pla.segment_count() > 0, "train 后应创建段");
}

/// trained_samples 返回正确值。
#[test]
fn bughunt06_trained_samples() {
    let keys = vec![0.0, 10.0, 20.0];
    let positions = vec![0, 100, 200];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    assert_eq!(pla.trained_samples(), 3, "trained_samples 应为 3");
}

/// 空 train 不会 panic。
#[test]
fn bughunt06_empty_train_no_panic() {
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&[], &[]);

    assert_eq!(pla.segment_count(), 0, "空 train 应无段");
}

/// keys/positions 长度不一致时取最小长度。
#[test]
fn bughunt06_mismatched_lengths() {
    let keys = vec![0.0, 10.0];
    let positions = vec![0, 100, 200];
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.train(&keys, &positions);

    assert_eq!(pla.trained_samples(), 2, "应取最小长度 2");
}

/// update + insert 达到阈值后重建。
#[test]
fn bughunt06_update_triggers_rebuild() {
    let mut pla = PiecewiseLinearIndex::new(5);

    for i in 0..65 {
        pla.insert(i as f64, i * 100);
    }

    assert!(
        pla.pending_update_count() < 64,
        "超过阈值应重建清空 pending"
    );
}

/// flush_pending_updates 清空 pending。
#[test]
fn bughunt06_flush_clears_pending() {
    let mut pla = PiecewiseLinearIndex::new(5);
    pla.insert(1.0, 100);
    pla.insert(2.0, 200);

    assert_eq!(pla.pending_update_count(), 2, "应有 2 个 pending");

    pla.flush_pending_updates();

    assert_eq!(pla.pending_update_count(), 0, "flush 后应清空");
}

/// predict_next_range 无训练时返回 None。
#[test]
fn bughunt06_predict_next_range_no_data() {
    let pla = PiecewiseLinearIndex::new(5);
    let range = pla.predict_next_range();

    assert!(range.is_none(), "无训练数据时应返回 None");
}

/// prediction_accuracy 无训练时返回 0.0。
#[test]
fn bughunt06_prediction_accuracy_no_data() {
    let pla = PiecewiseLinearIndex::new(5);
    let acc = pla.prediction_accuracy();

    assert_eq!(acc, 0.0, "无训练数据时应返回 0.0");
}
