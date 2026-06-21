//! Plan 9 测试迁移：alt_index::gpl 集成测试（迁移自 src/storage/alt_index/gpl.rs）。
//!
//! 验证 LinearSegment 的预测行为，以及 gpl_segment 贪心分段算法对
//! 空/单点/线性/非线性/端点保留/误差上界等场景的契约。

use pks_db::storage::alt_index::{gpl_segment, LinearSegment};

/// 给定斜率 1.0、截距 0.0 的线性段，预测位置应严格等于键值。
#[test]
fn linear_segment_predicts_position_via_slope_and_intercept() {
    // Arrange
    let seg = LinearSegment {
        start_key: 0,
        end_key: 100,
        slope: 1.0,
        intercept: 0.0,
        max_error: 0,
    };

    // Act & Assert — 边界与中点
    assert_eq!(seg.predict(50), 50);
    assert_eq!(seg.predict(0), 0);
}

/// 通过两点构造的段，预测应贯通起点、中点、终点。
#[test]
fn linear_segment_from_two_points_predicts_endpoints() {
    // Arrange — (0,0) 与 (100,200)
    let seg = LinearSegment::from_two_points(0, 0, 100, 200);

    // Act & Assert
    assert_eq!(seg.predict(0), 0);
    assert_eq!(seg.predict(50), 100);
    assert_eq!(seg.predict(100), 200);
}

/// 空输入应得到空分段结果。
#[test]
fn gpl_segment_returns_empty_for_empty_input() {
    // Act
    let segs = gpl_segment(&[], 8);

    // Assert
    assert!(segs.is_empty());
}

/// 单点输入应得到恰好一段，且起点等于该点键。
#[test]
fn gpl_segment_emits_single_segment_for_single_point() {
    // Arrange
    let data = [(42, 7)];

    // Act
    let segs = gpl_segment(&data, 8);

    // Assert
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].start_key, 42);
}

/// 严格线性数据 + 零误差阈值应被压缩为单段，覆盖完整键域。
#[test]
fn gpl_segment_compresses_linear_data_into_single_segment() {
    // Arrange — y = 2x
    let data: Vec<(i64, usize)> = (0..100).map(|i| (i, i as usize * 2)).collect();

    // Act
    let segs = gpl_segment(&data, 0);

    // Assert
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].start_key, 0);
    assert_eq!(segs[0].end_key, 99);
}

/// 非线性（二次）数据在紧误差阈值下应被切成多段。
#[test]
fn gpl_segment_splits_nonlinear_data_under_tight_threshold() {
    // Arrange — y = x^2
    let data = [(0, 0), (1, 1), (2, 4), (3, 9), (4, 16)];

    // Act
    let segs = gpl_segment(&data, 1);

    // Assert — 至少切成 2 段
    assert!(segs.len() >= 2);
}

/// 线性可完美拟合的数据，段内最大误差应严格为 0。
#[test]
fn gpl_segment_preserves_endpoints_with_zero_max_error() {
    // Arrange
    let data = [(0, 0), (10, 20), (20, 40)];

    // Act
    let segs = gpl_segment(&data, 0);

    // Assert
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].max_error, 0);
}

/// 所有段的实际最大误差不得超过传入的误差阈值。
#[test]
fn gpl_segment_respects_error_bound_on_all_segments() {
    // Arrange — 带噪声的数据
    let data = [(0, 10), (1, 11), (2, 13), (3, 12), (4, 14)];

    // Act
    let segs = gpl_segment(&data, 2);

    // Assert — 每段都满足阈值契约
    for seg in &segs {
        assert!(seg.max_error <= 2);
    }
}
